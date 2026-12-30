//! Launch intents for the backends a controller on this machine drives: Google
//! Colab and Kaggle through their CLIs, and Google Cloud through `orx gcp-run`.
//! Owned by the tuandang304 fork; see docs/fork-maintenance.md.
//!
//! Each one is a local engine run (`engine::adapters::local`) whose `run.sh`
//! writes the controller's files into the run dir and then executes it, so the
//! stored intent alone can start the run again. The controller's output is the
//! run's log and its exit code the run's.

use crate::fork_store::ForkStore as _;
use std::path::Path;

use serde_json::{json, Value};

use crate::CommitSource;
use crate::{LaunchSpec, StoredRun};
use store::Store;
use system::error::{anyhow, Result};
use system::process::sh_quote;

/// A `run.sh` that writes `files` (paths relative to the run dir) and runs
/// `then`. `printf` is a bash builtin, so no file is too long for argv.
fn materialize(files: &[(String, String)], then: &str) -> String {
    let mut script = String::from("set -e\numask 077\n");
    for (path, contents) in files {
        if let Some(parent) = Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            script.push_str(&format!(
                "mkdir -p {}\n",
                sh_quote(&parent.to_string_lossy())
            ));
        }
        script.push_str(&format!(
            "printf '%s' {} > {}\n",
            sh_quote(contents),
            sh_quote(path)
        ));
    }
    script.push_str("set +e\n");
    script.push_str(then);
    script.push('\n');
    script
}

/// The commit's tar, which `run.sh` writes into the run dir before the controller
/// starts, so a restarted run archives its commit again instead of needing a stored copy.
pub(crate) fn source_tar(source: &CommitSource) -> std::path::PathBuf {
    format!("{}.tar", source.commit_sha).into()
}

fn write_source_tar(source: &CommitSource) -> String {
    let command: Vec<String> = source
        .command("tar")
        .iter()
        .map(|arg| sh_quote(arg))
        .collect();
    format!(
        "{} > {} || {{ echo '[orx] Could not archive commit {}.'; exit 1; }}\n",
        command.join(" "),
        sh_quote(&source_tar(source).to_string_lossy()),
        source.commit_sha
    )
}

fn spec(kind: &str, target: Option<String>, run_sh: String, extra: Value) -> LaunchSpec {
    let mut options = json!({ "run_sh": run_sh });
    if let (Some(options), Value::Object(extra)) = (options.as_object_mut(), extra) {
        options.extend(extra.into_iter().filter(|(_, value)| !value.is_null()));
    }
    LaunchSpec {
        kind: kind.into(),
        target,
        options,
    }
}

fn timeout(args: &crate::backend::RunSpec, default: u64) -> Result<u64> {
    match args.timeout.as_deref() {
        Some(timeout) => crate::jobs::huggingface::parse_timeout(timeout),
        None => Ok(default),
    }
}

/// Names of the variables the run gets, whose values the controller reads from
/// its own environment at launch. Called while preparing, before the run is in
/// the store, so it reads them for the run the submission is about to insert.
fn forwarded_env_keys(
    args: &crate::backend::RunSpec,
    source: &CommitSource,
    run_id: &str,
) -> Result<Vec<String>> {
    let experiment = Store::open()?
        .get_local_experiment(&args.exp_id)?
        .ok_or_else(|| anyhow!("Local experiment {} not found.", args.exp_id))?;
    let run = StoredRun {
        id: run_id.into(),
        experiment_id: experiment.id,
        project_id: experiment.project_id,
        status: "submitting".into(),
        backend_json: Value::Null,
        command: String::new(),
        created_at: 0,
        updated_at: 0,
        ended_at: None,
        exit_code: None,
        commit_sha: Some(source.commit_sha.clone()),
        result_markdown: None,
        cancel_requested: false,
        cancel_reason: None,
        chat_session_id: None,
    };
    let mut keys: Vec<String> = crate::fork_store::run_env(&run)?.into_keys().collect();
    keys.sort();
    keys.dedup();
    Ok(keys)
}

/// Synced secrets and the Hugging Face token: what a Kaggle kernel cannot be
/// given, since its source is stored on Kaggle.
fn synced_secret_keys() -> Vec<String> {
    let mut keys: Vec<String> = system::shell_env::list_synced_env()
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    if crate::jobs::huggingface::resolve_token().is_ok() {
        keys.push("HF_TOKEN".into());
    }
    keys.sort();
    keys.dedup();
    keys
}

