//! The subjects of a population run (POP-DAT-01): from the inline `subjects` of the request or from
//! a table in the event layout (`ID`, `TIME`, `DV`, `AMT`, `EVID`, optionally `MDV`, `ADDL`, `SS`,
//! `DUR`), then the exclusions of `exclude_subjects`, then the refusals of the dataset that belong to
//! a subject (DAT-ORD-01: a time that goes back, two observations at one time; POP-INN-03 items 6
//! and 7), then the observations that enter the fit: y present and a time at or after the dose (an
//! observation before the dose is left out, `before_dose`). The rows are never re-sorted: the order
//! of the observations is the order of the CWRES in the Cholesky form (POP-DIA-02).
//!
//! The library reads no file (layer L0): the host reads the table named by `dataset_file` and puts
//! its text in [`PopRequest::dataset_text`].

use super::{PopError, PopErrorCode, PopRequest, invalid};

/// A subject as the fit uses it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Subject {
    pub id: String,
    pub dose: f64,
    /// The duration of a zero-order input, when the subject carries one.
    pub duration: Option<f64>,
    /// Times since the dose and observations, for the observations used only.
    pub times: Vec<f64>,
    pub y: Vec<f64>,
}

/// A subject as given, before the checks.
#[derive(Debug, Clone, PartialEq)]
struct Raw {
    id: String,
    /// (time, amount, duration) of each dose row.
    doses: Vec<(f64, f64, Option<f64>)>,
    /// (time, observation) of each observation row; the time is absolute (the dose row's time is
    /// subtracted later).
    observations: Vec<(f64, Option<f64>)>,
    /// (data row of the table from 1, column) of each row that asks for additional doses or a
    /// steady state.
    history: Vec<(usize, String)>,
    /// Every row of the subject in the order given, dose rows included: (its number, its time,
    /// whether it is an observation row), for DAT-ORD-01. The number is the data row of the table
    /// (from 1), or the position (from 1) of the time in the subject's `time` for an inline subject.
    rows: Vec<(usize, f64, bool)>,
    /// Where the rows come from, for the sentences of DAT-ORD-01.
    source: Source,
}

/// Where a subject was given: the words of its DAT-ORD-01 sentences.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    Inline,
    Table,
}

impl Source {
    /// What a row is called.
    fn row(self) -> &'static str {
        match self {
            Source::Inline => "position",
            Source::Table => "row",
        }
    }

    /// What to do about a time that goes back.
    fn sort(self) -> &'static str {
        match self {
            Source::Inline => "give the times of each subject in increasing order",
            Source::Table => "sort the rows by subject and time",
        }
    }
}

/// The subjects used by the run, in dataset order, after the exclusions and the dataset refusals.
pub(crate) fn subjects(request: &PopRequest) -> Result<Vec<Subject>, PopError> {
    let raw = match (&request.subjects, &request.dataset_file) {
        (Some(_), Some(_)) => {
            return Err(invalid(
                "dataset_file",
                "the request gives both `subjects` and `dataset_file`; give one of them",
            ));
        }
        (Some(list), None) => inline(list)?,
        (None, Some(path)) => match &request.dataset_text {
            Some(text) => table(text)?,
            None => {
                return Err(invalid(
                    "dataset_file",
                    format!(
                        "the table `{path}` was not read by the host; read it into `dataset_text`, or give `subjects`"
                    ),
                ));
            }
        },
        (None, None) => {
            return Err(invalid(
                "subjects",
                "no subject is given; give `subjects`, or a table with `dataset_file`",
            ));
        }
    };
    let raw = exclude(raw, &request.options.exclude_subjects)?;
    refuse_subjects(&raw)?;
    Ok(raw.into_iter().filter_map(used).collect())
}

