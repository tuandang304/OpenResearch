//! Kaggle backend — a local controller runs each experiment as a private
//! Kaggle kernel through the official `kaggle` CLI, on one of several Kaggle
//! accounts.
//!
//! The run is a local job (`kaggle_job`, same run-dir layout as `localbox`):
//! its `run.sh` starts `kaggle-controller.sh`, which
//!   1. uploads the immutable source snapshot as a private dataset
//!      (`kaggle datasets create`) and waits until Kaggle has processed it,
//!   2. pushes a script kernel (`kaggle kernels push`) that mounts the
//!      dataset, extracts the snapshot, runs the fixed command, and prints a
//!      sentinel with the exit code,
//!   3. follows the kernel's log (`kaggle kernels logs --follow`) and waits for
//!      it to finish, then downloads its output (`kaggle kernels output`),
//!   4. deletes the source dataset on every exit path.
//!
//! Accounts: every account lives in its own folder under the orx data dir,
//! which the CLI sees as its home (`HOME` and `KAGGLE_CONFIG_DIR`), so
//! credentials of one account never leak into a run on another and the CLI's
//! own `~/.kaggle` is left alone. The folder holds exactly what the CLI would
//! keep in `~/.kaggle` (`access_token`, `kaggle.json`, or the OAuth
//! `credentials.json`), readable by the owner only. orx never prints or logs
//! a credential; runs get the folder's path, not its contents.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::error::{anyhow, Result};

/// One Kaggle accelerator, as kernel metadata names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Accelerator {
    /// orx flavor id (lowercase).
    pub id: &'static str,
    /// `gpu`, `tpu`, or `cpu`.
    pub kind: &'static str,
    /// The kernel's `machine_shape`; empty for CPU.
    pub machine_shape: &'static str,
    pub label: &'static str,
    pub count: u32,
    /// Memory per accelerator in GB.
    pub memory_gb: u32,
    pub torch_stack: &'static str,
}

pub const ACCELERATORS: &[Accelerator] = &[
    Accelerator {
        id: "cpu",
        kind: "cpu",
        machine_shape: "",
        label: "CPU only",
        count: 0,
        memory_gb: 0,
        torch_stack: "",
    },
    Accelerator {
        id: "p100",
        kind: "gpu",
        machine_shape: "NvidiaTeslaP100",
        label: "NVIDIA P100",
        count: 1,
        memory_gb: 16,
        torch_stack: "",
    },
    Accelerator {
        id: "t4",
        kind: "gpu",
        machine_shape: "NvidiaTeslaT4",
        label: "2× NVIDIA T4",
        count: 2,
        memory_gb: 15,
        torch_stack: "",
    },
    Accelerator {
        id: "t4-torch",
        kind: "gpu",
        machine_shape: "NvidiaTeslaT4",
        label: "2× NVIDIA T4, pinned PyTorch",
        count: 2,
        memory_gb: 15,
        torch_stack: "cuda",
    },
    Accelerator {
        id: "tpu",
        kind: "tpu",
        machine_shape: "TpuV5E8",
        label: "TPU v5e-8",
        count: 8,
        memory_gb: 16,
        torch_stack: "",
    },
    Accelerator {
        id: "tpu-torch",
        kind: "tpu",
        machine_shape: "TpuV5E8",
        label: "TPU v5e-8, pinned PyTorch with TorchTPU",
        count: 8,
        memory_gb: 16,
        torch_stack: "tpu",
    },
];

pub struct TorchStack {
    pub torch: &'static str,
    pub torchvision: &'static str,
    pub torchaudio: &'static str,
    pub torch_tpu: &'static str,
    pub cuda_tag: &'static str,
}

pub const TORCH_STACK: TorchStack = TorchStack {
    torch: "2.11.0",
    torchvision: "0.26.0",
    torchaudio: "2.11.0",
    torch_tpu: "0.3.0",
    cuda_tag: "cu126",
};

/// Two T4s beat one P100 for most runs, and they share the GPU quota.
pub const DEFAULT_FLAVOR: &str = "t4";

/// Kaggle stops a session after 12 hours (9 on TPUs).
pub const MAX_TIMEOUT_SECS: u64 = 12 * 3600;
pub const MAX_TPU_TIMEOUT_SECS: u64 = 9 * 3600;
pub const DEFAULT_TIMEOUT_SECS: u64 = 4 * 3600;

