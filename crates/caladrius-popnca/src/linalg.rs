//! Pure-Rust dense linear algebra, Lawson-Hanson NNLS, cyclic Jacobi `eigh`, and Student-t quantiles.
//!
//! All indexing uses bounds-checked `.get()` / `.get_mut()` (zero `[i]` indexing) and all
//! transcendental operations go through `caladrius_math` for cross-platform bit determinism.

use core::f64::consts::{PI, SQRT_2};

/// Dense row-major `f64` matrix with bounds-checked accessors.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Mat {
    rows: usize,
    cols: usize,
    data: Vec<f64>,
}

impl Mat {
    pub(crate) fn zeros(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            data: vec![0.0; rows.saturating_mul(cols)],
        }
    }

    pub(crate) fn eye(n: usize) -> Self {
        let mut m = Self::zeros(n, n);
        for i in 0..n {
            m.set(i, i, 1.0);
        }
        m
    }

    pub(crate) fn from_diag(d: &[f64]) -> Self {
        let n = d.len();
        let mut m = Self::zeros(n, n);
        for (i, &val) in d.iter().enumerate() {
            m.set(i, i, val);
        }
        m
    }

    pub(crate) fn rows(&self) -> usize {
        self.rows
    }

    pub(crate) fn cols(&self) -> usize {
        self.cols
    }

    pub(crate) fn get(&self, i: usize, j: usize) -> f64 {
        if i < self.rows && j < self.cols {
            self.data.get(i * self.cols + j).copied().unwrap_or(0.0)
        } else {
            0.0
        }
    }

    pub(crate) fn set(&mut self, i: usize, j: usize, val: f64) {
        if i < self.rows && j < self.cols {
            if let Some(slot) = self.data.get_mut(i * self.cols + j) {
                *slot = val;
            }
        }
    }

    pub(crate) fn add_at(&mut self, i: usize, j: usize, delta: f64) {
        if i < self.rows && j < self.cols {
            if let Some(slot) = self.data.get_mut(i * self.cols + j) {
                *slot += delta;
            }
        }
    }

    pub(crate) fn symmetrize(&mut self) {
        let n = self.rows.min(self.cols);
        for i in 0..n {
            for j in (i + 1)..n {
                let avg = 0.5 * (self.get(i, j) + self.get(j, i));
                self.set(i, j, avg);
                self.set(j, i, avg);
            }
        }
    }

    pub(crate) fn symmetrized(&self) -> Self {
        let mut copy = self.clone();
        copy.symmetrize();
        copy
    }

    pub(crate) fn trace(&self) -> f64 {
        let n = self.rows.min(self.cols);
        (0..n).map(|i| self.get(i, i)).sum()
    }

    pub(crate) fn mul_vec(&self, x: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0; self.rows];
        for (i, slot) in out.iter_mut().enumerate() {
            let mut acc = 0.0;
            for (j, &xj) in x.iter().enumerate().take(self.cols) {
                acc += self.get(i, j) * xj;
            }
            *slot = acc;
        }
        out
    }

    pub(crate) fn mul_transpose_vec(&self, x: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0; self.cols];
        for (i, &xi) in x.iter().enumerate().take(self.rows) {
            for (j, slot) in out.iter_mut().enumerate() {
                *slot += self.get(i, j) * xi;
            }
        }
        out
    }

    #[cfg(test)]
    pub(crate) fn mul_mat(&self, other: &Mat) -> Mat {
        let k_len = self.cols.min(other.rows);
        let mut out = Mat::zeros(self.rows, other.cols);
        for i in 0..self.rows {
            for k in 0..k_len {
                let aik = self.get(i, k);
                if aik == 0.0 {
                    continue;
                }
                for j in 0..other.cols {
                    out.add_at(i, j, aik * other.get(k, j));
                }
            }
        }
        out
    }

    /// Computes `A^T * B`.
    pub(crate) fn transpose_mul_mat(&self, other: &Mat) -> Mat {
        let k_len = self.rows.min(other.rows);
        let mut out = Mat::zeros(self.cols, other.cols);
        for k in 0..k_len {
            for i in 0..self.cols {
                let aki = self.get(k, i);
                if aki == 0.0 {
                    continue;
                }
                for j in 0..other.cols {
                    out.add_at(i, j, aki * other.get(k, j));
                }
            }
        }
        out
    }

    /// Computes `A * diag(w) * A^T`.
    pub(crate) fn mul_diag_transpose(&self, w: &[f64]) -> Mat {
        let mut out = Mat::zeros(self.rows, self.rows);
        for i in 0..self.rows {
            for j in i..self.rows {
                let mut acc = 0.0;
                for (k, &wk) in w.iter().enumerate().take(self.cols) {
                    acc += self.get(i, k) * wk * self.get(j, k);
                }
                out.set(i, j, acc);
                out.set(j, i, acc);
            }
        }
        out
    }

    /// Computes `A^T * diag(w) * A`.
    pub(crate) fn transpose_mul_diag_self(&self, w: &[f64]) -> Mat {
        let mut out = Mat::zeros(self.cols, self.cols);
        for (k, &wk) in w.iter().enumerate().take(self.rows) {
            if wk == 0.0 {
                continue;
            }
            for i in 0..self.cols {
                let w_aki = wk * self.get(k, i);
                if w_aki == 0.0 {
                    continue;
                }
                for j in i..self.cols {
                    out.add_at(i, j, w_aki * self.get(k, j));
                }
            }
        }
        for i in 0..self.cols {
            for j in (i + 1)..self.cols {
                out.set(j, i, out.get(i, j));
            }
        }
        out
    }

    /// Computes `A^T * (w * y)`.
    pub(crate) fn transpose_mul_weighted_vec(&self, w: &[f64], y: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0; self.cols];
        for (k, (&wk, &yk)) in w.iter().zip(y.iter()).enumerate().take(self.rows) {
            let wy = wk * yk;
            if wy == 0.0 {
                continue;
            }
            for (i, slot) in out.iter_mut().enumerate() {
                *slot += self.get(k, i) * wy;
            }
        }
        out
    }

    pub(crate) fn has_all_finite(&self) -> bool {
        self.data.iter().all(|v| v.is_finite())
    }
}

