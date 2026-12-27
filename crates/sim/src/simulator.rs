use edgepredict_core::sensor::{RawSample, RawTemp, Timestamp};

use crate::fridge::{Fridge, FridgeSpec, Inputs};
use crate::population::Shop;
use crate::rng::Rng;

/// Time between two samples, seconds.
pub const SAMPLE_SECONDS: u32 = 30;
const STEP_SECONDS: f64 = 5.0;
const DAY: f64 = 86_400.0;

/// Something that goes wrong. Times are seconds since the start of the simulation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Incident {
    /// Mains power fails.
    PowerCut {
        /// Start.
        from: u32,
        /// End.
        until: u32,
    },
    /// The compressor stops working for good.
    CompressorFailure {
        /// Start.
        from: u32,
    },
    /// Someone forgets to close the door.
    DoorLeftOpen {
        /// Start.
        from: u32,
        /// End.
        until: u32,
    },
    /// Cooling power fades: dirty condenser or refrigerant leak.
    CoolingLoss {
        /// Start.
        from: u32,
        /// Share of the original power lost per day.
        per_day: f64,
    },
    /// The door seal wears out.
    SealWear {
        /// Start.
        from: u32,
        /// Added conductance per day, W/K.
        per_day: f64,
    },
}

/// Hidden state that no sensor reports. Only for evaluation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Truth {
    /// Food temperature, °C.
    pub food: f64,
    /// Exact temperature inside the probe bottle, °C.
    pub probe: f64,
    /// Whether the compressor runs.
    pub compressor: bool,
    /// Whether the door is open.
    pub door_open: bool,
}

/// One virtual fridge with sensors, users and incidents.
#[derive(Debug, Clone)]
pub struct Simulator {
    fridge: Fridge,
    shop: Shop,
    incidents: Vec<Incident>,
    epoch: Timestamp,
    seconds: f64,
    room_noise: f64,
    outage_heat: f64,
    door_closes_at: f64,
    next_restock: f64,
    usual_food: f64,
    offsets: [f64; 3],
    behaviour: Rng,
    sensors: Rng,
}

impl Simulator {
    /// Creates a simulation that starts at `epoch`, which should be midnight.
    pub fn new(spec: FridgeSpec, shop: Shop, epoch: Timestamp, seed: u64) -> Self {
        let mut sensors = Rng::new(seed, 2);
        // The DS18B20 is specified to ±0.5 °C.
        let offsets = [0; 3].map(|_| (0.15 * sensors.normal()).clamp(-0.5, 0.5));
        Self {
            fridge: Fridge::new(spec),
            shop,
            incidents: Vec::new(),
            epoch,
            seconds: 0.0,
            room_noise: 0.0,
            outage_heat: 0.0,
            door_closes_at: 0.0,
            next_restock: 9.0 * 3600.0,
            usual_food: spec.food_capacity,
            offsets,
            behaviour: Rng::new(seed, 1),
            sensors,
        }
    }

    /// Schedules an incident.
    pub fn add_incident(&mut self, incident: Incident) {
        self.incidents.push(incident);
    }

    /// Seconds simulated so far.
    pub fn elapsed(&self) -> u32 {
        self.seconds as u32
    }

    /// Simulates until the next sample is due and takes it.
    pub fn next_sample(&mut self) -> (RawSample, Truth) {
        let steps = SAMPLE_SECONDS / STEP_SECONDS as u32;
        let mut inputs = self.inputs();
        for _ in 0..steps {
            inputs = self.inputs();
            self.fridge.step(STEP_SECONDS, &inputs);
            self.seconds += STEP_SECONDS;
        }
        let truth = Truth {
            food: self.fridge.food,
            probe: self.fridge.probe,
            compressor: self.fridge.compressor,
            door_open: inputs.door_open,
        };
        let sample = RawSample {
            at: self.epoch + self.elapsed(),
            air: self.measure(0, self.fridge.air),
            probe: self.measure(1, self.fridge.probe),
            room: self.measure(2, inputs.room),
            mains: inputs.mains,
        };
        (sample, truth)
    }

    fn inputs(&mut self) -> Inputs {
        let now = self.seconds;
        let active = |from: u32, until: u32| now >= f64::from(from) && now < f64::from(until);
        let days_since = |from: u32| ((now - f64::from(from)) / DAY).max(0.0);
        let mut mains = true;
        let mut forgotten_door = false;
        let mut cooling_health = 1.0;
        let mut seal_damage = 0.0;
        for incident in &self.incidents {
            match *incident {
                Incident::PowerCut { from, until } => mains &= !active(from, until),
                Incident::CompressorFailure { from } => {
                    if active(from, u32::MAX) {
                        cooling_health = 0.0;
                    }
                }
                Incident::DoorLeftOpen { from, until } => forgotten_door |= active(from, until),
                Incident::CoolingLoss { from, per_day } => {
                    cooling_health *= (1.0 - per_day * days_since(from)).max(0.0);
                }
                Incident::SealWear { from, per_day } => seal_damage += per_day * days_since(from),
            }
        }
        if !mains {
            seal_damage += self.shop.outage_leak;
        }
        Inputs {
            room: self.room(mains),
            mains,
            door_open: self.door(mains) || forgotten_door,
            cooling_health,
            seal_damage,
        }
    }

