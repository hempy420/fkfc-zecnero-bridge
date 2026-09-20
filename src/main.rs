//! The `zecnero-bridge` binary.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use tracing_subscriber::EnvFilter;

use zecnero_bridge::config::Config;

/// Serves Zecnero block templates to RandomX miners.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Args {
    /// The configuration file to read.
    #[arg(short, long, default_value = "zecnero-bridge.toml")]
    config: PathBuf,

    /// Fetch one template, assemble its block, and ask the node whether the
    /// block is well formed, then exit.
    #[arg(long)]
    check_template: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = match Config::load(&args.config) {
        Ok(config) => config,
        Err(error) => {
            tracing::error!(%error, "could not read the configuration");
            return ExitCode::FAILURE;
        }
    };

    let result = if args.check_template {
        zecnero_bridge::check_template(&config).await
    } else {
        zecnero_bridge::run(config).await
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "the bridge stopped");
            ExitCode::FAILURE
        }
    }
}
