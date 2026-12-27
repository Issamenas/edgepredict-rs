//! The single thread that owns every monitor and the database.

use std::collections::BTreeMap;
use std::path::Path;

use edgepredict_core::pretrained::PRETRAINED;
use edgepredict_core::{Event, FridgeConfig, Monitor, RawSample, Status};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::store::{HistoryPoint, Store, StoreError};

const QUEUE: usize = 256;
const MAX_FRIDGES: usize = 200;
/// Most points returned for a chart.
const CHART_POINTS: u32 = 720;

/// Why a request was refused.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// No fridge has this identifier.
    #[error("unknown fridge; register it first")]
    UnknownFridge,
    /// The settings are not usable.
    #[error("{0}")]
    InvalidSettings(&'static str),
    /// Past verdicts were made with the old limit, so it cannot change.
    #[error("the limit cannot change once samples exist; register a new fridge instead")]
    LimitIsFixed,
    /// Too many requests are waiting.
    #[error("busy; try again")]
    Busy,
    /// The engine has stopped.
    #[error("shutting down")]
    Stopped,
    /// The database failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// What the owner decides about a fridge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FridgeSettings {
    /// Name shown to people.
    pub name: String,
    /// Highest allowed temperature of the food probe, °C.
    pub limit_c: f64,
}

/// A fridge and its latest status.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fridge {
    /// Identifier used in URLs.
    pub id: String,
    /// Settings.
    #[serde(flatten)]
    pub settings: FridgeSettings,
    /// Latest status, once samples have arrived.
    pub status: Option<Status>,
}

/// Result of an upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upload {
    /// Samples up to and including this time are safely stored.
    pub acknowledged: Option<u32>,
    /// New samples in this upload.
    pub stored: usize,
    /// Samples that had been received before.
    pub repeated: usize,
}

type Reply<T> = oneshot::Sender<Result<T, EngineError>>;

enum Command {
    Register(String, FridgeSettings, Reply<Fridge>),
    Upload(String, Vec<RawSample>, Reply<Upload>),
    List(Reply<Vec<Fridge>>),
    History { id: String, hours: u32, reply: Reply<Vec<HistoryPoint>> },
    Samples { id: String, hours: u32, reply: Reply<Vec<RawSample>> },
    Events { id: String, limit: u32, reply: Reply<Vec<Event>> },
}

/// Handle to the engine thread. The thread stops when the last handle is dropped.
#[derive(Debug, Clone)]
pub struct Engine {
    commands: mpsc::Sender<Command>,
    updates: broadcast::Sender<Fridge>,
}

impl Engine {
    /// Opens the database and rebuilds every monitor by replaying its samples.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::start(Store::open(path)?)
    }

    /// Starts with an empty database that disappears at the end.
    pub fn in_memory() -> Result<Self, StoreError> {
        Self::start(Store::in_memory()?)
    }

    fn start(store: Store) -> Result<Self, StoreError> {
        let (commands, mut inbox) = mpsc::channel(QUEUE);
        let (updates, _) = broadcast::channel(QUEUE);
        let mut worker = Worker::recover(store, updates.clone())?;
        std::thread::Builder::new()
            .name("engine".into())
            .spawn(move || {
                while let Some(command) = inbox.blocking_recv() {
                    worker.handle(command);
                }
            })
            .expect("the system can start a thread");
        Ok(Self { commands, updates })
    }

    async fn ask<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, EngineError> {
        let (reply, answer) = oneshot::channel();
        self.commands.try_send(command(reply)).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => EngineError::Busy,
            mpsc::error::TrySendError::Closed(_) => EngineError::Stopped,
        })?;
        answer.await.map_err(|_| EngineError::Stopped)?
    }

    /// Creates a fridge or renames an existing one.
    pub async fn register(
        &self,
        id: String,
        settings: FridgeSettings,
    ) -> Result<Fridge, EngineError> {
        self.ask(|reply| Command::Register(id, settings, reply)).await
    }

    /// Stores samples in order of time. Repeating an upload is harmless.
    pub async fn upload(&self, id: String, samples: Vec<RawSample>) -> Result<Upload, EngineError> {
        self.ask(|reply| Command::Upload(id, samples, reply)).await
    }

    /// Every fridge with its latest status.
    pub async fn list(&self) -> Result<Vec<Fridge>, EngineError> {
        self.ask(Command::List).await
    }

    /// Averaged temperatures of the last `hours` before the latest sample.
    pub async fn history(&self, id: String, hours: u32) -> Result<Vec<HistoryPoint>, EngineError> {
        self.ask(|reply| Command::History { id, hours, reply }).await
    }

    /// Raw samples of the last `hours` before the latest sample.
    pub async fn samples(&self, id: String, hours: u32) -> Result<Vec<RawSample>, EngineError> {
        self.ask(|reply| Command::Samples { id, hours, reply }).await
    }

    /// The latest events, newest first.
    pub async fn events(&self, id: String, limit: u32) -> Result<Vec<Event>, EngineError> {
        self.ask(|reply| Command::Events { id, limit, reply }).await
    }

    /// Live updates. A slow subscriber misses updates rather than slowing down the engine.
    pub fn subscribe(&self) -> broadcast::Receiver<Fridge> {
        self.updates.subscribe()
    }
}

struct Watched {
    name: String,
    monitor: Monitor,
    last_at: Option<u32>,
}

impl Watched {
    fn view(&self, id: &str) -> Fridge {
        Fridge {
            id: id.to_owned(),
            settings: FridgeSettings {
                name: self.name.clone(),
                limit_c: self.monitor.config().limit_c,
            },
            status: self.monitor.status().copied(),
        }
    }
}

