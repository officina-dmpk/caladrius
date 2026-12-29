//! How the fit and simulation pages talk to the engine: open a page, generate the starting values,
//! redraw the live curve and the objective at every change, run, store. Each step is a command
//! (`fit.initial_estimates`, `model.simulate`, `fit.evaluate`, `fit.run`); nothing is computed here.
//! The live calls are quiet: a refused value shows its sentence on the page, not in the status bar.

use caladrius_engine::project::{Purpose, WorksheetId};
use serde_json::Value;

use crate::app::{Notice, NoticeKind, Selection, UiApp};
use crate::fit::{self, FitPage};
use crate::fmt;
use crate::modelinfo::Compartments;
use crate::sim::SimPage;

impl UiApp {
    /// The worksheet the person has selected: the one in view, or the one the open page reads.
    pub(crate) fn selected_worksheet(&self) -> Option<u64> {
        if self.shown() == crate::app::Shown::Pop {
            return self.state.pop.as_ref().map(|p| p.worksheet);
        }
        match &self.state.selection {
            Selection::Worksheet(id) => Some(*id),
            Selection::Analysis(_) | Selection::NewFit => self
                .state
                .nca
                .as_ref()
                .map(|p| p.worksheet)
                .or_else(|| self.state.fit.as_ref().map(|p| p.worksheet))
                .or_else(|| self.state.plot.as_ref().and_then(|p| p.worksheet())),
            _ => None,
        }
    }

    /// The infusion duration that the dose row of a subject gives (DAT-USE-01, DAT-USE-02): the
    /// project's own reading of the worksheet. `None` when the row is not an infusion, or when the
    /// subject cannot be read (the command then says why).
    pub(crate) fn dose_duration(
        &self,
        worksheet: u64,
        subject: &str,
        purpose: Purpose,
    ) -> Option<f64> {
        let ws = self
            .engine
            .project()
            .worksheet(WorksheetId(worksheet))
            .ok()?;
        ws.subject_data(&ws.dataset(), Some(subject), purpose)
            .ok()?
            .infusion_duration
    }

    /// The dose rows may have changed (a cell, the role of a column, a run of a stored analysis):
    /// the open pages read their infusion durations again.
    pub(crate) fn follow_dose_rows(&mut self) {
        if let Some(mut page) = self.state.nca.take() {
            page.follow_file_duration(self.dose_duration(
                page.worksheet,
                &page.subject,
                Purpose::Nca,
            ));
            self.state.nca = Some(page);
        }
        if let Some(mut page) = self.state.fit.take() {
            page.follow_file_duration(self.dose_duration(
                page.worksheet,
                &page.subject,
                Purpose::Fit,
            ));
            self.state.fit = Some(page);
        }
        self.read_file_durations();
    }

    /// A command that is asked at every change: its refusal is a sentence for the page.
    fn ask(&mut self, id: &str, params: Value) -> Result<Value, String> {
        self.engine
            .execute(id, params)
            .map_err(|e| fmt::plain(&e.message))
    }

    fn info_notice(&mut self, text: &str) {
        self.notice = Some(Notice {
            kind: NoticeKind::Info,
            text: text.to_owned(),
        });
    }

    // ---- fit -------------------------------------------------------------------------------

    /// A new fit page for the worksheet in view, with starting values generated from its data.
    pub(crate) fn new_fit(&mut self) {
        self.new_fit_with(Compartments::One);
    }

    /// A new fit page with this number of compartments picked.
    pub(crate) fn new_fit_with(&mut self, compartments: Compartments) {
        let worksheet = match &self.state.selection {
            Selection::Worksheet(id) => Some(*id),
            _ => self.overview.worksheets.first().map(|w| w.id),
        };
        let Some(id) = worksheet else {
            self.info_notice("Open a CSV file first: a fit needs a worksheet.");
            return;
        };
        self.new_fit_for(id, compartments, None, None, None, None, None);
    }

