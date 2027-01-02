//! The application: the project tree, the screens, and the one place where the engine is called.
//! The screens draw and return [`Action`]s; the application applies them through `caladrius-engine`
//! commands and then reads the new state back. Nothing here computes a number or reads a file.

use caladrius_engine::Engine;
use caladrius_engine::project::Purpose;
use egui::{RichText, Ui};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::entry::{self, DataEntry};
use crate::fit::FitPage;
use crate::fitform;
use crate::fmt;
use crate::import::{self, PendingImport};
use crate::model::{Overview, Table, WorksheetInfo, read};
use crate::modelinfo::Compartments;
use crate::nca::{self, NcaPage};
use crate::palette::{self, CommandLine, PaletteState};
use crate::plotpage::{self, PlotPage};
use crate::pop::PopPage;
use crate::poppage;
use crate::projectfile::{FileState, Guarded};
use crate::projectmenu;
use crate::settings::{Settings, ThemeChoice};
use crate::settingspage;
use crate::sheet::{self, Rejected};
use crate::sim::{self, SimPage};
use crate::theme::{ThemeMode, Tokens};
use crate::verify::{self, Verification};

/// What a screen asks for. Applied after the frame, through engine commands.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Select(Selection),
    OpenCsv,
    /// Type or paste data into a table instead of opening a file.
    OpenEntry,
    /// Check the typed table and make it a worksheet (`data.preview`, then `data.import`).
    EntryCreate,
    /// Leave the typed table, dropping it.
    EntryCancel,
    /// A new NCA from the worksheet in view.
    NewAnalysis,
    /// A new model fit from the worksheet in view.
    NewFit,
    /// A new model simulation (no worksheet needed).
    NewSimulation,
    /// A new model fit with this number of compartments picked.
    NewFitWith(Compartments),
    /// A new model simulation with this number of compartments picked.
    NewSimulationWith(Compartments),
    /// The fit page changed: show the live curve again; `regenerate` also asks for new starting
    /// values from the data (the subject, model or dose changed).
    FitChanged {
        regenerate: bool,
    },
    /// Fit the model (`fit.run`).
    RunFit,
    /// The simulation page changed: ask `model.simulate` again.
    SimChanged,
    /// Store the simulation in the project.
    SimSave,
    ToggleTheme,
    /// Explicitly choose light, dark, or system theme from the top-bar icon switcher.
    SetTheme(ThemeChoice),
    /// The NCA page changed: ask `nca.run` again.
    RunNca,
    /// Re-run a stale analysis with its stored options.
    RunAgain(u64),
    SetCell {
        worksheet: u64,
        row: usize,
        column: String,
        text: String,
    },
    SetColumn {
        worksheet: u64,
        column: String,
        role: Option<String>,
        unit: Option<String>,
    },
    ImportReload,
    ImportConfirm,
    ImportCancel,
    /// A message for the status bar.
    Notice(String),
    /// Start a new empty project (asks first when there are unsaved changes).
    NewProject,
    /// Open a project file (asks first when there are unsaved changes).
    OpenProject,
    /// Save the project (asks for a file name when it has none).
    SaveProject,
    /// Save the project under another file name.
    SaveProjectAs,
    /// Verify a project file: run its history again and check every step against its seal. The
    /// project in the window is not touched, so nothing is asked first.
    VerifyProject,
    /// Leave the verification page.
    CloseVerification,
    /// Close the application (asks first when there are unsaved changes).
    Quit,
    /// The answers to "save the changes?".
    GuardSave,
    GuardDiscard,
    GuardCancel,
    /// Open the command palette (Ctrl+K).
    OpenPalette,
    ClosePalette,
    /// Run the palette entry with this key.
    PaletteRun(String),
    /// Say what the project holds (`project.describe`).
    DescribeProject,
    /// Open the settings page.
    OpenSettings,
    /// Change one setting, by its key (`nca.auc_method`).
    SetSetting {
        key: String,
        value: Value,
    },
    /// Put one setting back to its default.
    ResetSetting(String),
    /// Take the decimal mark the system locale suggests.
    UseSystemSuggestion,
    /// A new plot of the worksheet in view (`plot.xy`).
    NewPlot,
    /// A new plot of a fit already run: the fit and the view (`observed_predicted`...).
    NewFitPlot {
        fit: u64,
        view: String,
    },
    /// The options of the plot page changed: draw it again.
    PlotChanged,
    /// Save the SVG of this plot (`export.plot`).
    ExportPlot(u64),
    /// Save a worksheet or analysis table as CSV (`export.table`).
    ExportTable {
        table: String,
        analysis: Option<u64>,
        worksheet: Option<u64>,
    },
    /// A new population fit of the worksheet in view (`pop.fit`).
    NewPopFit,
    /// The worksheet of the population-fit page changed.
    PopChanged,
    /// Fit the population model of the page (`pop.fit`).
    RunPopFit,
    /// Show or hide the right settings inspector.
    ToggleInspector,
    /// Launch a new NCA on a specific worksheet.
    NewAnalysisFor(u64),
    /// Launch a new model fit on a specific worksheet, optionally pre-filled with context.
    NewFitFor {
        worksheet: u64,
        subject: Option<String>,
        route: Option<nca::RouteChoice>,
        infusion_duration: Option<f64>,
        dose: Option<f64>,
    },
    /// Launch a new model fit inheriting worksheet, subject, route and dose from the open NCA.
    NewFitFromNca,
    /// Launch a new XY plot on a specific worksheet.
    NewPlotFor(u64),
    /// Launch a new population fit on a specific worksheet.
    NewPopFitFor(u64),
}

/// What the engine understood of a typed cell, when that is not what was typed (`3,25` is 3.25).
fn understood_note(typed: &str, answer: &Value) -> Option<String> {
    let typed = typed.trim();
    match answer.get("understood")? {
        Value::Number(n) => {
            let shown = crate::fmt::exact_point(n.as_f64()?);
            (typed != shown).then(|| format!("Read `{typed}` as {shown}."))
        }
        Value::Null if !typed.is_empty() => Some(format!("Read `{typed}` as a missing value.")),
        _ => None,
    }
}