pub(crate) fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b.iter()).map(|(&x, &y)| x * y).sum()
}

pub(crate) fn norm2(a: &[f64]) -> f64 {
    caladrius_math::sqrt(dot(a, a))
}

pub(crate) fn mean(a: &[f64]) -> f64 {
    if a.is_empty() {
        0.0
    } else {
        a.iter().sum::<f64>() / (a.len() as f64)
    }
}

pub(crate) fn std_ddof1(a: &[f64]) -> f64 {
    if a.len() < 2 {
        return 0.0;
    }
    let m = mean(a);
    let ss: f64 = a
        .iter()
        .map(|&v| {
            let d = v - m;
            d * d
        })
        .sum();
    caladrius_math::sqrt(ss / ((a.len() - 1) as f64))
}

pub(crate) fn median_sorted(sorted: &[f64]) -> Option<f64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    if n % 2 == 1 {
        sorted.get(n / 2).copied()
    } else {
        let lo = sorted.get(n / 2 - 1).copied()?;
        let hi = sorted.get(n / 2).copied()?;
        Some(0.5 * (lo + hi))
    }
}

pub(crate) fn argmax_first(values: &[f64]) -> Option<usize> {
    let mut best_idx = None;
    let mut best_val = f64::NEG_INFINITY;
    for (i, &v) in values.iter().enumerate() {
        if v.is_finite() && (best_idx.is_none() || v > best_val) {
            best_val = v;
            best_idx = Some(i);
        }
    }
    best_idx
}

pub(crate) fn argmin_first(values: &[f64]) -> Option<usize> {
    let mut best_idx = None;
    let mut best_val = f64::INFINITY;
    for (i, &v) in values.iter().enumerate() {
        if v.is_finite() && (best_idx.is_none() || v < best_val) {
            best_val = v;
            best_idx = Some(i);
        }
    }
    best_idx
}

/// Lower-triangular Cholesky decomposition `A = L * L^T` for symmetric positive definite `A`.
/// Returns `None` without injecting diagonal jitter if `A` is not finite, not square, or has
/// a non-positive pivot.
pub(crate) fn cholesky(a: &Mat) -> Option<Mat> {
    if a.rows != a.cols || !a.has_all_finite() {
        return None;
    }
    let n = a.rows;
    let mut l = Mat::zeros(n, n);
    for i in 0..n {
        for j in 0..=i {
            let mut s = a.get(i, j);
            for k in 0..j {
                s -= l.get(i, k) * l.get(j, k);
            }
            if i == j {
                if !s.is_finite() || s <= 0.0 {
                    return None;
                }
                l.set(i, i, caladrius_math::sqrt(s));
            } else {
                let ljj = l.get(j, j);
                if ljj <= 0.0 {
                    return None;
                }
                l.set(i, j, s / ljj);
            }
        }
    }
    Some(l)
}

