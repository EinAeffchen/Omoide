//! `sklearn.decomposition.PCA(n_components=k, random_state=42)
//! .fit_transform(x)` (scikit-learn 1.9) for the face clustering.
//!
//! The `"auto"` solver depends on the shape: `covariance_eigh` for tall data
//! (`n >= 10 d`, `d <= 1000`), `randomized` when `k < 0.8 min(n, d)` (and
//! `max(n, d) > 500`), else `full`. `full` and `covariance_eigh` are exact,
//! computed here by an eigen-decomposition of the covariance. `randomized`
//! is an approximation whose result depends on the random start matrix, and
//! the face clusters do depend on it (F69), so it is replicated: numpy's
//! `RandomState(42).normal` (MT19937 + legacy polar Gaussian, cast to
//! float32) and the range finder's subspace `A (AᵀA)^n_iter Ω`. The
//! LU/QR normalizations between power iterations don't change that span, so
//! they run as float64 QR here; only rounding differs from LAPACK's float32.

use nalgebra::{DMatrix, SymmetricEigen};

/// numpy's `MT19937` with the legacy `RandomState` seeding and Gaussian.
pub struct LegacyRandomState {
    mt: [u32; 624],
    pos: usize,
    gauss: Option<f64>,
}

impl LegacyRandomState {
    /// `np.random.RandomState(seed)` for an integer seed (`mt19937_seed`).
    pub fn new(seed: u32) -> LegacyRandomState {
        let mut mt = [0u32; 624];
        mt[0] = seed;
        for i in 1..624 {
            mt[i] = 1_812_433_253u32
                .wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 30))
                .wrapping_add(i as u32);
        }
        LegacyRandomState {
            mt,
            pos: 624,
            gauss: None,
        }
    }

    fn generate(&mut self) {
        const UPPER: u32 = 0x8000_0000;
        const LOWER: u32 = 0x7fff_ffff;
        const MATRIX_A: u32 = 0x9908_b0df;
        for i in 0..624 {
            let y = (self.mt[i] & UPPER) | (self.mt[(i + 1) % 624] & LOWER);
            let mut v = self.mt[(i + 397) % 624] ^ (y >> 1);
            if y & 1 == 1 {
                v ^= MATRIX_A;
            }
            self.mt[i] = v;
        }
        self.pos = 0;
    }

    /// `mt19937_next32`.
    pub fn next_u32(&mut self) -> u32 {
        if self.pos == 624 {
            self.generate();
        }
        let mut y = self.mt[self.pos];
        self.pos += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }

    /// `legacy_double` (53-bit).
    pub fn next_double(&mut self) -> f64 {
        let a = f64::from(self.next_u32() >> 5);
        let b = f64::from(self.next_u32() >> 6);
        (a * 67_108_864.0 + b) / 9_007_199_254_740_992.0
    }

    /// `legacy_gauss`: the polar method, the second value cached.
    pub fn gauss(&mut self) -> f64 {
        if let Some(g) = self.gauss.take() {
            return g;
        }
        loop {
            let x1 = 2.0 * self.next_double() - 1.0;
            let x2 = 2.0 * self.next_double() - 1.0;
            let r2 = x1 * x1 + x2 * x2;
            if r2 < 1.0 && r2 != 0.0 {
                let f = (-2.0 * r2.ln() / r2).sqrt();
                self.gauss = Some(f * x1);
                return f * x2;
            }
        }
    }
}

/// Which solver sklearn's `"auto"` picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Solver {
    CovarianceEigh,
    Full,
    Randomized,
}

pub fn auto_solver(n: usize, d: usize, k: usize) -> Solver {
    if d <= 1000 && n >= 10 * d {
        Solver::CovarianceEigh
    } else if n.max(d) <= 500 {
        Solver::Full
    } else if 1 <= k && (k as f64) < 0.8 * n.min(d) as f64 {
        Solver::Randomized
    } else {
        Solver::Full
    }
}

/// `X - X.mean(axis=0)` in float32 as numpy does it: the column sums
/// accumulate row by row (an axis-0 reduction is not pairwise), then
/// divide by `n`.
fn centre_f32(x: &[f32], n: usize, d: usize) -> DMatrix<f64> {
    let mut sum = vec![0f32; d];
    for row in x.chunks(d) {
        for (s, v) in sum.iter_mut().zip(row) {
            *s += v;
        }
    }
    let mean: Vec<f32> = sum.iter().map(|s| s / n as f32).collect();
    DMatrix::from_fn(n, d, |i, j| f64::from(x[i * d + j] - mean[j]))
}

