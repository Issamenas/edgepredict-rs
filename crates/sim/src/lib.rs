//! Simulates shop fridges in place of real hardware.
//!
//! The simulator is richer than the model used for predictions on purpose. It has four heat
//! stores instead of one, a fan that stops with the power, doors, restocking, changing room
//! temperatures and imperfect sensors. A predictor that only works when its own assumptions
//! hold would fail here.
//!
//! Results are bit-for-bit identical on every platform: the generator is defined in this crate
//! and all transcendental functions come from `libm`.

pub mod demo;

mod fridge;
mod population;
mod rng;
mod simulator;

pub use fridge::{Fridge, FridgeSpec, Inputs};
pub use population::{Population, Shop, sample_setup};
pub use rng::Rng;
pub use simulator::{Incident, SAMPLE_SECONDS, Simulator, Truth};
