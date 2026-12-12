//! Explicit imports bind measured values to an existing run, never to a guessed latest run.
use std::io::Read;

use serde::Deserialize;
use serde_json::Value;

use crate::error::{anyhow, Result};
use crate::plane::local_plane::api;
use crate::store::run_metrics::{RunMetrics, MAX_BYTES};

#[derive(Debug, clap::Args)]
pub struct MetricsArgs {
    pub exp_id: String,
    #[arg(long)]
    pub run: String,
    /// Version-1 metrics JSON file; - reads stdin. Omit to inspect saved metrics.
    #[arg(long)]
    pub file: Option<String>,
    /// Explicitly overwrite measurements already imported for this run.
    #[arg(long, requires = "file")]
    pub replace: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    experiment_id: String,
    metrics: Option<RunMetrics>,
}

pub async fn run(args: MetricsArgs) -> Result<()> {
    let path = format!("runs/{}/metrics", urlencoding::encode(&args.run));
    let saved: Saved = api(reqwest::Method::GET, &path, None).await?;
    if saved.experiment_id != args.exp_id {
        return Err(anyhow!(
            "Run {} does not belong to experiment {}.",
            args.run,
            args.exp_id
        ));
    }
    let metrics = match args.file {
        Some(file) => {
            let input: Box<dyn Read> = if file == "-" {
                Box::new(std::io::stdin())
            } else {
                Box::new(
                    std::fs::File::open(&file)
                        .map_err(|error| anyhow!("Could not open {file}: {error}"))?,
                )
            };
            let mut bytes = Vec::new();
            input.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > MAX_BYTES {
                return Err(anyhow!("Metrics exceed the 64 KiB limit."));
            }
            let data: RunMetrics = serde_json::from_slice(&bytes)?;
            let body = serde_json::json!({ "metrics": data, "replace": args.replace });
            let saved: RunMetrics = api(reqwest::Method::POST, &path, Some(&body)).await?;
            Some(saved)
        }
        None => saved.metrics,
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&metrics.map_or(Value::Null, |m| serde_json::json!(m)))?
    );
    Ok(())
}
