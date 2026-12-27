//! Watches one fridge and turns samples into a status and events.

use crate::cycle::{CycleStats, CycleTracker, Phase};
use crate::health::{Cause, HealthChange, HealthTracker};
use crate::holdover::{TimeLeft, Warmup};
use crate::model::HoldoverModel;
use crate::sensor::{Channel, RawSample, SensorFault, Timestamp};

/// Settings of one fridge.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FridgeConfig {
    /// Highest allowed temperature of the food probe, °C.
    pub limit_c: f64,
}

impl Default for FridgeConfig {
    fn default() -> Self {
        Self { limit_c: 8.0 }
    }
}

/// What is happening to the fridge right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Condition {
    /// Nothing unusual.
    Normal,
    /// The door seems to have been left open.
    DoorOpen,
    /// Mains power is missing.
    PowerCut,
    /// There is power, but the fridge does not cool.
    NotCooling,
    /// Neither inside sensor works, so nothing can be said.
    Blind,
}

/// The three temperature sensors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Sensor {
    /// Air inside the fridge.
    Air,
    /// Food probe.
    Probe,
    /// Room.
    Room,
}

/// How urgent an event is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Severity {
    /// Good to know.
    Info,
    /// Look at it today.
    Warning,
    /// Act now.
    Critical,
}

/// Something that the owner should be able to see in the history.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "snake_case"))]
pub enum EventKind {
    /// Mains power was lost.
    PowerCut,
    /// Mains power came back.
    PowerRestored {
        /// Length of the outage.
        minutes: u32,
    },
    /// The door seems to have been left open.
    DoorLeftOpen,
    /// The door was closed again.
    DoorClosed {
        /// How long it was open.
        minutes: u32,
    },
    /// The fridge has power but stopped cooling.
    NotCooling,
    /// The fridge cools again.
    CoolingResumed {
        /// How long it did not cool.
        minutes: u32,
    },
    /// The low end of the time-left interval fell below an hour.
    LimitSoon {
        /// Low end of the interval.
        minutes: u32,
    },
    /// The food probe went over its limit.
    LimitExceeded,
    /// The food probe is back below its limit.
    BackBelowLimit {
        /// Time spent above the limit.
        minutes: u32,
    },
    /// A sensor stopped giving usable values.
    SensorFailed {
        /// Which one.
        sensor: Sensor,
        /// In what way.
        fault: SensorFault,
    },
    /// A sensor works again.
    SensorRecovered {
        /// Which one.
        sensor: Sensor,
    },
    /// The fridge works noticeably harder than in its first days.
    Degrading {
        /// Most likely reason.
        cause: Cause,
        /// Extra effort, percent.
        extra_percent: u32,
    },
    /// The fridge works as well as in its first days again.
    HealthRecovered,
}

impl EventKind {
    /// How urgent this kind of event is.
    pub fn severity(&self) -> Severity {
        match self {
            Self::NotCooling | Self::LimitSoon { .. } | Self::LimitExceeded => Severity::Critical,
            Self::PowerCut
            | Self::DoorLeftOpen
            | Self::SensorFailed { .. }
            | Self::Degrading { .. } => Severity::Warning,
            Self::PowerRestored { .. }
            | Self::DoorClosed { .. }
            | Self::CoolingResumed { .. }
            | Self::BackBelowLimit { .. }
            | Self::SensorRecovered { .. }
            | Self::HealthRecovered => Severity::Info,
        }
    }
}

/// An [`EventKind`] with its time.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Event {
    /// When it was noticed.
    pub at: Timestamp,
    /// What happened.
    #[cfg_attr(feature = "serde", serde(flatten))]
    pub kind: EventKind,
}

/// Everything that is known about the fridge at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Status {
    /// Time of the latest sample.
    pub at: Timestamp,
    /// What is happening.
    pub condition: Condition,
    /// When that began.
    pub since: Timestamp,
    /// Air inside, °C.
    pub air_c: Option<f64>,
    /// Food probe, °C.
    pub probe_c: Option<f64>,
    /// Room, °C.
    pub room_c: Option<f64>,
    /// Whether mains power is present.
    pub mains: bool,
    /// Time until the limit, while the fridge is not being cooled.
    pub time_left: Option<TimeLeft>,
    /// When the food probe went over its limit, if it is over it.
    pub above_limit_since: Option<Timestamp>,
    /// Whether enough normal operation has been seen to know this fridge.
    pub learned: bool,
    /// Long-term verdict.
    pub degrading: Option<Cause>,
    /// Whether the situation calls for the buzzer.
    pub alarm: bool,
}

/// Result of [`Monitor::step`].
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// The new status.
    pub status: Status,
    /// What changed, oldest first.
    pub events: heapless::Vec<Event, 12>,
}

