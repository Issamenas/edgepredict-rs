//! Learns how a fridge behaves in normal operation from its air temperature alone.
//!
//! A thermostat makes the air temperature zigzag. The turning points reveal when the compressor
//! runs, so no current sensor is needed.

use crate::sensor::Timestamp;

/// Whether the air is currently being cooled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Compressor running.
    Cooling,
    /// Compressor off.
    Warming,
}

/// Typical behaviour, averaged over recent undisturbed cycles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CycleStats {
    /// Relative warming speed of the air with the compressor off, per hour and per °C of gap.
    pub warm_rate: f64,
    /// Cooling speed of the air with the compressor on, °C per hour.
    pub cool_rate: f64,
    /// Share of time that the compressor runs.
    pub duty: f64,
    /// Room minus inside air, °C.
    pub gap: f64,
    /// Compressor-off time per cycle, seconds.
    pub off_seconds: f64,
    /// Whole cycle, seconds.
    pub period_seconds: f64,
    /// Highest air temperature in a cycle, °C.
    pub air_max: f64,
    /// Movement of the food probe relative to the air within a cycle.
    pub probe_damping: f64,
}

impl CycleStats {
    fn blend(&mut self, new: &Self, weight: f64) {
        let mix = |old: &mut f64, new: f64| *old += weight * (new - *old);
        mix(&mut self.warm_rate, new.warm_rate);
        mix(&mut self.cool_rate, new.cool_rate);
        mix(&mut self.duty, new.duty);
        mix(&mut self.gap, new.gap);
        mix(&mut self.off_seconds, new.off_seconds);
        mix(&mut self.period_seconds, new.period_seconds);
        mix(&mut self.air_max, new.air_max);
        mix(&mut self.probe_damping, new.probe_damping);
    }
}

#[derive(Debug, Clone, Copy)]
struct Swing {
    start: (Timestamp, f64),
    extreme: (Timestamp, f64),
    gap_sum: f64,
    samples: u32,
    disturbed: bool,
}

impl Swing {
    fn begin(at: Timestamp, air: f64) -> Self {
        Self { start: (at, air), extreme: (at, air), gap_sum: 0.0, samples: 0, disturbed: false }
    }

    fn seconds(&self) -> f64 {
        f64::from(self.extreme.0.saturating_sub(self.start.0))
    }

    fn change(&self) -> f64 {
        (self.extreme.1 - self.start.1).abs()
    }

    fn mean_gap(&self) -> f64 {
        self.gap_sum / f64::from(self.samples.max(1))
    }
}

/// Splits the air temperature into cooling and warming phases and averages clean cycles.
#[derive(Debug, Clone, Default)]
pub struct CycleTracker {
    phase: Option<Phase>,
    swing: Option<Swing>,
    warming: Option<Swing>,
    probe_range: Option<(f64, f64)>,
    stats: Option<CycleStats>,
    clean_cycles: u32,
    last_cooling: Option<Timestamp>,
}

impl CycleTracker {
    /// A reversal smaller than this is treated as noise, °C.
    const REVERSAL: f64 = 0.5;
    /// Clean cycles needed before the averages are trusted.
    const MIN_CYCLES: u32 = 8;
    /// Weight of a new cycle in the running averages.
    const WEIGHT: f64 = 0.04;

