//! Experiment 2: does it warn in time, and does it stay quiet otherwise?

use edgepredict_core::{EventKind, FridgeConfig, HoldoverModel, Monitor, RawTemp};
use edgepredict_sim::{Incident, Population, Rng, SAMPLE_SECONDS, Simulator, sample_setup};
use rayon::prelude::*;

const DAY: u32 = 86_400;
/// Days of normal operation before the incident.
pub const QUIET_DAYS: u32 = 14;
/// Alarms closer together than this count as one, seconds.
const MERGE: u32 = 3600;

/// What went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// Power is gone.
    PowerCut,
    /// The compressor is dead while the power is on.
    CompressorFailure,
    /// The door stays open.
    DoorLeftOpen,
}

impl Trouble {
    /// Every kind.
    pub const ALL: [Self; 3] = [Self::PowerCut, Self::CompressorFailure, Self::DoorLeftOpen];

    /// Name for reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::PowerCut => "Power cut",
            Self::CompressorFailure => "Compressor failure",
            Self::DoorLeftOpen => "Door left open",
        }
    }
}

/// Number of alarm rules compared.
pub const RULES: usize = 4;
/// Names of the rules, ours last.
pub const RULE_NAMES: [&str; RULES] =
    ["Air above limit", "Air above limit for 15 min", "Food probe above limit", "EdgePredict"];

/// Outcome for one fridge.
#[derive(Debug, Clone, Copy)]
pub struct Outcome {
    /// What went wrong after the quiet days.
    pub trouble: Trouble,
    /// Alarms per rule during the quiet days.
    pub false_alarms: [u32; RULES],
    /// Minutes between the incident and the food probe reaching the limit.
    pub minutes_to_limit: Option<f64>,
    /// Minutes between the incident and the first alarm, per rule.
    pub delay: [Option<f64>; RULES],
    /// Whether our rule named the right problem first.
    pub named_correctly: bool,
}

/// Runs one fridge through two quiet weeks and one incident.
pub fn simulate(
    population: Population,
    trouble: Trouble,
    seed: u64,
    model: &'static HoldoverModel,
) -> Outcome {
    let mut rng = Rng::new(seed, 0);
    let (spec, shop) = sample_setup(population, &mut rng);
    let from =
        QUIET_DAYS * DAY + (rng.unit() * f64::from(DAY)) as u32 / SAMPLE_SECONDS * SAMPLE_SECONDS;
    let mut simulator = Simulator::new(spec, shop, 0, seed);
    simulator.add_incident(match trouble {
        Trouble::PowerCut => Incident::PowerCut { from, until: u32::MAX },
        Trouble::CompressorFailure => Incident::CompressorFailure { from },
        Trouble::DoorLeftOpen => Incident::DoorLeftOpen { from, until: u32::MAX },
    });

    let config = FridgeConfig::default();
    let mut monitor = Monitor::new(config, model);
    let limit = RawTemp::from_celsius(config.limit_c).expect("the default limit is valid");
    let mut air_above_since = None;
    let mut last_alarm = [None::<u32>; RULES];
    let mut outcome = Outcome {
        trouble,
        false_alarms: [0; RULES],
        minutes_to_limit: None,
        delay: [None; RULES],
        named_correctly: false,
    };
    while simulator.elapsed() < from + DAY {
        let (sample, _) = simulator.next_sample();
        let now = simulator.elapsed();
        let step = monitor.step(&sample);

        // Baselines ignore the impossible 85 °C reset value, like any sensible product.
        let valid = |t: &RawTemp| *t != RawTemp::POWER_ON_RESET;
        let air_above = sample.air.filter(valid).is_some_and(|t| t > limit);
        let probe_above = sample.probe.filter(valid).is_some_and(|t| t > limit);
        air_above_since = air_above.then(|| air_above_since.unwrap_or(now));
        let ours = step.events.iter().find(|event| {
            matches!(
                event.kind,
                EventKind::PowerCut
                    | EventKind::NotCooling
                    | EventKind::DoorLeftOpen
                    | EventKind::LimitSoon { .. }
                    | EventKind::LimitExceeded
            )
        });
        let firing = [
            air_above,
            air_above_since.is_some_and(|since| now - since >= 900),
            probe_above,
            ours.is_some(),
        ];
        for rule in 0..RULES {
            if !firing[rule] {
                continue;
            }
            let fresh = last_alarm[rule].is_none_or(|last| now - last > MERGE);
            last_alarm[rule] = Some(now);
            if now >= from {
                outcome.delay[rule].get_or_insert(f64::from(now - from) / 60.0);
            } else if fresh && now >= DAY {
                outcome.false_alarms[rule] += 1;
            }
        }
        if now >= from {
            if let Some(event) = ours
                && outcome.delay[RULES - 1] == Some(f64::from(now - from) / 60.0)
            {
                outcome.named_correctly = matches!(
                    (trouble, event.kind),
                    (Trouble::PowerCut, EventKind::PowerCut)
                        | (Trouble::CompressorFailure, EventKind::NotCooling)
                        | (Trouble::DoorLeftOpen, EventKind::DoorLeftOpen)
                );
            }
            if probe_above {
                outcome.minutes_to_limit = Some(f64::from(now - from) / 60.0);
                break;
            }
        }
    }
    outcome
}

/// Runs `count` fridges in parallel, rotating through families and incidents.
pub fn simulate_many(first_seed: u64, count: u64, model: &'static HoldoverModel) -> Vec<Outcome> {
    (0..count)
        .into_par_iter()
        .map(|i| {
            let i_usize = i as usize;
            let population = Population::TRAINED[i_usize % 4];
            let trouble = Trouble::ALL[i_usize / 4 % 3];
            simulate(population, trouble, first_seed + i, model)
        })
        .collect()
}
