---
name: orchestrate
description: Trigger when asked to orchestrate, use subagents to execute a task, act as an orchestrator, or coordinate implementation, audits, or planning across multiple subagents.
argument-hint: "<task, feature, refactor, or audit to orchestrate>"
---

# Orchestrate

Coordinate features, bugfixes, refactors, migrations, and read-only codebase audits or roadmaps across multiple agents.

The coordinator manages mode selection, backend dispatch, tie-breaking, and final handoff. Workers own planning consensus, disjoint implementation slices, integrated runtime checks, and independent verification. This keeps the main context lean while preventing split blind spots, seam mismatches, and self-graded work.

## Guardrails

1. **Coordinator never edits code.** Workers own all file changes whenever a multi-agent backend is available. Route every fix or cleanup, including stray files, unused imports, or comments, back to the responsible waiting worker. In Audit and plan mode, no agent modifies production code.
2. **Separate authors from verifiers.** Independent verification workers never edit production code, and workers that authored a slice never act as the sole verifier of their own changes.
3. **Keep updates brief.** Report mode selection, consensus outcomes, task dispatches, check results, blockers, and sign-off status without repeating worker diffs in chat.
4. **Do not poll.** End the turn after dispatching work, or call `swarm_wait` instead of polling `read_board` in a loop.
5. **Keep finished workers waiting.** Leave completed workers `waiting` on the board, or resumable in subagent backends, so they keep their slice context for follow-up fixes and verification. Waiting workers cost nothing. Only call `swarm{action:"kill"}` if the user asks to shut down the swarm.
6. **Respect repository guardrails.** Never run `git commit` or `git push`. Clean up any temporary timing scripts or generated scratch artifacts before closing a run. Follow `.agents/AGENTS.md` rules.

## Execution backends

Use the highest available backend so the same workflow and consensus rules run across environments:

1. **Antigravity `swarm`.** When `swarm` is available, read `swarm_pane/SKILL.md` before briefing or adding the first workers when running in `/swarm`, then run `swarm{action:"models", all:true}` to inspect exact model identifiers. Spawn workers with `swarm{action:"add", name, model, workspace:"inherit", brief}` and run consensus live on the board via `post_message`. Respect the first-turn board delay: `post_message`, `read_board`, and `swarm_wait` appear on the turn after the first `swarm{action:"add"}`, while `add` delivers each `brief` immediately.
2. **Harness-native agent teams.** When `swarm` is unavailable but the runtime provides native peer messaging or shared team coordination, such as Claude Code Agent Teams (`TeamCreate` and `SendMessage`), Codex multi-agent mailboxes (`spawn_agent` and `send_message`), or OpenCode swarm plugins, spawn teammates and run consensus directly across peers.
3. **Subagent spawning with coordinator relay.** When no shared board or peer messaging tool is available, spawn subagents and relay findings, seam proposals, votes, and post-change diffs across the same subagents, allowing up to 2 debate rounds on ties.
4. **Single-agent fallback.** When no multi-agent tool is available, execute slices sequentially in one session. Follow with an explicit adversarial pass that re-verifies `file:line` targets, callers, and contracts against live code before finishing.

## Worker selection

Keep the coordinator on the session model. Agents agree on worker counts and assignments by task tier. Use only the listed Gemini options in Antigravity and the listed GPT options in GPT sessions. Other harnesses should match the table's intent for each tier.

| Worker model | Effort (intel) | Allocation by task tier |
| :--- | :--- | :--- |
| Gemini 4 Neon | `High` (57) | Default for `Precision`. |
| Gemini Helium | `High` (50) | Default for `Standard` work. Also covers `Mechanical` tasks. |
| Gemini 4 Carbon | `High` (55) | Reserve for `Precision` work, especially edge cases at module boundaries. Always pair with Neon on the same scope. |
| GPT 6.3 Astra (`gpt-6.3-astra`) | `high` (58) | Default for `Precision`. |
| GPT 6.1 Sol (`gpt-6.1-sol`) | `high` (~46, estimated median*) | Default for `Standard` work. Also covers `Mechanical` tasks. |
| GPT 6.2 Sol (`gpt-6.2-sol`) | `high` (51) | Reserve for `Precision` work, especially edge cases at module boundaries. Always pair with Astra 6.3 or Sol 6.1 on the same scope. |

### Worker pairing and findings

Prefer distinct models when reviewers or planners share a scope. Use `High` effort for Gemini and `high` for GPT across all task tiers. For equally supported findings, use `Neon > Carbon` for Gemini and `Astra 6.3 > Sol 6.1 > Sol 6.2` for GPT. Helium is unranked.

Carbon and Sol 6.2 have a habit of flagging edge cases that no current caller reaches. Before the consensus vote, the paired reviewer must independently trace each finding from either model and answer one question. **What would this fix improve today?** Cite a reachable failure, a contract or rule violation, or a concrete maintenance cost. Drop the proposal under YAGNI if it only serves a hypothetical future use.

### Task tiers

