//! The refits of `influence` (POP-INF-12) against an independent fit, and the accuracy of its
//! one-step screen (POP-INF-04 to -07, accuracy rule POP-INF-11) against real refits: the same request minus one subject, started at the full-data estimates and
//! minimised by the outer iteration. The refit shares no code with the one-step formula
//! (`H_{-i}^{-1} g_{-i}`), which is built from the derivatives of the full-data fit alone.
//!
//! Three cases (a refit is a full fit, so they are small): the 8-subject cohort of
//! `mubble_cohort` under FOCEI and under FO, and a 7-subject cohort with a 2 x 2 block Omega and a
//! proportional error under FOCEI. The bounds are in `caladrius-testkit` (`PopInfluenceBounds`), each
//! with the worst value measured.
//!
//! The error measure is `|one-step - real| / max(|real|, SE_k)` on the user scale, with the SE of the
//! covariance kind `r` of the full-data fit.
//!
//! Every subject and two groups of each case are refitted by the command and by the harness (the
//! request restarted at the full-data estimates, minus the subjects, through `exclude_subjects`); the
//! `refit` block must agree with the harness's fit at the tolerances of a fit (`check_refits`).
//!
//! `cargo test -p caladrius-fit --lib pop::tests_influence::print_the_measurements -- --ignored
//! --nocapture` prints every number behind the bounds.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use caladrius_models::ModelId;
use caladrius_testkit::{
    POP_INFLUENCE_FO_DIAGONAL, POP_INFLUENCE_FOCEI_BLOCK, POP_INFLUENCE_FOCEI_DIAGONAL,
    PopInfluenceBounds, PopInfluenceFamilies, Tolerance,
    pop::{
        POP_REFIT_COLLAPSE_PHI_SHIFT, POP_REFIT_COLLAPSED_COOK_REL, POP_REFIT_COLLAPSED_GAP,
        POP_REFIT_COLLAPSED_VARIANCE,
    },
};

use super::evaluation::Settings;
use super::inner::EPS_IN;
use super::outer::{Problem, spd_inverse};
use super::*;

/// The kinds of user parameter, as the names of the answer spell them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Theta,
    Omega,
    Xi,
}

const FAMILIES: [Family; 3] = [Family::Theta, Family::Omega, Family::Xi];

fn family(name: &str) -> Family {
    if name.starts_with("omega[") {
        Family::Omega
    } else if name.starts_with("xi.") {
        Family::Xi
    } else {
        Family::Theta
    }
}

/// One subject: the one-step answer next to the real refit without it.
struct Loo {
    id: String,
    /// One-step and real shifts of every user parameter, in the order of `Measured::names`.
    one_step: Vec<f64>,
    real: Vec<f64>,
    /// User values at the refit.
    refit: Vec<f64>,
    cook_one_step: f64,
    /// δᵀHδ/(2d) with the real shift on φ (free coordinates of the full fit) and the full-data H.
    cook_real: f64,
    /// Largest |Δφ| of the harness's refit over the free coordinates of the full fit.
    phi_shift: f64,
    /// The screen's `delta_ofv`.
    screen_delta_ofv: f64,
    /// OFV of the remaining cohort at the refit minus its OFV at the full-data estimates.
    real_delta_ofv: f64,
    /// OFV of the remaining cohort at the harness's refit.
    ofv_after: f64,
    /// Status of the harness's own refit (`converged` or `at_bound`, asserted as a premise).
    status: String,
    /// Smallest pivot of the elimination of H - H_i (phi scale), to print next to that of H.
    min_pivot_minus: f64,
    /// The screen's `regularized` flag for this subject.
    regularized: bool,
}

struct Measured {
    request: PopRequest,
    names: Vec<String>,
    /// Full-data estimates, in the order of `names`.
    base: Vec<f64>,
    /// Standard errors of the full-data fit on the user scale (covariance kind `r`).
    se: Vec<f64>,
    /// Smallest pivot of the elimination of the full-data H (phi scale).
    min_pivot_full: f64,
    loos: Vec<Loo>,
    /// The same measurements for each group of the case, by group name (the `id` of the `Loo`).
    group_loos: Vec<Loo>,
    /// The answer of `pop.influence` (every subject and every group refitted), whose `screen` and
    /// `refit` blocks the harness is compared with.
    answer: InfluenceAnswer,
}

impl Measured {
    /// `|one-step - real| / max(|real|, SE)` of parameter `k` of subject `l`.
    fn scaled(&self, l: &Loo, k: usize) -> f64 {
        (l.one_step[k] - l.real[k]).abs() / l.real[k].abs().max(self.se[k])
    }

    fn scaled_in(&self, l: &Loo, fam: Family) -> Vec<f64> {
        (0..self.names.len())
            .filter(|&k| family(&self.names[k]) == fam)
            .map(|k| self.scaled(l, k))
            .collect()
    }

    fn loo(&self, id: &str) -> &Loo {
        self.loos.iter().find(|l| l.id == id).unwrap()
    }

    fn position(&self, name: &str) -> usize {
        self.names.iter().position(|n| n == name).unwrap()
    }

    /// The subject with the largest one-step Cook's distance.
    fn top_one_step(&self) -> &Loo {
        self.loos
            .iter()
            .max_by(|a, b| a.cook_one_step.total_cmp(&b.cook_one_step))
            .unwrap()
    }

    fn top_real(&self) -> &Loo {
        self.loos
            .iter()
            .max_by(|a, b| a.cook_real.total_cmp(&b.cook_real))
            .unwrap()
    }

    /// The `n` subjects with the largest Cook's distance, one-step or real.
    fn top_ids(&self, n: usize, real: bool) -> BTreeSet<String> {
        let mut order: Vec<&Loo> = self.loos.iter().collect();
        order.sort_by(|a, b| {
            let (x, y) = if real {
                (a.cook_real, b.cook_real)
            } else {
                (a.cook_one_step, b.cook_one_step)
            };
            y.total_cmp(&x)
        });
        order.iter().take(n).map(|l| l.id.clone()).collect()
    }

    /// The subject with the largest drop of the remaining objective, predicted or real.
    fn top_delta_ofv(&self, real: bool) -> &Loo {
        self.loos
            .iter()
            .min_by(|a, b| {
                if real {
                    a.real_delta_ofv.total_cmp(&b.real_delta_ofv)
                } else {
                    a.screen_delta_ofv.total_cmp(&b.screen_delta_ofv)
                }
            })
            .unwrap()
    }

    /// The worst error over every subject and parameter of one family, or, with `bulk`, over every
    /// subject but the one with the largest one-step Cook's distance.
    fn worst(&self, fam: Family, bulk: bool) -> f64 {
        let top = self.top_one_step().id.clone();
        self.loos
            .iter()
            .filter(|l| !bulk || l.id != top)
            .flat_map(|l| self.scaled_in(l, fam))
            .fold(0.0, f64::max)
    }

    /// The median error over every subject and parameter of one family.
    fn median(&self, fam: Family) -> f64 {
        median(
            self.loos
                .iter()
                .flat_map(|l| self.scaled_in(l, fam))
                .collect(),
        )
    }

    /// max(r, 1/r) for every subject, r = one-step / real.
    fn ratios(&self, pick: impl Fn(&Loo) -> (f64, f64)) -> Vec<f64> {
        self.loos
            .iter()
            .map(|l| {
                let (one, real) = pick(l);
                let r = one / real;
                r.max(1.0 / r)
            })
            .collect()
    }

    fn cook_ratios(&self) -> Vec<f64> {
        self.ratios(|l| (l.cook_one_step, l.cook_real))
    }

    fn delta_ofv_ratios(&self) -> Vec<f64> {
        self.ratios(|l| (l.screen_delta_ofv, l.real_delta_ofv))
    }