fn inline(list: &[super::SubjectInput]) -> Result<Vec<Raw>, PopError> {
    let mut out: Vec<Raw> = Vec::with_capacity(list.len());
    for s in list {
        if out.iter().any(|r| r.id == s.id) {
            return Err(invalid(
                "subjects",
                format!(
                    "the label `{}` is given to two subjects; give each subject its own label",
                    s.id
                ),
            ));
        }
        if s.time.len() != s.y.len() {
            return Err(invalid(
                "subjects",
                format!(
                    "subject {} has {} times but {} observations; give one observation (or null) per time",
                    s.id,
                    s.time.len(),
                    s.y.len()
                ),
            ));
        }
        if !(s.dose.is_finite() && s.dose > 0.0) {
            return Err(invalid(
                "subjects",
                format!(
                    "the dose of subject {} is {}; give a finite dose greater than 0",
                    s.id, s.dose
                ),
            ));
        }
        if let Some(d) = s.duration.filter(|d| !(d.is_finite() && *d > 0.0)) {
            return Err(invalid(
                "subjects",
                format!(
                    "the duration of subject {} is {d}; give a finite duration greater than 0, or none for a bolus",
                    s.id
                ),
            ));
        }
        let finite =
            s.time.iter().all(|t| t.is_finite()) && s.y.iter().flatten().all(|y| y.is_finite());
        if !finite {
            return Err(invalid(
                "subjects",
                format!(
                    "subject {} has a time or an observation that is not a finite number; give finite numbers (null for a missing observation)",
                    s.id
                ),
            ));
        }
        out.push(Raw {
            id: s.id.clone(),
            doses: vec![(0.0, s.dose, s.duration)],
            observations: s.time.iter().copied().zip(s.y.iter().copied()).collect(),
            history: Vec::new(),
            rows: (1..).zip(&s.time).map(|(k, &t)| (k, t, true)).collect(),
            source: Source::Inline,
        });
    }
    Ok(out)
}

/// One cell of the table: `None` when empty or `.`.
fn cell<'a>(fields: &[&'a str], column: Option<usize>) -> Option<&'a str> {
    let text = fields.get(column?)?.trim();
    (!text.is_empty() && text != ".").then_some(text)
}

fn number(text: &str, line: usize, name: &str) -> Result<f64, PopError> {
    match text.parse::<f64>() {
        Ok(x) if x.is_finite() => Ok(x),
        _ => Err(invalid(
            "dataset_file",
            format!(
                "line {line} of the table: `{name}` is `{text}`, not a finite number; give a number"
            ),
        )),
    }
}

