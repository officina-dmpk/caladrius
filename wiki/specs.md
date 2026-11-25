---
sources:
  - specs/README.md@cda8257
  - specs/nca.md@cda8257
  - specs/models.md@cda8257
  - specs/fit.md@cda8257
  - specs/data.md@cda8257
  - specs/population.md@cda8257
  - specs/ux.md@cda8257
  - specs/differences.md@cda8257
  - specs/sources.md@cda8257
ticket: 192
commit: cda8257
---

# The specifications

One entry per file of `specs/`. Rules are not restated here: open the file and look for the id. Every rule carries a status tag: `confirmed by oracle`, `documented, untested`, `assumed` or `later` (`specs/README.md`). Sections are numbered as in the files; some numbers are skipped in the files too.

Not on `main` at `cda8257`: `specs/simulation.md` (T-157, T-170) and `specs/vpc.md` (T-160). Per the board they are on the branch of brick 4 (see `wiki/state.md`).

## `specs/README.md`

The index of the folder. It defines the four status tags and lists the files with their cards. No rule ids.

## `specs/nca.md`: non-compartmental analysis

Card T-002, synced by T-007 and T-016. Prefix `NCA-<AREA>-<nn>`; areas DAT, OBS, AUC, LZ, EXT, IV, UNIT, OUT. A suffix `b` marks the assumed part of a split rule.

Sections: 0 how to read; 1 notation; 2 contract; 3 data and cleaning; 4 observed parameters; 5 AUC and AUMC; 6 terminal rate constant λz; 7 extrapolation and derived parameters; 8 intravenous bolus; 9 edge cases; 10 units, dose normalisation, vocabulary; 11 worked examples; 12 open items and what is not specified.

## `specs/models.md`: compartmental models

Card T-008, extended by T-031 (two compartments), T-046 (multiple dosing), T-140 (three compartments). Prefix `MOD-<AREA>-<nn>`; areas GEN, IVB, IVI, AB1, AB0, SEC, NUM, MD, LT, VOC, 2C, 3C.

Sections: 0 how to read; 1 notation; 2 general conventions; 3 intravenous bolus; 4 intravenous infusion; 5 first-order absorption; 6 zero-order absorption; 7 secondary parameters; 8 numerics, later work, vocabulary; 9 worked examples; 10 open items; 11 two-compartment models (`MOD-2C-*`); 12 multiple dosing and steady state (`MOD-MD-*`); 13 later: three compartments, Michaelis-Menten elimination, effect compartment (`MOD-LT-*`, status `later`); 14 three-compartment models (`MOD-3C-*`).

## `specs/fit.md`: weighted least squares and maximum likelihood

Card T-008, synced by T-017; section 13 added by T-147. Prefix `FIT-<AREA>-<nn>`; areas OBJ, WGT, ALG, JAC, CNV, BND, INI, OUT, FLG, ERR, VOC, and ML for section 13 (`FIT-ML-*`). Open items are `OF-nn`.

Sections: 0 how to read; 1 notation; 2 objective and weights; 3 algorithm; 4 partial derivatives; 5 convergence and non-convergence; 6 bounds and initial estimates; 7 outputs; 8 quality flags and errors; 9 vocabulary; 10 why the defaults are credible; 11 worked examples and checks; 12 open items; 13 maximum likelihood with an estimated error model.

## `specs/data.md`: the population dataset

Card T-147, synced by T-151. The event table with several subjects, their doses, observations, BLQ flags and covariates, and how the single-subject worksheet maps into it. Prefix `DAT-<AREA>-<nn>`; areas LAY, COL, REC, TYP, CMT, UNI, ORD, ERR, COV, CEN, LEG, USE, VOC, LAT. Open items are `OD-nn`.

Sections: 0 how to read; 1 conventions of the open tools; 2 layouts and columns; 3 records; 4 units, order, errors; 5 covariates, missing values, BLQ and censoring; 6 today's file in the new table; 7 what the analyses do with the table; 8 vocabulary; 9 later; 10 worked example; 11 not covered; 12 open items for the oracle.

## `specs/population.md`: the population fit

Card T-162, synced by T-166. FOCE with interaction (default), plain FOCE and FO. Prefix `POP-<AREA>-<nn>`; the areas seen in the file include MOD, OBJ, ERR, DAT, INN, EST, COV, DIA, DET, ORA and API. Open items are `OP-nn`; the file says which were settled by Q-025.

Sections: 1 the model; 2 the residual error; 3 the objective; 3b the inner problem (the empirical Bayes estimate); 4 the estimation; 5 the covariance of the estimates; 6 the diagnostics; 7 the data; 8 determinism; 9 what the oracle can test; 10 worked examples; 11 open items for Abdou; 12 the vocabulary of request and answer.

## `specs/ux.md`: workflow and interface requirements

Card T-017, revised by T-129. Prefix `UX-<AREA>-<nn>`; areas FR, REQ, IMP, LOG, LZ, ERR, SET. It never uses `confirmed by oracle`: the oracle covers numbers, not screens.

Sections: 0 how to read; 2 interface requirements; 3 required improvements; 4 λz selection; 5 logarithmic axes; 6 import of tabular data; 7 settings; 8 open items.

## `specs/differences.md`: documented method differences

Places where Caladrius gives another answer than an oracle value, or two methods cannot reach the same number. Ids `D-<nn>`, from D-01 to D-05. A gap here is a decision, never a wider tolerance. An entry has a matching `documented_differences` marker in the oracle options file, except one that compares with a published formula (D-05).

Sections: how a difference is recorded; D-01 trailing negative concentration; D-02 predicted-value weights on Indometh; D-03 forward-difference fits; D-04 default fit settings against the preset `reference_conventions`; D-05 steady state with a lag.

## `specs/sources.md`: sources consulted

Maintained by the reader. Ids: `S-<nn>` for a source, `E-<nn>` for evidence from the oracle, `H<nn>` for a hand check. It states that commercial software is not a source, and lists what was looked at and deliberately not used.

Sections: 2 what is not a source; 3 register of sources used; 4 looked at and deliberately not used; 5 hand checks; 6 to 9, 11 to 17 sources and evidence added by card (T-007 to T-175, each named in its heading).
