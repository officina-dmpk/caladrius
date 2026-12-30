//! Mubble subject and group influence diagnostics of a converged population fit: an exact partition,
//! a one-step screen, and real leave-out refits of the subjects the screen ranks first.
//!
//! Exact: the per-subject partition of the OFV, of the outer score $g = \sum_i g_i$ and of the
//! outer Hessian $H = \sum_i H_i$ at the estimate, and the leverage $\operatorname{tr}(H^{-1} H_i)$.
//! The score and the Hessian are the finite differences of the fit; their partition holds in exact
//! arithmetic and, in floating point, to the rounding of those differences.
//!
//! Screen (`screen`, POP-INF-04 to -07): the leave-out shift $\delta_{-G} = -H_{-G}^{-1} g_{-G}$, with
//! $H_{-G} = H - H_G$ and $g_{-G} = g - g_G$, is one Newton step from the full-data estimate towards
//! the leave-out estimate, built from the derivatives of the full-data fit alone. DFBETA, Cook's
//! distance and the change of the remaining cohort's OFV derive from it. It is a one-step
//! approximation used to decide what to refit, not an estimate of what a refit gives: it is off by
//! large factors for the most influential subject (POP-INF-11).
//!
//! Refit (`refit`, POP-INF-12): for the `refit_top` subjects with the largest predicted drop of the
//! remaining cohort's OFV, and for every group, the model is fitted again without them, from the
//! full-data estimate and modes, with the same method, options, fixed values and bounds. Its DFBETA,
//! Cook's distance and OFV change use the same formulas as the screen, on the real shift.
//!
//! The screen assumes $g = 0$ at the estimate, so only a converged fit is accepted.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::linalg::Mat;

use super::checks;
use super::data::Subject;
use super::evaluation::{Evaluation, Failure, Settings};
use super::outer::{Problem, Status, spd_inverse};
use super::phi::{Layout, Part, at, put};
use super::{
    Method, OfvConvention, PopError, PopRequest, Setup, error_keys, inner, invalid, not_converged,
};

/// The number of subjects refitted when the request does not say (POP-INF-12, `assumed`).
pub const DEFAULT_REFIT_TOP: usize = 3;

/// Which real leave-out refits to run (POP-INF-12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefitPlan {
    /// The number of subjects to refit, taken in the order of the screen's predicted drop of the
    /// remaining cohort's OFV; capped at the number of fitted subjects; 0 refits no subject.
    pub top: usize,
    /// Refit without each requested group.
    pub groups: bool,
}

impl Default for RefitPlan {
    fn default() -> Self {
        Self {
            top: DEFAULT_REFIT_TOP,
            groups: true,
        }
    }
}

/// Request for subject-level and group-level Mubble influence diagnostics.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InfluenceRequest {
    /// Population model specification and data (same contract as [`PopRequest`]).
    pub request: PopRequest,
    /// Named cohorts of subject identifiers for exact additive group receipts and one-step
    /// leave-group-out approximations (e.g. site, arm, subgroup, period).
    #[serde(default)]
    pub groups: BTreeMap<String, Vec<String>>,
}

/// Complete influence answer for every fitted subject and every requested group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InfluenceAnswer {
    /// Status of the underlying fit: `converged` or `at_bound` (any other status is refused).
    pub status: String,
    /// Approximation used for the likelihood (`foce_i`, `foce`, or `fo`).
    pub method: Method,
    /// OFV convention (`full` or `no_2pi`).
    pub ofv_convention: OfvConvention,
    /// Population objective value in `ofv_convention`.
    pub ofv: f64,
    /// Number of fitted subjects.
    pub n_subjects: usize,
    /// Total number of observations used across fitted subjects.
    pub n_observations: usize,
    /// Number of free coordinates in $\phi$ not sitting on a bound ($d$).
    pub free_parameters: usize,
    /// Sum of subject leverages $\sum_i \operatorname{tr}(H^{-1} H_i)$, equal to `free_parameters`
    /// (to the rounding of the finite-difference Hessian) when the full Hessian $H$ is strictly
    /// positive definite; `null` otherwise.
    pub total_leverage: Option<f64>,
    /// Fitted population parameters on the user scale.
    pub parameters: BTreeMap<String, f64>,
    /// Per-subject Mubble influence diagnostics, in dataset order.
    pub subjects: Vec<SubjectInfluence>,
    /// Exact additive receipts, the one-step screen and the real refit of each requested group.
    pub groups: BTreeMap<String, GroupReceipt>,
    /// The ids of the subjects that were refitted, in the order of the ranking (largest predicted
    /// drop of the remaining cohort's OFV first, POP-INF-12).
    pub refit_ranking: Vec<String>,
}

