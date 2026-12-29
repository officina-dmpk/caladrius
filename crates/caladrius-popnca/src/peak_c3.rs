//! Decoupled extravascular peak estimator C3 (`C3_Decoupled_V3_NormBatErl` -> `F2_NormBatErl`).
//!
//! Never mutates any V3 output. Leaves V3 AUC, half-life, `part_info`, `pwres_max`, `d_mahal2`,
//! and `preds_eval` untouched while computing the auxiliary 28-atom `NormBatErl` fit and
//! compatibility diagnostics (`compatibility_gap`, `geom_compat_ok`, `bonferroni_width_mult`).

use crate::basis::{
    C3_DIM, NormBatErlSpec, build_norm_bat_erl_spec, design_matrix_norm_bat_erl,
    design_row_norm_bat_erl, moment_vectors_norm_bat_erl,
};
use crate::input::{PopNcaError, PreparedCohort};
use crate::linalg::{
    Mat, argmax_first, dot, invert_sym, jacobi_eigh, linspace, solve_sym_mat, std_ddof1,
};
use crate::m3;
use crate::rng::Rng;
use crate::solver::{
    LAM_FIXED, N_CI_DRAWS, POPNCA_N_EM, SIGMA_ADD_NORM, admm_quadratic, newton_admm_m3,
};
use crate::v3::{
    CiDrawSource, V3Internal, build_subject_obs_blq_matrices, eval_peak_on_grid, rows_to_mat,
};
use crate::{CurvePoint, Interval, Peak};

#[derive(Debug, Clone)]
pub(crate) struct C3Output {
    pub(crate) peaks: Vec<Peak>,
    pub(crate) curves_eval: Vec<Vec<CurvePoint>>,
    pub(crate) compatibility_gap: Vec<f64>,
    pub(crate) geom_compat_ok: Vec<bool>,
}

fn proj_nonneg(v: &[f64]) -> Result<Vec<f64>, PopNcaError> {
    Ok(v.iter().map(|&x| x.max(0.0)).collect())
}