    /// `|one-step - real| / |real|` over the subjects and parameters of one family (printed only).
    fn relative_to_real(&self, fam: Family) -> Vec<f64> {
        self.loos
            .iter()
            .flat_map(|l| {
                (0..self.names.len())
                    .filter(|&k| family(&self.names[k]) == fam)
                    .map(|k| (l.one_step[k] - l.real[k]).abs() / l.real[k].abs())
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

fn worst_of(v: &[f64]) -> f64 {
    v.iter().copied().fold(0.0, f64::max)
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}

fn ofv_of_eval(setup: &Setup, eval: &Evaluation) -> f64 {
    setup
        .subjects
        .iter()
        .zip(&eval.subjects)
        .map(|(s, v)| setup.ofv_of(s.y.len(), v.core))
        .sum()
}

/// The request restarted at the estimates `parameters` (user names of the answer).
fn restarted_at(request: &PopRequest, parameters: &BTreeMap<String, f64>) -> PopRequest {
    let mut out = request.clone();
    for (name, value) in &mut out.initial {
        if let Some(v) = parameters.get(name) {
            *value = *v;
        }
    }
    let random_effects = out.random_effects.clone().unwrap_or_default();
    let q = random_effects.len();
    let mut omega = vec![vec![0.0; q]; q];
    for (i, a) in random_effects.iter().enumerate() {
        for (j, b) in random_effects.iter().enumerate().take(i + 1) {
            if let Some(v) = parameters.get(&format!("omega[{a},{b}]")) {
                omega[i][j] = *v;
                omega[j][i] = *v;
            }
        }
    }
    out.omega = Some(omega);
    out.error_init = Some(
        ["a", "b"]
            .iter()
            .filter_map(|k| parameters.get(&format!("xi.{k}")).copied())
            .collect(),
    );
    out
}

/// The harness's own fit of the cohort without `exclude`: the request restarted at the full-data
/// estimates on the user scale, the subjects left out through `exclude_subjects`, minimised by the
/// outer iteration of `Problem`. Everything but the engine's code path of `refit_without`.
struct IndependentFit {
    status: String,
    /// Shift of every user parameter, and user values at the refit.
    real: Vec<f64>,
    refit: Vec<f64>,
    cook_real: f64,
    /// Largest |Δφ| over the free coordinates of the full fit.
    phi_shift: f64,
    ofv_before: f64,
    ofv_after: f64,
}

/// The full-data fit the independent fits are compared with.
struct FullFit<'a> {
    restart: &'a PopRequest,
    phi_hat: &'a [f64],
    free: &'a [usize],
    h: &'a crate::linalg::Mat,
    base: &'a [f64],
}

impl FullFit<'_> {
    /// `ofv_left` is the OFV the remaining cohort must have at the full-data estimates (the premise).
    fn without(&self, exclude: &[String], ofv_left: f64) -> IndependentFit {
        let mut reduced = self.restart.clone();
        reduced.options.exclude_subjects = exclude.to_vec();
        let setup_i = Setup::new(&reduced).unwrap();
        let layout_i = setup_i.layout();
        let no_fail = |_: &str| false;
        let settings = Settings {
            eps: EPS_IN,
            keep: false,
            fail_inner: &no_fail,
        };
        let first = setup_i
            .evaluate_params(&setup_i.start, &[], settings)
            .unwrap();
        let ofv_before = ofv_of_eval(&setup_i, &first);
        // Premise: the remaining cohort at the full-data estimates has the OFV that is left.
        assert!(
            (ofv_before - ofv_left).abs() < 1e-7,
            "{exclude:?}: {ofv_before} against {ofv_left}"
        );
        let phi0 = layout_i.phi(&setup_i.start);
        let outcome = Problem {
            setup: &setup_i,
            layout: &layout_i,
        }
        .minimise(phi0, first);
        // Premise: the refit is at an optimum and does not raise the objective.
        assert!(
            matches!(outcome.status.id(), "converged" | "at_bound"),
            "refit without {exclude:?}: {}",
            outcome.status.id()
        );
        let ofv_after = ofv_of_eval(&setup_i, &outcome.evaluation);
        assert!(ofv_after - ofv_before <= 1e-8, "{exclude:?}");
        let refit = layout_i.user_values(&layout_i.params(&outcome.phi));
        let real: Vec<f64> = refit.iter().zip(self.base).map(|(v, b)| v - b).collect();
        let delta_phi: Vec<f64> = self
            .free
            .iter()
            .map(|&j| outcome.phi[j] - self.phi_hat[j])
            .collect();
        let d = self.free.len();
        let mut cook_real = 0.0;
        for a in 0..d {
            for b in 0..d {
                cook_real += delta_phi[a] * self.h.at(a, b) * delta_phi[b];
            }
        }
        cook_real /= 2.0 * d as f64;
        IndependentFit {
            status: outcome.status.id().to_string(),
            real,
            refit,
            cook_real,
            phi_shift: delta_phi.iter().fold(0.0, |a, x| f64::max(a, x.abs())),
            ofv_before,
            ofv_after,
        }
    }
}

/// `groups`: a name and the labels of its subjects. The answer of the command is asked for with
/// every subject and every group refitted (`RefitPlan { top: usize::MAX, groups: true }`), so that
/// each one can be compared with the harness's own fit.
fn measure(request: &PopRequest, groups: &[(&str, &[&str])]) -> Measured {
    let group_map: BTreeMap<String, Vec<String>> = groups
        .iter()
        .map(|(name, ids)| {
            (
                (*name).to_string(),
                ids.iter().map(|s| (*s).to_string()).collect(),
            )
        })
        .collect();
    let answer = influence_with(
        &InfluenceRequest {
            request: request.clone(),
            groups: group_map,
        },
        RefitPlan {
            top: usize::MAX,
            groups: true,
        },
    )
    .unwrap();

    // The full fit again, for φ̂ and H.
    let setup = Setup::new(request).unwrap();
    let layout = setup.layout();
    // The order of `Layout::user_values`, which is not the alphabetical order of the answer's map.
    let names = layout.user_names(&setup.random_effects, error_keys(setup.error_model));
    let (_, phi_hat, eval_hat) = influence::resolve_point(&setup, &layout).unwrap();
    let problem = Problem {
        setup: &setup,
        layout: &layout,
    };
    let free: Vec<usize> = (0..layout.len())
        .filter(|&j| !layout.on_bound(&phi_hat, j))
        .collect();
    let d = free.len();
    assert_eq!(d, answer.free_parameters);
    let (h, h_subjects) = problem
        .hessian_with_subjects(&phi_hat, &free, &eval_hat.warm(setup.random_effects.len()))
        .unwrap();
    let dense = |m: &crate::linalg::Mat| -> Vec<Vec<f64>> {
        (0..d)
            .map(|i| (0..d).map(|j| m.at(i, j)).collect())
            .collect()
    };
    let min_pivot_full = min_pivot(&dense(&h));

    // Premise: the estimates and the OFV of this harness are those of the answer.
    let base = layout.user_values(&layout.params(&phi_hat));
    for (n, v) in names.iter().zip(&base) {
        assert_eq!(answer.parameters.get(n), Some(v), "{n}");
    }
    assert!((ofv_of_eval(&setup, &eval_hat) - answer.ofv).abs() < 1e-9);

    // Standard errors on the user scale: Cov(φ) = 2·H⁻¹ (kind `r`), delta method with the exact
    // Jacobian of the user values.
    let h_inv = spd_inverse(&h).unwrap();
    let jac = layout.user_jacobian(&layout.params(&phi_hat));
    let se: Vec<f64> = (0..names.len())
        .map(|k| {
            let mut var = 0.0;
            for (a, &ja) in free.iter().enumerate() {
                for (b, &jb) in free.iter().enumerate() {
                    var += jac.at(k, ja) * 2.0 * h_inv.at(a, b) * jac.at(k, jb);
                }
            }
            var.sqrt()
        })
        .collect();
    for (n, s) in names.iter().zip(&se) {
        assert!(s.is_finite() && *s > 0.0, "SE of {n} is {s}");
    }

    let restart = restarted_at(request, &answer.parameters);
    let full = FullFit {
        restart: &restart,
        phi_hat: &phi_hat,
        free: &free,
        h: &h,
        base: &base,
    };
    let mut loos = Vec::new();
    for (i, s) in answer.subjects.iter().enumerate() {
        let h_minus: Vec<Vec<f64>> = (0..d)
            .map(|a| {
                (0..d)
                    .map(|b| h.at(a, b) - h_subjects[i].at(a, b))
                    .collect()
            })
            .collect();
        let fit = full.without(std::slice::from_ref(&s.id), answer.ofv - s.ofv);
        let dfbeta = s.screen.dfbeta.as_ref().unwrap();
        loos.push(Loo {
            id: s.id.clone(),
            one_step: names.iter().map(|n| dfbeta[n]).collect(),
            real: fit.real,
            refit: fit.refit,
            cook_one_step: s.screen.cook_distance.unwrap(),
            cook_real: fit.cook_real,
            phi_shift: fit.phi_shift,
            screen_delta_ofv: s.screen.delta_ofv.unwrap(),
            real_delta_ofv: fit.ofv_after - fit.ofv_before,
            ofv_after: fit.ofv_after,
            status: fit.status,
            min_pivot_minus: min_pivot(&h_minus),
            regularized: s.screen.regularized,
        });
    }
    let mut group_loos = Vec::new();
    for (name, g) in &answer.groups {
        let fit = full.without(&g.subjects, answer.ofv - g.ofv);
        let dfbeta = g.screen.dfbeta.as_ref().unwrap();
        group_loos.push(Loo {
            id: name.clone(),
            one_step: names.iter().map(|n| dfbeta[n]).collect(),
            real: fit.real,
            refit: fit.refit,
            cook_one_step: g.screen.cook_distance.unwrap(),
            cook_real: fit.cook_real,
            phi_shift: fit.phi_shift,
            screen_delta_ofv: g.screen.delta_ofv.unwrap(),
            real_delta_ofv: fit.ofv_after - fit.ofv_before,
            ofv_after: fit.ofv_after,
            status: fit.status,
            min_pivot_minus: f64::NAN,
            regularized: g.screen.regularized,
        });
    }
    Measured {
        request: request.clone(),
        names,
        base,
        se,
        min_pivot_full,
        loos,
        group_loos,
        answer,
    }
}

// ------------------------------------------------------------------------------------- cases

fn oral_subject(idx: usize, id: &str, times: &[f64], pk: (f64, f64, f64)) -> SubjectInput {
    let dose = 320.0;
    let out = caladrius_models::run(&caladrius_models::ModelInput {
        model: ModelId::Oral1,
        dose,
        params: [
            ("cl".to_string(), pk.0),
            ("v".to_string(), pk.1),
            ("ka".to_string(), pk.2),
        ]
        .into_iter()
        .collect(),
        times: times.to_vec(),
    })
    .unwrap();
    let y: Vec<Option<f64>> = out
        .conc()
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            // A deterministic scatter of about 1 % per unit of phase, proportional to the value.
            let phase = ((idx * 13 + i * 29) % 23) as f64 - 11.0;
            Some((c * (1.0 + 0.012 * phase)).max(0.05))
        })
        .collect();
    SubjectInput {
        id: id.to_string(),
        dose,
        time: times.to_vec(),
        y,
        duration: None,
    }
}

