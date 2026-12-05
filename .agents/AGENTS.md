# Guidelines

Coding standards, architecture rules, and agent workflow for QuiviT.

## Code guidelines
- **Self-documenting code.** Write code that reads clearly on its own. Use descriptive names and flat control flow (early returns over multi-layer nesting). Keep comments minimal and concise. Reserve them for *why*, non-obvious constraints, and maintained module invariants. A short local heading is fine when a file needs to explain an ownership, lifecycle, or persistence rule. Do not add commentary that merely narrates the code.
- **Measure twice, cut once.** Read the surrounding code, verify assumptions, and trace downstream impact before editing so changes land cleanly on the first pass. Prefer small, deliberate changes over broad refactors.
- **Reuse existing helpers.** Before writing new logic, search the codebase for an existing helper that already does the job. Prefer intuitive shared helpers over inlining repeated lines of code for identical operations. If a change duplicates logic across callsites, extract it into a shared helper instead.
- **Work in logical slices.** Prioritize small, precise code changes rather than big blocks to prevent tooling and scope failures, especially during large refactors. Be surgical!
- **YAGNI.** Do not add abstractions, features, or complexity without a clear need.

### Performance first
Avoid dynamic evaluations and allocations in hot paths. Cache aggressively. The items below are illustrative examples, not an exhaustive list. Apply what fits the task and carry the same discipline to other hot paths.

1. **Hot path optimization.** Pre-parse config values into `O(1)` lookup structures (e.g., JS `Set` or `Map`) on configuration load instead of dynamically mapping strings inside `requestAnimationFrame`, `mousemove`, or `scroll` handlers.
2. **Blocking worker concurrency.** Offload heavy CPU-bound tasks (such as archive decompression) to non-blocking background worker threads (`spawn_blocking` or `std::thread`), leaving the primary Tauri IPC and JS UI threads free for layout and rendering.
3. **Header-only reads and bounded I/O caching.** Use header-only file reads and bounded in-memory LRU caches for fast virtual archive directory traversal.
4. **DOM and asset virtualization.** Recycle a bounded row pool on scroll for list views, and decode uncached or heavy thumbnails incrementally in scroll order rather than blocking navigation.
5. **Explicit named cache limits.** Define cache capacities, buffer limits, and memory thresholds as named constants at module scope. Size each cache from the max item count times the worst-case uncompressed byte size.

## Agent behavior
- Read every rule and referenced skill(s) before proceeding with the session, then confirm adherence.
- Run e2e through `npm run e2e -- --spec <file>`. Re-run via `--agent` to de-elevate, which includes process cleanup and log capture, only if it reports an elevated shell.
- Apply `.agents/skills/unslop/SKILL.md` to all writing: docs, prompts, comments, and user-facing copy.
- For documentation edits, write current state only: no change history, migration logs, or "we now..." commentary. Replace stale lines instead of appending clarifications. Trim, split, merge, or reshape sections when text grows dense.
- For changes touching shared code, configs, or interfaces, read `.agents/skills/blast-radius/SKILL.md` to trace downstream consumers and prove safety with code.
- Verify using `.agents/skills/verify-implementation/SKILL.md` when finishing a slice or when asked to "verify".
- Validate using `.agents/skills/validate-changes/SKILL.md` when explicitly asked to "validate" code. Do not confuse "verify" (tests and docs) with "validate" (architecture review).

### Guardrails
- **No automated git commits.** Never execute git commit commands or automate commits unless explicitly instructed. The user handles all commits manually or through the commit pipeline.
- **Downstream safety.** When modifying shared code, schemas, configs, or interfaces, trace downstream callers and verify they still work with real checks (typechecks, targeted tests, or runtime runs) rather than speculation.
- **Keep modules decoupled.** Structure code around clean boundaries and extract a focused module when a file outgrows one responsibility rather than letting monoliths accumulate. Avoid unrelated file moves or renames outside the task scope.
- **Preserve behavioral contracts.** Refactors must not alter existing UX or functional behavior, return types, or persisted schemas without a clear UX or performance win. When a contract must change, update all callers and stored-data handling together.
- **Targeted testing.** Run only tests and fast type or syntax checks covering the changed surface during iteration, not the full suite. If no test covers the change, skip unrelated suites. Reserve full suite runs for final verification.
- **No new test harnesses during implementation.** Do not create new test suites or harnesses while implementation is in progress. Runtime tests carry higher value because harnesses written against incomplete code are fragile and waste time. Edit existing tests only when a change breaks them. Running existing test suites, typechecks, or ad-hoc runtime checks to debug active work is allowed.
- **No documentation editing during implementation.** Never edit architecture tracking or user-facing feature docs while code changes are in progress. Updating files governed by `.agents/skills/update-architecture-state/SKILL.md` or `.agents/skills/update-readme-features/SKILL.md` mid-implementation leads to speculative feature dumps and stale docs. Run those skills only when explicitly asked.
- **No premature finalization.** Never declare work done, implemented, or complete until the user explicitly says so. Do not write completion summaries or treat a slice as finished on your own.

