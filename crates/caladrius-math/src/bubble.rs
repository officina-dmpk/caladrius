//! Abelian group accumulators (`Bubble`, `HeteroBubble`, `CovariateBubble`) backed by
//! double-double ([`Dd`]) sufficient statistics for exact order-independent add, remove, and
//! federated merge, plus closed-form Empirical Bayes shrinkage and Woodbury LOO diagnostics.

use super::arith::{canon_zero, max};
use super::dd::{Dd, two_prod};
use super::sqrt;

/// Variance-component shrinkage estimator rule for homoscedastic [`Bubble`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShrinkageRule {
    /// Maximum-likelihood population variance `v = max(0, Q/n - mu^2)`, `k = clamp((v - r) / v, 0, 1)`.
    Mle,
    /// Unbiased sample total variance (`n >= 2`), `omega^2 = max(0, v_tot - r)`, `k = omega^2 / (omega^2 + r)`.
    Buhlmann,
    /// Positive-part James-Stein factor (`n >= 4`), `k = max(0, 1 - (n - 3) * r / ss_tot)`.
    JamesStein,
}

/// Homoscedastic 1D sufficient-statistic accumulator `(n, sum y, sum y^2)` in double-double precision.
///
/// Forms an exact commutative monoid under [`Bubble::merge`] and reversible group-like accumulator
/// under [`Bubble::insert`] / [`Bubble::remove`], avoiding catastrophic cancellation in `Q/n - mu^2`
/// even for large baseline shifts (`|mu| ~ 1e9`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bubble {
    n: u64,
    sum: Dd,
    sum_sq: Dd,
}

impl Default for Bubble {
    fn default() -> Self {
        Self::new()
    }
}

impl Bubble {
    /// Empty accumulator.
    pub const fn new() -> Self {
        Self {
            n: 0,
            sum: Dd::ZERO,
            sum_sq: Dd::ZERO,
        }
    }

    /// Number of observations currently stored.
    pub const fn count(&self) -> u64 {
        self.n
    }

    /// Raw double-double sum `sum y_i`.
    pub const fn sum(&self) -> Dd {
        self.sum
    }

    /// Raw double-double sum of squares `sum y_i^2`.
    pub const fn sum_sq(&self) -> Dd {
        self.sum_sq
    }

    /// Inserts a finite scalar observation `y`. Returns `false` if `y` is non-finite.
    pub fn insert(&mut self, y: f64) -> bool {
        if !y.is_finite() {
            return false;
        }
        let (p, e) = two_prod(y, y);
        self.n = self.n.saturating_add(1);
        self.sum = self.sum.add_f64(y);
        self.sum_sq = self.sum_sq.add(Dd { hi: p, lo: e });
        true
    }

    /// Removes one occurrence of `y` via exact double-double subtraction. Returns `false` if empty
    /// or `y` is non-finite.
    pub fn remove(&mut self, y: f64) -> bool {
        if self.n == 0 || !y.is_finite() {
            return false;
        }
        self.n -= 1;
        if self.n == 0 {
            self.sum = Dd::ZERO;
            self.sum_sq = Dd::ZERO;
            return true;
        }
        let (p, e) = two_prod(y, y);
        self.sum = self.sum.add_f64(-y);
        self.sum_sq = self.sum_sq.sub(Dd { hi: p, lo: e });
        true
    }

    /// Exact federated merge `(n1 + n2, S1 + S2, Q1 + Q2)`.
    pub fn merge(&self, other: &Self) -> Self {
        Self {
            n: self.n.saturating_add(other.n),
            sum: self.sum.add(other.sum),
            sum_sq: self.sum_sq.add(other.sum_sq),
        }
    }

    /// Exact group subtraction `(self - sub)`, returning `None` if `self.n < sub.n`.
    pub fn unmerge(&self, sub: &Self) -> Option<Self> {
        let rem = self.n.checked_sub(sub.n)?;
        if rem == 0 {
            return Some(Self::new());
        }
        Some(Self {
            n: rem,
            sum: self.sum.sub(sub.sum),
            sum_sq: self.sum_sq.sub(sub.sum_sq),
        })
    }

    /// Empirical population mean `mu = sum / n`.
    pub fn mean(&self) -> Option<f64> {
        if self.n == 0 {
            return None;
        }
        let mu = self.sum.div(Dd::from_f64(self.n as f64));
        Some(mu.to_canonical_f64())
    }