#[derive(Debug, Clone, Copy)]
struct DoorEpisode {
    since: Timestamp,
    peak: f64,
    /// Since when the air has been too warm without a break.
    hot_since: Option<Timestamp>,
}

/// Watches one fridge. Equal samples always produce equal results.
#[derive(Debug, Clone)]
pub struct Monitor {
    config: FridgeConfig,
    model: &'static HoldoverModel,
    air: Channel,
    probe: Channel,
    room: Channel,
    faults: [Option<SensorFault>; 3],
    cycles: CycleTracker,
    health: HealthTracker,
    warmup: Option<Warmup>,
    condition: Condition,
    since: Timestamp,
    last_at: Option<Timestamp>,
    last_status: Option<Status>,
    mains_lost: Option<Timestamp>,
    cooling_anchor: Timestamp,
    idle_peak: f64,
    air_history: [Option<(Timestamp, f64)>; 2],
    door: Option<DoorEpisode>,
    above_limit_since: Option<Timestamp>,
    warned_limit: bool,
    usual_room: Option<f64>,
}

impl Monitor {
    /// Power must be missing this long before it counts as a cut, seconds.
    const POWER_DEBOUNCE: u32 = 60;
    /// Air rising this much within [`Self::DOOR_WINDOW`] means that the door opened, °C.
    const DOOR_JUMP: f64 = 0.8;
    const DOOR_WINDOW: u32 = 90;
    /// A door opening that has not recovered after this long was left open, seconds.
    const DOOR_PATIENCE: u32 = 10 * 60;
    /// How far above its usual maximum the air must stay for the door to be blamed, °C.
    const DOOR_MIN_EXCESS: f64 = 1.5;
    /// Air this far below its peak means that the fridge is catching up, °C.
    const DOOR_RECOVERY: f64 = 1.5;
    /// After this long, warm air is no longer explained by the door alone, seconds.
    const DOOR_MAX: u32 = 45 * 60;
    /// A probe this far below the limit ends an excursion, °C.
    const LIMIT_HYSTERESIS: f64 = 0.3;
    /// Low end of the interval that triggers a warning, minutes.
    const WARN_MINUTES: f64 = 60.0;
    /// A silence longer than this says nothing about what happened in between, seconds.
    const MAX_SILENCE: u32 = 15 * 60;
    /// Room temperature assumed when it was never measured. High, so predictions err short.
    const FALLBACK_ROOM: f64 = 32.0;

    /// Creates a monitor that knows nothing about its fridge yet.
    pub fn new(config: FridgeConfig, model: &'static HoldoverModel) -> Self {
        Self {
            config,
            model,
            air: Channel::default(),
            probe: Channel::default(),
            room: Channel::default(),
            faults: [None; 3],
            cycles: CycleTracker::default(),
            health: HealthTracker::default(),
            warmup: None,
            condition: Condition::Normal,
            since: 0,
            last_at: None,
            last_status: None,
            mains_lost: None,
            cooling_anchor: 0,
            idle_peak: f64::NEG_INFINITY,
            air_history: [None; 2],
            door: None,
            above_limit_since: None,
            warned_limit: false,
            usual_room: None,
        }
    }

    /// The settings in use.
    pub fn config(&self) -> FridgeConfig {
        self.config
    }

    /// The latest status, if any sample has been seen.
    pub fn status(&self) -> Option<&Status> {
        self.last_status.as_ref()
    }

    /// The period without cooling in progress. Used to build training data.
    pub fn warmup(&self) -> Option<&Warmup> {
        self.warmup.as_ref()
    }

    /// What has been learned about normal operation.
    pub fn cycle_stats(&self) -> Option<&CycleStats> {
        self.cycles.stats()
    }

