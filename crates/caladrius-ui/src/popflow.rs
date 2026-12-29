//! How the population-fit page talks to the engine: open a page, run `pop.fit`, open a stored one.
//! The call is synchronous; the page measures how long it took with the clock the program gives
//! ([`UiApp::set_stopwatch`]; the wall time shown beside the result) and keeps that measure out of
//! the analysis, whose seal hashes the answer only.

use std::collections::BTreeMap;

use caladrius_engine::project::{Purpose, WorksheetId};
use caladrius_engine::{CommandError, Engine};
use serde_json::{Value, json};

use crate::app::{Notice, NoticeKind, Selection, UiApp};
use crate::fmt;
use crate::pop::{FileDurations, PopPage};

impl UiApp {
    /// Runs one engine command and says how long it took, in seconds, when the program gave a
    /// clock.
    fn timed(&mut self, id: &str, params: Value) -> (Result<Value, CommandError>, Option<f64>) {
        let watch = self.stopwatch;
        let start = watch.map(|now| now());
        let answer = Engine::execute(&mut self.engine, id, params);
        let wall = match (watch, start) {
            (Some(now), Some(start)) => Some(now() - start).filter(|t| t.is_finite() && *t >= 0.0),
            _ => None,
        };
        (answer, wall)
    }

    /// A new population fit for the worksheet in view, or the first worksheet with several
    /// subjects.
    pub(crate) fn new_pop_fit(&mut self) {
        let worksheet = match &self.state.selection {
            Selection::Worksheet(id) => Some(*id),
            _ => self
                .selected_worksheet()
                .or_else(|| {
                    self.overview
                        .worksheets
                        .iter()
                        .find(|w| w.subjects.len() > 1)
                        .map(|w| w.id)
                })
                .or_else(|| self.overview.worksheets.first().map(|w| w.id)),
        };
        let Some(id) = worksheet else {
            self.notice = Some(Notice {
                kind: NoticeKind::Info,
                text: "Open a CSV file first: a population fit needs a worksheet with a subject column."
                    .to_owned(),
            });
            return;
        };
        self.new_pop_fit_for(id);
    }

    /// A new population fit for the specified worksheet.
    pub(crate) fn new_pop_fit_for(&mut self, id: u64) {
        self.refresh_sheet(id);
        self.state.pop = Some(Box::new(PopPage::new(id)));
        self.read_file_durations();
        self.state.selection = Selection::NewPopFit;
        self.notice = None;
    }

    /// The worksheet of the page changed: read it again for its units and subjects.
    pub(crate) fn pop_changed(&mut self) {
        if let Some(id) = self.state.pop.as_ref().map(|p| p.worksheet) {
            self.refresh_sheet(id);
            self.read_file_durations();
        }
    }

    /// Reads what the dose rows give as infusion durations, for the subjects that `pop.fit` takes:
    /// the ones the data checks accept and the person does not exclude.
    pub(crate) fn read_file_durations(&mut self) {
        let Some(page) = self.state.pop.as_ref() else {
            return;
        };
        let excluded = page.excluded_subjects();
        let durations = self
            .engine
            .project()
            .worksheet(WorksheetId(page.worksheet))
            .map(|ws| {
                let ds = ws.dataset();
                FileDurations::of(
                    ws.analysis_subjects(&ds)
                        .into_iter()
                        .filter(|s| !excluded.contains(&s.as_str()))
                        .filter_map(|s| {
                            let data = ws.subject_data(&ds, Some(&s), Purpose::Fit).ok()?;
                            Some((s, data.infusion_duration))
                        }),
                )
            })
            .unwrap_or_default();
        if let Some(page) = self.state.pop.as_mut() {
            page.file_durations = durations;
        }
    }

    /// The doses a `pop.fit` read for each subject of `answer`: the project's own reading of the
    /// worksheet, as `pop.fit` does it when no dose is given. `None` when the worksheet is not
    /// there, a subject cannot be read, or it has no dose.
    fn fitted_doses(&self, worksheet: u64, answer: &Value) -> Option<BTreeMap<String, f64>> {
        let ws = self
            .engine
            .project()
            .worksheet(WorksheetId(worksheet))
            .ok()?;
        let ds = ws.dataset();
        let mut doses = BTreeMap::new();
        for s in answer.get("subjects")?.as_array()? {
            let id = s.get("id")?.as_str()?;
            let data = ws.subject_data(&ds, Some(id), Purpose::Fit).ok()?;
            doses.insert(id.to_owned(), data.profile.dose?);
        }
        Some(doses)
    }

