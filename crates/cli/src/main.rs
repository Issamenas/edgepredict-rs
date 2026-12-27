//! Command-line entry point.

mod analyze;
mod demo;
mod device;
mod lab;
mod serve;

use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(version, about, propagate_version = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show everything at once: a server and four simulated fridges in fast motion.
    Demo(demo::Args),
    /// Run the server for real devices or for `edgepredict device`.
    Serve(serve::Args),
    /// Pretend to be a fridge sensor and send samples to a server.
    Device(device::Args),
    /// Test the prediction on temperatures measured in a real fridge.
    Analyze(analyze::Args),
    /// Train and calibrate the model on simulated fridges.
    Train(lab::TrainArgs),
    /// Run every experiment and write the report.
    Evaluate(lab::EvaluateArgs),
}

fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();
    match Cli::parse().command {
        Command::Demo(args) => demo::run(&args),
        Command::Serve(args) => serve::run(args),
        Command::Device(args) => device::run(&args),
        Command::Analyze(args) => analyze::run(&args),
        Command::Train(args) => lab::train(&args),
        Command::Evaluate(args) => lab::evaluate(&args),
    }
}