    /// A new fit page targeting a specific worksheet, optionally pre-filled from an NCA result.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_fit_for(
        &mut self,
        id: u64,
        compartments: Compartments,
        subject: Option<String>,
        route: Option<crate::nca::RouteChoice>,
        infusion_duration: Option<f64>,
        dose: Option<f64>,
        notice: Option<String>,
    ) {
        self.refresh_sheet(id);
        let chosen_subject = subject
            .filter(|s| {
                self.sheet
                    .as_ref()
                    .is_some_and(|sh| sh.info.subjects.contains(s))
            })
            .or_else(|| {
                self.sheet
                    .as_ref()
                    .and_then(|s| s.info.subjects.first().cloned())
            })
            .unwrap_or_default();
        self.state.nca = None;
        self.state.sim = None;
        let mut page = FitPage::new(id, chosen_subject);
        page.compartments = compartments;
        if let Some(route) = route {
            page.input = match route {
                crate::nca::RouteChoice::Extravascular => crate::modelinfo::Input::FirstOrder,
                crate::nca::RouteChoice::IvBolus => crate::modelinfo::Input::Bolus,
                crate::nca::RouteChoice::IvInfusion => {
                    if let Some(d) = infusion_duration {
                        page.duration = d;
                        page.duration_typed = true;
                    }
                    crate::modelinfo::Input::Infusion
                }
            };
        }
        page.dose_override = dose;
        // The defaults of the settings, for what differs from the engine's.
        page.options = self.settings.fit_options();
        page.weighting.clone_from(&self.settings.fit.weighting);
        self.state.fit = Some(page);
        self.state.selection = Selection::NewFit;
        self.notice = notice.map(|text| Notice {
            kind: NoticeKind::Info,
            text,
        });
        self.fit_changed(true);
    }

    /// The page of a stored fit. Its starting values are the ones it was run from.
    pub(crate) fn open_fit(&mut self, view: &Value) {
        let Some(mut page) = FitPage::from_view(view) else {
            self.state.fit = None;
            self.info_notice("This fit uses a model the page does not know; use `caladrius-cli`.");
            return;
        };
        self.refresh_sheet(page.worksheet);
        page.preview.dose = page.view.as_ref().and_then(|v| v.dose);
        let file = self.dose_duration(page.worksheet, &page.subject, Purpose::Fit);
        page.follow_file_duration(file);
        if page.initial.is_empty() {
            let from_trace = page.ok().and_then(|ok| {
                let row = ok.trace.first()?;
                Some(
                    ok.parameters
                        .iter()
                        .cloned()
                        .zip(row.estimates.iter().copied())
                        .collect(),
                )
            });
            if let Some(initial) = from_trace {
                page.initial = initial;
            }
        }
        let generate = page.initial.is_empty();
        self.state.nca = None;
        self.state.sim = None;
        self.state.fit = Some(page);
        if generate {
            self.fit_changed(true);
        } else {
            self.fit_preview();
        }
    }

    /// The page changed: generate the starting values again when asked, then redraw the live curve.
    pub(crate) fn fit_changed(&mut self, regenerate: bool) {
        if regenerate {
            let file = self
                .state
                .fit
                .as_ref()
                .and_then(|p| self.dose_duration(p.worksheet, &p.subject, Purpose::Fit));
            if let Some(page) = self.state.fit.as_mut() {
                page.follow_file_duration(file);
            }
            // The engine generates starting values for one compartment only (specs/fit.md OF-08);
            // for two, the page asks the person for every one and offers placeholders to edit.
            let automatic = self.state.fit.as_ref().map(FitPage::automatic_estimates);
            if automatic == Some(false) {
                if let Some(page) = self.state.fit.as_mut() {
                    page.seed_placeholders();
                    page.start_error = None;
                }
            } else if let Some(page) = self.state.fit.as_ref() {
                let answer = self.ask("fit.initial_estimates", page.initial_params());
                if let Some(page) = self.state.fit.as_mut() {
                    match answer {
                        Ok(v) => {
                            page.adopt_initial(&v);
                            page.start_error = None;
                        }
                        Err(message) => {
                            page.initial.clear();
                            page.pending.clear();
                            page.start_error = Some(message);
                        }
                    }
                }
            }
        }
        self.fit_preview();
    }

    /// The live curve of the starting values and their objective, from the engine.
    pub(crate) fn fit_preview(&mut self) {
        let Some(page) = self.state.fit.as_ref() else {
            return;
        };
        let observed = self
            .sheet
            .as_ref()
            .map(|s| fit::observed(&s.info, &s.table, &page.subject))
            .unwrap_or_default();
        let end = fit::last_time(&observed);
        let complete = page
            .parameters()
            .iter()
            .all(|n| page.initial.contains_key(*n));
        let evaluate = page.evaluate_params();
        // The objective first: it also tells the dose the worksheet holds, which the curve needs
        // when no starting values were generated (two compartments).
        let evaluated = if complete {
            self.ask("fit.evaluate", evaluate)
        } else {
            Err(
                "Give a starting value for every parameter, or generate them from the data."
                    .to_owned(),
            )
        };
        if let (Some(page), Ok(v)) = (self.state.fit.as_mut(), &evaluated)
            && let Some(dose) = v.get("dose").and_then(Value::as_f64)
        {
            page.preview.dose = Some(dose);
        }
        let simulate = self
            .state
            .fit
            .as_ref()
            .and_then(|page| end.and_then(|e| page.simulate_params(e)));
        let simulated = simulate.map(|p| self.ask("model.simulate", p));
        if let Some(page) = self.state.fit.as_mut() {
            page.adopt_preview(simulated, evaluated);
        }
    }

    /// Fits the model from the starting values on the page.
    pub(crate) fn run_fit(&mut self) {
        self.follow_dose_rows();
        let Some(mut page) = self.state.fit.take() else {
            return;
        };
        match self.call("fit.run", page.run_params()) {
            Ok(view) => {
                page.adopt(&view);
                self.notice = None;
            }
            Err(message) => page.error = Some(message),
        }
        let analysis = page.analysis;
        let worksheet = page.worksheet;
        self.state.fit = Some(page);
        self.refresh_overview();
        self.refresh_sheet(worksheet);
        if let Some(id) = analysis {
            self.state.selection = Selection::Analysis(id);
        }
    }

    // ---- simulation ------------------------------------------------------------------------

    /// A new simulation page, drawn at once. It takes its units from the selected worksheet.
    pub(crate) fn new_simulation(&mut self) {
        self.new_simulation_with(Compartments::One);
    }

    /// A new simulation page with this number of compartments picked.
    pub(crate) fn new_simulation_with(&mut self, compartments: Compartments) {
        let worksheet = self.selected_worksheet();
        if let Some(id) = worksheet {
            self.refresh_sheet(id);
        }
        let mut page = SimPage::new();
        page.compartments = compartments;
        page.worksheet =
            worksheet.filter(|id| self.sheet.as_ref().is_some_and(|s| s.info.id == *id));
        self.state.nca = None;
        self.state.fit = None;
        self.state.sim = Some(page);
        self.state.selection = Selection::NewSimulation;
        self.notice = None;
        self.sim_changed();
    }

    /// The page of a stored simulation, drawn again from its parameters.
    pub(crate) fn open_simulation(&mut self, view: &Value) {
        let Some(mut page) = SimPage::from_view(view) else {
            self.state.sim = None;
            self.info_notice("This simulation uses a model the page does not know.");
            return;
        };
        // The simulation uses the units of the worksheet in view, if any.
        page.worksheet = self.selected_worksheet();
        if let Some(id) = page.worksheet {
            self.refresh_sheet(id);
        }
        self.state.nca = None;
        self.state.fit = None;
        self.state.sim = Some(page);
        self.sim_changed();
    }

    /// The curve of the engine for the parameters on the page.
    pub(crate) fn sim_changed(&mut self) {
        let Some(page) = self.state.sim.as_ref() else {
            return;
        };
        let answer = self.ask("model.simulate", page.params(false));
        if let Some(page) = self.state.sim.as_mut() {
            page.adopt(answer);
        }
    }

    /// Stores the simulation as an analysis of the project.
    pub(crate) fn sim_save(&mut self) {
        // A page saved before updates that analysis; one that was removed since starts over.
        let gone = self
            .state
            .sim
            .as_ref()
            .and_then(|p| p.analysis)
            .filter(|id| {
                !self
                    .engine
                    .project()
                    .analyses()
                    .iter()
                    .any(|a| a.id().0 == *id)
            });
        if gone.is_some()
            && let Some(page) = self.state.sim.as_mut()
        {
            page.analysis = None;
        }
        let Some(page) = self.state.sim.as_ref() else {
            return;
        };
        let updating = page.analysis.is_some();
        let params = page.params(true);
        let Ok(answer) = self.call("model.simulate", params) else {
            return;
        };
        if let Some(page) = self.state.sim.as_mut() {
            page.adopt(Ok(answer));
        }
        self.refresh_overview();
        if let Some(id) = self.state.sim.as_ref().and_then(|p| p.analysis) {
            self.state.selection = Selection::Analysis(id);
        }
        self.info_notice(if updating {
            "Updated the saved simulation."
        } else {
            "Saved as an analysis in the project tree."
        });
    }
}
