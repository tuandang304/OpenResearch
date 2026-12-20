//! Optional, versioned research measurements. Keep the core run schema untouched.
//! The table comes from the fork's migration, `crates/store/migrations/9001_tuna_fork`.
use std::collections::BTreeMap;

use diesel::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::fork_schema as schema;
use super::Store;
use system::error::{anyhow, Result};

diesel::table! {
    orx_run_metrics_v1 (run_id) {
        run_id -> Text,
        payload -> Text,
    }
}

diesel::joinable!(orx_run_metrics_v1 -> schema::runs (run_id));
diesel::allow_tables_to_appear_in_same_query!(orx_run_metrics_v1, schema::runs);

pub const MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunMetrics {
    pub version: u32,
    /// Include the dataset revision here when different revisions exist.
    pub dataset: String,
    pub split: String,
    pub metrics: BTreeMap<String, f64>,
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
    pub seed: Option<i64>,
}

impl RunMetrics {
    pub fn validate(&self) -> Result<()> {
        let valid_name =
            |s: &str| !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control);
        if self.version != 1 {
            return Err(anyhow!("Unsupported metrics version; expected version 1."));
        }
        if self
            .seed
            .is_some_and(|seed| !(-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&seed))
        {
            return Err(anyhow!(
                "Seed must be an integer within the JSON safe integer range."
            ));
        }
        if !valid_name(&self.dataset) || !valid_name(&self.split) {
            return Err(anyhow!(
                "Provide a dataset (including revision) and evaluation split."
            ));
        }
        if self.metrics.is_empty()
            || self.metrics.len() > 128
            || self
                .metrics
                .iter()
                .any(|(k, v)| !valid_name(k) || !v.is_finite())
        {
            return Err(anyhow!("Provide 1–128 named, finite numeric metrics."));
        }
        if self.parameters.len() > 128
            || self.parameters.iter().any(|(k, v)| {
                !valid_name(k)
                    || k.eq_ignore_ascii_case("seed")
                    || !matches!(
                        v,
                        Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null
                    )
            })
        {
            return Err(anyhow!(
                "Parameters must be named scalar values; put seed in the top-level seed field."
            ));
        }
        if serde_json::to_vec(self)?.len() > MAX_BYTES {
            return Err(anyhow!("Metrics exceed the 64 KiB limit."));
        }
        Ok(())
    }
}

impl Store {
    pub fn put_run_metrics(&self, run_id: &str, metrics: &RunMetrics, replace: bool) -> Result<()> {
        use orx_run_metrics_v1 as m;
        metrics.validate()?;
        let tx = self.begin_immediate()?;
        let exists: bool = diesel::select(diesel::dsl::exists(schema::runs::table.find(run_id)))
            .get_result(&mut *self.conn())?;
        if !exists {
            return Err(anyhow!("Run not found."));
        }
        let payload = serde_json::to_string(metrics)?;
        let insert = diesel::insert_into(m::table)
            .values((m::run_id.eq(run_id), m::payload.eq(&payload)))
            .on_conflict(m::run_id);
        let written = if replace {
            insert
                .do_update()
                .set(m::payload.eq(&payload))
                .execute(&mut *self.conn())?
        } else {
            insert.do_nothing().execute(&mut *self.conn())?
        };
        if written == 0 {
            return Err(anyhow!(
                "Metrics already exist for this run. Use replace explicitly to overwrite."
            ));
        }
        tx.commit()
    }

    pub fn get_run_metrics(&self, run_id: &str) -> Result<Option<RunMetrics>> {
        use orx_run_metrics_v1 as m;
        let payload: Option<String> = m::table
            .find(run_id)
            .select(m::payload)
            .first(&mut *self.conn())
            .optional()?;
        payload
            .map(|v| serde_json::from_str(&v).map_err(Into::into))
            .transpose()
    }

    pub fn project_run_metrics(&self, project_id: &str) -> Result<BTreeMap<String, RunMetrics>> {
        use orx_run_metrics_v1 as m;
        let rows: Vec<(String, String)> = m::table
            .inner_join(schema::runs::table)
            .filter(schema::runs::project_id.eq(project_id))
            .select((m::run_id, m::payload))
            .load(&mut *self.conn())?;
        rows.into_iter()
            .map(|(id, payload)| Ok((id, serde_json::from_str(&payload)?)))
            .collect()
    }
}
