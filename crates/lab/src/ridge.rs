//! Ridge regression on standardised inputs, solved exactly.

use edgepredict_core::model::{FEATURES, Features, StageModel};

use crate::linalg::Cholesky;

const PENALTIES: [f64; 6] = [1e-4, 1e-3, 1e-2, 3e-2, 1e-1, 1.0];
const FOLDS: usize = 5;

/// Fits a model without calibration. The penalty is chosen by cross-validation.
///
/// Every row must come from a different fridge, otherwise the folds leak.
pub fn fit(rows: &[(Features, f64)]) -> StageModel {
    let error = |penalty: f64| -> f64 {
        (0..FOLDS)
            .map(|fold| {
                let part = |keep_fold: bool| -> Vec<(Features, f64)> {
                    let in_fold = |(i, _): &(usize, _)| (i % FOLDS == fold) == keep_fold;
                    rows.iter().copied().enumerate().filter(in_fold).map(|(_, r)| r).collect()
                };
                let model = fit_with(&part(false), penalty);
                part(true)
                    .iter()
                    .map(|(x, y)| (libm::log(model.estimate(x).warming) - y).powi(2))
                    .sum::<f64>()
            })
            .sum()
    };
    let best = PENALTIES
        .into_iter()
        .map(|penalty| (error(penalty), penalty))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(1.0, |(_, penalty)| penalty);
    fit_with(rows, best)
}

/// Minimises `mean((y − intercept − w·z)²) + penalty · |w|²`.
fn fit_with(rows: &[(Features, f64)], penalty: f64) -> StageModel {
    let n = rows.len() as f64;
    let mean: Features = std::array::from_fn(|i| rows.iter().map(|(x, _)| x[i]).sum::<f64>() / n);
    let scale: Features = std::array::from_fn(|i| {
        let variance = rows.iter().map(|(x, _)| (x[i] - mean[i]).powi(2)).sum::<f64>() / n;
        // Constant inputs carry no information; a scale of zero switches them off.
        if variance > 1e-12 { variance.sqrt() } else { 0.0 }
    });
    let intercept = rows.iter().map(|(_, y)| y).sum::<f64>() / n;

    let mut correlation = [[0.0; FEATURES]; FEATURES];
    let mut target = [0.0; FEATURES];
    for (x, y) in rows {
        let z: Features =
            std::array::from_fn(|i| if scale[i] > 0.0 { (x[i] - mean[i]) / scale[i] } else { 0.0 });
        for i in 0..FEATURES {
            target[i] += z[i] * (y - intercept) / n;
            for j in 0..FEATURES {
                correlation[i][j] += z[i] * z[j] / n;
            }
        }
    }
    let regularised = |amount: f64| {
        let mut matrix = correlation;
        for (i, row) in matrix.iter_mut().enumerate() {
            row[i] += amount;
        }
        Cholesky::new(&matrix).expect("a correlation matrix plus a positive diagonal")
    };
    StageModel {
        mean,
        scale,
        weights: regularised(penalty).solve(&target),
        intercept,
        error_low: 0.0,
        error_high: 0.0,
        precision: regularised(0.01).inverse(),
        novelty_limit: f64::INFINITY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use edgepredict_sim::Rng;

    #[test]
    fn recovers_a_known_linear_law() {
        let mut rng = Rng::new(3, 0);
        let rows: Vec<(Features, f64)> = (0..2000)
            .map(|_| {
                let x: Features = std::array::from_fn(|i| if i == 5 { 7.0 } else { rng.normal() });
                (x, 0.5 + 2.0 * x[0] - 0.3 * x[1] + 0.01 * rng.normal())
            })
            .collect();
        let model = fit(&rows);
        let mut x = [0.0; FEATURES];
        x[0] = 1.0;
        x[1] = 1.0;
        x[5] = 7.0;
        assert!((libm::log(model.estimate(&x).warming) - 2.2).abs() < 0.01);
        assert_eq!(model.scale[5].to_bits(), 0, "constant inputs are switched off");
    }
}