struct Worker {
    store: Store,
    fridges: BTreeMap<String, Watched>,
    updates: broadcast::Sender<Fridge>,
}

impl Worker {
    fn recover(store: Store, updates: broadcast::Sender<Fridge>) -> Result<Self, StoreError> {
        let mut fridges = BTreeMap::new();
        for stored in store.fridges()? {
            let mut monitor = Monitor::new(stored.config, &PRETRAINED);
            let mut last_at = None;
            store.for_each_sample(&stored.id, 0, |sample| {
                monitor.step(sample);
                last_at = Some(sample.at);
            })?;
            fridges.insert(stored.id, Watched { name: stored.name, monitor, last_at });
        }
        tracing::info!(fridges = fridges.len(), "state rebuilt from stored samples");
        Ok(Self { store, fridges, updates })
    }

    fn handle(&mut self, command: Command) {
        // A failed send means that the client is gone, which is not the engine's concern.
        match command {
            Command::Register(id, settings, reply) => {
                let _ = reply.send(self.register(&id, settings));
            }
            Command::Upload(id, samples, reply) => {
                let _ = reply.send(self.upload(&id, samples));
            }
            Command::List(reply) => {
                let list = self.fridges.iter().map(|(id, fridge)| fridge.view(id)).collect();
                let _ = reply.send(Ok(list));
            }
            Command::History { id, hours, reply } => {
                let _ = reply.send(self.history(&id, hours));
            }
            Command::Samples { id, hours, reply } => {
                let _ = reply.send(self.samples(&id, hours));
            }
            Command::Events { id, limit, reply } => {
                let _ = reply.send(
                    self.known(&id).and_then(|()| Ok(self.store.events(&id, limit.min(1000))?)),
                );
            }
        }
    }

    fn known(&self, id: &str) -> Result<(), EngineError> {
        self.fridges.contains_key(id).then_some(()).ok_or(EngineError::UnknownFridge)
    }

    fn register(&mut self, id: &str, settings: FridgeSettings) -> Result<Fridge, EngineError> {
        let FridgeSettings { name, limit_c } = settings;
        let valid_id = (1..=40).contains(&id.len())
            && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !valid_id {
            return Err(EngineError::InvalidSettings(
                "the identifier needs 1 to 40 of the characters a-z, 0-9 and -",
            ));
        }
        if name.trim().is_empty() || name.chars().count() > 80 {
            return Err(EngineError::InvalidSettings("the name needs 1 to 80 characters"));
        }
        if !(-5.0..=20.0).contains(&limit_c) {
            return Err(EngineError::InvalidSettings("the limit must be from -5 to 20 °C"));
        }
        if let Some(fridge) = self.fridges.get(id) {
            let unchanged = fridge.monitor.config().limit_c.to_bits() == limit_c.to_bits();
            if fridge.last_at.is_some() && !unchanged {
                return Err(EngineError::LimitIsFixed);
            }
        } else if self.fridges.len() >= MAX_FRIDGES {
            return Err(EngineError::InvalidSettings("too many fridges"));
        }
        self.store.save_fridge(id, &name, limit_c)?;
        let fridge = self
            .fridges
            .entry(id.to_owned())
            .and_modify(|fridge| {
                fridge.name.clone_from(&name);
                if fridge.last_at.is_none() {
                    fridge.monitor = Monitor::new(FridgeConfig { limit_c }, &PRETRAINED);
                }
            })
            .or_insert_with(|| Watched {
                name: name.clone(),
                monitor: Monitor::new(FridgeConfig { limit_c }, &PRETRAINED),
                last_at: None,
            });
        let view = fridge.view(id);
        let _ = self.updates.send(view.clone());
        Ok(view)
    }

    fn upload(&mut self, id: &str, mut samples: Vec<RawSample>) -> Result<Upload, EngineError> {
        let fridge = self.fridges.get_mut(id).ok_or(EngineError::UnknownFridge)?;
        let received = samples.len();
        samples.sort_by_key(|sample| sample.at);
        samples.dedup_by_key(|sample| sample.at);
        samples.retain(|sample| fridge.last_at.is_none_or(|last| sample.at > last));
        if let Some(last) = samples.last() {
            // Work on a copy, so that a failed write leaves the monitor where the database is.
            let mut monitor = fridge.monitor.clone();
            let mut events = Vec::new();
            for sample in &samples {
                events.extend(monitor.step(sample).events);
            }
            self.store.append(id, &samples, &events)?;
            fridge.monitor = monitor;
            fridge.last_at = Some(last.at);
            let _ = self.updates.send(fridge.view(id));
        }
        Ok(Upload {
            acknowledged: fridge.last_at,
            stored: samples.len(),
            repeated: received - samples.len(),
        })
    }

    fn window_start(&self, id: &str, hours: u32) -> Result<u32, EngineError> {
        self.known(id)?;
        let last = self.store.last_sample_at(id)?.unwrap_or(0);
        Ok(last.saturating_sub(hours.saturating_mul(3600)))
    }

    fn history(&self, id: &str, hours: u32) -> Result<Vec<HistoryPoint>, EngineError> {
        let from = self.window_start(id, hours)?;
        let period = (hours.saturating_mul(3600) / CHART_POINTS).max(30);
        Ok(self.store.history(id, from, period)?)
    }

    fn samples(&self, id: &str, hours: u32) -> Result<Vec<RawSample>, EngineError> {
        let from = self.window_start(id, hours)?;
        let mut samples = Vec::new();
        self.store.for_each_sample(id, from, |sample| samples.push(*sample))?;
        Ok(samples)
    }
}
