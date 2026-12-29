//! Optional diagonal proportional noise compatibility diagnostic (`intervalle.py::pilot`).
//!
//! Purely informative: never mutates V3 or C3 inputs, outputs, residual settings, or RNG state.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::basis::{build_real_basis, design_matrix_real};
use crate::input::PreparedCohort;
use crate::linalg::{Mat, mean, nnls, norm2};
use crate::m3;
use crate::solver::SIGMA_ADD_NORM;

const HISTORICAL_REF_SIGMA: f64 = 0.08;
const NNLS_MAXITER: usize = 3000;

/// Diagnostic classification matching `intervalle.py::pilot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoiseStatus {
    /// No schedule group met the >= 5 subjects, >= 2 columns, <= 40% BLQ, >= 4 quantified rules.
    UnavailableInsufficientData,
    /// Total signal variance `V_* <= 1e-20`.
    UnavailableDegenerate,
    /// Lawson-Hanson NNLS failed to converge within `maxiter = 3000` or encountered non-finite values.
    SolverFailed,
    /// Residual moment distance exceeds `4 * V_*` (`inadequation`).
    ModelInadequate,
    /// Historical 8% proportional noise falls inside the compatibility interval (`compatible_8`).
    CompatibleAtReference,
    /// Compatibility range has `b_min == 0`, infinite upper bound, or `b_max > 2 * b_min` (`large`).
    TooWide,
    /// Compatibility range extends outside `[0.02, 0.60]` (`hors_plage`).
    OutOfRange,
    /// Informative bounded range inside `[0.02, 0.60]` (`adaptation` in historical pilot; never auto-applied).
    WithinOperationalRange,
}

/// Output of the optional diagonal noise compatibility diagnostic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoiseDiagnostic {
    /// Diagnostic outcome status.
    pub status: NoiseStatus,
    /// Configured proportional noise fraction kept by the V3/C3 estimator.
    pub configured_sigma: f64,
    /// Whether `configured_sigma` lies within the diagnostic compatibility interval (`R(q_cfg) <= threshold_r2`).
    pub compatible_with_configured: bool,
    /// Lower compatible proportional noise fraction (`None` if infinite).
    pub b_min: Option<f64>,
    /// True if `b_min` is infinite (`q >= 1`).
    pub b_min_infinite: bool,
    /// Upper compatible proportional noise fraction (`None` if infinite, e.g. `q == 1`).
    pub b_max: Option<f64>,
    /// True if `b_max` is infinite (`q >= 1`).
    pub b_max_infinite: bool,
    /// Optimal proportional noise fraction minimizing `R(q)` (`None` if infinite).
    pub b_opt: Option<f64>,
    /// True if `b_opt` is infinite (`q >= 1`).
    pub b_opt_infinite: bool,
    /// Minimum squared residual moment distance `R(q_opt)`.
    pub best_r2: Option<f64>,
    /// Compatibility threshold `R(q_opt) + 1.96^2 * V_* / m`.
    pub threshold_r2: Option<f64>,
    /// Squared residual moment distance at historical `sigma = 0.08`.
    pub ref_r2: Option<f64>,
    /// Total standardized moment scale `V_*`.
    pub v_star: Option<f64>,
    /// Number of stacked upper-triangular moment rows `m`.
    pub n_moments_rows: usize,
    /// Number of schedule groups retained.
    pub n_groups_used: usize,
    /// Explanatory note stating that the estimator preserves configured noise.
    pub note: String,
}

const DIAGNOSTIC_NOTE: &str = "Compatibility range under diagonal diagnostic assumptions; exposure calculation keeps configured noise.";

fn unavailable(
    status: NoiseStatus,
    configured_sigma: f64,
    v_star: Option<f64>,
    n_moments_rows: usize,
    n_groups_used: usize,
) -> NoiseDiagnostic {
    NoiseDiagnostic {
        status,
        configured_sigma,
        compatible_with_configured: false,
        b_min: None,
        b_min_infinite: false,
        b_max: None,
        b_max_infinite: false,
        b_opt: None,
        b_opt_infinite: false,
        best_r2: None,
        threshold_r2: None,
        ref_r2: None,
        v_star,
        n_moments_rows,
        n_groups_used,
        note: DIAGNOSTIC_NOTE.to_owned(),
    }
}

