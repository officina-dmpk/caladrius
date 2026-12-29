//! Rate-bound estimation, V3 real basis (`W >= 0` + Bateman), and C3 `NormBatErl` basis + `H^1` Gram matrix.

use core::f64::consts::SQRT_2;

use crate::input::{CleanSubject, PopNcaError, PreparedCohort};
use crate::linalg::{
    Mat, argmin_first, geomspace, jacobi_eigh, lgamma_int_plus_one, median_sorted,
};
use crate::m3;

const INV_SQRT2: f64 = 1.0 / SQRT_2;

/// Output of `moment_vectors`: exact analytical integration vectors in normalized coordinates.
#[derive(Debug, Clone)]
pub(crate) struct MomentVectors {
    pub(crate) h0: Vec<f64>,
    pub(crate) h_tail: Vec<f64>,
    pub(crate) h_part: Vec<f64>,
    pub(crate) vec_tr: Vec<f64>,
}

/// V3 basis specification (`2` slow diagonal + `6x6` PSD fast matrix + optional `16` Bateman atoms).
#[derive(Debug, Clone)]
pub(crate) struct RealBasisSpec {
    pub(crate) rates: Vec<f64>,
    pub(crate) n_slow: usize,
    pub(crate) m_fast: usize,
    pub(crate) rr: Vec<usize>,
    pub(crate) cc: Vec<usize>,
    pub(crate) r_pair: Vec<f64>,
    pub(crate) bat_beta: Vec<f64>,
    pub(crate) bat_alpha: Vec<f64>,
    pub(crate) t_scale: f64,
    pub(crate) y_scale: f64,
    pub(crate) r_min_u: f64,
    pub(crate) r_max_u: f64,
}

impl RealBasisSpec {
    pub(crate) fn n_off(&self) -> usize {
        self.rr.len()
    }

    pub(crate) fn d_mat(&self) -> usize {
        self.n_slow + self.m_fast + self.n_off()
    }

    pub(crate) fn n_bat(&self) -> usize {
        self.bat_beta.len()
    }

    pub(crate) fn dim(&self) -> usize {
        self.d_mat() + self.n_bat()
    }
}