/// Case 2: proportional error, a full 2 x 2 block Omega on (cl, v), ka a typical value with no eta,
/// seven subjects with sparse and unequal sampling, the last with a high volume.
fn block_cohort() -> PopRequest {
    let grid: [&[f64]; 7] = [
        &[0.5, 1.0, 2.0, 4.0, 8.0, 24.0],
        &[0.5, 1.5, 3.0, 6.0, 12.0],
        &[0.25, 1.0, 2.5, 5.0, 10.0, 24.0],
        &[1.0, 2.0, 4.0, 8.0, 16.0],
        &[0.5, 1.0, 2.0, 6.0, 12.0, 24.0],
        &[0.75, 1.5, 3.0, 6.0, 9.0, 24.0],
        &[0.5, 2.0, 4.0, 8.0, 12.0, 24.0],
    ];
    let cl_v = [
        (2.0, 27.0),
        (2.5, 35.0),
        (2.2, 30.0),
        (1.7, 26.0),
        (2.9, 38.0),
        (2.1, 29.0),
        (2.4, 55.0),
    ];
    let subjects: Vec<SubjectInput> = grid
        .iter()
        .zip(&cl_v)
        .enumerate()
        .map(|(i, (t, (cl, v)))| {
            let ka = 1.3 + 0.1 * i as f64;
            oral_subject(i, &format!("B{}", i + 1), t, (*cl, *v, ka))
        })
        .collect();
    PopRequest {
        model: Some("pk1.oral_1".to_string()),
        initial: [
            ("cl".to_string(), 2.3),
            ("v".to_string(), 32.0),
            ("ka".to_string(), 1.5),
        ]
        .into_iter()
        .collect(),
        random_effects: Some(vec!["cl".into(), "v".into()]),
        omega: Some(vec![vec![0.1, 0.03], vec![0.03, 0.1]]),
        omega_shape: Some("block".to_string()),
        error_model: Some("proportional".to_string()),
        error_init: Some(vec![0.12]),
        subjects: Some(subjects),
        ..PopRequest::default()
    }
}

fn fo_cohort() -> PopRequest {
    let mut request = super::tests::mubble_cohort();
    request.options.method = Some("fo".to_string());
    request
}

/// Two groups for the 8-subject cohort: the outlier S8 with S7, and a middle block.
const S_GROUPS: [(&str, &[&str]); 2] = [("tail", &["S7", "S8"]), ("head", &["S1", "S2", "S3"])];

/// Two groups for the 7-subject block cohort.
const B_GROUPS: [(&str, &[&str]); 2] = [("tail", &["B6", "B7"]), ("head", &["B1", "B2", "B3"])];

// Each case is measured once per test binary, whichever test asks first.
fn case_foce_i_diagonal() -> &'static Measured {
    static CELL: OnceLock<Measured> = OnceLock::new();
    CELL.get_or_init(|| measure(&super::tests::mubble_cohort(), &S_GROUPS))
}

fn case_foce_i_block() -> &'static Measured {
    static CELL: OnceLock<Measured> = OnceLock::new();
    CELL.get_or_init(|| measure(&block_cohort(), &B_GROUPS))
}

fn case_fo_diagonal() -> &'static Measured {
    static CELL: OnceLock<Measured> = OnceLock::new();
    CELL.get_or_init(|| measure(&fo_cohort(), &S_GROUPS))
}

// ------------------------------------------------------------------------------------- the refits

/// The `refit` block of the answer for a subject (`group` false) or a group of the case.
fn refit_block<'a>(m: &'a Measured, l: &Loo, group: bool) -> &'a LeaveOutRefit {
    let block = if group {
        m.answer.groups[&l.id].refit.as_ref()
    } else {
        m.answer
            .subjects
            .iter()
            .find(|s| s.id == l.id)
            .and_then(|s| s.refit.as_ref())
    };
    block.unwrap_or_else(|| panic!("{}: no refit block", l.id))
}

/// Every subject and every group of a case with the harness's fit and the answer's `refit` block.
fn all_refits(m: &Measured) -> Vec<(&Loo, bool, &LeaveOutRefit)> {
    m.loos
        .iter()
        .map(|l| (l, false))
        .chain(m.group_loos.iter().map(|l| (l, true)))
        .map(|(l, g)| (l, g, refit_block(m, l, g)))
        .collect()
}

/// The gaps between a `refit` block and the harness's own fit, each in the measure of its tolerance.
struct RefitGaps {
    /// Largest relative gap of a user parameter (`Tolerance::error`), and the parameter.
    parameter: (f64, String),
    /// Relative gap of the OFV at the refit.
    ofv: f64,
    /// Relative gap of Cook's distance.
    cook: f64,
    /// The OFV change: |engine - harness| over the OFV of the remaining cohort (the scale at which
    /// the two OFVs agree, `FIT_WEIGHTED_SS`).
    delta_ofv: f64,
    /// The engine's change against its own two OFVs: `ofv - (OFV - OFV_G)`, relative to
    /// max(1, |OFV_G-left|); the two fits differ only by the inner tolerance.
    delta_identity: f64,
}

