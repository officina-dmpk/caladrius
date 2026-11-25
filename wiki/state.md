---
sources:
  - board/RESUME.md@cda8257
  - board/INDEX.md@cda8257
  - board/tasks/T-130.md@cda8257
  - board/tasks/T-139.md@cda8257
  - board/tasks/T-154.md@cda8257
  - board/tasks/T-188.md@cda8257
  - board/tasks/T-191.md@cda8257
  - board/QUESTIONS.md@cda8257
  - crates/caladrius-fit/src/pop/mod.rs@cda8257
  - crates/caladrius-engine/src/commands/pop.rs@cda8257
  - crates/caladrius-fit/tests/oracle_pop_review.rs@cda8257
  - crates/caladrius-ui/src/pop.rs@ba9592a
  - crates/caladrius-fit/src/pop/mod.rs@ba9592a
ticket: 198
commit: ba9592a
---

# Where Caladrius stands

State on 2026-11-25, at the merge `cda8257`. That merge brought `demo/egui-pop` into `main`, and with it `iter3/int`.

`board/RESUME.md` dates from 2026-11-16, before this merge. Its branch table is out of date on what `main` holds.

## The iterations

- **Iteration 1, T-124**: READMEs that do not drift. `done`.
- **Iteration 2, T-130**: the interface stack. State `blocked` in `board/INDEX.md`, but the question is settled. See "Decision of T-130" below.
- **Iteration 3, T-139**: the missing PK bricks of the engine. State `blocked` in `board/INDEX.md`. It is paused until Abdou decides what comes next (`board/RESUME.md`). It has four bricks:
  1. Three compartments (`pk3.*`). Cards T-140, T-142, T-144, T-145, T-164, T-165, T-167, T-171, T-175: all `done`.
  - Brick A (progress and cancel, `board/tasks/T-139.md`): T-141 (`docs/long-running-commands.md`), T-143 (`caladrius-fit`) and T-146 (engine and CLI), all `done`.
  2. The maximum-likelihood fit with an estimated error model, IWRES, the population dataset. Cards T-147 to T-151, T-163, T-169, T-172: all `done`.
  3. The population fit. T-152, T-153, T-162, T-166, T-168, T-173, T-174 are `done`. T-154 (estimation) and T-188 (oracle tests) are `to review`.
  4. Population simulation. T-157, T-158, T-159, T-160, T-170 are `done`, on a branch.
- Not written, per `board/RESUME.md`: T-155 (CWRES), T-161 (wave 4 datasets), the merges of `iter3/pop` and `iter3/sim` into `iter3/int`. The same file lists T-156 (`pop.fit` as a command) as not written; see the discrepancy below.

## What `main` holds now

Given by the member's session, not checked with tools: `main` holds bricks 1 and 2 of iteration 3 and the egui demo with its population fit.

Since the merge `cda8257`, four kit tickets landed on `main` (commits from ticket 198's text; the tickets are not in the checkout): 193 `fe03a90` (an infusion can be fitted from the Population page; a held duration wins over the dose rows), 194 `6e39c45` (the second look in R shows only for the data of its reference case), 195 `b5fa6dd` (diagnostics per subject, as POP-API-01 says), 196 `ba9592a` (a fit whose final re-evaluation fails keeps its diagnostics and says why). They close the five open findings of the ultrareview (T-191); see `wiki/open-work.md`. The card T-191 stays `todo` on the board.

What the tree at `cda8257` shows:
- The `pk3.*` models and the ML fit are there (`caladrius-models`, `caladrius-fit`).
- The egui interface has a population page (`crates/caladrius-ui/src/lib.rs` lists `pop`, `poppage`, `popplots`).

## How work is done now

Work on Caladrius is done as kit tickets, numbered from 192, which take the board's numbers on. Landed so far: 192 (the first wiki), 193 to 196 (above) and 197 (fixes to the wiki). The descriptions of 192 and 197 come from the entries of `wiki/log.md`. Ticket 198 wrote this update.

## What is not merged

From the member's session. Not checked with tools.

- `iter3/pop`: brick 3, with T-154 and T-188.
- `iter3/sim`: brick 4, the population simulator.
- `front/int`: the dropped web front.
- `claude/objective-bardeen-af9f71`: T-189 (Q-031, golden rule 1).

Per `board/RESUME.md` (older): `iter3/pop-triage` (T-174), `claude/front-design-879a0b` (T-187, the design used in the demo, never merged into `front/int`), `iter2/*` (stack prototypes).

## Discrepancy: brick 3 code is in the tree

The member's session says `iter3/pop` is not merged. The tree at `cda8257` holds code and files of brick 3:
- `crates/caladrius-fit/src/pop/` (the estimation of T-154);
- `crates/caladrius-fit/tests/oracle_pop.rs` and `oracle_pop_review.rs` (the tests of T-188);
- `crates/caladrius-engine/src/commands/pop.rs` (`pop.fit` as an engine command);
- `specs/population.md`.

`board/tasks/T-191.md` explains how: the demo branch merged `iter3/pop` at 3568c18. So the branch `iter3/pop` may not be merged as a branch, while its content up to that point is on `main`.

Not verified: whether later commits of `iter3/pop` are in `main`. Treat the branch table of `board/RESUME.md` as stale until a ticket checks it. T-156 is not a card in `board/INDEX.md`. The nine demo commits have no card; T-191 listed their review findings, all closed by tickets 193 to 196 (see above).

## Waiting for Abdou on 2026-11-16 (`board/RESUME.md`)

- The demo feedback, to write on the board and turn into the next iteration.
- From the T-190 proposal: merge T-189 into `main`; push `front/int` and the `claude/*` branches (Q-013 covers pushes of this repository); keep `iter2/*` as branches or turn them into tags.
- Open questions, as that file lists them: Q-002, Q-004 to Q-012, Q-023 to Q-027, Q-029, Q-030. In `board/QUESTIONS.md`, Q-002 and Q-005 to Q-012 are closed (since T-129) and Q-004 stays open, so the list is out of date there. See `wiki/open-questions.md`.
- Whether the T-154 fix round and T-156 (`pop.fit`) come next.
- The red-team todo cards (T-054 to T-093): most touch `../agent`, `../optchat` or the umbrella.

## Decision of T-130

On 2026-11-16 Abdou decided in chat: egui stays the interface. The web and Tauri front is dropped. PR #22 (`front/int` into `main`) was closed without merging. On 2026-11-21 he confirmed it, and no successor is planned. Points 1, 2 and 6 of Q-020 are withdrawn.

The branches `front/int` and the T-187 design branch stay as a record. The card T-130 is still `blocked` in `board/INDEX.md`; closing it is left to the orchestrator (card thread, 2026-11-21).