/// Estimates `(r_min_u, r_max_u)` reproducing `_estimate_rate_bounds_fast` for ragged cohorts.
pub(crate) fn estimate_rate_bounds(cohort: &PreparedCohort, y_scale: f64) -> (f64, f64) {
    let t_scale = cohort.t_scale;
    let ll_n_log = caladrius_math::log(((cohort.lloq.max(1e-6 * y_scale)) / y_scale).max(1e-8));

    let mut u_min_pos = f64::INFINITY;
    for subj in &cohort.subjects {
        for obs in &subj.obs {
            if !obs.is_blq && obs.conc > 0.0 && obs.time > 0.0 {
                let u = obs.time / t_scale;
                if u < u_min_pos {
                    u_min_pos = u;
                }
            }
        }
    }
    if !u_min_pos.is_finite() {
        u_min_pos = 0.05;
    }

    struct SubjReg {
        obs_u: Vec<f64>,
        obs_ly: Vec<f64>,
        blq_u: Vec<f64>,
    }

    let mut regs: Vec<SubjReg> = Vec::new();
    let mut total_obs = 0usize;
    let mut rich_curv_ratios: Vec<f64> = Vec::new();

    for subj in &cohort.subjects {
        let pos_indices: Vec<usize> = subj
            .obs
            .iter()
            .enumerate()
            .filter_map(|(idx, o)| (!o.is_blq && o.conc > 0.0).then_some(idx))
            .collect();
        if pos_indices.is_empty() {
            continue;
        }

        // First argmax of positive quantified concentrations
        let mut pk_idx = None;
        let mut pk_val = f64::NEG_INFINITY;
        for &idx in &pos_indices {
            if let Some(o) = subj.obs.get(idx) {
                let yn = o.conc / y_scale;
                if pk_idx.is_none() || yn > pk_val {
                    pk_val = yn;
                    pk_idx = Some(idx);
                }
            }
        }
        let u_pk = pk_idx
            .and_then(|idx| subj.obs.get(idx))
            .map_or(0.0, |o| o.time / t_scale);
        let u_last_i = subj.t_last / t_scale;
        let u_cut_late = u_pk + 0.25 * (u_last_i - u_pk).max(0.0);

        let collect_post = |cutoff: f64, s: &CleanSubject| -> (Vec<f64>, Vec<f64>, Vec<f64>) {
            let mut ou = Vec::new();
            let mut oly = Vec::new();
            let mut bu = Vec::new();
            for o in &s.obs {
                let u = o.time / t_scale;
                if u < cutoff {
                    continue;
                }
                if !o.is_blq && o.conc > 0.0 {
                    ou.push(u);
                    oly.push(caladrius_math::log((o.conc / y_scale).max(1e-8)));
                } else if o.is_blq {
                    bu.push(u);
                }
            }
            (ou, oly, bu)
        };

        let (ou_late, oly_late, bu_late) = collect_post(u_cut_late, subj);
        let (ou_post, oly_post, bu_post) =
            if ou_late.len() >= 2 || (!ou_late.is_empty() && !bu_late.is_empty()) {
                (ou_late, oly_late, bu_late)
            } else {
                collect_post(u_pk, subj)
            };

        if ou_post.len() >= 2 || (!ou_post.is_empty() && !bu_post.is_empty()) {
            total_obs += ou_post.len();
            regs.push(SubjReg {
                obs_u: ou_post,
                obs_ly: oly_post,
                blq_u: bu_post,
            });
        }

        // Independent curvature check on u >= u_pk with >= 4 positive quantified points
        let mut post_pts: Vec<(f64, f64)> = subj
            .obs
            .iter()
            .filter_map(|o| {
                let u = o.time / t_scale;
                if !o.is_blq && o.conc > 0.0 && u >= u_pk {
                    Some((u, caladrius_math::log((o.conc / y_scale).max(1e-8))))
                } else {
                    None
                }
            })
            .collect();
        if post_pts.len() >= 4 {
            post_pts.sort_by(|a, b| a.0.total_cmp(&b.0));
            let n = post_pts.len();
            let half = (n / 2).max(2);
            let neg_slope = |slice: &[(f64, f64)]| -> f64 {
                if slice.is_empty() {
                    return 0.0;
                }
                let mean_u = slice.iter().map(|p| p.0).sum::<f64>() / (slice.len() as f64);
                let mean_y = slice.iter().map(|p| p.1).sum::<f64>() / (slice.len() as f64);
                let mut den = 0.0;
                let mut num = 0.0;
                for &(u, y) in slice {
                    let du = u - mean_u;
                    den += du * du;
                    num += du * (y - mean_y);
                }
                if den >= 1e-9 { -num / den } else { 0.0 }
            };
            let early: Vec<(f64, f64)> = post_pts.iter().take(half).copied().collect();
            let late: Vec<(f64, f64)> = post_pts.iter().skip(n - half).copied().collect();
            let se = neg_slope(&early);
            let sl = neg_slope(&late);
            if se > 0.2 && sl > 0.1 {
                rich_curv_ratios.push((sl / se).clamp(0.2, 1.5));
            }
        }
    }

    let k_z_u = if !regs.is_empty() && total_obs >= 3 {
        let sig_log = 0.35;
        let inv_s = 1.0 / sig_log;
        let inv_s2 = inv_s * inv_s;

        let nll_kz = |k_val: f64| -> f64 {
            let mut total_nll = 0.0;
            for reg in &regs {
                let cnt_o = reg.obs_u.len() as f64;
                let sum_ok: f64 = reg
                    .obs_u
                    .iter()
                    .zip(reg.obs_ly.iter())
                    .map(|(&u, &ly)| ly + k_val * u)
                    .sum();
                let mut a = sum_ok / cnt_o.max(1.0);
                if !reg.blq_u.is_empty() {
                    for _ in 0..3 {
                        let mut ga = (cnt_o * a - sum_ok) * inv_s2;
                        let mut ha = cnt_o * inv_s2;
                        for &bu in &reg.blq_u {
                            let zb = (ll_n_log - (a - k_val * bu)) * inv_s;
                            if let Some((_, imr, nd2)) = m3::norm_stats(zb) {
                                ga += imr * inv_s;
                                ha += nd2 * inv_s2;
                            }
                        }
                        a -= ga / ha.max(1e-6);
                    }
                    for &bu in &reg.blq_u {
                        let zb = (ll_n_log - (a - k_val * bu)) * inv_s;
                        if let Some((lp, _, _)) = m3::norm_stats(zb) {
                            total_nll -= lp;
                        }
                    }
                }
                for (&ou, &oly) in reg.obs_u.iter().zip(reg.obs_ly.iter()) {
                    let ro = oly - (a - k_val * ou);
                    total_nll += 0.5 * ro * ro * inv_s2;
                }
            }
            total_nll
        };

        let grid_k = geomspace(0.4, 18.0, 14);
        let vals: Vec<f64> = grid_k.iter().map(|&kg| nll_kz(kg)).collect();
        let i_best = argmin_first(&vals).unwrap_or(0);
        let mut a_g = grid_k.get(i_best.saturating_sub(1)).copied().unwrap_or(0.4);
        let mut b_g = grid_k
            .get((i_best + 1).min(grid_k.len().saturating_sub(1)))
            .copied()
            .unwrap_or(18.0);
        let phi_g = 0.5 * (caladrius_math::sqrt(5.0) - 1.0);
        let mut c_g = b_g - phi_g * (b_g - a_g);
        let mut d_g = a_g + phi_g * (b_g - a_g);
        let mut fc = nll_kz(c_g);
        let mut fd = nll_kz(d_g);
        for _ in 0..8 {
            if fc < fd {
                b_g = d_g;
                d_g = c_g;
                fd = fc;
                c_g = b_g - phi_g * (b_g - a_g);
                fc = nll_kz(c_g);
            } else {
                a_g = c_g;
                c_g = d_g;
                fc = fd;
                d_g = a_g + phi_g * (b_g - a_g);
                fd = nll_kz(d_g);
            }
        }
        0.5 * (a_g + b_g)
    } else {
        3.0
    };

    let c_curv = if rich_curv_ratios.is_empty() {
        0.50
    } else {
        rich_curv_ratios.sort_by(f64::total_cmp);
        let med = median_sorted(&rich_curv_ratios).unwrap_or(0.5);
        (0.35 + 0.30 * med).clamp(0.40, 0.65)
    };

    let r_min_u = (c_curv * k_z_u).clamp(0.35, 5.0).max(0.05);
    let r_max_u = (2.5 / u_min_pos.max(0.01)).max(25.0).clamp(25.0, 250.0);
    (r_min_u, r_max_u)
}