fn gaps(m: &Measured, l: &Loo, group: bool, r: &LeaveOutRefit) -> RefitGaps {
    let dfbeta = r.dfbeta.as_ref().unwrap();
    let parameter = m
        .names
        .iter()
        .enumerate()
        .map(|(k, n)| {
            let engine = m.base[k] + dfbeta[n];
            (
                Tolerance::FIT_PARAMETERS.error(engine, l.refit[k]),
                n.clone(),
            )
        })
        .fold((0.0, String::new()), |a, b| if b.0 > a.0 { b } else { a });
    let removed_ofv = if group {
        m.answer.groups[&l.id].ofv
    } else {
        m.answer.subjects.iter().find(|s| s.id == l.id).unwrap().ofv
    };
    let left = m.answer.ofv - removed_ofv;
    let ofv = r.ofv.unwrap();
    RefitGaps {
        parameter,
        ofv: Tolerance::FIT_WEIGHTED_SS.error(ofv, l.ofv_after),
        cook: Tolerance::FIT_PARAMETERS.error(r.cook_distance.unwrap(), l.cook_real),
        delta_ofv: (r.delta_ofv.unwrap() - l.real_delta_ofv).abs() / l.ofv_after.abs(),
        delta_identity: (r.delta_ofv.unwrap() - (ofv - left)).abs() / left.abs().max(1.0),
    }
}

/// Item 1: every `refit` block of the answer (every subject, every group) against the harness's own
/// fit without the same subjects. The harness restarts from the user-scale estimates and re-solves the
/// modes from zero, the engine starts from the exact phi and the full-data modes, so the two do not
/// follow the same path and agree to the tolerances of a fit, not bit for bit.
fn check_refits(m: &Measured) {
    let mut sorted_names = m.names.clone();
    sorted_names.sort();
    for (l, group, r) in all_refits(m) {
        let who = format!("{}{}", if group { "group " } else { "" }, l.id);
        assert_eq!(r.status, l.status, "{who}: status");
        assert!(r.iterations > 0, "{who}: the refit ran");

        // A shift of phi by more than POP_REFIT_COLLAPSE_PHI_SHIFT is a variance sent to 0.
        let collapsed = l.phi_shift > POP_REFIT_COLLAPSE_PHI_SHIFT;
        let dfbeta = r.dfbeta.as_ref().unwrap();
        assert_eq!(
            dfbeta.keys().cloned().collect::<Vec<_>>(),
            sorted_names,
            "{who}"
        );
        // DFBETA is the refit's parameter minus the full-data one, so its gap to the harness's shift is
        // the gap of the parameter: checked on the parameter, with the tolerance of a fitted parameter.
        for (k, name) in m.names.iter().enumerate() {
            let engine = m.base[k] + dfbeta[name];
            let own = l.refit[k];
            let collapsed_value = |x: f64| x.abs() < POP_REFIT_COLLAPSED_VARIANCE * m.base[k].abs();
            let ok = if collapsed && (collapsed_value(own) || collapsed_value(engine)) {
                // Both fits must have collapsed, and agree on the scale of the full-data value.
                collapsed_value(own)
                    && collapsed_value(engine)
                    && (engine - own).abs() <= POP_REFIT_COLLAPSED_GAP * m.base[k].abs()
            } else {
                Tolerance::FIT_PARAMETERS.accepts(engine, own)
            };
            assert!(
                ok,
                "{who}: {name} is {engine:e} from the refit block, {own:e} from the independent fit (full-data {:e})",
                m.base[k]
            );
        }

        let ofv = r.ofv.unwrap();
        assert!(
            Tolerance::FIT_WEIGHTED_SS.accepts(ofv, l.ofv_after),
            "{who}: ofv {ofv} against {}",
            l.ofv_after
        );
        // delta_ofv recomputed from two OFVs: the refit's, and the remaining cohort's at the full-data
        // estimate (OFV minus the OFV of the removed subjects), then the harness's own pair.
        let removed = if group {
            m.answer.groups[&l.id].ofv
        } else {
            m.answer.subjects.iter().find(|s| s.id == l.id).unwrap().ofv
        };
        let left = m.answer.ofv - removed;
        let delta = r.delta_ofv.unwrap();
        assert!(delta <= 0.0, "{who}: delta_ofv {delta}");
        assert!(
            (delta - (ofv - left)).abs() <= Tolerance::FIT_WEIGHTED_SS.allowed_difference(left),
            "{who}: delta_ofv {delta} against ofv - (OFV - OFV_G) = {}",
            ofv - left
        );
        assert!(
            (delta - l.real_delta_ofv).abs()
                <= Tolerance::FIT_WEIGHTED_SS.allowed_difference(l.ofv_after),
            "{who}: delta_ofv {delta} against the independent fit's {}",
            l.real_delta_ofv
        );

        let cook = r.cook_distance.unwrap();
        assert!(cook >= 0.0, "{who}");
        let ok = if collapsed {
            (cook - l.cook_real).abs() <= POP_REFIT_COLLAPSED_COOK_REL * l.cook_real
        } else {
            Tolerance::FIT_PARAMETERS.accepts(cook, l.cook_real)
        };
        assert!(
            ok,
            "{who}: Cook's distance {cook} from the refit block, {} recomputed from the independent shift",
            l.cook_real
        );
    }
}

// ------------------------------------------------------------------------------------- bounds

/// Every bound of `PopInfluenceBounds` against the measurement. A failure names the measured value.
fn check_bounds(m: &Measured, b: &PopInfluenceBounds) {
    let pick = |f: &PopInfluenceFamilies, fam: Family| match fam {
        Family::Theta => f.theta,
        Family::Omega => f.omega,
        Family::Xi => f.xi,
    };
    for fam in FAMILIES {
        let all = m.worst(fam, false);
        assert!(
            all <= pick(&b.worst, fam),
            "{fam:?}: worst |one-step - real| / max(|real|, SE) = {all} over every subject, bound {}",
            pick(&b.worst, fam)
        );
        let bulk = m.worst(fam, true);
        assert!(
            bulk <= pick(&b.bulk, fam),
            "{fam:?}: worst over every subject but {} = {bulk}, bound {}",
            m.top_one_step().id,
            pick(&b.bulk, fam)
        );
        let med = m.median(fam);
        assert!(
            med <= pick(&b.median, fam),
            "{fam:?}: median {med}, bound {}",
            pick(&b.median, fam)
        );
    }
    let cook = m.cook_ratios();
    assert!(
        worst_of(&cook) <= b.cook_ratio,
        "Cook's distance: worst one-step/real factor {}, bound {}",
        worst_of(&cook),
        b.cook_ratio
    );
    assert!(
        median(cook.clone()) <= b.cook_ratio_median,
        "Cook's distance: median factor {}, bound {}",
        median(cook),
        b.cook_ratio_median
    );
    let dofv = m.delta_ofv_ratios();
    assert!(
        worst_of(&dofv) <= b.delta_ofv_ratio,
        "predicted change of the OFV: worst one-step/real factor {}, bound {}",
        worst_of(&dofv),
        b.delta_ofv_ratio
    );
    assert!(
        median(dofv.clone()) <= b.delta_ofv_ratio_median,
        "predicted change of the OFV: median factor {}, bound {}",
        median(dofv),
        b.delta_ofv_ratio_median
    );
    // Both the quadratic model and the refit lower the remaining objective.
    for l in &m.loos {
        assert!(
            l.screen_delta_ofv < 0.0 && l.real_delta_ofv < 0.0,
            "{}",
            l.id
        );
    }
}

