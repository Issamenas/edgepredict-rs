//! Everything the device does between its sensors and its radio.
//!
//! `no_std` and allocation-free, so the code compiles for an ESP32-C3. The board support code
//! that reads sensors and sends HTTP is not part of this crate; the CLI's virtual device plays
//! that role today.
//!
//! The device monitors on its own. The network only carries history, so the buzzer keeps
//! working when the server or the router is down, which is exactly when the power is out.
#![no_std]

#[cfg(test)]
extern crate std;

use edgepredict_core::{FridgeConfig, HoldoverModel, Monitor, RawSample, Status, Step};

/// Monitors a fridge and keeps up to `N` samples until the server confirms them.
///
/// A sample is identified by its time. Unlike a counter, that survives a device whose battery
/// ran flat, provided that its clock is set again before it starts sampling.
#[derive(Debug, Clone)]
pub struct Agent<const N: usize> {
    monitor: Monitor,
    queue: heapless::Deque<RawSample, N>,
    dropped: u32,
}

impl<const N: usize> Agent<N> {
    /// Creates an agent with an empty queue.
    pub fn new(config: FridgeConfig, model: &'static HoldoverModel) -> Self {
        const { assert!(N > 0, "the queue needs room for at least one sample") };
        Self { monitor: Monitor::new(config, model), queue: heapless::Deque::new(), dropped: 0 }
    }

    /// Processes a sample and queues it for upload. A full queue loses its oldest sample.
    pub fn tick(&mut self, sample: RawSample) -> Step {
        if self.queue.is_full() {
            self.queue.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        let queued = self.queue.push_back(sample);
        debug_assert!(queued.is_ok());
        self.monitor.step(&sample)
    }

    /// Samples waiting for the server, oldest first.
    pub fn pending(&self) -> impl ExactSizeIterator<Item = &RawSample> {
        self.queue.iter()
    }

    /// Forgets every sample taken up to and including `at`, which the server has stored.
    pub fn acknowledge(&mut self, at: u32) {
        while self.queue.front().is_some_and(|sample| sample.at <= at) {
            self.queue.pop_front();
        }
    }

    /// Samples lost because the server was away for too long.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    /// The latest status.
    pub fn status(&self) -> Option<&Status> {
        self.monitor.status()
    }

    /// Whether the buzzer should sound.
    pub fn buzzer(&self) -> bool {
        self.status().is_some_and(|status| status.alarm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use edgepredict_core::{RawTemp, pretrained::PRETRAINED};
    use proptest::prelude::*;
    use std::vec::Vec;

    fn sample(at: u32) -> RawSample {
        let temp = RawTemp::from_celsius(4.0);
        RawSample { at, air: temp, probe: temp, room: RawTemp::from_celsius(25.0), mains: true }
    }

    #[test]
    fn a_day_and_a_half_of_history_fits_in_a_quarter_of_the_chips_memory() {
        // 4096 samples at 30 s are 34 hours. The ESP32-C3 has 400 KiB of SRAM.
        assert!(size_of::<Agent<4096>>() <= 100 * 1024, "{}", size_of::<Agent<4096>>());
    }

    proptest! {
        /// Whatever the network does, the server gets every sample that was not dropped, once
        /// and in order, and only the oldest are ever dropped.
        #[test]
        fn delivery_is_ordered_and_loses_only_the_oldest(
            uploads in proptest::collection::vec((any::<bool>(), any::<bool>(), 1..6_usize), 1..80)
        ) {
            let mut agent = Agent::<8>::new(FridgeConfig::default(), &PRETRAINED);
            let mut stored: Vec<u32> = Vec::new();
            for (i, &(sent, confirmed, batch)) in uploads.iter().enumerate() {
                agent.tick(sample(i as u32 * 30));
                if sent {
                    let batch: Vec<u32> = agent.pending().take(batch).map(|s| s.at).collect();
                    for &at in &batch {
                        if stored.last().is_none_or(|&last| at > last) {
                            stored.push(at);
                        }
                    }
                    if confirmed {
                        agent.acknowledge(*batch.last().unwrap());
                    }
                }
            }
            prop_assert!(stored.is_sorted_by(|a, b| a < b));
            let waiting = agent.pending().filter(|s| !stored.contains(&s.at)).count();
            prop_assert!(stored.len() + waiting + agent.dropped() as usize >= uploads.len());
        }
    }
}
