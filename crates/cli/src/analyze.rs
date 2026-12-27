//! `analyze`: checks the prediction against temperatures from a real fridge.
//!
//! No electronics needed: a fridge thermometer in a glass of water, one for the room and a
//! clock are enough. See `docs/real-fridge.md`.

use std::fmt::Write;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, bail, ensure};
use edgepredict_core::holdover::Warmup;
use edgepredict_core::pretrained::PRETRAINED;
use edgepredict_core::{Confidence, TimeLeft};

#[derive(clap::Args)]
pub struct Args {
    /// CSV file with the columns `minutes,probe_c,room_c`, starting when the power was cut.
    file: PathBuf,
    /// Highest allowed food temperature, °C.
    #[arg(long, default_value_t = 8.0)]
    limit: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Reading {
    minutes: f64,
    probe: f64,
    room: f64,
}

pub fn run(args: &Args) -> anyhow::Result<()> {
    let text = fs::read_to_string(&args.file)
        .with_context(|| format!("cannot read {}", args.file.display()))?;
    print!("{}", analyze(&parse(&text)?, args.limit));
    Ok(())
}

fn parse(text: &str) -> anyhow::Result<Vec<Reading>> {
    let mut lines = text.trim_start_matches('\u{feff}').lines().enumerate();
    let header = lines.next().map(|(_, line)| line.replace(' ', "")).unwrap_or_default();
    ensure!(
        header == "minutes,probe_c,room_c",
        "the first line must be `minutes,probe_c,room_c`, not `{header}`"
    );
    let mut readings: Vec<Reading> = Vec::new();
    for (i, line) in lines.filter(|(_, line)| !line.trim().is_empty()) {
        let number = i + 1;
        let values: Vec<f64> = line
            .split(',')
            .map(|field| field.trim().parse::<f64>())
            .collect::<Result<_, _>>()
            .with_context(|| format!("line {number}: expected numbers"))?;
        let &[minutes, probe, room] = values.as_slice() else {
            bail!("line {number}: expected 3 values, found {}", values.len());
        };
        ensure!(
            (0.0..100_000.0).contains(&minutes)
                && [probe, room].iter().all(|t| (-55.0..=125.0).contains(t)),
            "line {number}: implausible value"
        );
        ensure!(
            readings.last().is_none_or(|last| minutes > last.minutes),
            "line {number}: minutes must increase"
        );
        readings.push(Reading { minutes, probe, room });
    }
    ensure!(readings.len() >= 2, "at least two readings are needed");
    Ok(readings)
}

/// Time at which the probe crossed the limit, interpolated between readings.
fn crossing(readings: &[Reading], limit: f64) -> Option<f64> {
    let pair = readings.windows(2).find(|pair| pair[0].probe < limit && pair[1].probe >= limit)?;
    let share = (limit - pair[0].probe) / (pair[1].probe - pair[0].probe);
    Some(pair[0].minutes + (pair[1].minutes - pair[0].minutes) * share)
}

fn analyze(readings: &[Reading], limit: f64) -> String {
    let actual = crossing(readings, limit);
    let mut out = String::from("  after   probe    predicted time left      measured\n");
    let mut inside = 0;
    let mut answers = 0;
    let seconds = |minutes: f64| (minutes * 60.0).round() as u32;
    let first = readings[0];
    // Nobody has an air sensor in this setting, so the probe stands in for it.
    let mut warmup = Warmup::new(seconds(first.minutes), first.probe, first.probe, first.room);
    for (i, reading) in readings.iter().enumerate() {
        if i > 0 {
            // Fill the gaps between hand-taken readings, as a device would have sampled them.
            let last = readings[i - 1];
            let steps = ((reading.minutes - last.minutes) * 2.0).ceil().max(1.0) as u32;
            for step in 1..=steps {
                let part = f64::from(step) / f64::from(steps);
                let between = |a: f64, b: f64| a + (b - a) * part;
                let probe = between(last.probe, reading.probe);
                let room = between(last.room, reading.room);
                warmup.step(seconds(between(last.minutes, reading.minutes)), probe, probe, room);
            }
        }
        let prediction = match warmup.predict(reading.room, limit, None, &PRETRAINED, true) {
            TimeLeft::Reached => "limit reached".to_owned(),
            TimeLeft::NotExpected => "limit not expected".to_owned(),
            TimeLeft::Within { low, likely, high, confidence } => {
                if let Some(actual) = actual {
                    answers += 1;
                    let left = actual - reading.minutes;
                    inside += u32::from((low..=high).contains(&left));
                }
                let mark = if confidence == Confidence::Low { "*" } else { "" };
                format!("{} ({} to {}){mark}", clock(likely), clock(low), clock(high))
            }
        };
        let measured = actual
            .filter(|&actual| actual >= reading.minutes)
            .map_or_else(|| "–".to_owned(), |actual| clock(actual - reading.minutes));
        writeln!(
            out,
            "{:>7}  {:>4.1} °C  {prediction:<24} {measured}",
            clock(reading.minutes),
            reading.probe,
        )
        .expect("writing to a string cannot fail");
    }
    let summary = match actual {
        Some(actual) => format!(
            "\nThe probe reached {limit} °C after {}. {inside} of {answers} intervals contained \
             the measured time.\n",
            clock(actual)
        ),
        None => format!("\nThe probe never crossed {limit} °C, so nothing can be compared.\n"),
    };
    out += &summary;
    out += "* Low confidence: without an air sensor and days of normal operation, the interval \
            is not calibrated.\n";
    out
}

fn clock(minutes: f64) -> String {
    let total = minutes.round() as u32;
    format!("{}h{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_crossing_between_two_readings() {
        let readings =
            parse("minutes,probe_c,room_c\n0,4,25\n60,7,25\n120,9,25\n").expect("valid file");
        assert_eq!(crossing(&readings, 8.0), Some(90.0));
        assert!(analyze(&readings, 8.0).contains("after 1h30"));
    }

    #[test]
    fn explains_what_is_wrong_with_a_file() {
        let error = |text: &str| format!("{:#}", parse(text).unwrap_err());
        assert!(error("time,probe\n").contains("first line"));
        assert!(error("minutes,probe_c,room_c\n0,4,25\n0,5,25\n").contains("line 3"));
        assert!(error("minutes,probe_c,room_c\n0,cold,25\n").contains("line 2: expected numbers"));
        assert!(error("minutes,probe_c,room_c\n0,4\n").contains("found 2"));
    }
}