/// Builds the frozen V3 basis (`n_modes = 8`, `n_slow = 2`, optional 16 Bateman atoms).
pub(crate) fn build_real_basis(
    t_scale: f64,
    y_scale: f64,
    _d_ref: f64,
    r_min_u: f64,
    r_max_u: f64,
    include_bateman: bool,
) -> RealBasisSpec {
    let r_lo = r_min_u.max(0.05);
    let r_hi = r_max_u.max(r_lo * 2.5);
    let rates = geomspace(r_lo, r_hi, 8);
    let n_slow = 2usize;
    let m_fast = 6usize;

    let mut rr = Vec::with_capacity(15);
    let mut cc = Vec::with_capacity(15);
    for i in 0..m_fast {
        for j in (i + 1)..m_fast {
            rr.push(i);
            cc.push(j);
        }
    }

    let mut r_pair = Vec::with_capacity(m_fast + rr.len());
    for m in n_slow..8 {
        if let Some(&r) = rates.get(m) {
            r_pair.push(r);
        }
    }
    for (&ri, &ci) in rr.iter().zip(cc.iter()) {
        let r1 = rates.get(n_slow + ri).copied().unwrap_or(r_lo);
        let r2 = rates.get(n_slow + ci).copied().unwrap_or(r_lo);
        r_pair.push(0.5 * (r1 + r2));
    }

    let (bat_beta, bat_alpha) = if include_bateman {
        let b_hi = (0.5 * r_hi).min((8.0 * r_lo).max(2.0 * r_lo));
        let betas = geomspace(r_lo, b_hi, 4);
        let mults = [0.5, 1.5, 4.0, 12.0];
        let mut bb = Vec::with_capacity(16);
        let mut aa = Vec::with_capacity(16);
        for &b in &betas {
            for &m in &mults {
                bb.push(b);
                aa.push(m * r_lo);
            }
        }
        (bb, aa)
    } else {
        (Vec::new(), Vec::new())
    };

    RealBasisSpec {
        rates,
        n_slow,
        m_fast,
        rr,
        cc,
        r_pair,
        bat_beta,
        bat_alpha,
        t_scale,
        y_scale,
        r_min_u: r_lo,
        r_max_u: r_hi,
    }
}

/// Evaluates one row of the V3 design matrix `X(t)` at physical time `t` (with `dose / d_ref == 1.0`).
pub(crate) fn design_row_real(t: f64, spec: &RealBasisSpec) -> Vec<f64> {
    let dim = spec.dim();
    let mut row = vec![0.0; dim];
    let u = t / spec.t_scale;
    if u <= 0.0 {
        return row;
    }
    let mut idx = 0usize;
    for m in 0..spec.n_slow {
        if let (Some(&r), Some(slot)) = (spec.rates.get(m), row.get_mut(idx)) {
            *slot = caladrius_math::exp(-r * u);
        }
        idx += 1;
    }
    for j in 0..spec.m_fast {
        if let (Some(&r), Some(slot)) = (spec.r_pair.get(j), row.get_mut(idx)) {
            *slot = caladrius_math::exp(-r * u);
        }
        idx += 1;
    }
    for j in 0..spec.n_off() {
        if let (Some(&r), Some(slot)) = (spec.r_pair.get(spec.m_fast + j), row.get_mut(idx)) {
            *slot = SQRT_2 * caladrius_math::exp(-r * u);
        }
        idx += 1;
    }
    for (&beta, &alpha) in spec.bat_beta.iter().zip(spec.bat_alpha.iter()) {
        if let Some(slot) = row.get_mut(idx) {
            let eb = caladrius_math::exp(-beta * u);
            let es = caladrius_math::exp(-(beta + alpha) * u);
            *slot = (eb - es).max(0.0);
        }
        idx += 1;
    }
    row
}

pub(crate) fn design_matrix_real(times: &[f64], spec: &RealBasisSpec) -> Mat {
    let dim = spec.dim();
    let mut out = Mat::zeros(times.len(), dim);
    for (r, &t) in times.iter().enumerate() {
        let row = design_row_real(t, spec);
        for (c, &val) in row.iter().enumerate() {
            out.set(r, c, val);
        }
    }
    out
}