/// The one-step screen of a leave-out (POP-INF-04 to -07): an approximation used to decide which
/// subject or group to refit, not an estimate of what the refit gives (POP-INF-11).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OneStepScreen {
    /// One-step approximation of the leave-out shift $\theta_{-G} - \theta$ in user units (the
    /// estimate without the subjects minus the estimate with them); `null` when no free parameter
    /// exists, the removed set is empty or holds every fitted subject, or neither $H_{-G}$ nor $H$
    /// is SPD.
    pub dfbeta: Option<BTreeMap<String, f64>>,
    /// Cook's distance of the one-step shift, $\delta^\top \mathrm{Cov}^{-1} \delta / d =
    /// \delta^\top H \delta / (2d)$, with $\mathrm{Cov} = 2 H^{-1}$ ($H$ the Hessian of the OFV).
    pub cook_distance: Option<f64>,
    /// Predicted change of the remaining cohort's OFV, from the full estimate to the one-step
    /// shift: $g_{-G}^\top \delta + \frac{1}{2}\delta^\top H_{-G} \delta$ (not positive when
    /// $H_{-G}$ is SPD).
    pub delta_ofv: Option<f64>,
    /// True when $H_{-G} = H - H_G$ was not SPD and the fallback step $-H^{-1} g_{-G}$, with the
    /// full-data $H$, was used instead.
    pub regularized: bool,
}

/// A real leave-out refit (POP-INF-12): the model fitted again without the subject or the group,
/// from the full-data estimate. The numbers are null unless `status` is `converged` or `at_bound`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeaveOutRefit {
    /// The status of the refit (a status of the fit, or the code of the refusal of the reduced
    /// cohort, such as `too_few_subjects`).
    pub status: String,
    /// Outer iterations of the refit.
    pub iterations: usize,
    /// The refit estimate minus the full estimate, in user units.
    pub dfbeta: Option<BTreeMap<String, f64>>,
    /// Cook's distance of the real shift of $\phi$ on the free coordinates of the full fit,
    /// $\Delta^\top H \Delta / (2d)$, the screen's formula.
    pub cook_distance: Option<f64>,
    /// The remaining cohort's OFV at the refit minus at the full estimate (not positive), the
    /// screen's `delta_ofv` observed.
    pub delta_ofv: Option<f64>,
    /// The remaining cohort's OFV at the refit, in `ofv_convention`.
    pub ofv: Option<f64>,
}

/// Mubble influence metrics for a single subject: the exact partition, the screen and the refit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubjectInfluence {
    /// Subject identifier.
    pub id: String,
    /// Observations used for this subject.
    pub n_observations: usize,
    /// Subject contribution $\mathrm{OFV}_i$ in `ofv_convention` ($\sum_i \mathrm{OFV}_i = \mathrm{OFV}$).
    pub ofv: f64,
    /// Euclidean norm $\|g_{i,\text{free}}\|_2$ of the subject's outer score vector.
    pub score_norm: f64,
    /// Subject leverage $\operatorname{tr}(H^{-1} H_i)$; `null` when $H$ is not positive definite.
    pub leverage: Option<f64>,
    /// The one-step screen of leaving this subject out.
    pub screen: OneStepScreen,
    /// The real refit without this subject; `null` when the subject is not among the first
    /// `refit_top` of `refit_ranking`.
    pub refit: Option<LeaveOutRefit>,
}