/// What the main area shows.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Selection {
    #[default]
    Welcome,
    Import,
    /// The table to type or paste data into.
    Entry,
    Worksheet(u64),
    Analysis(u64),
    /// A model fit being set up, not yet run.
    NewFit,
    /// A model simulation being set up.
    NewSimulation,
    /// A population fit being set up, not yet run.
    NewPopFit,
    /// The settings page.
    Settings,
    /// The report of a project file that was verified (`project.replay`); the welcome page when
    /// there is none.
    Verification,
}

/// Which analysis page is on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shown {
    Nca,
    Fit,
    Sim,
    /// A plot object: its page fills the main area, with no side plot.
    Plot,
    /// The population fit: its tables and plots fill the main area, with no side plot.
    Pop,
    Nothing,
}

/// What the application asks of the program around it (files are the program's business).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Ask the person for a CSV file and give it back with [`UiApp::load_csv`].
    PickCsv,
    /// Ask the person for a project file and give it back with [`UiApp::open_project`].
    OpenProject,
    /// Ask the person for a project file to verify and give it back with
    /// [`UiApp::verify_project`]. Nothing is opened or changed.
    VerifyProject,
    /// Write the project document. `suggested` is the file name to offer; `ask`: let the person
    /// choose where (Save as, or a project that has no file yet), else write over the file the
    /// project came from. Answer with [`UiApp::project_saved`], [`UiApp::project_save_failed`] or
    /// [`UiApp::project_save_cancelled`].
    SaveProject {
        suggested: String,
        bytes: Vec<u8>,
        ask: bool,
    },
    /// Close the window: the person has decided about the unsaved changes.
    Close,
    /// Store the settings (JSON text) with the application's configuration.
    SaveSettings(String),
    /// Save an exported file (an SVG plot): ask where, offering `suggested`, and write `bytes`.
    /// Answer with [`UiApp::file_saved`] or [`UiApp::file_save_failed`].
    SaveFile { suggested: String, bytes: Vec<u8> },
}

fn default_true() -> bool {
    true
}