/// Which account a run uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountChoice {
    /// The account marked active in settings.
    Active,
    /// The account with the most quota left for the flavor's accelerator.
    Auto,
    Named(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flavor {
    pub accelerator: Accelerator,
    pub account: AccountChoice,
}

impl Flavor {
    /// The canonical spelling, e.g. `t4@alice`.
    pub fn id(&self) -> String {
        match &self.account {
            AccountChoice::Active => self.accelerator.id.to_string(),
            AccountChoice::Auto => format!("{}@auto", self.accelerator.id),
            AccountChoice::Named(name) => format!("{}@{name}", self.accelerator.id),
        }
    }

    pub fn label(&self) -> String {
        let a = &self.accelerator;
        if a.memory_gb > 0 {
            format!("{} ({} GB each)", a.label, a.memory_gb)
        } else {
            a.label.to_string()
        }
    }

    pub fn timeout_cap(&self) -> u64 {
        if self.accelerator.kind == "tpu" {
            MAX_TPU_TIMEOUT_SECS
        } else {
            MAX_TIMEOUT_SECS
        }
    }
}

/// Parse `--flavor` for `--backend kaggle`.
///
/// - `t4` (default), `p100`, `tpu`, or `cpu`;
/// - `<id>@<account>` to run on one saved account, or `<id>@auto` for the
///   account with the most weekly quota left. Without `@`, the active account.
pub fn parse_flavor(flavor: Option<&str>) -> Result<Flavor> {
    let raw = flavor
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .unwrap_or(DEFAULT_FLAVOR);
    let (name, account) = match raw.split_once('@') {
        Some((name, account)) => (name.trim(), Some(account.trim())),
        None => (raw, None),
    };
    let name = if name.is_empty() {
        DEFAULT_FLAVOR.to_string()
    } else {
        name.to_ascii_lowercase()
    };
    let accelerator = *ACCELERATORS
        .iter()
        .find(|a| a.id == name)
        .ok_or_else(|| anyhow!("Unknown Kaggle flavor '{raw}'. {}", flavor_help()))?;
    let account = match account {
        None => AccountChoice::Active,
        Some(a) if a.eq_ignore_ascii_case("auto") => AccountChoice::Auto,
        Some(a) if valid_username(a) => AccountChoice::Named(a.to_string()),
        Some(_) => return Err(anyhow!("Unknown Kaggle flavor '{raw}'. {}", flavor_help())),
    };
    Ok(Flavor {
        accelerator,
        account,
    })
}

fn flavor_help() -> String {
    let ids: Vec<_> = ACCELERATORS.iter().map(|a| a.id).collect();
    format!(
        "Use one of {}, optionally with `@<account>` or `@auto`.",
        ids.join(", ")
    )
}

/// Kaggle usernames are letters, digits, `-` and `_`; anything else could
/// escape the account folder.
pub fn valid_username(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

// --- CLI ---------------------------------------------------------------------

/// The `kaggle` executable: PATH first, then pip/uv/pipx's `~/.local/bin`.
pub fn find_cli() -> Option<PathBuf> {
    crate::local::shell_env::find_on_path("kaggle").or_else(|| {
        crate::config::home_dir().and_then(|home| {
            crate::local::shell_env::find_in_dir(&home.join(".local/bin"), "kaggle")
        })
    })
}

pub const INSTALL_HINT: &str = "The Kaggle CLI is not installed. Install it with `uv tool install kaggle` (or `pipx install kaggle`, or `pip install --user kaggle`), then add an account.";
pub const ADD_ACCOUNT_HINT: &str = "Add a Kaggle account: create an API token at https://www.kaggle.com/settings/api, then run `orx compute connect kaggle` or paste it in Settings → Compute → Kaggle.";
/// The CLI that follows kernel logs live and reads `machine_shape`.
const MIN_MAJOR_VERSION: u32 = 2;

/// Install commands the settings card offers, most recommended first.
pub const INSTALL_COMMANDS: &[&str] = &[
    "uv tool install kaggle",
    "pipx install kaggle",
    "pip install --user kaggle",
];

/// Credentials the CLI would read from its own `~/.kaggle`, which an account
/// can be imported from.
pub const CREDENTIAL_FILES: &[(&str, &str)] = &[
    ("access_token", "token"),
    ("access_token.txt", "token"),
    ("kaggle.json", "key"),
    ("credentials.json", "oauth"),
];

async fn cli_version(path: &Path) -> Option<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(20),
        crate::process::tokio_command(path)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// `Kaggle CLI 2.2.4` / `Kaggle API 1.6.17` → its major version.
fn major_version(version: &str) -> Option<u32> {
    version
        .split_whitespace()
        .last()?
        .split('.')
        .next()?
        .parse()
        .ok()
}

// --- accounts ------------------------------------------------------------------

fn root() -> PathBuf {
    crate::store::data_dir().join("kaggle")
}

fn accounts_file() -> PathBuf {
    root().join("accounts.json")
}

/// The folder the CLI uses as its home for one account.
pub fn account_home(username: &str) -> PathBuf {
    root().join("accounts").join(username)
}

fn config_dir(home: &Path) -> PathBuf {
    home.join(".kaggle")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountsFile {
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub accounts: Vec<StoredAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAccount {
    pub username: String,
    /// `token` (API token), `key` (legacy kaggle.json), or `oauth`.
    pub method: String,
    pub added_at: i64,
}

pub fn load_accounts() -> AccountsFile {
    let mut file: AccountsFile = std::fs::read(accounts_file())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    file.accounts
        .retain(|a| valid_username(&a.username) && config_dir(&account_home(&a.username)).is_dir());
    if file
        .active
        .as_ref()
        .is_none_or(|active| !file.accounts.iter().any(|a| &a.username == active))
    {
        file.active = file.accounts.first().map(|a| a.username.clone());
    }
    file
}

fn save_accounts(file: &AccountsFile) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(file)?;
    std::fs::create_dir_all(root())?;
    crate::local::git::atomic_write_with_mode(&accounts_file(), &bytes, Some(0o600))?;
    Ok(())
}

/// The account a run on `choice` uses.
pub async fn resolve_account(choice: &AccountChoice, kind: &str) -> Result<String> {
    let file = load_accounts();
    if file.accounts.is_empty() {
        return Err(anyhow!("{ADD_ACCOUNT_HINT}"));
    }
    match choice {
        AccountChoice::Active => file.active.ok_or_else(|| anyhow!("{ADD_ACCOUNT_HINT}")),
        AccountChoice::Named(name) => file
            .accounts
            .iter()
            .find(|a| a.username.eq_ignore_ascii_case(name))
            .map(|a| a.username.clone())
            .ok_or_else(|| {
                anyhow!(
                    "No saved Kaggle account '{name}'. Saved accounts: {}.",
                    file.accounts
                        .iter()
                        .map(|a| a.username.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }),
        AccountChoice::Auto => {
            let statuses = accounts(false).await;
            pick_auto(&statuses, kind)
                .or(file.active)
                .ok_or_else(|| anyhow!("{ADD_ACCOUNT_HINT}"))
        }
    }
}

/// The account with the most hours left for `kind` (`gpu`/`tpu`); any
/// account for CPU runs, which use no quota.
fn pick_auto(statuses: &[AccountStatus], kind: &str) -> Option<String> {
    let remaining = |status: &AccountStatus| -> f64 {
        let quota = status.quota.as_ref();
        match kind {
            "gpu" => quota.and_then(|q| q.gpu.as_ref()),
            "tpu" => quota.and_then(|q| q.tpu.as_ref()),
            _ => return f64::INFINITY,
        }
        .map_or(-1.0, |line| line.remaining_hours)
    };
    statuses
        .iter()
        .filter(|s| s.error.is_none())
        .max_by(|a, b| remaining(a).total_cmp(&remaining(b)))
        .map(|s| s.username.clone())
}

/// A `kaggle` command that sees only the credentials in the account folder `home`.
fn account_command(cli: &Path, home: &Path) -> std::process::Command {
    let mut command = crate::process::command(cli);
    for (key, value) in account_env(home) {
        command.env(key, value);
    }
    for key in SCRUBBED_ENV {
        command.env_remove(key);
    }
    command
}

/// [`account_command`] for orx's own calls: no terminal input, killed with its caller.
pub fn command(cli: &Path, home: &Path) -> tokio::process::Command {
    let mut command: tokio::process::Command = account_command(cli, home).into();
    command
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    command
}

/// Runs `kaggle <args>` as a saved account, attached to this terminal, and
/// returns its exit code. `account` names a saved account; `None` is the active one.
pub async fn passthrough(account: Option<&str>, args: &[String]) -> Result<i32> {
    let cli = find_cli().ok_or_else(|| anyhow!("{INSTALL_HINT}"))?;
    let choice = account.map_or(AccountChoice::Active, |name| {
        AccountChoice::Named(name.to_string())
    });
    let username = resolve_account(&choice, "cpu").await?;
    let mut command: tokio::process::Command =
        account_command(&cli, &account_home(&username)).into();
    let status = command
        .args(args)
        .status()
        .await
        .map_err(|e| anyhow!("Could not run the Kaggle CLI at {}: {e}", cli.display()))?;
    Ok(exit_code(status))
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

/// Environment the CLI reads credentials from; removed so the account folder
/// is the only source.
const SCRUBBED_ENV: &[&str] = &["KAGGLE_API_TOKEN", "KAGGLE_USERNAME", "KAGGLE_KEY"];

/// `HOME`/`KAGGLE_CONFIG_DIR` point at the account folder. A `pip install
/// --user` CLI finds its packages through `HOME`, so the real user base stays.
fn account_env(home: &Path) -> Vec<(&'static str, String)> {
    let home_str = home.to_string_lossy().into_owned();
    let mut env = vec![
        ("HOME", home_str.clone()),
        ("USERPROFILE", home_str),
        (
            "KAGGLE_CONFIG_DIR",
            config_dir(home).to_string_lossy().into_owned(),
        ),
    ];
    if std::env::var_os("PYTHONUSERBASE").is_none() {
        if let Some(real) = crate::config::home_dir() {
            env.push((
                "PYTHONUSERBASE",
                real.join(".local").to_string_lossy().into_owned(),
            ));
        }
    }
    env
}

const CLI_TIMEOUT: Duration = Duration::from_secs(45);

async fn run_cli(cli: &Path, home: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let output = tokio::time::timeout(CLI_TIMEOUT, command(cli, home).args(args).output())
        .await
        .map_err(|_| "The Kaggle CLI did not answer in time.".to_string())?
        .map_err(|e| format!("Could not run the Kaggle CLI: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(cli_error(&stderr, &stdout))
}

/// The CLI's own last error line, or a sign-in hint for an auth failure.
fn cli_error(stderr: &str, stdout: &str) -> String {
    // The CLI prints its error to stderr after any stdout, so it reads last.
    let text = format!("{stdout}\n{stderr}");
    let lower = text.to_ascii_lowercase();
    if lower.contains("authentication required")
        || lower.contains("401")
        || lower.contains("unauthorized")
        || lower.contains("invalid credentials")
    {
        return "Kaggle did not accept these credentials. Check the token (or create a new one at https://www.kaggle.com/settings/api) and add the account again.".into();
    }
    text.lines()
        .map(str::trim)
        .filter(|line| !is_version_warning(line))
        .rfind(|line| !line.is_empty())
        .map(|line| line.chars().take(300).collect())
        .unwrap_or_else(|| "The Kaggle CLI failed without a message.".into())
}

/// The notice the CLI prints on every call once Kaggle publishes a newer
/// release; it never explains a failure.
fn is_version_warning(line: &str) -> bool {
    line.starts_with("Warning: Looks like you're using an outdated `kaggle` version")
}

/// A new account's credentials, as the user pasted them.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewAccount {
    /// Required with a legacy key; read from the CLI for an API token.
    #[serde(default)]
    pub username: Option<String>,
    /// An API token from kaggle.com/settings/api.
    #[serde(default)]
    pub token: Option<String>,
    /// A legacy API key (the `key` in kaggle.json).
    #[serde(default)]
    pub key: Option<String>,
    /// A whole kaggle.json, `{"username": ..., "key": ...}`.
    #[serde(default)]
    pub kaggle_json: Option<String>,
}

fn write_private(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    crate::local::git::atomic_write_with_mode(path, contents, Some(0o600))?;
    Ok(())
}

fn create_private_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir)?;
    Ok(())
}

fn pending_home() -> PathBuf {
    let nonce: String = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    root().join("accounts").join(format!(".pending-{nonce}"))
}

/// Validate pasted credentials with the CLI and save them as an account.
pub async fn add_account(new: NewAccount) -> Result<AccountStatus> {
    let cli = find_cli().ok_or_else(|| anyhow!("{INSTALL_HINT}"))?;
    let home = pending_home();
    let dir = config_dir(&home);
    let username = new
        .username
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty());
    if let Some(name) = username {
        if !valid_username(name) {
            return Err(anyhow!("'{name}' is not a Kaggle username."));
        }
    }
    let (method, username) = if let Some(json_text) =
        new.kaggle_json.as_deref().filter(|t| !t.trim().is_empty())
    {
        let parsed: Value = serde_json::from_str(json_text.trim()).map_err(|_| {
            anyhow!("That is not a kaggle.json file: it needs \"username\" and \"key\".")
        })?;
        let (Some(user), Some(key)) = (parsed["username"].as_str(), parsed["key"].as_str()) else {
            return Err(anyhow!(
                "That is not a kaggle.json file: it needs \"username\" and \"key\"."
            ));
        };
        if !valid_username(user) {
            return Err(anyhow!("'{user}' is not a Kaggle username."));
        }
        write_private(
            &dir.join("kaggle.json"),
            &serde_json::to_vec(&json!({"username": user, "key": key.trim()}))?,
        )?;
        ("key", Some(user.to_string()))
    } else if let Some(token) = new
        .token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        write_private(&dir.join("access_token"), token.as_bytes())?;
        ("token", username.map(str::to_string))
    } else if let Some(key) = new.key.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        let user =
            username.ok_or_else(|| anyhow!("A legacy API key needs the Kaggle username too."))?;
        write_private(
            &dir.join("kaggle.json"),
            &serde_json::to_vec(&json!({"username": user, "key": key}))?,
        )?;
        ("key", Some(user.to_string()))
    } else {
        return Err(anyhow!(
            "Paste an API token, a kaggle.json, or a username and legacy key."
        ));
    };
    let result = finish_pending(&cli, &home, method, username).await;
    let _ = std::fs::remove_dir_all(&home);
    result
}

/// Copy the credentials the CLI already uses from `~/.kaggle` into an account.
pub async fn import_cli_account() -> Result<AccountStatus> {
    let cli = find_cli().ok_or_else(|| anyhow!("{INSTALL_HINT}"))?;
    let (source, method) = cli_credentials()
        .ok_or_else(|| anyhow!("The Kaggle CLI has no saved sign-in in ~/.kaggle to import."))?;
    let home = pending_home();
    let name = source
        .file_name()
        .map(|n| n.to_string_lossy().replace(".txt", ""))
        .unwrap_or_default();
    let bytes = std::fs::read(&source)?;
    write_private(&config_dir(&home).join(name), &bytes)?;
    let result = finish_pending(&cli, &home, method, None).await;
    let _ = std::fs::remove_dir_all(&home);
    result
}

/// The CLI's own saved sign-in, if any (never its contents).
pub fn cli_credentials() -> Option<(PathBuf, &'static str)> {
    let real = crate::config::home_dir()?;
    let mut dirs = vec![real.join(".kaggle")];
    if let Some(dir) = std::env::var_os("KAGGLE_CONFIG_DIR") {
        dirs.insert(0, PathBuf::from(dir));
    }
    dirs.push(real.join(".config/kaggle"));
    dirs.iter().find_map(|dir| {
        CREDENTIAL_FILES.iter().find_map(|(name, method)| {
            let path = dir.join(name);
            path.is_file().then_some((path, *method))
        })
    })
}

/// Ask the CLI who the credentials belong to, then move the pending folder
/// into place under that username.
async fn finish_pending(
    cli: &Path,
    home: &Path,
    method: &str,
    username: Option<String>,
) -> Result<AccountStatus> {
    let config = run_cli(cli, home, &["config", "view"])
        .await
        .map_err(|e| anyhow!("{e}"))?;
    let reported = config_username(&config);
    let username = match (reported, username) {
        (Some(reported), Some(given)) if !reported.eq_ignore_ascii_case(&given) => {
            return Err(anyhow!(
                "These credentials belong to Kaggle user '{reported}', not '{given}'."
            ));
        }
        (Some(reported), _) => reported,
        (None, Some(given)) => given,
        (None, None) => {
            return Err(anyhow!(
                "The Kaggle CLI could not tell whose credentials these are. Enter the Kaggle username too."
            ))
        }
    };
    if !valid_username(&username) {
        return Err(anyhow!("'{username}' is not a Kaggle username."));
    }
    // Credentials are only accepted once Kaggle has answered with them.
    let quota = read_quota(cli, home).await.map_err(|e| anyhow!("{e}"))?;

    let target = account_home(&username);
    let _ = std::fs::remove_dir_all(&target);
    if let Some(parent) = target.parent() {
        create_private_dir(parent)?;
    }
    std::fs::rename(home, &target)
        .map_err(|e| anyhow!("Could not save the Kaggle account: {e}"))?;

    let mut file = load_accounts();
    file.accounts.retain(|a| a.username != username);
    file.accounts.push(StoredAccount {
        username: username.clone(),
        method: method.to_string(),
        added_at: crate::store::now_ms(),
    });
    if file.active.is_none() {
        file.active = Some(username.clone());
    }
    save_accounts(&file)?;
    invalidate().await;
    Ok(AccountStatus {
        active: file.active.as_deref() == Some(username.as_str()),
        username,
        method: method.to_string(),
        quota,
        error: None,
    })
}

/// `- username: alice` from `kaggle config view`.
fn config_username(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let value = line.trim().strip_prefix("- username:")?.trim();
        (valid_username(value) && value != "None").then(|| value.to_string())
    })
}