    /// Processes one sample. Samples that are not newer than the previous one change nothing.
    pub fn step(&mut self, sample: &RawSample) -> Step {
        let at = sample.at;
        let mut events = Events { at, list: heapless::Vec::new() };
        if let (Some(last), Some(status)) = (self.last_at, self.last_status)
            && at <= last
        {
            return Step { status, events: events.list };
        }
        match self.last_at {
            None => {
                self.since = at;
                self.cooling_anchor = at;
            }
            Some(last) if at - last > Self::MAX_SILENCE => self.forget_recent(at),
            Some(_) => {}
        }
        self.last_at = Some(at);

        let air = self.air.accept(at, sample.air);
        let probe = self.probe.accept(at, sample.probe);
        let room = self.room.accept(at, sample.room);
        self.report_sensors(&[air, probe, room], &mut events);

        // Air stands in for the probe and the other way round. Air warms first, so that
        // substitution makes predictions too short rather than too long.
        let air_used = air.or(probe).ok();
        let probe_used = probe.or(air).ok();
        if let Ok(room) = room {
            let usual = self.usual_room.get_or_insert(room);
            *usual += 0.001 * (room - *usual);
        }
        let room_used = room.ok().or(self.usual_room).unwrap_or(Self::FALLBACK_ROOM);
        let degraded = air.is_err() || probe.is_err() || room.is_err();

        let mains = self.update_mains(at, sample.mains, &mut events);
        if let (Some(air_now), Some(probe_now)) = (air_used, probe_used) {
            if self.condition == Condition::Blind {
                self.enter(if mains { Condition::Normal } else { Condition::PowerCut }, at);
            }
            if mains && air.is_ok() {
                self.update_door(at, air_now, &mut events);
                if let Some(cycle) = self.cycles.step(at, air_now, probe_now, room_used)
                    && let Some(change) = self.health.add_cycle(at, &cycle)
                {
                    events.push(match change {
                        HealthChange::Degrading { cause, extra_percent } => EventKind::Degrading {
                            cause,
                            extra_percent: extra_percent.max(0.0) as u32,
                        },
                        HealthChange::Recovered => EventKind::HealthRecovered,
                    });
                }
            }
            self.update_warmup(at, mains, air_now, probe_now, room_used);
            if mains && air.is_ok() {
                self.update_cooling(at, air_now, &mut events);
            }
            self.update_limit(at, probe_now, &mut events);
        } else {
            self.warmup = None;
            if self.condition != Condition::Blind {
                self.enter(Condition::Blind, at);
            }
        }

        let uncooled = matches!(self.condition, Condition::PowerCut | Condition::NotCooling);
        let time_left = self.warmup.as_ref().filter(|_| uncooled).map(|warmup| {
            let stats = self.cycles.stats();
            warmup.predict(room_used, self.config.limit_c, stats, self.model, degraded)
        });
        self.warn_before_limit(time_left, &mut events);

        let status = Status {
            at,
            condition: self.condition,
            since: self.since,
            air_c: air.ok(),
            probe_c: probe.ok(),
            room_c: room.ok(),
            mains: sample.mains,
            time_left,
            above_limit_since: self.above_limit_since,
            learned: self.cycles.stats().is_some(),
            degrading: self.health.degrading(),
            alarm: self.warned_limit
                || self.above_limit_since.is_some()
                || matches!(
                    self.condition,
                    Condition::NotCooling | Condition::DoorOpen | Condition::Blind
                ),
        };
        self.last_status = Some(status);
        Step { status, events: events.list }
    }

    fn enter(&mut self, condition: Condition, since: Timestamp) {
        self.condition = condition;
        self.since = since;
    }

    fn forget_recent(&mut self, at: Timestamp) {
        self.cycles.restart();
        self.air_history = [None; 2];
        self.door = None;
        self.cooling_anchor = at;
        if self.condition != Condition::PowerCut {
            self.warmup = None;
        }
    }

    fn report_sensors(&mut self, readings: &[Result<f64, SensorFault>; 3], events: &mut Events) {
        for (i, sensor) in [Sensor::Air, Sensor::Probe, Sensor::Room].into_iter().enumerate() {
            let fault = readings[i].err();
            match (self.faults[i], fault) {
                (None, Some(fault)) => events.push(EventKind::SensorFailed { sensor, fault }),
                (Some(_), None) => events.push(EventKind::SensorRecovered { sensor }),
                _ => {}
            }
            self.faults[i] = fault;
        }
    }

    /// Returns whether the fridge should be treated as powered.
    fn update_mains(&mut self, at: Timestamp, mains: bool, events: &mut Events) -> bool {
        if mains {
            if self.condition == Condition::PowerCut {
                events.push(EventKind::PowerRestored { minutes: (at - self.since) / 60 });
                self.enter(Condition::Normal, at);
                self.cycles.restart();
                self.warmup = None;
                self.cooling_anchor = at;
                self.air_history = [None; 2];
            }
            self.mains_lost = None;
            return true;
        }
        let lost = *self.mains_lost.get_or_insert(at);
        if self.condition != Condition::PowerCut && at - lost >= Self::POWER_DEBOUNCE {
            events.push(EventKind::PowerCut);
            self.enter(Condition::PowerCut, lost);
            self.door = None;
        }
        false
    }

