# Roadmap execution playbook

## How to run

Start a fresh chat, run `/familiarize`, then run:

```text
/orchestrate @[.agents/roadmap-execution-playbook.md]
```

Optional overrides: add a unit, batch, or checkpoint fix target after the file, such as `U02`, `U01 batch 2`, or `fix U02`. With no arguments, the coordinator picks up the next unfinished pass from [roadmap.md](major-refactor/roadmap.md).

## Orchestrator procedure

### 1. Detect the next single pass

Read [roadmap.md](major-refactor/roadmap.md) from `U01` through the last active unit and pick the first unit with `[ ]` or `[~]` items unless the user named a target. Run **one pass per session**:

- **Pass A, Telemetry A.** `#UXX-TA` is `[ ]` or `[~]`.
- **Pass B, Production batch.** `#UXX-TA` is `[-]` or `[x]` and one or more `#UXX-01`..`#UXX-NN` items are `[ ]` or `[~]`. Run only the next unfinished batch.
- **Pass C, Telemetry B.** All production items in the unit are `[-]` or `[x]` and `#UXX-TB` is `[ ]` or `[~]`.

### 2. Load active unit context

Check `git status --short` before spawning workers. If `roadmap.md` has `[~]` items, resume them on the dirty tree. If no `[~]` items exist and tracked files are dirty, stop and ask the user.

Then read only:
- The active unit section and `Locked contracts` in [roadmap.md](major-refactor/roadmap.md)
- The unit's Stage 3 audit file from the dispatch table
- Relevant `R1` to `R7` and `Sync A` to `F` rules in [cross-split-seams.md](major-refactor/cross-split-seams.md)
- The unit's section in [comparisons.md](major-refactor/telemetry/comparisons.md)

Skip `/orchestrate` Step 1 split-charter consensus (`plan-1` and `plan-2`). Do not re-debate ratified `audit-XX`, `R1` to `R7`, or `Sync A` to `F` decisions unless live code contradicts them.

### 3. Execute the pass

#### Pass A, Telemetry A, Direct mode
- Split `#UXX-TA` across 1 to N file-disjoint test workers. Assign `Mechanical` to mechanical `#[path]` test mounts and fixture cleanup, `Standard` by default, and `Precision` only to concurrency, COM, or GPU repro tests.
- Only `#[cfg(test)] #[path = ...]` mount lines may touch production `.rs` files, with zero production logic edits. If a new test proves live code diverges from `roadmap.md` or `audit-XX`, resolve it under **Parity and issue resolution** before Commit gate A.
- Spawn 1 fresh `verify-1` at `Standard` tier. It runs every `#UXX-TA` command, using `npm run e2e -- --agent --spec <file>` only if an elevated shell is reported, and audits `git diff` for zero production logic edits.
- `verify-1` writes structured summary JSON containing `command`, `passed`, `failed`, and `duration_ms` to `.agents/major-refactor/telemetry/uXX-baseline-<suite>.json`, copies `e2e/replay-diagnostics/reports/` output to `.agents/major-refactor/telemetry/uXX-baseline-diagnose-<scenario>.json` and removes stray generated reports, fills `Baseline` in `comparisons.md`, and marks `#UXX-TA` as `[-]`.
- Stop at **Commit gate A**.

#### Pass B, Production batch, Direct or Pre-Chartered Consensus mode
- Partition the active batch along natural file-disjoint seams, typically 1 to 3 `slice-*` workers and up to 4 when 4 cleanly disjoint slices exist. Do not split trivial edits into extra workers. Assign `Mechanical` to bounded mechanical slices such as dead IPC deletion, inline test relocation, or verbatim config edits, `Standard` by default, and `Precision` only to cited high-risk paths.
- **Direct mode.** Use when the batch has 1 slice, or isolated slices with no shared new types, helpers, callbacks, or hub-file edits.
- **Pre-Chartered Consensus mode.** Use `/orchestrate` Consensus Implementation Steps 2 to 4, skipping Step 1, whenever 2 or more slices share an intra-batch seam or the batch touches a high-risk slice from the dispatch table. Before editing code, adjacent `slice-*` workers inspect live files and run one unanimous pass using `[Agree]`, `[Amend]`, or `[Block]` with `file:line` proof and 2-round tie escalation to the coordinator. Lock exact intra-batch signatures, visibility, error types, and shared hub-file ownership without re-debating `roadmap.md` goals.
- Each `slice-*` worker compiles and runs targeted local checks, updates broken test imports in that batch so the tree stays green, and raises any roadmap-vs-code contradiction under **Parity and issue resolution** instead of improvising or editing out-of-scope files.
- Leave finished `slice-*` workers `waiting` and spawn 1 fresh `verify-1` at `Standard` tier, or `Precision` for high-risk batches, to run blast-radius checks and audit `git diff` and `git status`. In Pre-Chartered Consensus batches, waiting `slice-*` workers also inspect their touched seams in the integrated `git diff` and cast unanimous `[Agree]` with `verify-1`.
- Route any failure, cleanup, or substantiated `[Block]` back to the responsible waiting `slice-*` worker via `@<worker>`, re-verify after fixes, and have `verify-1` mark completed items `[-]` in `roadmap.md` after sign-off.
- Stop for manual commit before the next batch.