pub async fn remove_account(username: &str) -> Result<()> {
    let mut file = load_accounts();
    if !file.accounts.iter().any(|a| a.username == username) {
        return Err(anyhow!("No saved Kaggle account '{username}'."));
    }
    file.accounts.retain(|a| a.username != username);
    if file.active.as_deref() == Some(username) {
        file.active = file.accounts.first().map(|a| a.username.clone());
    }
    save_accounts(&file)?;
    let _ = std::fs::remove_dir_all(account_home(username));
    invalidate().await;
    Ok(())
}

pub async fn set_active(username: &str) -> Result<()> {
    let mut file = load_accounts();
    let found = file
        .accounts
        .iter()
        .find(|a| a.username.eq_ignore_ascii_case(username))
        .map(|a| a.username.clone())
        .ok_or_else(|| anyhow!("No saved Kaggle account '{username}'."))?;
    file.active = Some(found);
    save_accounts(&file)?;
    invalidate().await;
    Ok(())
}

/// Sign in through the CLI's browser flow into a fresh account folder.
/// Interactive: the CLI prints a URL and reads the code from the terminal.
pub async fn login_interactive() -> Result<AccountStatus> {
    let cli = find_cli().ok_or_else(|| anyhow!("{INSTALL_HINT}"))?;
    let home = pending_home();
    create_private_dir(&config_dir(&home))?;
    let mut login = command(&cli, &home);
    login
        .args(["auth", "login", "--no-launch-browser"])
        .stdin(std::process::Stdio::inherit());
    let status = login.status().await?;
    let result = if status.success() && config_dir(&home).join("credentials.json").is_file() {
        finish_pending(&cli, &home, "oauth", None).await
    } else {
        Err(anyhow!("The Kaggle sign-in did not finish ({status})."))
    };
    let _ = std::fs::remove_dir_all(&home);
    result
}

// --- quota and status ------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Quota {
    pub gpu: Option<QuotaLine>,
    pub tpu: Option<QuotaLine>,
    /// When the weekly quota resets, as Kaggle reports it.
    pub refresh_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaLine {
    pub used_hours: f64,
    pub remaining_hours: f64,
    pub total_hours: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub username: String,
    pub method: String,
    pub active: bool,
    /// `None` when the CLI is too old for `kaggle quota` or Kaggle did not say.
    pub quota: Option<Quota>,
    /// Why the account could not be checked.
    pub error: Option<String>,
}

async fn read_quota(cli: &Path, home: &Path) -> std::result::Result<Option<Quota>, String> {
    match run_cli(cli, home, &["quota", "--format", "json"]).await {
        Ok(text) => Ok(parse_quota(&text)),
        // An older CLI has no `quota`; prove the credentials another way.
        Err(error) if error.contains("invalid choice") => run_cli(
            cli,
            home,
            &["kernels", "list", "--mine", "--page-size", "1"],
        )
        .await
        .map(|_| None),
        Err(error) => Err(error),
    }
}

fn hours(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().trim_end_matches('h').trim().parse().ok(),
        _ => None,
    }
}

fn parse_quota(text: &str) -> Option<Quota> {
    let start = text.find('[')?;
    let rows: Vec<Value> = serde_json::from_str(text[start..].trim()).ok()?;
    let mut quota = Quota {
        gpu: None,
        tpu: None,
        refresh_at: None,
    };
    for row in rows {
        let line = (|| {
            let used = hours(&row["used"])?;
            let total = hours(&row["total"])?;
            let remaining = hours(&row["remaining"]).unwrap_or((total - used).max(0.0));
            Some(QuotaLine {
                used_hours: used,
                remaining_hours: remaining,
                total_hours: total,
            })
        })();
        match row["resource"]
            .as_str()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("gpu") => quota.gpu = line,
            Some("tpu") => quota.tpu = line,
            _ => {}
        }
        if quota.refresh_at.is_none() {
            quota.refresh_at = row["refreshAt"]
                .as_str()
                .or(row["refresh_at"].as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
    }
    (quota.gpu.is_some() || quota.tpu.is_some()).then_some(quota)
}

/// The settings page re-reads accounts on every open; quota moves slowly.
const ACCOUNTS_TTL: Duration = Duration::from_secs(60);

type AccountsCache = Mutex<Option<(Instant, Vec<AccountStatus>)>>;

fn cache() -> &'static AccountsCache {
    static CACHE: OnceLock<AccountsCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

pub async fn invalidate() {
    *cache().lock().await = None;
}

/// Every saved account with its weekly quota, checked in parallel.
pub async fn accounts(force: bool) -> Vec<AccountStatus> {
    let file = load_accounts();
    let Some(cli) = find_cli() else {
        return file
            .accounts
            .iter()
            .map(|a| AccountStatus {
                username: a.username.clone(),
                method: a.method.clone(),
                active: file.active.as_deref() == Some(a.username.as_str()),
                quota: None,
                error: None,
            })
            .collect();
    };
    let mut cached = cache().lock().await;
    if !force {
        if let Some((at, statuses)) = cached.as_ref() {
            if at.elapsed() < ACCOUNTS_TTL {
                return statuses
                    .iter()
                    .cloned()
                    .map(|mut s| {
                        s.active = file.active.as_deref() == Some(s.username.as_str());
                        s
                    })
                    .collect();
            }
        }
    }
    let checks = file.accounts.iter().map(|account| {
        let cli = cli.clone();
        let active = file.active.as_deref() == Some(account.username.as_str());
        async move {
            let home = account_home(&account.username);
            let (quota, error) = match read_quota(&cli, &home).await {
                Ok(quota) => (quota, None),
                Err(error) => (None, Some(error)),
            };
            AccountStatus {
                username: account.username.clone(),
                method: account.method.clone(),
                active,
                quota,
                error,
            }
        }
    });
    let statuses = futures::future::join_all(checks).await;
    *cached = Some((Instant::now(), statuses.clone()));
    statuses
}

/// A kernel that is queued or running on one of the saved accounts, whether
/// orx started it or not.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveKernel {
    pub account: String,
    /// `owner/slug`.
    pub kernel: String,
    pub title: String,
    /// `queued` or `running`.
    pub status: String,
    pub last_run_time: Option<String>,
    pub url: String,
}

/// Kernels a session can still be live on are among the most recently run.
const LIVE_SCAN_DEPTH: &str = "5";
const LIVE_TTL: Duration = Duration::from_secs(30);

type LiveCache = Mutex<Option<(Instant, Vec<LiveKernel>)>>;

fn live_cache() -> &'static LiveCache {
    static CACHE: OnceLock<LiveCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// `[{"ref": "user/slug", "title": ..., "lastRunTime": ...}]`, possibly after
/// a "Next Page Token" line.
fn parse_kernel_list(text: &str) -> Vec<(String, String, Option<String>)> {
    let Some(start) = text.find('[') else {
        return Vec::new();
    };
    let rows: Vec<Value> = serde_json::from_str(text[start..].trim()).unwrap_or_default();
    rows.iter()
        .filter_map(|row| {
            let kernel = row["ref"].as_str()?.trim_start_matches('/').to_string();
            kernel.contains('/').then(|| {
                let title = row["title"].as_str().unwrap_or(&kernel).to_string();
                let last = row["lastRunTime"].as_str().map(str::to_string);
                (kernel, title, last)
            })
        })
        .collect()
}

/// `user/slug has status "KernelWorkerStatus.RUNNING"` -> `running`.
fn parse_kernel_state(text: &str) -> Option<String> {
    let rest = &text[text.find("has status \"")? + "has status \"".len()..];
    let status = &rest[..rest.find('"')?];
    Some(status.rsplit('.').next()?.to_ascii_lowercase())
}

/// Queued and running kernels across every saved account.
pub async fn live_kernels(force: bool) -> Vec<LiveKernel> {
    let Some(cli) = find_cli() else {
        return Vec::new();
    };
    let mut cached = live_cache().lock().await;
    if !force {
        if let Some((at, kernels)) = cached.as_ref() {
            if at.elapsed() < LIVE_TTL {
                return kernels.clone();
            }
        }
    }
    let file = load_accounts();
    let scans = file.accounts.iter().map(|account| {
        let cli = cli.clone();
        let username = account.username.clone();
        async move {
            let home = account_home(&username);
            let listed = run_cli(
                &cli,
                &home,
                &[
                    "kernels",
                    "list",
                    "--mine",
                    "--sort-by",
                    "dateRun",
                    "--page-size",
                    LIVE_SCAN_DEPTH,
                    "--format",
                    "json",
                ],
            )
            .await
            .map(|text| parse_kernel_list(&text))
            .unwrap_or_default();
            let checks = listed.into_iter().map(|(kernel, title, last_run_time)| {
                let cli = cli.clone();
                let home = home.clone();
                let account = username.clone();
                async move {
                    let text = run_cli(&cli, &home, &["kernels", "status", &kernel])
                        .await
                        .ok()?;
                    let status = parse_kernel_state(&text)?;
                    let status = match status.as_str() {
                        "running" => "running",
                        "queued" | "new_script" => "queued",
                        _ => return None,
                    };
                    Some(LiveKernel {
                        account,
                        url: format!("https://www.kaggle.com/code/{kernel}"),
                        kernel,
                        title,
                        status: status.to_string(),
                        last_run_time,
                    })
                }
            });
            futures::future::join_all(checks)
                .await
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
        }
    });
    let kernels: Vec<LiveKernel> = futures::future::join_all(scans)
        .await
        .into_iter()
        .flatten()
        .collect();
    *cached = Some((Instant::now(), kernels.clone()));
    kernels
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub supported_os: bool,
    pub cli_path: Option<String>,
    pub cli_version: Option<String>,
    /// The CLI predates live logs and accelerator choice; runs still work but
    /// stream their log only at the end.
    pub cli_outdated: bool,
    pub install_commands: &'static [&'static str],
    pub active: Option<String>,
    pub account_count: usize,
    /// The Kaggle CLI has its own sign-in in `~/.kaggle` that can be imported.
    pub importable: bool,
    pub ready: bool,
    pub error: Option<String>,
    pub default_flavor: &'static str,
    pub accelerators: &'static [Accelerator],
    pub pinned_torch: Value,
}