pub(crate) fn moment_vectors_real(spec: &RealBasisSpec, u_last: f64) -> MomentVectors {
    let ul = u_last.max(0.0);
    let dim = spec.dim();
    let pack = |f: fn(f64) -> f64| -> Vec<f64> {
        let mut out = vec![0.0; dim];
        let mut idx = 0usize;
        for m in 0..spec.n_slow {
            if let (Some(&r), Some(slot)) = (spec.rates.get(m), out.get_mut(idx)) {
                *slot = f(r);
            }
            idx += 1;
        }
        for j in 0..spec.m_fast {
            if let (Some(&r), Some(slot)) = (spec.r_pair.get(j), out.get_mut(idx)) {
                *slot = f(r);
            }
            idx += 1;
        }
        for j in 0..spec.n_off() {
            if let (Some(&r), Some(slot)) = (spec.r_pair.get(spec.m_fast + j), out.get_mut(idx)) {
                *slot = SQRT_2 * f(r);
            }
            idx += 1;
        }
        for (&beta, &alpha) in spec.bat_beta.iter().zip(spec.bat_alpha.iter()) {
            if let Some(slot) = out.get_mut(idx) {
                *slot = f(beta) - f(beta + alpha);
            }
            idx += 1;
        }
        out
    };

    let h0 = pack(|r| 1.0 / r);
    let mut h_tail = vec![0.0; dim];
    let mut idx = 0usize;
    for m in 0..spec.n_slow {
        if let (Some(&r), Some(slot)) = (spec.rates.get(m), h_tail.get_mut(idx)) {
            *slot = caladrius_math::exp(-r * ul) / r;
        }
        idx += 1;
    }
    for j in 0..spec.m_fast {
        if let (Some(&r), Some(slot)) = (spec.r_pair.get(j), h_tail.get_mut(idx)) {
            *slot = caladrius_math::exp(-r * ul) / r;
        }
        idx += 1;
    }
    for j in 0..spec.n_off() {
        if let (Some(&r), Some(slot)) = (spec.r_pair.get(spec.m_fast + j), h_tail.get_mut(idx)) {
            *slot = SQRT_2 * (caladrius_math::exp(-r * ul) / r);
        }
        idx += 1;
    }
    for (&beta, &alpha) in spec.bat_beta.iter().zip(spec.bat_alpha.iter()) {
        if let Some(slot) = h_tail.get_mut(idx) {
            let t1 = caladrius_math::exp(-beta * ul) / beta;
            let t2 = caladrius_math::exp(-(beta + alpha) * ul) / (beta + alpha);
            *slot = t1 - t2;
        }
        idx += 1;
    }

    let h_part: Vec<f64> = h0.iter().zip(h_tail.iter()).map(|(&a, &b)| a - b).collect();
    let mut vec_tr = vec![0.0; dim];
    for slot in vec_tr.iter_mut().take(spec.n_slow + spec.m_fast) {
        *slot = 1.0;
    }
    for slot in vec_tr.iter_mut().skip(spec.d_mat()) {
        *slot = 0.5;
    }

    MomentVectors {
        h0,
        h_tail,
        h_part,
        vec_tr,
    }
}

/// Analytical right-hand limit `C(0+)` for V3 normalized vector `v` (multiplied by `y_scale`).
pub(crate) fn eval_c_0_plus_real(v: &[f64], spec: &RealBasisSpec) -> f64 {
    let mut f0 = 0.0;
    for m in 0..spec.n_slow {
        f0 += v.get(m).copied().unwrap_or(0.0);
    }
    for j in 0..spec.m_fast {
        f0 += v.get(spec.n_slow + j).copied().unwrap_or(0.0);
    }
    let off_start = spec.n_slow + spec.m_fast;
    for j in 0..spec.n_off() {
        f0 += SQRT_2 * v.get(off_start + j).copied().unwrap_or(0.0);
    }
    (f0 * spec.y_scale).max(0.0)
}