    fn ss_total_dd(&self) -> Option<Dd> {
        if self.n == 0 {
            return None;
        }
        let n_dd = Dd::from_f64(self.n as f64);
        let mean_sq = self.sum.mul(self.sum).div(n_dd);
        Some(self.sum_sq.sub(mean_sq))
    }

    /// Total MLE variance `max(0, Q/n - mu^2)`.
    pub fn variance_mle(&self) -> Option<f64> {
        let ss = self.ss_total_dd()?;
        let v = ss.div(Dd::from_f64(self.n as f64)).to_canonical_f64();
        Some(max(0.0, v))
    }

    /// Sample unbiased variance `max(0, (Q - S^2/n) / (n - 1))`, requiring `n >= 2`.
    pub fn variance_unbiased(&self) -> Option<f64> {
        if self.n < 2 {
            return None;
        }
        let ss = self.ss_total_dd()?;
        let v = ss.div(Dd::from_f64((self.n - 1) as f64)).to_canonical_f64();
        Some(max(0.0, v))
    }

    /// Confidence weight `k` in `[0, 1]` given known within-subject measurement variance `r >= 0`.
    pub fn shrinkage_factor(&self, r: f64, rule: ShrinkageRule) -> Option<f64> {
        if !r.is_finite() || r < 0.0 {
            return None;
        }
        match rule {
            ShrinkageRule::Mle => {
                let v = self.variance_mle()?;
                if v <= 0.0 {
                    Some(0.0)
                } else {
                    let k = (v - r) / v;
                    Some(if k <= 0.0 {
                        0.0
                    } else if k >= 1.0 {
                        1.0
                    } else {
                        canon_zero(k)
                    })
                }
            }
            ShrinkageRule::Buhlmann => {
                let v = self.variance_unbiased()?;
                let omega2 = max(0.0, v - r);
                let denom = omega2 + r;
                if denom <= 0.0 {
                    Some(0.0)
                } else {
                    Some(canon_zero(omega2 / denom))
                }
            }
            ShrinkageRule::JamesStein => {
                if self.n < 4 {
                    return None;
                }
                let ss = self.ss_total_dd()?.to_canonical_f64();
                if ss <= 0.0 {
                    Some(0.0)
                } else {
                    let df = (self.n - 3) as f64;
                    let k = 1.0 - (df * r) / ss;
                    Some(if k <= 0.0 {
                        0.0
                    } else if k >= 1.0 {
                        1.0
                    } else {
                        canon_zero(k)
                    })
                }
            }
        }
    }

    /// Empirical Bayes / James-Stein shrunk estimate `mu + k * (y - mu)`.
    pub fn estimate(&self, y: f64, r: f64, rule: ShrinkageRule) -> Option<f64> {
        if !y.is_finite() {
            return None;
        }
        let mu = self.mean()?;
        let k = self.shrinkage_factor(r, rule)?;
        Some(canon_zero(mu + k * (y - mu)))
    }

    /// Closed-form leave-one-out estimate evaluated after subtracting `(y_i, y_i^2)`.
    pub fn loo_estimate(&self, y_i: f64, r: f64, rule: ShrinkageRule) -> Option<f64> {
        let mut without = *self;
        if !without.remove(y_i) {
            return None;
        }
        without.estimate(y_i, r, rule)
    }
}

/// Heteroscedastic 1D random-effects accumulator storing the six DerSimonian-Laird sufficient
/// statistics `(n, sum w_i, sum w_i^2, sum w_i y_i, sum w_i y_i^2, sum y_i)` with `w_i = 1 / r_i`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeteroBubble {
    n: u64,
    w_sum: Dd,
    w2_sum: Dd,
    wy_sum: Dd,
    wy2_sum: Dd,
    y_sum: Dd,
}

impl Default for HeteroBubble {
    fn default() -> Self {
        Self::new()
    }
}

impl HeteroBubble {
    /// Empty heteroscedastic accumulator.
    pub const fn new() -> Self {
        Self {
            n: 0,
            w_sum: Dd::ZERO,
            w2_sum: Dd::ZERO,
            wy_sum: Dd::ZERO,
            wy2_sum: Dd::ZERO,
            y_sum: Dd::ZERO,
        }
    }

    /// Number of studies/subjects currently stored.
    pub const fn count(&self) -> u64 {
        self.n
    }