/// Readiness without touching the network.
pub async fn status() -> Status {
    let supported_os = cfg!(unix);
    let cli = find_cli();
    let cli_version = match &cli {
        Some(path) => cli_version(path).await,
        None => None,
    };
    let cli_outdated = cli_version
        .as_deref()
        .and_then(major_version)
        .is_some_and(|major| major < MIN_MAJOR_VERSION);
    let file = load_accounts();
    let importable = cli_credentials().is_some();
    let error = if !supported_os {
        Some(
            "The Kaggle backend runs on Linux and macOS; on Windows, run orx inside WSL."
                .to_string(),
        )
    } else if cli.is_none() {
        Some(INSTALL_HINT.to_string())
    } else if file.accounts.is_empty() {
        Some(ADD_ACCOUNT_HINT.to_string())
    } else {
        None
    };
    Status {
        supported_os,
        cli_path: cli.map(|p| p.to_string_lossy().into_owned()),
        cli_version,
        cli_outdated,
        install_commands: INSTALL_COMMANDS,
        active: file.active.clone(),
        account_count: file.accounts.len(),
        importable,
        ready: error.is_none(),
        error,
        default_flavor: DEFAULT_FLAVOR,
        accelerators: ACCELERATORS,
        pinned_torch: torch_pins(),
    }
}

/// Configured: the CLI is installed and at least one account is saved.
pub fn configured() -> bool {
    find_cli().is_some() && !load_accounts().accounts.is_empty()
}

/// The executable when Kaggle is usable, else the reason it isn't.
pub async fn preflight() -> Result<PathBuf> {
    let status = status().await;
    match (status.error, status.cli_path) {
        (None, Some(path)) => Ok(PathBuf::from(path)),
        (Some(error), _) => Err(anyhow!("{error}")),
        (None, None) => Err(anyhow!("{INSTALL_HINT}")),
    }
}

// --- run controller ------------------------------------------------------------------

/// Kernel and dataset slugs for a run; short, lowercase, and unique per run.
pub fn run_slug(run_id: &str) -> String {
    let id: String = run_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect::<String>()
        .to_ascii_lowercase();
    format!("orx-run-{id}")
}

fn dataset_slug(run_id: &str) -> String {
    run_slug(run_id).replacen("orx-run-", "orx-src-", 1)
}

pub const CONTROLLER_FILE: &str = "kaggle-controller.sh";
pub const KERNEL_DIR: &str = "kaggle-kernel";
pub const DATASET_DIR: &str = "kaggle-dataset";
pub const OUTPUT_DIR: &str = "kaggle-output";
const DRIVER_FILE: &str = "orx_driver.py";
const ARCHIVE_FILE: &str = "source.orxsrc";
const EXIT_SENTINEL: &str = "__ORX_EXIT_CODE__=";

pub struct RunSpec<'a> {
    pub cli: &'a Path,
    pub username: &'a str,
    pub run_id: &'a str,
    pub flavor: &'a Flavor,
    pub run_command: &'a str,
    pub timeout_secs: u64,
    /// Synced secrets the run does not get: a kernel's source is stored on
    /// Kaggle, so orx never writes secrets into it. Names only.
    pub skipped_env: Vec<String>,
}

/// The controller, kernel folder, and dataset metadata, as paths relative to
/// the run dir and their contents. The source archive goes beside them as
/// [`archive_path`].
pub fn run_files(spec: &RunSpec<'_>) -> Result<Vec<(String, String)>> {
    let dataset = dataset_slug(spec.run_id);
    Ok(vec![
        (
            format!("{DATASET_DIR}/dataset-metadata.json"),
            serde_json::to_string_pretty(&json!({
                "title": dataset,
                "id": format!("{}/{dataset}", spec.username),
                "licenses": [{"name": "CC0-1.0"}],
            }))?,
        ),
        (
            format!("{KERNEL_DIR}/kernel-metadata.json"),
            serde_json::to_string_pretty(&kernel_metadata(spec))?,
        ),
        (
            format!("{KERNEL_DIR}/{DRIVER_FILE}"),
            driver_source(
                spec.run_command,
                spec.timeout_secs,
                &spec.flavor.accelerator,
            ),
        ),
        (CONTROLLER_FILE.to_string(), controller_script(spec)),
    ])
}

/// Where the source snapshot goes in the run dir. An unknown extension:
/// Kaggle unpacks .zip/.tar uploads, which would lose the snapshot's own file
/// modes.
pub fn archive_path() -> String {
    format!("{DATASET_DIR}/{ARCHIVE_FILE}")
}

fn kernel_metadata(spec: &RunSpec<'_>) -> Value {
    let slug = run_slug(spec.run_id);
    let a = &spec.flavor.accelerator;
    let mut meta = json!({
        "id": format!("{}/{slug}", spec.username),
        "title": slug,
        "code_file": DRIVER_FILE,
        "language": "python",
        "kernel_type": "script",
        "is_private": true,
        "enable_gpu": a.kind == "gpu",
        "enable_tpu": a.kind == "tpu",
        "enable_internet": true,
        "dataset_sources": [format!("{}/{}", spec.username, dataset_slug(spec.run_id))],
        "competition_sources": [],
        "kernel_sources": [],
        "model_sources": [],
    });
    if !a.machine_shape.is_empty() {
        meta["machine_shape"] = json!(a.machine_shape);
    }
    meta
}

/// The bash controller that drives one run (see the module docs).
pub fn controller_script(spec: &RunSpec<'_>) -> String {
    use crate::jobs::ssh::sh_quote;
    let home = account_home(spec.username);
    let env = account_env(&home)
        .into_iter()
        .map(|(key, value)| format!("export {key}={}", sh_quote(&value)))
        .collect::<Vec<_>>()
        .join("\n");
    let slug = run_slug(spec.run_id);
    format!(
        r#"#!/usr/bin/env bash
# Generated by orx: runs one experiment as a private Kaggle kernel.
set -u
kaggle={cli}
{env}
unset {scrubbed}
base_slug={slug}
kernel={owner}/$base_slug
dataset={owner}/{dataset}
url="https://www.kaggle.com/code/$kernel"
poll=${{ORX_KAGGLE_POLL_SECS:-15}}
queue_poll=${{ORX_KAGGLE_POLL_SECS:-10}}
queue_limit=${{ORX_KAGGLE_QUEUE_SECS:-{queue_secs}}}
queue_tries=${{ORX_KAGGLE_QUEUE_TRIES:-{queue_tries}}}
pushed=0
finished=0
follower=""
{deadline}stop_follower() {{
  if [ -n "$follower" ] && kill -0 "$follower" 2>/dev/null; then
    [ -s .kaggle-follower ] && kill "$(cat .kaggle-follower)" 2>/dev/null
    kill "$follower" 2>/dev/null
  fi
  follower=""
}}
cleanup() {{
  stop_follower
  if [ "$pushed" = 1 ] && [ "$finished" = 0 ]; then
    echo "[orx] Stopped following the Kaggle kernel. It keeps running until it ends or reaches its {timeout}s limit; stop it sooner at $url"
  fi
  deadline 120 "$kaggle" datasets delete "$dataset" -y </dev/null >/dev/null 2>&1 \
    || echo "[orx] Could not delete the source dataset; remove it at https://www.kaggle.com/datasets/$dataset"
}}
trap cleanup EXIT
trap 'exit 143' TERM INT HUP

# "user/slug has status "KernelWorkerStatus.RUNNING"" -> running
kernel_state() {{
  deadline 120 "$kaggle" kernels status "$kernel" </dev/null 2>/dev/null \
    | sed -n 's/.*has status "\([^"]*\)".*/\1/p' | head -n 1 \
    | sed 's/.*\.//' | tr '[:upper:]' '[:lower:]'
}}

echo "[orx] Kaggle account: {owner}"
{skipped}echo "[orx] Uploading the source snapshot as a private dataset"
if ! "$kaggle" datasets create -p {dataset_dir} -q </dev/null; then
  echo "[orx] Kaggle refused the source dataset. Check the account's credentials with: orx compute test kaggle"
  exit 1
fi
ready=0
for _ in $(seq 1 180); do
  state=$(deadline 120 "$kaggle" datasets status "$dataset" </dev/null 2>/dev/null | tr '[:upper:]' '[:lower:]')
  case "$state" in
    *ready*) ready=1; break ;;
    *error*) break ;;
  esac
  sleep 5
done
if [ "$ready" != 1 ]; then
  echo "[orx] Kaggle did not finish processing the source dataset."
  exit 1
fi

push_kernel() {{
  if ! "$kaggle" kernels push -p {kernel_dir} -t {timeout} </dev/null; then
    echo "[orx] Kaggle refused the kernel. GPUs and internet access need a phone-verified Kaggle account, and the weekly GPU/TPU quota may be used up (orx compute show kaggle).{push_hint}"
    exit 1
  fi
  pushed=1
  pushed_at=$SECONDS
  echo "[orx] Kernel: $url"
}}