/// Forward substitution `L * y = b` for lower-triangular `L`.
pub(crate) fn forward_subst(l: &Mat, b: &[f64]) -> Option<Vec<f64>> {
    let n = l.rows;
    if l.cols != n || b.len() != n {
        return None;
    }
    let mut y = vec![0.0; n];
    for i in 0..n {
        let mut s = b.get(i).copied()?;
        for (k, &yk) in y.iter().enumerate().take(i) {
            s -= l.get(i, k) * yk;
        }
        let lii = l.get(i, i);
        if !lii.is_finite() || lii == 0.0 {
            return None;
        }
        let val = s / lii;
        if !val.is_finite() {
            return None;
        }
        if let Some(slot) = y.get_mut(i) {
            *slot = val;
        }
    }
    Some(y)
}

/// Solves `(L * L^T) * x = b`.
pub(crate) fn cholesky_solve(l: &Mat, b: &[f64]) -> Option<Vec<f64>> {
    let n = l.rows;
    let y = forward_subst(l, b)?;
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let mut s = y.get(i).copied()?;
        for k in (i + 1)..n {
            s -= l.get(k, i) * x.get(k).copied()?;
        }
        let lii = l.get(i, i);
        if !lii.is_finite() || lii == 0.0 {
            return None;
        }
        let val = s / lii;
        if !val.is_finite() {
            return None;
        }
        if let Some(slot) = x.get_mut(i) {
            *slot = val;
        }
    }
    Some(x)
}

/// Solves `(L * L^T) * X = B`.
pub(crate) fn cholesky_solve_mat(l: &Mat, b: &Mat) -> Option<Mat> {
    let n = l.rows;
    if l.cols != n || b.rows != n {
        return None;
    }
    let mut out = Mat::zeros(n, b.cols);
    for col in 0..b.cols {
        let rhs: Vec<f64> = (0..n).map(|r| b.get(r, col)).collect();
        let sol = cholesky_solve(l, &rhs)?;
        for (r, &v) in sol.iter().enumerate() {
            out.set(r, col, v);
        }
    }
    Some(out)
}

/// Computes `(L * L^T)^{-1}` and symmetrizes it.
pub(crate) fn cholesky_inverse(l: &Mat) -> Option<Mat> {
    let n = l.rows;
    let eye = Mat::eye(n);
    let mut inv = cholesky_solve_mat(l, &eye)?;
    inv.symmetrize();
    if inv.has_all_finite() {
        Some(inv)
    } else {
        None
    }
}

/// Partial-pivoted Gaussian elimination `A * X = B` fallback for non-singular symmetric systems.
/// Refuses zero pivots without adding jitter.
pub(crate) fn lu_solve_mat(a: &Mat, b: &Mat) -> Option<Mat> {
    let n = a.rows;
    if a.cols != n || b.rows != n || !a.has_all_finite() || !b.has_all_finite() {
        return None;
    }
    let m = b.cols;
    let mut u = a.clone();
    let mut rhs = b.clone();
    for k in 0..n {
        let mut piv_row = k;
        let mut piv_abs = u.get(k, k).abs();
        for r in (k + 1)..n {
            let v = u.get(r, k).abs();
            if v > piv_abs {
                piv_abs = v;
                piv_row = r;
            }
        }
        if !piv_abs.is_finite() || piv_abs <= 1e-30 {
            return None;
        }
        if piv_row != k {
            for j in k..n {
                let tmp = u.get(k, j);
                u.set(k, j, u.get(piv_row, j));
                u.set(piv_row, j, tmp);
            }
            for j in 0..m {
                let tmp = rhs.get(k, j);
                rhs.set(k, j, rhs.get(piv_row, j));
                rhs.set(piv_row, j, tmp);
            }
        }
        let diag = u.get(k, k);
        for i in (k + 1)..n {
            let factor = u.get(i, k) / diag;
            if factor == 0.0 {
                continue;
            }
            u.set(i, k, 0.0);
            for j in (k + 1)..n {
                u.add_at(i, j, -factor * u.get(k, j));
            }
            for j in 0..m {
                rhs.add_at(i, j, -factor * rhs.get(k, j));
            }
        }
    }
    let mut x = Mat::zeros(n, m);
    for col in 0..m {
        for i in (0..n).rev() {
            let mut s = rhs.get(i, col);
            for j in (i + 1)..n {
                s -= u.get(i, j) * x.get(j, col);
            }
            let val = s / u.get(i, i);
            if !val.is_finite() {
                return None;
            }
            x.set(i, col, val);
        }
    }
    Some(x)
}

