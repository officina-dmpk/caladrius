//! Stochastic Approximation Expectation-Maximization (SAEM; Delyon, Lavielle & Moulines 1999;
//! Kuhn & Lavielle 2005).
//!
//! Submodules:
//! - [`options`]: hyperparameters, strict validation, step-size/annealing schedules, and output types.
//! - [`mcmc`]: multi-kernel adaptive Metropolis–Hastings sampler (prior independence, multivariate
//!   random walk, component-wise 1D random walk, strictly frozen in `K2`).
//! - [`mstep`]: stochastic approximation sufficient statistics and exact/dedicated M-steps for
//!   exponential-family parameters, bounded QP, `IdentityLinear`, non-IIV structural parameters,
//!   and `combined` / `combined_sd` residual error models.
//! - [`importance`]: post-SAEM EBE centering (with `K2` empirical and prior fallbacks) and
//!   Student-t / Gaussian Importance Sampling (`OFV`, `ESS`, `MC-SE`, quality flags).
//! - [`fisher`]: stochastic Louis Fisher Information Matrix with exact adaptive partial whitening
//!   and shared covariance assembly (`sandwich`, `r`, `s`, delta-method SE/RSE, collapse flags).
//! - [`convergence`]: whether the last iterate is the maximum, and which variances are at 0.

pub(crate) mod convergence;
pub(crate) mod fisher;
pub(crate) mod importance;
pub(crate) mod mcmc;
pub(crate) mod mstep;
pub(crate) mod options;

use std::collections::BTreeMap;

use crate::linalg::Mat;
use crate::pop::covariance::{Counts, MatrixCovarianceInput, assemble_covariance};
use crate::pop::outer::Status;
use crate::pop::phi::{Params, Part};
use crate::pop::rng::{RNG_SPEC, Rng};
use crate::pop::saem::convergence::assess;
use crate::pop::saem::fisher::compute_louis_r_and_g;
use crate::pop::saem::importance::{IsOutput, K2EmpiricalAccumulator, evaluate_is_with_hook};
use crate::pop::saem::mcmc::McmcState;
use crate::pop::saem::mstep::{SaState, SaStepConfig, sa_and_m_step};
use crate::pop::saem::options::{SaemDiagnostics, SaemPhase, SaemTraceRow};
use crate::pop::{
    Method, PopAnswer, PopError, Setup, SubjectAnswer, diagnostics, error_keys, invalid,
};

/// Non-panicking box clamp matching `Layout::project` (`pop/phi.rs`).
///
/// Unlike `f64::clamp`, this never panics if `lo > hi` or either bound is `NaN`.
pub(crate) fn clamp_box(mut x: f64, lo: f64, hi: f64) -> f64 {
    if x < lo {
        x = lo;
    }
    if x > hi {
        x = hi;
    }
    x
}