#### Pass C, Telemetry B, Direct or Dual-Verifier sign-off
- Skip spawning an author worker if `#UXX-TB` requires no test or contract edits. Otherwise spawn 1 to 2 file-disjoint workers, using `Mechanical` for mechanical import rewrites and `Standard` for contract assertions.
- Spawn 1 fresh `verify-1` at `Standard` tier, or `Precision` for high-risk units. It runs every `#UXX-TB` command using `--agent` only if elevated, writes `.agents/major-refactor/telemetry/uXX-post-<suite>.json` and `uXX-post-diagnose-<scenario>.json`, removes stray generated reports, fills `Post` and `Verdict` in `comparisons.md`, confirms zero regressions against `uXX-baseline-*.json`, and audits the unit diff.
- Add a second fresh verifier `verify-2` at `Standard` or `Precision` tier (pairing distinct models per `/orchestrate` when both share a high-risk scope) whenever the unit has a non-empty `High-risk slices` entry (`U01` to `U05`, `U08`, `U10`, `U11`) or had a Level 2 or Level 3 parity amendment during Pass B. `verify-2` audits the diff adversarially for `AGENTS.md` compliance, concurrency, COM, GPU, lifecycle edge cases, and `roadmap.md` parity. Both verifiers must cast proof-backed `[Agree]` before `verify-1` marks `#UXX-TB` as `[-]`.
- Stop at **Commit gate B**.

### 4. Handoff for manual commit

End every session with:
- Pass completed and items marked `[-]`, or `[~]` if paused early
- Exact test and diagnostic commands run with pass/fail counts
- `git status --short` summary
- **Parity and resolution report.** Write `None` if no discrepancy fired. Otherwise list source (`agent-raised` or `user-raised`), level (`L1`, `L2`, or `L3`), live proof, consensus outcome, exact `roadmap.md` or `cross-split-seams.md` updates, and verification proof.
- The unit's manual smoke check on Pass C so the user can test, flip `[-]` to `[x]`, and commit manually
- On Pass C, if verification still finds concrete risk that automated tests cannot observe, such as OS or COM registration, GPU driver state, live Explorer hosting, or cross-window timing, suggest a scoped `validate-changes` pass naming the exact files and risk. Never run it without explicit user approval.

## Parity and issue resolution

Resolve every contradiction between `roadmap.md`, `audit-XX`, or `cross-split-seams.md` and live code, whether agent-raised or user-raised, through three levels using `/orchestrate` voting rules: `[Agree]`, `[Amend]`, or `[Block]` with live `file:line` or repro proof, and at most 2 debate rounds on pure design ties.