/// Reads a table in the event layout.
fn table(text: &str) -> Result<Vec<Raw>, PopError> {
    let mut lines = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty());
    let Some((_, header)) = lines.next() else {
        return Err(invalid(
            "dataset_file",
            "the table is empty; give a header line and one row per event",
        ));
    };
    let names: Vec<String> = header
        .split(',')
        .map(|h| h.trim().trim_matches('"').to_ascii_uppercase())
        .collect();
    let column = |name: &str| names.iter().position(|n| n == name);
    let (Some(id_col), Some(time_col)) = (column("ID"), column("TIME")) else {
        return Err(invalid(
            "dataset_file",
            "the table has no `ID` or no `TIME` column; give the event layout (ID, TIME, DV, AMT, EVID)",
        ));
    };
    let (dv_col, amt_col, evid_col, mdv_col, dur_col) = (
        column("DV"),
        column("AMT"),
        column("EVID"),
        column("MDV"),
        column("DUR"),
    );
    let history_cols: Vec<(usize, String)> = ["ADDL", "SS"]
        .iter()
        .filter_map(|n| column(n).map(|c| (c, n.to_ascii_lowercase())))
        .collect();
    let mut out: Vec<Raw> = Vec::new();
    for (data_row, (index, line)) in (1..).zip(lines) {
        let line_no = index + 1;
        let fields: Vec<&str> = line
            .split(',')
            .map(|f| f.trim().trim_matches('"'))
            .collect();
        let Some(id) = cell(&fields, Some(id_col)) else {
            return Err(invalid(
                "dataset_file",
                format!("line {line_no} of the table has no `ID`; give the subject of every row"),
            ));
        };
        let time = match cell(&fields, Some(time_col)) {
            Some(t) => number(t, line_no, "TIME")?,
            None => {
                return Err(invalid(
                    "dataset_file",
                    format!(
                        "line {line_no} of the table has no `TIME`; give the time of every row"
                    ),
                ));
            }
        };
        let amount = cell(&fields, amt_col)
            .map(|a| number(a, line_no, "AMT"))
            .transpose()?;
        let evid = cell(&fields, evid_col)
            .map(|e| number(e, line_no, "EVID"))
            .transpose()?;
        let is_dose = match evid {
            Some(1.0) => true,
            Some(0.0) => false,
            Some(e) => {
                return Err(invalid(
                    "dataset_file",
                    format!(
                        "line {line_no} of the table has `EVID` {e}; give 0 (an observation) or 1 (a dose)"
                    ),
                ));
            }
            None => amount.is_some_and(|a| a != 0.0),
        };
        let position = match out.iter().position(|r| r.id == id) {
            Some(p) => p,
            None => {
                out.push(Raw {
                    id: id.to_string(),
                    doses: Vec::new(),
                    observations: Vec::new(),
                    history: Vec::new(),
                    rows: Vec::new(),
                    source: Source::Table,
                });
                out.len() - 1
            }
        };
        let Some(subject) = out.get_mut(position) else {
            continue;
        };
        for (c, name) in &history_cols {
            if let Some(text) = cell(&fields, Some(*c)) {
                if number(text, line_no, name)? != 0.0 {
                    subject.history.push((data_row, name.clone()));
                }
            }
        }
        if is_dose {
            let Some(amount) = amount.filter(|a| *a > 0.0) else {
                return Err(invalid(
                    "dataset_file",
                    format!(
                        "line {line_no} of the table is a dose row with no positive `AMT`; give the amount"
                    ),
                ));
            };
            let duration = cell(&fields, dur_col)
                .map(|d| number(d, line_no, "DUR"))
                .transpose()?;
            if let Some(d) = duration.filter(|d| *d < 0.0) {
                return Err(invalid(
                    "dataset_file",
                    format!(
                        "line {line_no} of the table: the duration `DUR` of subject {} is {d}; give one greater than 0, or 0 for a bolus",
                        subject.id
                    ),
                ));
            }
            // 0 is a bolus, as an empty cell: the subject carries no duration.
            let duration = duration.filter(|d| *d > 0.0);
            subject.doses.push((time, amount, duration));
            subject.rows.push((data_row, time, false));
        } else {
            let missing = cell(&fields, mdv_col)
                .map(|m| number(m, line_no, "MDV"))
                .transpose()?
                .is_some_and(|m| m != 0.0);
            let y = if missing {
                None
            } else {
                cell(&fields, dv_col)
                    .map(|d| number(d, line_no, "DV"))
                    .transpose()?
            };
            subject.observations.push((time, y));
            subject.rows.push((data_row, time, true));
        }
    }
    Ok(out)
}

fn exclude(raw: Vec<Raw>, labels: &[String]) -> Result<Vec<Raw>, PopError> {
    let unknown: Vec<&String> = labels
        .iter()
        .filter(|l| !raw.iter().any(|r| &r.id == *l))
        .collect();
    if !unknown.is_empty() {
        let list = unknown
            .iter()
            .map(|l| format!("`{l}`"))
            .collect::<Vec<_>>()
            .join(" or ");
        return Err(invalid(
            "exclude_subjects",
            format!("no subject is labelled {list} in this dataset; give labels that exist"),
        ));
    }
    Ok(raw
        .into_iter()
        .filter(|r| !labels.contains(&r.id))
        .collect())
}