/// Solves `A * X = B` for symmetric `A`, trying Cholesky first and falling back to LU without jitter.
pub(crate) fn solve_sym_mat(a: &Mat, b: &Mat) -> Option<Mat> {
    let sym = a.symmetrized();
    if let Some(l) = cholesky(&sym) {
        if let Some(x) = cholesky_solve_mat(&l, b) {
            return Some(x);
        }
    }
    lu_solve_mat(&sym, b)
}

/// Inverts symmetric matrix `A` (symmetrized) using Cholesky primary / LU fallback.
pub(crate) fn invert_sym(a: &Mat) -> Option<Mat> {
    let n = a.rows;
    if a.cols != n {
        return None;
    }
    let sym = a.symmetrized();
    if let Some(l) = cholesky(&sym) {
        if let Some(inv) = cholesky_inverse(&l) {
            return Some(inv);
        }
    }
    let eye = Mat::eye(n);
    let mut inv = lu_solve_mat(&sym, &eye)?;
    inv.symmetrize();
    if inv.has_all_finite() {
        Some(inv)
    } else {
        None
    }
}

/// Symmetric eigendecomposition `A = Q * diag(lambda) * Q^T` by cyclic Jacobi rotations,
/// with eigenvalues sorted in ascending order (matching `numpy.linalg.eigh`).
pub(crate) fn jacobi_eigh(a: &Mat) -> Option<(Vec<f64>, Mat)> {
    let n = a.rows;
    if a.cols != n || !a.has_all_finite() {
        return None;
    }
    let mut m = a.symmetrized();
    let mut v = Mat::eye(n);
    if n == 0 {
        return Some((Vec::new(), v));
    }
    for _sweep in 0..120 {
        let mut off = 0.0;
        let mut diag = 0.0;
        for i in 0..n {
            let mii = m.get(i, i);
            diag += mii * mii;
            for j in (i + 1)..n {
                let mij = m.get(i, j);
                off += 2.0 * mij * mij;
            }
        }
        if off <= 1e-30 * diag.max(f64::MIN_POSITIVE) {
            break;
        }
        for p in 0..n {
            for q in (p + 1)..n {
                let apq = m.get(p, q);
                if apq == 0.0 {
                    continue;
                }
                let app = m.get(p, p);
                let aqq = m.get(q, q);
                let theta = (aqq - app) / (2.0 * apq);
                let t = if theta == 0.0 {
                    1.0
                } else {
                    let sign = if theta > 0.0 { 1.0 } else { -1.0 };
                    sign / (theta.abs() + caladrius_math::sqrt(theta * theta + 1.0))
                };
                let c = 1.0 / caladrius_math::sqrt(t * t + 1.0);
                let s = t * c;
                let tau = s / (1.0 + c);

                m.set(p, q, 0.0);
                m.set(q, p, 0.0);
                m.set(p, p, app - t * apq);
                m.set(q, q, aqq + t * apq);

                for r in 0..n {
                    if r == p || r == q {
                        continue;
                    }
                    let arp = m.get(r, p);
                    let arq = m.get(r, q);
                    let nrp = arp - s * (arq + tau * arp);
                    let nrq = arq + s * (arp - tau * arq);
                    m.set(r, p, nrp);
                    m.set(p, r, nrp);
                    m.set(r, q, nrq);
                    m.set(q, r, nrq);
                }
                for r in 0..n {
                    let vrp = v.get(r, p);
                    let vrq = v.get(r, q);
                    v.set(r, p, vrp - s * (vrq + tau * vrp));
                    v.set(r, q, vrq + s * (vrp - tau * vrq));
                }
            }
        }
    }

    let mut pairs: Vec<(f64, usize)> = (0..n).map(|i| (m.get(i, i), i)).collect();
    pairs.sort_by(|(a_val, _), (b_val, _)| a_val.total_cmp(b_val));

    let mut evals = Vec::with_capacity(n);
    let mut evecs = Mat::zeros(n, n);
    for (new_col, &(val, old_col)) in pairs.iter().enumerate() {
        if !val.is_finite() {
            return None;
        }
        evals.push(val);
        for row in 0..n {
            let x = v.get(row, old_col);
            if !x.is_finite() {
                return None;
            }
            evecs.set(row, new_col, x);
        }
    }
    Some((evals, evecs))
}