pub async fn colab_launch_spec(
    args: &crate::backend::RunSpec,
    source: &CommitSource,
    run_id: &str,
    command: &str,
) -> Result<LaunchSpec> {
    if args.image.is_some() {
        return Err(anyhow!(
            "--image doesn't apply to --backend colab — the runtime uses Colab's own image."
        ));
    }
    let flavor = crate::jobs::colab::parse_flavor(args.flavor.as_deref())?;
    let cli = crate::jobs::colab::preflight().await?;
    let timeout_secs = timeout(args, crate::jobs::colab::DEFAULT_TIMEOUT_SECS)?;
    // Recorded with the account it ran on, so the run says which one paid.
    let account = crate::jobs::colab_accounts::resolve_account(&flavor).await?;
    let flavor = flavor.on_account(&account);
    let session = crate::jobs::colab::session_name(run_id);
    let controller = crate::jobs::colab::controller_script(&crate::jobs::colab::ControllerSpec {
        cli: &cli,
        home: &crate::jobs::colab_accounts::account_home(&account),
        session: &session,
        flavor: &flavor,
        archive: &source_tar(source),
        timeout_secs,
        env_keys: forwarded_env_keys(args, source, run_id)?,
    })?;
    let files = [
        (crate::jobs::colab::CONTROLLER_FILE.to_string(), controller),
        (
            crate::jobs::colab::DRIVER_FILE.to_string(),
            crate::jobs::colab::driver_source(command),
        ),
    ];
    let run_sh = materialize(
        &files,
        &format!(
            "{}exec bash {}",
            write_source_tar(source),
            sh_quote(crate::jobs::colab::CONTROLLER_FILE)
        ),
    );
    Ok(spec(
        "colab_job",
        Some(session),
        run_sh,
        json!({ "flavor": flavor.id(), "timeout_seconds": timeout_secs }),
    ))
}

pub async fn kaggle_launch_spec(
    args: &crate::backend::RunSpec,
    source: &CommitSource,
    run_id: &str,
    command: &str,
) -> Result<LaunchSpec> {
    if args.image.is_some() {
        return Err(anyhow!(
            "--image doesn't apply to --backend kaggle — the kernel uses Kaggle's own image."
        ));
    }
    let flavor = crate::jobs::kaggle::parse_flavor(args.flavor.as_deref())?;
    let cli = crate::jobs::kaggle::preflight().await?;
    let timeout_secs = timeout(
        args,
        crate::jobs::kaggle::DEFAULT_TIMEOUT_SECS.min(flavor.timeout_cap()),
    )?;
    if timeout_secs > flavor.timeout_cap() {
        return Err(anyhow!(
            "Kaggle stops a {} session after {} hours; pass a shorter --timeout.",
            flavor.accelerator.kind.to_uppercase(),
            flavor.timeout_cap() / 3600
        ));
    }
    let username =
        crate::jobs::kaggle::resolve_account(&flavor.account, flavor.accelerator.kind).await?;
    let files = crate::jobs::kaggle::run_files(&crate::jobs::kaggle::RunSpec {
        cli: &cli,
        username: &username,
        run_id,
        flavor: &flavor,
        run_command: command,
        timeout_secs,
        skipped_env: synced_secret_keys(),
    })?;
    let archive = sh_quote(&source_tar(source).to_string_lossy());
    let copy = sh_quote(&crate::jobs::kaggle::archive_path());
    let run_sh = materialize(
        &files,
        &format!(
            "{}ln -f {archive} {copy} 2>/dev/null || cp {archive} {copy} || {{ echo '[orx] Could not stage the source snapshot.'; exit 1; }}\nexec bash {}",
            write_source_tar(source),
            sh_quote(crate::jobs::kaggle::CONTROLLER_FILE)
        ),
    );
    let slug = crate::jobs::kaggle::run_slug(run_id);
    Ok(spec(
        "kaggle_job",
        Some(format!("{username}/{slug}")),
        run_sh,
        json!({
            "flavor": flavor.id(),
            "timeout_seconds": timeout_secs,
            "url": format!("https://www.kaggle.com/code/{username}/{slug}"),
        }),
    ))
}

pub async fn gcp_launch_spec(
    args: &crate::backend::RunSpec,
    source: &CommitSource,
    run_id: &str,
    command: &str,
) -> Result<LaunchSpec> {
    let mut controller =
        crate::prepare::gcp::controller_spec(args, source, run_id, command).await?;
    controller.env_keys = forwarded_env_keys(args, source, run_id)?;
    let orx = std::env::current_exe()
        .and_then(system::paths::canonicalize)
        .map_err(|e| anyhow!("Could not find the orx executable for the Google Cloud run: {e}"))?;
    let files = [(
        crate::prepare::gcp::CONTROLLER_FILE.to_string(),
        serde_json::to_string_pretty(&controller)?,
    )];
    let run_sh = materialize(
        &files,
        &format!(
            "{}exec {} gcp-run {}",
            write_source_tar(source),
            sh_quote(&system::process::bash_path(&orx)),
            sh_quote(crate::prepare::gcp::CONTROLLER_FILE)
        ),
    );
    let mut launch = spec(
        "gcp_job",
        Some(controller.project.clone()),
        run_sh,
        json!({ "flavor": controller.flavor, "timeout_seconds": controller.timeout_secs }),
    );
    launch.options["cancel_sh"] = crate::prepare::gcp::cancel_script(&controller)?.into();
    Ok(launch)
}

/// The descriptor a run shows, for an engine run as for a 0.2 one, so code that
/// asks which backend a run used finds controller runs either way.
pub fn run_backend(store: &Store, run: &StoredRun) -> Option<Value> {
    let launch = store
        .engine_run_state(&run.id)
        .ok()
        .flatten()
        .filter(|_| crate::handle::is_engine_row(run))
        .and_then(|state| state.launch);
    Some(crate::public_backend(&run.backend_json, launch.as_ref()))
}