- **`Standard`.** Default for planning consensus, feature or bugfix slices, routine refactors, and standard verification.
- **`Precision`.** Reserve for concurrency and async lifecycles, streaming, memory, or backpressure paths, storage, quota, or transaction invariants, cross-layer synthesis, final audit sign-off, and complex slices where a small mistake breaks contracts. Never blanket-assign `Precision`. Cite the specific files or invariants justifying the extra cost.
- **`Mechanical`.** Use only for deterministic, low-ambiguity work such as wide grep sweeps, dead-code removal, or mechanical edits following an exact agreed spec. Never assign a `Mechanical` worker alone to architecture judgment, control-flow changes, or high-risk verification.
- **Minimum verification tier.** Every final sign-off and every `[Block]` resolution on a contract or safety issue must include at least one `Standard` or `Precision` verifier.

## Unanimous consensus protocol

Consensus across planning, delegation, seam alignment, and verification means agreement among all assigned agents in that group:

1. **No empty agreement.** Every participant casts `[Agree]`, `[Amend]`, or `[Block]` along with a brief verification note naming what it directly checked, such as `file:line`, traced callers, contracts, `.agents/AGENTS.md` rules, or command output. Bare agreement is invalid.
2. **Symmetric hard block on facts and safety.** A substantiated `[Block]` prevents a split, seam contract, finding, or sign-off from becoming `[Agreed]` when it proves either a false claim, such as an inaccurate `file:line`, misread control flow, or non-applicable rule, or an under-scoped risk, such as overlapping file ownership, a missed caller, a broken contract, or an `.agents/AGENTS.md` conflict. The group must fix or drop it.
3. **Two-round escalation valve on pure design ties.** When all agents agree on the facts and constraints and competing solutions both satisfy `.agents/AGENTS.md` and task goals, allow up to 2 structured debate rounds weighing concrete trade-offs. If still deadlocked after round 2, submit a concise Escalation Brief with both options to the coordinator to select one, ratify, and proceed.
4. **Outcome tags.** Every debated decision resolves to `[Agreed]`, `[Dropped]`, or `[Escalated]`.

## Mode selection

Pick the mode automatically from task scope, or follow an explicit mode named by the user. All three modes run straight through to completion using internal consensus gates and coordinator tie-breaks:

- **Direct mode.** Small, single-layer tasks with obvious file boundaries and low integration risk. Skips planning consensus and runs a lean split, execute, verify, and audit flow.
- **Consensus implementation mode.** Multi-layer features, refactors, migrations, or tasks with ambiguous design or shared seams across slices. Uses unanimous consensus for split charter, delegation, seam contracts, and independent post-implementation verification.
- **Audit and plan mode.** Read-only codebase audits, performance investigations, and roadmap generation. Prohibits production code edits and runs the 5-stage audit, synthesis, and final-audit workflow.

## Direct mode

1. **Analyze scope and split.** Read the affected files, check `.agents/AGENTS.md`, and divide the work into slices with exclusive file ownership.
2. **Delegate slices.** Spawn `slice-*` workers (`Standard` by default, `Mechanical` for exact edits, `Precision` for justified high-risk paths). Give each worker exclusive files, state off-limits files, list exact shared interfaces if parallel slices meet at a seam, require local build or syntax checks, and require reporting `@coordinator [done]` with a short summary rather than `@all`. Run independent slices in parallel and dependent slices sequentially.
3. **Verify runtime and diff.** Once all slices finish local checks, leave `slice-*` workers `waiting` and spawn 1 fresh verifier (`verify-1`, `Standard` by default or `Precision` for high-risk paths) to run the project build, typecheck, existing tests, and live runtime checks across slice boundaries, and inspect `git diff` and `git status` against scope and `.agents/AGENTS.md`. If any check fails or cleanup is needed, route the exact error or finding back to the responsible waiting `slice-*` worker via `post_message` (`@<name>`), wait for its fix and local re-check, then have `verify-1` re-verify.
4. **Final handoff.** Leave workers `waiting` and present a concise summary of verified changes and check results.

## Consensus implementation mode

### 1. Split charter and delegation consensus

Bootstrap 2 `Standard` planners (`plan-1`, `plan-2`) with the task goal, affected paths, and `.agents/AGENTS.md`. In one combined consensus pass, they survey live files, imports, and callers and unanimously agree on:

- **Split charter.** Disjoint file ownership per slice, zero blind spots, and parallel vs. sequential dependency order.
- **Delegation matrix.** Exact worker count, model and tier per slice and verifier role justified against the task tier definitions, and which waiting planners promote directly into `slice-*` roles instead of spawning duplicate `Standard` workers.

### 2. Seam-contract and verification consensus

Promote planners and spawn only the remaining `slice-*` workers per the Delegation Matrix. Before editing production code, workers whose slices share boundaries inspect live code independently, then run a consensus pass to lock:

- **Seam contracts.** Exact exported types, schemas, API routes or RPC shapes, styling tokens, and shared helper signatures across adjacent slices.
- **Design choices.** Competing approaches resolved by unanimous consensus or round-2 coordinator escalation.
- **Verification criteria.** Exact build, typecheck, existing tests, and runtime or API checks that prove integration after edits.

