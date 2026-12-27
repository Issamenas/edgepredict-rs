//! Fridge monitoring logic that runs unchanged on a microcontroller and on a server.
//!
//! The crate is `no_std` and never allocates. One [`Monitor`] watches one fridge: feed it a
//! [`RawSample`] every few seconds and it returns a [`Status`] plus any [`Event`]s.
//!
//! ```
//! use edgepredict_core::{Monitor, FridgeConfig, RawSample, RawTemp, pretrained::PRETRAINED};
//!
//! let mut monitor = Monitor::new(FridgeConfig::default(), &PRETRAINED);
//! let step = monitor.step(&RawSample {
//!     at: 0,
//!     air: RawTemp::from_celsius(4.0),
//!     probe: RawTemp::from_celsius(4.5),
//!     room: RawTemp::from_celsius(25.0),
//!     mains: true,
//! });
//! assert_eq!(step.status.probe_c, Some(4.5));
//! ```
#![no_std]

#[cfg(test)]
extern crate std;

pub mod cycle;
pub mod health;
pub mod holdover;
pub mod model;
pub mod monitor;
pub mod pretrained;
pub mod sensor;

pub use holdover::{Confidence, TimeLeft};
pub use model::HoldoverModel;
pub use monitor::{Condition, Event, EventKind, FridgeConfig, Monitor, Severity, Status, Step};
pub use sensor::{RawSample, RawTemp, SensorFault};