    /// Inserts an observation `y` with known positive sampling variance `r > 0`.
    pub fn insert(&mut self, y: f64, r: f64) -> bool {
        if !y.is_finite() || !r.is_finite() || r <= 0.0 {
            return false;
        }
        let w = 1.0 / r;
        if !w.is_finite() {
            return false;
        }
        let wy = w * y;
        let (w2_hi, w2_lo) = two_prod(w, w);
        let (wy2_hi, wy2_lo) = two_prod(wy, y);
        self.n = self.n.saturating_add(1);
        self.w_sum = self.w_sum.add_f64(w);
        self.w2_sum = self.w2_sum.add(Dd {
            hi: w2_hi,
            lo: w2_lo,
        });
        self.wy_sum = self.wy_sum.add_f64(wy);
        self.wy2_sum = self.wy2_sum.add(Dd {
            hi: wy2_hi,
            lo: wy2_lo,
        });
        self.y_sum = self.y_sum.add_f64(y);
        true
    }

    /// Removes `(y, r)` by exact double-double subtraction. Returns `false` if invalid or empty.
    pub fn remove(&mut self, y: f64, r: f64) -> bool {
        if self.n == 0 || !y.is_finite() || !r.is_finite() || r <= 0.0 {
            return false;
        }
        let w = 1.0 / r;
        if !w.is_finite() {
            return false;
        }
        self.n -= 1;
        if self.n == 0 {
            *self = Self::new();
            return true;
        }
        let wy = w * y;
        let (w2_hi, w2_lo) = two_prod(w, w);
        let (wy2_hi, wy2_lo) = two_prod(wy, y);
        self.w_sum = self.w_sum.add_f64(-w);
        self.w2_sum = self.w2_sum.sub(Dd {
            hi: w2_hi,
            lo: w2_lo,
        });
        self.wy_sum = self.wy_sum.add_f64(-wy);
        self.wy2_sum = self.wy2_sum.sub(Dd {
            hi: wy2_hi,
            lo: wy2_lo,
        });
        self.y_sum = self.y_sum.add_f64(-y);
        true
    }

    /// Exact federated merge of two heteroscedastic accumulators.
    pub fn merge(&self, other: &Self) -> Self {
        Self {
            n: self.n.saturating_add(other.n),
            w_sum: self.w_sum.add(other.w_sum),
            w2_sum: self.w2_sum.add(other.w2_sum),
            wy_sum: self.wy_sum.add(other.wy_sum),
            wy2_sum: self.wy2_sum.add(other.wy2_sum),
            y_sum: self.y_sum.add(other.y_sum),
        }
    }

    /// Inverse-variance weighted mean `mu_FE = (sum w_i y_i) / (sum w_i)` and its standard error.
    pub fn fixed_effects_mean(&self) -> Option<(f64, f64)> {
        if self.n == 0 {
            return None;
        }
        let w = self.w_sum.to_f64();
        if w <= 0.0 || !w.is_finite() {
            return None;
        }
        let mu = self.wy_sum.div(self.w_sum).to_canonical_f64();
        let se = canon_zero(1.0 / sqrt(w));
        Some((mu, se))
    }

    /// Cochran's heterogeneity statistic `Q = sum w_i (y_i - mu_FE)^2`.
    pub fn q_stat(&self) -> Option<f64> {
        if self.n == 0 || self.w_sum.to_f64() <= 0.0 {
            return None;
        }
        let q = self
            .wy2_sum
            .sub(self.wy_sum.mul(self.wy_sum).div(self.w_sum))
            .to_canonical_f64();
        Some(max(0.0, q))
    }

    /// DerSimonian-Laird between-unit variance `omega^2 = max(0, (Q - (n - 1)) / (W - W2 / W))`.
    pub fn tau2(&self) -> Option<f64> {
        if self.n < 2 {
            return None;
        }
        let q = self.q_stat()?;
        let denom = self
            .w_sum
            .sub(self.w2_sum.div(self.w_sum))
            .to_canonical_f64();
        if denom <= 0.0 || !denom.is_finite() {
            return Some(0.0);
        }
        let df = (self.n - 1) as f64;
        Some(max(0.0, (q - df) / denom))
    }