#[test]
fn influence_one_step_against_refits_focei_diagonal_cohort() {
    let m = case_foce_i_diagonal();
    check_bounds(m, &POP_INFLUENCE_FOCEI_DIAGONAL);

    // Named case: the outlier S8 is the most influential subject by the one-step Cook's distance,
    // the real refit puts it among the two most influential too, and its shift on cl has the right
    // sign (the size is 7.8 times too large).
    assert_eq!(m.top_one_step().id, "S8");
    assert!(m.top_ids(2, true).contains("S8"));
    let s8 = m.loo("S8");
    let cl = m.position("cl");
    assert!(s8.one_step[cl] < 0.0 && s8.real[cl] < 0.0);
    // The two most influential subjects are the same pair by the one-step and by the real distance,
    // and the subject with the largest drop of the remaining OFV is the same one.
    assert_eq!(m.top_ids(2, false), m.top_ids(2, true));
    assert_eq!(m.top_delta_ofv(false).id, m.top_delta_ofv(true).id);

    // S3, which the real Cook's distance ranks first: the refit without it sends omega[ka,ka] to
    // zero, the "variance goes to 0" event that POP-INF-11 says the one-step formula cannot see. On
    // the log scale of phi that is a shift of about -8.8, so the real Cook's distance of S3 is not a
    // calibrated distance. The test states the event, not the ranking it causes.
    let s3 = m.loo("S3");
    assert!(s3.refit[m.position("omega[ka,ka]")] < 1e-6 * m.base[m.position("omega[ka,ka]")]);
    assert_eq!(m.top_real().id, "S3");
}

/// What the refits tell, read from the `refit` blocks of the same answer (item 3). The screen ranks
/// the subjects by `delta_ofv`; its first subject is the one whose refit lowers the remaining OFV the
/// most, and the subject with the largest real Cook's distance is among the refitted ones and has
/// the largest `refit.cook_distance` there. The screen's own Cook's distance does not find it: that is
/// the known gap of POP-INF-11, stated in `influence_screen_cook_top_is_not_the_refit_cook_top`.
fn check_refits_find_the_real_top(m: &Measured) {
    let a = &m.answer;
    // The harness's real top by change of the remaining OFV, over every subject.
    let real_top = m.top_delta_ofv(true).id.clone();
    assert_eq!(a.refit_ranking.len(), a.n_subjects);
    assert_eq!(a.refit_ranking[0], real_top, "first of the ranking");
    let by_refit_delta = a
        .subjects
        .iter()
        .min_by(|x, y| {
            let dx = x.refit.as_ref().unwrap().delta_ofv.unwrap();
            let dy = y.refit.as_ref().unwrap().delta_ofv.unwrap();
            dx.total_cmp(&dy)
        })
        .unwrap();
    assert_eq!(by_refit_delta.id, real_top, "most negative refit.delta_ofv");

    // The default of three: its refits are those of the full list, and the real Cook top is there.
    let top3: Vec<&str> = a.refit_ranking.iter().take(3).map(String::as_str).collect();
    let real_cook_top = m.top_real().id.as_str();
    assert!(
        top3.contains(&real_cook_top),
        "the first three of the ranking are {top3:?}, the real Cook top is {real_cook_top}"
    );
    let by_refit_cook = top3
        .iter()
        .max_by(|x, y| {
            let cook = |id: &&str| {
                a.subjects
                    .iter()
                    .find(|s| s.id == **id)
                    .and_then(|s| s.refit.as_ref())
                    .and_then(|r| r.cook_distance)
                    .unwrap()
            };
            cook(x).total_cmp(&cook(y))
        })
        .unwrap();
    assert_eq!(*by_refit_cook, real_cook_top);
}

#[test]
fn influence_refits_match_independent_fits_focei_diagonal_cohort() {
    let m = case_foce_i_diagonal();
    check_refits(m);
    check_refits_find_the_real_top(m);
    // S3's refit sends omega[ka,ka] to 0, and the refit of the group S1..S3 ("head") sends omega[v,v]
    // to 0, in the refit blocks of the answer.
    let collapsed_in = |l: &Loo, group: bool, name: &str| {
        let k = m.position(name);
        let value = m.base[k] + refit_block(m, l, group).dfbeta.as_ref().unwrap()[name];
        value < POP_REFIT_COLLAPSED_VARIANCE * m.base[k]
    };
    assert!(collapsed_in(m.loo("S3"), false, "omega[ka,ka]"));
    let head = m.group_loos.iter().find(|l| l.id == "head").unwrap();
    assert!(collapsed_in(head, true, "omega[v,v]"));
}

#[test]
fn influence_refits_match_independent_fits_fo_diagonal_cohort() {
    let m = case_fo_diagonal();
    check_refits(m);
    check_refits_find_the_real_top(m);
    // The regularized screen of S8 and the refit side by side: the refit is the real thing.
    let s8 = m.answer.subjects.iter().find(|s| s.id == "S8").unwrap();
    assert!(s8.screen.regularized);
    assert!(s8.refit.as_ref().unwrap().delta_ofv.unwrap() < 0.0);
}

#[test]
fn influence_refits_match_independent_fits_focei_block_cohort() {
    let m = case_foce_i_block();
    check_refits(m);
    check_refits_find_the_real_top(m);
    assert_eq!(m.answer.refit_ranking[0], "B7");
}

/// The known gap of POP-INF-11, now stated against the refit blocks of the same answer: the screen's
/// Cook's distance puts S8 first under FOCEI, the refits put S3 first (omega[ka,ka] goes to 0 in S3's
/// refit); under FO the screen puts S3 first and the refits S8. Each is a mismatch between the two
/// blocks of one answer, which is why the command ranks the refits by `delta_ofv` instead.
#[test]
fn influence_screen_cook_top_is_not_the_refit_cook_top() {
    for (m, screen_top, refit_top) in [
        (case_foce_i_diagonal(), "S8", "S3"),
        (case_fo_diagonal(), "S3", "S8"),
    ] {
        let a = &m.answer;
        let top_by = |cook: &dyn Fn(&SubjectInfluence) -> f64| {
            a.subjects
                .iter()
                .max_by(|x, y| cook(x).total_cmp(&cook(y)))
                .unwrap()
                .id
                .clone()
        };
        let screen = top_by(&|s| s.screen.cook_distance.unwrap());
        let refit = top_by(&|s| s.refit.as_ref().unwrap().cook_distance.unwrap());
        assert_eq!((screen.as_str(), refit.as_str()), (screen_top, refit_top));
    }
}

#[test]
fn influence_one_step_against_refits_fo_diagonal_cohort() {
    let m = case_fo_diagonal();
    check_bounds(m, &POP_INFLUENCE_FO_DIAGONAL);
    // Under FO the downdated Hessian of the outlier S8 is not positive definite (smallest pivot
    // -3.14), so S8 takes the regularized branch and no other subject does (the top subject by the
    // one-step Cook's distance under FO is S3, not S8): the branch is compared with a real refit here (Cook 0.620 against 2.02, predicted OFV change
    // -9.88 against -9.97).
    for l in &m.loos {
        assert_eq!(l.regularized, l.id == "S8", "{}", l.id);
    }
    assert_eq!(m.top_ids(2, false), m.top_ids(2, true));
    assert_eq!(m.top_delta_ofv(false).id, m.top_delta_ofv(true).id);
}

#[test]
fn influence_one_step_against_refits_focei_block_cohort() {
    let m = case_foce_i_block();
    check_bounds(m, &POP_INFLUENCE_FOCEI_BLOCK);

    // Named case: B7, the high-volume subject, is the most influential one by the one-step and by
    // the real Cook's distance. Here the formula gets the ranking right and the shift wrong, in size
    // and in sign (omega[v,v] +275 against -0.031, omega[cl,cl] -0.023 against +0.0046).
    assert_eq!(m.top_one_step().id, "B7");
    assert_eq!(m.top_real().id, "B7");
    assert_eq!(m.top_ids(2, false), m.top_ids(2, true));
    assert_eq!(m.top_delta_ofv(false).id, "B7");
    assert_eq!(m.top_delta_ofv(true).id, "B7");

    // The refit of this harness is the refit of the public path: B7 through `run`.
    let estimates: BTreeMap<String, f64> = m
        .names
        .iter()
        .cloned()
        .zip(m.base.iter().copied())
        .collect();
    let mut reduced = restarted_at(&m.request, &estimates);
    reduced.options.exclude_subjects = vec!["B7".to_string()];
    let est = run(&reduced).unwrap().estimate.unwrap();
    let b7 = m.loo("B7");
    let random_effects = m.request.random_effects.clone().unwrap();
    for (k, name) in m.names.iter().enumerate() {
        let want = match family(name) {
            Family::Theta => est.theta[name],
            Family::Xi => est.xi[name.trim_start_matches("xi.")],
            Family::Omega => {
                let inner = name.trim_start_matches("omega[").trim_end_matches(']');
                let (a, c) = inner.split_once(',').unwrap();
                let i = random_effects.iter().position(|x| x == a).unwrap();
                let j = random_effects.iter().position(|x| x == c).unwrap();
                est.omega_full[i][j]
            }
        };
        assert!(
            (b7.refit[k] - want).abs() <= 1e-6 * want.abs().max(1e-3),
            "{name}: {} against {want}",
            b7.refit[k]
        );
    }
}