/// Exact additive contribution receipt, one-step screen and real refit of leaving a cohort out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupReceipt {
    /// Subject identifiers belonging to this group, in the order requested.
    pub subjects: Vec<String>,
    /// Number of subjects in this group.
    pub n_subjects: usize,
    /// Observations contributed by this group.
    pub n_observations: usize,
    /// Exact sum $\sum_{i \in G} \mathrm{OFV}_i$ in `ofv_convention`.
    pub ofv: f64,
    /// Fraction $\mathrm{OFV}_G / \mathrm{OFV}$ when total $\mathrm{OFV}$ is finite and non-zero.
    pub ofv_share: Option<f64>,
    /// Euclidean norm $\|g_{G,\text{free}}\|_2$ of the summed outer score over $G$.
    pub score_norm: f64,
    /// Group leverage $\sum_{i \in G} \operatorname{tr}(H^{-1} H_i) = \operatorname{tr}(H^{-1} H_G)$.
    pub leverage: Option<f64>,
    /// Effective parameter share $\operatorname{leverage}_G / d$ carried by this group.
    pub dimension_share: Option<f64>,
    /// The one-step screen of leaving the group out.
    pub screen: OneStepScreen,
    /// The real refit without the group; `null` when `refit_groups` is false, the group is empty or
    /// holds every fitted subject, or no parameter is free.
    pub refit: Option<LeaveOutRefit>,
}

struct DowndateContext<'a> {
    n_subjects: usize,
    d: usize,
    phi: &'a [f64],
    free: &'a [usize],
    layout: &'a Layout,
    names: &'a [String],
    base_vals: &'a [f64],
    g_total_free: &'a [f64],
    h_full: &'a Mat,
    h_inv: Option<&'a Mat>,
}

struct DowndateEffect {
    score_norm: f64,
    leverage: Option<f64>,
    screen: OneStepScreen,
}

impl OneStepScreen {
    fn none() -> Self {
        Self {
            dfbeta: None,
            cook_distance: None,
            delta_ofv: None,
            regularized: false,
        }
    }
}

/// What every leave-out refit shares: the full-data fit it starts from.
struct RefitContext<'a> {
    setup: &'a Setup,
    layout: &'a Layout,
    phi: &'a [f64],
    /// The modes of the full-data fit, one row per subject in dataset order.
    warm: &'a [Vec<f64>],
    free: &'a [usize],
    names: &'a [String],
    base_vals: &'a [f64],
    h_full: &'a Mat,
}

/// Computes subject and group Mubble influence diagnostics for a population request, with the
/// default refits ([`RefitPlan::default`]: the first [`DEFAULT_REFIT_TOP`] subjects and every group).
///
/// The request is fitted first; `options.evaluate_only` is refused (`invalid_option`), and so is a
/// fit that ends neither `converged` nor `at_bound` (`not_converged`).
pub fn influence(input: &InfluenceRequest) -> Result<InfluenceAnswer, PopError> {
    influence_with(input, RefitPlan::default())
}

