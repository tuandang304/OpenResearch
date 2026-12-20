//! Checkpoint storage for machines that disappear with the run (Google Cloud VMs, Modal
//! Sandboxes): the run writes to `$ORX_CHECKPOINT_DIR`, which syncs to a remote the user
//! set up with rclone (Google Drive, a GCS bucket, S3, …) while it runs and once more when
//! it ends, and is restored from there when the same experiment runs again.
//!
//! The remote's credentials come from the user's own rclone config and travel to the run as
//! `RCLONE_CONFIG_<NAME>_<KEY>` variables, never through a stored launch intent.

use crate::fork_store::ForkStore as _;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use system::error::{anyhow, Context, Result};

/// The name the run's rclone knows the remote by, whatever the user called it.
const REMOTE_NAME: &str = "ORXCKPT";
pub const DEFAULT_INTERVAL_MINUTES: u64 = 10;
/// Installed on the run machine when its image has no rclone.
const RCLONE_VERSION: &str = "v1.75.0";

pub const REMOTE_ENV: &str = "ORX_CHECKPOINT_REMOTE";
const LABEL_ENV: &str = "ORX_CHECKPOINT_LABEL";
const INTERVAL_ENV: &str = "ORX_CHECKPOINT_INTERVAL";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointSettings {
    /// An rclone remote and folder, such as `gdrive:openresearch`. Each experiment gets
    /// `<remote>/<project>/<experiment>` under it.
    pub remote: String,
    #[serde(default)]
    pub interval_minutes: Option<u64>,
    /// The rclone config file the remote was found in when it was saved; rclone's default
    /// locations otherwise. Recorded because the app may not see the shell's `RCLONE_CONFIG`.
    #[serde(default)]
    pub rclone_config: Option<PathBuf>,
}

impl CheckpointSettings {
    pub fn interval_minutes(&self) -> u64 {
        self.interval_minutes.unwrap_or(DEFAULT_INTERVAL_MINUTES)
    }

    fn remote_name(&self) -> &str {
        self.remote.split_once(':').map_or("", |(name, _)| name)
    }

    fn remote_path(&self) -> &str {
        self.remote
            .split_once(':')
            .map_or("", |(_, path)| path.trim_matches('/'))
    }
}

fn settings_path() -> PathBuf {
    system::paths::config_dir().join("checkpoints.json")
}

pub fn load_settings() -> Result<Option<CheckpointSettings>> {
    let path = settings_path();
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(anyhow!("Could not read {}: {e}", path.display())),
    };
    serde_json::from_str(&raw).map(Some).map_err(|e| {
        anyhow!(
            "Unreadable {} ({e}). Fix or delete it, then run `orx compute checkpoints set`.",
            path.display()
        )
    })
}

/// Checks the remote against the rclone config and saves it.
pub fn save_settings(
    remote: &str,
    interval_minutes: Option<u64>,
    rclone_config: Option<PathBuf>,
) -> Result<CheckpointSettings> {
    let remote = remote.trim();
    let Some((name, _)) = remote.split_once(':') else {
        return Err(anyhow!(
            "'{remote}' is not an rclone remote. Use the remote's name, a colon and a folder, \
             such as gdrive:openresearch."
        ));
    };
    if name.is_empty() {
        return Err(anyhow!(
            "'{remote}' has no remote name before the colon, such as gdrive:openresearch."
        ));
    }
    if let Some(minutes) = interval_minutes {
        if !(1..=24 * 60).contains(&minutes) {
            return Err(anyhow!("The sync interval must be 1–1440 minutes."));
        }
    }
    let config = rclone_config
        .or_else(default_rclone_config)
        .ok_or_else(|| {
            anyhow!(
                "No rclone config found. Install rclone and run `rclone config` to add a remote."
            )
        })?;
    let settings = CheckpointSettings {
        remote: remote.to_string(),
        interval_minutes,
        rclone_config: Some(config),
    };
    remote_section(&settings)?;
    let path = settings_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Could not create {}", parent.display()))?;
    }
    std::fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&settings)?),
    )
    .with_context(|| format!("Could not write {}", path.display()))?;
    Ok(settings)
}