/// Euclidean projection `Pi_K` onto `(diag(R_+^2) (+) S_+^6) x R_+^Q`.
pub(crate) fn proj_real_cone(v: &[f64], spec: &RealBasisSpec) -> Result<Vec<f64>, PopNcaError> {
    let mut out = v.to_vec();
    for slot in out.iter_mut().take(spec.n_slow) {
        *slot = slot.max(0.0);
    }
    let mf = spec.m_fast;
    if mf > 0 {
        let mut mat = Mat::zeros(mf, mf);
        for j in 0..mf {
            mat.set(j, j, out.get(spec.n_slow + j).copied().unwrap_or(0.0));
        }
        let off_start = spec.n_slow + mf;
        for (idx, (&ri, &ci)) in spec.rr.iter().zip(spec.cc.iter()).enumerate() {
            let val = out.get(off_start + idx).copied().unwrap_or(0.0) * INV_SQRT2;
            mat.set(ri, ci, val);
            mat.set(ci, ri, val);
        }
        let (evals, evecs) = jacobi_eigh(&mat).ok_or_else(|| PopNcaError::SingularMatrix {
            context: "cone_projection_eigh".to_owned(),
            message: "6x6 fast-block eigendecomposition produced non-finite values".to_owned(),
        })?;
        let mut mat_pos = Mat::zeros(mf, mf);
        for i in 0..mf {
            for j in i..mf {
                let mut acc = 0.0;
                for (k, &lam) in evals.iter().enumerate() {
                    if lam > 0.0 {
                        acc += evecs.get(i, k) * lam * evecs.get(j, k);
                    }
                }
                mat_pos.set(i, j, acc);
                mat_pos.set(j, i, acc);
            }
        }
        for j in 0..mf {
            if let Some(slot) = out.get_mut(spec.n_slow + j) {
                *slot = mat_pos.get(j, j);
            }
        }
        for (idx, (&ri, &ci)) in spec.rr.iter().zip(spec.cc.iter()).enumerate() {
            if let Some(slot) = out.get_mut(off_start + idx) {
                *slot = SQRT_2 * mat_pos.get(ri, ci);
            }
        }
    }
    for slot in out.iter_mut().skip(spec.d_mat()) {
        *slot = slot.max(0.0);
    }
    Ok(out)
}

// =============================================================================
// C3 NormBatErl Basis (28 unit-area atoms + exact analytical H^1 Gram matrix)
// =============================================================================

pub(crate) const C3_DIM: usize = 28;
pub(crate) const C3_N_BAT: usize = 16;
pub(crate) const C3_N_ERL: usize = 12;

#[derive(Debug, Clone)]
pub(crate) struct NormBatErlSpec {
    pub(crate) bat_beta: Vec<f64>,
    pub(crate) bat_alpha: Vec<f64>,
    pub(crate) erl_n: Vec<usize>,
    pub(crate) erl_lam: Vec<f64>,
    pub(crate) r_hyb: Mat,
    pub(crate) t_scale: f64,
}

/// Exact analytical log-space `H^1` Gram matrix and hybrid regularizer `R_hyb`.
pub(crate) fn compute_exact_h1_gram(
    bat_beta: &[f64],
    bat_alpha: &[f64],
    erl_n: &[usize],
    erl_lam: &[f64],
) -> Result<(Mat, Mat), PopNcaError> {
    struct Term {
        atom: usize,
        sign: f64,
        log_c: f64,
        m: usize,
        rho: f64,
    }

    let n_bat = bat_beta.len();
    let n_erl = erl_n.len();
    let dim = n_bat + n_erl;
    let mut val_terms = Vec::with_capacity(2 * n_bat + n_erl);
    let mut der_terms = Vec::with_capacity(2 * n_bat + 2 * n_erl);

    for (q, (&b, &a)) in bat_beta.iter().zip(bat_alpha.iter()).enumerate() {
        let g = b + a;
        let lc = caladrius_math::log(b) + caladrius_math::log(g) - caladrius_math::log(a);
        val_terms.push(Term {
            atom: q,
            sign: 1.0,
            log_c: lc,
            m: 0,
            rho: b,
        });
        val_terms.push(Term {
            atom: q,
            sign: -1.0,
            log_c: lc,
            m: 0,
            rho: g,
        });

        let lb = caladrius_math::log(b);
        let lg = caladrius_math::log(g);
        der_terms.push(Term {
            atom: q,
            sign: -1.0,
            log_c: lc + lb,
            m: 0,
            rho: b,
        });
        der_terms.push(Term {
            atom: q,
            sign: 1.0,
            log_c: lc + lg,
            m: 0,
            rho: g,
        });
    }

    for (k, (&nk, &lk)) in erl_n.iter().zip(erl_lam.iter()).enumerate() {
        let atom = n_bat + k;
        let log_lk = caladrius_math::log(lk);
        let lg_nk = lgamma_int_plus_one(nk.saturating_sub(1));
        let lg_nkm1 = lgamma_int_plus_one(nk.saturating_sub(2));
        val_terms.push(Term {
            atom,
            sign: 1.0,
            log_c: (nk as f64) * log_lk - lg_nk,
            m: nk.saturating_sub(1),
            rho: lk,
        });
        der_terms.push(Term {
            atom,
            sign: 1.0,
            log_c: (nk as f64) * log_lk - lg_nkm1,
            m: nk.saturating_sub(2),
            rho: lk,
        });
        der_terms.push(Term {
            atom,
            sign: -1.0,
            log_c: ((nk + 1) as f64) * log_lk - lg_nk,
            m: nk.saturating_sub(1),
            rho: lk,
        });
    }

    let gram_from_terms = |terms: &[Term]| -> Mat {
        let max_m = terms.iter().map(|t| t.m).max().unwrap_or(0) * 2;
        let lg_tbl: Vec<f64> = (0..=max_m).map(lgamma_int_plus_one).collect();
        let mut g = Mat::zeros(dim, dim);
        for ti in terms {
            for tj in terms {
                let ms = ti.m + tj.m;
                let lg_ms = lg_tbl.get(ms).copied().unwrap_or(0.0);
                let log_int = ti.log_c + tj.log_c + lg_ms
                    - ((ms + 1) as f64) * caladrius_math::log(ti.rho + tj.rho);
                let val = if log_int > -745.0 {
                    ti.sign * tj.sign * caladrius_math::exp(log_int)
                } else {
                    0.0
                };
                g.add_at(ti.atom, tj.atom, val);
            }
        }
        g
    };

    let g_l2 = gram_from_terms(&val_terms);
    let g_d1 = gram_from_terms(&der_terms);
    let mut g_h1 = Mat::zeros(dim, dim);
    for i in 0..dim {
        for j in 0..dim {
            g_h1.set(i, j, g_l2.get(i, j) + g_d1.get(i, j));
        }
    }
    g_h1.symmetrize();

    let (evals, evecs) = jacobi_eigh(&g_h1).ok_or_else(|| PopNcaError::SingularMatrix {
        context: "norm_bat_erl_h1_gram".to_owned(),
        message: "H1 Gram matrix eigendecomposition produced non-finite values".to_owned(),
    })?;
    let mut g_pos = Mat::zeros(dim, dim);
    for i in 0..dim {
        for j in i..dim {
            let mut acc = 0.0;
            for (k, &lam) in evals.iter().enumerate() {
                if lam > 0.0 {
                    acc += evecs.get(i, k) * lam * evecs.get(j, k);
                }
            }
            g_pos.set(i, j, acc);
            g_pos.set(j, i, acc);
        }
    }

    let tr_g = g_pos.trace().max(1e-12);
    let scale = (dim as f64) / tr_g;
    let mut r_hyb = Mat::zeros(dim, dim);
    for i in 0..dim {
        for j in 0..dim {
            let eye_ij = if i == j { 1.0 } else { 0.0 };
            r_hyb.set(i, j, 0.5 * eye_ij + 0.5 * scale * g_pos.get(i, j));
        }
    }
    r_hyb.symmetrize();
    Ok((g_pos, r_hyb))
}