/// Eigenvectors of a symmetric matrix, sorted by descending eigenvalue.
fn sorted_eigen(m: DMatrix<f64>) -> (Vec<f64>, DMatrix<f64>) {
    let dim = m.nrows();
    let eig = SymmetricEigen::new(m);
    let mut order: Vec<usize> = (0..dim).collect();
    order.sort_by(|&a, &b| eig.eigenvalues[b].total_cmp(&eig.eigenvalues[a]));
    let values = order.iter().map(|&i| eig.eigenvalues[i]).collect();
    let vectors = DMatrix::from_fn(dim, dim, |r, c| eig.eigenvectors[(r, order[c])]);
    (values, vectors)
}

/// Orthonormal basis of the column space (thin QR).
fn orth(m: DMatrix<f64>) -> DMatrix<f64> {
    m.qr().q()
}

/// `PCA(n_components=k, random_state=seed).fit_transform(x)` for float32
/// `x` (`n × d`, row-major); returns row-major `n × k` float64.
pub fn sklearn_pca(x: &[f32], n: usize, d: usize, k: usize, seed: u32) -> Vec<f64> {
    let a = centre_f32(x, n, d);
    let projected = match auto_solver(n, d, k) {
        Solver::CovarianceEigh | Solver::Full => {
            let (_, vectors) = sorted_eigen(a.transpose() * &a);
            &a * vectors.columns(0, k)
        }
        Solver::Randomized => {
            // _randomized_svd: n_oversamples 10, n_iter "auto", no transpose
            // (n >= d for the 512-d embeddings; else M.T is used).
            let size = k + 10;
            let n_iter = if (k as f64) < 0.1 * n.min(d) as f64 {
                7
            } else {
                4
            };
            let transpose = n < d;
            let m = if transpose { a.transpose() } else { a.clone() };
            let cols = m.ncols();
            let mut rng = LegacyRandomState::new(seed);
            // random_state.normal(size=(cols, size)), row-major, cast to f32.
            let omega_vals: Vec<f64> = (0..cols * size)
                .map(|_| f64::from(rng.gauss() as f32))
                .collect();
            let omega = DMatrix::from_row_slice(cols, size, &omega_vals);
            let mut q = omega;
            for _ in 0..n_iter {
                q = orth(&m * &q);
                q = orth(m.transpose() * &q);
            }
            let q = orth(&m * &q);
            let b = q.transpose() * &m; // size × cols
            // SVD of B via the eigen-decomposition of B Bᵀ.
            let (values, uhat) = sorted_eigen(&b * b.transpose());
            if transpose {
                // X_new = Vt.T[:, :k] * S: rows of Bᵀ Uhat / S scaled by S.
                b.transpose() * uhat.columns(0, k) // cols × k = n × k
            } else {
                let s: Vec<f64> = values.iter().take(k).map(|v| v.max(0.0).sqrt()).collect();
                let u = &q * uhat.columns(0, k);
                DMatrix::from_fn(n, k, |i, j| u[(i, j)] * s[j])
            }
        }
    };
    let mut out = Vec::with_capacity(n * k);
    for i in 0..n {
        for j in 0..k {
            out.push(projected[(i, j)]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_state_matches_numpy() {
        // np.random.RandomState(42): randint-free checks of the raw stream
        // and the Gaussian (values from numpy 2.5).
        let mut r = LegacyRandomState::new(42);
        assert_eq!(r.next_u32(), 1_608_637_542);
        let mut r = LegacyRandomState::new(42);
        let g: Vec<f64> = (0..4).map(|_| r.gauss()).collect();
        let want = [
            0.496_714_153_011_232_7,
            -0.138_264_301_171_184_66,
            0.647_688_538_100_692_5,
            1.523_029_856_408_025_4,
        ];
        for (a, b) in g.iter().zip(want) {
            assert_eq!(*a, b);
        }
    }

    #[test]
    fn solver_choice() {
        assert_eq!(auto_solver(15_000, 512, 64), Solver::CovarianceEigh);
        assert_eq!(auto_solver(1453, 512, 64), Solver::Randomized);
        assert_eq!(auto_solver(70, 512, 64), Solver::Full);
    }
}