pub fn clear_settings() -> Result<()> {
    let path = settings_path();
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(anyhow!("Could not delete {}: {e}", path.display())),
    }
}

/// rclone's own lookup order: `$RCLONE_CONFIG`, then the platform config dir, then the
/// legacy `~/.rclone.conf`.
pub fn default_rclone_config() -> Option<PathBuf> {
    if let Some(path) = system::shell_env::var("RCLONE_CONFIG") {
        return Some(PathBuf::from(path));
    }
    let home = system::paths::home_dir();
    let mut candidates = Vec::new();
    if cfg!(windows) {
        if let Some(appdata) = system::shell_env::var("APPDATA") {
            candidates.push(PathBuf::from(appdata).join("rclone").join("rclone.conf"));
        }
    } else if let Some(xdg) = system::shell_env::var("XDG_CONFIG_HOME") {
        candidates.push(PathBuf::from(xdg).join("rclone").join("rclone.conf"));
    }
    if let Some(home) = &home {
        candidates.push(home.join(".config").join("rclone").join("rclone.conf"));
        candidates.push(home.join(".rclone.conf"));
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// The remote's `key = value` lines from the rclone config.
fn remote_section(settings: &CheckpointSettings) -> Result<Vec<(String, String)>> {
    let name = settings.remote_name();
    let path = settings
        .rclone_config
        .clone()
        .or_else(default_rclone_config)
        .ok_or_else(|| {
            anyhow!(
                "No rclone config found for checkpoint storage {}. Run `rclone config` to add \
                 the remote, or `orx compute checkpoints clear` to stop saving checkpoints.",
                settings.remote
            )
        })?;
    let raw = std::fs::read_to_string(&path).map_err(|e| {
        anyhow!(
            "Could not read the rclone config {} for checkpoint storage {}: {e}",
            path.display(),
            settings.remote
        )
    })?;
    parse_section(&raw, name).map_err(|e| anyhow!("{e} ({})", path.display()))
}

pub fn parse_section(raw: &str, name: &str) -> Result<Vec<(String, String)>> {
    if raw
        .trim_start()
        .starts_with("# Encrypted rclone configuration File")
    {
        return Err(anyhow!(
            "The rclone config is encrypted, so orx cannot pass remote '{name}' to the run. \
             Remove its password with `rclone config` (s, then r) or use an unencrypted config"
        ));
    }
    let mut section: Option<Vec<(String, String)>> = None;
    let mut current = false;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = header.trim() == name;
            if current {
                section = Some(Vec::new());
            }
            continue;
        }
        if !current {
            continue;
        }
        if let (Some(fields), Some((key, value))) = (section.as_mut(), line.split_once('=')) {
            fields.push((key.trim().to_string(), value.trim().to_string()));
        }
    }
    let fields = section.ok_or_else(|| {
        anyhow!("rclone has no remote named '{name}'. Add it with `rclone config`")
    })?;
    if !fields.iter().any(|(key, _)| key == "type") {
        return Err(anyhow!(
            "rclone remote '{name}' has no type. Set it up again with `rclone config`"
        ));
    }
    // A wrapper (crypt, alias, union, …) names another remote the run would also need.
    if let Some((_, inner)) = fields
        .iter()
        .find(|(key, value)| matches!(key.as_str(), "remote" | "upstreams") && value.contains(':'))
    {
        return Err(anyhow!(
            "rclone remote '{name}' wraps another remote ({inner}); orx needs a remote that \
             stores files itself, such as Google Drive, Google Cloud Storage or S3"
        ));
    }
    Ok(fields)
}

/// What a run on a Google Cloud VM or a Modal Sandbox needs for checkpoint storage: the
/// remote's credentials, where this experiment's checkpoints live, and how often to sync.
/// Empty when checkpoint storage is off; an error when it is on but cannot be used, so a
/// run never trains for hours with nowhere to save.
pub fn run_env(run_id: &str) -> Result<HashMap<String, String>> {
    if load_settings()?.is_none() {
        return Ok(HashMap::new());
    }
    let store = store::Store::open()?;
    let run = store
        .get_run(run_id)?
        .ok_or_else(|| anyhow!("Run {run_id} not found."))?;
    let experiment = store
        .get_local_experiment(&run.experiment_id)?
        .ok_or_else(|| anyhow!("Local experiment {} not found.", run.experiment_id))?;
    let project = store
        .get_local_project(&run.project_id)?
        .ok_or_else(|| anyhow!("Local project {} not found.", run.project_id))?;
    slug_env(&project.slug, &experiment.slug)
}

