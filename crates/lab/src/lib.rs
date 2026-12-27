//! Trains, calibrates and judges the predictor.
//!
//! Fridges are drawn from disjoint seed ranges for training, calibration and testing, so no
//! fridge ever appears in two roles.

pub mod alarms;
pub mod codegen;
pub mod conformal;
pub mod holdover;
pub mod linalg;
pub mod report;
pub mod ridge;
pub mod wear;