/// Householder QR least-squares `A_sub * s ≈ b` on a subset of columns `cols`.
/// Returns `None` if rank-deficient or `rows < cols.len()`.
fn qr_least_squares_cols(a: &Mat, cols: &[usize], b: &[f64]) -> Option<Vec<f64>> {
    let m = a.rows;
    let p = cols.len();
    if p == 0 {
        return Some(Vec::new());
    }
    if m < p || b.len() != m {
        return None;
    }
    let mut r = Mat::zeros(m, p);
    for (new_j, &orig_j) in cols.iter().enumerate() {
        for i in 0..m {
            r.set(i, new_j, a.get(i, orig_j));
        }
    }
    let mut y = b.to_vec();
    for k in 0..p {
        let mut norm_sq = 0.0;
        for i in k..m {
            let rik = r.get(i, k);
            norm_sq += rik * rik;
        }
        let norm = caladrius_math::sqrt(norm_sq);
        if norm == 0.0 {
            return None;
        }
        let rkk = r.get(k, k);
        let alpha = if rkk > 0.0 { -norm } else { norm };
        let mut v = Vec::with_capacity(m - k);
        for i in k..m {
            v.push(r.get(i, k));
        }
        if let Some(first) = v.first_mut() {
            *first -= alpha;
        }
        let vnorm2: f64 = v.iter().map(|&vi| vi * vi).sum();
        if vnorm2 == 0.0 {
            continue;
        }
        for j in k..p {
            let d: f64 = v
                .iter()
                .enumerate()
                .map(|(o, &vi)| vi * r.get(k + o, j))
                .sum();
            let f = 2.0 * d / vnorm2;
            for (o, &vi) in v.iter().enumerate() {
                r.add_at(k + o, j, -f * vi);
            }
        }
        let d: f64 = v
            .iter()
            .enumerate()
            .map(|(o, &vi)| vi * y.get(k + o).copied().unwrap_or(0.0))
            .sum();
        let f = 2.0 * d / vnorm2;
        for (o, &vi) in v.iter().enumerate() {
            if let Some(slot) = y.get_mut(k + o) {
                *slot -= f * vi;
            }
        }
    }
    let largest = (0..p).map(|k| r.get(k, k).abs()).fold(0.0_f64, f64::max);
    if !largest.is_finite() || largest <= 0.0 {
        return None;
    }
    for k in 0..p {
        let diag = r.get(k, k);
        if !diag.is_finite() || diag.abs() <= 1e-13 * largest {
            return None;
        }
    }
    let mut x = vec![0.0; p];
    for k in (0..p).rev() {
        let mut s = y.get(k).copied()?;
        for j in (k + 1)..p {
            s -= r.get(k, j) * x.get(j).copied()?;
        }
        let val = s / r.get(k, k);
        if !val.is_finite() {
            return None;
        }
        if let Some(slot) = x.get_mut(k) {
            *slot = val;
        }
    }
    Some(x)
}

/// Pure-Rust Lawson–Hanson Non-Negative Least Squares (`min_{x >= 0} ||Ax - b||_2`).
///
/// Handles 0-column matrices (`a.cols() == 0`) by returning `(vec![], ||b||_2)`.
/// Returns `None` if `a.rows() != b.len()`, non-finite input, or iteration limit `maxiter` is exceeded.
pub(crate) fn nnls(a: &Mat, b: &[f64], maxiter: usize) -> Option<(Vec<f64>, f64)> {
    let m = a.rows;
    let n = a.cols;
    if m != b.len() || !a.has_all_finite() || !b.iter().all(|v| v.is_finite()) {
        return None;
    }
    if n == 0 {
        return Some((Vec::new(), norm2(b)));
    }
    // SciPy stopping tolerance: 10 * max(m, n) * eps * ||A||_1
    let mut norm_a1 = 0.0_f64;
    for j in 0..n {
        let col_sum: f64 = (0..m).map(|i| a.get(i, j).abs()).sum();
        if col_sum > norm_a1 {
            norm_a1 = col_sum;
        }
    }
    let tol = 10.0 * (m.max(n) as f64) * f64::EPSILON * norm_a1.max(1.0);

    let mut x = vec![0.0; n];
    let mut passive = vec![false; n];
    let mut iter = 0usize;

    loop {
        let ax = a.mul_vec(&x);
        let resid: Vec<f64> = b
            .iter()
            .zip(ax.iter())
            .map(|(&bi, &axi)| bi - axi)
            .collect();
        let w = a.mul_transpose_vec(&resid);

        // Find max gradient among active (zero) variables
        let mut best_j = None;
        let mut best_w = tol;
        for (j, (&is_p, &wj)) in passive.iter().zip(w.iter()).enumerate() {
            if !is_p && wj > best_w {
                best_w = wj;
                best_j = Some(j);
            }
        }
        let Some(t) = best_j else {
            return Some((x, norm2(&resid)));
        };
        if let Some(slot) = passive.get_mut(t) {
            *slot = true;
        }

        loop {
            if iter >= maxiter {
                return None;
            }
            iter += 1;

            let p_cols: Vec<usize> = passive
                .iter()
                .enumerate()
                .filter_map(|(j, &p)| if p { Some(j) } else { None })
                .collect();
            if p_cols.is_empty() {
                break;
            }
            let s_p = qr_least_squares_cols(a, &p_cols, b)?;
            let mut s = vec![0.0; n];
            for (&col_idx, &val) in p_cols.iter().zip(s_p.iter()) {
                if let Some(slot) = s.get_mut(col_idx) {
                    *slot = val;
                }
            }

            let all_pos = p_cols
                .iter()
                .all(|&j| s.get(j).copied().unwrap_or(0.0) > 0.0);
            if all_pos {
                x = s;
                break;
            }

            let mut alpha = f64::INFINITY;
            for &j in &p_cols {
                let sj = s.get(j).copied().unwrap_or(0.0);
                if sj <= 0.0 {
                    let xj = x.get(j).copied().unwrap_or(0.0);
                    let cand = xj / (xj - sj);
                    if cand < alpha {
                        alpha = cand;
                    }
                }
            }
            if !alpha.is_finite() {
                return None;
            }
            for j in 0..n {
                let xj = x.get(j).copied().unwrap_or(0.0);
                let sj = s.get(j).copied().unwrap_or(0.0);
                let updated = xj + alpha * (sj - xj);
                if let Some(slot) = x.get_mut(j) {
                    *slot = if updated.abs() <= 1e-15 { 0.0 } else { updated };
                }
            }
            for &j in &p_cols {
                if x.get(j).copied().unwrap_or(0.0) <= 0.0 {
                    if let Some(slot) = x.get_mut(j) {
                        *slot = 0.0;
                    }
                    if let Some(slot) = passive.get_mut(j) {
                        *slot = false;
                    }
                }
            }
        }
    }
}