    /// Feeds one sample. Returns the cycle that it completed, if that cycle was undisturbed.
    pub fn step(&mut self, at: Timestamp, air: f64, probe: f64, room: f64) -> Option<CycleStats> {
        let (low, high) = self.probe_range.unwrap_or((probe, probe));
        self.probe_range = Some((low.min(probe), high.max(probe)));

        let swing = self.swing.get_or_insert_with(|| Swing::begin(at, air));
        swing.gap_sum += room - air;
        swing.samples += 1;

        let phase = match self.phase {
            Some(phase) => phase,
            None if air > swing.start.1 + Self::REVERSAL => Phase::Warming,
            None if air < swing.start.1 - Self::REVERSAL => Phase::Cooling,
            None => return None,
        };
        if self.phase.is_none() {
            self.phase = Some(phase);
            // The first swing began at an arbitrary moment, so it says nothing about a full one.
            swing.disturbed = true;
        }

        let (extends, reversed) = match phase {
            Phase::Warming => (air >= swing.extreme.1, air < swing.extreme.1 - Self::REVERSAL),
            Phase::Cooling => (air <= swing.extreme.1, air > swing.extreme.1 + Self::REVERSAL),
        };
        if phase == Phase::Cooling && extends {
            self.last_cooling = Some(at);
        }
        if extends {
            swing.extreme = (at, air);
            return None;
        }
        if !reversed {
            return None;
        }

        let finished = *swing;
        self.swing = Some(Swing::begin(finished.extreme.0, finished.extreme.1));
        match phase {
            Phase::Warming => {
                self.phase = Some(Phase::Cooling);
                self.last_cooling = Some(at);
                self.warming = Some(finished);
                None
            }
            Phase::Cooling => {
                self.phase = Some(Phase::Warming);
                let warming = self.warming.take();
                let probe_range = self.probe_range.replace((probe, probe));
                let cycle = Self::measure(&warming?, &finished, probe_range)?;
                self.clean_cycles = self.clean_cycles.saturating_add(1);
                match &mut self.stats {
                    Some(stats) => {
                        let weight = Self::WEIGHT.max(1.0 / f64::from(self.clean_cycles));
                        stats.blend(&cycle, weight);
                    }
                    None => self.stats = Some(cycle),
                }
                Some(cycle)
            }
        }
    }

    fn measure(warm: &Swing, cool: &Swing, probe: Option<(f64, f64)>) -> Option<CycleStats> {
        let (off, on) = (warm.seconds(), cool.seconds());
        let gap = f64::midpoint(warm.mean_gap(), cool.mean_gap());
        if warm.disturbed || cool.disturbed || off < 60.0 || on < 60.0 || gap < 2.0 {
            return None;
        }
        let (probe_low, probe_high) = probe?;
        Some(CycleStats {
            warm_rate: warm.change() / warm.mean_gap().max(1.0) / off * 3600.0,
            cool_rate: cool.change() / on * 3600.0,
            duty: on / (on + off),
            gap,
            off_seconds: off,
            period_seconds: on + off,
            air_max: warm.extreme.1,
            probe_damping: (probe_high - probe_low) / warm.change().max(0.5),
        })
    }

    /// Marks the current phase as unusual, for example because the door was opened.
    pub fn disturb(&mut self) {
        if let Some(swing) = &mut self.swing {
            swing.disturbed = true;
        }
    }

    /// Forgets the phase in progress, for example after a power cut, but keeps the averages.
    pub fn restart(&mut self) {
        self.phase = None;
        self.swing = None;
        self.warming = None;
        self.probe_range = None;
        self.last_cooling = None;
    }

    /// Averages, once enough clean cycles have been seen.
    pub fn stats(&self) -> Option<&CycleStats> {
        self.stats.as_ref().filter(|_| self.clean_cycles >= Self::MIN_CYCLES)
    }

    /// When the air was last seen getting colder.
    pub fn last_cooling(&self) -> Option<Timestamp> {
        self.last_cooling
    }

    /// The phase in progress.
    pub fn phase(&self) -> Option<Phase> {
        self.phase
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A perfect zigzag: 20 minutes up from 2 to 5 °C, 10 minutes down.
    fn zigzag(second: u32) -> f64 {
        let position = f64::from(second % 1800);
        if position < 1200.0 { 2.0 + position / 400.0 } else { 5.0 - (position - 1200.0) / 200.0 }
    }

    #[test]
    fn recovers_duty_and_period_of_a_known_cycle() {
        let mut tracker = CycleTracker::default();
        for at in (0..1800 * 30).step_by(30) {
            tracker.step(at, zigzag(at), 3.5, 25.0);
        }
        let stats = tracker.stats().expect("30 cycles are enough");
        assert!((stats.duty - 1.0 / 3.0).abs() < 0.02, "{stats:?}");
        assert!((stats.period_seconds - 1800.0).abs() < 60.0, "{stats:?}");
        assert!((stats.cool_rate - 18.0).abs() < 0.5, "{stats:?}");
    }

    #[test]
    fn disturbed_cycles_do_not_count() {
        let mut tracker = CycleTracker::default();
        for at in (0..1800 * 30).step_by(30) {
            tracker.step(at, zigzag(at), 3.5, 25.0);
            tracker.disturb();
        }
        assert!(tracker.stats().is_none());
    }
}