    /// The doses of a stored fit's view, only when the view says the result is fresh: a stored fit
    /// whose worksheet changed since is stale, and the page cannot tell what data it read.
    fn doses_of_fresh_view(&self, view: &Value) -> Option<BTreeMap<String, f64>> {
        if view.pointer("/status/state")?.as_str()? != "fresh" {
            return None;
        }
        let worksheet = view.pointer("/spec/worksheet")?.as_u64()?;
        self.fitted_doses(worksheet, view.get("result")?)
    }

    /// Fits the population model of the page (`pop.fit`).
    pub(crate) fn run_pop_fit(&mut self) {
        self.read_file_durations();
        let Some(mut page) = self.state.pop.take() else {
            return;
        };
        match page.params() {
            Err(message) => page.error = Some(message),
            Ok(params) => {
                let (answer, wall) = self.timed("pop.fit", params.clone());
                match answer {
                    Ok(answer) => {
                        page.adopt_answer(params, answer, wall);
                        let doses = page
                            .run
                            .as_ref()
                            .and_then(|r| self.fitted_doses(page.worksheet, &r.answer));
                        let seal = self.seal_of_last_command();
                        if let Some(run) = page.run.as_mut() {
                            run.seal = seal;
                            run.match_reference(doses.as_ref());
                        }
                        self.notice = None;
                    }
                    Err(e) => {
                        let message = fmt::plain(&e.message);
                        self.notice = Some(Notice {
                            kind: NoticeKind::Error,
                            text: message.clone(),
                        });
                        page.error = Some(message);
                    }
                }
            }
        }
        let analysis = page.analysis;
        let worksheet = page.worksheet;
        self.state.pop = Some(page);
        self.refresh_overview();
        self.refresh_sheet(worksheet);
        if let Some(id) = analysis {
            self.state.selection = Selection::Analysis(id);
        }
    }

    /// The page of a stored population fit.
    pub(crate) fn open_pop(&mut self, view: &Value) {
        let Some(mut page) = PopPage::from_view(view) else {
            self.notice = Some(Notice {
                kind: NoticeKind::Info,
                text: "This population fit cannot be read by the page; use caladrius-cli."
                    .to_owned(),
            });
            return;
        };
        let doses = self.doses_of_fresh_view(view);
        if let Some(run) = page.run.as_mut() {
            run.match_reference(doses.as_ref());
        }
        self.refresh_sheet(page.worksheet);
        self.state.pop = Some(Box::new(page));
        self.read_file_durations();
    }

    /// Runs a stored analysis again (`analysis.run`), timing a population fit like a run of its
    /// page.
    pub(crate) fn run_again(&mut self, id: u64) {
        let (answer, wall) = self.timed("analysis.run", json!({ "analysis": id }));
        match answer {
            Ok(view) => {
                let doses = self.doses_of_fresh_view(&view);
                if let Some(page) = self.state.pop.as_mut().filter(|p| p.analysis == Some(id)) {
                    page.adopt_view(&view, wall);
                }
                let seal = self.seal_of_last_command();
                if let Some(run) = self
                    .state
                    .pop
                    .as_mut()
                    .filter(|p| p.analysis == Some(id))
                    .and_then(|p| p.run.as_mut())
                {
                    run.seal = seal;
                    run.match_reference(doses.as_ref());
                }
                self.adopt_run(&view);
                // The run used what the analysis stores: a stored route or duration shows as such.
                // What the person typed since, or the page of another subject or model, stays.
                if let Some(page) = self.state.nca.as_mut().filter(|p| p.analysis == Some(id))
                    && let Some(stored) = crate::nca::NcaPage::from_view(&view)
                    && !page.route_chosen
                    && page.subject == stored.subject
                {
                    page.route = stored.route;
                    page.infusion_duration = stored.infusion_duration;
                    page.route_chosen = stored.route_chosen;
                }
                if let Some(page) = self.state.fit.as_mut().filter(|p| p.analysis == Some(id))
                    && let Some(stored) = crate::fit::FitPage::from_view(&view)
                    && !page.duration_typed
                    && page.subject == stored.subject
                    && page.model().id == stored.model().id
                {
                    page.duration = stored.duration;
                    page.duration_typed = stored.duration_typed;
                }
                self.follow_dose_rows();
                if self
                    .state
                    .fit
                    .as_ref()
                    .is_some_and(|p| p.analysis == Some(id))
                {
                    self.fit_preview();
                }
                self.refresh_overview();
            }
            Err(e) => {
                let message = fmt::plain(&e.message);
                if let Some(page) = self.state.pop.as_mut().filter(|p| p.analysis == Some(id)) {
                    page.error = Some(message.clone());
                }
                self.notice = Some(Notice {
                    kind: NoticeKind::Error,
                    text: message,
                });
            }
        }
    }
}