/// Student-t 0.975 quantile table from Annexe A (knots + linear interpolation in `1/df`).
const T975_KNOTS: [(usize, f64); 23] = [
    (1, 12.706204736174755),
    (2, 4.302652729749471),
    (3, 3.1824463052837046),
    (4, 2.7764451051977868),
    (5, 2.570581835636324),
    (6, 2.44691185114497),
    (7, 2.3646242515927725),
    (8, 2.306004135204164),
    (9, 2.262157162798222),
    (10, 2.2281388519862655),
    (12, 2.178812829667262),
    (15, 2.1314495455597764),
    (19, 2.09302405440833),
    (20, 2.085963447265846),
    (25, 2.0595385527533367),
    (30, 2.0422724563012906),
    (40, 2.0210753903062844),
    (50, 2.008559112100785),
    (70, 1.9944371117712651),
    (100, 1.9839715185237738),
    (150, 1.9759053308968988),
    (250, 1.9694983934220798),
    (500, 1.9647198374692818),
];

/// Cached Student-t `t_{0.975, df}` matching Annexe A & `cached_t_quantile(0.975, df)`.
pub(crate) fn student_t_quantile_975(df: usize) -> f64 {
    let df_c = df.max(1);
    if df_c > 500 {
        return 1.959963984540054;
    }
    for &(k, v) in &T975_KNOTS {
        if k == df_c {
            return v;
        }
    }
    let inv_df = 1.0 / (df_c as f64);
    for pair in T975_KNOTS.windows(2) {
        let Some(&(k_lo, v_lo)) = pair.first() else {
            continue;
        };
        let Some(&(k_hi, v_hi)) = pair.get(1) else {
            continue;
        };
        if df_c > k_lo && df_c < k_hi {
            let x_hi = 1.0 / (k_hi as f64);
            let x_lo = 1.0 / (k_lo as f64);
            let frac = (inv_df - x_hi) / (x_lo - x_hi);
            return v_hi + frac * (v_lo - v_hi);
        }
    }
    1.959963984540054
}

/// 16-point Gauss-Legendre nodes on `[-1, 1]`.
const GL16_NODES: [f64; 16] = [
    -0.9894009349916499,
    -0.9445750230732326,
    -0.8656312023878318,
    -0.755404408355003,
    -0.6178762444026438,
    -0.45801677765722737,
    -0.2816035507792589,
    -0.09501250983763744,
    0.09501250983763744,
    0.2816035507792589,
    0.45801677765722737,
    0.6178762444026438,
    0.755404408355003,
    0.8656312023878318,
    0.9445750230732326,
    0.9894009349916499,
];

