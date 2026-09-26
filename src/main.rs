//! The `zecnero-bridge` binary.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use zecnero_bridge::config::{Config, DEFAULT_CONFIG_FILE, GENERATED_CONFIG};

/// Serves Zecnero block templates to RandomX miners.
///
/// Runs without a config file: it then reads zecnero-bridge.toml from the
/// current directory if there is one, and otherwise uses the defaults.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Args {
    /// The configuration file to read [default: zecnero-bridge.toml, if it exists].
    #[arg(short, long)]
    config: Option<PathBuf>,

    /// Check that the node is synced, serves a template, and accepts the block
    /// the bridge assembles from it, then exit. Prints one line.
    #[arg(long)]
    check_template: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

/// Commands other than running the bridge.
#[derive(Debug, Subcommand)]
enum Command {
    /// Print a complete configuration file, with every default and what it does.
    Generate {
        /// Write it to this file instead of standard output.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();

    if let Some(Command::Generate { output }) = &args.command {
        return generate(output.as_deref());
    }

    let filter =
        |default| EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));

    // `--check-template` answers in one line of its own on standard output,
    // so only warnings are logged around it, and to standard error.
    if args.check_template {
        tracing_subscriber::fmt()
            .with_env_filter(filter("warn"))
            .with_writer(std::io::stderr)
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(filter("info"))
            .init();
    }

    let config = match load_config(args.config.as_deref()) {
        Ok(config) => config,
        Err(error) if args.check_template => {
            print_line(&error.to_string());
            return ExitCode::FAILURE;
        }
        Err(error) => {
            tracing::error!("{error}");
            return ExitCode::FAILURE;
        }
    };

    if config.network.is_some() {
        tracing::info!(
            "Ignoring network in the config: the bridge takes the network from the node"
        );
    }

    if args.check_template {
        return match zecnero_bridge::check_template(&config).await {
            Ok(()) => {
                print_line("Node OK, template OK, ready to mine");
                ExitCode::SUCCESS
            }
            Err(error) => {
                print_line(&error.to_string());
                ExitCode::from(error.exit_code())
            }
        };
    }

    match zecnero_bridge::run(config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Reads the configuration: the file named with `--config`, which must exist,
/// or `zecnero-bridge.toml` if there is one, or the defaults.
fn load_config(path: Option<&Path>) -> Result<Config, zecnero_bridge::config::ConfigError> {
    if let Some(path) = path {
        let config = Config::load(path)?;
        tracing::info!("Using the config file {}", path.display());

        return Ok(config);
    }

    let path = Path::new(DEFAULT_CONFIG_FILE);
    let (config, found) = Config::load_or_default(path)?;

    if found {
        tracing::info!("Using the config file {}", path.display());
    } else {
        tracing::info!("No config file at {}, using the defaults", path.display());
    }

    Ok(config)
}

/// Prints the generated configuration, or writes it to `output`.
fn generate(output: Option<&Path>) -> ExitCode {
    let Some(output) = output else {
        print_line(GENERATED_CONFIG.trim_end());
        return ExitCode::SUCCESS;
    };

    match std::fs::write(output, GENERATED_CONFIG) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            print_error(&format!(
                "could not write {}: {error}. Check that its folder exists and is writable",
                output.display(),
            ));
            ExitCode::FAILURE
        }
    }
}

/// Prints one line to standard output, the channel scripts read.
#[allow(clippy::print_stdout, reason = "the output a script reads")]
fn print_line(line: &str) {
    println!("{line}");
    let _ = std::io::stdout().flush();
}

/// Prints one line to standard error, before logging is set up.
#[allow(clippy::print_stderr, reason = "logging is not set up for generate")]
fn print_error(line: &str) {
    eprintln!("{line}");
}
