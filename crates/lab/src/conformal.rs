//! Split conformal prediction: intervals with a finite-sample guarantee.
//!
//! If calibration and future errors are exchangeable, the interval contains a future error with
//! at least the requested probability, whatever the model and the error distribution are.

/// Returns the lower and upper error bounds that together contain `coverage` of future errors.
///
/// Each tail gets half of the remaining probability. With too few errors for the requested
/// coverage, the corresponding bound is infinite: that is the honest answer.
pub fn error_bounds(errors: &[f64], coverage: f64) -> (f64, f64) {
    let mut sorted = errors.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    let tail = (1.0 - coverage) / 2.0;
    // The small constant keeps products such as 0.95 · 20 from being rounded up twice.
    let upper_rank = ((n + 1) as f64 * (1.0 - tail) - 1e-9).ceil() as usize;
    if upper_rank > n {
        return (f64::NEG_INFINITY, f64::INFINITY);
    }
    (sorted[n - upper_rank], sorted[upper_rank - 1])
}

#[cfg(test)]
mod tests {
    use super::*;
    use edgepredict_sim::Rng;

    #[test]
    fn ranks_match_the_textbook_formula() {
        let errors: Vec<f64> = (1..=19).map(f64::from).collect();
        // (19 + 1) · 0.95 = 19, so the bounds are the extremes.
        assert_eq!(error_bounds(&errors, 0.9), (1.0, 19.0));
        assert_eq!(error_bounds(&errors[..18], 0.9), (f64::NEG_INFINITY, f64::INFINITY));
    }

    #[test]
    fn coverage_holds_for_a_skewed_distribution() {
        let mut rng = Rng::new(11, 0);
        let mut skewed = || libm::exp(rng.normal());
        let mut covered = 0;
        for _ in 0..2000 {
            let calibration: Vec<f64> = (0..99).map(|_| skewed()).collect();
            let (low, high) = error_bounds(&calibration, 0.9);
            covered += u32::from((low..=high).contains(&skewed()));
        }
        assert!((1760..=1860).contains(&covered), "{covered} of 2000");
    }
}