/// 16-point Gauss-Legendre weights on `[-1, 1]`.
const GL16_WEIGHTS: [f64; 16] = [
    0.027152459411754176,
    0.062253523938647456,
    0.0951585116824926,
    0.12462897125553407,
    0.1495959888165767,
    0.16915651939500265,
    0.18260341504492364,
    0.18945061045506864,
    0.18945061045506864,
    0.18260341504492364,
    0.16915651939500265,
    0.1495959888165767,
    0.12462897125553407,
    0.0951585116824926,
    0.062253523938647456,
    0.027152459411754176,
];

/// Exact `ln Gamma(n / 2)` for integer `n >= 1`.
fn lgamma_half_int(n: usize) -> f64 {
    if n % 2 == 0 {
        let m = n / 2;
        let mut acc = 0.0;
        for k in 1..m {
            acc += caladrius_math::log(k as f64);
        }
        acc
    } else {
        let m = (n - 1) / 2;
        let mut acc = 0.5 * caladrius_math::log(PI);
        for k in 0..m {
            acc += caladrius_math::log((k as f64) + 0.5);
        }
        acc
    }
}

fn student_t_log_c(df: usize) -> f64 {
    let df_f = df as f64;
    lgamma_half_int(df + 1) - lgamma_half_int(df) - 0.5 * caladrius_math::log(df_f * PI)
}

fn student_t_pdf(x: f64, df: usize, log_c: f64) -> f64 {
    let df_f = df as f64;
    caladrius_math::exp(log_c - 0.5 * (df_f + 1.0) * caladrius_math::log1p((x * x) / df_f))
}

fn student_t_cdf(x: f64, df: usize, log_c: f64) -> f64 {
    if !x.is_finite() {
        return if x > 0.0 { 1.0 } else { 0.0 };
    }
    if df > 500 {
        return 0.5 * caladrius_math::erfc(-x / SQRT_2);
    }
    let ax = x.abs();
    if ax < 1e-15 {
        return 0.5;
    }
    let df_f = df as f64;
    let n_panels = (ax * 2.0).ceil().max(6.0) as usize;
    let step = ax / (n_panels as f64);
    let exp_p = -0.5 * (df_f + 1.0);
    let mut area = 0.0;
    for i in 0..n_panels {
        let lo = (i as f64) * step;
        let hi = ((i + 1) as f64) * step;
        let half = 0.5 * (hi - lo);
        let mid = 0.5 * (hi + lo);
        let mut panel_sum = 0.0;
        for (&node, &weight) in GL16_NODES.iter().zip(GL16_WEIGHTS.iter()) {
            let t = mid + half * node;
            let val = caladrius_math::exp(log_c + exp_p * caladrius_math::log1p((t * t) / df_f));
            panel_sum += weight * val;
        }
        area += half * panel_sum;
    }
    if x > 0.0 {
        (0.5 + area).min(1.0)
    } else {
        (0.5 - area).max(0.0)
    }
}

/// Student-t quantile `t_{p, df}` for `0.5 < p < 1.0` and integer `df >= 1`,
/// matching `piste14_popnca_core.py::student_t_quantile`.
pub(crate) fn student_t_quantile(p: f64, df: usize) -> Option<f64> {
    if !p.is_finite() || p <= 0.5 || p >= 1.0 {
        return None;
    }
    let df_c = df.max(1);
    if df_c > 500 {
        let log_sqrt_2pi = 0.5 * caladrius_math::log(2.0 * PI);
        let mut z = if (p - 0.95).abs() < 1e-6 {
            1.6448536269514722
        } else {
            1.959963984540054
        };
        for _ in 0..12 {
            let cdf = 0.5 * caladrius_math::erfc(-z / SQRT_2);
            let pdf = caladrius_math::exp(-0.5 * z * z - log_sqrt_2pi);
            z -= (cdf - p) / pdf.max(1e-300);
        }
        return Some(z);
    }
    let log_c = student_t_log_c(df_c);
    let mut lo = 0.0;
    let mut hi = 1.0;
    while student_t_cdf(hi, df_c, log_c) < p && hi < 1e6 {
        hi *= 2.0;
    }
    for _ in 0..56 {
        let mid = 0.5 * (lo + hi);
        if student_t_cdf(mid, df_c, log_c) < p {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo < 1e-10 * (1.0 + mid.abs()) {
            break;
        }
    }
    let mut x = 0.5 * (lo + hi);
    for _ in 0..4 {
        let pdf = student_t_pdf(x, df_c, log_c);
        if pdf > 1e-15 {
            let xn = x - (student_t_cdf(x, df_c, log_c) - p) / pdf;
            if xn >= lo && xn <= hi {
                x = xn;
            }
        }
    }
    Some(x)
}

/// Exact `ln((n)!) = sum_{k=1..=n} ln(k)`.
pub(crate) fn lgamma_int_plus_one(n: usize) -> f64 {
    let mut acc = 0.0;
    for k in 1..=n {
        acc += caladrius_math::log(k as f64);
    }
    acc
}

/// Geometric grid of `n` points from `start` to `stop` inclusive, matching `numpy.geomspace`.
pub(crate) fn geomspace(start: f64, stop: f64, n: usize) -> Vec<f64> {
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![start];
    }
    let log_start = caladrius_math::log(start);
    let log_stop = caladrius_math::log(stop);
    let denom = (n - 1) as f64;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if i == 0 {
            out.push(start);
        } else if i + 1 == n {
            out.push(stop);
        } else {
            let t = (i as f64) / denom;
            out.push(caladrius_math::exp(log_start + t * (log_stop - log_start)));
        }
    }
    out
}