### 3. Execute slices

Each `slice-*` worker edits only its assigned files against the locked seam contracts, proves its slice compiles and passes local checks, and posts `@coordinator [done]` with a short summary rather than `@all`. Run independent slices in parallel and start dependent slices only after upstream slices report done.

### 4. Runtime and independent verification consensus

Leave `slice-*` workers `waiting` and spawn 1 fresh verifier (`verify-1`, `Standard` by default or `Precision` for high-risk paths, or additional `verify-*` workers if the Delegation Matrix calls for split verification) that never edited production code. Run integrated verification combining `verify-*` with the waiting `slice-*` workers:

- **`verify-*` workers.** Run the agreed integrated build, typecheck, existing tests, and live runtime checks across slice boundaries, probing edge cases, error paths, and state transitions. Audit the full `git diff`, `git status`, and runtime check output against task scope, `.agents/AGENTS.md`, behavioral contracts, redundant logic, stray files, and dead code.
- **`slice-*` workers.** Check the integrated `git diff` at their touched cross-slice seams to verify callers, types, and contracts match the locked seam contracts.
- **Remediation loop.** Any runtime failure or substantiated `[Block]` returns to the responsible waiting `slice-*` worker for an in-place fix and local re-check, followed by `verify-*` re-running affected checks and another verification pass until unanimous `[Agree]`.

### 5. Final handoff

Leave all workers `waiting` and present a concise summary of implemented slices, locked seams, any round-2 escalations, runtime check results, and independent verification sign-off.

## Audit and plan mode

Use this mode for read-only codebase audits, performance investigations, and execution roadmaps. Production files must remain untouched at handoff; only the requested audit or planning deliverables may remain in the working tree.

### Stage 1: Split charter consensus

Spawn planners (`plan-1`, `plan-2`, plus additional planners only if scope justifies it) from the active model pool to survey the live repository tree, file sizes, module boundaries, and existing test or diagnostic suites. Reach unanimous consensus on a written **Split Charter** covering 100% of in-scope files with zero overlapping ownership and zero blind spots.

### Stage 2: Delegation consensus

Keep the Stage 1 planners waiting and have them unanimously agree on the **Delegation Matrix**: worker count per split, model and tier per worker from the active pool, distinct investigation lenses so peers challenge each other, cross-split boundary sync points, and which planners promote directly into Stage 3 slots.

### Stage 3: Split investigation, verification, and solution consensus

Spawn Stage 3 split workers per the Delegation Matrix. Inside every split, enforce this sequence:

1. **Independent pass.** Each worker investigates its assigned files independently before reading peer conclusions. Workers may run non-mutating commands, existing test suites, or temporary timing scripts to prove findings with live data.
2. **Cross-verification.** Peers verify each other's findings against live code: exact `file:line`, control flow, callers, blast radius, and locked contracts.
3. **Solution and verification-spec consensus.** Debate candidate remediations and unanimously agree on confirmed findings, chosen fixes, and the baseline/post-change verification checks each item will require during later execution. Tag each candidate `[Agreed]`, `[Dropped]`, or `[Escalated]`.
4. **Cross-split seam check.** Adjacent splits post proposed boundary changes, shared helpers, schema or contract touches, and styling or template splits so peers confirm zero conflicting extractions.
5. **Write split audits and clean up.** Write consensus findings to the requested audit path following repository writing guidelines, remove any temporary scripts or generated scratch files, and stay `waiting` for Stage 5.

### Stage 4: Synthesis or roadmap generation

Use at most 2 fresh `Precision` synthesis agents reading only the Stage 3 `[Agreed]` audit files, cross-split boundary map, and `.agents/AGENTS.md` to write the consolidated roadmap or synthesis document with dependency order, coverage ledger mapping every `[Agreed]` finding, locked contracts, and runnable verification commands per execution unit. Do not invent un-audited filler items or silently alter Stage 3 consensus decisions.

### Stage 5: Final item-by-item verification

Do not let Stage 4 grade its own output alone. Combine 1 fresh `Precision` Final Auditor with the waiting Stage 3 split workers:

- **Stage 3 split workers.** Inspect every roadmap or synthesis item touching their split against live files: exact `file:line` references, symbol names, faithful capture of the Stage 3 consensus fix, and no missed callers.
- **Fresh Final Auditor.** Verify 100% in-scope file coverage, 100% mapping of Stage 3 `[Agreed]` findings, zero un-audited filler items, sound execution-unit dependency order, disjoint files across parallel units, runnable verification commands, and compliance with repository writing guidelines across all generated markdown files.

Any substantiated `[Block]` returns to the Stage 4 author for an in-place fix until all Stage 3 splits and the Final Auditor sign off unanimously.

### Final handoff

Confirm `git status` shows only the requested audit or planning deliverables, leave workers `waiting`, and present a concise summary of generated audits, roadmap structure, Stage 5 sign-off status, and any escalated trade-offs resolved during the run.
