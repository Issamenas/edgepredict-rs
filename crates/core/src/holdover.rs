//! Predicts how long the food probe stays below its limit once cooling has stopped.
//!
//! Without cooling, the probe approaches room temperature: `dT/dt = w · (room − T)`. Solving for
//! the limit gives `time = ln((room − T) / (room − limit)) / w`. The warming coefficient `w`
//! depends on the fridge and on how full it is, so it is estimated from normal operation and
//! then from the outage itself.

use crate::cycle::CycleStats;
use crate::model::{FEATURES, Features, HoldoverModel};
use crate::sensor::Timestamp;

/// How far a prediction can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Confidence {
    /// The situation resembles the calibration data, so the interval is meaningful.
    Calibrated,
    /// Data is missing or the situation is unfamiliar. Act on the low end or earlier.
    Low,
}

/// Time until the food probe reaches its limit.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "snake_case"))]
pub enum TimeLeft {
    /// The limit has already been reached.
    Reached,
    /// The room is not warm enough to push the probe over the limit.
    NotExpected,
    /// The limit will be reached.
    Within {
        /// Low end of the interval, minutes. Plan with this one.
        low: f64,
        /// Best single estimate, minutes.
        likely: f64,
        /// High end of the interval, minutes.
        high: f64,
        /// Whether the interval can be trusted.
        confidence: Confidence,
    },
}

/// Follows one period without cooling in constant memory.
#[derive(Debug, Clone)]
pub struct Warmup {
    start: Timestamp,
    start_probe: f64,
    start_room: f64,
    last: (Timestamp, f64, f64),
    exposure: f64,
    sum_xy: f64,
    sum_xx: f64,
    recent_exposure: f64,
    recent_probe: f64,
    recent_air: f64,
}

impl Warmup {
    /// Time constant of the "recent" slopes, seconds.
    const MEMORY: f64 = 1200.0;
    /// Slopes at or below zero carry no usable logarithm and are raised to this value, per hour.
    const MIN_WARMING: f64 = 0.003;
    /// A room must be this much warmer than the limit for the limit to be reachable, °C.
    const MIN_MARGIN: f64 = 0.5;

    /// Starts when cooling stops.
    pub fn new(at: Timestamp, air: f64, probe: f64, room: f64) -> Self {
        Self {
            start: at,
            start_probe: probe,
            start_room: room,
            last: (at, air, probe),
            exposure: 0.0,
            sum_xy: 0.0,
            sum_xx: 0.0,
            recent_exposure: 0.0,
            recent_probe: 0.0,
            recent_air: 0.0,
        }
    }

    /// Adds a sample.
    pub fn step(&mut self, at: Timestamp, air: f64, probe: f64, room: f64) {
        let (last_at, last_air, last_probe) = self.last;
        let seconds = f64::from(at.saturating_sub(last_at));
        if seconds <= 0.0 {
            return;
        }
        // Integrating the gap allows for a changing room temperature, and regressing on the
        // integral avoids differentiating a noisy signal.
        let exposure = (room - f64::midpoint(probe, last_probe)) * seconds / 3600.0;
        self.exposure += exposure;
        self.sum_xy += self.exposure * (probe - self.start_probe);
        self.sum_xx += self.exposure * self.exposure;

        let keep = libm::exp(-seconds / Self::MEMORY);
        self.recent_exposure = self.recent_exposure * keep + exposure;
        self.recent_probe = self.recent_probe * keep + (probe - last_probe);
        self.recent_air = self.recent_air * keep + (air - last_air);
        self.last = (at, air, probe);
    }

    /// Minutes since cooling stopped.
    pub fn minutes(&self) -> f64 {
        f64::from(self.last.0.saturating_sub(self.start)) / 60.0
    }

    /// Warming coefficient fitted to this outage alone, per hour, once the probe has reacted.
    pub fn observed_warming(&self) -> Option<f64> {
        let warming = self.sum_xy / self.sum_xx;
        (self.sum_xx > 0.0 && warming > Self::MIN_WARMING).then_some(warming)
    }

