//! The cast of the demonstration, shared by the `demo` command and the web page.

use crate::{Incident, Population, Rng, Simulator, sample_setup};

const DAY: u32 = 86_400;
const HOUR: u32 = 3600;

/// Normal operation before the show begins, so that every fridge is known, seconds.
pub const HISTORY: u32 = 30 * DAY + 14 * HOUR;
/// Highest allowed food temperature, °C.
pub const LIMIT_C: f64 = 8.0;

/// Start of the history for a show that begins around `now`. It is a midnight, because the
/// simulated shops follow the time of day.
pub fn epoch(now: u32) -> u32 {
    now.saturating_sub(HISTORY) / DAY * DAY
}

/// One fridge of the demonstration.
#[derive(Debug, Clone)]
pub struct Actor {
    /// Identifier.
    pub id: &'static str,
    /// Name shown to people.
    pub name: &'static str,
    /// Kind of fridge.
    pub population: Population,
    /// Selects the individual fridge.
    pub seed: u64,
    /// What goes wrong.
    pub incident: Option<Incident>,
}

/// Four fridges: a power cut, a dead compressor, a healthy one and one that wears out.
pub fn cast() -> [Actor; 4] {
    let soon = HISTORY + 5 * 60;
    [
        Actor {
            id: "butcher",
            name: "Butcher · meat",
            population: Population::Standard,
            seed: 11,
            incident: Some(Incident::PowerCut { from: soon, until: soon + 5 * HOUR }),
        },
        Actor {
            id: "cafe",
            name: "Café · desserts",
            population: Population::GlassDoor,
            seed: 21,
            incident: Some(Incident::CompressorFailure { from: soon + 20 * 60 }),
        },
        Actor {
            id: "grocery",
            name: "Grocery · dairy",
            population: Population::Standard,
            seed: 13,
            incident: None,
        },
        Actor {
            id: "restaurant",
            name: "Restaurant · kitchen",
            population: Population::Standard,
            seed: 14,
            incident: Some(Incident::CoolingLoss { from: 18 * DAY, per_day: 0.02 }),
        },
    ]
}

impl Actor {
    /// The fridge at the start of its history.
    pub fn simulator(&self, epoch: u32) -> Simulator {
        let (spec, shop) = sample_setup(self.population, &mut Rng::new(self.seed, 0));
        let mut simulator = Simulator::new(spec, shop, epoch, self.seed);
        if let Some(incident) = self.incident {
            simulator.add_incident(incident);
        }
        simulator
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use edgepredict_core::pretrained::PRETRAINED;
    use edgepredict_core::{EventKind, FridgeConfig, Monitor, Severity};

    /// A demonstration that shows the wrong thing is worse than none.
    #[test]
    fn every_actor_plays_its_part() {
        for actor in cast() {
            let mut simulator = actor.simulator(0);
            let mut monitor = Monitor::new(FridgeConfig { limit_c: LIMIT_C }, &PRETRAINED);
            let mut alerts = Vec::new();
            while simulator.elapsed() < HISTORY + 3 * HOUR {
                let events = monitor.step(&simulator.next_sample().0).events;
                let serious = events.iter().filter(|e| e.kind.severity() > Severity::Info);
                alerts.extend(serious.map(|event| event.kind));
            }
            let first = alerts.first();
            let as_planned = match actor.id {
                "butcher" => first == Some(&EventKind::PowerCut),
                "cafe" => first == Some(&EventKind::NotCooling),
                "restaurant" => matches!(first, Some(EventKind::Degrading { .. })),
                _ => first.is_none(),
            };
            assert!(as_planned, "{}: {alerts:?}", actor.id);
        }
    }
}
