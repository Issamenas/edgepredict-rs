//! Notices a fridge that slowly gets worse, by comparing it with its own first days.
//!
//! The quantity watched is *effort*: compressor duty per °C of difference to the room. Dividing
//! by the difference keeps a hot week from looking like a fault.

use crate::cycle::CycleStats;
use crate::sensor::Timestamp;

/// The most likely reason for rising effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Cause {
    /// Cooling got weaker while warming did not change: dirty condenser or lost refrigerant.
    WeakCooling,
    /// Warming got faster: worn door seal or damaged insulation.
    HeatEntering,
}

/// A change in the long-term verdict.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HealthChange {
    /// Effort has clearly risen.
    Degrading {
        /// Most likely reason.
        cause: Cause,
        /// Extra effort compared with the first days, percent.
        extra_percent: f64,
    },
    /// Effort is back to its old level.
    Recovered,
}

#[derive(Debug, Clone, Copy, Default)]
struct Mean {
    count: u32,
    average: f64,
    squares: f64,
}

impl Mean {
    fn add(&mut self, value: f64) {
        self.count += 1;
        let delta = value - self.average;
        self.average += delta / f64::from(self.count);
        self.squares += delta * (value - self.average);
    }

    fn deviation(&self) -> f64 {
        if self.count < 2 { 0.0 } else { libm::sqrt(self.squares / f64::from(self.count - 1)) }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Daily {
    effort: Mean,
    warm: Mean,
}

/// Learns a baseline and then runs a one-sided CUSUM test on daily effort.
#[derive(Debug, Clone, Default)]
pub struct HealthTracker {
    day_start: Option<Timestamp>,
    current: Daily,
    baseline: Daily,
    recent_warm: f64,
    score: f64,
    degrading: Option<Cause>,
}

impl HealthTracker {
    const DAY: u32 = 86_400;
    /// Days used as the fridge's own reference.
    pub const BASELINE_DAYS: u32 = 10;
    /// Clean cycles that a day needs to count.
    const MIN_CYCLES: u32 = 5;
    /// Daily deviations below this many standard deviations are ignored.
    const SLACK: f64 = 1.0;
    /// Accumulated excess that raises the alarm.
    const THRESHOLD: f64 = 8.0;
    /// Smallest standard deviation believed, as a fraction. Ten days cannot prove less.
    const MIN_DEVIATION: f64 = 0.04;
    /// Rise of the logarithmic warming rate that points at heat entering.
    const WARMING_RISE: f64 = 0.10;

    /// The current verdict.
    pub fn degrading(&self) -> Option<Cause> {
        self.degrading
    }

    /// Adds one undisturbed cycle.
    pub fn add_cycle(&mut self, at: Timestamp, cycle: &CycleStats) -> Option<HealthChange> {
        let day_start = *self.day_start.get_or_insert(at);
        let change = if at.saturating_sub(day_start) >= Self::DAY {
            self.day_start = Some(at);
            self.close_day()
        } else {
            None
        };
        self.current.effort.add(libm::log(cycle.duty / cycle.gap));
        self.current.warm.add(libm::log(cycle.warm_rate.max(1e-3)));
        change
    }

    fn close_day(&mut self) -> Option<HealthChange> {
        let today = core::mem::take(&mut self.current);
        if today.effort.count < Self::MIN_CYCLES {
            return None;
        }
        if self.baseline.effort.count < Self::BASELINE_DAYS {
            self.baseline.effort.add(today.effort.average);
            self.baseline.warm.add(today.warm.average);
            self.recent_warm = self.baseline.warm.average;
            return None;
        }
        self.recent_warm += 0.3 * (today.warm.average - self.recent_warm);
        let rise = today.effort.average - self.baseline.effort.average;
        let deviation = self.baseline.effort.deviation().max(Self::MIN_DEVIATION);
        // The cap bounds how long a repaired fridge needs to prove itself.
        self.score =
            (self.score + rise / deviation - Self::SLACK).clamp(0.0, 1.5 * Self::THRESHOLD);

        match self.degrading {
            None if self.score > Self::THRESHOLD => {
                let warming_rise = self.recent_warm - self.baseline.warm.average;
                let cause = if warming_rise > Self::WARMING_RISE {
                    Cause::HeatEntering
                } else {
                    Cause::WeakCooling
                };
                self.degrading = Some(cause);
                let extra_percent = (libm::exp(rise) - 1.0) * 100.0;
                Some(HealthChange::Degrading { cause, extra_percent })
            }
            Some(_) if self.score <= 0.0 => {
                self.degrading = None;
                Some(HealthChange::Recovered)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cycle(duty: f64, warm_rate: f64) -> CycleStats {
        CycleStats {
            warm_rate,
            cool_rate: 10.0,
            duty,
            gap: 20.0,
            off_seconds: 1200.0,
            period_seconds: 1800.0,
            air_max: 5.0,
            probe_damping: 0.2,
        }
    }

    fn run(
        days: core::ops::Range<u32>,
        duty: f64,
        warm: f64,
        tracker: &mut HealthTracker,
    ) -> Option<HealthChange> {
        let mut last = None;
        for at in (days.start * 86_400..days.end * 86_400).step_by(3600) {
            last = tracker.add_cycle(at, &cycle(duty, warm)).or(last);
        }
        last
    }

    #[test]
    fn separates_weak_cooling_from_heat_entering() {
        let mut tracker = HealthTracker::default();
        assert_eq!(run(0..30, 0.3, 0.5, &mut tracker), None);
        let mut seal = tracker.clone();
        assert!(matches!(
            run(30..40, 0.4, 0.5, &mut tracker),
            Some(HealthChange::Degrading { cause: Cause::WeakCooling, .. })
        ));
        assert!(matches!(
            run(30..40, 0.4, 0.7, &mut seal),
            Some(HealthChange::Degrading { cause: Cause::HeatEntering, .. })
        ));
    }

    #[test]
    fn a_repair_clears_the_verdict() {
        let mut tracker = HealthTracker::default();
        run(0..12, 0.3, 0.5, &mut tracker);
        run(12..20, 0.4, 0.5, &mut tracker);
        assert!(tracker.degrading().is_some());
        assert_eq!(run(20..40, 0.3, 0.5, &mut tracker), Some(HealthChange::Recovered));
    }
}