    /// Empirical Bayes weight `k_i = omega^2 / (omega^2 + r_i)` for a unit with noise variance `r_i`.
    pub fn shrinkage_for(&self, r_i: f64) -> Option<f64> {
        if !r_i.is_finite() || r_i <= 0.0 {
            return None;
        }
        let omega2 = self.tau2()?;
        Some(canon_zero(omega2 / (omega2 + r_i)))
    }
}

/// Multivariate OLS / Ridge accumulator storing double-double `(X^T X, X^T y, y^T y)` sufficient
/// statistics, supporting Cholesky solve and exact Sherman-Morrison-Woodbury rank-1 LOO residuals.
#[derive(Debug, Clone, PartialEq)]
pub struct CovariateBubble {
    dim: usize,
    ridge: f64,
    n: u64,
    xtx: Vec<Dd>,
    xty: Vec<Dd>,
    y_sq: Dd,
}

impl CovariateBubble {
    /// Creates an accumulator for `dim` covariates with non-negative `ridge` penalty `lambda >= 0`.
    pub fn new(dim: usize, ridge: f64) -> Self {
        let ridge = if ridge.is_finite() && ridge >= 0.0 {
            ridge
        } else {
            0.0
        };
        Self {
            dim,
            ridge,
            n: 0,
            xtx: vec![Dd::ZERO; dim.saturating_mul(dim)],
            xty: vec![Dd::ZERO; dim],
            y_sq: Dd::ZERO,
        }
    }

    /// Covariate dimension `p`.
    pub const fn dim(&self) -> usize {
        self.dim
    }

    /// Observation count `n`.
    pub const fn count(&self) -> u64 {
        self.n
    }

    fn update(&mut self, x: &[f64], y: f64, sign: f64) -> bool {
        if x.len() != self.dim || !y.is_finite() || x.iter().any(|v| !v.is_finite()) {
            return false;
        }
        let p = self.dim;
        for (i, &xi) in x.iter().enumerate() {
            let (py, ey) = two_prod(sign * xi, y);
            if let Some(slot) = self.xty.get_mut(i) {
                *slot = slot.add(Dd { hi: py, lo: ey });
            }
            for (j, &xj) in x.iter().enumerate() {
                let (px, ex) = two_prod(sign * xi, xj);
                if let Some(slot) = self.xtx.get_mut(i * p + j) {
                    *slot = slot.add(Dd { hi: px, lo: ex });
                }
            }
        }
        let (yy_hi, yy_lo) = two_prod(sign * y, y);
        self.y_sq = self.y_sq.add(Dd {
            hi: yy_hi,
            lo: yy_lo,
        });
        true
    }

    /// Inserts observation `(x, y)`.
    pub fn insert(&mut self, x: &[f64], y: f64) -> bool {
        if !self.update(x, y, 1.0) {
            return false;
        }
        self.n = self.n.saturating_add(1);
        true
    }

    /// Removes observation `(x, y)` via exact subtraction.
    pub fn remove(&mut self, x: &[f64], y: f64) -> bool {
        if self.n == 0 || x.len() != self.dim || !y.is_finite() || x.iter().any(|v| !v.is_finite())
        {
            return false;
        }
        if self.n == 1 {
            self.n = 0;
            self.xtx.fill(Dd::ZERO);
            self.xty.fill(Dd::ZERO);
            self.y_sq = Dd::ZERO;
            return true;
        }
        self.n -= 1;
        self.update(x, y, -1.0)
    }

    /// Federated merge of two accumulators with matching `(dim, ridge)`.
    pub fn merge(&self, other: &Self) -> Option<Self> {
        if self.dim != other.dim || self.ridge.to_bits() != other.ridge.to_bits() {
            return None;
        }
        let xtx = self
            .xtx
            .iter()
            .zip(&other.xtx)
            .map(|(a, b)| a.add(*b))
            .collect();
        let xty = self
            .xty
            .iter()
            .zip(&other.xty)
            .map(|(a, b)| a.add(*b))
            .collect();
        Some(Self {
            dim: self.dim,
            ridge: self.ridge,
            n: self.n.saturating_add(other.n),
            xtx,
            xty,
            y_sq: self.y_sq.add(other.y_sq),
        })
    }