/// Runs SAEM estimation (`evaluate_only == false`) or Importance Sampling evaluation at starting
/// parameters (`evaluate_only == true`, matching `POP-API-01` item 6).
pub(crate) fn run_saem(
    setup: &Setup,
    evaluate_only: bool,
    fail_inner: &dyn Fn(&str) -> bool,
) -> Result<PopAnswer, PopError> {
    let opts = setup
        .saem
        .as_ref()
        .ok_or_else(|| invalid("saem", "missing resolved SAEM options"))?;
    let layout = setup.layout();
    let q = setup.random_effects.len();
    let n = setup.n_observations();
    let m = setup.subjects.iter().filter(|s| !s.y.is_empty()).count();
    let mut rng = Rng::new(opts.seed);
    let mut params = setup.start.clone();

    let (mcmc_summary, trace, k2_empirical) = if evaluate_only {
        (None, Vec::new(), None)
    } else {
        let mut mcmc = McmcState::new(setup, &params, opts.n_chains)?;
        let mut sa = SaState::new(setup);
        let mut k2_acc = K2EmpiricalAccumulator::new(setup.subjects.len(), q);
        let names = layout.user_names(&setup.random_effects, error_keys(setup.error_model));
        let mut trace = Vec::new();

        mcmc.run_burn_in(setup, &params, opts.burn_in, opts.mcmc_steps, &mut rng)?;

        for k in 1..=opts.total_iterations() {
            let phase = opts.phase(k);
            let adapt = phase == SaemPhase::K1;
            let gamma = opts.step_size(k);
            let annealing_active = opts.annealing_active(k);
            let acceptance =
                mcmc.step_iteration(setup, &params, opts.mcmc_steps, adapt, &mut rng)?;

            if phase == SaemPhase::K2 {
                k2_acc.push_iteration(setup, &mcmc.particles);
            }

            sa_and_m_step(
                setup,
                &mcmc.particles,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma,
                    phase,
                    annealing_active,
                },
            )?;

            if opts.should_record_trace(k) {
                let parameters: BTreeMap<String, f64> = names
                    .iter()
                    .cloned()
                    .zip(layout.user_values(&params))
                    .collect();
                trace.push(SaemTraceRow {
                    iteration: k,
                    phase,
                    gamma,
                    annealing_active,
                    parameters,
                    acceptance,
                });
            }
        }

        let emp = k2_acc.finalize(setup, &params)?;
        (Some(mcmc.summary()), trace, Some(emp))
    };

    // Post-SAEM EBE centering and Importance Sampling marginal likelihood.
    let mut is_out = evaluate_is_with_hook(
        setup,
        &params,
        opts,
        k2_empirical.as_deref(),
        &mut rng,
        fail_inner,
    )?;

    // The marginal score and Hessian at the estimate, and what they say of it.
    let louis_at = |params: &Params, is_out: &IsOutput| {
        let mut phi = layout.phi(params);
        layout.project(&mut phi);
        let unbound: Vec<usize> = (0..phi.len())
            .filter(|&j| !layout.on_bound(&phi, j))
            .collect();
        let louis = compute_louis_r_and_g(setup, &layout, params, &unbound, is_out);
        let found = louis
            .as_ref()
            .map(|(r, g)| assess(&layout, &phi, &unbound, r, g));
        (louis, found)
    };
    let (mut louis, mut found) = if evaluate_only {
        (None, None)
    } else {
        louis_at(&params, &is_out)
    };
    // An error parameter whose maximum is at 0 only gets close to it: put it there, as FOCE does,
    // and evaluate the likelihood again. The other error parameter stays positive.
    let at_zero = found
        .as_ref()
        .filter(|f| f.converged())
        .map(|f| f.xi_at_zero.clone())
        .unwrap_or_default();
    if let [k] = at_zero.as_slice() {
        let other = params
            .xi
            .iter()
            .enumerate()
            .any(|(i, x)| i != *k && *x > 0.0);
        if let (true, Some(x)) = (other, params.xi.get_mut(*k)) {
            *x = 0.0;
            is_out = evaluate_is_with_hook(
                setup,
                &params,
                opts,
                k2_empirical.as_deref(),
                &mut rng,
                fail_inner,
            )?;
            (louis, found) = louis_at(&params, &is_out);
        }
    }

    let eval = is_out.to_evaluation();
    let mut subjects = Vec::with_capacity(setup.subjects.len());
    let mut missing_diag = Vec::new();
    for ((s, v), subj_is) in setup
        .subjects
        .iter()
        .zip(&eval.subjects)
        .zip(&is_out.subjects)
    {
        if s.y.is_empty() {
            subjects.push(SubjectAnswer {
                id: s.id.clone(),
                n_observations: 0,
                ofv: 0.0,
                eta_hat: None,
                eta_hat_reason: Some("no_observations".to_string()),
                newton_decrement: None,
                time: Vec::new(),
                y: Vec::new(),
                pred: Vec::new(),
                ipred: None,
                iwres: None,
                cwres_cholesky: None,
                cwres_diagonal: None,
            });
            continue;
        }
        if v.linearisation.is_none() {
            missing_diag.push(s.id.clone());
        }
        let d = diagnostics::subject_diagnostics(Method::Saem, setup.error_model, &params.xi, s, v);
        subjects.push(SubjectAnswer {
            id: s.id.clone(),
            n_observations: s.y.len(),
            ofv: subj_is.ofv,
            eta_hat: v.eta.clone(),
            eta_hat_reason: None,
            newton_decrement: v.decrement,
            time: d.time,
            y: d.y,
            pred: d.pred,
            ipred: d.ipred,
            iwres: d.iwres,
            cwres_cholesky: d.cwres_cholesky,
            cwres_diagonal: d.cwres_diagonal,
        });
    }

    let ofv = is_out.summary.ofv;
    let shrinkage = diagnostics::shrinkage(
        Method::Saem,
        setup.error_model,
        &params.xi,
        &params.omega(),
        &setup.subjects,
        &eval,
    );
    let diagnostics_note = (!missing_diag.is_empty()).then(|| {
        format!(
            "no PRED, IPRED, IWRES or CWRES for these subjects, whose prediction or linearisation is not finite at the estimate: {}",
            missing_diag.join(", ")
        )
    });

    let k_free = layout.len();
    let (aic, bic) = diagnostics::criteria(ofv, k_free, n);
    let (d_r, d_f) = diagnostics::bic_lme_counts(setup, &layout);
    let bic_lme = diagnostics::bic_lme(ofv, d_r, d_f, m, n);

    let saem_diag = SaemDiagnostics {
        seed: opts.seed,
        rng_spec: RNG_SPEC.to_string(),
        k1: opts.k1,
        k2: opts.k2,
        alpha: opts.alpha,
        n_chains: opts.n_chains,
        burn_in: opts.burn_in,
        mcmc_steps: opts.mcmc_steps,
        simulated_annealing: opts.simulated_annealing,
        ebe_fallbacks: is_out.ebe_fallbacks,
        predicted_ofv_decrease: found.as_ref().and_then(|f| f.predicted_decrease),
        mcmc: mcmc_summary,
        importance_sampling: is_out.summary.clone(),
        trace,
    };

    if evaluate_only {
        return Ok(PopAnswer {
            status: "evaluated".to_string(),
            method: Method::Saem,
            ofv_convention: setup.convention,
            ofv,
            n_subjects: m,
            n_observations: n,
            random_effects: setup.random_effects.clone(),
            xi_used: setup.xi_used.clone(),
            subjects,
            eta_shrinkage: shrinkage.eta,
            eps_shrinkage: shrinkage.eps,
            k: k_free,
            aic,
            bic,
            estimate: None,
            se: None,
            se_by_kind: None,
            covariance: None,
            iterations: None,
            trace: None,
            start: None,
            diagnostics_note,
            bic_lme,
            saem: Some(saem_diag),
        });
    }

    let mut phi_hat = layout.phi(&params);
    layout.project(&mut phi_hat);
    let on_bound = (0..phi_hat.len()).any(|j| layout.on_bound(&phi_hat, j));
    let fit_status = match &found {
        None => Status::NonFinite,
        Some(f) if !f.converged() => Status::MaxIterations,
        Some(_) if on_bound => Status::AtBound,
        Some(_) => Status::Converged,
    };

    let omega = params.omega();
    let start_omega = setup.start.omega();
    let sd_of = |mat: &Mat| -> Vec<f64> {
        (0..q)
            .map(|idx| caladrius_math::sqrt(mat.at(idx, idx)))
            .collect()
    };
    let counts = Counts {
        m,
        n,
        theta_free: layout
            .coords
            .iter()
            .filter(|c| c.part() == Part::Theta)
            .count(),
        omega_free: layout
            .coords
            .iter()
            .filter(|c| c.part() == Part::Omega)
            .count(),
        xi_free: layout
            .coords
            .iter()
            .filter(|c| c.part() == Part::Xi)
            .count(),
        omega_start_sd: sd_of(&start_omega),
        omega_sd: sd_of(&omega),
        eta_shrinkage: shrinkage.eta.clone(),
    };

    let (r_unbound, per_subject_g) = louis.unzip();
    let errors = assemble_covariance(MatrixCovarianceInput {
        setup,
        layout: &layout,
        phi: &phi_hat,
        status: fit_status,
        slow_convergence: false,
        printed: &setup.printed,
        counts: &counts,
        r_unbound,
        per_subject_g: per_subject_g.as_deref(),
        refine_r: None,
        held: found.map(|f| f.held),
    });

    let pairs = layout.correlation_pairs();
    let correlations = |kind: &str| -> Vec<Vec<Option<f64>>> {
        let mut out = vec![vec![None; q]; q];
        let values = errors.correlations_by_kind.get(kind).into_iter().flatten();
        for (&(i, j), v) in pairs.iter().zip(values) {
            for (a, b) in [(i, j), (j, i)] {
                if let Some(slot) = out.get_mut(a).and_then(|r| r.get_mut(b)) {
                    *slot = *v;
                }
            }
        }
        out
    };
    let se = errors
        .by_kind
        .get(&setup.printed)
        .map(|s| setup.standard_errors(&params, s, correlations(&setup.printed)));
    let se_by_kind = Some(
        errors
            .by_kind
            .iter()
            .map(|(kind, s)| {
                (
                    kind.clone(),
                    setup.standard_errors(&params, s, correlations(kind)),
                )
            })
            .collect(),
    );

    Ok(PopAnswer {
        status: fit_status.id().to_string(),
        method: Method::Saem,
        ofv_convention: setup.convention,
        ofv,
        n_subjects: m,
        n_observations: n,
        random_effects: setup.random_effects.clone(),
        xi_used: setup.xi_used.clone(),
        subjects,
        eta_shrinkage: shrinkage.eta,
        eps_shrinkage: shrinkage.eps,
        k: k_free,
        aic,
        bic,
        estimate: Some(setup.estimate(&params)),
        se,
        se_by_kind,
        covariance: Some(errors.block),
        iterations: Some(opts.total_iterations() as usize),
        trace: None,
        start: setup.start_record.clone(),
        diagnostics_note,
        bic_lme,
        saem: Some(saem_diag),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use caladrius_models::ModelId;
    use caladrius_testkit::{PopFitCase, load_pop_fit_case};

    use crate::Bounds;
    use crate::linalg::Mat;
    use crate::model::FitModel;
    use crate::pop::dense;
    use crate::pop::phi::Params;
    use crate::pop::rng::Rng;
    use crate::pop::saem::mcmc::{McmcState, lower_mul};
    use crate::pop::saem::mstep::{SaState, SaStepConfig, sa_and_m_step};
    use crate::pop::saem::options::{ResolvedSaemOptions, SaemOptions, SaemPhase};
    use crate::pop::{
        Method, ModelOptions, PopErrorCode, PopOptions, PopRequest, Setup, SubjectInput, run,
        run_with,
    };

    fn run_mini_saem(setup: &Setup, opts: &ResolvedSaemOptions) -> (Params, McmcState) {
        let mut params = setup.start.clone();
        let mut rng = Rng::new(opts.seed);
        let mut mcmc = McmcState::new(setup, &params, opts.n_chains).unwrap();
        let mut sa = SaState::new(setup);

        mcmc.run_burn_in(setup, &params, opts.burn_in, opts.mcmc_steps, &mut rng)
            .unwrap();

        for k in 1..=opts.total_iterations() {
            let phase = opts.phase(k);
            let adapt = phase == SaemPhase::K1;
            let _rates = mcmc
                .step_iteration(setup, &params, opts.mcmc_steps, adapt, &mut rng)
                .unwrap();
            sa_and_m_step(
                setup,
                &mcmc.particles,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: opts.step_size(k),
                    phase,
                    annealing_active: opts.annealing_active(k),
                },
            )
            .unwrap();
        }
        (params, mcmc)
    }

    fn request_from_fit_case(case: &PopFitCase, options: PopOptions) -> PopRequest {
        let m0 = &case.starts[0].model;
        let initial: BTreeMap<String, f64> = m0
            .theta
            .keys()
            .map(|k| (k.clone(), m0.theta_f64(k).unwrap()))
            .collect();
        let omega = m0.omega_f64().unwrap();
        let error_init = vec![m0.xi_f64("a").unwrap()];
        let subjects: Vec<SubjectInput> = case
            .subjects
            .iter()
            .map(|s| SubjectInput {
                id: s.id.clone(),
                dose: s.dose_f64().unwrap(),
                time: s.times_f64().unwrap(),
                y: s.y_f64().unwrap().into_iter().map(Some).collect(),
                duration: None,
            })
            .collect();
        PopRequest {
            model: Some(m0.name.clone()),
            initial,
            random_effects: Some(m0.random_effects.clone()),
            omega: Some(omega),
            omega_shape: Some(case.design.omega_shape.clone()),
            error_model: Some(m0.error_model.clone()),
            error_init: Some(error_init),
            model_options: ModelOptions {
                z_powers: m0.z_powers.clone(),
            },
            options,
            subjects: Some(subjects),
            ..PopRequest::default()
        }
    }

    #[test]
    fn integrated_mini_saem_identity_linear_block_additive_recovers_truth_and_is_bit_exact() {
        // Synthetic dataset: y_ij = 2.5 + 1.2 * t_ij + eta_i0 + t_ij * eta_i1 + eps_ij
        // True Omega = [[0.40, 0.14], [0.14, 0.25]], true a = 0.25 (a^2 = 0.0625).
        let true_t1 = 2.5;
        let true_t2 = 1.2;
        let mut true_om = Mat::zeros(2, 2);
        true_om.set(0, 0, 0.40);
        true_om.set(0, 1, 0.14);
        true_om.set(1, 0, 0.14);
        true_om.set(1, 1, 0.25);
        let true_l = dense::cholesky(&true_om).unwrap();
        let true_a = 0.25;
        let times = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];

        let mut sim_rng = Rng::new(987_654);
        let n_subj = 30_usize;
        let mut subjects = Vec::with_capacity(n_subj);
        for i in 0..n_subj {
            let z = [sim_rng.next_normal(), sim_rng.next_normal()];
            let eta = lower_mul(&true_l, &z);
            let y: Vec<Option<f64>> = times
                .iter()
                .map(|&t| {
                    let eps = true_a * sim_rng.next_normal();
                    Some(true_t1 + true_t2 * t + eta[0] + t * eta[1] + eps)
                })
                .collect();
            subjects.push(SubjectInput {
                id: format!("S{:02}", i + 1),
                dose: 1.0,
                time: times.to_vec(),
                y,
                duration: None,
            });
        }

        let req = PopRequest {
            model: Some("identity_linear".to_string()),
            initial: [("theta1".to_string(), 0.5), ("theta2".to_string(), 0.2)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["e1".to_string(), "e2".to_string()]),
            omega: Some(vec![vec![1.0, 0.0], vec![0.0, 1.0]]),
            omega_shape: Some("block".to_string()),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.8]),
            model_options: ModelOptions {
                z_powers: Some(vec![0, 1]),
            },
            options: PopOptions::default(),
            subjects: Some(subjects),
            ..PopRequest::default()
        };
        let setup = Setup::new(&req).unwrap();
        let opts = ResolvedSaemOptions::resolve(
            Some(123_456),
            Some(&SaemOptions {
                k1: Some(120),
                k2: Some(60),
                n_chains: Some(2),
                burn_in: Some(5),
                ..Default::default()
            }),
            n_subj,
        )
        .unwrap();

        let (p_a, m_a) = run_mini_saem(&setup, &opts);
        let (p_b, m_b) = run_mini_saem(&setup, &opts);

        assert_eq!(p_a.theta["theta1"].to_bits(), p_b.theta["theta1"].to_bits());
        assert_eq!(p_a.theta["theta2"].to_bits(), p_b.theta["theta2"].to_bits());
        assert_eq!(p_a.xi[0].to_bits(), p_b.xi[0].to_bits());
        for i in 0..2 {
            for j in 0..2 {
                assert_eq!(
                    p_a.omega().at(i, j).to_bits(),
                    p_b.omega().at(i, j).to_bits()
                );
            }
        }
        assert_eq!(m_a.tau_mv.to_bits(), m_b.tau_mv.to_bits());

        let om_hat = p_a.omega();
        let a_hat = caladrius_math::sqrt(p_a.xi[0]);
        assert!((p_a.theta["theta1"] - true_t1).abs() < 0.35);
        assert!((p_a.theta["theta2"] - true_t2).abs() < 0.25);
        assert!((om_hat.at(0, 0) - 0.40).abs() < 0.20);
        assert!((om_hat.at(1, 1) - 0.25).abs() < 0.12);
        assert!(om_hat.at(0, 1) > 0.0);
        assert!((a_hat - true_a).abs() < 0.06);
    }

    #[test]
    fn integrated_mini_saem_pk1_oral_non_iiv_ka_combined_recovers_truth_and_is_bit_exact() {
        let true_cl = 1.5;
        let true_v = 12.0;
        let true_ka = 1.6;
        let true_sd_cl = 0.25;
        let true_sd_v = 0.20;
        let true_a = 0.15;
        let true_b = 0.08;
        let times = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 12.0];

        let mut sim_rng = Rng::new(42_424);
        let n_subj = 24_usize;
        let mut subjects = Vec::with_capacity(n_subj);
        for i in 0..n_subj {
            let eta_cl = true_sd_cl * sim_rng.next_normal();
            let eta_v = true_sd_v * sim_rng.next_normal();
            let p_ind: BTreeMap<String, f64> = [
                ("cl".to_string(), true_cl * caladrius_math::exp(eta_cl)),
                ("v".to_string(), true_v * caladrius_math::exp(eta_v)),
                ("ka".to_string(), true_ka),
            ]
            .into_iter()
            .collect();
            let pred = ModelId::Oral1.predict(100.0, &p_ind, &times).unwrap();
            let y: Vec<Option<f64>> = pred
                .iter()
                .map(|&f| {
                    let sd = caladrius_math::sqrt(true_a * true_a + true_b * true_b * f * f);
                    Some((f + sd * sim_rng.next_normal()).max(0.05))
                })
                .collect();
            subjects.push(SubjectInput {
                id: format!("O{:02}", i + 1),
                dose: 100.0,
                time: times.to_vec(),
                y,
                duration: None,
            });
        }

        let req = PopRequest {
            model: Some("pk1.oral_1".to_string()),
            initial: [
                ("cl".to_string(), 0.9),
                ("v".to_string(), 18.0),
                ("ka".to_string(), 0.8),
            ]
            .into_iter()
            .collect(),
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(vec![vec![0.25, 0.0], vec![0.0, 0.25]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("combined".to_string()),
            error_init: Some(vec![0.5, 0.2]),
            options: PopOptions::default(),
            subjects: Some(subjects),
            ..PopRequest::default()
        };
        let setup = Setup::new(&req).unwrap();
        let opts = ResolvedSaemOptions::resolve(
            Some(77_777),
            Some(&SaemOptions {
                k1: Some(120),
                k2: Some(60),
                n_chains: Some(2),
                burn_in: Some(5),
                ..Default::default()
            }),
            n_subj,
        )
        .unwrap();

        let (p_a, _) = run_mini_saem(&setup, &opts);
        let (p_b, _) = run_mini_saem(&setup, &opts);

        for key in ["cl", "v", "ka"] {
            assert_eq!(p_a.theta[key].to_bits(), p_b.theta[key].to_bits(), "{key}");
        }
        assert_eq!(p_a.xi[0].to_bits(), p_b.xi[0].to_bits());
        assert_eq!(p_a.xi[1].to_bits(), p_b.xi[1].to_bits());
        assert_eq!(
            p_a.omega().at(0, 0).to_bits(),
            p_b.omega().at(0, 0).to_bits()
        );
        assert_eq!(
            p_a.omega().at(1, 1).to_bits(),
            p_b.omega().at(1, 1).to_bits()
        );

        let cl_hat = p_a.theta["cl"];
        let v_hat = p_a.theta["v"];
        let ka_hat = p_a.theta["ka"];
        let a_hat = caladrius_math::sqrt(p_a.xi[0]);
        let b_hat = caladrius_math::sqrt(p_a.xi[1]);
        assert!((cl_hat - true_cl).abs() / true_cl < 0.20);
        assert!((v_hat - true_v).abs() / true_v < 0.20);
        assert!((ka_hat - true_ka).abs() / true_ka < 0.20);
        assert!((a_hat - true_a).abs() < 0.15);
        assert!((b_hat - true_b).abs() < 0.06);
    }

    #[test]
    fn full_pop_run_saem_on_exact_interior_and_boundary_cases_and_bit_exact_determinism() {
        for case_id in [
            "fit_q1_h38",
            "fit_q2_block",
            "fit_q1_boundary",
            "fit_q2_block_boundary",
        ] {
            let case = load_pop_fit_case(case_id).unwrap();
            let exact_ofv: f64 = case.expected.ofv_full.parse().unwrap();
            let req = request_from_fit_case(
                &case,
                PopOptions {
                    method: Some("saem".to_string()),
                    seed: Some(123_456),
                    saem: Some(SaemOptions {
                        k1: Some(150),
                        k2: Some(100),
                        n_chains: Some(3),
                        burn_in: Some(5),
                        is_draws: Some(2_000),
                        is_proposal: Some("student_t".to_string()),
                        is_df: Some(5),
                        trace_stride: Some(25),
                        ..Default::default()
                    }),
                    ..PopOptions::default()
                },
            );

            let ans = run(&req).unwrap();
            assert_eq!(ans.method, Method::Saem, "{case_id}");
            // 150 + 100 iterations leave the block boundary case 0.44 above the exact OFV.
            let (status, most) = match case_id {
                "fit_q2_block_boundary" => ("max_iterations", 1.5),
                _ => ("converged", 0.25),
            };
            assert_eq!(ans.status, status, "{case_id}");
            assert!((ans.ofv - exact_ofv).abs() < most, "{case_id}");
            assert!(ans.trace.is_none(), "{case_id} FOCE trace must be None");
            assert_eq!(ans.iterations, Some(250));
            assert!(ans.start.is_some());
            assert!(ans.estimate.is_some());
            assert!(ans.se.is_some());
            assert!(ans.se_by_kind.is_some());
            assert!(ans.bic_lme.is_some());

            let cov = ans.covariance.as_ref().unwrap();
            assert!(
                !cov.flags.contains(&"slow_convergence".to_string()),
                "{case_id}: SAEM must never emit slow_convergence"
            );

            let saem_diag = ans.saem.as_ref().unwrap();
            assert_eq!(saem_diag.seed, 123_456);
            assert_eq!(saem_diag.rng_spec, "splitmix64-box-muller-v1");
            assert_eq!(saem_diag.k1, 150);
            assert_eq!(saem_diag.k2, 100);
            assert!(saem_diag.mcmc.is_some());

            // Bit-exact OFV consistency: PopAnswer.ofv == sum(subjects.ofv) == saem.importance_sampling.ofv.
            let sum_subj_ofv: f64 = ans.subjects.iter().map(|s| s.ofv).sum();
            assert_eq!(
                ans.ofv.to_bits(),
                saem_diag.importance_sampling.ofv.to_bits()
            );
            assert_eq!(ans.ofv.to_bits(), sum_subj_ofv.to_bits());
            assert!(
                (ans.ofv - exact_ofv).abs() < 1.5,
                "{case_id}: saem ofv={} exact={exact_ofv}",
                ans.ofv
            );

            // Trace stride=25 must always retain first & last of K1 (1, 150) and K2 (151, 250).
            let iters: Vec<u32> = saem_diag.trace.iter().map(|r| r.iteration).collect();
            for must_have in [1_u32, 150, 151, 250] {
                assert!(
                    iters.contains(&must_have),
                    "{case_id}: trace missing iteration {must_have}: {iters:?}"
                );
            }
            assert_eq!(saem_diag.trace.first().unwrap().phase, SaemPhase::K1);
            assert_eq!(saem_diag.trace.last().unwrap().phase, SaemPhase::K2);

            // Diagnostics populated for every active subject.
            for s in &ans.subjects {
                assert!(s.eta_hat.is_some());
                assert_eq!(s.pred.len(), s.n_observations);
                assert_eq!(s.ipred.as_ref().unwrap().len(), s.n_observations);
                assert_eq!(s.iwres.as_ref().unwrap().len(), s.n_observations);
                assert_eq!(s.cwres_cholesky.as_ref().unwrap().len(), s.n_observations);
                assert_eq!(s.cwres_diagonal.as_ref().unwrap().len(), s.n_observations);
            }
            assert_eq!(ans.eta_shrinkage.len(), ans.random_effects.len());
            assert!(ans.eps_shrinkage.is_some());

            // Bit-exact determinism check on `fit_q2_block`.
            if case_id == "fit_q2_block" {
                let ans2 = run(&req).unwrap();
                assert_eq!(ans.ofv.to_bits(), ans2.ofv.to_bits());
                assert_eq!(
                    ans.bic_lme.unwrap().to_bits(),
                    ans2.bic_lme.unwrap().to_bits()
                );
                let json1 = serde_json::to_string(&ans).unwrap();
                let json2 = serde_json::to_string(&ans2).unwrap();
                assert_eq!(json1, json2, "SAEM serialized JSON must be byte-identical");
            }
        }
    }

    #[test]
    fn full_pop_run_saem_catalogue_non_iiv_combined_sd_fixed_bounds_and_ebe_fallback() {
        let times = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
        let mut sim_rng = Rng::new(314_159);
        let mut subjects = Vec::new();
        for i in 0..12 {
            let eta_cl = 0.2 * sim_rng.next_normal();
            let eta_v = 0.15 * sim_rng.next_normal();
            let p_ind: BTreeMap<String, f64> = [
                ("cl".to_string(), 1.6 * caladrius_math::exp(eta_cl)),
                ("v".to_string(), 14.0 * caladrius_math::exp(eta_v)),
                ("ka".to_string(), 1.5),
            ]
            .into_iter()
            .collect();
            let pred = ModelId::Oral1.predict(100.0, &p_ind, &times).unwrap();
            let y: Vec<Option<f64>> = pred
                .iter()
                .map(|&f| {
                    let sd = 0.12 + 0.06 * f.abs();
                    Some((f + sd * sim_rng.next_normal()).max(0.05))
                })
                .collect();
            subjects.push(SubjectInput {
                id: format!("P{:02}", i + 1),
                dose: 100.0,
                time: times.to_vec(),
                y,
                duration: None,
            });
        }

        // CombinedSd with non-IIV `ka` bounded and `a` fixed.
        let mut req = PopRequest {
            model: Some("pk1.oral_1".to_string()),
            initial: [
                ("cl".to_string(), 1.0),
                ("v".to_string(), 20.0),
                ("ka".to_string(), 0.9),
            ]
            .into_iter()
            .collect(),
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(vec![vec![0.16, 0.0], vec![0.0, 0.16]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("combined_sd".to_string()),
            error_init: Some(vec![0.12, 0.15]),
            fixed: BTreeMap::from([("a".to_string(), 0.12)]),
            bounds: BTreeMap::from([(
                "ka".to_string(),
                Bounds {
                    lower: Some(0.3),
                    upper: Some(4.0),
                },
            )]),
            options: PopOptions {
                method: Some("saem".to_string()),
                seed: Some(42_001),
                saem: Some(SaemOptions {
                    k1: Some(80),
                    k2: Some(40),
                    n_chains: Some(2),
                    burn_in: Some(3),
                    is_draws: Some(1_000),
                    ..Default::default()
                }),
                ..PopOptions::default()
            },
            subjects: Some(subjects.clone()),
            ..PopRequest::default()
        };

        let ans = run(&req).unwrap();
        let est = ans.estimate.as_ref().unwrap();
        assert_eq!(est.xi["a"], 0.12, "fixed a must remain unchanged");
        assert!(est.theta["ka"] >= 0.3 && est.theta["ka"] <= 4.0);
        assert!(ans.se.as_ref().unwrap().xi["a"].is_none());
        assert!(ans.covariance.as_ref().unwrap().r.matrix.is_some());

        // Trigger EBE fallback on P03 via `run_with` and verify fallback counters & K2 fallback.
        let ans_fb = run_with(&req, &|id| id == "P03").unwrap();
        let sd_fb = ans_fb.saem.as_ref().unwrap();
        assert_eq!(sd_fb.ebe_fallbacks, 1);
        assert!(sd_fb.importance_sampling.per_subject[2].ebe_fallback);
        assert!(!sd_fb.importance_sampling.per_subject[0].ebe_fallback);
        assert!(ans_fb.subjects[2].newton_decrement.is_none());
        assert!(ans_fb.subjects[0].newton_decrement.is_some());

        // Combined error model too.
        req.error_model = Some("combined".to_string());
        req.fixed.clear();
        let ans_comb = run(&req).unwrap();
        assert!(ans_comb.estimate.is_some());
        assert!(ans_comb.bic_lme.is_some());
    }

    #[test]
    fn evaluate_only_saem_matches_pop_api_01_option_1_contract() {
        let case = load_pop_fit_case("fit_q1_h38").unwrap();
        let req = request_from_fit_case(
            &case,
            PopOptions {
                method: Some("saem".to_string()),
                evaluate_only: true,
                seed: Some(999),
                saem: Some(SaemOptions {
                    is_draws: Some(1_000),
                    is_proposal: Some("gaussian".to_string()),
                    ..Default::default()
                }),
                ..PopOptions::default()
            },
        );
        let ans = run(&req).unwrap();
        assert_eq!(ans.status, "evaluated");
        assert_eq!(ans.method, Method::Saem);
        assert!(ans.estimate.is_none());
        assert!(ans.se.is_none());
        assert!(ans.se_by_kind.is_none());
        assert!(ans.covariance.is_none());
        assert!(ans.iterations.is_none());
        assert!(ans.start.is_none());
        assert!(ans.trace.is_none());
        assert!(ans.bic_lme.is_some());
        assert!(ans.aic.is_some());
        assert!(ans.bic.is_some());

        let saem_diag = ans.saem.as_ref().unwrap();
        assert!(saem_diag.mcmc.is_none());
        assert!(saem_diag.trace.is_empty());
        assert_eq!(
            ans.ofv.to_bits(),
            saem_diag.importance_sampling.ofv.to_bits()
        );

        // Serialized JSON omits `mcmc`, `trace`, `estimate`, `se`, `covariance`, etc.
        let val = serde_json::to_value(&ans).unwrap();
        let obj = val.as_object().unwrap();
        for omitted in [
            "estimate",
            "se",
            "se_by_kind",
            "covariance",
            "iterations",
            "start",
            "trace",
        ] {
            assert!(
                !obj.contains_key(omitted),
                "evaluate_only must omit {omitted}"
            );
        }
        let saem_obj = obj["saem"].as_object().unwrap();
        assert!(!saem_obj.contains_key("mcmc"));
        assert!(!saem_obj.contains_key("trace"));
    }

    #[test]
    fn refusals_for_saem_options_on_foce_fo_and_unknown_method() {
        let case = load_pop_fit_case("fit_q1_h38").unwrap();
        for method in [None, Some("foce_i"), Some("foce"), Some("fo")] {
            let req_seed = request_from_fit_case(
                &case,
                PopOptions {
                    method: method.map(str::to_string),
                    seed: Some(42),
                    ..PopOptions::default()
                },
            );
            let err_s = run(&req_seed).expect_err("seed on non-saem must be refused");
            assert_eq!(err_s.code, PopErrorCode::InvalidOption);
            assert!(err_s.message.contains("seed"), "msg={}", err_s.message);

            let req_saem = request_from_fit_case(
                &case,
                PopOptions {
                    method: method.map(str::to_string),
                    saem: Some(SaemOptions::default()),
                    ..PopOptions::default()
                },
            );
            let err_o = run(&req_saem).expect_err("saem options on non-saem must be refused");
            assert_eq!(err_o.code, PopErrorCode::InvalidOption);
            assert!(err_o.message.contains("saem"), "msg={}", err_o.message);
        }

        // Unknown method names `method`.
        let req_bad = request_from_fit_case(
            &case,
            PopOptions {
                method: Some("laplace_mc".to_string()),
                ..PopOptions::default()
            },
        );
        let err_m = run(&req_bad).expect_err("unknown method must be refused");
        assert_eq!(err_m.code, PopErrorCode::InvalidOption);
        assert!(err_m.message.contains("method"), "msg={}", err_m.message);
    }

    #[test]
    fn foce_and_fo_json_serialization_omits_seed_saem_and_bic_lme_keys() {
        let opts_json = serde_json::to_value(PopOptions::default()).unwrap();
        let opts_obj = opts_json.as_object().unwrap();
        assert!(!opts_obj.contains_key("seed"));
        assert!(!opts_obj.contains_key("saem"));

        let case = load_pop_fit_case("fit_q1_h38").unwrap();
        for method in ["foce_i", "foce", "fo"] {
            let req = request_from_fit_case(
                &case,
                PopOptions {
                    method: Some(method.to_string()),
                    evaluate_only: true,
                    ..PopOptions::default()
                },
            );
            let ans = run(&req).unwrap();
            assert!(ans.bic_lme.is_none(), "{method}");
            assert!(ans.saem.is_none(), "{method}");
            let json = serde_json::to_value(&ans).unwrap();
            let obj = json.as_object().unwrap();
            assert!(!obj.contains_key("bic_lme"), "{method} leaked bic_lme");
            assert!(!obj.contains_key("saem"), "{method} leaked saem");
        }
    }

    #[test]
    fn bounded_iiv_log_theta_inward_ulp_bounds_report_at_bound_and_preserve_all_other_ses() {
        // Reproduces Defect C1-1 on a 12-subject noisy `pk1.iv_bolus` cohort (true cl=1.5, v=12.0,
        // sd_cl=0.20, sd_v=0.15, a=0.20) for BOTH inward-rounding bounds:
        // - upper bound `cl <= 0.3` (`exp(log(0.3)) < 0.3` by 1 ULP)
        // - lower bound `cl >= 2.6` (`exp(log(2.6)) > 2.6` by 1 ULP)
        // across both diagonal and block Omega.
        let times = [0.5, 1.0, 2.0, 4.0, 8.0, 12.0];
        let mut sim_rng = Rng::new(202_612);
        let mut subjects = Vec::with_capacity(12);
        for i in 0..12 {
            let eta_cl = 0.20 * sim_rng.next_normal();
            let eta_v = 0.15 * sim_rng.next_normal();
            let p_ind: BTreeMap<String, f64> = [
                ("cl".to_string(), 1.5 * caladrius_math::exp(eta_cl)),
                ("v".to_string(), 12.0 * caladrius_math::exp(eta_v)),
            ]
            .into_iter()
            .collect();
            let pred = ModelId::IvBolus.predict(100.0, &p_ind, &times).unwrap();
            let y: Vec<Option<f64>> = pred
                .iter()
                .map(|&f| Some((f + 0.20 * sim_rng.next_normal()).max(0.05)))
                .collect();
            subjects.push(SubjectInput {
                id: format!("B{:02}", i + 1),
                dose: 100.0,
                time: times.to_vec(),
                y,
                duration: None,
            });
        }

        let cases = [
            (
                "diag_cl_le_0.3",
                false,
                0.25,
                Bounds {
                    lower: None,
                    upper: Some(0.3),
                },
                0.3_f64,
            ),
            (
                "diag_cl_ge_2.6",
                false,
                3.0,
                Bounds {
                    lower: Some(2.6),
                    upper: None,
                },
                2.6_f64,
            ),
            (
                "block_cl_le_0.3",
                true,
                0.25,
                Bounds {
                    lower: None,
                    upper: Some(0.3),
                },
                0.3_f64,
            ),
            (
                "block_cl_ge_2.6",
                true,
                3.0,
                Bounds {
                    lower: Some(2.6),
                    upper: None,
                },
                2.6_f64,
            ),
        ];

        for (label, block, start_cl, cl_bounds, expected_cl) in cases {
            let omega = if block {
                vec![vec![0.10, 0.02], vec![0.02, 0.08]]
            } else {
                vec![vec![0.10, 0.0], vec![0.0, 0.08]]
            };
            let req = PopRequest {
                model: Some("pk1.iv_bolus".to_string()),
                initial: [("cl".to_string(), start_cl), ("v".to_string(), 10.0)]
                    .into_iter()
                    .collect(),
                random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
                omega: Some(omega),
                omega_shape: Some(if block { "block" } else { "diagonal" }.to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.3]),
                bounds: BTreeMap::from([("cl".to_string(), cl_bounds)]),
                options: PopOptions {
                    method: Some("saem".to_string()),
                    seed: Some(12_345),
                    saem: Some(SaemOptions {
                        k1: Some(60),
                        k2: Some(30),
                        n_chains: Some(2),
                        burn_in: Some(3),
                        is_draws: Some(2_000),
                        ..Default::default()
                    }),
                    ..PopOptions::default()
                },
                subjects: Some(subjects.clone()),
                ..PopRequest::default()
            };

            let ans = run(&req).unwrap();
            assert_eq!(ans.status, "at_bound", "{label}: expected status at_bound");
            let est = ans.estimate.as_ref().unwrap();
            assert_eq!(
                est.theta["cl"].to_bits(),
                expected_cl.to_bits(),
                "{label}: est.theta[cl] must be exact bound {expected_cl}"
            );

            let cov = ans.covariance.as_ref().unwrap();
            assert!(
                cov.flags.contains(&"at_bound".to_string()),
                "{label}: cov.flags must contain at_bound, got {:?}",
                cov.flags
            );
            assert!(
                cov.r.matrix.is_some(),
                "{label}: cov.r.matrix must be Some (not singular), nc={:?}",
                cov.r.nc
            );
            assert!(
                cov.r.nc.is_empty(),
                "{label}: cov.r.nc must be empty, got {:?}",
                cov.r.nc
            );

            let se = ans.se.as_ref().unwrap();
            assert!(
                se.theta["cl"].is_none(),
                "{label}: bounded cl must have SE None"
            );
            assert!(
                se.theta["v"].is_some_and(|x| x.is_finite() && x > 0.0),
                "{label}: SE(v) must be finite positive, got {:?}",
                se.theta["v"]
            );
            assert!(
                se.xi["a"].is_some_and(|x| x.is_finite() && x > 0.0),
                "{label}: SE(a) must be finite positive, got {:?}",
                se.xi["a"]
            );
            assert_eq!(se.omega_diagonal.len(), 2);
            for (name, diag_se) in &se.omega_diagonal {
                assert!(
                    diag_se.is_some_and(|x| x.is_finite() && x > 0.0),
                    "{label}: SE(omega[{name},{name}]) must be finite positive, got {diag_se:?}"
                );
            }
        }
    }
}