    fn room(&mut self, mains: bool) -> f64 {
        // Slow random drift with a time constant of two hours and a deviation of 0.6 °C.
        let keep = libm::exp(-STEP_SECONDS / 7200.0);
        let kick = 0.6 * libm::sqrt(1.0 - keep * keep) * self.behaviour.normal();
        self.room_noise = self.room_noise * keep + kick;
        let target = if mains { 0.0 } else { self.shop.outage_room_rise };
        self.outage_heat += (target - self.outage_heat) * STEP_SECONDS / 10_800.0;
        // Warmest at 15:00.
        let phase = core::f64::consts::TAU * (self.seconds / DAY - 0.625);
        self.shop.room_mean
            + self.shop.room_swing * libm::cos(phase)
            + self.room_noise
            + self.outage_heat
    }

    fn door(&mut self, mains: bool) -> bool {
        if self.seconds < self.door_closes_at {
            return true;
        }
        let hour = self.seconds % DAY / 3600.0;
        if !(8.0..21.0).contains(&hour) {
            return false;
        }
        if self.seconds >= self.next_restock && mains {
            self.next_restock += DAY;
            if self.behaviour.chance(0.6) {
                let food = self.usual_food * self.behaviour.range(0.7, 1.3);
                self.fridge.restock(food, self.behaviour.range(6.0, 16.0));
                self.door_closes_at = self.seconds + self.behaviour.range(60.0, 180.0);
                return true;
            }
        }
        let share = if mains { 1.0 } else { self.shop.outage_door_share };
        if self.behaviour.chance(self.shop.door_rate * share * STEP_SECONDS / 3600.0) {
            let seconds = self.shop.door_seconds * libm::exp(0.6 * self.behaviour.normal());
            self.door_closes_at = self.seconds + seconds.min(60.0);
            return true;
        }
        false
    }

    fn measure(&mut self, sensor: usize, truth: f64) -> Option<RawTemp> {
        let noise = 0.03 * self.sensors.normal();
        let glitch = self.sensors.unit();
        if glitch < 0.002 {
            return None;
        }
        if glitch < 0.0022 {
            return Some(RawTemp::POWER_ON_RESET);
        }
        RawTemp::from_celsius(truth + self.offsets[sensor] + noise)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::population::{Population, sample_setup};
    use proptest::prelude::{ProptestConfig, prop_assert, proptest};

    fn simulator(seed: u64) -> Simulator {
        let (spec, shop) = sample_setup(Population::Standard, &mut Rng::new(seed, 0));
        Simulator::new(spec, shop, 0, seed)
    }

    #[test]
    fn healthy_fridges_keep_food_cold_with_a_plausible_duty() {
        for seed in 0..30 {
            let mut simulator = simulator(seed);
            let (mut on, mut total) = (0_u32, 0_u32);
            for _ in 0..3 * 2880 {
                let (_, truth) = simulator.next_sample();
                on += u32::from(truth.compressor);
                total += 1;
                assert!((0.0..8.0).contains(&truth.food), "seed {seed}: food {}", truth.food);
            }
            let duty = f64::from(on) / f64::from(total);
            assert!((0.08..0.75).contains(&duty), "seed {seed}: duty {duty}");
        }
    }

    #[test]
    fn same_seed_gives_the_same_run() {
        let run = |seed| {
            let mut simulator = simulator(seed);
            (0..2880).map(|_| simulator.next_sample().0).collect::<Vec<_>>()
        };
        assert_eq!(run(7), run(7));
        assert_ne!(run(7), run(8));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]
        /// Without cooling nothing can leave the range spanned by its surroundings.
        #[test]
        fn passive_warming_respects_thermodynamics(seed in 0..10_000_u64, room in 10.0..45.0_f64) {
            let (spec, _) = sample_setup(Population::Standard, &mut Rng::new(seed, 0));
            let mut fridge = Fridge::new(spec);
            let inputs = Inputs {
                room, mains: false, door_open: false, cooling_health: 1.0, seal_damage: 0.0,
            };
            let mut last_food = fridge.food;
            for _ in 0..5000 {
                fridge.step(STEP_SECONDS, &inputs);
                for t in [fridge.air, fridge.wall, fridge.food, fridge.probe] {
                    prop_assert!(t >= spec.setpoint - 1e-9 && t <= room + 1e-9);
                }
                last_food = f64::max(last_food, fridge.food);
            }
            prop_assert!(last_food <= room);
        }
    }
}