// ------------------------------------------------------------------------------------- the selection

/// The ranking of POP-INF-12 item 1, written for the test and not shared with the engine: repeatedly
/// take, among the subjects not yet taken, the first one in data order whose screen `delta_ofv` is the
/// smallest finite value; a null or non-finite one only when no finite one is left.
fn naive_ranking(a: &InfluenceAnswer, k: usize) -> Vec<String> {
    let mut taken = vec![false; a.subjects.len()];
    let mut out = Vec::new();
    while out.len() < k.min(a.subjects.len()) {
        let mut best: Option<usize> = None;
        for (i, s) in a.subjects.iter().enumerate() {
            if taken[i] {
                continue;
            }
            let v = s.screen.delta_ofv.filter(|x| x.is_finite());
            let better = match (best, v) {
                (None, _) => true,
                // strictly smaller, so an earlier subject wins a tie (and -0 equals +0)
                (Some(b), Some(x)) => {
                    match a.subjects[b].screen.delta_ofv.filter(|y| y.is_finite()) {
                        Some(y) => x < y,
                        None => true,
                    }
                }
                (Some(_), None) => false,
            };
            if better {
                best = Some(i);
            }
        }
        let Some(b) = best else { break };
        taken[b] = true;
        out.push(a.subjects[b].id.clone());
    }
    out
}

/// The refitted subjects of an answer are exactly its `refit_ranking`, which is `want`.
fn check_selection(a: &InfluenceAnswer, k: usize) {
    let want = naive_ranking(a, k);
    assert_eq!(a.refit_ranking, want, "k = {k}");
    let refitted: Vec<&str> = a
        .subjects
        .iter()
        .filter(|s| s.refit.is_some())
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(refitted.len(), k.min(a.n_subjects), "k = {k}");
    for id in &want {
        assert!(
            refitted.contains(&id.as_str()),
            "{id} is ranked, so refitted"
        );
    }
}

fn influence_of(request: &PopRequest, plan: RefitPlan) -> InfluenceAnswer {
    let groups = S_GROUPS
        .iter()
        .map(|(n, ids)| {
            (
                (*n).to_string(),
                ids.iter().map(|s| (*s).to_string()).collect(),
            )
        })
        .collect();
    influence_with(
        &InfluenceRequest {
            request: request.clone(),
            groups,
        },
        plan,
    )
    .unwrap()
}

#[test]
fn influence_refit_selection_follows_the_screen_ranking_and_the_options() {
    let request = fo_cohort();
    let n = 8;

    // The default of the command: three subjects, every group.
    let default = influence(&InfluenceRequest {
        request: request.clone(),
        groups: S_GROUPS
            .iter()
            .map(|(n, ids)| {
                (
                    (*n).to_string(),
                    ids.iter().map(|s| (*s).to_string()).collect(),
                )
            })
            .collect(),
    })
    .unwrap();
    assert_eq!(DEFAULT_REFIT_TOP, 3);
    check_selection(&default, 3);
    assert!(default.groups.values().all(|g| g.refit.is_some()));

    // k = 0: no subject, the groups still refitted.
    let none = influence_of(
        &request,
        RefitPlan {
            top: 0,
            groups: true,
        },
    );
    check_selection(&none, 0);
    assert!(none.refit_ranking.is_empty());
    assert!(none.subjects.iter().all(|s| s.refit.is_none()));
    assert!(none.groups.values().all(|g| g.refit.is_some()));

    // k above the number of subjects is capped; usize::MAX too (it is the case of `measure`).
    let capped = influence_of(
        &request,
        RefitPlan {
            top: 100,
            groups: false,
        },
    );
    check_selection(&capped, 100);
    assert_eq!(capped.refit_ranking.len(), n);
    // groups = false: no group has a refit, and the subjects do not change.
    assert!(capped.groups.values().all(|g| g.refit.is_none()));

    // The screen, the receipts and the refit of a subject do not depend on k or on the groups: a
    // refit is a function of the request and of who is left out (`refit` of the same subject is
    // the same bit for bit in every run that has it).
    let m = case_fo_diagonal();
    for run in [&default, &none, &capped, &m.answer] {
        for (s, c) in run.subjects.iter().zip(&capped.subjects) {
            assert_eq!(s.screen, c.screen, "{}", s.id);
            assert_eq!(s.ofv, c.ofv, "{}", s.id);
            if let (Some(x), Some(y)) = (&s.refit, &c.refit) {
                assert_eq!(x, y, "{}", s.id);
            }
        }
        for (name, g) in &run.groups {
            if let (Some(x), Some(y)) = (&g.refit, &default.groups[name].refit) {
                assert_eq!(x, y, "{name}");
            }
        }
    }
    // The three of the default are the first three of the full ranking.
    assert_eq!(default.refit_ranking, capped.refit_ranking[..3]);
    // The ranking of the measured case (every subject) is the screen's own order.
    assert_eq!(m.answer.refit_ranking, naive_ranking(&m.answer, n));
}

#[test]
fn influence_refit_ranking_keeps_data_order_for_equal_screens() {
    // S2 appears twice, the copy first. A subject's screen is a function of its own data and of the
    // full-data derivatives, so the two have the same screen to the bit, and the earlier one in the
    // data must be ranked first although "S2" comes before "S2copy" in alphabetical order.
    let mut request = fo_cohort();
    let subjects = request.subjects.as_mut().unwrap();
    let at = subjects.iter().position(|s| s.id == "S2").unwrap();
    let mut copy = subjects[at].clone();
    copy.id = "S2copy".to_string();
    subjects.insert(at, copy);
    let a = influence_of(
        &request,
        RefitPlan {
            top: usize::MAX,
            groups: false,
        },
    );
    let pos = |id: &str| a.subjects.iter().position(|s| s.id == id).unwrap();
    let (copy, orig) = (&a.subjects[pos("S2copy")], &a.subjects[pos("S2")]);
    assert!(pos("S2copy") < pos("S2"));
    assert_eq!(
        copy.screen.delta_ofv, orig.screen.delta_ofv,
        "premise: equal data give an equal screen"
    );
    check_selection(&a, a.n_subjects);
    let rank = |id: &str| a.refit_ranking.iter().position(|x| x == id).unwrap();
    assert_eq!(rank("S2copy") + 1, rank("S2"), "the copy first, then S2");
}

// ------------------------------------------------------------------------------------- a status, not an error

// Reached below: `too_few_subjects` (a group that leaves one subject) and `too_few_observations` (a
// group that leaves two subjects with one observation each, with one free typical value and one error
// parameter). Not reached, and no test says otherwise: a refit that ends `max_iterations`,
// `no_decrease`, `singular`, `non_finite` or `inner_failed` (the request has no iteration cap, and every
// refit of the three cohorts and of the groups below converged, or ended `at_bound`, in at most 38
// iterations), and a refit whose first evaluation at phi fails
// (it starts at the optimum of a fit that evaluated there). The first two are mapped by `status` in
// `refit_without` and have only the unit-level reading of POP-INF-12 item 6.

/// What the harness gets for the same leave-out, run through the public path: the status of the fit,
/// or the code of its refusal.
fn independent_status(request: &PopRequest, exclude: &[String]) -> String {
    let mut reduced = request.clone();
    reduced.options.exclude_subjects = exclude.to_vec();
    match run(&reduced) {
        Ok(answer) => answer.status,
        Err(e) => e.code.id().to_string(),
    }
}