/// Uniform grid of `n` points on `[start, stop]` inclusive, matching `numpy.linspace`.
pub(crate) fn linspace(start: f64, stop: f64, n: usize) -> Vec<f64> {
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![start];
    }
    let denom = (n - 1) as f64;
    let step = (stop - start) / denom;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if i + 1 == n {
            out.push(stop);
        } else {
            out.push(start + (i as f64) * step);
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use caladrius_testkit::Tolerance;

    #[test]
    fn cholesky_jacobi_and_nnls_work_and_refuse_singular() {
        let mut a = Mat::zeros(3, 3);
        let vals = [[4.0, 2.0, 1.0], [2.0, 5.0, 2.0], [1.0, 2.0, 6.0]];
        for (i, row) in vals.iter().enumerate() {
            for (j, &v) in row.iter().enumerate() {
                a.set(i, j, v);
            }
        }
        let l = cholesky(&a).unwrap();
        let inv = cholesky_inverse(&l).unwrap();
        let prod = a.mul_mat(&inv);
        for i in 0..3 {
            for j in 0..3 {
                let target = if i == j { 1.0 } else { 0.0 };
                assert!(Tolerance::POPNCA_EXACT.accepts(prod.get(i, j), target));
            }
        }

        // Jacobi eigh: A * Q = Q * diag(lambda)
        let (evals, q) = jacobi_eigh(&a).unwrap();
        assert!(evals[0] <= evals[1] && evals[1] <= evals[2]);
        let aq = a.mul_mat(&q);
        for (j, &eval_j) in evals.iter().enumerate().take(3) {
            for i in 0..3 {
                assert!(Tolerance::POPNCA_EXACT.accepts(aq.get(i, j), eval_j * q.get(i, j)));
            }
        }

        // Singular matrix returns None without jitter
        let sing = Mat::from_diag(&[1.0, 0.0, 2.0]);
        assert!(cholesky(&sing).is_none());
        assert!(invert_sym(&sing).is_none());

        // NNLS with 0 columns returns empty coef and ||b||_2
        let empty_a = Mat::zeros(3, 0);
        let (x0, r0) = nnls(&empty_a, &[3.0, 4.0, 0.0], 3000).unwrap();
        assert!(x0.is_empty());
        assert!(Tolerance::POPNCA_EXACT.accepts(r0, 5.0));

        // NNLS active constraint: min_{x >= 0} ||[1, 0; 0, 1] x - [-2, 3]|| = 2 at x = [0, 3]
        let eye2 = Mat::eye(2);
        let (x1, r1) = nnls(&eye2, &[-2.0, 3.0], 3000).unwrap();
        assert!(Tolerance::POPNCA_EXACT.accepts(x1[0], 0.0));
        assert!(Tolerance::POPNCA_EXACT.accepts(x1[1], 3.0));
        assert!(Tolerance::POPNCA_EXACT.accepts(r1, 2.0));
    }

    #[test]
    fn student_t_quantiles_match_annexe_a_and_bonferroni() {
        assert!(Tolerance::POPNCA_EXACT.accepts(student_t_quantile_975(1), 12.706204736174755));
        assert!(Tolerance::POPNCA_EXACT.accepts(student_t_quantile_975(19), 2.09302405440833));
        assert!(Tolerance::POPNCA_EXACT.accepts(student_t_quantile_975(501), 1.959963984540054));

        // Dynamic Student-t quantile at 0.975 for df=19 matches table, and 0.9875/0.975 ~ 1.1626
        let q975 = student_t_quantile(0.975, 19).unwrap();
        assert!((q975 - 2.09302405440833).abs() < 1e-10);
        let q9875 = student_t_quantile(0.9875, 19).unwrap();
        let mult = q9875 / q975;
        assert!((mult - 1.1626).abs() < 1e-3, "mult={mult}");
    }
}
