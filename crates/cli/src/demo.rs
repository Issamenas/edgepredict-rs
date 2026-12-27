//! `demo`: a server and four simulated fridges in one process, in fast motion.

use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use edgepredict_core::RawSample;
use edgepredict_server::{Engine, FridgeSettings, Options};
use edgepredict_sim::{Incident, Population, Rng, SAMPLE_SECONDS, Simulator, sample_setup};

use crate::device::Trouble;
use crate::serve::{listen_until_stopped, runtime};

const DAY: u32 = 86_400;
const HOUR: u32 = 3600;
/// Normal operation before the show begins, so that every fridge is known.
const HISTORY: u32 = 30 * DAY + 14 * HOUR;
const LIMIT_C: f64 = 8.0;

#[derive(clap::Args)]
pub struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// Simulated seconds per real second. At 60, an hour takes a minute.
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..=3600))]
    speed: u32,
}

struct Actor {
    id: &'static str,
    name: &'static str,
    population: Population,
    seed: u64,
    incident: Option<Incident>,
}

fn cast() -> [Actor; 4] {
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
            incident: Some(Trouble::Compressor.starting(soon + 20 * 60)),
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
    fn simulator(&self, epoch: u32) -> Simulator {
        let (spec, shop) = sample_setup(self.population, &mut Rng::new(self.seed, 0));
        let mut simulator = Simulator::new(spec, shop, epoch, self.seed);
        if let Some(incident) = self.incident {
            simulator.add_incident(incident);
        }
        simulator
    }
}

pub fn run(args: &Args) -> anyhow::Result<()> {
    let now = u32::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
    // Midnight, because the simulated shops follow the time of day.
    let epoch = (now - HISTORY) / DAY * DAY;
    let engine = Engine::in_memory()?;
    let period = Duration::from_secs_f64(f64::from(SAMPLE_SECONDS) / f64::from(args.speed));
    runtime()?.block_on(async {
        let mut shows = Vec::new();
        for actor in cast() {
            let engine = engine.clone();
            shows.push(tokio::spawn(async move { perform(&actor, &engine, epoch, period).await }));
        }
        tracing::info!("simulated data; one minute here is {} minutes there", args.speed);
        let options = Options { token: None, allow_future: true };
        let result = listen_until_stopped(args.listen, engine, options).await;
        for show in shows {
            show.abort();
        }
        result
    })
}

async fn perform(
    actor: &Actor,
    engine: &Engine,
    epoch: u32,
    period: Duration,
) -> anyhow::Result<()> {
    let settings = FridgeSettings { name: actor.name.to_owned(), limit_c: LIMIT_C };
    engine.register(actor.id.to_owned(), settings).await?;
    let mut simulator = actor.simulator(epoch);
    let mut history: Vec<RawSample> = Vec::new();
    while simulator.elapsed() < HISTORY {
        history.push(simulator.next_sample().0);
    }
    engine.upload(actor.id.to_owned(), history).await?;

    let mut clock = tokio::time::interval(period);
    loop {
        clock.tick().await;
        engine.upload(actor.id.to_owned(), vec![simulator.next_sample().0]).await?;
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
