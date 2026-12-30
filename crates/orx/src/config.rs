use std::path::PathBuf;

use system::error::{Context, Result};
use system::paths::config_dir;

pub(crate) fn linear_bug_reports_marker() -> PathBuf {
    #[cfg(not(test))]
    if let Some(dir) = std::env::var_os("ORX_SHARED_CONFIG_DIR") {
        return PathBuf::from(dir).join(LINEAR_BUG_REPORTS);
    }
    config_dir().join(LINEAR_BUG_REPORTS)
}

const LINEAR_BUG_REPORTS: &str = "report-bugs-to-linear";

pub(crate) fn linear_bug_reports() -> Result<bool> {
    let marker = linear_bug_reports_marker();
    marker
        .try_exists()
        .with_context(|| format!("could not check for {}", marker.display()))
}

pub(crate) fn set_linear_bug_reports(enabled: bool) -> Result<()> {
    let marker = linear_bug_reports_marker();
    let written = if enabled {
        marker
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&marker, ""))
    } else {
        match std::fs::remove_file(&marker) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    };
    written.with_context(|| format!("could not update {}", marker.display()))
}

pub fn cross_harness_review() -> bool {
    system::settings::cross_harness_review()
}

pub fn set_cross_harness_review(enabled: bool) -> Result<()> {
    system::settings::set_cross_harness_review(enabled)?;
    Ok(())
}

pub fn cross_harness_excluded() -> Vec<String> {
    system::settings::cross_harness_excluded()
}

pub fn set_cross_harness_excluded(excluded: Vec<String>) -> Result<()> {
    system::settings::set_cross_harness_excluded(excluded)?;
    Ok(())
}

pub fn compute_routing() -> bool {
    system::settings::compute_routing()
}

pub fn set_compute_routing(enabled: bool) -> Result<()> {
    system::settings::set_compute_routing(enabled)?;
    Ok(())
}

pub fn compute_routing_excluded() -> Vec<String> {
    system::settings::compute_routing_excluded()
}

pub fn set_compute_routing_excluded(excluded: Vec<String>) -> Result<()> {
    system::settings::set_compute_routing_excluded(excluded)?;
    Ok(())
}

pub use agents::delegation_policy::{delegation_policy, set_delegation_policy};
