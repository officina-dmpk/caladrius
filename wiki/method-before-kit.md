---
sources:
  - board/RESUME.md@cda8257
  - board/INDEX.md@cda8257
  - board/LOG.md@cda8257
  - board/QUESTIONS.md@cda8257
  - board/tasks/T-154.md@cda8257
  - board/tasks/T-139.md@cda8257
  - board/tasks/T-130.md@cda8257
  - docs/history.md@cda8257
ticket: 192
commit: cda8257
---

# How work was run before kit

From 2026-10-08 to 2026-11-25 the project was run through a board, under a written contract (`AGENTS.md`, hidden from kit agents).

- **The board** is the folder `board/`. `INDEX.md` has one line per card: id, title, role, state, dependencies. Only the orchestrator writes it. `LOG.md` is append-only, one entry per finished card. `RESUME.md` says how to resume. `QUESTIONS.md` holds the questions for the human. `messages/` holds notes between roles, such as a review.
- **A card** is `board/tasks/T-xxx.md`. A suffix is a split: T-004a, T-004b, T-004c came from T-004. A card has a role, a state, its iteration, what it depends on, a source, a goal, allowed files, a completion criterion and a dated thread.
- **States** in the index: `todo`, `blocked`, `to review`, `done`, `split`. `blocked` is also the board's word for paused.
- **Where to look.** "T-154" is `board/tasks/T-154.md`, and its line in `board/INDEX.md`. "Q-029" is a section of `board/QUESTIONS.md`: the question, the decision taken meanwhile, the answer. Ids like "RT-B1" are rows of a red-team triage kept outside this repository; the cards T-054 to T-093 carry them. Ids like "NCA-LZ-05" or "POP-COV-04" are rules of `specs/`; see `wiki/specs.md`.
- **Iterations.** One session was one iteration. Iteration 1, T-124. Iteration 2, T-130: the interface stack. Iteration 3, T-139: the missing PK bricks. The iteration card holds the plan and its thread.
- **Roles.** `orchestrator` plans, keeps the board, re-runs the completion command and commits. `reader` writes `specs/` from open sources. `oracle` writes reference values and failing tests. `engine` writes the numerical crates. `interface` writes the registry, the apps and the UI. `janitor` does mechanical work. `reviewer` reads changes independently. Others seen on cards: `contributor-dsh` (an external contributor), and `apothicaire` and `optchat` (work in the other repositories).
- **Rules between roles.** Whoever writes an oracle test does not write the code under test. Each change of `caladrius-nca`, `caladrius-models` or `caladrius-fit` is read by the reviewer before `done` (T-139). The reviews were run by a model called Fable, in `board/messages/`, for example `2026-11-14-review-T-154.md`.
- **Subagents** got one card and its allowed files. They did not commit. The orchestrator re-ran the completion command, got the review and committed (`board/RESUME.md`).
- **Branches.** Iteration work lived on branches (`iter2/*`, `iter3/*`) until the human agreed to merge. The state of branches is in `wiki/state.md`.
- **History.** `docs/history.md` tells how the project was built, with dated status. Its figures are dated; the current ones are in `docs/validation.md` and `docs/conformance.md`.

From 2026-11-25, new work is a kit ticket, numbered from 192 on, so that kit's numbers continue the board's.
