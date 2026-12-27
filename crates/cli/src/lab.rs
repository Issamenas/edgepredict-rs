//! `train` and `evaluate`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use edgepredict_lab::report::{self, Size};
use edgepredict_lab::{codegen, holdover};

#[derive(clap::Args)]
pub struct TrainArgs {
    /// Where to write the model.
    #[arg(long, default_value = "crates/core/src/pretrained.rs")]
    out: PathBuf,
    /// Only compare with the existing file and fail if it differs.
    #[arg(long)]
    check: bool,
}

#[derive(clap::Args)]
pub struct EvaluateArgs {
    /// Directory for the report and its figure.
    #[arg(long, default_value = "docs")]
    out: PathBuf,
    /// Only compare with the existing files and fail if they differ.
    #[arg(long)]
    check: bool,
}

pub fn train(args: &TrainArgs) -> anyhow::Result<()> {
    tracing::info!(fridges = 2 * holdover::FRIDGES, "simulating outages");
    let source = codegen::render(&holdover::train(holdover::FRIDGES));
    finish(&args.out, &source, args.check)?;
    if !args.check {
        tracing::info!("rebuild, then run `edgepredict evaluate` to refresh the report");
    }
    Ok(())
}

pub fn evaluate(args: &EvaluateArgs) -> anyhow::Result<()> {
    tracing::info!("running every experiment; this takes about a minute");
    let report = report::run(Size::FULL);
    finish(&args.out.join("results.md"), &report.markdown, args.check)?;
    finish(&args.out.join("error-by-stage.svg"), &report.figure, args.check)
}

fn finish(path: &Path, content: &str, check: bool) -> anyhow::Result<()> {
    if check {
        let existing = fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?
            .replace("\r\n", "\n");
        ensure!(existing == content, "{} is out of date", path.display());
        tracing::info!(path = %path.display(), "up to date");
    } else {
        fs::write(path, content).with_context(|| format!("cannot write {}", path.display()))?;
        tracing::info!(path = %path.display(), "written");
    }
    Ok(())
}
