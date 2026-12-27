//! Experiment 3: can a slowly failing fridge be noticed before the food gets warm?

use edgepredict_core::health::Cause;
use edgepredict_core::{EventKind, FridgeConfig, HoldoverModel, Monitor};
use edgepredict_sim::{Incident, Population, Rng, Simulator, sample_setup};
use rayon::prelude::*;

const DAY: u32 = 86_400;
/// Day on which the wear begins.
pub const START_DAY: u32 = 20;
/// Length of the experiment.
pub const DAYS: u32 = 90;

/// What slowly goes wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wear {
    /// Nothing.
    None,
    /// Cooling power fades by 0.5–3 % of the original per day.
    CoolingLoss,
    /// The door seal leaks an extra 0.03–0.15 W/K per day.
    SealWear,
}

impl Wear {
    /// Every kind.
    pub const ALL: [Self; 3] = [Self::None, Self::CoolingLoss, Self::SealWear];

    /// Name for reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "Healthy",
            Self::CoolingLoss => "Cooling power fades",
            Self::SealWear => "Door seal wears out",
        }
    }
}

/// Outcome for one fridge. Days count from the start of the experiment.
#[derive(Debug, Clone, Copy)]
pub struct Outcome {
    /// What was wrong.
    pub wear: Wear,
    /// Day and cause of the first verdict.
    pub noticed: Option<(f64, Cause)>,
    /// First day on which the food probe spent an hour above the limit.
    pub food_warm: Option<f64>,
}

/// Runs one fridge for three months.
pub fn simulate(
    population: Population,
    wear: Wear,
    seed: u64,
    model: &'static HoldoverModel,
) -> Outcome {
    let mut rng = Rng::new(seed, 0);
    let (spec, shop) = sample_setup(population, &mut rng);
    let mut simulator = Simulator::new(spec, shop, 0, seed);
    let from = START_DAY * DAY;
    match wear {
        Wear::None => {}
        Wear::CoolingLoss => {
            let per_day = rng.log_range(0.005, 0.03);
            simulator.add_incident(Incident::CoolingLoss { from, per_day });
        }
        Wear::SealWear => {
            let per_day = rng.log_range(0.03, 0.15);
            simulator.add_incident(Incident::SealWear { from, per_day });
        }
    }
    let mut monitor = Monitor::new(FridgeConfig::default(), model);
    let mut outcome = Outcome { wear, noticed: None, food_warm: None };
    while simulator.elapsed() < DAYS * DAY && outcome.food_warm.is_none() {
        let step = monitor.step(&simulator.next_sample().0);
        let day = f64::from(simulator.elapsed()) / f64::from(DAY);
        for event in &step.events {
            if let EventKind::Degrading { cause, .. } = event.kind {
                outcome.noticed.get_or_insert((day, cause));
            }
        }
        if step.status.above_limit_since.is_some_and(|since| step.status.at - since >= 3600) {
            outcome.food_warm = Some(day);
        }
    }
    outcome
}

/// Runs `count` fridges in parallel, rotating through families and kinds of wear.
pub fn simulate_many(first_seed: u64, count: u64, model: &'static HoldoverModel) -> Vec<Outcome> {
    (0..count)
        .into_par_iter()
        .map(|i| {
            let i_usize = i as usize;
            let population = Population::TRAINED[i_usize % 4];
            simulate(population, Wear::ALL[i_usize / 4 % 3], first_seed + i, model)
        })
        .collect()
}