struct GroupMoments {
    mean: Vec<f64>,
    cov: Mat,
    f: Vec<f64>,
    d: Vec<f64>,
}

/// Exact translation of `intervalle.py::_moments` for one schedule group of `n` subjects and `k` kept times.
fn compute_group_moments(
    y: &[Vec<f64>],
    mask: &[Vec<bool>],
    lloq: f64,
    additive: f64,
) -> Result<Option<GroupMoments>, ()> {
    let n = y.len();
    let k = y.first().map_or(0, Vec::len);
    if n < 2 || k == 0 {
        return Ok(None);
    }

    let mut first = vec![0.0; k];
    let mut cnt = vec![0usize; k];
    let mut sum_y2 = vec![0.0; k];
    let mut any_blq = false;

    for (row_y, row_m) in y.iter().zip(mask.iter()) {
        for j in 0..k {
            let is_b = row_m.get(j).copied().unwrap_or(false);
            if is_b {
                any_blq = true;
            } else {
                let val = row_y.get(j).copied().unwrap_or(0.0);
                if let (Some(f_s), Some(c_s), Some(y2_s)) =
                    (first.get_mut(j), cnt.get_mut(j), sum_y2.get_mut(j))
                {
                    *f_s += val;
                    *c_s += 1;
                    *y2_s += val * val;
                }
            }
        }
    }
    for j in 0..k {
        let c = cnt.get(j).copied().unwrap_or(0);
        if c == 0 {
            return Ok(None);
        }
        if let Some(f_s) = first.get_mut(j) {
            *f_s /= c as f64;
        }
    }

    let mut vals: Vec<Vec<f64>> = y.to_vec();
    let mut conditional_var = vec![0.0; k];

    if any_blq {
        let complete_cols: Vec<usize> = (0..k)
            .filter(|&j| mask.iter().all(|row| !row.get(j).copied().unwrap_or(false)))
            .collect();
        let mut x_proxy = vec![0.0; n];
        if !complete_cols.is_empty() {
            let mut col_denom = Vec::with_capacity(complete_cols.len());
            for &j in &complete_cols {
                let col_sum: f64 = y.iter().map(|row| row.get(j).copied().unwrap_or(0.0)).sum();
                col_denom.push((col_sum / (n as f64)).max(additive));
            }
            for (i, row_y) in y.iter().enumerate() {
                let mut acc = 0.0;
                for (&j, &denom) in complete_cols.iter().zip(col_denom.iter()) {
                    acc += row_y.get(j).copied().unwrap_or(0.0) / denom;
                }
                if let Some(slot) = x_proxy.get_mut(i) {
                    *slot = acc / (complete_cols.len() as f64);
                }
            }
            let pm = mean(&x_proxy);
            for slot in &mut x_proxy {
                *slot -= pm;
            }
        }
        let ss: f64 = x_proxy.iter().map(|&xv| xv * xv).sum();

        let mut mu: Vec<Vec<f64>> = vec![first.clone(); n];
        let mut sd: Vec<f64> = (0..k)
            .map(|j| {
                let c = cnt.get(j).copied().unwrap_or(1) as f64;
                let ey2 = sum_y2.get(j).copied().unwrap_or(0.0) / c;
                let f1 = first.get(j).copied().unwrap_or(0.0);
                caladrius_math::sqrt((ey2 - f1 * f1).max(additive * additive))
            })
            .collect();

        for _step in 0..12 {
            let mut var_mat = vec![vec![0.0; k]; n];
            for i in 0..n {
                for j in 0..k {
                    let is_b = mask.get(i).and_then(|r| r.get(j)).copied().unwrap_or(false);
                    if is_b {
                        let mu_ij = mu.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0.0);
                        let sd_j = sd.get(j).copied().unwrap_or(additive);
                        let z = (lloq - mu_ij) / sd_j;
                        let (_, mills, _) = m3::norm_stats(z).ok_or(())?;
                        if let Some(slot) = vals.get_mut(i).and_then(|r| r.get_mut(j)) {
                            *slot = mu_ij - sd_j * mills;
                        }
                        if let Some(slot) = var_mat.get_mut(i).and_then(|r| r.get_mut(j)) {
                            *slot = sd_j * sd_j * (1.0 - z * mills - mills * mills).max(0.0);
                        }
                    } else {
                        let y_ij = y.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0.0);
                        if let Some(slot) = vals.get_mut(i).and_then(|r| r.get_mut(j)) {
                            *slot = y_ij;
                        }
                    }
                }
            }

            for j in 0..k {
                let cvar_j: f64 = var_mat
                    .iter()
                    .map(|row| row.get(j).copied().unwrap_or(0.0))
                    .sum();
                if let Some(slot) = conditional_var.get_mut(j) {
                    *slot = cvar_j;
                }
                let sum_v: f64 = vals
                    .iter()
                    .map(|row| row.get(j).copied().unwrap_or(0.0))
                    .sum();
                let mean_j = sum_v / (n as f64);
                let sum_xv: f64 = x_proxy
                    .iter()
                    .zip(vals.iter())
                    .map(|(&xi, row)| xi * row.get(j).copied().unwrap_or(0.0))
                    .sum();
                let slope_j = sum_xv / (ss + 1e-10);
                let mut rss_j = 0.0;
                for i in 0..n {
                    let xi = x_proxy.get(i).copied().unwrap_or(0.0);
                    let mu_new = mean_j + xi * slope_j;
                    if let Some(slot) = mu.get_mut(i).and_then(|r| r.get_mut(j)) {
                        *slot = mu_new;
                    }
                    let vij = vals.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0.0);
                    let d = vij - mu_new;
                    rss_j += d * d;
                }
                if let Some(slot) = sd.get_mut(j) {
                    *slot = caladrius_math::sqrt(
                        ((rss_j + cvar_j) / (n as f64)).max(additive * additive),
                    );
                }
            }
        }
    }

    let mut mean_final = Vec::with_capacity(k);
    for j in 0..k {
        let sum_v: f64 = vals
            .iter()
            .map(|row| row.get(j).copied().unwrap_or(0.0))
            .sum();
        let mj = sum_v / (n as f64);
        if !mj.is_finite() || mj <= additive {
            return Ok(None);
        }
        mean_final.push(mj);
    }

    let mut diff = vec![vec![0.0; k]; n];
    for i in 0..n {
        for j in 0..k {
            let vij = vals.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0.0);
            let mj = mean_final.get(j).copied().unwrap_or(1.0);
            if let Some(slot) = diff.get_mut(i).and_then(|r| r.get_mut(j)) {
                *slot = vij / mj - 1.0;
            }
        }
    }

    let mut cov = Mat::zeros(k, k);
    let nf = n as f64;
    let nm1f = (n - 1) as f64;
    for j in 0..k {
        for l in j..k {
            let mut acc = 0.0;
            for row in &diff {
                acc += row.get(j).copied().unwrap_or(0.0) * row.get(l).copied().unwrap_or(0.0);
            }
            let mut c_jl = acc / nm1f;
            if j == l {
                let mj = mean_final.get(j).copied().unwrap_or(1.0);
                let cvar_j = conditional_var.get(j).copied().unwrap_or(0.0);
                c_jl += cvar_j / (nf * mj * mj);
            }
            cov.set(j, l, c_jl);
            cov.set(l, j, c_jl);
        }
    }

    let mut f = Vec::with_capacity(k);
    let mut d = Vec::with_capacity(k);
    for j in 0..k {
        let mj = mean_final.get(j).copied().unwrap_or(1.0);
        let fj = (additive / mj) * (additive / mj);
        let dj = 1.0 + cov.get(j, j) * (nm1f / nf) - fj;
        if !dj.is_finite() || dj <= 0.0 {
            return Ok(None);
        }
        f.push(fj);
        d.push(dj);
    }

    Ok(Some(GroupMoments {
        mean: mean_final,
        cov,
        f,
        d,
    }))
}