- **Level 1, local factual drift.** Shifted line numbers, renamed local symbols, already-applied nits, or an unambiguous single-slice bug that preserves acceptance criteria and all contracts. The worker posts `@coordinator [finding]` with live `file:line` proof and a proposed adjustment. The coordinator ratifies after one second-pair check against live code by an adjacent `slice-*` worker if near a seam, or by `verify-1` during verification. Spawn no extra workers.
- **Level 2, cross-slice conflict, regression, or roadmap/audit contradiction.** Live code or compiler rules reject a planned change, parallel slices hit an unmapped seam clash, or a regression traces to a roadmap mismatch or cross-unit root cause. Run a bounded unanimous consensus pass among the owning `slice-*` workers, affected sibling workers, and 1 fresh read-only `Precision` arbiter `arbiter-1`, or an active independent `verify-1`. Prefer any contract-preserving fix. When live code proves `roadmap.md` or `cross-split-seams.md` wrong, update the exact present-state lines with no history logs, apply the fix with a regression test for bugs, and require post-fix `[Agree]` sign-off.
- **Level 3, locked-contract amendment or behavior trade-off.** Any fix that bends `Locked contracts`, `R1` to `R7`, or `Sync A` to `F`, or alters user-facing behavior. Pick any contract-preserving, behavior-preserving fix via Level 2 first. If preserving a locked contract is technically impossible without changing user-facing behavior, Level 2 arbiter consensus agrees on the smallest safe amendment, updates all callers plus `roadmap.md` and `cross-split-seams.md`, requires post-fix `[Agree]`, and flags it in the handoff. If user-facing behavior must change, or a non-technical stop occurs such as quota 429 or missing fixtures or tools, pause mid-run and ask the user.

## User-flagged checkpoint fixes

When the user reports an issue between Pass B batches or at Commit gate B, resolve it in the active session or a fresh `fix UXX` session without adding bug-chase items or history logs to `roadmap.md`:

1. **Reproduce first.** Inspect `git diff <unit-base>..HEAD` and prove the failure with a failing targeted test or replay diagnostic via `cargo test`, `mocha`, `e2e --spec`, or `diagnose` before patching code.
2. **Scope and route.** Fix unit regressions and blocking downstream root causes in place, adding a 1-line note on the downstream unit in `roadmap.md` when touching its files. Log non-blocking out-of-unit issues as a 1-line downstream note in `roadmap.md`. Fix defective tests or probes directly. Flip the open gate item from `[-]` to `[~]`. Reuse waiting `slice-*` workers if in-session, or spawn 1 to 2 file-disjoint workers at `Precision` tier for concurrency, COM, GPU, or lifecycle bugs and `Standard` otherwise. Run Direct mode for isolated single-file fixes, or Level 2 consensus for multi-file seam bugs, cross-unit root causes, or roadmap and contract contradictions. Every production fix adds a targeted regression test.
3. **Refresh affected verification.** Have `verify-1`, reused or fresh in `fix UXX`, audit the fix diff and refresh only affected outputs:
   - **Between Pass B batches.** Run targeted blast-radius checks without writing telemetry JSON.
   - **Commit gate B.** Rebuild the debug binary if Rust changed, re-run the regression test plus affected `#UXX-TB` suites, overwrite affected `uXX-post-*.json`, and update `comparisons.md`.
   - Flip `[~]` back to `[-]` and hand off with the Parity and resolution report and smoke check.

## Guardrails

- **Live source of truth.** [roadmap.md](major-refactor/roadmap.md) governs unit order, item IDs, and locked contracts. Absorb `UPSTREAM_PARITY.md` additions into the unit's final batch or an extra batch if large.
- **Protect upfront inference.** Never re-run `/orchestrate` Step 1 split-charter consensus or re-litigate ratified `audit-XX`, `R1` to `R7`, or `Sync A` to `F` decisions unless live code contradicts them.
- **One unit at a time, strictly sequential.** Ignore parallel unit edges such as `U04 || U05` and `U07 || U08..U11` to keep commits linear and quota draw bounded.
- **Backend and worker discipline.** Follow `/orchestrate` backend fallback from `swarm` to native teams, subagent relay, or single-agent adversarial pass. Split implementation along natural file-disjoint seams, typically 1 to 3 workers and up to 4 when cleanly disjoint. Verify with fresh `verify-1`, plus `verify-2` on high-risk or amended Pass C runs, and spawn 1 fresh `Precision` `arbiter-1` only on Level 2 or Level 3 escalations. Leave finished workers `waiting`; do not kill them.
- **Author and verifier separation.** The coordinator never edits code. `verify-*` workers never edit `src/`, `src-tauri/`, `mocha/`, or `e2e/`; they only write `.agents/major-refactor/telemetry/*.json`, `comparisons.md`, and `[-]` marks in `roadmap.md` after unanimous sign-off.
- **Model discipline.** Follow `/orchestrate`'s worker selection table, pairing rules, and task tiers (`Mechanical`, `Standard`, `Precision`), keeping `Standard` as the minimum for verifiers and `[Block]` resolution. Never switch models mid-run via `swarm{action:"model"}`. On quota 429, mark partial items `[~]` in `roadmap.md` and pause cleanly.
- **Locked contracts and manual commits.** Preserve all `Locked contracts` in `roadmap.md` unless amended through Level 3 consensus. Never run `git commit` or `git push`. Mark agent-verified items `[-]`; the user marks `[x]` after manual verification.