/// [`influence`] with the refits of `plan` (POP-INF-12). A refit that fails or does not converge is
/// reported with its status, never as an error of the command.
pub fn influence_with(
    input: &InfluenceRequest,
    plan: RefitPlan,
) -> Result<InfluenceAnswer, PopError> {
    // Before `Setup::new`: a fit's setup may already run the individual fits of a two-stage start.
    refuse_evaluate_only(input.request.options.evaluate_only)?;
    refuse_saem(input.request.options.method.as_deref())?;
    let setup = Setup::new(&input.request)?;
    if setup.method == Method::Saem {
        refuse_saem(Some("saem"))?;
    }
    let layout = setup.layout();
    let validated_groups = validate_groups(&setup.subjects, &input.groups)?;

    let (status, phi, mut eval) = resolve_point(&setup, &layout)?;
    setup.refresh_obs_hess(&layout.params(&phi), &mut eval);
    let problem = Problem {
        setup: &setup,
        layout: &layout,
    };

    let free: Vec<usize> = (0..layout.len())
        .filter(|&j| !layout.on_bound(&phi, j))
        .collect();
    let d = free.len();
    let q = setup.random_effects.len();
    let warm = eval.warm(q);

    let grad = problem
        .gradient(&phi, &eval)
        .map_err(|f| f.error(setup.method))?;
    let (h_full, h_subjects) = if d > 0 {
        problem
            .hessian_with_subjects(&phi, &free, &warm)
            .map_err(|f| f.error(setup.method))?
    } else {
        (
            Mat::zeros(0, 0),
            vec![Mat::zeros(0, 0); setup.subjects.len()],
        )
    };
    // The H that is inverted (for the leverages, and for the fallback step of the screen) is
    // Σ_i H_i, summed in subject order, not `h_full`, the matrix differenced from the total core.
    // The two are equal in exact arithmetic, but the total core is the rounded sum of the subject
    // cores, and its second difference divides that rounding by k² (small on the ξ coordinates):
    // Σ_i tr(h_full⁻¹·H_i) missed d by 2e-8 on the 8-subject cohort. With H = Σ_i H_i the leverages
    // sum to d by construction, up to the rounding of the inverse and of the traces (POP-INF-02,
    // POP-INF-03). The downdate H − H_G and Cook's distance keep `h_full`, the total-core matrix
    // of the fit's own differences; `Problem::hessian` and the stopping rule are untouched.
    let h_sum = sum_matrices(
        &(0..setup.subjects.len()).collect::<Vec<_>>(),
        &h_subjects,
        d,
    );
    let h_inv = if d > 0 { spd_inverse(&h_sum) } else { None };

    let names = layout.user_names(&setup.random_effects, error_keys(setup.error_model));
    let base_vals = layout.user_values(&layout.params(&phi));
    let parameters: BTreeMap<String, f64> = names
        .iter()
        .cloned()
        .zip(base_vals.iter().copied())
        .collect();

    let g_total_free: Vec<f64> = free.iter().map(|&j| at(&grad.total, j)).collect();
    let g_subj_free: Vec<Vec<f64>> = (0..setup.subjects.len())
        .map(|i| {
            grad.per_subject.get(i).map_or_else(
                || vec![0.0; d],
                |row| free.iter().map(|&j| at(row, j)).collect(),
            )
        })
        .collect();

    let ctx = DowndateContext {
        n_subjects: setup.subjects.len(),
        d,
        phi: &phi,
        free: &free,
        layout: &layout,
        names: &names,
        base_vals: &base_vals,
        g_total_free: &g_total_free,
        h_full: &h_full,
        h_inv: h_inv.as_ref(),
    };
    let refits = RefitContext {
        setup: &setup,
        layout: &layout,
        phi: &phi,
        warm: &warm,
        free: &free,
        names: &names,
        base_vals: &base_vals,
        h_full: &h_full,
    };

    let mut total_ofv = 0.0;
    let mut total_obs = 0usize;
    let mut subject_ofvs = Vec::with_capacity(setup.subjects.len());
    let mut subjects = Vec::with_capacity(setup.subjects.len());

    for (i, subj) in setup.subjects.iter().enumerate() {
        let n_obs = subj.y.len();
        let core = eval.subjects.get(i).map_or(0.0, |v| v.core);
        let subj_ofv = setup.ofv_of(n_obs, core);
        total_ofv += subj_ofv;
        total_obs += n_obs;
        subject_ofvs.push(subj_ofv);

        let g_i = g_subj_free.get(i).map(Vec::as_slice).unwrap_or(&[]);
        let h_i = h_subjects
            .get(i)
            .ok_or_else(|| invalid("subjects", "missing per-subject Hessian contribution"))?;
        let effect = downdate_effect(&ctx, 1, g_i, h_i);

        subjects.push(SubjectInfluence {
            id: subj.id.clone(),
            n_observations: n_obs,
            ofv: subj_ofv,
            score_norm: effect.score_norm,
            leverage: effect.leverage,
            screen: effect.screen,
            refit: None,
        });
    }

    let total_leverage = if h_inv.is_some() {
        Some(subjects.iter().filter_map(|s| s.leverage).sum())
    } else {
        None
    };

    // The refits of the subjects the screen ranks first (POP-INF-12).
    let drops: Vec<Option<f64>> = subjects.iter().map(|s| s.screen.delta_ofv).collect();
    let ranked = refit_order(&drops, plan.top);
    let mut refit_ranking = Vec::with_capacity(ranked.len());
    for idx in ranked {
        // `None` only when no parameter is free: nothing was refitted, so nothing is listed.
        let Some(refit) = refit_without(&refits, &[idx]) else {
            continue;
        };
        if let Some(slot) = subjects.get_mut(idx) {
            refit_ranking.push(slot.id.clone());
            slot.refit = Some(refit);
        }
    }

    let mut groups = BTreeMap::new();
    for (group_name, indices) in validated_groups {
        let member_ids: Vec<String> = indices
            .iter()
            .filter_map(|&idx| setup.subjects.get(idx).map(|s| s.id.clone()))
            .collect();
        let n_grp_obs: usize = indices
            .iter()
            .filter_map(|&idx| setup.subjects.get(idx).map(|s| s.y.len()))
            .sum();
        let grp_ofv: f64 = indices
            .iter()
            .filter_map(|&idx| subject_ofvs.get(idx).copied())
            .sum();
        let ofv_share = if total_ofv.is_finite() && total_ofv != 0.0 {
            Some(grp_ofv / total_ofv)
        } else {
            None
        };
        let g_grp = sum_vectors(&indices, &g_subj_free, d);
        let h_grp = sum_matrices(&indices, &h_subjects, d);
        let effect = downdate_effect(&ctx, indices.len(), &g_grp, &h_grp);
        let dimension_share = if d > 0 {
            effect.leverage.map(|lev| lev / (d as f64))
        } else {
            None
        };
        let refit = if plan.groups {
            refit_without(&refits, &indices)
        } else {
            None
        };

        groups.insert(
            group_name,
            GroupReceipt {
                subjects: member_ids,
                n_subjects: indices.len(),
                n_observations: n_grp_obs,
                ofv: grp_ofv,
                ofv_share,
                score_norm: effect.score_norm,
                leverage: effect.leverage,
                dimension_share,
                screen: effect.screen,
                refit,
            },
        );
    }

    Ok(InfluenceAnswer {
        status,
        method: setup.method,
        ofv_convention: setup.convention,
        ofv: total_ofv,
        n_subjects: setup.subjects.len(),
        n_observations: total_obs,
        free_parameters: d,
        total_leverage,
        parameters,
        subjects,
        groups,
        refit_ranking,
    })
}