# Kaggle can leave a kernel queued for a long time when the accelerator is
# short. A kernel that has not started within $queue_limit seconds is deleted
# and pushed again under a fresh slug (a deleted kernel's slug may not be
# reusable), at most $queue_tries times in all.
cp {kernel_dir}/kernel-metadata.json .kaggle-kernel-metadata.json
attempt=1
relaunch() {{
  local waited=$(( (SECONDS - pushed_at) / 60 ))
  if [ "$attempt" -ge "$queue_tries" ]; then
    echo "[orx] Kaggle did not start the kernel after $attempt tries of $waited minutes each in its queue."
    if deadline 120 "$kaggle" kernels delete "$kernel" -y </dev/null >/dev/null 2>&1; then
      pushed=0
    else
      echo "[orx] Could not delete the queued kernel; stop it at $url"
    fi
    echo "Kaggle kept the kernel queued without starting it, $attempt times for $waited minutes each: no {label} was free. Run again later, or pick another flavor (orx compute show kaggle)." > {reason_file}
    exit 1
  fi
  echo "[orx] The kernel waited $waited minutes in Kaggle's queue without starting; {label} may be short. Cancelling it and starting again (try $((attempt + 1)) of $queue_tries)."
  if ! deadline 120 "$kaggle" kernels delete "$kernel" -y </dev/null >/dev/null 2>&1; then
    # Pushing beside a kernel that may still start would spend quota twice.
    echo "[orx] Could not cancel the queued kernel, so orx keeps waiting for it instead of starting a second one. Stop it at $url"
    pushed_at=$SECONDS
    return
  fi
  attempt=$((attempt + 1))
  kernel={owner}/$base_slug-r$attempt
  url="https://www.kaggle.com/code/$kernel"
  sed "s/$base_slug/$base_slug-r$attempt/g" .kaggle-kernel-metadata.json > {kernel_dir}/kernel-metadata.json
  push_kernel
}}

echo "[orx] Starting a Kaggle kernel: {label}"
push_kernel

state=""
misses=0
while :; do
  current=$(kernel_state)
  case "$current" in
    running|complete|error|cancel_requested|cancel_acknowledged) state="$current"; break ;;
    queued|new_script)
      [ "$state" = queued ] || echo "[orx] Waiting in Kaggle's queue"
      state=queued; misses=0
      if [ $((SECONDS - pushed_at)) -ge "$queue_limit" ]; then
        relaunch
        state=""
      fi ;;
    *)
      misses=$((misses + 1))
      if [ "$misses" -ge 60 ]; then
        echo "[orx] Lost contact with Kaggle while waiting for the kernel to start."
        exit 1
      fi ;;
  esac
  sleep "$queue_poll"
done

# The log stream can stay open after the kernel ends, or stall on a dropped
# connection, so it runs beside the loop and the kernel's own state decides
# when the run is over.
rm -f .kaggle-exit .kaggle-offline .kaggle-follower
follow_log() {{
  sh -c 'echo "$$" > .kaggle-follower; exec "$@"' sh "$kaggle" kernels logs "$kernel" --follow </dev/null 2>/dev/null \
    | while IFS= read -r line || [ -n "$line" ]; do
      case "$line" in
        *{sentinel}*) line="${{line##*{sentinel}}}"; echo "${{line%%[!0-9]*}}" > .kaggle-exit ;;
        *) case "$line" in *"{offline_marker}"*) : > .kaggle-offline ;; esac
           printf '%s\n' "$line" ;;
      esac
    done
}}
if [ "$state" = running ]; then
  follow_log &
  follower=$!
fi

misses=0
lingering=0
while :; do
  state=$(kernel_state)
  case "$state" in
    complete|error|cancel_acknowledged) break ;;
    "")
      misses=$((misses + 1))
      if [ "$misses" -ge 60 ]; then
        echo "[orx] Lost contact with Kaggle while the kernel was running."
        exit 1
      fi ;;
    *) misses=0 ;;
  esac
  if [ -s .kaggle-exit ]; then
    lingering=$((lingering + poll))
    if [ "$lingering" -ge 600 ]; then
      echo "[orx] The run finished, but its Kaggle kernel is still running ($state); stop it at $url"
      break
    fi
  fi
  sleep "$poll"
done
# Let the stream deliver the kernel's last lines before stopping it.
for _ in 1 2 3 4; do
  [ -n "$follower" ] && kill -0 "$follower" 2>/dev/null || break
  [ -s .kaggle-exit ] && break
  sleep "$poll"
done
stop_follower
code=$(cat .kaggle-exit 2>/dev/null)
offline=0
[ -f .kaggle-offline ] && offline=1

echo "[orx] Downloading the kernel's output"
mkdir -p {output_dir}
deadline 3600 "$kaggle" kernels output "$kernel" -p {output_dir} -q </dev/null >/dev/null 2>&1 \
  || echo "[orx] Could not download the kernel's output; it stays at $url"