pub fn slug_env(project: &str, experiment: &str) -> Result<HashMap<String, String>> {
    let Some(settings) = load_settings()? else {
        return Ok(HashMap::new());
    };
    let section = remote_section(&settings)?;
    Ok(env_for(&settings, &section, project, experiment))
}

fn env_for(
    settings: &CheckpointSettings,
    section: &[(String, String)],
    project: &str,
    experiment: &str,
) -> HashMap<String, String> {
    let folder = [settings.remote_path(), project, experiment]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    let mut env: HashMap<String, String> = section
        .iter()
        .map(|(key, value)| {
            (
                format!(
                    "RCLONE_CONFIG_{REMOTE_NAME}_{}",
                    key.to_ascii_uppercase().replace('-', "_")
                ),
                value.clone(),
            )
        })
        .collect();
    env.insert(
        REMOTE_ENV.to_string(),
        format!("{}:{folder}", REMOTE_NAME.to_ascii_lowercase()),
    );
    env.insert(
        LABEL_ENV.to_string(),
        format!("{}:{folder}", settings.remote_name()),
    );
    env.insert(
        INTERVAL_ENV.to_string(),
        (settings.interval_minutes() * 60).to_string(),
    );
    env
}

/// Runs `script` with `$ORX_CHECKPOINT_DIR` set. With checkpoint storage on, it restores the
/// experiment's earlier checkpoints first, syncs in the background, and saves once more after
/// `script` exits, keeping its exit code. Off, it says where checkpoints go and that they are
/// lost with the machine.
pub fn wrap(script: &str) -> String {
    let script = system::process::sh_quote(script);
    let installer = system::process::sh_quote(INSTALLER);
    format!(
        r#"export ORX_CHECKPOINT_DIR="${{ORX_CHECKPOINT_DIR:-${{HOME:-/tmp}}/orx-checkpoints}}"
mkdir -p "$ORX_CHECKPOINT_DIR"
orx_ckpt_pid=
if [ -n "${{{REMOTE_ENV}:-}}" ]; then
  orx_ckpt_label="${{{LABEL_ENV}:-${REMOTE_ENV}}}"
  orx_ckpt_every="${{{INTERVAL_ENV}:-600}}"
  if ! command -v rclone >/dev/null 2>&1; then
    orx_ckpt_bin="${{HOME:-/tmp}}/.orx-rclone"
    if [ ! -x "$orx_ckpt_bin/rclone" ]; then
      echo "[orx] Installing rclone {RCLONE_VERSION} for checkpoint storage"
      case "$(uname -m)" in aarch64|arm64) orx_ckpt_arch=arm64 ;; *) orx_ckpt_arch=amd64 ;; esac
      mkdir -p "$orx_ckpt_bin"
      if ! python3 -c {installer} "$orx_ckpt_bin" "https://downloads.rclone.org/{RCLONE_VERSION}/rclone-{RCLONE_VERSION}-linux-$orx_ckpt_arch.zip"; then
        echo "[orx] Could not install rclone, so checkpoints cannot be saved to $orx_ckpt_label. The run stops before training; install rclone in the image or turn checkpoint storage off with \`orx compute checkpoints clear\`."
        exit 1
      fi
    fi
    export PATH="$orx_ckpt_bin:$PATH"
  fi
  rclone copy "${REMOTE_ENV}" "$ORX_CHECKPOINT_DIR" --retries 1 --log-level ERROR
  orx_ckpt_rc=$?
  if [ "$orx_ckpt_rc" = 0 ]; then
    echo "[orx] Restored $(find "$ORX_CHECKPOINT_DIR" -type f | wc -l | tr -d ' ') checkpoint files from $orx_ckpt_label into \$ORX_CHECKPOINT_DIR"
  elif [ "$orx_ckpt_rc" = 3 ]; then
    echo "[orx] No earlier checkpoints at $orx_ckpt_label; starting fresh"
  else
    echo "[orx] Could not reach checkpoint storage $orx_ckpt_label (rclone exit $orx_ckpt_rc). The run stops before training. Check the remote with \`rclone lsd ${{orx_ckpt_label%%:*}}:\` and \`rclone config reconnect ${{orx_ckpt_label%%:*}}:\` on your machine, or turn checkpoint storage off with \`orx compute checkpoints clear\`."
    exit 1
  fi
  echo "[orx] Files in \$ORX_CHECKPOINT_DIR ($ORX_CHECKPOINT_DIR) sync to $orx_ckpt_label every $((orx_ckpt_every / 60)) min and when the run ends"
  orx_ckpt_stop="$(mktemp)"
  rm -f "$orx_ckpt_stop"
  (
    while :; do
      orx_ckpt_waited=0
      while [ "$orx_ckpt_waited" -lt "$orx_ckpt_every" ]; do
        [ -e "$orx_ckpt_stop" ] && exit 0
        sleep 1
        orx_ckpt_waited=$((orx_ckpt_waited + 1))
      done
      rclone copy "$ORX_CHECKPOINT_DIR" "${REMOTE_ENV}" --log-level ERROR \
        || echo "[orx] Checkpoint sync to $orx_ckpt_label failed; retrying in $((orx_ckpt_every / 60)) min"
    done
  ) &
  orx_ckpt_pid=$!