    fn update_door(&mut self, at: Timestamp, air: f64, events: &mut Events) {
        let earlier = self.air_history[0].or(self.air_history[1]);
        self.air_history = [self.air_history[1], Some((at, air))];
        if let Some((then, before)) = earlier
            && at - then <= Self::DOOR_WINDOW
            && air - before >= Self::DOOR_JUMP
        {
            self.cycles.disturb();
            self.door.get_or_insert(DoorEpisode { since: then, peak: air, hot_since: None });
        }

        let Some(door) = &mut self.door else { return };
        door.peak = door.peak.max(air);
        // A normal opening ends inside the usual range, or at least cooling down, within minutes.
        let usual_max = self.cycles.stats().map_or(self.config.limit_c, |stats| stats.air_max);
        let recovered =
            air < usual_max + Self::DOOR_MIN_EXCESS || air < door.peak - Self::DOOR_RECOVERY;
        let since = door.since;
        if self.condition == Condition::DoorOpen {
            if recovered {
                events.push(EventKind::DoorClosed { minutes: (at - since) / 60 });
                self.enter(Condition::Normal, at);
                self.cooling_anchor = at;
                self.door = None;
            } else if at - since > Self::DOOR_MAX {
                events.push(EventKind::NotCooling);
                self.enter(Condition::NotCooling, since);
                self.idle_peak = air;
                self.door = None;
            }
        } else if recovered {
            door.hot_since = None;
            if at - since > Self::DOOR_PATIENCE {
                self.door = None;
            }
        } else {
            let hot_since = *door.hot_since.get_or_insert(at);
            if at - hot_since >= Self::DOOR_PATIENCE && self.condition == Condition::Normal {
                door.since = hot_since;
                events.push(EventKind::DoorLeftOpen);
                self.enter(Condition::DoorOpen, hot_since);
            }
        }
    }

    fn update_warmup(&mut self, at: Timestamp, mains: bool, air: f64, probe: f64, room: f64) {
        let cooled = mains
            && self.condition != Condition::NotCooling
            && self.cycles.phase() != Some(Phase::Warming);
        let just_cut = self.mains_lost == Some(at);
        if cooled {
            self.warmup = None;
        } else if just_cut || self.warmup.is_none() {
            // The fan stops with the power, so an outage starts a new thermal episode.
            self.warmup = Some(Warmup::new(at, air, probe, room));
        } else if let Some(warmup) = &mut self.warmup {
            warmup.step(at, air, probe, room);
        }
    }

    fn update_cooling(&mut self, at: Timestamp, air: f64, events: &mut Events) {
        if self.condition == Condition::NotCooling {
            self.idle_peak = self.idle_peak.max(air);
            if air < self.idle_peak - 1.0 {
                events.push(EventKind::CoolingResumed { minutes: (at - self.since) / 60 });
                self.enter(Condition::Normal, at);
                self.cooling_anchor = at;
            }
            return;
        }
        if self.condition != Condition::Normal {
            return;
        }
        let last_cooling =
            self.cycles.last_cooling().map_or(self.cooling_anchor, |t| t.max(self.cooling_anchor));
        let (patience, usual_max) = match self.cycles.stats() {
            Some(stats) => ((3.0 * stats.off_seconds).max(2400.0), stats.air_max),
            None => (5400.0, self.config.limit_c),
        };
        if f64::from(at - last_cooling) > patience && air > usual_max + 1.0 {
            events.push(EventKind::NotCooling);
            self.enter(Condition::NotCooling, last_cooling);
            self.idle_peak = air;
        }
    }

    fn update_limit(&mut self, at: Timestamp, probe: f64, events: &mut Events) {
        match self.above_limit_since {
            None if probe > self.config.limit_c => {
                self.above_limit_since = Some(at);
                events.push(EventKind::LimitExceeded);
            }
            Some(since) if probe < self.config.limit_c - Self::LIMIT_HYSTERESIS => {
                self.above_limit_since = None;
                events.push(EventKind::BackBelowLimit { minutes: (at - since) / 60 });
            }
            _ => {}
        }
    }

    fn warn_before_limit(&mut self, time_left: Option<TimeLeft>, events: &mut Events) {
        match time_left {
            None => self.warned_limit = false,
            Some(TimeLeft::Within { low, .. })
                if low <= Self::WARN_MINUTES && !self.warned_limit =>
            {
                self.warned_limit = true;
                events.push(EventKind::LimitSoon { minutes: low as u32 });
            }
            Some(_) => {}
        }
    }
}

struct Events {
    at: Timestamp,
    list: heapless::Vec<Event, 12>,
}

impl Events {
    fn push(&mut self, kind: EventKind) {
        // One step can produce at most ten events: three sensors, power, door, cooling, limit,
        // warning and health, so the capacity is never reached.
        let pushed = self.list.push(Event { at: self.at, kind });
        debug_assert!(pushed.is_ok(), "event capacity exceeded");
    }
}