#[test]
fn influence_refit_of_a_group_that_leaves_too_few_subjects_is_a_status() {
    let request = super::tests::mubble_cohort();
    let ids: Vec<String> = (1..=8).map(|k| format!("S{k}")).collect();
    let mut groups = BTreeMap::new();
    groups.insert("leaves_one".to_string(), ids[1..].to_vec());
    // Not refitted, by POP-INF-12 item 3: the whole cohort, and the empty group.
    groups.insert("everyone".to_string(), ids.clone());
    groups.insert("nobody".to_string(), Vec::new());
    let a = influence_with(
        &InfluenceRequest {
            request: request.clone(),
            groups,
        },
        RefitPlan {
            top: 0,
            groups: true,
        },
    )
    .unwrap();
    let r = a.groups["leaves_one"].refit.as_ref().unwrap();
    assert_eq!(r.status, "too_few_subjects");
    assert_eq!(r.status, independent_status(&request, &ids[1..]));
    assert_eq!(r.iterations, 0);
    assert!(r.dfbeta.is_none() && r.cook_distance.is_none());
    assert!(r.delta_ofv.is_none() && r.ofv.is_none());
    // The screen of that group is untouched by the refusal of its refit.
    assert!(a.groups["leaves_one"].screen.dfbeta.is_some());
    assert!(a.groups["everyone"].refit.is_none());
    assert!(a.groups["nobody"].refit.is_none());
}

/// Every refit status the command reports for a group is the status of the same leave-out run as a
/// fit through `exclude_subjects`: the groups of the regularized test leave from 7 to 2 subjects
/// with 8 observations each (16 observations, 8 parameters for the smallest), so a refit may end
/// at a limit, which is then a status.
#[test]
fn influence_group_refit_status_is_the_status_of_the_same_leave_out_fit() {
    let request = super::tests::mubble_cohort();
    let ids: Vec<String> = (1..=8).map(|k| format!("S{k}")).collect();
    let mut groups = BTreeMap::new();
    for keep in 1..=6usize {
        groups.insert(format!("keep_first_{keep}"), ids[keep..].to_vec());
    }
    let a = influence_with(
        &InfluenceRequest {
            request: request.clone(),
            groups: groups.clone(),
        },
        RefitPlan {
            top: 0,
            groups: true,
        },
    )
    .unwrap();
    for (name, members) in &groups {
        let r = a.groups[name].refit.as_ref().unwrap();
        // The harness's fit starts from the user-scale estimates, the engine's from phi: they can
        // legitimately differ on a limit (`max_iterations`), but never between a converged fit and a
        // refusal, and a refusal is the same code.
        let own = independent_status(&request, members);
        let engine_ok = matches!(r.status.as_str(), "converged" | "at_bound");
        let own_ok = matches!(own.as_str(), "converged" | "at_bound");
        assert_eq!(engine_ok, own_ok, "{name}: {} against {own}", r.status);
        assert_eq!(r.dfbeta.is_some(), engine_ok, "{name}");
        assert_eq!(r.cook_distance.is_some(), engine_ok, "{name}");
        assert_eq!(r.delta_ofv.is_some(), engine_ok, "{name}");
        assert_eq!(r.ofv.is_some(), engine_ok, "{name}");
        if !engine_ok {
            assert_eq!(r.status, own, "{name}");
        }
    }
}

/// Six subjects on a one random effect model with v and ka fixed: one free typical value and one
/// error parameter, so the refit of a group that leaves only the two sparse subjects (one
/// observation each) has 2 observations for 2 parameters.
fn sparse_cohort() -> PopRequest {
    let dense: [(&str, f64); 4] = [("D1", 2.2), ("D2", 2.6), ("D3", 1.9), ("D4", 2.9)];
    let times = [0.5, 1.0, 2.0, 4.0, 8.0, 12.0];
    let mut subjects: Vec<SubjectInput> = dense
        .iter()
        .enumerate()
        .map(|(i, (id, cl))| oral_subject(i, id, &times, (*cl, 30.0, 1.4)))
        .collect();
    for (i, (id, cl)) in [("P1", 2.4), ("P2", 2.0)].iter().enumerate() {
        subjects.push(oral_subject(i + 4, id, &[3.0], (*cl, 30.0, 1.4)));
    }
    PopRequest {
        model: Some("pk1.oral_1".to_string()),
        initial: [("cl".to_string(), 2.3)].into_iter().collect(),
        fixed: [("v".to_string(), 30.0), ("ka".to_string(), 1.4)]
            .into_iter()
            .collect(),
        random_effects: Some(vec!["cl".into()]),
        omega: Some(vec![vec![0.08]]),
        omega_shape: Some("diagonal".to_string()),
        error_model: Some("proportional".to_string()),
        error_init: Some(vec![0.1]),
        subjects: Some(subjects),
        ..PopRequest::default()
    }
}