else
  echo "[orx] Checkpoint storage is off: files in \$ORX_CHECKPOINT_DIR are deleted with this machine. Turn it on with \`orx compute checkpoints set <rclone-remote:folder>\`."
fi
bash -c {script}
orx_rc=$?
if [ -n "$orx_ckpt_pid" ]; then
  touch "$orx_ckpt_stop"
  wait "$orx_ckpt_pid"
  rm -f "$orx_ckpt_stop"
  echo "[orx] Saving checkpoints to $orx_ckpt_label"
  orx_ckpt_saved=
  for orx_ckpt_try in 1 2 3; do
    if rclone copy "$ORX_CHECKPOINT_DIR" "${REMOTE_ENV}" --log-level ERROR; then
      orx_ckpt_saved=1
      break
    fi
    [ "$orx_ckpt_try" = 3 ] || sleep $((orx_ckpt_try * 10))
  done
  if [ -n "$orx_ckpt_saved" ]; then
    echo "[orx] Checkpoints saved to $orx_ckpt_label"
  else
    echo "[orx] Checkpoints could not be saved to $orx_ckpt_label after 3 tries; only the last successful sync is kept there."
  fi
fi
exit $orx_rc"#
    )
}

/// Downloads rclone's release zip and extracts the binary: argv[1] is the directory, argv[2]
/// the URL. Python because CUDA images often lack curl and unzip.
const INSTALLER: &str = r#"import io, os, sys, urllib.request, zipfile
dest, url = sys.argv[1], sys.argv[2]
# rclone's download host refuses Python's default User-Agent.
request = urllib.request.Request(url, headers={"User-Agent": "orx-checkpoints"})
data = urllib.request.urlopen(request, timeout=300).read()
with zipfile.ZipFile(io.BytesIO(data)) as archive:
    name = next(n for n in archive.namelist() if n.endswith("/rclone"))
    path = os.path.join(dest, "rclone")
    with open(path, "wb") as out:
        out.write(archive.read(name))
os.chmod(path, 0o755)
"#;

/// The settings as the CLI and the dashboard show them.
pub fn describe(settings: Option<&CheckpointSettings>) -> serde_json::Value {
    match settings {
        None => serde_json::json!({"enabled": false}),
        Some(settings) => {
            let problem = remote_section(settings).err().map(|e| e.to_string());
            serde_json::json!({
                "enabled": true,
                "remote": settings.remote,
                "intervalMinutes": settings.interval_minutes(),
                "rcloneConfig": settings.rclone_config.as_deref().map(Path::display).map(|p| p.to_string()),
                "error": problem,
            })
        }
    }
}