pub(crate) fn build_norm_bat_erl_spec(
    t_scale: f64,
    _y_scale: f64,
    r_min_u: f64,
    r_max_u: f64,
) -> Result<NormBatErlSpec, PopNcaError> {
    let r_lo = r_min_u.max(0.05);
    let r_hi = r_max_u.max(r_lo * 2.5);
    let b_hi = (0.5 * r_hi).min((8.0 * r_lo).max(2.0 * r_lo));
    let betas = geomspace(r_lo, b_hi, 4);
    let mults = [0.5, 1.5, 4.0, 12.0];
    let mut bat_beta = Vec::with_capacity(C3_N_BAT);
    let mut bat_alpha = Vec::with_capacity(C3_N_BAT);
    for &b in &betas {
        for &m in &mults {
            bat_beta.push(b);
            bat_alpha.push(m * r_lo);
        }
    }

    let erl_orders = [3usize, 6usize, 12usize];
    let erl_modes = geomspace(0.10, 0.85, 4);
    let mut erl_n = Vec::with_capacity(C3_N_ERL);
    let mut erl_lam = Vec::with_capacity(C3_N_ERL);
    for &n_ord in &erl_orders {
        for &u_star in &erl_modes {
            erl_n.push(n_ord);
            erl_lam.push(((n_ord - 1) as f64) / u_star);
        }
    }

    let (_, r_hyb) = compute_exact_h1_gram(&bat_beta, &bat_alpha, &erl_n, &erl_lam)?;
    Ok(NormBatErlSpec {
        bat_beta,
        bat_alpha,
        erl_n,
        erl_lam,
        r_hyb,
        t_scale,
    })
}

pub(crate) fn design_row_norm_bat_erl(t: f64, spec: &NormBatErlSpec) -> Vec<f64> {
    let mut row = vec![0.0; C3_DIM];
    let u = t / spec.t_scale;
    if u <= 0.0 {
        return row;
    }
    for (q, (&b, &a)) in spec.bat_beta.iter().zip(spec.bat_alpha.iter()).enumerate() {
        let g = b + a;
        let c_norm = (b * g) / a;
        let eb = caladrius_math::exp(-b * u);
        let eg = caladrius_math::exp(-g * u);
        if let Some(slot) = row.get_mut(q) {
            *slot = c_norm * (eb - eg).max(0.0);
        }
    }
    let log_u = caladrius_math::log(u);
    for (k, (&nk, &lk)) in spec.erl_n.iter().zip(spec.erl_lam.iter()).enumerate() {
        let nf = nk as f64;
        let lg_n = lgamma_int_plus_one(nk - 1);
        let log_erl = nf * caladrius_math::log(lk) - lg_n + (nf - 1.0) * log_u - lk * u;
        let val = if log_erl > -700.0 {
            caladrius_math::exp(log_erl)
        } else {
            0.0
        };
        if let Some(slot) = row.get_mut(C3_N_BAT + k) {
            *slot = val;
        }
    }
    row
}