/// The refusals of the dataset that belong to a subject, routed as POP-INN-03 item 6 says: one
/// sentence per affected subject, in dataset order, and the code of the first affected subject.
/// A subject's refusal is the first of its checks that fails, in this order: DAT-ORD-01 (the rows
/// as given, the first check of the reading), POP-INN-03 item 6 (additional doses or a steady
/// state), POP-INN-03 item 7 (one dose row). An excluded subject was removed before.
fn refuse_subjects(raw: &[Raw]) -> Result<(), PopError> {
    let refusals: Vec<(PopErrorCode, String)> = raw
        .iter()
        .filter_map(|r| {
            order_refusal(r)
                .or_else(|| history_refusal(r))
                .or_else(|| dose_rows_refusal(r))
        })
        .collect();
    let Some(&(code, _)) = refusals.first() else {
        return Ok(());
    };
    let sentences: Vec<String> = refusals.into_iter().map(|(_, s)| s).collect();
    Err(PopError {
        code,
        message: sentences.join(" "),
    })
}

/// DAT-ORD-01 for one subject, at its first row in fault: within a subject the rows are in
/// non-decreasing time (every row, dose rows included: DAT-ERR-01, `time_not_increasing`), and two
/// observation rows never share a time (`duplicate_times`; a dose and an observation may).
/// Checked on the rows as given, before any row is left out; nothing is sorted. A subject with
/// both problems is refused for the time going back.
fn order_refusal(r: &Raw) -> Option<(PopErrorCode, String)> {
    let backwards = r.rows.windows(2).find_map(|pair| match pair {
        [(_, before, _), (row, time, _)] if time < before => Some(format!(
            "time goes back at {} {row} of subject {} ({time} after {before}); a profile is listed in time order: {}.",
            r.source.row(),
            r.id,
            r.source.sort()
        )),
        _ => None,
    });
    if let Some(sentence) = backwards {
        return Some((PopErrorCode::TimeNotIncreasing, sentence));
    }
    let observed: Vec<&(usize, f64, bool)> = r.rows.iter().filter(|x| x.2).collect();
    observed
        .windows(2)
        .find_map(|pair| match pair {
            [(_, before, _), (row, time, _)] if time == before => Some(format!(
                "time {time} appears twice at {} {row} of subject {}; two observations of one subject at the same time are refused: keep one of them, or give them to different subjects.",
                r.source.row(),
                r.id
            )),
            _ => None,
        })
        .map(|sentence| (PopErrorCode::DuplicateTimes, sentence))
}

/// POP-INN-03 item 6: additional doses or a steady state, at the subject's first such row (the
/// table's data row, as in the sentences of DAT-ORD-01).
fn history_refusal(r: &Raw) -> Option<(PopErrorCode, String)> {
    let (row, col) = r.history.first()?;
    Some((
        PopErrorCode::UnsupportedHistory,
        format!(
            "row {row} of subject {} asks for additional doses or a steady state (`{col}`), which are not supported in this version; give each dose on its own row.",
            r.id
        ),
    ))
}

/// POP-INN-03 item 7: one dose row per subject.
fn dose_rows_refusal(r: &Raw) -> Option<(PopErrorCode, String)> {
    (r.doses.len() != 1).then(|| {
        (
            PopErrorCode::UnsupportedHistory,
            format!(
                "subject {} has {} dose rows; the population fit of this version analyses a single dose per subject. Give one dose row per subject, or exclude the subject with `exclude_subjects`.",
                r.id,
                r.doses.len()
            ),
        )
    })
}

/// The observations that enter the fit (y present, at or after the dose), on the time since the dose.
fn used(r: Raw) -> Option<Subject> {
    let &(dose_time, dose, duration) = r.doses.first()?;
    let (times, y) = r
        .observations
        .iter()
        .filter_map(|&(t, y)| {
            let s = t - dose_time;
            (s >= 0.0).then_some((s, y?))
        })
        .unzip();
    Some(Subject {
        id: r.id,
        dose,
        duration,
        times,
        y,
    })
}