/// The UI state that is worth keeping: serializable (golden rule 7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiState {
    pub mode: ThemeMode,
    pub selection: Selection,
    /// Semi-log concentration axis.
    pub log_axis: bool,
    /// Whether the right settings inspector is visible on supported screens (Style 4).
    #[serde(default = "default_true")]
    pub inspector_open: bool,
    /// The NCA page being worked on.
    pub nca: Option<NcaPage>,
    /// The fit page being worked on.
    pub fit: Option<FitPage>,
    /// The simulation page being worked on.
    pub sim: Option<SimPage>,
    /// The command palette.
    #[serde(default)]
    pub palette: PaletteState,
    /// What is typed in the search box of the settings page.
    #[serde(default)]
    pub settings_query: String,
    /// The table being typed, kept while the person looks elsewhere.
    #[serde(default)]
    pub entry: Option<DataEntry>,
    /// The plot page being worked on.
    #[serde(default)]
    pub plot: Option<PlotPage>,
    /// The population-fit page being worked on.
    #[serde(default)]
    pub pop: Option<Box<PopPage>>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            mode: ThemeMode::default(),
            selection: Selection::default(),
            log_axis: false,
            inspector_open: true,
            nca: None,
            fit: None,
            sim: None,
            palette: PaletteState::default(),
            settings_query: String::new(),
            entry: None,
            plot: None,
            pop: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NoticeKind {
    Info,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Notice {
    pub(crate) kind: NoticeKind,
    pub(crate) text: String,
}

/// The worksheet shown: its description and its cells, as the engine gave them.
#[derive(Debug, Clone, Default)]
pub(crate) struct SheetView {
    pub(crate) info: WorksheetInfo,
    pub(crate) table: Table,
}

/// The application.
pub struct UiApp {
    pub(crate) engine: Engine,
    pub state: UiState,
    tokens: Tokens,
    applied: Option<ThemeMode>,
    pub(crate) overview: Overview,
    pub(crate) sheet: Option<SheetView>,
    /// The units the engine recognises (`units.check`), asked once for the unit cells.
    pub(crate) units: crate::unitpick::Accepted,
    pub(crate) rejected: Option<Rejected>,
    pub(crate) pending: Option<PendingImport>,
    pub(crate) notice: Option<Notice>,
    pub(crate) requests: Vec<Request>,
    pub(crate) file: FileState,
    /// The project file verified last and what its replay found.
    pub(crate) verification: Option<Verification>,
    /// The registry as the palette lists it (read once).
    pub(crate) commands: Vec<CommandLine>,
    /// The settings of the person.
    pub settings: Settings,
    /// What the program last was asked to store.
    pub(crate) saved_settings: String,
    /// The theme the operating system reports, when it does.
    pub(crate) system_theme: Option<ThemeMode>,
    theme_error: Option<String>,
    /// The logo textures, uploaded on the first frame (`None` before, or if they cannot be read).
    logo: Option<crate::logo::Logo>,
    logo_loaded: bool,
    /// Whether the program around can close itself: a window can, a browser tab cannot.
    pub(crate) can_quit: bool,
    /// The program's monotonic clock, for the wall time of a population fit (`None`: not shown).
    pub(crate) stopwatch: Option<Stopwatch>,
}

/// A monotonic clock the program around gives: seconds from any fixed origin. The interface reads
/// no clock itself (it compiles for the browser, where the standard library has none); it reads
/// this one before and after a long call and shows the difference beside the result.
pub type Stopwatch = fn() -> f64;

impl Default for UiApp {
    fn default() -> Self {
        Self::new()
    }
}

impl UiApp {
    /// An application with an empty project.
    pub fn new() -> UiApp {
        UiApp::with_engine(Engine::new())
    }

    /// An application with an empty project whose history is dated by `clock`: seconds since 1970
    /// (the engine reads no clock itself; the program around gives it the one of its system).
    pub fn with_clock(clock: caladrius_engine::Clock) -> UiApp {
        let mut engine = Engine::new();
        engine.set_clock(clock);
        UiApp::with_engine(engine)
    }

    /// An application over an existing engine (a loaded project).
    pub fn with_engine(engine: Engine) -> UiApp {
        let state = UiState::default();
        let (tokens, theme_error) = match Tokens::embedded(state.mode) {
            Ok(t) => (t, None),
            Err(e) => (Tokens::default(), Some(e)),
        };
        let mut app = UiApp {
            engine,
            state,
            tokens,
            applied: None,
            overview: Overview::default(),
            sheet: None,
            units: crate::unitpick::Accepted::default(),
            rejected: None,
            pending: None,
            notice: None,
            requests: Vec::new(),
            file: FileState::default(),
            verification: None,
            commands: palette::registry(),
            settings: Settings::default(),
            saved_settings: Settings::default().to_json(),
            system_theme: None,
            theme_error,
            logo: None,
            logo_loaded: false,
            can_quit: true,
            stopwatch: None,
        };
        app.mark_saved();
        app.refresh_overview();
        app
    }

    /// The engine, for the program that embeds the UI (saving, tests).
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Mutable access to the engine, for tests that set a project up through commands.
    pub fn engine_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }

    /// Gives the interface the program's monotonic clock: the population fit then shows how long
    /// its call took. Without one (the default), no time is shown.
    pub fn set_stopwatch(&mut self, now: Stopwatch) {
        self.stopwatch = Some(now);
    }

    /// Says whether the program around can close itself. In a browser tab it cannot: "Quit" leaves
    /// the File menu and the palette, and the person closes the tab.
    pub fn set_can_quit(&mut self, can_quit: bool) {
        self.can_quit = can_quit;
    }

    /// What the program around should do now (open a file picker...).
    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    /// The last message for the status bar, for tests.
    pub fn notice_text(&self) -> Option<&str> {
        self.notice.as_ref().map(|n| n.text.as_str())
    }

    /// The current NCA page, for tests.
    pub fn nca_page(&self) -> Option<&NcaPage> {
        self.state.nca.as_ref()
    }

    /// The current fit page, for tests.
    pub fn fit_page(&self) -> Option<&FitPage> {
        self.state.fit.as_ref()
    }

    /// The current simulation page, for tests.
    pub fn sim_page(&self) -> Option<&SimPage> {
        self.state.sim.as_ref()
    }

    /// The current plot page, for tests.
    pub fn plot_page(&self) -> Option<&PlotPage> {
        self.state.plot.as_ref()
    }

    /// The current population-fit page, for tests.
    pub fn pop_page(&self) -> Option<&PopPage> {
        self.state.pop.as_deref()
    }

    /// An exported file was written (the program says under which name).
    pub fn file_saved(&mut self, name: &str) {
        self.notice = Some(Notice {
            kind: NoticeKind::Info,
            text: format!("Saved {name}."),
        });
    }

    /// An exported file could not be written; the message says why.
    pub fn file_save_failed(&mut self, message: &str) {
        self.notice = Some(Notice {
            kind: NoticeKind::Error,
            text: message.to_owned(),
        });
    }

    /// The import waiting for a decision, for tests.
    pub fn pending_import(&self) -> Option<&PendingImport> {
        self.pending.as_ref()
    }

    // ---- engine access -----------------------------------------------------------------

    /// Runs a command; an error becomes the status-bar message (it says what to fix).
    pub(crate) fn call(&mut self, id: &str, params: Value) -> Result<Value, String> {
        match self.engine.execute(id, params) {
            Ok(v) => Ok(v),
            Err(e) => {
                let message = fmt::plain(&e.message);
                self.notice = Some(Notice {
                    kind: NoticeKind::Error,
                    text: message.clone(),
                });
                Err(message)
            }
        }
    }

    /// The stamp line (`caladrius engine=... seal=...`) of the last command the engine ran, for a
    /// file that command produced; `None` when it carries no seal.
    pub(crate) fn stamp_of_last_command(&self) -> Option<String> {
        self.seal_of_last_command().map(|(_, line)| line)
    }

    /// The seal of the last command the engine ran: its first digits and its stamp line; `None`
    /// when it carries no seal.
    pub(crate) fn seal_of_last_command(&self) -> Option<(String, String)> {
        let entry = self.engine.history().entries().last()?;
        let seal = entry.seal.as_ref()?;
        Some((
            seal.short().to_owned(),
            caladrius_engine::seal::stamp_line(&entry.command, seal),
        ))
    }

    pub(crate) fn refresh_overview(&mut self) {
        if let Ok(v) = self.engine.execute("project.describe", Value::Null) {
            let mut overview: Overview = read(&v);
            let analyses = self.engine.project().analyses();
            for entry in &mut overview.analyses {
                if let Some(a) = analyses.iter().find(|a| a.id().0 == entry.id) {
                    entry.worksheet = a.spec().worksheet().map(|w| w.0);
                    entry.source_analysis = a.spec().source_analysis().map(|s| s.0);
                }
            }
            self.overview = overview;
        }
    }

    pub(crate) fn refresh_sheet(&mut self, id: u64) {
        let described = self.engine.execute(
            "data.describe",
            json!({ "worksheet": id, "preview_rows": 0 }),
        );
        let exported = self.engine.execute(
            "export.table",
            json!({ "table": "worksheet", "worksheet": id }),
        );
        self.sheet = match (described, exported) {
            (Ok(d), Ok(t)) => Some(SheetView {
                info: read(d.get("worksheet").unwrap_or(&Value::Null)),
                table: read(&t),
            }),
            _ => None,
        };
    }

    // ---- loading a file ------------------------------------------------------------------

    /// A CSV file read by the program: show its preview. The bytes must be UTF-8 text.
    pub fn load_csv(&mut self, name: &str, bytes: &[u8]) {
        let stem = name.rsplit(['/', '\\']).next().unwrap_or(name);
        let stem = stem
            .strip_suffix(".csv")
            .or_else(|| stem.strip_suffix(".CSV"))
            .unwrap_or(stem);
        let text = match std::str::from_utf8(bytes) {
            Ok(t) => t.strip_prefix('\u{feff}').unwrap_or(t).to_owned(),
            Err(e) => {
                self.notice = Some(Notice {
                    kind: NoticeKind::Error,
                    text: format!(
                        "{name} is not UTF-8 text (problem near byte {}); save it as CSV UTF-8 and open it again.",
                        e.valid_up_to()
                    ),
                });
                return;
            }
        };
        let mut pending = PendingImport::new(stem, text);
        let answer = self.call("data.preview", pending.preview_params());
        pending.adopt(answer);
        self.pending = Some(pending);
        self.state.selection = Selection::Import;
        self.notice = None;
    }

    // ---- applying actions ------------------------------------------------------------------

    pub(crate) fn select(&mut self, selection: Selection) {
        match &selection {
            Selection::Worksheet(id) => self.refresh_sheet(*id),
            Selection::Analysis(id) => self.open_analysis(*id),
            _ => {}
        }
        self.state.selection = selection;
    }

    fn open_analysis(&mut self, id: u64) {
        let Ok(view) = self.call("analysis.get", json!({ "analysis": id })) else {
            return;
        };
        match view.get("kind").and_then(Value::as_str) {
            Some("fit") => return self.open_fit(&view),
            Some("simulation") => return self.open_simulation(&view),
            Some("plot") => return self.open_plot(&view),
            Some("pop_fit") => return self.open_pop(&view),
            _ => {}
        }
        match NcaPage::from_view(&view) {
            Some(mut page) => {
                self.refresh_sheet(page.worksheet);
                let file = self.dose_duration(page.worksheet, &page.subject, Purpose::Nca);
                page.follow_file_duration(file);
                self.state.nca = Some(page);
                self.state.fit = None;
                self.state.sim = None;
            }
            None => {
                self.state.nca = None;
                self.notice = Some(Notice {
                    kind: NoticeKind::Info,
                    text: "This kind of analysis has no page yet; use `caladrius-cli` or the MCP server for it.".to_owned(),
                });
            }
        }
    }

    /// Takes the answer of a run into the page of its kind.
    pub(crate) fn adopt_run(&mut self, view: &Value) {
        // Only the page that shows this analysis takes the answer (the tree can run any of them).
        let id = view.get("id").and_then(Value::as_u64);
        if let Some(page) = self.state.nca.as_mut().filter(|p| p.analysis == id) {
            page.adopt(view);
        }
        if let Some(page) = self.state.fit.as_mut().filter(|p| p.analysis == id) {
            page.adopt(view);
        }
        if let Some(page) = self.state.plot.as_mut().filter(|p| p.analysis == id) {
            page.adopt(view);
        }
    }

    fn run_nca(&mut self) {
        let Some(mut page) = self.state.nca.take() else {
            return;
        };
        page.follow_file_duration(self.dose_duration(page.worksheet, &page.subject, Purpose::Nca));
        match self.call("nca.run", page.params()) {
            Ok(view) => {
                page.adopt(&view);
                self.notice = None;
            }
            Err(message) => page.error = Some(message),
        }
        let worksheet = page.worksheet;
        let analysis = page.analysis;
        self.state.nca = Some(page);
        self.refresh_overview();
        self.refresh_sheet(worksheet);
        if let Some(id) = analysis {
            self.state.selection = Selection::Analysis(id);
        }
    }

    fn new_analysis(&mut self) {
        let worksheet = match &self.state.selection {
            Selection::Worksheet(id) => Some(*id),
            _ => self.overview.worksheets.first().map(|w| w.id),
        };
        let Some(id) = worksheet else {
            self.notice = Some(Notice {
                kind: NoticeKind::Info,
                text: "Open a CSV file first: an analysis needs a worksheet.".to_owned(),
            });
            return;
        };
        self.new_analysis_for(id);
    }

    pub(crate) fn new_analysis_for(&mut self, id: u64) {
        self.refresh_sheet(id);
        let subject = self
            .sheet
            .as_ref()
            .and_then(|s| s.info.subjects.first().cloned())
            .unwrap_or_default();
        self.state.fit = None;
        self.state.sim = None;
        let mut page = NcaPage::new(id, subject);
        // The defaults of the settings, for what differs from the engine's.
        page.options = self.settings.nca_options();
        self.state.nca = Some(page);
        self.run_nca();
    }

    /// Applies actions as if the person had done them (the program around the UI and the tests
    /// use it; the screens return the same actions).
    pub fn perform(&mut self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Select(s) => self.select(s),
                Action::OpenCsv => self.requests.push(Request::PickCsv),
                Action::OpenEntry => self.open_entry(),
                Action::EntryCreate => self.create_from_entry(),
                Action::EntryCancel => self.cancel_entry(),
                Action::NewAnalysis => self.new_analysis(),
                Action::NewFit => self.new_fit(),
                Action::NewSimulation => self.new_simulation(),
                Action::NewFitWith(c) => self.new_fit_with(c),
                Action::NewSimulationWith(c) => self.new_simulation_with(c),
                Action::FitChanged { regenerate } => self.fit_changed(regenerate),
                Action::RunFit => self.run_fit(),
                Action::SimChanged => self.sim_changed(),
                Action::SimSave => self.sim_save(),
                Action::ToggleTheme => {
                    self.settings.theme = match self.state.mode.toggled() {
                        ThemeMode::Light => ThemeChoice::Light,
                        ThemeMode::Dark => ThemeChoice::Dark,
                    };
                    self.apply_settings();
                    self.remember_settings();
                }
                Action::SetTheme(choice) => {
                    self.settings.theme = choice;
                    self.apply_settings();
                    self.remember_settings();
                }
                Action::RunNca => self.run_nca(),
                Action::RunAgain(id) => self.run_again(id),
                Action::SetCell {
                    worksheet,
                    row,
                    column,
                    text,
                } => {
                    let params = json!({ "worksheet": worksheet, "column": column, "row": row, "value": text });
                    match self.call("data.set_cell", params) {
                        Ok(answer) => {
                            self.rejected = None;
                            // Nothing to say when it was read as typed; no stale message either.
                            self.notice = understood_note(&text, &answer).map(|text| Notice {
                                kind: NoticeKind::Info,
                                text: fmt::plain(&text),
                            });
                        }
                        Err(_) => self.rejected = Some(Rejected { row, column, text }),
                    }
                    self.refresh_overview();
                    self.refresh_sheet(worksheet);
                    self.follow_dose_rows();
                    if self
                        .state
                        .fit
                        .as_ref()
                        .is_some_and(|p| p.worksheet == worksheet)
                    {
                        self.fit_preview();
                    }
                }
                Action::SetColumn {
                    worksheet,
                    column,
                    role,
                    unit,
                } => {
                    let mut params = json!({ "worksheet": worksheet, "column": column });
                    if let Some(role) = role {
                        params["role"] = json!(role);
                    }
                    if let Some(unit) = unit {
                        params["unit"] = json!(unit);
                    }
                    let _ = self.call("data.set_column", params);
                    self.refresh_overview();
                    self.refresh_sheet(worksheet);
                    self.follow_dose_rows();
                    if self
                        .state
                        .fit
                        .as_ref()
                        .is_some_and(|p| p.worksheet == worksheet)
                    {
                        self.fit_preview();
                    }
                }
                Action::ImportReload => {
                    if let Some(mut p) = self.pending.take() {
                        let answer = self.call("data.preview", p.preview_params());
                        p.adopt(answer);
                        self.pending = Some(p);
                    }
                }
                Action::ImportConfirm => self.confirm_import(),
                Action::ImportCancel => {
                    self.pending = None;
                    self.state.selection = self
                        .overview
                        .worksheets
                        .last()
                        .map_or(Selection::Welcome, |w| Selection::Worksheet(w.id));
                    if let Selection::Worksheet(id) = self.state.selection {
                        self.refresh_sheet(id);
                    }
                }
                Action::Notice(text) => {
                    self.notice = Some(Notice {
                        kind: NoticeKind::Info,
                        text,
                    });
                }
                Action::NewProject => self.guarded(Guarded::NewProject),
                Action::OpenProject => self.guarded(Guarded::OpenProject),
                Action::SaveProject => self.save_project(false),
                Action::SaveProjectAs => self.save_project(true),
                Action::VerifyProject => self.requests.push(Request::VerifyProject),
                Action::CloseVerification => self.close_verification(),
                Action::Quit if self.can_quit => self.guarded(Guarded::Close),
                Action::Quit => {}
                Action::GuardSave => self.guard_save(),
                Action::GuardDiscard => self.guard_discard(),
                Action::GuardCancel => self.guard_cancel(),
                Action::OpenPalette => self.open_palette(),
                Action::ClosePalette => self.close_palette(),
                Action::PaletteRun(key) => self.palette_run(&key),
                Action::DescribeProject => self.describe_project(),
                Action::OpenSettings => self.open_settings(),
                Action::SetSetting { key, value } => self.set_setting(&key, value),
                Action::ResetSetting(key) => self.reset_setting(&key),
                Action::UseSystemSuggestion => self.use_system_suggestion(),
                Action::NewPlot => self.new_plot(),
                Action::NewFitPlot { fit, view } => self.new_fit_plot(fit, &view),
                Action::PlotChanged => self.plot_changed(),
                Action::ExportPlot(id) => self.export_plot(id),
                Action::ExportTable {
                    table,
                    analysis,
                    worksheet,
                } => self.export_table(&table, analysis, worksheet),
                Action::NewPopFit => self.new_pop_fit(),
                Action::PopChanged => self.pop_changed(),
                Action::RunPopFit => self.run_pop_fit(),
                Action::ToggleInspector => {
                    self.state.inspector_open = !self.state.inspector_open;
                }
                Action::NewAnalysisFor(id) => self.new_analysis_for(id),
                Action::NewFitFor {
                    worksheet,
                    subject,
                    route,
                    infusion_duration,
                    dose,
                } => self.new_fit_for(
                    worksheet,
                    Compartments::One,
                    subject,
                    route,
                    infusion_duration,
                    dose,
                    None,
                ),
                Action::NewFitFromNca => {
                    if let Some(nca_page) = self.state.nca.clone() {
                        let ws_name = self
                            .overview
                            .worksheets
                            .iter()
                            .find(|w| w.id == nca_page.worksheet)
                            .map_or_else(|| "worksheet".to_owned(), |w| w.name.clone());
                        let note = format!(
                            "New PK fit started from NCA ({ws_name}, subject {}).",
                            nca_page.subject
                        );
                        self.new_fit_for(
                            nca_page.worksheet,
                            Compartments::One,
                            Some(nca_page.subject),
                            Some(nca_page.route),
                            Some(nca_page.infusion_duration),
                            nca_page.dose_override,
                            Some(note),
                        );
                    }
                }
                Action::NewPlotFor(id) => self.new_plot_for(id),
                Action::NewPopFitFor(id) => self.new_pop_fit_for(id),
            }
        }
    }

    fn confirm_import(&mut self) {
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        if !pending.can_import() {
            self.notice = Some(Notice {
                kind: NoticeKind::Info,
                text: "This reading has checks: tick the box to import it anyway, or pick another reading."
                    .to_owned(),
            });
            return;
        }
        let Some(params) = pending.import_params() else {
            return;
        };
        if let Ok(done) = self.call("data.import", params) {
            let id = done
                .pointer("/worksheet/id")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let rows = done
                .pointer("/worksheet/rows")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            self.pending = None;
            self.refresh_overview();
            self.state.selection = Selection::Worksheet(id);
            self.refresh_sheet(id);
            self.notice = Some(Notice {
                kind: NoticeKind::Info,
                text: format!("Imported {rows} rows."),
            });
        }
    }

    // ---- drawing -------------------------------------------------------------------------

    /// Draws the whole window and applies what the person did.
    pub fn ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let system = ctx.system_theme().map(|t| match t {
            egui::Theme::Dark => ThemeMode::Dark,
            egui::Theme::Light => ThemeMode::Light,
        });
        self.follow_settings(system);
        if self.applied != Some(self.state.mode) {
            if let Ok(t) = Tokens::embedded(self.state.mode) {
                self.tokens = t;
            }
            self.tokens.apply(&ctx, self.state.mode);
            self.applied = Some(self.state.mode);
        }
        if !self.logo_loaded {
            self.logo = crate::logo::Logo::load(&ctx);
            self.logo_loaded = true;
        }
        let tokens = self.tokens.clone();
        let mut actions: Vec<Action> = Vec::new();
        if self.file.guard.is_none() {
            projectmenu::shortcuts(&ctx, &mut actions);
            if ctx.input_mut(|i| i.consume_shortcut(&palette::OPEN)) {
                actions.push(if self.state.palette.open {
                    Action::ClosePalette
                } else {
                    Action::OpenPalette
                });
            }
        }

        let top = egui::Panel::top("top-bar")
            .frame(tokens.hairline_bar_frame(tokens.colors.panel_alt))
            .show(ui, |ui| self.top_bar(ui, &mut actions));
        let tr = top.response.rect;
        ui.painter().hline(
            tr.x_range(),
            tr.bottom(),
            egui::Stroke::new(tokens.stroke.thin, tokens.colors.border.color()),
        );
        let bottom = egui::Panel::bottom("status-bar")
            .frame(tokens.hairline_bar_frame(tokens.colors.panel_alt))
            .show(ui, |ui| self.status_bar(ui));
        let br = bottom.response.rect;
        ui.painter().hline(
            br.x_range(),
            br.top(),
            egui::Stroke::new(tokens.stroke.thin, tokens.colors.border.color()),
        );
        let left = egui::Panel::left("project-tree")
            .default_size(tokens.size.tree_width)
            .size_range(tokens.size.tree_min_width..=tokens.size.tree_max_width)
            .frame(tokens.flat_panel_frame(tokens.colors.panel_alt))
            .show(ui, |ui| self.tree(ui, &mut actions));
        let lr = left.response.rect;
        ui.painter().vline(
            lr.right(),
            tr.bottom()..=br.top(),
            egui::Stroke::new(tokens.stroke.thin, tokens.colors.border.color()),
        );
        let shown = self.shown();
        let is_worksheet =
            matches!(self.state.selection, Selection::Worksheet(_)) && self.sheet.is_some();
        let is_style4 = matches!(
            shown,
            Shown::Nca | Shown::Fit | Shown::Sim | Shown::Plot | Shown::Pop
        ) || is_worksheet;
        if is_style4 {
            if is_worksheet {
                self.fetch_units();
            }
            if self.state.inspector_open {
                let insp = egui::Panel::right("inspector-panel")
                    .default_size(tokens.size.inspector_width)
                    .size_range(tokens.size.inspector_min_width..=tokens.size.inspector_max_width)
                    .resizable(true)
                    .frame(tokens.flat_panel_frame(tokens.colors.panel_alt))
                    .show(ui, |ui| {
                        if is_worksheet {
                            if let Some(s) = &self.sheet {
                                sheet::inspector(ui, &tokens, &s.info, &self.units, &mut actions);
                            }
                            return;
                        }
                        match shown {
                            Shown::Nca => {
                                if let (Some(page), Some(sheet)) =
                                    (self.state.nca.as_mut(), self.sheet.as_ref())
                                {
                                    nca::inspector(ui, &tokens, page, &sheet.info, &mut actions);
                                }
                            }
                            Shown::Fit => {
                                if let (Some(page), Some(sheet)) =
                                    (self.state.fit.as_mut(), self.sheet.as_ref())
                                {
                                    fitform::inspector(
                                        ui,
                                        &tokens,
                                        page,
                                        &sheet.info,
                                        &mut actions,
                                    );
                                }
                            }
                            Shown::Sim => {
                                let info = self.sheet.as_ref().map(|s| &s.info);
                                if let Some(page) = self.state.sim.as_mut() {
                                    let info = info.filter(|i| Some(i.id) == page.worksheet);
                                    sim::inspector(ui, &tokens, page, info, &mut actions);
                                }
                            }
                            Shown::Plot => {
                                let worksheets = self.plot_worksheets();
                                let analyses: Vec<(u64, String)> = self
                                    .overview
                                    .analyses
                                    .iter()
                                    .map(|a| (a.id, a.label.clone()))
                                    .collect();
                                if let Some(page) = self.state.plot.as_mut() {
                                    plotpage::inspector(
                                        ui,
                                        &tokens,
                                        page,
                                        &worksheets,
                                        &analyses,
                                        &mut actions,
                                    );
                                }
                            }
                            Shown::Pop => {
                                let entry = self.state.pop.as_ref().and_then(|p| {
                                    self.overview
                                        .analyses
                                        .iter()
                                        .find(|a| Some(a.id) == p.analysis)
                                        .cloned()
                                });
                                let worksheets = self.overview.worksheets.clone();
                                if let Some(page) = self.state.pop.as_mut() {
                                    let info = self
                                        .sheet
                                        .as_ref()
                                        .map(|s| &s.info)
                                        .filter(|i| i.id == page.worksheet);
                                    poppage::inspector(
                                        ui,
                                        &tokens,
                                        page,
                                        poppage::Context {
                                            entry: entry.as_ref(),
                                            info,
                                            worksheets: &worksheets,
                                        },
                                        &mut actions,
                                    );
                                }
                            }
                            Shown::Nothing => {}
                        }
                    });
                let ir = insp.response.rect;
                ui.painter().vline(
                    ir.left(),
                    tr.bottom()..=br.top(),
                    egui::Stroke::new(tokens.stroke.thin, tokens.colors.border.color()),
                );
            }
            egui::CentralPanel::default()
                .frame(tokens.flat_panel_frame(tokens.colors.panel))
                .show(ui, |ui| {
                    if is_worksheet {
                        if let Some(s) = &self.sheet {
                            sheet::workspace(
                                ui,
                                &tokens,
                                &s.info,
                                &s.table,
                                self.rejected.as_ref(),
                                &mut actions,
                            );
                        }
                        return;
                    }
                    match shown {
                        Shown::Nca => {
                            if let (Some(page), Some(sheet)) =
                                (self.state.nca.as_mut(), self.sheet.as_ref())
                            {
                                nca::workspace(
                                    ui,
                                    &tokens,
                                    page,
                                    &sheet.info,
                                    &sheet.table,
                                    &mut self.state.log_axis,
                                    &mut actions,
                                );
                            }
                        }
                        Shown::Fit => {
                            if let (Some(page), Some(sheet)) =
                                (self.state.fit.as_mut(), self.sheet.as_ref())
                            {
                                fitform::workspace(
                                    ui,
                                    &tokens,
                                    page,
                                    &sheet.info,
                                    &sheet.table,
                                    &mut self.state.log_axis,
                                    &mut actions,
                                );
                            }
                        }
                        Shown::Sim => {
                            let info = self.sheet.as_ref().map(|s| &s.info);
                            if let Some(page) = self.state.sim.as_mut() {
                                let info = info.filter(|i| Some(i.id) == page.worksheet);
                                sim::workspace(
                                    ui,
                                    &tokens,
                                    page,
                                    info,
                                    &mut self.state.log_axis,
                                    &mut actions,
                                );
                            }
                        }
                        Shown::Plot => {
                            if let Some(page) = self.state.plot.as_ref() {
                                plotpage::workspace(ui, &tokens, page, &mut actions);
                            }
                        }
                        Shown::Pop => {
                            let entry = self.state.pop.as_ref().and_then(|p| {
                                self.overview
                                    .analyses
                                    .iter()
                                    .find(|a| Some(a.id) == p.analysis)
                                    .cloned()
                            });
                            let worksheets = self.overview.worksheets.clone();
                            if let Some(page) = self.state.pop.as_mut() {
                                let info = self
                                    .sheet
                                    .as_ref()
                                    .map(|s| &s.info)
                                    .filter(|i| i.id == page.worksheet);
                                poppage::workspace(
                                    ui,
                                    &tokens,
                                    page,
                                    poppage::Context {
                                        entry: entry.as_ref(),
                                        info,
                                        worksheets: &worksheets,
                                    },
                                    &mut self.state.log_axis,
                                    &mut actions,
                                );
                            }
                        }
                        Shown::Nothing => {}
                    }
                });
        } else {
            egui::CentralPanel::default()
                .frame(tokens.panel_frame(tokens.colors.background))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            self.main(ui, &tokens, &mut actions);
                        });
                });
        }
        if self.state.palette.open && self.file.guard.is_none() {
            let results = self.palette_results();
            palette::draw(
                &ctx,
                &tokens,
                &mut self.state.palette,
                &results,
                &mut actions,
            );
        }
        if let Some(what) = self.file.guard.clone() {
            let name = self.engine.project().name().to_owned();
            projectmenu::guard_dialog(&ctx, &tokens, &name, &what, &mut actions);
        }
        self.perform(actions);
    }

    /// Exports a worksheet or analysis table as CSV (`export.table`) via `Request::SaveFile`.
    pub(crate) fn export_table(
        &mut self,
        table: &str,
        analysis: Option<u64>,
        worksheet: Option<u64>,
    ) {
        let mut params = serde_json::Map::new();
        params.insert("table".to_owned(), json!(table));
        if let Some(id) = analysis {
            params.insert("analysis".to_owned(), json!(id));
        }
        if let Some(id) = worksheet {
            params.insert("worksheet".to_owned(), json!(id));
        }
        let Ok(answer) = self.call("export.table", Value::Object(params)) else {
            return;
        };
        let suggested = answer
            .get("file_name")
            .and_then(Value::as_str)
            .map_or_else(|| format!("{table}.csv"), str::to_owned);
        let Some(csv) = answer.get("csv").and_then(Value::as_str) else {
            self.notice = Some(Notice {
                kind: NoticeKind::Error,
                text: "The engine returned no CSV text to export.".to_owned(),
            });
            return;
        };
        self.requests.push(Request::SaveFile {
            suggested,
            bytes: csv.as_bytes().to_vec(),
        });
    }

    /// Which page the main area shows.
    pub(crate) fn shown(&self) -> Shown {
        let page = match self.state.selection {
            Selection::Analysis(id)
                if self
                    .state
                    .plot
                    .as_ref()
                    .is_some_and(|p| p.analysis == Some(id)) =>
            {
                Shown::Plot
            }
            Selection::Analysis(id)
                if self
                    .state
                    .pop
                    .as_ref()
                    .is_some_and(|p| p.analysis == Some(id)) =>
            {
                Shown::Pop
            }
            Selection::NewPopFit if self.state.pop.is_some() => Shown::Pop,
            Selection::Analysis(_) => {
                if self.state.nca.is_some() {
                    Shown::Nca
                } else if self.state.fit.is_some() {
                    Shown::Fit
                } else if self.state.sim.is_some() {
                    Shown::Sim
                } else {
                    Shown::Nothing
                }
            }
            Selection::NewFit if self.state.fit.is_some() => Shown::Fit,
            Selection::NewSimulation if self.state.sim.is_some() => Shown::Sim,
            _ => Shown::Nothing,
        };
        // A page that needs a worksheet is shown only when its worksheet is loaded.
        match (page, &self.sheet) {
            (Shown::Nca | Shown::Fit, None) => Shown::Nothing,
            (page, _) => page,
        }
    }

    fn top_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let c = self.tokens.colors.clone();
        let is_worksheet =
            matches!(self.state.selection, Selection::Worksheet(_)) && self.sheet.is_some();
        let show_insp_toggle = matches!(
            self.shown(),
            Shown::Nca | Shown::Fit | Shown::Sim | Shown::Plot | Shown::Pop
        ) || is_worksheet;
        ui.horizontal(|ui| {
            if let Some(logo) = &self.logo {
                let side = self.tokens.size.logo_small;
                ui.add(egui::Image::new(&logo.small).fit_to_exact_size(egui::vec2(side, side)));
            }
            ui.label(
                RichText::new("Caladrius")
                    .size(self.tokens.font.heading)
                    .strong()
                    .color(c.accent.color()),
            );
            ui.label(RichText::new(&self.overview.name).color(c.text_muted.color()));
            ui.separator();
            projectmenu::file_menu(ui, actions, self.can_quit);
            if ui.button("Open CSV…").clicked() {
                actions.push(Action::OpenCsv);
            }
            if ui.button("Type data").clicked() {
                actions.push(Action::OpenEntry);
            }
            let has_sheet = !self.overview.worksheets.is_empty();
            let tokens = self.tokens.clone();
            egui::containers::menu::MenuButton::from_button(tokens.primary_button("New analysis"))
                .ui(ui, |ui| {
                    let nca = egui::Button::new("Non-compartmental analysis (NCA)");
                    if ui
                        .add_enabled(has_sheet, nca)
                        .on_disabled_hover_text("Open a CSV file first")
                        .clicked()
                    {
                        actions.push(Action::NewAnalysis);
                    }
                    if ui
                        .add_enabled(has_sheet, egui::Button::new("Model fit"))
                        .on_disabled_hover_text("Open a CSV file first")
                        .clicked()
                    {
                        actions.push(Action::NewFit);
                    }
                    if ui
                        .add_enabled(
                            has_sheet,
                            egui::Button::new("Population fit (all subjects)"),
                        )
                        .on_disabled_hover_text("Open a CSV file with a subject column first")
                        .clicked()
                    {
                        actions.push(Action::NewPopFit);
                    }
                    if ui.button("Model simulation").clicked() {
                        actions.push(Action::NewSimulation);
                    }
                    if ui
                        .add_enabled(has_sheet, egui::Button::new("XY plot of the data"))
                        .on_disabled_hover_text("Open a CSV file first")
                        .clicked()
                    {
                        actions.push(Action::NewPlot);
                    }
                });
            let hint = ui.ctx().format_shortcut(&palette::OPEN);
            if ui
                .button("Commands")
                .on_hover_text(format!("Search every command ({hint})"))
                .clicked()
            {
                actions.push(Action::OpenPalette);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(choice) = crate::widgets::theme_switcher(
                    ui,
                    &self.tokens,
                    self.settings.theme,
                    self.system_theme,
                ) {
                    actions.push(Action::SetTheme(choice));
                }
                if show_insp_toggle {
                    let insp_label = if self.state.inspector_open {
                        "Hide settings"
                    } else {
                        "Show settings"
                    };
                    if ui.button(insp_label).clicked() {
                        actions.push(Action::ToggleInspector);
                    }
                }
            });
        });
    }

    fn status_bar(&self, ui: &mut Ui) {
        let c = &self.tokens.colors;
        ui.horizontal(|ui| {
            self.status_text(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("Caladrius {}", crate::VERSION))
                        .small()
                        .color(c.text_muted.color()),
                );
                if let Some((short, _)) = self.seal_of_last_command() {
                    ui.label(
                        RichText::new(format!("Seal: {short}"))
                            .monospace()
                            .small()
                            .color(c.text_muted.color()),
                    );
                }
            });
        });
    }

    fn status_text(&self, ui: &mut Ui) {
        let c = &self.tokens.colors;
        match (&self.theme_error, &self.notice) {
            (Some(e), _) => {
                ui.label(RichText::new(e).color(c.error.color()));
            }
            (None, Some(n)) => {
                let color = match n.kind {
                    NoticeKind::Info => c.text_muted.color(),
                    NoticeKind::Error => c.error.color(),
                };
                ui.label(RichText::new(&n.text).color(color));
            }
            (None, None) => {
                ui.label(RichText::new("Ready").color(c.text_muted.color()));
            }
        }
    }

    fn tree(&self, ui: &mut Ui, actions: &mut Vec<Action>) {
        crate::tree::panel(
            ui,
            &self.tokens,
            &self.overview,
            &self.state.selection,
            self.file_name(),
            self.is_dirty(),
            actions,
        );
    }

    fn main(&mut self, ui: &mut Ui, tokens: &Tokens, actions: &mut Vec<Action>) {
        match self.state.selection.clone() {
            Selection::Welcome | Selection::Worksheet(_) => self.welcome(ui, tokens, actions),
            Selection::Import => match self.pending.as_mut() {
                Some(p) => import::screen(ui, tokens, p, actions),
                None => self.welcome(ui, tokens, actions),
            },
            Selection::Entry => {
                self.check_entry_units();
                match self.state.entry.as_mut() {
                    Some(e) => entry::screen(ui, tokens, e, &self.units, actions),
                    None => self.welcome(ui, tokens, actions),
                }
            }
            Selection::Settings => settingspage::central(
                ui,
                tokens,
                &self.settings,
                &mut self.state.settings_query,
                actions,
            ),
            Selection::Verification => match self.verification.as_ref() {
                Some(v) => verify::screen(ui, tokens, v, actions),
                None => self.welcome(ui, tokens, actions),
            },
            Selection::Analysis(_)
            | Selection::NewFit
            | Selection::NewSimulation
            | Selection::NewPopFit => match self.shown() {
                Shown::Nca | Shown::Fit | Shown::Plot | Shown::Sim | Shown::Pop => {}
                Shown::Nothing => {
                    ui.label("This analysis cannot be shown here yet.");
                }
            },
        }
    }

    fn welcome(&self, ui: &mut Ui, tokens: &Tokens, actions: &mut Vec<Action>) {
        let c = &tokens.colors;
        ui.add_space(tokens.spacing.xlarge);
        if let Some(logo) = &self.logo {
            let side = tokens.size.logo_large;
            ui.add(egui::Image::new(&logo.large).fit_to_exact_size(egui::vec2(side, side)));
            ui.add_space(tokens.spacing.small);
        }
        ui.label(
            RichText::new(format!("Caladrius {}", crate::VERSION))
                .small()
                .color(c.text_muted.color()),
        );
        ui.add_space(tokens.spacing.medium);
        ui.label(
            RichText::new("Pharmacokinetic analysis")
                .size(tokens.font.display)
                .strong(),
        );
        ui.add_space(tokens.spacing.medium);
        ui.label("Open a CSV file with a time column and a concentration column (and, if you have them, a subject and a dose column), or drop it on this window. For a few points, type them or paste them from a spreadsheet.");
        ui.label(
            RichText::new("You see the table as it will be read before anything is imported.")
                .color(c.text_muted.color()),
        );
        ui.add_space(tokens.spacing.large);
        if ui.add(tokens.primary_button("Open a CSV file…")).clicked() {
            actions.push(Action::OpenCsv);
        }
        ui.add_space(tokens.spacing.small);
        if ui
            .button(RichText::new("Type or paste data…").strong())
            .clicked()
        {
            actions.push(Action::OpenEntry);
        }
    }
}
