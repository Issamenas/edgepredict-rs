//! The little linear algebra that ridge regression needs.

/// A symmetric positive definite matrix, factored as `L · Lᵀ`.
#[derive(Debug, Clone)]
pub struct Cholesky<const N: usize>([[f64; N]; N]);

impl<const N: usize> Cholesky<N> {
    /// Factors `a`. Returns `None` if it is not positive definite.
    pub fn new(a: &[[f64; N]; N]) -> Option<Self> {
        let mut l = [[0.0; N]; N];
        for i in 0..N {
            for j in 0..=i {
                let known: f64 = (0..j).map(|k| l[i][k] * l[j][k]).sum();
                let rest = a[i][j] - known;
                if i == j {
                    if rest <= 0.0 {
                        return None;
                    }
                    l[i][i] = rest.sqrt();
                } else {
                    l[i][j] = rest / l[j][j];
                }
            }
        }
        Some(Self(l))
    }

    /// Solves `A · x = b` by forward and backward substitution.
    pub fn solve(&self, b: &[f64; N]) -> [f64; N] {
        let l = &self.0;
        let mut x = *b;
        for i in 0..N {
            let known: f64 = (0..i).map(|k| l[i][k] * x[k]).sum();
            x[i] = (x[i] - known) / l[i][i];
        }
        for i in (0..N).rev() {
            let known: f64 = (i + 1..N).map(|k| l[k][i] * x[k]).sum();
            x[i] = (x[i] - known) / l[i][i];
        }
        x
    }

    /// The inverse of the factored matrix.
    pub fn inverse(&self) -> [[f64; N]; N] {
        // The inverse of a symmetric matrix is symmetric, so its columns are its rows.
        std::array::from_fn(|i| {
            let mut unit = [0.0; N];
            unit[i] = 1.0;
            self.solve(&unit)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn solution_satisfies_the_system(
            m in proptest::array::uniform4(proptest::array::uniform4(-3.0..3.0_f64)),
            b in proptest::array::uniform4(-5.0..5.0_f64),
        ) {
            // MᵀM + I is always positive definite.
            let a: [[f64; 4]; 4] = std::array::from_fn(|i| std::array::from_fn(|j| {
                (0..4).map(|k| m[k][i] * m[k][j]).sum::<f64>() + f64::from(u8::from(i == j))
            }));
            let x = Cholesky::new(&a).unwrap().solve(&b);
            for i in 0..4 {
                let left: f64 = (0..4).map(|j| a[i][j] * x[j]).sum();
                prop_assert!((left - b[i]).abs() < 1e-8);
            }
        }
    }

    #[test]
    fn rejects_an_indefinite_matrix() {
        assert!(Cholesky::new(&[[1.0, 2.0], [2.0, 1.0]]).is_none());
    }
}