## Unit dispatch table

The high-risk column flags slices for `Precision` tier, Pre-Chartered Consensus in Pass B, and dual-verifier sign-off in Pass C. Use `Standard` by default and `Mechanical` for bounded mechanical slices.

| Unit | Audit file | Baseline Pass B batches | High-risk slices for `Precision` consideration | User smoke check on Pass C |
|---|---|---|---|---|
| `U01` | [audit-08](major-refactor/audit-08-be-core-windows-config.md) | B1: `#U01-01`..`#U01-10`<br>B2: `#U01-11`..`#U01-20` | `config.rs`, `windows.rs` | Launch app with 0 CSP errors and DevTools opening, toggle portable/roaming, tray hide, detach file list. |
| `U02` | [audit-09](major-refactor/audit-09-be-media-archives-protocol.md) | B1: `#U02-01`..`#U02-10` | `archives/*`, `protocol.rs`, `formats/*` | Open ZIP/RAR/7z/TAR, scrub rapidly during scans, open animated GIF/WebP/AVIF/TIFF/ICO. |
| `U03` | [audit-10](major-refactor/audit-10-be-fs-library-network-drop.md) | B1: `#U03-01`..`#U03-07`<br>B2: `#U03-08`..`#U03-14` | `platform/drop.rs`, `temp_archive.rs` | Drop image on main + detached file list, Recycle Bin delete, move library, URL download. |
| `U04` | [audit-11](major-refactor/audit-11-be-previews-registry.md) | B1: `#U04-01`..`#U04-09` | `com_server.rs`, `thumb_server.rs`, `image_pane.rs` | Explorer preview pane on PNG/GIF/WebP/SVG/archive, folder thumbnails, Options -> File Types. |
| `U05` | [audit-01](major-refactor/audit-01-fe-core-fs-workspace.md) | B1: `#U05-01`..`#U05-10`<br>B2: `#U05-11`..`#U05-19` | `core.js`, `fsUtils.js`, `workspaceSession.js` | Folder + archive keyboard nav, Options live preview, detach/reattach file panel. |
| `U06` | [audit-02](major-refactor/audit-02-fe-main-chrome-css.md) | B1: `#U06-01`..`#U06-12` | None by default | Light/Dark themes + custom CSS, statusbar/menubar toggles, `#file-list` scroll + resize, Options tab reset. |
| `U07` | [audit-03](major-refactor/audit-03-fe-options-metadata.md) | B1: `#U07-01`..`#U07-10` | None by default | Options tabs, keybind conflict styling + reset, custom CSS preview/revert, Metadata window. |
| `U08` | [audit-04](major-refactor/audit-04-fe-filepanel.md) | B1: `#U08-01`..`#U08-08`<br>B2: `#U08-09`..`#U08-17` | `filePanel.js` | Large folder list + thumbnail scroll, panel/column resize, detached favorites toggle, Library tree. |
| `U09` | [audit-05](major-refactor/audit-05-fe-urlloader.md) | B1: `#U09-01`..`#U09-06` | None by default | Import URL/MangaDex gallery, cancel mid-download, verify progress in main + detached windows. |
| `U10` | [audit-06](major-refactor/audit-06-fe-viewer-strip.md) | B1: `#U10-01`..`#U10-06`<br>B2: `#U10-07`..`#U10-12` | `viewerRender.js`, `manhwaStrip.js` | Rapid nav across images/GIFs/videos/ICOs, spread + manhwa strip, zoom/pan/rotate, video audio. |
| `U11` | [audit-07](major-refactor/audit-07-fe-viewer-webgl.md) | B1: `#U11-01`..`#U11-11` | `viewerPipelines.js`, `glRuntime.js` | Anime4K Fast/Normal, CRT/Phosphor/Scanlines, Lanczos across single/spread/manhwa, 0 WebGL errors. |
