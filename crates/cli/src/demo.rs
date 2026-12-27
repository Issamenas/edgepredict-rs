//! `demo`: a server and four simulated fridges in one process, in fast motion.

use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use edgepredict_core::RawSample;
use edgepredict_server::{Engine, FridgeSettings, Options};
use edgepredict_sim::SAMPLE_SECONDS;
use edgepredict_sim::demo::{Actor, HISTORY, LIMIT_C, cast, epoch};

use crate::serve::{listen_until_stopped, runtime};

#[derive(clap::Args)]
pub struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// Simulated seconds per real second. At 60, an hour takes a minute.
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..=3600))]
    speed: u32,
}

pub fn run(args: &Args) -> anyhow::Result<()> {
    let now = u32::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
    let epoch = epoch(now);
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
