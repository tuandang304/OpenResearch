use std::sync::OnceLock;

use crate::backend::RunEnv;
use crate::{EngineRunState, StoredRun};
use store::{LocalExperiment, LocalProject, Store};
use system::error::{anyhow, Result};

pub trait ForkRuns: Send + Sync {
    fn list_runs(&self, store: &Store, limit: usize) -> Result<Vec<StoredRun>>;
    fn get_run(&self, store: &Store, id: &str) -> Result<Option<StoredRun>>;
    fn engine_run_state(&self, store: &Store, id: &str) -> Result<Option<EngineRunState>>;
    fn get_local_experiment(&self, store: &Store, id: &str) -> Result<Option<LocalExperiment>>;
    fn get_local_project(&self, store: &Store, id: &str) -> Result<Option<LocalProject>>;
    fn run_env(&self) -> RunEnv;
}

static RUNS: OnceLock<Box<dyn ForkRuns>> = OnceLock::new();

pub fn install(runs: Box<dyn ForkRuns>) {
    let _ = RUNS.set(runs);
}

fn runs() -> Result<&'static dyn ForkRuns> {
    RUNS.get().map(Box::as_ref).ok_or_else(|| {
        anyhow!("internal: the run tables are not available to compute in this process")
    })
}

/// What `launch_env` gives `run`, for a run that is not in the store yet.
pub fn run_env(run: &StoredRun) -> Result<std::collections::HashMap<String, String>> {
    let env_of = runs()?.run_env();
    let mut env = (env_of.saved)(run)?;
    let context = (env_of.context)(run, &env);
    env.extend(context);
    if let Ok(token) = crate::jobs::huggingface::resolve_token() {
        env.entry("HF_TOKEN".to_string()).or_insert(token);
    }
    Ok(env)
}

pub trait ForkStore {
    fn list_runs(&self, limit: usize) -> Result<Vec<StoredRun>>;
    fn get_run(&self, id: &str) -> Result<Option<StoredRun>>;
    fn engine_run_state(&self, id: &str) -> Result<Option<EngineRunState>>;
    fn get_local_experiment(&self, id: &str) -> Result<Option<LocalExperiment>>;
    fn get_local_project(&self, id: &str) -> Result<Option<LocalProject>>;
}

impl ForkStore for Store {
    fn list_runs(&self, limit: usize) -> Result<Vec<StoredRun>> {
        runs()?.list_runs(self, limit)
    }

    fn get_run(&self, id: &str) -> Result<Option<StoredRun>> {
        runs()?.get_run(self, id)
    }

    fn engine_run_state(&self, id: &str) -> Result<Option<EngineRunState>> {
        runs()?.engine_run_state(self, id)
    }

    fn get_local_experiment(&self, id: &str) -> Result<Option<LocalExperiment>> {
        runs()?.get_local_experiment(self, id)
    }

    fn get_local_project(&self, id: &str) -> Result<Option<LocalProject>> {
        runs()?.get_local_project(self, id)
    }
}