finished=1
if [ -z "$code" ]; then
  # No live log (an older CLI, or a dropped stream): read the saved one.
  code=$(cat {output_dir}/*.log 2>/dev/null | grep -o '{sentinel}[0-9]*' | tail -n 1 | sed 's/.*=//')
  if [ -n "$code" ]; then
    echo "[orx] The full kernel log is in {output_dir}/{slug}.log"
  fi
  if cat {output_dir}/*.log 2>/dev/null | grep -q "{offline_marker}"; then
    offline=1
  fi
fi
if [ -z "$code" ]; then
  echo "[orx] The Kaggle kernel ended ($state) without reporting the run's exit status. See $url"
  exit 1
fi
# The run's status line in orx shows this instead of a bare exit code.
if [ "$code" = {no_gpu} ]; then
  echo "Kaggle gave the kernel no GPU. {verify}" > {reason_file}
elif [ "$code" = {no_tpu} ]; then
  echo "Kaggle gave the kernel no TPU. An account runs one TPU session at a time, and the weekly TPU quota may be used up (orx compute show kaggle)." > {reason_file}
elif [ "$code" = {stack_failed} ] && [ "$offline" = 1 ]; then
  echo "The kernel could not install the pinned PyTorch stack: it had no internet access. {verify}" > {reason_file}
elif [ "$code" = {stack_failed} ]; then
  echo "The kernel could not install or start the pinned PyTorch stack (torch {torch_version}); the run log says why." > {reason_file}
elif [ "$code" != 0 ] && [ "$offline" = 1 ]; then
  echo "Exited with code $code; the kernel had no internet access. {verify}" > {reason_file}
fi
exit "$code"
"#,
        cli = sh_quote(&spec.cli.to_string_lossy()),
        env = env,
        scrubbed = SCRUBBED_ENV.join(" "),
        owner = spec.username,
        slug = slug,
        dataset = dataset_slug(spec.run_id),
        timeout = spec.timeout_secs,
        label = spec.flavor.label().replace(['"', '$', '`', '\\'], ""),
        dataset_dir = sh_quote(DATASET_DIR),
        kernel_dir = sh_quote(KERNEL_DIR),
        output_dir = OUTPUT_DIR,
        sentinel = EXIT_SENTINEL,
        skipped = skipped_note(&spec.skipped_env),
        offline_marker = OFFLINE_MARKER,
        no_gpu = NO_GPU_EXIT_CODE,
        no_tpu = NO_TPU_EXIT_CODE,
        stack_failed = TORCH_STACK_EXIT_CODE,
        push_hint = if spec.flavor.accelerator.kind == "tpu" {
            " An account runs one TPU session at a time: wait for its other TPU kernel to end."
        } else {
            ""
        },
        torch_version = TORCH_STACK.torch,
        verify = VERIFY_HINT,
        reason_file = crate::jobs::localbox::FAILURE_REASON_FILE,
        deadline = super::SHELL_DEADLINE,
        queue_secs = QUEUE_LIMIT_SECS,
        queue_tries = QUEUE_TRIES,
    )
}

/// How long a kernel may wait in Kaggle's queue before orx cancels it and
/// pushes it again.
const QUEUE_LIMIT_SECS: u64 = 10 * 60;

/// Pushes per run, the first included, before orx gives up on the queue.
const QUEUE_TRIES: u32 = 6;

fn skipped_note(keys: &[String]) -> String {
    let keys: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|key| key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .collect();
    if keys.is_empty() {
        return String::new();
    }
    format!(
        "echo \"[orx] Not sent to Kaggle (kernel code is stored there): {}. Runs that need these secrets belong on another backend.\"\n",
        keys.join(", ")
    )
}

/// Exit status the driver reports when Kaggle started the kernel without the
/// GPU it asked for.
pub const NO_GPU_EXIT_CODE: i32 = 98;

pub const NO_TPU_EXIT_CODE: i32 = 95;

pub const TORCH_STACK_EXIT_CODE: i32 = 96;

fn py_bool(value: bool) -> &'static str {
    if value {
        "True"
    } else {
        "False"
    }
}

fn torch_pins() -> Value {
    let stack = &TORCH_STACK;
    json!({
        "torch": stack.torch,
        "torchvision": stack.torchvision,
        "torchaudio": stack.torchaudio,
        "torchTpu": stack.torch_tpu,
        "cudaTag": stack.cuda_tag,
        "cudaIndex": format!("https://download.pytorch.org/whl/{}", stack.cuda_tag),
        "cpuIndex": "https://download.pytorch.org/whl/cpu",
    })
}

/// What the driver prints when the kernel cannot reach the internet.
const OFFLINE_MARKER: &str = "This kernel has no internet access";

/// Kaggle silently drops GPU and internet for accounts without a verified
/// phone number; the kernel still runs, on CPU and offline.
const VERIFY_HINT: &str = "Kaggle grants GPUs and internet access only to phone-verified accounts: verify this account at https://www.kaggle.com/settings and run again.";

/// The kernel's script: finds the mounted snapshot, runs the fixed command,
/// and prints the exit sentinel. The kernel itself always succeeds so its
/// output is kept; the run's status rides on the sentinel.
pub fn driver_source(run_command: &str, timeout_secs: u64, accelerator: &Accelerator) -> String {
    use base64::Engine as _;
    let script = crate::compute::staged_script(run_command);
    let script_b64 = base64::engine::general_purpose::STANDARD.encode(script);
    DRIVER_TEMPLATE
        .replace("__ORX_SCRIPT_B64__", &script_b64)
        .replace("__ORX_SENTINEL__", EXIT_SENTINEL)
        .replace("__ORX_ARCHIVE__", ARCHIVE_FILE)
        .replace("__ORX_TIMEOUT_SECS__", &timeout_secs.to_string())
        .replace("__ORX_WANT_GPU__", py_bool(accelerator.kind == "gpu"))
        .replace("__ORX_WANT_TPU__", py_bool(accelerator.kind == "tpu"))
        .replace("__ORX_NO_GPU_EXIT__", &NO_GPU_EXIT_CODE.to_string())
        .replace("__ORX_NO_TPU_EXIT__", &NO_TPU_EXIT_CODE.to_string())
        .replace("__ORX_STACK_EXIT__", &TORCH_STACK_EXIT_CODE.to_string())
        .replace("__ORX_TORCH_STACK__", accelerator.torch_stack)
        .replace("__ORX_TORCH_PINS__", &torch_pins().to_string())
        .replace("__ORX_VERIFY_HINT__", VERIFY_HINT)
        .replace("__ORX_OFFLINE_MARKER__", OFFLINE_MARKER)
        .replace("__ORX_SETTLE__", super::PY_SETTLE)
}

const DRIVER_TEMPLATE: &str = r#"# Generated by orx: runs one experiment snapshot on Kaggle.
import base64 as _orx_b64
import os as _orx_os
import subprocess as _orx_sp
import sys as _orx_sys
import threading as _orx_threading
__ORX_SETTLE__
ORX_TIMEOUT_SECS = __ORX_TIMEOUT_SECS__
ORX_WANT_GPU = __ORX_WANT_GPU__
ORX_WANT_TPU = __ORX_WANT_TPU__
ORX_NO_GPU_EXIT = __ORX_NO_GPU_EXIT__
ORX_NO_TPU_EXIT = __ORX_NO_TPU_EXIT__
ORX_STACK_EXIT = __ORX_STACK_EXIT__
ORX_TORCH_STACK = "__ORX_TORCH_STACK__"
ORX_TORCH_PINS = __ORX_TORCH_PINS__
ORX_ENV_FILE = "/kaggle/working/orx-env.json"
ORX_VERIFY_HINT = "__ORX_VERIFY_HINT__"


def _orx_find_archive():
    for base, _dirs, files in _orx_os.walk("/kaggle/input"):
        if "__ORX_ARCHIVE__" in files:
            return _orx_os.path.join(base, "__ORX_ARCHIVE__")
    return None


def _orx_gpus():
    try:
        return _orx_sp.run(
            ["nvidia-smi", "--query-gpu=name,memory.total", "--format=csv,noheader"],
            capture_output=True, text=True, timeout=30,
        ).stdout.strip().splitlines()
    except Exception:
        return []


def _orx_tpus():
    import glob
    return sorted(glob.glob("/dev/vfio/[0-9]*")) or sorted(glob.glob("/dev/accel[0-9]*"))


def _orx_version(dist):
    from importlib import metadata
    try:
        return metadata.version(dist)
    except metadata.PackageNotFoundError:
        return None


def _orx_stack_wanted():
    pins = ORX_TORCH_PINS
    tag = pins["cudaTag"] if ORX_TORCH_STACK == "cuda" else "cpu"
    wanted = {name: pins[name] + "+" + tag for name in ("torch", "torchvision", "torchaudio")}
    if ORX_TORCH_STACK == "tpu":
        wanted["torch_tpu"] = pins["torchTpu"]
        return wanted, pins["cpuIndex"]
    return wanted, pins["cudaIndex"]


def _orx_pip(args):
    cmd = [_orx_sys.executable, "-m", "pip"] + args + ["--no-input", "--disable-pip-version-check"]
    print("[orx] $ " + " ".join(cmd[2:]), flush=True)
    proc = _orx_sp.run(cmd, stdout=_orx_sp.PIPE, stderr=_orx_sp.STDOUT, text=True, errors="replace")
    if proc.returncode != 0:
        _orx_sys.stdout.write(proc.stdout[-6000:])
        _orx_sys.stdout.flush()
    return proc.returncode == 0


_ORX_PROBE = r"""
import json, torch
info = {"torch": torch.__version__, "cuda": torch.version.cuda, "accelerator": None, "devices": 0}
if torch.__version__.endswith("+cpu"):
    import torch_tpu
    info["torch_tpu"] = getattr(torch_tpu, "__version__", None)
    if (torch.ones(2, device="tpu") * 2).cpu().tolist() == [2.0, 2.0]:
        info["accelerator"] = "tpu"
        info["devices"] = torch.accelerator.device_count()
if torch.cuda.is_available():
    info["accelerator"] = "cuda"
    info["devices"] = torch.cuda.device_count()
    info["cudnn"] = torch.backends.cudnn.version()
    info["device_names"] = [torch.cuda.get_device_name(i) for i in range(torch.cuda.device_count())]
print("ORX_PROBE=" + json.dumps(info))
"""


def _orx_probe():
    proc = _orx_sp.run(
        [_orx_sys.executable, "-c", _ORX_PROBE],
        stdout=_orx_sp.PIPE, stderr=_orx_sp.STDOUT, text=True, errors="replace", timeout=600,
    )
    for line in proc.stdout.splitlines():
        if line.startswith("ORX_PROBE="):
            import json
            return json.loads(line[len("ORX_PROBE="):]), None
    return None, proc.stdout[-4000:]


def _orx_prepare_stack(env):
    wanted, index = _orx_stack_wanted()
    have = {name: _orx_version(name) for name in wanted}
    if have != wanted:
        print("[orx] Installing the pinned PyTorch stack: " + ", ".join(
            "%s %s" % (name, version) for name, version in wanted.items()), flush=True)
        if ORX_TORCH_STACK == "tpu" and _orx_version("torch_xla") is not None:
            print("[orx] Removing torch_xla %s: it is built for another torch and TorchTPU replaces it." % _orx_version("torch_xla"), flush=True)
            if not _orx_pip(["uninstall", "-y", "torch_xla"]):
                return None, "Could not uninstall torch_xla from the TPU image."
        args = ["install", "--extra-index-url", index] + ["%s==%s" % item for item in wanted.items()]
        if not _orx_pip(args):
            return None, "pip could not install " + ", ".join("%s==%s" % item for item in wanted.items()) + " from " + index + "."
        have = {name: _orx_version(name) for name in wanted}
        if have != wanted:
            return None, "After pip install the kernel has %s, not the pinned %s." % (have, wanted)
    probe, error = _orx_probe()
    if probe is None:
        return None, "The pinned PyTorch stack is installed but does not import:\n" + (error or "")
    want_kind = "cuda" if ORX_TORCH_STACK == "cuda" else "tpu"
    if probe.get("accelerator") != want_kind or not probe.get("devices"):
        return None, "PyTorch %s sees %s device(s) of type %s, not the kernel's %s." % (
            probe.get("torch"), probe.get("devices"), probe.get("accelerator"), want_kind)
    env["ORX_TORCH_STACK"] = ORX_TORCH_STACK
    env["ORX_TORCH_DEVICE"] = want_kind
    env["ORX_DEVICE_COUNT"] = str(probe["devices"])
    env["ORX_DIST_BACKEND"] = "nccl" if want_kind == "cuda" else "tpu_dist"
    env.setdefault("PYTHONHASHSEED", "0")
    if want_kind == "cuda":
        env.setdefault("CUBLAS_WORKSPACE_CONFIG", ":4096:8")
    elif "LD_PRELOAD" not in env:
        import glob
        tcmalloc = sorted(glob.glob("/usr/lib/x86_64-linux-gnu/libtcmalloc*.so.4"))
        if tcmalloc:
            env["LD_PRELOAD"] = tcmalloc[0]
    print("[orx] PyTorch %s on %s %s device(s); ORX_TORCH_DEVICE=%s ORX_DEVICE_COUNT=%s ORX_DIST_BACKEND=%s" % (
        probe["torch"], env["ORX_DEVICE_COUNT"], want_kind, want_kind, env["ORX_DEVICE_COUNT"], env["ORX_DIST_BACKEND"]), flush=True)
    return probe, None


def _orx_write_env(env, probe, gpus, tpus):
    import json, platform
    dists = ("torch", "torchvision", "torchaudio", "torch_tpu", "torch_xla", "libtpu", "jax", "numpy", "transformers", "accelerate")
    record = {
        "torch_stack": ORX_TORCH_STACK or None,
        "pins": ORX_TORCH_PINS if ORX_TORCH_STACK else None,
        "python": platform.python_version(),
        "platform": platform.platform(),
        "packages": {name: _orx_version(name) for name in dists},
        "gpus": gpus,
        "tpu_devices": len(tpus),
        "probe": probe,
        "env": {key: env[key] for key in sorted(env) if key.startswith(("ORX_", "TPU_", "PJRT_", "XLA_", "TORCH_TPU_", "CUBLAS_", "PYTHONHASHSEED", "CUDA_VISIBLE", "LD_PRELOAD"))},
    }
    try:
        with open(ORX_ENV_FILE, "w") as out:
            json.dump(record, out, indent=2, sort_keys=True)
    except OSError as error:
        print("[orx] Could not write %s: %s" % (ORX_ENV_FILE, error), flush=True)


def _orx_online():
    import socket
    for host in ("pypi.org", "files.pythonhosted.org", "github.com"):
        try:
            socket.create_connection((host, 443), timeout=10).close()
            return True
        except Exception:
            continue
    return False


def _orx_main():
    archive = _orx_find_archive()
    if archive is None:
        print("[orx] The source snapshot dataset is not mounted in this kernel.", flush=True)
        return 97
    online = _orx_online()
    gpus = _orx_gpus()
    for gpu in gpus:
        print("[orx] GPU: " + gpu, flush=True)
    if ORX_WANT_GPU and not gpus:
        print("[orx] Kaggle started this kernel without a GPU%s. %s" % (
            "" if online else " and without internet access", ORX_VERIFY_HINT), flush=True)
        return ORX_NO_GPU_EXIT
    tpus = _orx_tpus()
    if tpus:
        print("[orx] TPU devices: %d" % len(tpus), flush=True)
    if ORX_WANT_TPU and not tpus:
        print("[orx] Kaggle started this kernel without a TPU. An account runs one TPU session at a time, and the weekly TPU quota may be used up (orx compute show kaggle).", flush=True)
        return ORX_NO_TPU_EXIT
    if not online:
        print("[orx] __ORX_OFFLINE_MARKER__, so package downloads will fail. " + ORX_VERIFY_HINT, flush=True)
    workdir = "/tmp/orx-run"
    _orx_os.makedirs(_orx_os.path.join(workdir, "repo"), exist_ok=True)
    _orx_sp.run(["tar", "-xf", archive, "-C", _orx_os.path.join(workdir, "repo")], check=True)
    env = dict(_orx_os.environ)
    env.setdefault("PYTHONUNBUFFERED", "1")
    env.setdefault("PYTHONIOENCODING", "utf-8")
    # Files written here are downloaded into the run's kaggle-output folder.
    env["ORX_OUTPUT_DIR"] = "/kaggle/working"
    probe = None
    if ORX_TORCH_STACK:
        probe, error = _orx_prepare_stack(env)
        if probe is None:
            print("[orx] " + error, flush=True)
            _orx_write_env(env, None, gpus, tpus)
            return ORX_STACK_EXIT
    _orx_write_env(env, probe, gpus, tpus)
    script = _orx_b64.b64decode("__ORX_SCRIPT_B64__").decode("utf-8")
    proc = _orx_sp.Popen(
        ["timeout", "--signal=TERM", "--kill-after=60", str(ORX_TIMEOUT_SECS), "bash", "-c", script],
        cwd=workdir, env=env, stdout=_orx_sp.PIPE, stderr=_orx_sp.STDOUT,
        text=True, bufsize=1, errors="replace", start_new_session=True,
    )

    def _orx_copy():
        for line in proc.stdout:
            _orx_sys.stdout.write(line)
            _orx_sys.stdout.flush()

    reader = _orx_threading.Thread(target=_orx_copy, daemon=True)
    reader.start()
    code = proc.wait()
    _orx_settle(proc, reader, lambda text: print(text, flush=True))
    if code == 124:
        print("[orx] The run hit its timeout of %d seconds." % ORX_TIMEOUT_SECS, flush=True)
    return code


try:
    _orx_code = _orx_main()
except Exception as _orx_error:
    print("[orx] The Kaggle driver failed: %r" % (_orx_error,), flush=True)
    _orx_code = 1
print("\n__ORX_SENTINEL__%d" % _orx_code, flush=True)
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_kernel_listing_and_status_parse() {
        let listed = parse_kernel_list(
            "Next Page Token = abc\n[{\"ref\": \"alice/orx-run-1\", \"title\": \"orx-run-1\", \"author\": \"alice\", \"lastRunTime\": \"2026-10-14T09:00:00\"}, {\"ref\": \"\", \"title\": \"x\"}]",
        );
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0, "alice/orx-run-1");
        assert_eq!(listed[0].2.as_deref(), Some("2026-10-14T09:00:00"));
        assert_eq!(
            parse_kernel_state("alice/orx-run-1 has status \"KernelWorkerStatus.RUNNING\"")
                .as_deref(),
            Some("running")
        );
        assert_eq!(parse_kernel_state("Not found"), None);
        assert!(parse_kernel_list("Not found").is_empty());
    }

    #[test]
    fn driver_stops_when_kaggle_withholds_the_gpu() {
        let gpu = driver_source(
            "python train.py",
            60,
            &parse_flavor(Some("t4")).unwrap().accelerator,
        );
        assert!(gpu.contains("ORX_WANT_GPU = True"), "{gpu}");
        assert!(gpu.contains("ORX_NO_GPU_EXIT = 98"), "{gpu}");
        assert!(gpu.contains("phone-verified"), "{gpu}");
        for placeholder in [
            "__ORX_WANT_GPU__",
            "__ORX_WANT_TPU__",
            "__ORX_TORCH_STACK__",
            "__ORX_TORCH_PINS__",
            "__ORX_VERIFY_HINT__",
            "__ORX_OFFLINE_MARKER__",
        ] {
            assert!(!gpu.contains(placeholder), "{gpu}");
        }
        assert!(gpu.contains("ORX_TORCH_STACK = \"\""), "{gpu}");
        let cpu = driver_source(
            "python train.py",
            60,
            &parse_flavor(Some("cpu")).unwrap().accelerator,
        );
        assert!(cpu.contains("ORX_WANT_GPU = False"), "{cpu}");
        let tpu = driver_source(
            "python train.py",
            60,
            &parse_flavor(Some("tpu-torch")).unwrap().accelerator,
        );
        assert!(tpu.contains("ORX_WANT_TPU = True"), "{tpu}");
        assert!(tpu.contains("ORX_TORCH_STACK = \"tpu\""), "{tpu}");
        assert!(
            tpu.contains(&format!("\"torchTpu\":\"{}\"", TORCH_STACK.torch_tpu)),
            "{tpu}"
        );
    }

    #[test]
    fn flavors_parse_with_default_and_accounts() {
        let default = parse_flavor(None).unwrap();
        assert_eq!(default.id(), "t4");
        assert_eq!(default.account, AccountChoice::Active);
        assert_eq!(parse_flavor(Some("P100")).unwrap().id(), "p100");
        let named = parse_flavor(Some("tpu@alice_2")).unwrap();
        assert_eq!(named.account, AccountChoice::Named("alice_2".into()));
        assert_eq!(named.id(), "tpu@alice_2");
        assert_eq!(parse_flavor(Some("t4@AUTO")).unwrap().id(), "t4@auto");
        assert_eq!(parse_flavor(Some("@bob")).unwrap().id(), "t4@bob");
    }

    #[test]
    fn unknown_flavors_and_unsafe_accounts_are_rejected() {
        assert!(parse_flavor(Some("a100")).is_err());
        assert!(parse_flavor(Some("t4@../etc")).is_err());
        assert!(parse_flavor(Some("t4@")).is_err());
        assert!(parse_flavor(Some("t4@a b")).is_err());
    }

    #[test]
    fn quota_parses_from_cli_json() {
        let text = r#"[
  {"resource": "GPU", "used": "4.50h", "remaining": "25.50h", "total": "30.00h", "refreshAt": "2026-10-18T00:00:00"},
  {"resource": "TPU", "used": "0.00h", "remaining": "20.00h", "total": "20.00h", "refreshAt": "2026-10-18T00:00:00"}
]"#;
        let quota = parse_quota(text).unwrap();
        let gpu = quota.gpu.unwrap();
        assert_eq!(
            (gpu.used_hours, gpu.remaining_hours, gpu.total_hours),
            (4.5, 25.5, 30.0)
        );
        assert_eq!(quota.tpu.unwrap().remaining_hours, 20.0);
        assert_eq!(quota.refresh_at.as_deref(), Some("2026-10-18T00:00:00"));
        assert!(parse_quota("No quota information available").is_none());
    }

    fn status(name: &str, gpu_left: Option<f64>, error: Option<&str>) -> AccountStatus {
        AccountStatus {
            username: name.into(),
            method: "token".into(),
            active: false,
            quota: gpu_left.map(|left| Quota {
                gpu: Some(QuotaLine {
                    used_hours: 30.0 - left,
                    remaining_hours: left,
                    total_hours: 30.0,
                }),
                tpu: None,
                refresh_at: None,
            }),
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn auto_picks_the_account_with_the_most_quota_left() {
        let statuses = [
            status("a", Some(3.0), None),
            status("b", Some(21.5), None),
            status("c", Some(29.0), Some("bad token")),
            status("d", None, None),
        ];
        assert_eq!(pick_auto(&statuses, "gpu").as_deref(), Some("b"));
        assert!(pick_auto(&[], "gpu").is_none());
    }

    #[test]
    fn usernames_come_from_config_view() {
        let text = "Configuration values from /x/.kaggle\n- username: alice\n- auth_method: ACCESS_TOKEN\n";
        assert_eq!(config_username(text).as_deref(), Some("alice"));
        assert!(config_username("- username: None\n").is_none());
    }

    #[test]
    fn run_slugs_are_short_lowercase_and_distinct() {
        assert_eq!(run_slug("3F2A-91bc-77de-4410"), "orx-run-3f2a91bc77de");
        assert_eq!(dataset_slug("3F2A-91bc-77de-4410"), "orx-src-3f2a91bc77de");
    }

    fn sample_spec<'a>(flavor: &'a Flavor) -> RunSpec<'a> {
        RunSpec {
            cli: Path::new("/home/me/.local/bin/kaggle"),
            username: "alice",
            run_id: "0123456789abcdef",
            flavor,
            run_command: "python train.py",
            timeout_secs: 3600,
            skipped_env: vec!["HF_TOKEN".into(), "BAD;KEY".into()],
        }
    }

    #[test]
    fn controller_uploads_pushes_follows_and_always_cleans_up() {
        let flavor = parse_flavor(Some("t4")).unwrap();
        let script = controller_script(&sample_spec(&flavor));
        let create = script.find("datasets create").unwrap();
        let push = script.find("kernels push").unwrap();
        let follow = script.find("kernels logs \"$kernel\" --follow").unwrap();
        let output = script.find("kernels output").unwrap();
        assert!(
            create < push && push < follow && follow < output,
            "{script}"
        );
        assert!(script.contains("trap cleanup EXIT"), "{script}");
        assert!(
            script.contains("datasets delete \"$dataset\" -y"),
            "{script}"
        );
        assert!(
            script.contains("base_slug=orx-run-0123456789ab\nkernel=alice/$base_slug"),
            "{script}"
        );
        assert!(script.contains("-t 3600"), "{script}");
        assert!(script.contains("unset KAGGLE_API_TOKEN KAGGLE_USERNAME KAGGLE_KEY"));
        assert!(script.contains("export KAGGLE_CONFIG_DIR="), "{script}");
        assert!(script.contains("Not sent to Kaggle (kernel code is stored there): HF_TOKEN."));
        assert!(!script.contains("BAD;KEY"), "{script}");
    }

    #[test]
    fn kernel_metadata_requests_the_accelerator_and_mounts_the_snapshot() {
        let flavor = parse_flavor(Some("p100")).unwrap();
        let meta = kernel_metadata(&sample_spec(&flavor));
        assert_eq!(meta["id"], "alice/orx-run-0123456789ab");
        assert_eq!(meta["title"], "orx-run-0123456789ab");
        assert_eq!(meta["machine_shape"], "NvidiaTeslaP100");
        assert_eq!(meta["enable_gpu"], true);
        assert_eq!(meta["is_private"], true);
        assert_eq!(meta["dataset_sources"][0], "alice/orx-src-0123456789ab");
        let cpu = parse_flavor(Some("cpu")).unwrap();
        let meta = kernel_metadata(&sample_spec(&cpu));
        assert!(meta.get("machine_shape").is_none());
        assert_eq!(meta["enable_gpu"], false);
    }

    #[test]
    fn driver_embeds_the_staged_command_and_reports_its_exit() {
        use base64::Engine as _;
        let driver = driver_source(
            "python train.py --lr 3e-4",
            7200,
            &parse_flavor(None).unwrap().accelerator,
        );
        let encoded = base64::engine::general_purpose::STANDARD
            .encode(crate::compute::staged_script("python train.py --lr 3e-4"));
        assert!(driver.contains(&encoded));
        assert!(driver.contains("ORX_TIMEOUT_SECS = 7200"));
        assert!(
            driver.contains("print(\"\\n__ORX_EXIT_CODE__=%d\""),
            "{driver}"
        );
        assert!(!driver.contains("__ORX_ARCHIVE__"));
    }

    /// Runs the controller against a stand-in CLI whose `kernels logs`
    /// prints `logs`, then returns the exit code, stdout and the CLI calls.
    #[cfg(unix)]
    fn run_controller(logs: &str) -> (Option<i32>, String, String) {
        let run = run_controller_with(RUNNING_THEN_COMPLETE, logs, "exit 0", &[]);
        (run.code, run.stdout, run.calls)
    }

    /// `kernels status` for a kernel that runs for two polls, then completes.
    #[cfg(unix)]
    const RUNNING_THEN_COMPLETE: &str = r#"n=$(cat "$FAKE_CALLS.n" 2>/dev/null || echo 0); echo $((n + 1)) > "$FAKE_CALLS.n"
    if [ "$n" -lt 2 ]; then s=RUNNING; else s=COMPLETE; fi"#;

    #[cfg(unix)]
    struct ControllerRun {
        code: Option<i32>,
        stdout: String,
        calls: String,
        reason: Option<String>,
        metadata: String,
    }

    /// Like [`run_controller`]; `status` sets `s` to the kernel's state
    /// (`$3` is the kernel), `delete` answers `kernels delete`.
    #[cfg(unix)]
    fn run_controller_with(
        status: &str,
        logs: &str,
        delete: &str,
        envs: &[(&str, &str)],
    ) -> ControllerRun {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("orx-kaggle-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let cli = root.join("kaggle");
        let calls = root.join("calls.log");
        std::fs::write(
            &cli,
            format!(
                r#"#!/usr/bin/env bash
echo "$*" >> "$FAKE_CALLS"
case "$1 $2" in
  "datasets status") echo ready ;;
  "kernels status")
    {status}
    echo "$3 has status \"KernelWorkerStatus.$s\"" ;;
  "kernels logs") {logs} ;;
  "kernels delete") {delete} ;;
  "kernels output") mkdir -p "$5" ;;
esac
exit 0
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let archive = root.join("snapshot.tar");
        std::fs::write(&archive, b"tar").unwrap();
        let run_dir = root.join("run");
        let flavor = parse_flavor(Some("t4")).unwrap();
        let mut spec = sample_spec(&flavor);
        spec.cli = &cli;
        for (path, contents) in run_files(&spec).unwrap() {
            let path = run_dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        std::fs::copy(&archive, run_dir.join(archive_path())).unwrap();
        assert!(run_dir.join(DATASET_DIR).join(ARCHIVE_FILE).is_file());
        let output = crate::process::command("bash")
            .arg(CONTROLLER_FILE)
            .current_dir(&run_dir)
            .env("FAKE_CALLS", &calls)
            .env("ORX_KAGGLE_POLL_SECS", "1")
            .envs(envs.iter().copied())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let run = ControllerRun {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            calls: std::fs::read_to_string(&calls).unwrap(),
            reason: std::fs::read_to_string(
                run_dir.join(crate::jobs::localbox::FAILURE_REASON_FILE),
            )
            .ok(),
            metadata: std::fs::read_to_string(
                run_dir.join(KERNEL_DIR).join("kernel-metadata.json"),
            )
            .unwrap(),
        };
        let _ = std::fs::remove_dir_all(&root);
        run
    }

    /// Never starts the first kernel; any later one runs, then completes.
    #[cfg(unix)]
    const FIRST_KERNEL_STAYS_QUEUED: &str = r#"if [ "$3" = alice/orx-run-0123456789ab ]; then s=QUEUED; else
    n=$(cat "$FAKE_CALLS.n" 2>/dev/null || echo 0); echo $((n + 1)) > "$FAKE_CALLS.n"
    if [ "$n" -lt 2 ]; then s=RUNNING; else s=COMPLETE; fi; fi"#;

    #[cfg(unix)]
    #[test]
    fn a_kernel_stuck_in_the_queue_is_cancelled_and_pushed_again() {
        let run = run_controller_with(
            FIRST_KERNEL_STAYS_QUEUED,
            r#"printf '\n__ORX_EXIT_CODE__=0\n'"#,
            "exit 0",
            &[("ORX_KAGGLE_QUEUE_SECS", "0")],
        );
        assert_eq!(run.code, Some(0), "{}", run.stdout);
        let delete = run
            .calls
            .find("kernels delete alice/orx-run-0123456789ab -y")
            .unwrap();
        let pushes: Vec<usize> = run
            .calls
            .match_indices("kernels push")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(pushes.len(), 2, "{}", run.calls);
        assert!(pushes[0] < delete && delete < pushes[1], "{}", run.calls);
        assert!(
            run.calls
                .contains("kernels logs alice/orx-run-0123456789ab-r2 --follow"),
            "{}",
            run.calls
        );
        let meta: Value = serde_json::from_str(&run.metadata).unwrap();
        assert_eq!(meta["id"], "alice/orx-run-0123456789ab-r2");
        assert_eq!(meta["title"], "orx-run-0123456789ab-r2");
        assert_eq!(meta["dataset_sources"][0], "alice/orx-src-0123456789ab");
        assert!(
            run.stdout
                .contains("https://www.kaggle.com/code/alice/orx-run-0123456789ab-r2"),
            "{}",
            run.stdout
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_queue_that_never_moves_ends_the_run_with_its_reason() {
        let run = run_controller_with(
            "s=QUEUED",
            "exit 0",
            "exit 0",
            &[
                ("ORX_KAGGLE_QUEUE_SECS", "0"),
                ("ORX_KAGGLE_QUEUE_TRIES", "3"),
            ],
        );
        assert_eq!(run.code, Some(1), "{}", run.stdout);
        assert_eq!(
            run.calls.matches("kernels push").count(),
            3,
            "{}",
            run.calls
        );
        for kernel in ["", "-r2", "-r3"] {
            let call = format!("kernels delete alice/orx-run-0123456789ab{kernel} -y");
            assert!(
                run.calls.contains(&call),
                "{call} missing from:\n{}",
                run.calls
            );
        }
        assert!(!run.calls.contains("kernels logs"), "{}", run.calls);
        assert!(run.reason.unwrap().contains("2× NVIDIA T4"));
        // The last kernel was deleted, so nothing is left running on Kaggle.
        assert!(!run.stdout.contains("keeps running"), "{}", run.stdout);
        assert!(run
            .calls
            .contains("datasets delete alice/orx-src-0123456789ab -y"));
    }

    #[cfg(unix)]
    #[test]
    fn a_queued_kernel_that_cannot_be_cancelled_is_waited_for_not_doubled() {
        let run = run_controller_with(
            r#"n=$(cat "$FAKE_CALLS.n" 2>/dev/null || echo 0); echo $((n + 1)) > "$FAKE_CALLS.n"
    if [ "$n" -lt 2 ]; then s=QUEUED; elif [ "$n" -lt 4 ]; then s=RUNNING; else s=COMPLETE; fi"#,
            r#"printf '\n__ORX_EXIT_CODE__=0\n'"#,
            "exit 1",
            &[("ORX_KAGGLE_QUEUE_SECS", "0")],
        );
        assert_eq!(run.code, Some(0), "{}", run.stdout);
        assert_eq!(
            run.calls.matches("kernels push").count(),
            1,
            "{}",
            run.calls
        );
        assert!(run
            .calls
            .contains("kernels delete alice/orx-run-0123456789ab -y"));
        assert!(
            run.stdout
                .contains("keeps waiting for it instead of starting a second one"),
            "{}",
            run.stdout
        );
    }

    #[cfg(unix)]
    #[test]
    fn controller_runs_end_to_end_against_a_stand_in_cli() {
        let (code, stdout, calls) =
            run_controller(r#"echo "hello from kaggle"; printf '\n__ORX_EXIT_CODE__=3\n'"#);
        assert_eq!(code, Some(3), "{stdout}");
        assert!(stdout.contains("hello from kaggle"), "{stdout}");
        assert!(!stdout.contains("__ORX_EXIT_CODE__"), "{stdout}");
        let order = [
            "datasets create",
            "kernels push",
            "kernels logs",
            "kernels output",
            "datasets delete alice/orx-src-0123456789ab -y",
        ];
        for call in order {
            assert!(calls.contains(call), "{call} missing from:\n{calls}");
        }
        let positions: Vec<usize> = order.iter().map(|c| calls.find(c).unwrap()).collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{calls}");
    }

    #[cfg(unix)]
    #[test]
    fn a_log_stream_that_never_closes_does_not_hold_the_run() {
        let started = std::time::Instant::now();
        let (code, stdout, _) = run_controller(
            r#"echo "hello from kaggle"; printf '\n__ORX_EXIT_CODE__=0\n'; exec sleep 600"#,
        );
        assert_eq!(code, Some(0), "{stdout}");
        assert!(stdout.contains("hello from kaggle"), "{stdout}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "{stdout}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_stalled_log_stream_falls_back_to_the_saved_log() {
        let started = std::time::Instant::now();
        let (code, stdout, _) = run_controller(r#"echo "partial"; exec sleep 600"#);
        // The stand-in's output holds no saved log, so the run reports that.
        assert_eq!(code, Some(1), "{stdout}");
        assert!(stdout.contains("partial"), "{stdout}");
        assert!(
            stdout.contains("without reporting the run's exit status"),
            "{stdout}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "{stdout}"
        );
    }

    #[test]
    fn auth_failures_read_as_rejected_credentials() {
        let help = "Authentication required to call the Kaggle API.\n...\n    Save the token to ~/.kaggle/access_token\n";
        assert!(cli_error("", help).starts_with("Kaggle did not accept these credentials"));
        assert_eq!(
            cli_error("Traceback\nValueError: boom\n", ""),
            "ValueError: boom"
        );
    }

    #[test]
    fn the_outdated_version_notice_never_hides_the_error() {
        let notice = "Warning: Looks like you're using an outdated `kaggle` version (installed: 2.2.4), please consider upgrading to the latest version (2.2.5)\n";
        assert_eq!(
            cli_error(
                "429 Client Error: Too Many Requests for url: https://api.kaggle.com/v1/x\n",
                notice
            ),
            "429 Client Error: Too Many Requests for url: https://api.kaggle.com/v1/x"
        );
        assert_eq!(
            cli_error("", notice),
            "The Kaggle CLI failed without a message."
        );
    }

    #[test]
    fn versions_parse() {
        assert_eq!(major_version("Kaggle CLI 2.2.4"), Some(2));
        assert_eq!(major_version("Kaggle API 1.6.17"), Some(1));
        assert_eq!(major_version("garbage"), None);
    }
}
