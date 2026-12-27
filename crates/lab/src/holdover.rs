//! Experiment 1: how long will the food stay cold once the power is gone?

use edgepredict_core::cycle::CycleStats;
use edgepredict_core::holdover::{Warmup, decay_needed};
use edgepredict_core::model::{HoldoverModel, STAGE_START_MINUTES, STAGES};
use edgepredict_core::{
    Condition, EventKind, FridgeConfig, Monitor, TimeLeft, pretrained::PRETRAINED,
};
use edgepredict_sim::{Incident, Population, Rng, SAMPLE_SECONDS, Simulator, sample_setup};
use rayon::prelude::*;

use crate::{conformal, ridge};

/// Interval coverage that the models are calibrated for.
pub const COVERAGE: f64 = 0.9;
/// Fridges in the training and in the calibration set.
pub const FRIDGES: u64 = 2000;
/// Seed ranges. They must not overlap.
const TRAINING_SEEDS: u64 = 0;
const CALIBRATION_SEEDS: u64 = 1_000_000;
/// First seed of the test fridges.
pub const TEST_SEEDS: u64 = 2_000_000;

const DAY: u32 = 86_400;
const LONGEST_OUTAGE: u32 = 48 * 3600;

/// One moment during an outage, with the answer.
#[derive(Debug, Clone)]
pub struct Case {
    /// Stage that the moment belongs to.
    pub stage: usize,
    /// Minutes since the power went out.
    pub elapsed: f64,
    /// Minutes until the probe actually reached the limit.
    pub actual: f64,
    /// Hidden food temperature at the moment when the probe reached the limit, °C.
    pub food_at_limit: f64,
    room: f64,
    probe: f64,
    slope: f64,
    warmup: Warmup,
    stats: Option<CycleStats>,
}

/// Simulates one fridge through four normal days and an outage that lasts until the limit is
/// reached. Yields one random moment per stage, or nothing if the limit is never reached.
pub fn simulate(population: Population, seed: u64) -> Vec<Case> {
    let mut rng = Rng::new(seed, 0);
    let (spec, shop) = sample_setup(population, &mut rng);
    let cut = 4 * DAY + (rng.unit() * f64::from(DAY)) as u32 / SAMPLE_SECONDS * SAMPLE_SECONDS;
    let moments: [f64; STAGES] = std::array::from_fn(|i| {
        let end = STAGE_START_MINUTES.get(i + 1).copied().unwrap_or(300.0);
        rng.range(STAGE_START_MINUTES[i].max(2.0), end)
    });
    let mut simulator = Simulator::new(spec, shop, 0, seed);
    simulator.add_incident(Incident::PowerCut { from: cut, until: u32::MAX });
    let mut monitor = Monitor::new(FridgeConfig::default(), &PRETRAINED);
    let limit = monitor.config().limit_c;

    let mut cases: Vec<Case> = Vec::new();
    let mut probes: Vec<f64> = Vec::new();
    while simulator.elapsed() < cut + LONGEST_OUTAGE {
        let (sample, truth) = simulator.next_sample();
        let step = monitor.step(&sample);
        if step.status.condition != Condition::PowerCut {
            continue;
        }
        let (Some(probe), Some(room), Some(warmup)) =
            (step.status.probe_c, step.status.room_c, monitor.warmup())
        else {
            continue;
        };
        if step.events.iter().any(|event| event.kind == EventKind::LimitExceeded) {
            let reached = warmup.minutes();
            for case in &mut cases {
                case.actual = reached - case.elapsed;
                case.food_at_limit = truth.food;
            }
            return cases;
        }
        probes.push(probe);
        let elapsed = warmup.minutes();
        let useful = probe < limit && room > limit + 0.5;
        if cases.len() < STAGES && elapsed >= moments[cases.len()] && useful {
            let window = probes.len().min(60);
            let start = probes[probes.len() - window];
            cases.push(Case {
                stage: HoldoverModel::stage_at(elapsed),
                elapsed,
                actual: f64::NAN,
                food_at_limit: f64::NAN,
                room,
                probe,
                slope: (probe - start) / (window as f64 * f64::from(SAMPLE_SECONDS) / 60.0),
                warmup: warmup.clone(),
                stats: monitor.cycle_stats().copied(),
            });
        }
    }
    Vec::new()
}