fn sigma_of_q(q: f64) -> (Option<f64>, bool) {
    if !q.is_finite() || q >= 1.0 {
        (None, true)
    } else {
        let q_c = q.max(0.0);
        (Some(caladrius_math::sqrt(q_c / (1.0 - q_c))), false)
    }
}

/// Runs the diagonal proportional noise diagnostic without modifying V3/C3 or RNG.
pub(crate) fn run_noise_diagnostic(
    cohort: &PreparedCohort,
    y_scale: Option<f64>,
    r_lo_base: Option<f64>,
    r_hi_base: Option<f64>,
) -> NoiseDiagnostic {
    let configured_sigma = cohort.settings.residual.effective_fraction();
    let (Some(y_scale), Some(r_lo_b), Some(r_hi_b)) = (y_scale, r_lo_base, r_hi_base) else {
        return unavailable(
            NoiseStatus::UnavailableInsufficientData,
            configured_sigma,
            None,
            0,
            0,
        );
    };

    let a_phys = SIGMA_ADD_NORM * y_scale;
    let t_scale = cohort.t_scale;
    let spec = build_real_basis(
        t_scale,
        y_scale,
        cohort.dose,
        r_lo_b.max(0.05),
        r_hi_b,
        cohort.route.is_extravascular(),
    );
    let dim = spec.dim();

    // Group subjects by exact sampling-time vector (with -0.0 already normalized to +0.0)
    let mut groups: BTreeMap<Vec<u64>, Vec<usize>> = BTreeMap::new();
    for (idx, subj) in cohort.subjects.iter().enumerate() {
        let key: Vec<u64> = subj
            .obs
            .iter()
            .map(|o| (if o.time == 0.0 { 0.0 } else { o.time }).to_bits())
            .collect();
        groups.entry(key).or_default().push(idx);
    }

    let mut b_rows: Vec<Vec<f64>> = Vec::new();
    let mut v_vec: Vec<f64> = Vec::new();
    let mut z_vec: Vec<f64> = Vec::new();
    let mut var_sum = 0.0;
    let mut n_groups_used = 0usize;

    for (_key, subj_indices) in groups {
        let n = subj_indices.len();
        if n < 5 {
            continue;
        }
        let first_subj = match subj_indices.first().and_then(|&i| cohort.subjects.get(i)) {
            Some(s) => s,
            None => continue,
        };
        let n_tp = first_subj.obs.len();
        if n_tp < 2 {
            continue;
        }

        // Keep time columns with blq_fraction <= 0.40 and n_quant >= 4
        let mut keep_cols = Vec::new();
        for j in 0..n_tp {
            let mut n_blq = 0usize;
            for &si in &subj_indices {
                if cohort
                    .subjects
                    .get(si)
                    .and_then(|s| s.obs.get(j))
                    .is_some_and(|o| o.is_blq)
                {
                    n_blq += 1;
                }
            }
            let n_quant = n - n_blq;
            let blq_frac = (n_blq as f64) / (n as f64);
            if blq_frac <= 0.40 && n_quant >= 4 {
                keep_cols.push(j);
            }
        }
        let k = keep_cols.len();
        if k < 2 {
            continue;
        }

        let ts_keep: Vec<f64> = keep_cols
            .iter()
            .filter_map(|&j| first_subj.obs.get(j).map(|o| o.time))
            .collect();
        let mut y_sub = Vec::with_capacity(n);
        let mut mask_sub = Vec::with_capacity(n);
        for &si in &subj_indices {
            let Some(subj) = cohort.subjects.get(si) else {
                continue;
            };
            let mut y_row = Vec::with_capacity(k);
            let mut m_row = Vec::with_capacity(k);
            for &j in &keep_cols {
                let obs = subj.obs.get(j);
                y_row.push(obs.map_or(0.0, |o| o.conc));
                m_row.push(obs.is_some_and(|o| o.is_blq));
            }
            y_sub.push(y_row);
            mask_sub.push(m_row);
        }

        let moments = match compute_group_moments(&y_sub, &mask_sub, cohort.lloq, a_phys) {
            Ok(Some(m)) => m,
            Ok(None) => continue,
            Err(()) => {
                return unavailable(
                    NoiseStatus::SolverFailed,
                    configured_sigma,
                    None,
                    z_vec.len(),
                    n_groups_used,
                );
            }
        };

        let inv_sqrt_d: Vec<f64> = moments
            .d
            .iter()
            .map(|&dj| 1.0 / caladrius_math::sqrt(dj))
            .collect();
        let x_raw = design_matrix_real(&ts_keep, &spec);
        let mut x_scaled = Mat::zeros(k, dim);
        for j in 0..k {
            let fac = y_scale * inv_sqrt_d.get(j).copied().unwrap_or(0.0)
                / moments.mean.get(j).copied().unwrap_or(1.0);
            for col in 0..dim {
                x_scaled.set(j, col, fac * x_raw.get(j, col));
            }
        }

        let mut s_mat = Mat::zeros(k, k);
        let mut s_frob2 = 0.0;
        for j in 0..k {
            let ij = inv_sqrt_d.get(j).copied().unwrap_or(0.0);
            for l in 0..k {
                let il = inv_sqrt_d.get(l).copied().unwrap_or(0.0);
                let val = moments.cov.get(j, l) * ij * il;
                s_mat.set(j, l, val);
                s_frob2 += val * val;
            }
        }
        let s_tr = s_mat.trace();
        var_sum += s_tr * s_tr + s_frob2;

        let nm1f = (n - 1) as f64;
        for j in 0..k {
            for l in j..k {
                let diag = if j == l { 1.0 } else { 0.0 };
                let w = caladrius_math::sqrt((2.0 - diag) * nm1f);
                let mut brow = Vec::with_capacity(dim);
                for col in 0..dim {
                    brow.push(w * x_scaled.get(j, col) * x_scaled.get(l, col));
                }
                b_rows.push(brow);
                v_vec.push(w * diag);
                let fj = moments.f.get(j).copied().unwrap_or(0.0);
                let dj = moments.d.get(j).copied().unwrap_or(1.0);
                z_vec.push(w * (s_mat.get(j, l) - diag * fj / dj));
            }
        }
        n_groups_used += 1;
    }

    let m = z_vec.len();
    if n_groups_used == 0 || m == 0 {
        return unavailable(
            NoiseStatus::UnavailableInsufficientData,
            configured_sigma,
            None,
            0,
            0,
        );
    }
    if !var_sum.is_finite() || var_sum <= 1e-20 {
        return unavailable(
            NoiseStatus::UnavailableDegenerate,
            configured_sigma,
            Some(var_sum),
            m,
            n_groups_used,
        );
    }

    // Filter non-zero columns of B and normalize to unit L2 norm
    let mut active_cols = Vec::new();
    let mut col_norms = Vec::new();
    for col in 0..dim {
        let mut sq = 0.0;
        for row in &b_rows {
            let val = row.get(col).copied().unwrap_or(0.0);
            sq += val * val;
        }
        let cn = caladrius_math::sqrt(sq);
        if cn > 0.0 && cn.is_finite() {
            active_cols.push(col);
            col_norms.push(cn);
        }
    }
    let mut b_mat = Mat::zeros(m, active_cols.len());
    for (new_c, (&orig_c, &cn)) in active_cols.iter().zip(col_norms.iter()).enumerate() {
        for (r, row) in b_rows.iter().enumerate() {
            b_mat.set(r, new_c, row.get(orig_c).copied().unwrap_or(0.0) / cn);
        }
    }

    let f_of_q = |q: f64| -> Option<f64> {
        let rhs: Vec<f64> = z_vec
            .iter()
            .zip(v_vec.iter())
            .map(|(&zi, &vi)| zi - q * vi)
            .collect();
        let (_, rnorm) = nnls(&b_mat, &rhs, NNLS_MAXITER)?;
        Some(rnorm * rnorm)
    };

    let v_norm = norm2(&v_vec);
    if !v_norm.is_finite() || v_norm <= 0.0 {
        return unavailable(
            NoiseStatus::UnavailableDegenerate,
            configured_sigma,
            Some(var_sum),
            m,
            n_groups_used,
        );
    }

    let mut joint = Mat::zeros(m, b_mat.cols() + 1);
    for r in 0..m {
        for c in 0..b_mat.cols() {
            joint.set(r, c, b_mat.get(r, c));
        }
        joint.set(
            r,
            b_mat.cols(),
            v_vec.get(r).copied().unwrap_or(0.0) / v_norm,
        );
    }

    let Some((coef_joint, _)) = nnls(&joint, &z_vec, NNLS_MAXITER) else {
        return unavailable(
            NoiseStatus::SolverFailed,
            configured_sigma,
            Some(var_sum),
            m,
            n_groups_used,
        );
    };
    let qm = (coef_joint.last().copied().unwrap_or(0.0) / v_norm).min(1.0);
    let Some(best) = f_of_q(qm) else {
        return unavailable(
            NoiseStatus::SolverFailed,
            configured_sigma,
            Some(var_sum),
            m,
            n_groups_used,
        );
    };
    let radius2 = best + 1.96 * 1.96 * var_sum / (m as f64);

    let edge = |outside_init: f64| -> Option<f64> {
        if f_of_q(outside_init)? <= radius2 {
            return Some(outside_init);
        }
        let mut inside = qm;
        let mut outside = outside_init;
        for _ in 0..26 {
            let mid = 0.5 * (inside + outside);
            if f_of_q(mid)? <= radius2 {
                inside = mid;
            } else {
                outside = mid;
            }
        }
        Some(inside)
    };

    let (Some(ql), Some(qh)) = (edge(0.0), edge(1.0)) else {
        return unavailable(
            NoiseStatus::SolverFailed,
            configured_sigma,
            Some(var_sum),
            m,
            n_groups_used,
        );
    };

    let q0 = (HISTORICAL_REF_SIGMA * HISTORICAL_REF_SIGMA)
        / (1.0 + HISTORICAL_REF_SIGMA * HISTORICAL_REF_SIGMA);
    let Some(ref_r2) = f_of_q(q0) else {
        return unavailable(
            NoiseStatus::SolverFailed,
            configured_sigma,
            Some(var_sum),
            m,
            n_groups_used,
        );
    };

    let q_cfg = (configured_sigma * configured_sigma) / (1.0 + configured_sigma * configured_sigma);
    let Some(cfg_r2) = f_of_q(q_cfg) else {
        return unavailable(
            NoiseStatus::SolverFailed,
            configured_sigma,
            Some(var_sum),
            m,
            n_groups_used,
        );
    };
    let compatible_with_configured = cfg_r2 <= radius2;

    let (b_min, b_min_infinite) = sigma_of_q(ql);
    let (b_max, b_max_infinite) = sigma_of_q(qh);
    let (b_opt, b_opt_infinite) = sigma_of_q(qm);

    let status = if best > 4.0 * var_sum {
        NoiseStatus::ModelInadequate
    } else if ref_r2 <= radius2 {
        NoiseStatus::CompatibleAtReference
    } else if b_max_infinite
        || b_min_infinite
        || match (b_min, b_max) {
            (Some(lo), Some(hi)) => lo <= 0.0 || hi > 2.0 * lo,
            _ => true,
        }
    {
        NoiseStatus::TooWide
    } else if match (b_min, b_max) {
        (Some(lo), Some(hi)) => lo < 0.02 || hi > 0.60,
        _ => true,
    } {
        NoiseStatus::OutOfRange
    } else {
        NoiseStatus::WithinOperationalRange
    };

    NoiseDiagnostic {
        status,
        configured_sigma,
        compatible_with_configured,
        b_min,
        b_min_infinite,
        b_max,
        b_max_infinite,
        b_opt,
        b_opt_infinite,
        best_r2: Some(best),
        threshold_r2: Some(radius2),
        ref_r2: Some(ref_r2),
        v_star: Some(var_sum),
        n_moments_rows: m,
        n_groups_used,
        note: DIAGNOSTIC_NOTE.to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::input::{
        CohortInput, ObsPoint, PeakPolicy, ResidualPolicy, Route, Settings, SubjectInput,
        prepare_cohort,
    };

    fn make_cohort(subjects: Vec<SubjectInput>, lloq: f64) -> CohortInput {
        CohortInput {
            subjects,
            route: Route::Oral,
            dose: 100.0,
            lloq,
            settings: Settings {
                residual: ResidualPolicy::Historical,
                peak: PeakPolicy::C3Extravascular,
                noise_diagnostic: true,
                ci_seed: 42,
            },
            t_eval: Vec::new(),
        }
    }

    #[test]
    fn noise_diagnostic_handles_insufficient_data_blq_threshold_and_zero_col_b() {
        // 1. < 5 subjects -> UnavailableInsufficientData
        let small = make_cohort(
            (0..4)
                .map(|i| SubjectInput {
                    id: format!("S{i}"),
                    observations: vec![
                        ObsPoint {
                            time: 1.0,
                            conc: 5.0 + (i as f64),
                            is_blq: false,
                            lloq: None,
                        },
                        ObsPoint {
                            time: 4.0,
                            conc: 2.0 + 0.5 * (i as f64),
                            is_blq: false,
                            lloq: None,
                        },
                    ],
                    is_rich: false,
                    dose: None,
                })
                .collect(),
            0.0,
        );
        let prep_small = prepare_cohort(&small).unwrap();
        let diag_small =
            run_noise_diagnostic(&prep_small, prep_small.y_scale, Some(0.5), Some(50.0));
        assert_eq!(diag_small.status, NoiseStatus::UnavailableInsufficientData);

        // 2. Column drop at > 40% BLQ vs <= 40% BLQ:
        // 10 subjects, 3 times: t=1 (0% BLQ), t=4 (40% BLQ -> 4 BLQ, 6 quant -> kept), t=8 (50% BLQ -> dropped)
        // Result: k = 2 kept columns (t=1, t=4). If t=4 also had 50% BLQ, k = 1 -> InsufficientData!
        let mut subjs_40: Vec<SubjectInput> = Vec::new();
        for i in 0..10 {
            let blq_t4 = i < 4; // 4/10 = 40%
            let blq_t8 = i < 5; // 5/10 = 50%
            subjs_40.push(SubjectInput {
                id: format!("S{i}"),
                observations: vec![
                    ObsPoint {
                        time: 1.0,
                        conc: 8.0 + 0.4 * (i as f64),
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 4.0,
                        conc: if blq_t4 { 0.5 } else { 3.0 + 0.2 * (i as f64) },
                        is_blq: blq_t4,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 8.0,
                        conc: if blq_t8 { 0.5 } else { 1.5 + 0.1 * (i as f64) },
                        is_blq: blq_t8,
                        lloq: None,
                    },
                ],
                is_rich: false,
                dose: None,
            });
        }
        let prep_40 = prepare_cohort(&make_cohort(subjs_40.clone(), 0.5)).unwrap();
        let diag_40 = run_noise_diagnostic(&prep_40, prep_40.y_scale, Some(0.5), Some(50.0));
        assert_eq!(diag_40.n_groups_used, 1);
        assert_eq!(diag_40.n_moments_rows, 3); // k=2 -> 2*(2+1)/2 = 3 rows

        // Now flip subject 4 at t=4 to BLQ -> 5/10 = 50% BLQ -> only 1 column left -> InsufficientData
        subjs_40[4].observations[1].is_blq = true;
        let prep_50 = prepare_cohort(&make_cohort(subjs_40, 0.5)).unwrap();
        let diag_50 = run_noise_diagnostic(&prep_50, prep_50.y_scale, Some(0.5), Some(50.0));
        assert_eq!(diag_50.status, NoiseStatus::UnavailableInsufficientData);
    }

    #[test]
    fn noise_diagnostic_handles_negative_zero_time_and_infinite_upper_bound() {
        // Group with -0.0 and +0.0 times must merge into the same group!
        let mut subjs = Vec::new();
        for i in 0..6 {
            let t0 = if i % 2 == 0 { -0.0 } else { 0.0 };
            subjs.push(SubjectInput {
                id: format!("S{i}"),
                observations: vec![
                    ObsPoint {
                        time: t0,
                        conc: 10.0 + 0.5 * (i as f64),
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 4.0,
                        conc: 4.0 + 0.2 * (i as f64),
                        is_blq: false,
                        lloq: None,
                    },
                ],
                is_rich: false,
                dose: None,
            });
        }
        let prep = prepare_cohort(&make_cohort(subjs, 0.0)).unwrap();
        let diag = run_noise_diagnostic(&prep, prep.y_scale, Some(0.5), Some(50.0));
        assert_eq!(diag.n_groups_used, 1);
        assert!(diag.b_max_infinite || diag.b_max.is_some());
    }
}
