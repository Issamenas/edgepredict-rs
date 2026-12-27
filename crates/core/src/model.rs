//! The learned part of the time-left prediction: one small linear model per outage stage.
//!
//! Physics turns a warming coefficient into a time. The models only estimate that coefficient,
//! and conformal calibration turns their past errors into an interval.

/// Number of inputs of a [`StageModel`].
pub const FEATURES: usize = 13;
/// Number of outage stages.
pub const STAGES: usize = 7;
/// Minutes since cooling stopped at which each stage begins.
pub const STAGE_START_MINUTES: [f64; STAGES] = [0.0, 10.0, 20.0, 40.0, 60.0, 90.0, 150.0];

/// Model inputs. `NaN` marks a value that is not known yet.
pub type Features = [f64; FEATURES];

/// A ridge regression for the logarithm of the warming coefficient, with calibrated errors.
#[derive(Debug, Clone, PartialEq)]
pub struct StageModel {
    /// Training mean of each input.
    pub mean: Features,
    /// Training standard deviation of each input; 0 if the input is constant and unused.
    pub scale: Features,
    /// Weights of the standardised inputs.
    pub weights: Features,
    /// Prediction for average inputs.
    pub intercept: f64,
    /// Lower conformal quantile of `ln(actual / predicted)`.
    pub error_low: f64,
    /// Upper conformal quantile of `ln(actual / predicted)`.
    pub error_high: f64,
    /// Inverse correlation matrix of the training inputs, for the novelty check.
    pub precision: [Features; FEATURES],
    /// Novelty above this value means that the situation was not covered by the training data.
    pub novelty_limit: f64,
}

/// What a [`StageModel`] says about one situation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate {
    /// Warming coefficient, per hour.
    pub warming: f64,
    /// Whether an input was missing.
    pub incomplete: bool,
    /// Squared distance from the training data, corrected for correlation between inputs.
    pub novelty: f64,
}

impl StageModel {
    /// Estimates the warming coefficient.
    pub fn estimate(&self, features: &Features) -> Estimate {
        let mut incomplete = false;
        let mut z = [0.0; FEATURES];
        for i in 0..FEATURES {
            if self.scale[i] <= 0.0 {
                continue;
            }
            if features[i].is_finite() {
                z[i] = (features[i] - self.mean[i]) / self.scale[i];
            } else {
                incomplete = true;
            }
        }
        let log_warming = self.intercept + dot(&self.weights, &z);
        let novelty = (0..FEATURES).map(|i| z[i] * dot(&self.precision[i], &z)).sum();
        Estimate { warming: libm::exp(log_warming), incomplete, novelty }
    }
}

/// The complete predictor.
#[derive(Debug, Clone, PartialEq)]
pub struct HoldoverModel {
    /// Share of outcomes that the intervals are calibrated to contain.
    pub coverage: f64,
    /// One model per stage, in the order of [`STAGE_START_MINUTES`].
    pub stages: [StageModel; STAGES],
}

impl HoldoverModel {
    /// The stage that applies after `minutes` without cooling.
    pub fn stage_at(minutes: f64) -> usize {
        STAGE_START_MINUTES.iter().rposition(|&start| minutes >= start).unwrap_or(0)
    }
}

fn dot(a: &Features, b: &Features) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_cover_the_whole_outage() {
        assert_eq!(HoldoverModel::stage_at(0.0), 0);
        assert_eq!(HoldoverModel::stage_at(9.9), 0);
        assert_eq!(HoldoverModel::stage_at(10.0), 1);
        assert_eq!(HoldoverModel::stage_at(1e6), STAGES - 1);
        assert_eq!(HoldoverModel::stage_at(-1.0), 0);
    }
}
