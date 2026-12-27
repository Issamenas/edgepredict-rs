//! Collects samples from devices, keeps their history and shows it to people.
//!
//! ```text
//! HTTP handlers ──bounded queue──▶ engine thread (monitors + SQLite) ──▶ live stream
//! ```
//!
//! One thread owns every monitor and the database, so there are no locks. The queue is bounded:
//! when it is full, devices get `503`, keep their samples and try again.

mod api;
mod engine;
mod store;

pub use api::{Options, router};
pub use engine::{Engine, EngineError, Fridge, FridgeSettings, Upload};
pub use store::{HistoryPoint, StoreError};
