use compute::fork_store::ForkRuns;
use compute::{EngineRunState, StoredRun};
use store::{LocalExperiment, LocalProject, Store};
use system::error::Result;

use crate::db::RunsDb;

struct Tables;

impl ForkRuns for Tables {
    fn list_runs(&self, store: &Store, limit: usize) -> Result<Vec<StoredRun>> {
        RunsDb(store).list_runs(limit)
    }

    fn get_run(&self, store: &Store, id: &str) -> Result<Option<StoredRun>> {
        RunsDb(store).get_run(id)
    }

    fn engine_run_state(&self, store: &Store, id: &str) -> Result<Option<EngineRunState>> {
        RunsDb(store).engine_run_state(id)
    }

    fn get_local_experiment(&self, store: &Store, id: &str) -> Result<Option<LocalExperiment>> {
        RunsDb(store).get_local_experiment(id)
    }

    fn get_local_project(&self, store: &Store, id: &str) -> Result<Option<LocalProject>> {
        projects::get_local_project(store, id)
    }

    fn run_env(&self) -> compute::backend::RunEnv {
        crate::env::RUN_ENV
    }
}

pub fn install() {
    compute::fork_store::install(Box::new(Tables));
}