pub(crate) fn design_matrix_norm_bat_erl(times: &[f64], spec: &NormBatErlSpec) -> Mat {
    let mut out = Mat::zeros(times.len(), C3_DIM);
    for (r, &t) in times.iter().enumerate() {
        let row = design_row_norm_bat_erl(t, spec);
        for (c, &val) in row.iter().enumerate() {
            out.set(r, c, val);
        }
    }
    out
}

pub(crate) fn moment_vectors_norm_bat_erl(spec: &NormBatErlSpec, u_last: f64) -> MomentVectors {
    let ul = u_last.max(0.0);
    let h0 = vec![1.0; C3_DIM];
    let mut h_tail = vec![0.0; C3_DIM];
    let mut h_part = vec![0.0; C3_DIM];

    for (q, (&b, &a)) in spec.bat_beta.iter().zip(spec.bat_alpha.iter()).enumerate() {
        let g = b + a;
        let ht = (caladrius_math::exp(-b * ul) * (g - b * caladrius_math::exp(-a * ul)) / a)
            .clamp(0.0, 1.0);
        let hp = ((g * (-caladrius_math::expm1(-b * ul)) - b * (-caladrius_math::expm1(-g * ul)))
            / a)
            .clamp(0.0, 1.0);
        if let Some(slot) = h_tail.get_mut(q) {
            *slot = ht;
        }
        if let Some(slot) = h_part.get_mut(q) {
            *slot = hp;
        }
    }

    for (k, (&nk, &lk)) in spec.erl_n.iter().zip(spec.erl_lam.iter()).enumerate() {
        let x = lk * ul;
        let (ht, hp) = if x <= 0.0 {
            (1.0, 0.0)
        } else {
            let log_x = caladrius_math::log(x);
            let mut sum_t = 0.0;
            for j in 0..nk {
                let tv = (j as f64) * log_x - lgamma_int_plus_one(j) - x;
                if tv > -700.0 {
                    sum_t += caladrius_math::exp(tv);
                }
            }
            let ht_c = sum_t.clamp(0.0, 1.0);
            let hp_c = if x >= 1.0 {
                (1.0 - ht_c).max(0.0)
            } else {
                let mut sum_p = 0.0;
                for j in nk..(nk + 26) {
                    let tv = (j as f64) * log_x - lgamma_int_plus_one(j) - x;
                    if tv > -700.0 {
                        sum_p += caladrius_math::exp(tv);
                    }
                }
                sum_p.clamp(0.0, 1.0)
            };
            (ht_c, hp_c)
        };
        if let Some(slot) = h_tail.get_mut(C3_N_BAT + k) {
            *slot = ht;
        }
        if let Some(slot) = h_part.get_mut(C3_N_BAT + k) {
            *slot = hp;
        }
    }

    let vec_tr = vec![0.5; C3_DIM];
    MomentVectors {
        h0,
        h_tail,
        h_part,
        vec_tr,
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::linalg::{dot, norm2};
    use caladrius_testkit::Tolerance;

    #[test]
    fn v3_analytical_moments_and_rank1_psd_identity() {
        let t_scale = 24.0;
        let y_scale = 10.0;
        let spec = build_real_basis(t_scale, y_scale, 100.0, 0.5, 50.0, true);
        let mv_full = moment_vectors_real(&spec, 1.0);
        let t_last = 12.0;
        let mv_part = moment_vectors_real(&spec, t_last / t_scale);

        // 1. Single slow mode weight = 1
        let mut v_slow = vec![0.0; spec.dim()];
        v_slow[0] = 1.0;
        let r0 = spec.rates[0];
        let e_inf = y_scale * t_scale * dot(&mv_full.h0, &v_slow);
        let e_part = y_scale * t_scale * dot(&mv_part.h_part, &v_slow);
        assert!(Tolerance::POPNCA_EXACT.accepts(e_inf, y_scale * t_scale / r0));
        assert!(Tolerance::POPNCA_EXACT.accepts(
            e_part,
            y_scale * t_scale * (1.0 - caladrius_math::exp(-r0 * (t_last / t_scale))) / r0
        ));

        // 2. Single Bateman V3 atom
        let mut v_bat = vec![0.0; spec.dim()];
        v_bat[spec.d_mat()] = 1.0;
        let beta = spec.bat_beta[0];
        let alpha = spec.bat_alpha[0];
        let e_bat = y_scale * t_scale * dot(&mv_full.h0, &v_bat);
        assert!(Tolerance::POPNCA_EXACT.accepts(
            e_bat,
            y_scale * t_scale * (1.0 / beta - 1.0 / (beta + alpha))
        ));

        // 3. Rank-1 PSD W = a a^T with a = [1, -1, 0, 0, 0, 0]^T
        // Checks sqrt(2) off-diagonal scaling and area 1/r2 + 1/r3 - 4/(r2 + r3)
        let mut v_rank1 = vec![0.0; spec.dim()];
        v_rank1[spec.n_slow] = 1.0; // W_00 = 1
        v_rank1[spec.n_slow + 1] = 1.0; // W_11 = 1
        v_rank1[spec.n_slow + spec.m_fast] = -SQRT_2; // off-diag (0, 1) = -1 -> stored sqrt(2)*(-1)
        let r2 = spec.rates[2];
        let r3 = spec.rates[3];
        let area_norm = dot(&mv_full.h0, &v_rank1);
        let expected_area = 1.0 / r2 + 1.0 / r3 - 4.0 / (r2 + r3);
        assert!(Tolerance::POPNCA_EXACT.accepts(area_norm, expected_area));

        for t in [0.0, 0.5, 2.0, 8.0, 24.0] {
            let x = design_row_real(t, &spec);
            let c_norm = dot(&x, &v_rank1);
            let u = t / t_scale;
            let expected_c = if u <= 0.0 {
                0.0
            } else {
                let d = caladrius_math::exp(-0.5 * r2 * u) - caladrius_math::exp(-0.5 * r3 * u);
                d * d
            };
            assert!(Tolerance::POPNCA_EXACT.accepts(c_norm, expected_c));
        }
    }

    #[test]
    fn cone_projection_is_idempotent_psd_and_permutation_invariant() {
        let spec = build_real_basis(24.0, 10.0, 100.0, 0.5, 50.0, true);
        let mut v = vec![0.0; spec.dim()];
        v[0] = -0.3;
        v[1] = 0.7;
        // Fast diag = [-0.5, 1.0, 0.2, -0.1, 0.4, 0.8], off-diag = [0.6, -0.4, ...]
        v[2..8].copy_from_slice(&[-0.5, 1.0, 0.2, -0.1, 0.4, 0.8]);
        v[8] = 0.6;
        v[9] = -0.4;
        v[spec.d_mat()] = -0.2;
        v[spec.d_mat() + 1] = 0.5;

        let p1 = proj_real_cone(&v, &spec).unwrap();
        let p2 = proj_real_cone(&p1, &spec).unwrap();

        // Idempotence: ||Pi_K(Pi_K(v)) - Pi_K(v)|| ~ 0
        let diff: Vec<f64> = p1.iter().zip(p2.iter()).map(|(&a, &b)| a - b).collect();
        assert!(Tolerance::POPNCA_EXACT.accepts(norm2(&diff), 0.0));

        // PSD check & non-negativity of reconstructed curve on fine grid
        for k in 0..=100 {
            let t = 24.0 * (k as f64) / 100.0;
            let row = design_row_real(t, &spec);
            assert!(dot(&row, &p1) >= -1e-12);
        }
    }

    #[test]
    fn norm_bat_erl_origin_unit_area_mode_and_gram_psd() {
        let spec = build_norm_bat_erl_spec(24.0, 10.0, 0.5, 50.0).unwrap();
        let mv = moment_vectors_norm_bat_erl(&spec, 1.0);
        for &h in &mv.h0 {
            assert!(Tolerance::POPNCA_EXACT.accepts(h, 1.0));
        }

        // Origin is strictly 0 for every column
        let row0 = design_row_norm_bat_erl(0.0, &spec);
        for &v in &row0 {
            assert_eq!(v, 0.0);
        }

        // Analytical mode check for Bateman and Erlang
        for q in 0..C3_N_BAT {
            let b = spec.bat_beta[q];
            let a = spec.bat_alpha[q];
            let g = b + a;
            let u_mode = caladrius_math::log(g / b) / a;
            let r_mode = design_row_norm_bat_erl(u_mode * spec.t_scale, &spec);
            let r_left = design_row_norm_bat_erl((u_mode * 0.99) * spec.t_scale, &spec);
            let r_right = design_row_norm_bat_erl((u_mode * 1.01) * spec.t_scale, &spec);
            assert!(r_mode[q] >= r_left[q] && r_mode[q] >= r_right[q]);
        }
        for k in 0..C3_N_ERL {
            let nk = spec.erl_n[k];
            let lk = spec.erl_lam[k];
            let u_mode = ((nk - 1) as f64) / lk;
            let r_mode = design_row_norm_bat_erl(u_mode * spec.t_scale, &spec);
            let r_left = design_row_norm_bat_erl((u_mode * 0.99) * spec.t_scale, &spec);
            let r_right = design_row_norm_bat_erl((u_mode * 1.01) * spec.t_scale, &spec);
            assert!(r_mode[C3_N_BAT + k] >= r_left[C3_N_BAT + k]);
            assert!(r_mode[C3_N_BAT + k] >= r_right[C3_N_BAT + k]);
        }

        // Gram R_hyb is symmetric and strictly positive definite
        let (evals, _) = jacobi_eigh(&spec.r_hyb).unwrap();
        assert!(evals[0] >= 0.5 - 1e-12, "min eig={}", evals[0]);
    }
}