    fn cholesky(&self) -> Option<Vec<f64>> {
        let p = self.dim;
        if p == 0 {
            return Some(Vec::new());
        }
        let mut l = vec![0.0; p * p];
        for i in 0..p {
            for j in 0..=i {
                let mut sum = self
                    .xtx
                    .get(i * p + j)
                    .copied()
                    .unwrap_or(Dd::ZERO)
                    .to_f64();
                if i == j {
                    sum += self.ridge;
                }
                for k in 0..j {
                    let lik = l.get(i * p + k).copied().unwrap_or(0.0);
                    let ljk = l.get(j * p + k).copied().unwrap_or(0.0);
                    sum -= lik * ljk;
                }
                if i == j {
                    if sum <= 0.0 || !sum.is_finite() {
                        return None;
                    }
                    if let Some(slot) = l.get_mut(i * p + i) {
                        *slot = sqrt(sum);
                    }
                } else {
                    let ljj = l.get(j * p + j).copied().unwrap_or(0.0);
                    if let Some(slot) = l.get_mut(i * p + j) {
                        *slot = sum / ljj;
                    }
                }
            }
        }
        Some(l)
    }

    fn forward_solve(l: &[f64], p: usize, b: &[f64]) -> Vec<f64> {
        let mut z = vec![0.0; p];
        for i in 0..p {
            let mut sum = b.get(i).copied().unwrap_or(0.0);
            for j in 0..i {
                let lij = l.get(i * p + j).copied().unwrap_or(0.0);
                let zj = z.get(j).copied().unwrap_or(0.0);
                sum -= lij * zj;
            }
            let lii = l.get(i * p + i).copied().unwrap_or(1.0);
            if let Some(slot) = z.get_mut(i) {
                *slot = sum / lii;
            }
        }
        z
    }

    fn backward_solve(l: &[f64], p: usize, z: &[f64]) -> Vec<f64> {
        let mut x = vec![0.0; p];
        for i in (0..p).rev() {
            let mut sum = z.get(i).copied().unwrap_or(0.0);
            for j in (i + 1)..p {
                let lji = l.get(j * p + i).copied().unwrap_or(0.0);
                let xj = x.get(j).copied().unwrap_or(0.0);
                sum -= lji * xj;
            }
            let lii = l.get(i * p + i).copied().unwrap_or(1.0);
            if let Some(slot) = x.get_mut(i) {
                *slot = canon_zero(sum / lii);
            }
        }
        x
    }

    /// Solves `(X^T X + ridge * I) beta = X^T y`.
    pub fn solve_beta(&self) -> Option<Vec<f64>> {
        if self.n == 0 {
            return None;
        }
        let l = self.cholesky()?;
        let rhs: Vec<f64> = self.xty.iter().map(|v| v.to_f64()).collect();
        let z = Self::forward_solve(&l, self.dim, &rhs);
        Some(Self::backward_solve(&l, self.dim, &z))
    }

    /// Linear prediction `x^T beta`.
    pub fn predict(&self, x: &[f64]) -> Option<f64> {
        if x.len() != self.dim || x.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let beta = self.solve_beta()?;
        let dot: f64 = x.iter().zip(&beta).map(|(xi, bi)| xi * bi).sum();
        Some(canon_zero(dot))
    }

    /// Hat-matrix leverage `h = x^T (X^T X + ridge * I)^{-1} x`.
    pub fn leverage(&self, x: &[f64]) -> Option<f64> {
        if self.n == 0 || x.len() != self.dim || x.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let l = self.cholesky()?;
        let z = Self::forward_solve(&l, self.dim, x);
        let h: f64 = z.iter().map(|v| v * v).sum();
        Some(canon_zero(h))
    }

    /// Exact rank-1 Sherman-Morrison-Woodbury leave-one-out residual `(y_i - y_hat_i) / (1 - h_i)`.
    pub fn loo_residual(&self, x_i: &[f64], y_i: f64) -> Option<f64> {
        if !y_i.is_finite() {
            return None;
        }
        let y_hat = self.predict(x_i)?;
        let h = self.leverage(x_i)?;
        let denom = 1.0 - h;
        if denom <= 1e-12 || !denom.is_finite() {
            return None;
        }
        Some(canon_zero((y_i - y_hat) / denom))
    }

    /// Exact leave-one-out prediction `y_i - loo_residual(x_i, y_i)`.
    pub fn loo_predict(&self, x_i: &[f64], y_i: f64) -> Option<f64> {
        let r = self.loo_residual(x_i, y_i)?;
        Some(canon_zero(y_i - r))
    }
}