/// Runs `fit_f2_norm_bat_erl` (`use_delta_floor = false`) and constructs decoupled C3 outputs
/// paired with `v3`.
pub(crate) fn fit_c3_extravascular(
    cohort: &PreparedCohort,
    v3: &V3Internal,
    ci_source: CiDrawSource<'_>,
) -> Result<C3Output, PopNcaError> {
    let n_subj = cohort.subjects.len();
    let t_scale = v3.t_scale;
    let y_scale = v3.y_scale;
    let spec: NormBatErlSpec =
        build_norm_bat_erl_spec(t_scale, y_scale, v3.r_lo_base, v3.r_hi_base)?;

    let sig_a_n = SIGMA_ADD_NORM;
    let sig_p = v3.sig_p;
    let prec_ref = v3.prec_ref;
    let w_cap = v3.w_cap;
    let l_n = v3.l_n;
    let sb_val = v3.sb_val;
    let inv_sb = 1.0 / sb_val;
    let cf = v3.cf;
    let has_blq_any = v3.has_blq_any;

    let mut subj_x_obs: Vec<Mat> = Vec::with_capacity(n_subj);
    let mut subj_x_obs_rows: Vec<Vec<Vec<f64>>> = Vec::with_capacity(n_subj);
    let mut subj_y_obs: Vec<Vec<f64>> = Vec::with_capacity(n_subj);
    let mut subj_var_obs: Vec<Vec<f64>> = Vec::with_capacity(n_subj);
    let mut subj_w_obs: Vec<Vec<f64>> = Vec::with_capacity(n_subj);
    let mut subj_x_blq_rows: Vec<Vec<Vec<f64>>> = Vec::with_capacity(n_subj);

    for subj in &cohort.subjects {
        let (xo_rows, yo_phys, xb_rows) = build_subject_obs_blq_matrices(
            &subj.obs,
            |t| design_row_norm_bat_erl(t, &spec),
            C3_DIM,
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

        subj_x_obs.push(rows_to_mat(&xo_rows, C3_DIM));
        subj_x_obs_rows.push(xo_rows);
        subj_y_obs.push(yo);
        subj_var_obs.push(var_obs);
        subj_w_obs.push(w_obs);
        subj_x_blq_rows.push(xb_rows);
    }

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
    let pooled_x_obs = rows_to_mat(&pooled_x_obs_rows, C3_DIM);
    let pooled_x_blq_refs: Vec<&[f64]> = pooled_x_blq_rows.iter().map(Vec::as_slice).collect();

    let mv = moment_vectors_norm_bat_erl(&spec, 1.0);
    let l2_base = LAM_FIXED * prec_ref;
    let mut q_l2 = Mat::zeros(C3_DIM, C3_DIM);
    for r in 0..C3_DIM {
        for c in 0..C3_DIM {
            q_l2.set(r, c, l2_base * spec.r_hyb.get(r, c));
        }
    }
    q_l2.symmetrize();
    let lin_pen: Vec<f64> = mv
        .vec_tr
        .iter()
        .zip(mv.h_tail.iter())
        .map(|(&vt, &ht)| (0.25 * l2_base) * vt + (0.50 * l2_base) * ht)
        .collect();

    // Pooled initialization with Q_init = Q_L2 + 0.05 * P_* * I_28
    let mut g_pool = pooled_x_obs.transpose_mul_diag_self(&pooled_w_obs);
    for r in 0..C3_DIM {
        for c in 0..C3_DIM {
            g_pool.add_at(r, c, q_l2.get(r, c));
        }
        g_pool.add_at(r, r, 0.05 * prec_ref);
    }
    g_pool.symmetrize();
    let xw_y_pool = pooled_x_obs.transpose_mul_weighted_vec(&pooled_w_obs, &pooled_y_obs);
    let b_pool: Vec<f64> = xw_y_pool
        .iter()
        .zip(lin_pen.iter())
        .map(|(&xy, &lp)| xy - lp)
        .collect();
    let zero_vec = vec![0.0; C3_DIM];

    let mut v_bar = if !has_blq_any {
        admm_quadratic(
            &g_pool,
            &b_pool,
            &zero_vec,
            32,
            true,
            proj_nonneg,
            "c3_pool_init",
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
            proj_nonneg,
            "c3_pool_init_m3",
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
    let rich_idx = &v3.rich_idx;

    let mut h_inv_batch: Vec<Mat> = vec![Mat::zeros(C3_DIM, C3_DIM); n_subj];
    let mut h_ind_inv_diag: Vec<Vec<f64>> = vec![vec![0.0; C3_DIM]; n_subj];
    let mut h_marg_tot = q_l2.clone();

    for em_it in 0..POPNCA_N_EM {
        let mut p_prior = q_l2.clone();
        for (d, &md) in mu_vec.iter().enumerate() {
            p_prior.add_at(d, d, md);
        }
        p_prior.symmetrize();
        let b_prior: Vec<f64> = mu_vec
            .iter()
            .zip(v_bar.iter().zip(lin_pen.iter()))
            .map(|(&md, (&vb, &lp))| md * vb - lp)
            .collect();

        let mut g_batch = Vec::with_capacity(n_subj);
        for i in 0..n_subj {
            let xo = subj_x_obs
                .get(i)
                .ok_or_else(|| PopNcaError::SingularMatrix {
                    context: "c3_em".to_owned(),
                    message: "subject index out of bounds".to_owned(),
                })?;
            let yo = subj_y_obs.get(i).map(Vec::as_slice).unwrap_or(&[]);
            let wo = subj_w_obs.get(i).map(Vec::as_slice).unwrap_or(&[]);
            let g_i = if xo.rows() > 0 {
                xo.transpose_mul_diag_self(wo)
            } else {
                Mat::zeros(C3_DIM, C3_DIM)
            };
            let b_i = if xo.rows() > 0 {
                xo.transpose_mul_weighted_vec(wo, yo)
            } else {
                vec![0.0; C3_DIM]
            };

            let mut g_eff = g_i.clone();
            for r in 0..C3_DIM {
                for c in 0..C3_DIM {
                    g_eff.add_at(r, c, p_prior.get(r, c));
                }
            }
            g_eff.symmetrize();
            let b_eff: Vec<f64> = b_i
                .iter()
                .zip(b_prior.iter())
                .map(|(&bi, &bp)| bi + bp)
                .collect();

            let v_init = vs.get(i).map(Vec::as_slice).unwrap_or(&zero_vec);
            let z = if !has_blq_any {
                admm_quadratic(&g_eff, &b_eff, v_init, 24, true, proj_nonneg, "c3_estep")?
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
                    false,
                    proj_nonneg,
                    "c3_estep_m3",
                )?
            };

            if let Some(slot) = vs.get_mut(i) {
                *slot = z;
            }
            g_batch.push(g_i);
        }

        // IRLS variance averaging for em_it < 3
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

        // Laplace Hessian H_i = G_{i,O} + P_prior + sum_{BLQ_i} p_b x x^T
        let mut blq_cache_cb: Vec<Vec<f64>> = Vec::with_capacity(n_subj);
        let mut blq_cache_imr: Vec<Vec<f64>> = Vec::with_capacity(n_subj);
        let mut blq_cache_nd2: Vec<Vec<f64>> = Vec::with_capacity(n_subj);

        for i in 0..n_subj {
            let mut h_i = g_batch
                .get(i)
                .cloned()
                .unwrap_or_else(|| Mat::zeros(C3_DIM, C3_DIM));
            for r in 0..C3_DIM {
                for c in 0..C3_DIM {
                    h_i.add_at(r, c, p_prior.get(r, c));
                }
            }
            let vi = vs.get(i).map(Vec::as_slice).unwrap_or(&[]);
            let mut cb_list = Vec::new();
            let mut imr_list = Vec::new();
            let mut nd2_list = Vec::new();

            if let Some(xb_rows) = subj_x_blq_rows.get(i) {
                for xb in xb_rows {
                    let cb = dot(xb, vi);
                    let zb = (l_n - cb) * inv_sb;
                    let (_, imr, nd2) =
                        m3::norm_stats(zb).ok_or_else(|| PopNcaError::SingularMatrix {
                            context: "c3_laplace_m3".to_owned(),
                            message: "non-finite M3 argument in C3 Laplace Hessian".to_owned(),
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
                    cb_list.push(cb);
                    imr_list.push(imr);
                    nd2_list.push(nd2);
                }
            }
            h_i.symmetrize();
            let inv_i = invert_sym(&h_i).ok_or_else(|| PopNcaError::SingularMatrix {
                context: format!("c3_hessian_inv_subj_{i}"),
                message: format!("C3 individual Hessian H_{i} is singular or non-finite"),
            })?;
            let diag_i: Vec<f64> = (0..C3_DIM).map(|d| inv_i.get(d, d).max(0.0)).collect();
            if let Some(slot) = h_inv_batch.get_mut(i) {
                *slot = inv_i;
            }
            if let Some(slot) = h_ind_inv_diag.get_mut(i) {
                *slot = diag_i;
            }
            blq_cache_cb.push(cb_list);
            blq_cache_imr.push(imr_list);
            blq_cache_nd2.push(nd2_list);
        }

        // Update omega_vec over rich_idx
        let n_rich = rich_idx.len() as f64;
        for (j, om_slot) in omega_vec.iter_mut().enumerate() {
            let vb = v_bar.get(j).copied().unwrap_or(0.0);
            let mut sum_j = 0.0;
            for &ri in rich_idx {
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

        // M-step GLS: h_marg starts at q_l2 (NOT diag_l2), skipping 0-active-row subjects
        let mut h_marg = q_l2.clone();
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
                blq_cache_cb.get(i),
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
            let xa = rows_to_mat(&xa_rows, C3_DIM);
            let mut vi_mat = xa.mul_diag_transpose(&omega_vec);
            for (r, &vd) in vd_vec.iter().enumerate() {
                vi_mat.add_at(r, r, vd);
            }
            vi_mat.symmetrize();
            let sol_x = solve_sym_mat(&vi_mat, &xa).ok_or_else(|| PopNcaError::SingularMatrix {
                context: format!("c3_mstep_vi_subj_{i}"),
                message: format!("C3 M-step marginal covariance V_{i}^* is singular"),
            })?;
            let xt_sol = xa.transpose_mul_mat(&sol_x);
            for r in 0..C3_DIM {
                for c in 0..C3_DIM {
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
            proj_nonneg,
            "c3_mstep",
        )?;
        mu_vec = omega_vec
            .iter()
            .map(|&om| (1.0 / om).clamp(0.25 * prec_ref, 40.0 * prec_ref))
            .collect();
    }

    let cov_pop = invert_sym(&h_marg_tot).ok_or_else(|| PopNcaError::SingularMatrix {
        context: "c3_cov_pop".to_owned(),
        message: "C3 population precision matrix G_pop is singular".to_owned(),
    })?;

    // Peak evaluation grids: 81-pt (CI center), 1601-pt fine, 3201-pt discretization check
    let t_grid_81 = linspace(0.0, t_scale, 81);
    let x_g_81 = design_matrix_norm_bat_erl(&t_grid_81, &spec);
    let t_grid_1601 = linspace(0.0, t_scale, 1601);
    let x_g_1601 = design_matrix_norm_bat_erl(&t_grid_1601, &spec);
    let t_grid_3201 = linspace(0.0, t_scale, 3201);
    let x_g_3201 = design_matrix_norm_bat_erl(&t_grid_3201, &spec);

    let x_eval = design_matrix_norm_bat_erl(&cohort.t_eval, &spec);
    let mut curves_eval = Vec::with_capacity(n_subj);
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
        curves_eval.push(pts);
    }

    // Marginal 95% CIs (48 draws, 41-pt grid, centered at cmax_81)
    let rng_draws_owned;
    let eps_tensor: &[Vec<Vec<f64>>];
    let is_perturbations: bool;
    match ci_source {
        CiDrawSource::Seed(seed) => {
            let mut rng = Rng::new(seed);
            rng_draws_owned = rng.normal_draws(n_subj, N_CI_DRAWS, C3_DIM);
            eps_tensor = &rng_draws_owned;
            is_perturbations = false;
        }
        CiDrawSource::NormalEps(eps) => {
            if eps.len() != n_subj
                || eps
                    .iter()
                    .any(|s| s.len() != N_CI_DRAWS || s.iter().any(|d| d.len() != C3_DIM))
            {
                return Err(PopNcaError::InvalidDrawShape {
                    message: format!(
                        "expected C3 normal draws shape ({n_subj}, {N_CI_DRAWS}, {C3_DIM})"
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
                    .any(|s| s.len() != N_CI_DRAWS || s.iter().any(|d| d.len() != C3_DIM))
            {
                return Err(PopNcaError::InvalidDrawShape {
                    message: format!(
                        "expected C3 perturbations shape ({n_subj}, {N_CI_DRAWS}, {C3_DIM})"
                    ),
                });
            }
            eps_tensor = deltas;
            is_perturbations = true;
        }
    }

    let t_gc_41 = linspace(0.0, t_scale, 41);
    let x_gc_41 = design_matrix_norm_bat_erl(&t_gc_41, &spec);
    let q_mult_975 = v3.q_mult_975;

    let mut peaks = Vec::with_capacity(n_subj);
    let mut compatibility_gap = Vec::with_capacity(n_subj);
    let mut geom_compat_ok = Vec::with_capacity(n_subj);

    for i in 0..n_subj {
        let vi = vs.get(i).map(Vec::as_slice).unwrap_or(&[]);
        let (cmax_81, tmax_81) = eval_peak_on_grid(vi, &x_g_81, &t_grid_81, y_scale);
        let (cmax_fine, tmax_fine) = eval_peak_on_grid(vi, &x_g_1601, &t_grid_1601, y_scale);
        let (cmax_3201, _) = eval_peak_on_grid(vi, &x_g_3201, &t_grid_3201, y_scale);
        let disc_abs = (cmax_3201 - cmax_fine).abs();
        let disc_rel_pct = disc_abs / cmax_3201.max(1e-12) * 100.0;

        let a_i = h_inv_batch
            .get(i)
            .ok_or_else(|| PopNcaError::SingularMatrix {
                context: "c3_ci".to_owned(),
                message: "missing C3 individual covariance".to_owned(),
            })?;
        let mut sigma_i = Mat::zeros(C3_DIM, C3_DIM);
        for r in 0..C3_DIM {
            for c in 0..C3_DIM {
                sigma_i.set(r, c, a_i.get(r, c) + cov_pop.get(r, c));
            }
        }
        sigma_i.symmetrize();

        let (ev_c, ec_c) = jacobi_eigh(&sigma_i).ok_or_else(|| PopNcaError::SingularMatrix {
            context: format!("c3_ci_eigh_subj_{i}"),
            message: format!("C3 posterior covariance eigendecomposition failed for subject {i}"),
        })?;
        let sqrt_ev: Vec<f64> = ev_c
            .iter()
            .map(|&lam| caladrius_math::sqrt(lam.max(1e-10)))
            .collect();

        let subj_eps = eps_tensor.get(i).map(Vec::as_slice).unwrap_or(&[]);
        let mut log_cmax_draws = Vec::with_capacity(N_CI_DRAWS);
        for eps_r in subj_eps {
            let delta: Vec<f64> = if is_perturbations {
                eps_r.clone()
            } else {
                let mut d = vec![0.0; C3_DIM];
                for (r_idx, d_slot) in d.iter_mut().enumerate() {
                    let mut acc = 0.0;
                    for (k, (&sk, &ek)) in sqrt_ev.iter().zip(eps_r.iter()).enumerate() {
                        acc += ec_c.get(r_idx, k) * sk * ek;
                    }
                    *d_slot = acc;
                }
                d
            };
            let draw_v: Vec<f64> = vi
                .iter()
                .zip(delta.iter())
                .map(|(&a, &b)| (a + b).max(0.0))
                .collect();
            let c_draw = x_gc_41.mul_vec(&draw_v);
            let mut cm_d = 1e-12_f64;
            for &cv in &c_draw {
                let val = (cv * y_scale).max(1e-12);
                if val > cm_d {
                    cm_d = val;
                }
            }
            log_cmax_draws.push(caladrius_math::log(cm_d));
        }

        let se_log_cmax = std_ddof1(&log_cmax_draws).clamp(1e-4, 2.0);
        peaks.push(Peak {
            cmax: cmax_fine,
            cmax_81,
            tmax: Some(tmax_fine),
            tmax_81: Some(tmax_81),
            ci95: Some(Interval {
                lo: cmax_81 * caladrius_math::exp(-q_mult_975 * se_log_cmax),
                hi: cmax_81 * caladrius_math::exp(q_mult_975 * se_log_cmax),
            }),
            grid_len: 1601,
            horizon: t_scale,
            c_0_plus: 0.0,
            discretization_abs_err: Some(disc_abs),
            discretization_rel_err_pct: Some(disc_rel_pct),
        });

        let auc_last_i = v3.auc_last.get(i).copied().unwrap_or(0.0);
        let t_last_i = cohort.subjects.get(i).map_or(t_scale, |s| s.t_last);
        let gap = auc_last_i - t_last_i * cmax_fine;
        compatibility_gap.push(gap);
        geom_compat_ok.push(gap <= 1e-12);
    }

    // Verify argmax_first is unused only if not needed elsewhere
    let _ = argmax_first;

    Ok(C3Output {
        peaks,
        curves_eval,
        compatibility_gap,
        geom_compat_ok,
    })
}