/// The subjects to refit (POP-INF-12): the indices of the first `top` subjects, ranked by the
/// screen's predicted change of the remaining cohort's OFV, most negative (the largest predicted
/// drop) first. A value that is null or not finite ranks last; ties keep the order of the data (a
/// stable sort, and +0 and -0 compare equal).
pub(super) fn refit_order(delta_ofv: &[Option<f64>], top: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..delta_ofv.len()).collect();
    let key = |i: usize| {
        delta_ofv
            .get(i)
            .copied()
            .flatten()
            .filter(|x| x.is_finite())
    };
    order.sort_by(|&a, &b| match (key(a), key(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    order.truncate(top);
    order
}

/// The status of a point whose objective failed, as the fit names it (`Status::of_failure`).
fn failure_status(f: &Failure) -> &'static str {
    if f.is_inner() {
        Status::InnerFailed.id()
    } else {
        Status::NonFinite.id()
    }
}

impl LeaveOutRefit {
    fn failed(status: &str, iterations: usize) -> Self {
        Self {
            status: status.to_owned(),
            iterations,
            dfbeta: None,
            cook_distance: None,
            delta_ofv: None,
            ofv: None,
        }
    }
}

/// The model fitted again without the subjects `removed` (indices in dataset order, distinct),
/// started at the full-data estimate φ̂ with the full fit's modes, on the same layout (method,
/// options, fixed values and bounds). `None` when nothing would be refitted: no free parameter, an
/// empty removed set, or one that holds every fitted subject.
fn refit_without(ctx: &RefitContext<'_>, removed: &[usize]) -> Option<LeaveOutRefit> {
    let n = ctx.setup.subjects.len();
    let removed: BTreeSet<usize> = removed.iter().copied().filter(|&i| i < n).collect();
    if ctx.free.is_empty() || removed.is_empty() || removed.len() >= n {
        return None;
    }
    let kept: Vec<usize> = (0..n).filter(|i| !removed.contains(i)).collect();
    let mut reduced = ctx.setup.clone();
    reduced.subjects = kept
        .iter()
        .filter_map(|&i| ctx.setup.subjects.get(i).cloned())
        .collect();
    reduced.start_record = None;
    // The refusal of POP-INN-03 item 3 on the remaining cohort; the other refusals of `Setup::new`
    // are per subject, and every remaining subject passed them in the full fit.
    let count = |part: Part| {
        ctx.layout
            .coords
            .iter()
            .filter(|c| c.part() == part)
            .count()
    };
    if let Err(e) = checks::refuse_too_few(
        reduced.error_model,
        &reduced.subjects,
        count(Part::Theta),
        count(Part::Xi),
    ) {
        return Some(LeaveOutRefit::failed(e.code.id(), 0));
    }
    let warm: Vec<Vec<f64>> = kept
        .iter()
        .filter_map(|&i| ctx.warm.get(i).cloned())
        .collect();
    let problem = Problem {
        setup: &reduced,
        layout: ctx.layout,
    };
    let first = match problem.eval(ctx.phi, &warm) {
        Ok(e) => e,
        Err(f) => return Some(LeaveOutRefit::failed(failure_status(&f), 0)),
    };
    let before = problem.ofv(first.core);
    let outcome = problem.minimise(ctx.phi.to_vec(), first);
    if !matches!(outcome.status, Status::Converged | Status::AtBound) {
        return Some(LeaveOutRefit::failed(
            outcome.status.id(),
            outcome.iterations,
        ));
    }
    let after = problem.ofv(outcome.evaluation.core);
    let values = ctx.layout.user_values(&ctx.layout.params(&outcome.phi));
    let dfbeta: BTreeMap<String, f64> = ctx
        .names
        .iter()
        .cloned()
        .zip(values.iter().zip(ctx.base_vals.iter()).map(|(u, b)| u - b))
        .collect();
    let shift: Vec<f64> = ctx
        .free
        .iter()
        .map(|&j| at(&outcome.phi, j) - at(ctx.phi, j))
        .collect();
    let d = ctx.free.len() as f64;
    let cook_distance = quad_form(ctx.h_full, &shift).max(0.0) / (2.0 * d);
    Some(LeaveOutRefit {
        status: outcome.status.id().to_owned(),
        iterations: outcome.iterations,
        dfbeta: Some(dfbeta),
        cook_distance: Some(cook_distance),
        delta_ofv: Some(after - before),
        ofv: Some(after),
    })
}

fn validate_groups(
    subjects: &[Subject],
    groups: &BTreeMap<String, Vec<String>>,
) -> Result<Vec<(String, Vec<usize>)>, PopError> {
    let index_by_id: BTreeMap<&str, usize> = subjects
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();
    let mut out = Vec::with_capacity(groups.len());
    for (group_name, member_ids) in groups {
        let mut seen = BTreeSet::new();
        let mut indices = Vec::with_capacity(member_ids.len());
        for id in member_ids {
            let Some(&idx) = index_by_id.get(id.as_str()) else {
                return Err(invalid(
                    "groups",
                    format!(
                        "group `{group_name}` names subject `{id}`, which is not among the fitted subjects"
                    ),
                ));
            };
            if !seen.insert(idx) {
                return Err(invalid(
                    "groups",
                    format!("group `{group_name}` lists subject `{id}` more than once"),
                ));
            }
            indices.push(idx);
        }
        out.push((group_name.clone(), indices));
    }
    Ok(out)
}

/// The one-step downdate assumes the score is 0 at the point, which an evaluation at the starting
/// values does not give.
fn refuse_evaluate_only(evaluate_only: bool) -> Result<(), PopError> {
    if evaluate_only {
        return Err(invalid(
            "evaluate_only",
            "the influence diagnostics need a converged fit, not an evaluation at the starting values; leave `evaluate_only` out",
        ));
    }
    Ok(())
}

/// Influence diagnostics use the deterministic outer Hessian and are not defined for SAEM.
fn refuse_saem(method: Option<&str>) -> Result<(), PopError> {
    if method == Some("saem") {
        return Err(invalid(
            "method",
            "the influence diagnostics are available for `foce_i`, `foce` and `fo`, not `saem`; choose one of those methods",
        ));
    }
    Ok(())
}

/// Only `converged` and `at_bound` leave a point where the free score is 0 to working accuracy.
pub(super) fn require_converged(status: Status) -> Result<(), PopError> {
    if matches!(status, Status::Converged | Status::AtBound) {
        Ok(())
    } else {
        Err(not_converged(status.id()))
    }
}

/// Fits the request and returns the status id, the estimate φ and the evaluation there.
pub(super) fn resolve_point(
    setup: &Setup,
    layout: &Layout,
) -> Result<(String, Vec<f64>, Evaluation), PopError> {
    let no_fail = |_: &str| false;
    let settings = Settings {
        eps: inner::EPS_IN,
        keep: false,
        fail_inner: &no_fail,
    };
    let phi0 = layout.phi(&setup.start);
    let first = setup
        .evaluate_params(&setup.start, &[], settings)
        .map_err(|f| f.error(setup.method))?;
    let problem = Problem { setup, layout };
    let outcome = problem.minimise(phi0, first);
    require_converged(outcome.status)?;
    Ok((
        outcome.status.id().to_owned(),
        outcome.phi,
        outcome.evaluation,
    ))
}

fn downdate_effect(
    ctx: &DowndateContext<'_>,
    removed_count: usize,
    g_sub: &[f64],
    h_sub: &Mat,
) -> DowndateEffect {
    let score_norm = g_sub.iter().map(|x| x * x).sum::<f64>().sqrt();
    let leverage = ctx.h_inv.map(|inv| trace_prod(inv, h_sub));

    if ctx.d == 0 || removed_count == 0 || removed_count >= ctx.n_subjects {
        return DowndateEffect {
            score_norm,
            leverage,
            screen: OneStepScreen::none(),
        };
    }

    let g_minus: Vec<f64> = ctx
        .g_total_free
        .iter()
        .enumerate()
        .map(|(a, &gt)| gt - at(g_sub, a))
        .collect();
    let h_minus = sub_mat(ctx.h_full, h_sub);

    let (step_opt, downdate_regularized) = if let Some(hm_inv) = spd_inverse(&h_minus) {
        (Some(neg_mat_vec(&hm_inv, &g_minus)), false)
    } else if let Some(h_inv) = ctx.h_inv {
        (Some(neg_mat_vec(h_inv, &g_minus)), true)
    } else {
        (None, false)
    };

    let Some(delta) = step_opt else {
        return DowndateEffect {
            score_norm,
            leverage,
            screen: OneStepScreen::none(),
        };
    };

    let mut phi_loo = ctx.phi.to_vec();
    for (a, &idx) in ctx.free.iter().enumerate() {
        put(&mut phi_loo, idx, at(ctx.phi, idx) + at(&delta, a));
    }
    ctx.layout.project(&mut phi_loo);
    let loo_vals = ctx.layout.user_values(&ctx.layout.params(&phi_loo));
    let dfbeta: BTreeMap<String, f64> = ctx
        .names
        .iter()
        .cloned()
        .zip(
            loo_vals
                .iter()
                .zip(ctx.base_vals.iter())
                .map(|(u, b)| u - b),
        )
        .collect();
    // Cov = 2·H⁻¹ (`covariance.rs`, kind `r`), so δᵀ·Cov⁻¹·δ / d = δᵀ·H·δ / (2d).
    let cook_distance = Some(quad_form(ctx.h_full, &delta).max(0.0) / (2.0 * ctx.d as f64));
    let predicted_delta_ofv = Some(dot(&g_minus, &delta) + 0.5 * quad_form(&h_minus, &delta));

    DowndateEffect {
        score_norm,
        leverage,
        screen: OneStepScreen {
            dfbeta: Some(dfbeta),
            cook_distance,
            delta_ofv: predicted_delta_ofv,
            regularized: downdate_regularized,
        },
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

fn quad_form(m: &Mat, v: &[f64]) -> f64 {
    let n = v.len();
    let mut sum = 0.0;
    for i in 0..n {
        let vi = at(v, i);
        let row: f64 = (0..n).map(|j| m.at(i, j) * at(v, j)).sum();
        sum += vi * row;
    }
    sum
}

fn trace_prod(a: &Mat, b: &Mat) -> f64 {
    let n = a.rows().min(b.cols());
    let mut sum = 0.0;
    for r in 0..n {
        for c in 0..n {
            sum += a.at(r, c) * b.at(c, r);
        }
    }
    sum
}

fn neg_mat_vec(m: &Mat, v: &[f64]) -> Vec<f64> {
    let n = m.rows();
    (0..n)
        .map(|i| -(0..m.cols()).map(|j| m.at(i, j) * at(v, j)).sum::<f64>())
        .collect()
}

fn sub_mat(a: &Mat, b: &Mat) -> Mat {
    let rows = a.rows();
    let cols = a.cols();
    let mut out = Mat::zeros(rows, cols);
    for i in 0..rows {
        for j in 0..cols {
            out.set(i, j, a.at(i, j) - b.at(i, j));
        }
    }
    out
}

fn sum_vectors(indices: &[usize], vectors: &[Vec<f64>], d: usize) -> Vec<f64> {
    let mut out = vec![0.0; d];
    for &idx in indices {
        if let Some(v) = vectors.get(idx) {
            for (a, slot) in out.iter_mut().enumerate() {
                *slot += at(v, a);
            }
        }
    }
    out
}

fn sum_matrices(indices: &[usize], matrices: &[Mat], d: usize) -> Mat {
    let mut out = Mat::zeros(d, d);
    for &idx in indices {
        if let Some(m) = matrices.get(idx) {
            for i in 0..d {
                for j in 0..d {
                    out.set(i, j, out.at(i, j) + m.at(i, j));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::refit_order;

    #[test]
    fn the_refit_ranking_takes_the_largest_predicted_drop_first() {
        let drops = [Some(-1.0), Some(-5.0), Some(-0.5), Some(-3.0)];
        assert_eq!(refit_order(&drops, 3), vec![1, 3, 0]);
        assert_eq!(refit_order(&drops, 0), Vec::<usize>::new());
        // `top` above the number of subjects is capped at it.
        assert_eq!(refit_order(&drops, usize::MAX), vec![1, 3, 0, 2]);
        assert_eq!(refit_order(&[], 3), Vec::<usize>::new());
    }

    #[test]
    fn the_refit_ranking_keeps_the_order_of_the_data_for_ties_and_puts_non_finite_values_last() {
        let drops = [
            None,
            Some(f64::NAN),
            Some(-2.0),
            Some(0.0),
            Some(f64::NEG_INFINITY),
            Some(-2.0),
            Some(-0.0),
            Some(f64::INFINITY),
            Some(1.0),
        ];
        // -2 twice in data order, then -0 and +0 as one value in data order, then the positive
        // value of a regularized step, then the null and non-finite values in data order.
        assert_eq!(
            refit_order(&drops, drops.len()),
            vec![2, 5, 3, 6, 8, 0, 1, 4, 7]
        );
    }
}

#[cfg(test)]
mod held {
    use super::*;

    /// Every parameter held: d = 0, so nothing has a screen or a refit, and nothing is ranked.
    #[test]
    fn with_no_free_parameter_nothing_is_refitted_and_nothing_is_ranked() {
        let mut request = super::super::tests::mubble_cohort();
        request.fixed = std::mem::take(&mut request.initial);
        for (k, v) in [
            ("omega.cl", 0.12),
            ("omega.v", 0.09),
            ("omega.ka", 0.16),
            ("a", 0.4),
            ("b", 0.08),
        ] {
            request.fixed.insert(k.to_string(), v);
        }
        request.error_init = None;
        let mut groups = BTreeMap::new();
        groups.insert("pair".to_string(), vec!["S1".to_string(), "S8".to_string()]);
        let answer = influence(&InfluenceRequest { request, groups });
        let answer = match answer {
            Ok(a) => a,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(answer.free_parameters, 0);
        assert!(answer.refit_ranking.is_empty());
        for s in &answer.subjects {
            assert!(s.refit.is_none(), "{}", s.id);
            assert_eq!(s.screen, OneStepScreen::none(), "{}", s.id);
        }
        let pair = answer.groups.get("pair").map(|g| (&g.screen, &g.refit));
        assert_eq!(pair, Some((&OneStepScreen::none(), &None)));
    }

    #[test]
    fn saem_is_refused_in_influence_with_invalid_option_naming_method() {
        let mut request = super::super::tests::mubble_cohort();
        request.options.method = Some("saem".to_string());
        let err = influence(&InfluenceRequest {
            request,
            groups: BTreeMap::new(),
        })
        .expect_err("SAEM must be refused by pop.influence");
        assert_eq!(err.code, crate::pop::PopErrorCode::InvalidOption);
        assert!(
            err.message.contains("method"),
            "expected `method` in refusal message: {}",
            err.message
        );
    }
}