    /// Model inputs for the current moment.
    pub fn features(&self, room: f64, limit: f64, stats: Option<&CycleStats>) -> Features {
        let (_, air, probe) = self.last;
        let gap = (room - probe).max(1.0);
        let log_slope = |change: f64, exposure: f64| {
            let slope = if exposure > 0.0 { change / exposure } else { 0.0 };
            libm::log(slope.max(Self::MIN_WARMING))
        };
        let mut features = [f64::NAN; FEATURES];
        if let Some(stats) = stats {
            features[0] = libm::log(stats.warm_rate.max(1e-3));
            features[1] = libm::log(stats.cool_rate.max(1e-3));
            features[2] = libm::log(stats.duty.max(1e-3) / stats.gap.max(1.0));
            features[3] = libm::log(stats.period_seconds.max(60.0));
            features[4] = libm::log(stats.probe_damping.max(1e-3));
        }
        features[5] = libm::log(gap);
        features[6] = libm::log(decay_needed(probe, room, limit).max(1e-3));
        features[7] = log_slope(self.sum_xy, self.sum_xx);
        features[8] = log_slope(self.recent_probe, self.recent_exposure);
        features[9] = log_slope(self.recent_air, self.recent_exposure);
        features[10] = (air - probe) / gap;
        features[11] = (room - self.start_room) / 10.0;
        features[12] = libm::log(1.0 + self.minutes() / 60.0);
        features
    }

    /// Predicts the time left. Set `degraded` if a sensor is being substituted.
    pub fn predict(
        &self,
        room: f64,
        limit: f64,
        stats: Option<&CycleStats>,
        model: &HoldoverModel,
        degraded: bool,
    ) -> TimeLeft {
        let probe = self.last.2;
        if probe >= limit {
            return TimeLeft::Reached;
        }
        if room < limit + Self::MIN_MARGIN {
            return TimeLeft::NotExpected;
        }
        let stage = &model.stages[HoldoverModel::stage_at(self.minutes())];
        let estimate = stage.estimate(&self.features(room, limit, stats));
        let likely = decay_needed(probe, room, limit) / estimate.warming * 60.0;
        let trusted = !degraded && !estimate.incomplete && estimate.novelty <= stage.novelty_limit;
        TimeLeft::Within {
            low: likely * libm::exp(stage.error_low),
            likely,
            high: likely * libm::exp(stage.error_high),
            confidence: if trusted { Confidence::Calibrated } else { Confidence::Low },
        }
    }
}

/// `ln((room − probe) / (room − limit))`: the warming that must happen before the limit, in
/// units of `1 / w`.
pub fn decay_needed(probe: f64, room: f64, limit: f64) -> f64 {
    libm::log((room - probe) / (room - limit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A body that follows the one-parameter law exactly.
    fn exact(warming: f64, start: f64, room: f64, hours: f64) -> f64 {
        room - (room - start) * libm::exp(-warming * hours)
    }

    proptest! {
        #[test]
        fn recovers_the_coefficient_of_an_ideal_fridge(
            warming in 0.02..0.5_f64, start in 0.0..6.0_f64, room in 15.0..40.0_f64,
        ) {
            let mut warmup = Warmup::new(0, start, start, room);
            for at in (30..=7200).step_by(30) {
                let now = exact(warming, start, room, f64::from(at) / 3600.0);
                warmup.step(at, now, now, room);
            }
            let observed = warmup.observed_warming().unwrap();
            prop_assert!((observed / warming - 1.0).abs() < 1e-3);
        }

        #[test]
        fn decay_formula_matches_the_exact_crossing_time(
            warming in 0.02..0.5_f64, start in 0.0..6.0_f64, room in 15.0..40.0_f64,
        ) {
            let hours = decay_needed(start, room, 8.0) / warming;
            prop_assert!((exact(warming, start, room, hours) - 8.0).abs() < 1e-9);
        }
    }
}