## Architecture rules

Order for UI work is structure, then presentation, then behavior. The file-by-file module map lives in `.agents/architecture-state.md`.

### Shared
- **One owner per concern.** Each surface or responsibility has exactly one writer (e.g., a status readout, chrome visibility, a panel, an image pool, theme apply, an action id).
- **Pure modules first.** State machines and domain/services have zero DOM or UI imports. UI modules import them; never the reverse.
- **Communicate across files via state callbacks, not reach-in.** Module A updates shared state (or a dedicated owner API). Module B paints what it owns. A module may mutate its own DOM or view-local state (scroll, drag, hover) without going through the state machine.
- **Persistence tiers and ephemeral previews.** Rust-managed roaming/portable config files are the sole source of truth for durable preferences; `localStorage` holds only pre-paint caches and transient UI state. Live theme or CSS previews must not write to `localStorage` or config until applied.

### HTML-first rendering
- Prefer static markup or HTML `<template>` placeholders over `createElement` / `innerHTML` for stable chrome (menus, rows, badges, probes, placeholders).
- Toggle visibility and state with CSS classes or `data-*` attributes. Do not remove and re-insert nodes to hide them.
- Recycle existing nodes on update rather than wiping and rebuilding containers when slots or a pool exist; dynamically sized pools are fine when count depends on viewport or font size.
- Default update path: `textContent`, `src`, `classList`, `data-*`.

### CSS source of truth
- Shared tokens, resets, and cross-page rules live in `global.css`. Split page CSS into surface-owned sheets when a page covers multiple UI surfaces.
- Design tokens are CSS custom properties on `:root` in `global.css`. Page sheets consume them; they do not redeclare the token set.
- **CSS is the visual source of truth.** JS must not set intrinsic visual values (`width`, `height`, `display`, `cursor`, `opacity`, `color`, `image-rendering`, etc.) via inline `style` or presentational HTML attributes. Allowed JS writes are CSS custom properties on `:root` or a host node, viewport/virtualization `transform` matrices, and `classList`/`data-*` state.
- Scope state classes and custom properties to the narrowest tier: `html`/`body` for window-wide modes (direct rules only, never `body.foo *`), a component host for coordinated child state, or the leaf element.

### JS module ownership
- **Single action registry.** Action ids, labels, defaults, and handlers live in one registry; menus, keybinds, and dispatch derive from it.
- **Decoupled render pipelines.** Filter and scaler definitions register independently; the WebGL runtime executes them generically without hardcoding method names.
- **Thin bootstrap.** Bootstrap stays thin: init and a slim state fan-out only. It does not render another module's surface.
- **Cross-window isolation.** Shared cross-window helpers (e.g., theme, preview, window fit, workspace sync) stay out of the state machine and single-window feature modules; never assume workspace surfaces share one window or JS heap.
- **Keep non-runtime code outside `src/`.** Tests, shims, and diagnostic probes live outside `src/` so Tauri's `frontendDist` never bundles non-production code.

### Rust module ownership
- **Thin crate root.** `lib.rs` owns app bootstrap and wiring only (plugins, IPC registration, startup hooks); domain logic, command handlers, protocol handlers, and tests live in dedicated modules.
- **Facade-first domain modules.** Domain logic lives in dedicated modules behind clean facades; callers use facade methods rather than reaching into internal readers, caches, or parsers.
- **Thin IPC adapters.** `commands/` is the Tauri IPC surface; each file owns one command family and adapts domain and platform modules without absorbing their internals.
- **Shared IPC models.** Define shared IPC contract structs in `models.rs` rather than scattering serialized DTOs across command files.
- **Out-of-line tests without visibility widening.** Rust unit tests live under `src-tauri/src/tests/` via `#[path]`; do not widen item visibility just for tests.