/// Simulates `count` fridges in parallel. The result does not depend on the number of threads.
///
/// Several populations take turns, so each contributes equally.
pub fn simulate_many(populations: &[Population], first_seed: u64, count: u64) -> Vec<Vec<Case>> {
    (0..count)
        .into_par_iter()
        .map(|i| simulate(populations[i as usize % populations.len()], first_seed + i))
        .collect()
}

/// Ways to answer the question, from naive to ours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// The usual advice: a closed fridge keeps food safe for four hours.
    FourHours,
    /// Continue the last 30 minutes in a straight line.
    StraightLine,
    /// The physical law, fitted to the current outage only.
    PhysicsOnly,
    /// The physical law with a learned coefficient.
    EdgePredict,
}

impl Method {
    /// Every method.
    pub const ALL: [Self; 4] =
        [Self::FourHours, Self::StraightLine, Self::PhysicsOnly, Self::EdgePredict];

    /// Name for reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::FourHours => "\"Four hours\" rule",
            Self::StraightLine => "Straight line",
            Self::PhysicsOnly => "Physics, no learning",
            Self::EdgePredict => "EdgePredict",
        }
    }
}

/// Longest answer that a baseline may give, minutes.
const LONGEST_ANSWER: f64 = 24.0 * 60.0;

impl Case {
    fn limit() -> f64 {
        FridgeConfig::default().limit_c
    }

    /// Predicted minutes until the limit.
    pub fn predict(&self, method: Method, model: &HoldoverModel) -> f64 {
        let answer = match method {
            Method::FourHours => 240.0 - self.elapsed,
            Method::StraightLine if self.slope <= 0.0 => LONGEST_ANSWER,
            Method::StraightLine => (Self::limit() - self.probe) / self.slope,
            Method::PhysicsOnly => match self.warmup.observed_warming() {
                Some(warming) => {
                    decay_needed(self.probe, self.room, Self::limit()) / warming * 60.0
                }
                None => LONGEST_ANSWER,
            },
            Method::EdgePredict => match self.interval(model) {
                TimeLeft::Within { likely, .. } => likely,
                TimeLeft::Reached | TimeLeft::NotExpected => LONGEST_ANSWER,
            },
        };
        answer.clamp(0.0, LONGEST_ANSWER)
    }

    /// Full prediction of our method.
    pub fn interval(&self, model: &HoldoverModel) -> TimeLeft {
        self.warmup.predict(self.room, Self::limit(), self.stats.as_ref(), model, false)
    }

    fn row(&self) -> Option<([f64; edgepredict_core::model::FEATURES], f64)> {
        let features = self.warmup.features(self.room, Self::limit(), self.stats.as_ref());
        let hours = self.actual.max(0.5) / 60.0;
        let warming = decay_needed(self.probe, self.room, Self::limit()) / hours;
        features.iter().all(|x| x.is_finite()).then(|| (features, libm::log(warming)))
    }
}

/// Trains on one set of fridges and calibrates on another.
pub fn train(fridges: u64) -> HoldoverModel {
    let training = simulate_many(&Population::TRAINED, TRAINING_SEEDS, fridges);
    let calibration = simulate_many(&Population::TRAINED, CALIBRATION_SEEDS, fridges);
    let rows = |set: &[Vec<Case>], stage: usize| -> Vec<_> {
        set.iter().flatten().filter(|case| case.stage == stage).filter_map(Case::row).collect()
    };
    let stages = std::array::from_fn(|stage| {
        let mut model = ridge::fit(&rows(&training, stage));
        let held_out = rows(&calibration, stage);
        // ln(actual / predicted time) = ln(predicted / actual warming).
        let errors: Vec<f64> =
            held_out.iter().map(|(x, y)| libm::log(model.estimate(x).warming) - y).collect();
        (model.error_low, model.error_high) = conformal::error_bounds(&errors, COVERAGE);
        let mut novelty: Vec<f64> =
            held_out.iter().map(|(x, _)| model.estimate(x).novelty).collect();
        novelty.sort_by(f64::total_cmp);
        model.novelty_limit = novelty[(novelty.len() as f64 * 0.99) as usize];
        model
    });
    HoldoverModel { coverage: COVERAGE, stages }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_do_not_depend_on_scheduling() {
        let alone: Vec<f64> =
            (5..9).flat_map(|s| simulate(Population::Standard, s)).map(|c| c.actual).collect();
        let parallel: Vec<f64> = simulate_many(&[Population::Standard], 5, 4)
            .into_iter()
            .flatten()
            .map(|c| c.actual)
            .collect();
        assert_ne!(alone.len(), 0);
        assert_eq!(alone, parallel);
    }
}