#[test]
fn influence_refit_that_leaves_too_few_observations_is_a_status() {
    let request = sparse_cohort();
    let dense: Vec<String> = ["D1", "D2", "D3", "D4"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let a = influence_with(
        &InfluenceRequest {
            request: request.clone(),
            groups: [("dense".to_string(), dense.clone())].into_iter().collect(),
        },
        RefitPlan {
            top: 0,
            groups: true,
        },
    )
    .unwrap();
    let r = a.groups["dense"].refit.as_ref().unwrap();
    assert_eq!(r.status, "too_few_observations");
    assert_eq!(r.status, independent_status(&request, &dense));
    assert_eq!(r.iterations, 0);
    assert!(r.dfbeta.is_none() && r.cook_distance.is_none());
    assert!(r.delta_ofv.is_none() && r.ofv.is_none());
}

// ------------------------------------------------------------------------------------- the regularized branch

/// A small dense solve with partial pivoting, written here and not shared with the engine.
#[allow(clippy::needless_range_loop)]
fn solve(a: &[Vec<f64>], b: &[f64]) -> Vec<f64> {
    let n = b.len();
    let mut m: Vec<Vec<f64>> = a
        .iter()
        .zip(b)
        .map(|(row, rhs)| row.iter().copied().chain([*rhs]).collect())
        .collect();
    for c in 0..n {
        let p = (c..n)
            .max_by(|&i, &j| m[i][c].abs().total_cmp(&m[j][c].abs()))
            .unwrap();
        m.swap(c, p);
        let pivot_row = m[c].clone();
        for r in c + 1..n {
            let f = m[r][c] / pivot_row[c];
            for (x, t) in m[r].iter_mut().zip(&pivot_row).skip(c) {
                *x -= f * t;
            }
        }
    }
    let mut x = vec![0.0; n];
    for r in (0..n).rev() {
        let tail: f64 = (r + 1..n).map(|k| m[r][k] * x[k]).sum();
        x[r] = (m[r][n] - tail) / m[r][r];
    }
    x
}

/// The smallest pivot met by the elimination of a symmetric matrix without pivoting (the elimination
/// is stopped at the first pivot that is not positive, which is then the answer).
#[allow(clippy::needless_range_loop)]
fn min_pivot(a: &[Vec<f64>]) -> f64 {
    let n = a.len();
    let mut m = a.to_vec();
    let mut smallest = f64::INFINITY;
    for c in 0..n {
        smallest = smallest.min(m[c][c]);
        if m[c][c] <= 0.0 || !m[c][c].is_finite() {
            return smallest;
        }
        let pivot_row = m[c].clone();
        for r in c + 1..n {
            let f = m[r][c] / pivot_row[c];
            for (x, t) in m[r].iter_mut().zip(&pivot_row).skip(c) {
                *x -= f * t;
            }
        }
    }
    smallest
}

/// Whether the symmetric matrix is positive definite: every pivot of the elimination is positive.
#[allow(clippy::needless_range_loop)]
fn is_positive_definite(a: &[Vec<f64>]) -> bool {
    let n = a.len();
    let mut m = a.to_vec();
    for c in 0..n {
        if m[c][c] <= 0.0 || !m[c][c].is_finite() {
            return false;
        }
        let pivot_row = m[c].clone();
        for r in c + 1..n {
            let f = m[r][c] / pivot_row[c];
            for (x, t) in m[r].iter_mut().zip(&pivot_row).skip(c) {
                *x -= f * t;
            }
        }
    }
    true
}

#[test]
fn influence_regularized_downdate_is_flagged_finite_and_the_fallback_step() {
    // The 8-subject cohort, groups that leave only the first subjects in. The Hessian of one to four
    // subjects (8 parameters, 8 observations each) is not positive definite; five or six subjects
    // leave a positive definite H_{-G}, which is the control, as is a leave-two-out group.
    let request = super::tests::mubble_cohort();
    let ids: Vec<String> = (1..=8).map(|k| format!("S{k}")).collect();
    let mut groups = BTreeMap::new();
    for keep in 1..=6usize {
        groups.insert(format!("keep_first_{keep}"), ids[keep..].to_vec());
    }
    groups.insert("leave_S7_S8".to_string(), ids[6..].to_vec());
    let answer = influence(&InfluenceRequest {
        request: request.clone(),
        groups,
    })
    .unwrap();
    for keep in 1..=4 {
        let name = format!("keep_first_{keep}");
        assert!(answer.groups[&name].screen.regularized, "{name}");
    }
    for name in ["keep_first_5", "keep_first_6", "leave_S7_S8"] {
        assert!(!answer.groups[name].screen.regularized, "{name}");
    }
    assert!(answer.subjects.iter().all(|s| !s.screen.regularized));
    for (name, g) in &answer.groups {
        let dfbeta = g.screen.dfbeta.as_ref().unwrap();
        assert!(dfbeta.values().all(|v| v.is_finite()), "{name}");
        let cook = g.screen.cook_distance.unwrap();
        assert!(cook.is_finite() && cook >= 0.0, "{name}");
        assert!(g.screen.delta_ofv.unwrap().is_finite(), "{name}");
        assert!(g.leverage.unwrap().is_finite(), "{name}");
    }

    // The fallback step rebuilt in the test: δ = -H_Σ⁻¹ g_{-G} with H_Σ = Σ_i H_i, the sum of the
    // subject Hessians in subject order (not the total-core matrix H, which the command inverts no
    // more), then Cook's distance δᵀHδ/(2d) with the total-core H, and the quadratic model
    // g_{-G}ᵀδ + ½ δᵀH_{-G}δ with H_{-G} = H − H_G.
    let setup = Setup::new(&request).unwrap();
    let layout = setup.layout();
    let (_, phi, eval) = influence::resolve_point(&setup, &layout).unwrap();
    let problem = Problem {
        setup: &setup,
        layout: &layout,
    };
    let free: Vec<usize> = (0..layout.len())
        .filter(|&j| !layout.on_bound(&phi, j))
        .collect();
    let d = free.len();
    let grad = problem.gradient(&phi, &eval).unwrap();
    let (h, h_subjects) = problem
        .hessian_with_subjects(&phi, &free, &eval.warm(setup.random_effects.len()))
        .unwrap();
    let dense = |m: &crate::linalg::Mat| -> Vec<Vec<f64>> {
        (0..d)
            .map(|i| (0..d).map(|j| m.at(i, j)).collect())
            .collect()
    };
    let h = dense(&h);
    assert!(is_positive_definite(&h));
    let h_sum: Vec<Vec<f64>> = (0..d)
        .map(|a| {
            (0..d)
                .map(|b| h_subjects.iter().map(|m| m.at(a, b)).sum::<f64>())
                .collect()
        })
        .collect();
    for keep in [1usize, 4] {
        let name = format!("keep_first_{keep}");
        let g = &answer.groups[&name];
        let removed: Vec<usize> = (keep..8).collect();
        let g_minus: Vec<f64> = free
            .iter()
            .map(|&j| grad.total[j] - removed.iter().map(|&i| grad.per_subject[i][j]).sum::<f64>())
            .collect();
        let h_minus: Vec<Vec<f64>> = (0..d)
            .map(|a| {
                (0..d)
                    .map(|b| h[a][b] - removed.iter().map(|&i| h_subjects[i].at(a, b)).sum::<f64>())
                    .collect()
            })
            .collect();
        assert!(!is_positive_definite(&h_minus), "{name}");
        let neg_g: Vec<f64> = g_minus.iter().map(|x| -x).collect();
        let delta = solve(&h_sum, &neg_g);
        let quad = |m: &[Vec<f64>]| -> f64 {
            (0..d)
                .map(|a| delta[a] * (0..d).map(|b| m[a][b] * delta[b]).sum::<f64>())
                .sum()
        };
        let cook = quad(&h) / (2.0 * d as f64);
        let dofv =
            g_minus.iter().zip(&delta).map(|(x, y)| x * y).sum::<f64>() + 0.5 * quad(&h_minus);
        let got = g.screen.cook_distance.unwrap();
        assert!(
            (got - cook).abs() <= 1e-9 * cook,
            "{name}: {got} against {cook}"
        );
        let got = g.screen.delta_ofv.unwrap();
        assert!(
            (got - dofv).abs() <= 1e-9 * dofv.abs(),
            "{name}: {got} against {dofv}"
        );
    }
}

// ------------------------------------------------------------------------------------- the printer

/// Prints every number behind the bounds of `caladrius-testkit`.
#[test]
#[ignore = "prints the measurements; about a minute"]
fn print_the_measurements() {
    for (label, m) in [
        ("focei diagonal", case_foce_i_diagonal()),
        ("focei block", case_foce_i_block()),
        ("fo diagonal", case_fo_diagonal()),
    ] {
        eprintln!(
            "== {label}: {} subjects, {} parameters",
            m.loos.len(),
            m.names.len()
        );
        for fam in FAMILIES {
            eprintln!(
                "{fam:?}: worst {:.4e}, worst without the top one-step subject {:.4e}, median {:.4e}",
                m.worst(fam, false),
                m.worst(fam, true),
                m.median(fam)
            );
        }
        for fam in FAMILIES {
            let rel = m.relative_to_real(fam);
            eprintln!(
                "{fam:?}: |one-step - real| / |real|: median {:.4e}, worst {:.4e}",
                median(rel.clone()),
                worst_of(&rel)
            );
        }
        let (cook, dofv) = (m.cook_ratios(), m.delta_ofv_ratios());
        eprintln!(
            "Cook factor: worst {:.4}, median {:.4}; predicted-OFV factor: worst {:.4}, median {:.4}",
            worst_of(&cook),
            median(cook.clone()),
            worst_of(&dofv),
            median(dofv.clone())
        );
        eprintln!("smallest pivot of H: {:.4e}", m.min_pivot_full);
        for (l, group, r) in all_refits(m) {
            let g = gaps(m, l, group, r);
            eprintln!(
                "refit {}{}: status {} (harness {}), iterations {}, max |dphi| {:.2}; gaps: parameter {:.2e} ({}), ofv {:.2e}, cook {:.2e}, delta_ofv {:.2e}, identity {:.2e}",
                if group { "group " } else { "" },
                l.id,
                r.status,
                l.status,
                r.iterations,
                l.phi_shift,
                g.parameter.0,
                g.parameter.1,
                g.ofv,
                g.cook,
                g.delta_ofv,
                g.delta_identity
            );
            for (k, n) in m.names.iter().enumerate() {
                let engine = m.base[k] + r.dfbeta.as_ref().unwrap()[n];
                if Tolerance::FIT_PARAMETERS.error(engine, l.refit[k]) > 1e-8 {
                    eprintln!(
                        "    {n}: engine {engine:.6e}, harness {:.6e}, full {:.6e}",
                        l.refit[k], m.base[k]
                    );
                }
            }
        }
        for l in &m.loos {
            let cells: Vec<String> = m
                .names
                .iter()
                .enumerate()
                .map(|(k, n)| {
                    format!(
                        "{n}: {:+.3e}/{:+.3e} (se {:.2e})",
                        l.one_step[k], l.real[k], m.se[k]
                    )
                })
                .collect();
            eprintln!(
                "{} pivot of H-H_i {:.4e} (regularized {}); cook {:.4e}/{:.4e} dOFV {:+.4e}/{:+.4e}  {}",
                l.id,
                l.min_pivot_minus,
                l.regularized,
                l.cook_one_step,
                l.cook_real,
                l.screen_delta_ofv,
                l.real_delta_ofv,
                cells.join("  ")
            );
        }
    }
}
