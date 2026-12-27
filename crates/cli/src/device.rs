//! `device`: a virtual sensor board. It runs the same code as real hardware would.

use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use clap::ValueEnum;
use edgepredict_core::pretrained::PRETRAINED;
use edgepredict_core::{FridgeConfig, Step};
use edgepredict_device::Agent;
use edgepredict_server::{FridgeSettings, Upload};
use edgepredict_sim::{Incident, Population, Rng, SAMPLE_SECONDS, Simulator, sample_setup};
use serde::Serialize;

const DAY: u32 = 86_400;
const QUEUE: usize = 4096;
const BATCH: usize = 500;

#[derive(clap::Args)]
pub struct Args {
    /// Identifier of the fridge.
    #[arg(long, default_value = "fridge-1")]
    id: String,
    /// Name shown on the dashboard. Defaults to the identifier.
    #[arg(long)]
    name: Option<String>,
    /// Highest allowed food temperature, °C.
    #[arg(long, default_value_t = 8.0)]
    limit: f64,
    /// Server to send samples to.
    #[arg(long, default_value = "http://127.0.0.1:8080")]
    server: String,
    /// Token of the server.
    #[arg(long, env = "EDGEPREDICT_TOKEN", hide_env_values = true)]
    token: Option<String>,
    /// Selects the simulated fridge, shop and weather.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Days of history to send before continuing in real time.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(0..=60))]
    history_days: u32,
    /// What goes wrong when the history ends.
    #[arg(long, value_enum)]
    incident: Option<Trouble>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Trouble {
    /// The power fails.
    PowerCut,
    /// The compressor dies.
    Compressor,
    /// Someone forgets to close the door.
    Door,
}

impl Trouble {
    pub fn starting(self, from: u32) -> Incident {
        match self {
            Self::PowerCut => Incident::PowerCut { from, until: u32::MAX },
            Self::Compressor => Incident::CompressorFailure { from },
            Self::Door => Incident::DoorLeftOpen { from, until: u32::MAX },
        }
    }
}

pub fn run(args: &Args) -> anyhow::Result<()> {
    let now = u32::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
    let history = args.history_days * DAY;
    let start = now.checked_sub(history).context("the computer's clock is wrong")?;
    let (spec, shop) = sample_setup(Population::Standard, &mut Rng::new(args.seed, 0));
    let mut simulator = Simulator::new(spec, shop, start, args.seed);
    if let Some(trouble) = args.incident {
        simulator.add_incident(trouble.starting(history));
    }

    let config = FridgeConfig { limit_c: args.limit };
    let mut agent = Agent::<QUEUE>::new(config, &PRETRAINED);
    let uplink = Uplink::new(&args.server, &args.id, args.token.as_deref());
    let settings = FridgeSettings {
        name: args.name.clone().unwrap_or_else(|| args.id.clone()),
        limit_c: args.limit,
    };
    uplink.register(&settings).with_context(|| format!("cannot register at {}", args.server))?;

    let started = Instant::now();
    let mut next_try = Instant::now();
    loop {
        // Sampling never waits for the network once the history has been sent.
        let ahead = simulator.elapsed() + SAMPLE_SECONDS;
        let due = Duration::from_secs(u64::from(ahead.saturating_sub(history)));
        thread::sleep(due.saturating_sub(started.elapsed()));
        announce(&agent.tick(simulator.next_sample().0));

        let live = simulator.elapsed() >= history;
        while Instant::now() >= next_try && (agent.pending().len() >= BATCH || live) {
            let batch: Vec<_> = agent.pending().take(BATCH).copied().collect();
            if batch.is_empty() {
                break;
            }
            match uplink.send(&batch) {
                Ok(Upload { acknowledged: Some(at), .. }) => agent.acknowledge(at),
                Ok(_) => bail!("the server stored nothing"),
                Err(error) => {
                    tracing::warn!(waiting = agent.pending().len(), "upload failed: {error:#}");
                    next_try = Instant::now() + Duration::from_secs(5);
                    if !live {
                        // Backfilling is faster than real time and would overflow the queue.
                        thread::sleep(Duration::from_secs(5));
                    }
                }
            }
        }
    }
}

fn announce(step: &Step) {
    for event in &step.events {
        tracing::info!(at = event.at, severity = ?event.kind.severity(), "{:?}", event.kind);
    }
}

struct Uplink {
    agent: ureq::Agent,
    url: String,
    authorization: Option<String>,
}

impl Uplink {
    fn new(server: &str, id: &str, token: Option<&str>) -> Self {
        let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10)));
        Self {
            agent: config.build().into(),
            url: format!("{}/api/v1/fridges/{id}", server.trim_end_matches('/')),
            authorization: token.map(|token| format!("Bearer {token}")),
        }
    }

    fn register(&self, settings: &FridgeSettings) -> anyhow::Result<()> {
        let mut request = self.agent.put(&self.url);
        if let Some(value) = &self.authorization {
            request = request.header("authorization", value);
        }
        request.send_json(settings)?;
        Ok(())
    }

    fn send(&self, samples: &[impl Serialize]) -> anyhow::Result<Upload> {
        let mut request = self.agent.post(format!("{}/samples", self.url));
        if let Some(value) = &self.authorization {
            request = request.header("authorization", value);
        }
        let mut response = request.send_json(serde_json::json!({ "samples": samples }))?;
        Ok(response.body_mut().read_json()?)
    }
}
