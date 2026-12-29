//! V3 reference Laplace-EM engine (`piste15_sse_robustness::fit_popnca_p15` + `moteur::new`).

use core::f64::consts::LN_2;

use crate::basis::{
    RealBasisSpec, build_real_basis, design_matrix_real, estimate_rate_bounds, eval_c_0_plus_real,
    moment_vectors_real, proj_real_cone,
};
use crate::input::{CleanObs, PopNcaError, PreparedCohort};
use crate::linalg::{
    Mat, argmax_first, cholesky, dot, forward_subst, invert_sym, jacobi_eigh, linspace, mean,
    median_sorted, solve_sym_mat, std_ddof1, student_t_quantile, student_t_quantile_975,
};
use crate::m3;
use crate::rng::Rng;
use crate::solver::{
    LAM_FIXED, N_CI_DRAWS, POPNCA_N_EM, SIGMA_ADD_NORM, SIGMA_PROP_HIST, admm_quadratic,
    newton_admm_m3,
};
use crate::{CurvePoint, Interval, Peak};

/// Controls how CI Monte Carlo perturbations are supplied (for production RNG vs parity tests).
#[derive(Debug, Clone, Copy)]
pub(crate) enum CiDrawSource<'a> {
    /// Production deterministic `SplitMix64` + Box–Muller seeded by `ci_seed`.
    Seed(u64),
    /// Standard normal draws `(N, 48, dim)` multiplied by Rust's `R_i = Q diag(sqrt(max(eta, 1e-10)))`.
    NormalEps(&'a [Vec<Vec<f64>>]),
    /// Pre-multiplied perturbations `R_i * eps_{ir}` `(N, 48, dim)` for exact CI formula verification.
    Perturbations(&'a [Vec<Vec<f64>>]),
}

/// Internal V3 state preserved for decoupled C3 and diagnostic computation without mutating V3.
#[derive(Debug, Clone)]
pub(crate) struct V3Internal {
    pub(crate) y_scale: f64,
    pub(crate) t_scale: f64,
    pub(crate) r_lo_base: f64,
    pub(crate) r_hi_base: f64,
    pub(crate) spec: RealBasisSpec,
    pub(crate) sig_p: f64,
    pub(crate) prec_ref: f64,
    pub(crate) w_cap: f64,
    pub(crate) l_n: f64,
    pub(crate) sb_val: f64,
    pub(crate) cf: f64,
    pub(crate) has_blq_any: bool,
    pub(crate) rich_idx: Vec<usize>,
    pub(crate) auc_inf: Vec<f64>,
    pub(crate) auc_last: Vec<f64>,
    pub(crate) auc_inf_ci95: Vec<Interval>,
    pub(crate) t_half: Vec<f64>,
    pub(crate) t_half_ci95: Vec<Interval>,
    pub(crate) t_half_fallback: Vec<bool>,
    pub(crate) part_info: Vec<f64>,
    pub(crate) d_mahal2: Vec<f64>,
    pub(crate) pwres_max: Vec<f64>,
    pub(crate) peak_v3: Vec<Peak>,
    pub(crate) preds_eval: Vec<Vec<CurvePoint>>,
    pub(crate) d_eff: f64,
    pub(crate) ci_pop_auc_inf: Interval,
    pub(crate) auc_inf_mean: f64,
    pub(crate) ci_pop_auc_last: Interval,
    pub(crate) auc_last_mean: f64,
    pub(crate) q_mult_975: f64,
    pub(crate) bonferroni_width_mult: f64,
}

/// Evaluates `C_hat(t)` on a uniform grid `[0, t_hi]` of `n_grid` points for one subject `v`.
pub(crate) fn eval_peak_on_grid(
    v: &[f64],
    x_grid: &Mat,
    t_grid: &[f64],
    y_scale: f64,
) -> (f64, f64) {
    let mut best_idx = 0usize;
    let mut best_val = f64::NEG_INFINITY;
    for (g, &t) in t_grid.iter().enumerate() {
        let mut pred = 0.0;
        for (j, &vj) in v.iter().enumerate() {
            pred += vj * x_grid.get(g, j);
        }
        let c = (pred * y_scale).max(0.0);
        if g == 0 || c > best_val {
            best_val = c;
            best_idx = g;
        }
        let _ = t;
    }
    let cmax = best_val.max(1e-12);
    let tmax = t_grid.get(best_idx).copied().unwrap_or(0.0);
    (cmax, tmax)
}

/// Computes `t_half` from an 81-point grid `c_grid_i` using the exact `[s, e]` window rule.
pub(crate) fn compute_thalf_from_grid(
    t_grid: &[f64],
    c_grid_i: &[f64],
    cmax_81: f64,
    tm_i: f64,
    tl_i: f64,
    t_scale: f64,
    r_min_u: f64,
) -> (f64, bool) {
    let t_we = if tm_i >= 0.90 * tl_i {
        tl_i.max(tm_i + 0.25 * t_scale)
    } else {
        tl_i
    };
    let mut t_wl = (tm_i + 0.5 * (t_we - tm_i).max(0.0)).max(0.65 * t_we);
    if t_we <= t_wl + 1e-6 {
        t_wl = tm_i.max(0.5 * t_we);
    }

    let mut idx_w: Vec<usize> = t_grid
        .iter()
        .enumerate()
        .filter_map(|(idx, &t)| (t >= t_wl && t <= t_we).then_some(idx))
        .collect();
    if idx_w.len() < 3 {
        let start = t_grid.len().saturating_sub(10);
        idx_w = (start..t_grid.len()).collect();
    }

    let thresh = (1e-6 * cmax_81).max(1e-12);
    let mut tt = Vec::new();
    let mut ly = Vec::new();
    for &idx in &idx_w {
        if let (Some(&t), Some(&c)) = (t_grid.get(idx), c_grid_i.get(idx)) {
            if c > thresh {
                tt.push(t);
                ly.push(caladrius_math::log(c));
            }
        }
    }

    let lam_floor = (r_min_u / t_scale).max(1e-6);
    let mut fallback = false;
    let slope = if tt.len() >= 3 {
        let mean_t = mean(&tt);
        let mean_ly = mean(&ly);
        let mut den = 0.0;
        let mut num = 0.0;
        for (&t, &y) in tt.iter().zip(ly.iter()) {
            let dt = t - mean_t;
            den += dt * dt;
            num += dt * (y - mean_ly);
        }
        if den > 1e-12 {
            let sl_c = -num / den;
            if sl_c.is_finite() && sl_c > 1e-9 {
                sl_c
            } else {
                fallback = true;
                lam_floor
            }
        } else {
            fallback = true;
            lam_floor
        }
    } else {
        fallback = true;
        lam_floor
    };

    (LN_2 / slope.max(1e-9), fallback)
}

/// Computes `se_log_thalf` across `N_CI_DRAWS` curves evaluated on the 41-point grid `t_gc`.
pub(crate) fn compute_se_log_thalf(
    t_gc: &[f64],
    c_draws_i: &[Vec<f64>],
    t_hi: f64,
    tm_i: f64,
    r_min_u: f64,
    t_scale: f64,
) -> f64 {
    let cutoff = (0.60 * t_hi).max(tm_i);
    let mut idx_t: Vec<usize> = t_gc
        .iter()
        .enumerate()
        .filter_map(|(idx, &t)| (t >= cutoff).then_some(idx))
        .collect();
    if idx_t.len() < 4 {
        let start = t_gc.len().saturating_sub(10);
        idx_t = (start..t_gc.len()).collect();
    }
    let tt: Vec<f64> = idx_t
        .iter()
        .filter_map(|&idx| t_gc.get(idx).copied())
        .collect();
    let mean_t = mean(&tt);
    let dt: Vec<f64> = tt.iter().map(|&t| t - mean_t).collect();
    let den = dot(&dt, &dt).max(1e-12);
    let lam_fl_ci = 0.25 * r_min_u / t_scale;

    let mut log_th = Vec::with_capacity(c_draws_i.len());
    for draw_c in c_draws_i {
        let ly: Vec<f64> = idx_t
            .iter()
            .map(|&idx| caladrius_math::log(draw_c.get(idx).copied().unwrap_or(1e-12)))
            .collect();
        let mean_ly = mean(&ly);
        let mut num = 0.0;
        for (&dti, &lyi) in dt.iter().zip(ly.iter()) {
            num += dti * (lyi - mean_ly);
        }
        let sl_d = -num / den;
        let th_d = LN_2 / sl_d.max(lam_fl_ci);
        log_th.push(caladrius_math::log(th_d));
    }
    std_ddof1(&log_th).clamp(1e-4, 2.0)
}

/// Computes `X_s` rows for a single subject's observations given precomputed unique-time lookup.
pub(crate) fn build_subject_obs_blq_matrices(
    obs: &[CleanObs],
    design_for_time: impl Fn(f64) -> Vec<f64>,
    dim: usize,
) -> (Vec<Vec<f64>>, Vec<f64>, Vec<Vec<f64>>) {
    let mut x_obs = Vec::new();
    let mut y_obs = Vec::new();
    let mut x_blq = Vec::new();
    for o in obs {
        let row = design_for_time(o.time);
        debug_assert_eq!(row.len(), dim);
        if o.is_blq {
            x_blq.push(row);
        } else {
            x_obs.push(row);
            y_obs.push(o.conc);
        }
    }
    (x_obs, y_obs, x_blq)
}

pub(crate) fn rows_to_mat(rows: &[Vec<f64>], cols: usize) -> Mat {
    let mut m = Mat::zeros(rows.len(), cols);
    for (r, row) in rows.iter().enumerate() {
        for (c, &val) in row.iter().enumerate().take(cols) {
            m.set(r, c, val);
        }
    }
    m
}

/// Executes V3 Laplace-EM (`fit_popnca_p15` + `moteur::new`) on a valid `PreparedCohort`
/// having positive quantified observations (`y_scale` is `Some`).
pub(crate) fn fit_v3(
    cohort: &PreparedCohort,
    y_scale: f64,
    ci_source: CiDrawSource<'_>,
) -> Result<V3Internal, PopNcaError> {
    let n_subj = cohort.subjects.len();
    let t_scale = cohort.t_scale;
    let d_ref = cohort.dose;
    let include_bateman = cohort.route.is_extravascular();

    let (r_lo_base, r_hi_base) = estimate_rate_bounds(cohort, y_scale);
    let r_lo = r_lo_base.max(0.05);
    let spec = build_real_basis(t_scale, y_scale, d_ref, r_lo, r_hi_base, include_bateman);
    let dim = spec.dim();

    let sig_a_n = SIGMA_ADD_NORM;
    let sig_p = cohort.settings.residual.effective_fraction();
    // Historical P_* ALWAYS uses SIGMA_PROP_HIST = 0.08 (moteur.py::new parity)
    let prec_ref = 1.0 / (SIGMA_PROP_HIST * SIGMA_PROP_HIST + sig_a_n * sig_a_n).max(1e-6);
    let w_cap = 50.0 * prec_ref;
    let l_n = cohort.lloq / y_scale;
    let sb_val =
        caladrius_math::sqrt(sig_a_n * sig_a_n + (sig_p * l_n.max(1e-6)) * (sig_p * l_n.max(1e-6)))
            .max(1e-6);
    let inv_sb = 1.0 / sb_val;

    // Precompute per-subject design rows & normalized observations
    let mut subj_x_obs: Vec<Mat> = Vec::with_capacity(n_subj);
    let mut subj_x_obs_rows: Vec<Vec<Vec<f64>>> = Vec::with_capacity(n_subj);
    let mut subj_y_obs: Vec<Vec<f64>> = Vec::with_capacity(n_subj);
    let mut subj_var_obs: Vec<Vec<f64>> = Vec::with_capacity(n_subj);
    let mut subj_w_obs: Vec<Vec<f64>> = Vec::with_capacity(n_subj);
    let mut subj_x_blq_rows: Vec<Vec<Vec<f64>>> = Vec::with_capacity(n_subj);

    let has_blq_any = cohort
        .subjects
        .iter()
        .any(|s| s.obs.iter().any(|o| o.is_blq));
    let cf = (if has_blq_any { l_n } else { 0.0 }).max(0.05);

    for subj in &cohort.subjects {
        let (xo_rows, yo_phys, xb_rows) = build_subject_obs_blq_matrices(
            &subj.obs,
            |t| crate::basis::design_row_real(t, &spec),
            dim,
        );
        let yo: Vec<f64> = yo_phys.iter().map(|&y| y / y_scale).collect();
        let var_obs: Vec<f64> = yo
            .iter()
            .map(|&y| {
                let yc = y.max(cf);
                (sig_a_n * sig_a_n + (sig_p * yc) * (sig_p * yc)).max(1e-8)
            })
            .collect();
        let w_obs: Vec<f64> = var_obs.iter().map(|&v| (1.0 / v).min(w_cap)).collect();

        subj_x_obs.push(rows_to_mat(&xo_rows, dim));
        subj_x_obs_rows.push(xo_rows);
        subj_y_obs.push(yo);
        subj_var_obs.push(var_obs);
        subj_w_obs.push(w_obs);
        subj_x_blq_rows.push(xb_rows);
    }

    // Flatten pooled rows for initialization
    let mut pooled_x_obs_rows = Vec::new();
    let mut pooled_y_obs = Vec::new();
    let mut pooled_w_obs = Vec::new();
    let mut pooled_x_blq_rows = Vec::new();
    for i in 0..n_subj {
        if let Some(rows) = subj_x_obs_rows.get(i) {
            pooled_x_obs_rows.extend(rows.iter().cloned());
        }
        if let Some(ys) = subj_y_obs.get(i) {
            pooled_y_obs.extend(ys.iter().copied());
        }
        if let Some(ws) = subj_w_obs.get(i) {
            pooled_w_obs.extend(ws.iter().copied());
        }
        if let Some(brows) = subj_x_blq_rows.get(i) {
            pooled_x_blq_rows.extend(brows.iter().cloned());
        }
    }
    let pooled_x_obs = rows_to_mat(&pooled_x_obs_rows, dim);
    let pooled_x_blq_refs: Vec<&[f64]> = pooled_x_blq_rows.iter().map(Vec::as_slice).collect();

    let mv_full = moment_vectors_real(&spec, 1.0);
    let h0 = &mv_full.h0;
    let l2_base = LAM_FIXED * prec_ref;
    let lin_pen: Vec<f64> = mv_full
        .vec_tr
        .iter()
        .zip(mv_full.h_tail.iter())
        .map(|(&vt, &ht)| (0.25 * l2_base) * vt + (0.50 * l2_base) * ht)
        .collect();

    // Pooled initialization
    let mut g_pool = pooled_x_obs.transpose_mul_diag_self(&pooled_w_obs);
    let mu_init = l2_base.max(0.05 * prec_ref);
    for d in 0..dim {
        g_pool.add_at(d, d, mu_init);
    }
    g_pool.symmetrize();
    let xw_y_pool = pooled_x_obs.transpose_mul_weighted_vec(&pooled_w_obs, &pooled_y_obs);
    let b_pool: Vec<f64> = xw_y_pool
        .iter()
        .zip(lin_pen.iter())
        .map(|(&xy, &lp)| xy - lp)
        .collect();
    let zero_vec = vec![0.0; dim];

    let mut v_bar = if !has_blq_any {
        admm_quadratic(
            &g_pool,
            &b_pool,
            &zero_vec,
            32,
            true,
            |v| proj_real_cone(v, &spec),
            "v3_pool_init",
        )?
    } else {
        newton_admm_m3(
            &g_pool,
            &b_pool,
            &pooled_x_blq_refs,
            l_n,
            inv_sb,
            &zero_vec,
            4,
            14,
            true,
            |v| proj_real_cone(v, &spec),
            "v3_pool_init_m3",
        )?
    };

    let mut omega_vec: Vec<f64> = v_bar
        .iter()
        .map(|&vb| {
            let s = 0.35 * vb.abs().max(0.05);
            (s * s).max(1e-3)
        })
        .collect();
    let mut mu_vec: Vec<f64> = omega_vec
        .iter()
        .map(|&om| (1.0 / om).clamp(0.25 * prec_ref, 40.0 * prec_ref))
        .collect();
    let mut vs: Vec<Vec<f64>> = vec![v_bar.clone(); n_subj];

    let rich_idx: Vec<usize> = {
        let r: Vec<usize> = cohort
            .subjects
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.is_rich.then_some(i))
            .collect();
        if r.is_empty() {
            (0..n_subj).collect()
        } else {
            r
        }
    };

    let mut h_inv_batch: Vec<Mat> = vec![Mat::zeros(dim, dim); n_subj];
    let mut h_ind_inv_diag: Vec<Vec<f64>> = vec![vec![0.0; dim]; n_subj];
    let mut h_marg_tot = Mat::from_diag(&vec![l2_base; dim]);
    let mut mu_tot = vec![0.0; dim];

    for em_it in 0..POPNCA_N_EM {
        mu_tot = mu_vec.iter().map(|&m| m + l2_base).collect();
        let mut g_batch = Vec::with_capacity(n_subj);
        let mut b_obs_batch = Vec::with_capacity(n_subj);

        for i in 0..n_subj {
            let xo = subj_x_obs
                .get(i)
                .ok_or_else(|| PopNcaError::SingularMatrix {
                    context: "v3_em".to_owned(),
                    message: "subject index out of bounds".to_owned(),
                })?;
            let yo = subj_y_obs.get(i).map(Vec::as_slice).unwrap_or(&[]);
            let wo = subj_w_obs.get(i).map(Vec::as_slice).unwrap_or(&[]);
            let g_i = if xo.rows() > 0 {
                xo.transpose_mul_diag_self(wo)
            } else {
                Mat::zeros(dim, dim)
            };
            let b_i = if xo.rows() > 0 {
                xo.transpose_mul_weighted_vec(wo, yo)
            } else {
                vec![0.0; dim]
            };

            let mut g_eff = g_i.clone();
            for (d, &mt) in mu_tot.iter().enumerate() {
                g_eff.add_at(d, d, mt);
            }
            g_eff.symmetrize();
            let b_eff: Vec<f64> = b_i
                .iter()
                .enumerate()
                .map(|(d, &bi)| {
                    let lp = lin_pen.get(d).copied().unwrap_or(0.0);
                    let mt = mu_tot.get(d).copied().unwrap_or(0.0);
                    let vb = v_bar.get(d).copied().unwrap_or(0.0);
                    bi - (lp - mt * vb)
                })
                .collect();

            let v_init = vs.get(i).map(Vec::as_slice).unwrap_or(&zero_vec);
            let z = if !has_blq_any {
                admm_quadratic(
                    &g_eff,
                    &b_eff,
                    v_init,
                    24,
                    true,
                    |v| proj_real_cone(v, &spec),
                    "v3_estep",
                )?
            } else {
                let xb_refs: Vec<&[f64]> = subj_x_blq_rows
                    .get(i)
                    .map(|rows| rows.iter().map(Vec::as_slice).collect())
                    .unwrap_or_default();
                newton_admm_m3(
                    &g_eff,
                    &b_eff,
                    &xb_refs,
                    l_n,
                    inv_sb,
                    v_init,
                    4,
                    14,
                    false, // NO early stop when cohort has BLQ!
                    |v| proj_real_cone(v, &spec),
                    "v3_estep_m3",
                )?
            };

            if let Some(slot) = vs.get_mut(i) {
                *slot = z;
            }
            g_batch.push(g_i);
            b_obs_batch.push(b_i);
        }

        // B. IRLS variance averaging for k < 3
        if em_it < 3 {
            for i in 0..n_subj {
                let Some(xo) = subj_x_obs.get(i) else {
                    continue;
                };
                if xo.rows() == 0 {
                    continue;
                }
                let vi = vs.get(i).map(Vec::as_slice).unwrap_or(&[]);
                let c_hat = xo.mul_vec(vi);
                if let (Some(vars), Some(ws)) = (subj_var_obs.get_mut(i), subj_w_obs.get_mut(i)) {
                    for ((var_slot, w_slot), &ch) in
                        vars.iter_mut().zip(ws.iter_mut()).zip(c_hat.iter())
                    {
                        let ch_c = ch.max(0.0).max(cf);
                        let v_new = (sig_a_n * sig_a_n + (sig_p * ch_c) * (sig_p * ch_c)).max(1e-8);
                        *var_slot = 0.5 * *var_slot + 0.5 * v_new;
                        *w_slot = (1.0 / *var_slot).min(w_cap);
                    }
                }
            }
        }

        // C. Laplace Hessian H_i & A_i = H_i^{-1} (using G_{i,O}^{(k)} and re-evaluated BLQ)
        let mut blq_cache_pb: Vec<Vec<f64>> = Vec::with_capacity(n_subj);
        let mut blq_cache_imr: Vec<Vec<f64>> = Vec::with_capacity(n_subj);
        let mut blq_cache_nd2: Vec<Vec<f64>> = Vec::with_capacity(n_subj);

        for i in 0..n_subj {
            let mut h_i = g_batch
                .get(i)
                .cloned()
                .unwrap_or_else(|| Mat::zeros(dim, dim));
            for (d, &mt) in mu_tot.iter().enumerate() {
                h_i.add_at(d, d, mt);
            }
            let vi = vs.get(i).map(Vec::as_slice).unwrap_or(&[]);
            let mut pb_list = Vec::new();
            let mut imr_list = Vec::new();
            let mut nd2_list = Vec::new();

            if let Some(xb_rows) = subj_x_blq_rows.get(i) {
                for xb in xb_rows {
                    let cb = dot(xb, vi);
                    let zb = (l_n - cb) * inv_sb;
                    let (_, imr, nd2) =
                        m3::norm_stats(zb).ok_or_else(|| PopNcaError::SingularMatrix {
                            context: "v3_laplace_m3".to_owned(),
                            message: "non-finite M3 argument in Laplace Hessian".to_owned(),
                        })?;
                    let pb = nd2 * inv_sb * inv_sb;
                    for (r, &xr) in xb.iter().enumerate() {
                        if xr == 0.0 || pb == 0.0 {
                            continue;
                        }
                        for (c, &xc) in xb.iter().enumerate() {
                            h_i.add_at(r, c, pb * xr * xc);
                        }
                    }
                    pb_list.push(cb);
                    imr_list.push(imr);
                    nd2_list.push(nd2);
                }
            }
            h_i.symmetrize();
            let inv_i = invert_sym(&h_i).ok_or_else(|| PopNcaError::SingularMatrix {
                context: format!("v3_hessian_inv_subj_{i}"),
                message: format!("individual Hessian H_{i} is singular or non-finite"),
            })?;
            let diag_i: Vec<f64> = (0..dim).map(|d| inv_i.get(d, d).max(0.0)).collect();
            if let Some(slot) = h_inv_batch.get_mut(i) {
                *slot = inv_i;
            }
            if let Some(slot) = h_ind_inv_diag.get_mut(i) {
                *slot = diag_i;
            }
            blq_cache_pb.push(pb_list);
            blq_cache_imr.push(imr_list);
            blq_cache_nd2.push(nd2_list);
        }

        // D. Update omega_vec over rich_idx
        let n_rich = rich_idx.len() as f64;
        for (j, om_slot) in omega_vec.iter_mut().enumerate() {
            let vb = v_bar.get(j).copied().unwrap_or(0.0);
            let mut sum_j = 0.0;
            for &ri in &rich_idx {
                let vij = vs.get(ri).and_then(|v| v.get(j)).copied().unwrap_or(0.0);
                let aij = h_ind_inv_diag
                    .get(ri)
                    .and_then(|d| d.get(j))
                    .copied()
                    .unwrap_or(0.0);
                let diff = vij - vb;
                sum_j += diff * diff + aij;
            }
            let emp_var = sum_j / n_rich.max(1.0);
            let floor_v = (0.10 * vb.abs().max(0.01)) * (0.10 * vb.abs().max(0.01));
            *om_slot = emp_var.max(floor_v).clamp(1e-5, 4.0);
        }

        // E. M-step GLS using updated weights w^new + active BLQ pseudo-observations
        let mut h_marg = Mat::from_diag(&vec![l2_base; dim]);
        let mut b_marg: Vec<f64> = lin_pen.iter().map(|&lp| -lp).collect();

        for i in 0..n_subj {
            let mut xa_rows: Vec<Vec<f64>> = Vec::new();
            let mut ya_vec: Vec<f64> = Vec::new();
            let mut vd_vec: Vec<f64> = Vec::new();

            if let (Some(xo), Some(yo), Some(wo)) =
                (subj_x_obs_rows.get(i), subj_y_obs.get(i), subj_w_obs.get(i))
            {
                for ((row, &y), &w) in xo.iter().zip(yo.iter()).zip(wo.iter()) {
                    xa_rows.push(row.clone());
                    ya_vec.push(y);
                    vd_vec.push(1.0 / w.max(1e-12));
                }
            }
            if let (Some(xb), Some(cbs), Some(imrs), Some(nd2s)) = (
                subj_x_blq_rows.get(i),
                blq_cache_pb.get(i),
                blq_cache_imr.get(i),
                blq_cache_nd2.get(i),
            ) {
                for (((row, &cb), &imr), &nd2) in
                    xb.iter().zip(cbs.iter()).zip(imrs.iter()).zip(nd2s.iter())
                {
                    if nd2 > 1e-8 {
                        let pb_a = nd2 * inv_sb * inv_sb;
                        let yt = cb - sb_val * (imr / nd2);
                        xa_rows.push(row.clone());
                        ya_vec.push(yt);
                        vd_vec.push(1.0 / pb_a.max(1e-12));
                    }
                }
            }

            if xa_rows.is_empty() {
                continue;
            }
            let xa = rows_to_mat(&xa_rows, dim);
            let mut vi_mat = xa.mul_diag_transpose(&omega_vec);
            for (r, &vd) in vd_vec.iter().enumerate() {
                vi_mat.add_at(r, r, vd);
            }
            vi_mat.symmetrize();
            let sol_x = solve_sym_mat(&vi_mat, &xa).ok_or_else(|| PopNcaError::SingularMatrix {
                context: format!("v3_mstep_vi_subj_{i}"),
                message: format!("M-step marginal covariance V_{i}^* is singular"),
            })?;
            let xt_sol = xa.transpose_mul_mat(&sol_x);
            for r in 0..dim {
                for c in 0..dim {
                    h_marg.add_at(r, c, xt_sol.get(r, c));
                }
            }
            let sol_t_y = sol_x.mul_transpose_vec(&ya_vec);
            for (r, &val) in sol_t_y.iter().enumerate() {
                if let Some(slot) = b_marg.get_mut(r) {
                    *slot += val;
                }
            }
        }
        h_marg.symmetrize();
        h_marg_tot = h_marg;

        v_bar = admm_quadratic(
            &h_marg_tot,
            &b_marg,
            &v_bar,
            36,
            true,
            |v| proj_real_cone(v, &spec),
            "v3_mstep",
        )?;
        mu_vec = omega_vec
            .iter()
            .map(|&om| (1.0 / om).clamp(0.25 * prec_ref, 40.0 * prec_ref))
            .collect();
    }

    let cov_pop = invert_sym(&h_marg_tot).ok_or_else(|| PopNcaError::SingularMatrix {
        context: "v3_cov_pop".to_owned(),
        message: "population precision matrix G_pop is singular".to_owned(),
    })?;

    // Part_info
    let var_prior_norm: f64 = h0
        .iter()
        .zip(mu_tot.iter())
        .map(|(&hj, &mj)| (hj * hj) / mj)
        .sum::<f64>()
        .max(1e-18);
    let mut part_info = Vec::with_capacity(n_subj);
    for a_i in &h_inv_batch {
        let a_h0 = a_i.mul_vec(h0);
        let var_post = dot(h0, &a_h0).max(0.0);
        part_info.push(1.0 - var_post / var_prior_norm);
    }

    // Mahalanobis distance & d_eff
    let mut d_mahal2 = Vec::with_capacity(n_subj);
    for vi in &vs {
        let d2: f64 = vi
            .iter()
            .zip(v_bar.iter().zip(omega_vec.iter()))
            .map(|(&vij, (&vbj, &omj))| {
                let d = vij - vbj;
                (d * d) / omj.max(1e-8)
            })
            .sum();
        d_mahal2.push(d2);
    }

    let mut d_eff = 0.0;
    for (j, &omj) in omega_vec.iter().enumerate() {
        let mut diag_vals: Vec<f64> = rich_idx
            .iter()
            .filter_map(|&ri| h_ind_inv_diag.get(ri).and_then(|d| d.get(j)).copied())
            .collect();
        diag_vals.sort_by(f64::total_cmp);
        let med_hinv = median_sorted(&diag_vals).unwrap_or(0.0);
        d_eff += omj / (omj + med_hinv);
    }

    // PWRES max
    let mut pwres_max = Vec::with_capacity(n_subj);
    for i in 0..n_subj {
        let Some(xo) = subj_x_obs.get(i) else {
            pwres_max.push(0.0);
            continue;
        };
        if xo.rows() == 0 {
            pwres_max.push(0.0);
            continue;
        }
        let yo = subj_y_obs.get(i).map(Vec::as_slice).unwrap_or(&[]);
        let pred_i = xo.mul_vec(&v_bar);
        let mut vi = xo.mul_diag_transpose(&omega_vec);
        for (k, &pk) in pred_i.iter().enumerate() {
            let pk_c = pk.max(cf);
            let vd_k = (sig_a_n * sig_a_n + (sig_p * pk_c) * (sig_p * pk_c)).max(1e-8);
            vi.add_at(k, k, vd_k + 1e-12);
        }
        vi.symmetrize();
        let chol_v = cholesky(&vi).ok_or_else(|| PopNcaError::SingularMatrix {
            context: format!("v3_pwres_chol_subj_{i}"),
            message: format!("PWRES covariance Cholesky failed for subject {i}"),
        })?;
        let resid: Vec<f64> = yo.iter().zip(pred_i.iter()).map(|(&y, &p)| y - p).collect();
        let pw = forward_subst(&chol_v, &resid).ok_or_else(|| PopNcaError::SingularMatrix {
            context: format!("v3_pwres_subst_subj_{i}"),
            message: format!("PWRES forward substitution failed for subject {i}"),
        })?;
        let max_pw = pw.iter().map(|v| v.abs()).fold(0.0_f64, f64::max);
        pwres_max.push(max_pw);
    }

    // Individual AUC_inf, AUC_0_last, 81-pt Cmax/Tmax, t_half, preds_eval
    let mut auc_inf = Vec::with_capacity(n_subj);
    let mut auc_last = Vec::with_capacity(n_subj);
    for (i, vi) in vs.iter().enumerate() {
        let e_inf = (dot(vi, h0) * y_scale * t_scale).max(1e-12);
        auc_inf.push(e_inf);
        let tl_i = cohort.subjects.get(i).map_or(t_scale, |s| s.t_last);
        let mv_part = moment_vectors_real(&spec, (tl_i / t_scale).max(1e-6));
        let e_part = (dot(vi, &mv_part.h_part) * y_scale * t_scale).max(0.0);
        auc_last.push(e_part);
    }

    let t_grid_81 = linspace(0.0, t_scale, 81);
    let x_g_81 = design_matrix_real(&t_grid_81, &spec);
    let mut cmax_81 = Vec::with_capacity(n_subj);
    let mut tmax_81 = Vec::with_capacity(n_subj);
    let mut c_0_plus = Vec::with_capacity(n_subj);
    let mut t_half = Vec::with_capacity(n_subj);
    let mut t_half_fallback = Vec::with_capacity(n_subj);

    for (i, vi) in vs.iter().enumerate() {
        let c_grid_i: Vec<f64> = x_g_81
            .mul_vec(vi)
            .into_iter()
            .map(|v| (v * y_scale).max(0.0))
            .collect();
        let idx_max = argmax_first(&c_grid_i).unwrap_or(0);
        let cm = c_grid_i.get(idx_max).copied().unwrap_or(0.0).max(1e-12);
        let tm = t_grid_81.get(idx_max).copied().unwrap_or(0.0);
        let tl_i = cohort.subjects.get(i).map_or(t_scale, |s| s.t_last);
        let (th, fb) =
            compute_thalf_from_grid(&t_grid_81, &c_grid_i, cm, tm, tl_i, t_scale, spec.r_min_u);
        cmax_81.push(cm);
        tmax_81.push(tm);
        c_0_plus.push(eval_c_0_plus_real(vi, &spec));
        t_half.push(th);
        t_half_fallback.push(fb);
    }

    let x_eval = design_matrix_real(&cohort.t_eval, &spec);
    let mut preds_eval = Vec::with_capacity(n_subj);
    for vi in &vs {
        let preds = x_eval.mul_vec(vi);
        let pts: Vec<CurvePoint> = cohort
            .t_eval
            .iter()
            .zip(preds.iter())
            .map(|(&time, &p)| CurvePoint {
                time,
                conc: (p * y_scale).max(0.0),
            })
            .collect();
        preds_eval.push(pts);
    }

    // Individual 95% CIs (48 draws, Student-t)
    let df = n_subj.saturating_sub(1).max(1);
    let q_mult_975 = student_t_quantile_975(df);
    let q_mult_9875 = student_t_quantile(0.9875, df).unwrap_or(q_mult_975);
    let bonferroni_width_mult = q_mult_9875 / q_mult_975;

    let rng_draws_owned;
    let eps_tensor: &[Vec<Vec<f64>>];
    let is_perturbations: bool;
    match ci_source {
        CiDrawSource::Seed(seed) => {
            let mut rng = Rng::new(seed);
            rng_draws_owned = rng.normal_draws(n_subj, N_CI_DRAWS, dim);
            eps_tensor = &rng_draws_owned;
            is_perturbations = false;
        }
        CiDrawSource::NormalEps(eps) => {
            if eps.len() != n_subj
                || eps
                    .iter()
                    .any(|s| s.len() != N_CI_DRAWS || s.iter().any(|d| d.len() != dim))
            {
                return Err(PopNcaError::InvalidDrawShape {
                    message: format!(
                        "expected V3 normal draws shape ({n_subj}, {N_CI_DRAWS}, {dim})"
                    ),
                });
            }
            eps_tensor = eps;
            is_perturbations = false;
        }
        CiDrawSource::Perturbations(deltas) => {
            if deltas.len() != n_subj
                || deltas
                    .iter()
                    .any(|s| s.len() != N_CI_DRAWS || s.iter().any(|d| d.len() != dim))
            {
                return Err(PopNcaError::InvalidDrawShape {
                    message: format!(
                        "expected V3 perturbations shape ({n_subj}, {N_CI_DRAWS}, {dim})"
                    ),
                });
            }
            eps_tensor = deltas;
            is_perturbations = true;
        }
    }

    let t_gc_41 = linspace(0.0, t_scale, 41);
    let x_gc_41 = design_matrix_real(&t_gc_41, &spec);

    let mut auc_inf_ci95 = Vec::with_capacity(n_subj);
    let mut peak_v3 = Vec::with_capacity(n_subj);
    let mut t_half_ci95 = Vec::with_capacity(n_subj);

    for i in 0..n_subj {
        let a_i = h_inv_batch
            .get(i)
            .ok_or_else(|| PopNcaError::SingularMatrix {
                context: "v3_ci".to_owned(),
                message: "missing individual covariance".to_owned(),
            })?;
        let mut sigma_i = Mat::zeros(dim, dim);
        for r in 0..dim {
            for c in 0..dim {
                sigma_i.set(r, c, a_i.get(r, c) + cov_pop.get(r, c));
            }
        }
        sigma_i.symmetrize();

        let (ev_c, ec_c) = jacobi_eigh(&sigma_i).ok_or_else(|| PopNcaError::SingularMatrix {
            context: format!("v3_ci_eigh_subj_{i}"),
            message: format!("posterior covariance eigendecomposition failed for subject {i}"),
        })?;
        let sqrt_ev: Vec<f64> = ev_c
            .iter()
            .map(|&lam| caladrius_math::sqrt(lam.max(1e-10)))
            .collect();

        let vi = vs.get(i).map(Vec::as_slice).unwrap_or(&[]);
        let subj_eps = eps_tensor.get(i).map(Vec::as_slice).unwrap_or(&[]);
        let mut log_auc_draws = Vec::with_capacity(N_CI_DRAWS);
        let mut log_cmax_draws = Vec::with_capacity(N_CI_DRAWS);
        let mut c_draws_i = Vec::with_capacity(N_CI_DRAWS);

        for eps_r in subj_eps {
            let delta: Vec<f64> = if is_perturbations {
                eps_r.clone()
            } else {
                // R_i * eps_r where R_i = Q * diag(sqrt(max(eta, 1e-10)))
                let mut d = vec![0.0; dim];
                for (r_idx, d_slot) in d.iter_mut().enumerate() {
                    let mut acc = 0.0;
                    for (k, (&sk, &ek)) in sqrt_ev.iter().zip(eps_r.iter()).enumerate() {
                        acc += ec_c.get(r_idx, k) * sk * ek;
                    }
                    *d_slot = acc;
                }
                d
            };
            let cand: Vec<f64> = vi.iter().zip(delta.iter()).map(|(&a, &b)| a + b).collect();
            let draw_v = proj_real_cone(&cand, &spec)?;

            let auc_d = (dot(&draw_v, h0) * y_scale * t_scale).max(1e-12);
            log_auc_draws.push(caladrius_math::log(auc_d));

            let c_draw: Vec<f64> = x_gc_41
                .mul_vec(&draw_v)
                .into_iter()
                .map(|v| (v * y_scale).max(1e-12))
                .collect();
            let cm_d = c_draw.iter().copied().fold(1e-12_f64, f64::max);
            log_cmax_draws.push(caladrius_math::log(cm_d));
            c_draws_i.push(c_draw);
        }

        let sig_h0 = sigma_i.mul_vec(h0);
        let var_delta = dot(h0, &sig_h0).max(0.0);
        let se_log_auc_delta = caladrius_math::sqrt(var_delta) / dot(vi, h0).max(1e-12);
        let se_log_auc = std_ddof1(&log_auc_draws)
            .max(0.5 * se_log_auc_delta)
            .clamp(1e-4, 2.0);
        let se_log_cmax = std_ddof1(&log_cmax_draws).clamp(1e-4, 2.0);
        let tm_i = tmax_81.get(i).copied().unwrap_or(0.0);
        let se_log_thalf =
            compute_se_log_thalf(&t_gc_41, &c_draws_i, t_scale, tm_i, spec.r_min_u, t_scale);

        let e_i = auc_inf.get(i).copied().unwrap_or(1e-12);
        let cm_i = cmax_81.get(i).copied().unwrap_or(1e-12);
        let th_i = t_half.get(i).copied().unwrap_or(1e-6);
        let c0_i = c_0_plus.get(i).copied().unwrap_or(0.0);

        auc_inf_ci95.push(Interval {
            lo: e_i * caladrius_math::exp(-q_mult_975 * se_log_auc),
            hi: e_i * caladrius_math::exp(q_mult_975 * se_log_auc),
        });
        peak_v3.push(Peak {
            cmax: cm_i,
            cmax_81: cm_i,
            tmax: Some(tm_i),
            tmax_81: Some(tm_i),
            ci95: Some(Interval {
                lo: cm_i * caladrius_math::exp(-q_mult_975 * se_log_cmax),
                hi: cm_i * caladrius_math::exp(q_mult_975 * se_log_cmax),
            }),
            grid_len: 81,
            horizon: t_scale,
            c_0_plus: c0_i,
            discretization_abs_err: None,
            discretization_rel_err_pct: None,
        });
        t_half_ci95.push(Interval {
            lo: th_i * caladrius_math::exp(-q_mult_975 * se_log_thalf),
            hi: th_i * caladrius_math::exp(q_mult_975 * se_log_thalf),
        });
    }

    let pop_ci = |vals: &[f64]| -> (f64, Interval) {
        let m = mean(vals);
        let se = if vals.len() >= 2 {
            std_ddof1(vals) / caladrius_math::sqrt(vals.len() as f64)
        } else {
            0.0
        };
        (
            m,
            Interval {
                lo: m - q_mult_975 * se,
                hi: m + q_mult_975 * se,
            },
        )
    };
    let (auc_inf_mean, ci_pop_auc_inf) = pop_ci(&auc_inf);
    let (auc_last_mean, ci_pop_auc_last) = pop_ci(&auc_last);

    Ok(V3Internal {
        y_scale,
        t_scale,
        r_lo_base,
        r_hi_base,
        spec,
        sig_p,
        prec_ref,
        w_cap,
        l_n,
        sb_val,
        cf,
        has_blq_any,
        rich_idx,
        auc_inf,
        auc_last,
        auc_inf_ci95,
        t_half,
        t_half_ci95,
        t_half_fallback,
        part_info,
        d_mahal2,
        pwres_max,
        peak_v3,
        preds_eval,
        d_eff,
        ci_pop_auc_inf,
        auc_inf_mean,
        ci_pop_auc_last,
        auc_last_mean,
        q_mult_975,
        bonferroni_width_mult,
    })
}
