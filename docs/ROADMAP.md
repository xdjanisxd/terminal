# Roadmap

Completion marks require tested acceptance criteria, not code presence alone.

## M0: Repository foundation

- [x] Initialize a valid Cargo workspace
- [x] Create dependency-free structural crates for the documented component boundaries
- [x] Create required product and engineering documentation
- [x] Record accepted initial architectural decisions
- [x] Create agent startup, workflow, task, and handoff files
- [x] Add the MIT license and package metadata
- [x] Retain internal `terminal-*` names without blocking on public branding
- [x] Record Windows, Linux, and macOS x86_64/ARM64 targets and an evidence-based process for deciding OS support floors
- [x] Configure all required Cargo quality gates on native CI runners for all six OS/architecture combinations
- [x] Confirm the first authenticated CI run succeeds on all six configured runners

## M1: Terminal core foundation

- [x] Define bounded cell, attribute, screen-grid, and cursor models as the first independently tested `terminal-core` behavior
- [x] Add terminal-global and input-related modes with explicit typed state transitions
- [x] Introduce a parser-independent `TerminalState` facade for atomic terminal operations
- [x] Integrate incremental `vte` parsing behind project-owned interfaces
- [x] Test printable text, arbitrary input chunking, malformed input, and bounded parser state

## M2: Terminal compatibility

- [x] Implement and test the first typed cursor-movement and erase compatibility slice
- [x] Connect parser dispatch for the existing insert/replace, auto-wrap, and cursor-visibility modes
- [x] Add terminal-owned horizontal tab stops with HT, HTS, TBC, resize, and reset semantics
- [x] Add project-owned current rendition with basic style and 16-color SGR parsing
- [x] Add bounded semicolon-form SGR indexed foreground/background colors with grouped malformed-payload handling
- [x] Add bounded full-screen SU/SD with cursor, rendition, attribute, and delayed-wrap preservation
- [x] Add full-screen IND/RI/NEL through `TerminalState` with bounded edge scrolling and delayed-wrap cancellation
- [x] Add typed bounded vertical scrolling margins and DECSTBM parser/state semantics with full-screen reset/resize behavior
- [x] Make IND and RI region-aware through a bounded inclusive grid region-scroll primitive
- [x] Make explicit SU and SD use the active vertical scrolling margins through the bounded inclusive grid region-scroll primitive
- [x] Make NEL compose region-aware index semantics with carriage return while preserving full-screen compatibility
- [x] Add bounded primary DA1 query/reply semantics through `TerminalState` without PTY integration
- [x] Implement and test remaining commonly used scroll, SGR, mode, and reply behavior
  - [x] Add ANSI cursor-position DSR (`CSI 6 n`) and bounded absolute CPR replies through `TerminalState`
  - [x] Add ANSI DSR terminal-status query (`CSI 5 n`) and bounded `CSI 0 n` reply
  - [x] Add semicolon-form truecolor foreground/background SGR through the existing project-owned rendition model
  - [x] Add DECCKM parser dispatch to the existing typed application/normal cursor-key mode
  - [x] Add bounded IL/DL line insertion/deletion within the cursor-to-bottom portion of the active scrolling region
  - [x] Add bounded ICH cell insertion on the current row through project-owned grid/state operations
  - [x] Add bounded DCH cell deletion on the current row through project-owned grid/state operations
  - [x] Add bounded ECH current-row cell erasure without shifting neighboring cells
  - [x] Add bounded CNL/CPL cursor-next/previous-line movement with column reset and no scrolling
  - [x] Add typed SGR faint intensity with ordered `1`/`2`/`22` semantics through the existing rendition model
  - [x] Add conservative fixed DA2 secondary-device-attributes replies through the existing bounded reply FIFO
  - [x] Render italic and faint visibly, with style-separated bitmap caches and unchanged cell advances
  - [x] Support atomic colon RGB/indexed colors, conceal, strike-through, extended underline styles (`4:0`–`4:5`, including undercurl), and underline colors (`SGR 58`/`59`)
  - [x] Implement DECOM addressing, homing, margin-relative CPR, and origin-aware saved cursor restoration
  - [x] Route DECSC/DECRC, RIS, and non-erasing DECSTR through core-owned semantic operations
  - [x] Fix malformed split UTF-8 output loss and canceled/truncated OSC side effects; verify reset boundaries and bounded recovery with focused regressions, compatibility fixtures, and Linux lifecycle/editor checks (see [evidence and manual acceptance](TERMINAL_RESET_RECOVERY.md)). Windows and physical-key/visual reset acceptance remain pending.
  - [x] Add G0/G1 DEC Special Graphics with SI/SO and saved/reset character-set state, Primary ED3 history erasure preserving live state/selection, and VT/FF line-feed aliases; validate split/malformed input, allocations, workspace checks, Linux terminfo/editor/Kitty probes and release parser benchmarks (see [v2 evidence and acceptance](TERMINAL_COMPATIBILITY_V2.md)). Windows and visual/physical-key acceptance remain pending.
  - [ ] Blink, DECSCA/selective erase, horizontal margins, and further CSI/DEC coverage (see [scope and evidence](TERMINAL_COMPATIBILITY.md))
- [x] Implement Unicode combining and wide-cell invariants
  - [x] Add typed wide-cell lead/continuation representation and bounded grid/write invariants
  - [x] Add width-zero combining-mark attachment to narrow and wide base cells without cursor advancement
  - [x] Add bounded extended grapheme clusters, variation selectors, modifiers, flags and ZWJ sequences with whole-cluster font fallback, width updates, selection/copy and reflow. See [capabilities, measurements and acceptance](UNICODE_GRAPHEME_SUPPORT.md); native Linux/Windows manual acceptance remains pending.
- [x] Implement primary/alternate screens, resize behavior, and bounded scrollback
  - [x] Add project-owned primary/alternate screen buffers with atomic TerminalState switching and independent screen-local state
  - [x] Add DEC `?47` parser dispatch for non-clearing primary/alternate screen switching
  - [x] Add DEC `?1047` alternate-screen entry/exit with explicit alternate clear/reset semantics and no saved cursor
  - [x] Add project-owned per-screen saved-cursor state with explicit `TerminalState` save/restore semantics
  - [x] Add DEC `?1049` alternate-screen save/reset/switch/restore semantics through project-owned saved-cursor state
  - [x] Add bounded Primary-screen scrollback capture for full-screen upward scrolling with deterministic eviction
  - [x] Audit and test resize coherence across both screens, saved cursor slots, tabs, margins, and mixed-width Primary history
  - [x] Add [Primary scrollback reflow](SCROLLBACK_REFLOW.md), preserving hard breaks, Unicode cell payloads, insertion/saved cursors, selection and viewport anchors, with bounded streaming history, regression tests and resize benchmarks; native Linux/Windows visual acceptance remains pending.
- [x] Validate against representative modern shells and TUIs
  - Deterministic `terminal-core` fixtures cover shell prompt redraw, full-screen editor alternate-screen behavior, and multiplexer-style region/mode/reply traffic without external runtime dependencies.

## M3: PTY and session lifecycle

- [x] Define the project-owned PTY contract
- [x] Integrate `portable-pty` for Windows, Linux, and macOS
  - Native GitHub Actions run 35320057146 for commit `8d8e32668fe6ee41770514e5b64871d520a04bc5` passed the adapter smoke test on Linux x86_64/ARM64, macOS x86_64/ARM64, and Windows x86_64/ARM64.
- [x] Add deterministic lifecycle, resize, EOF, exit, and termination tests
  - Native GitHub Actions run 35329910411 for commit `c848fac066693eee537e6986265b5c873256f8d6` passed the lifecycle suite on Linux x86_64/ARM64, macOS x86_64/ARM64, and Windows x86_64/ARM64.
- [x] Connect PTY workers through bounded event-driven communication
  - Native GitHub Actions run 35593337297 for commit `c1e65824c14f970f192745493ff68a9104954b0e` passed the worker slice on Linux x86_64/ARM64, macOS x86_64/ARM64, and Windows x86_64/ARM64.
- [x] Terminate consumed sessions on worker reader-acquisition failure and prevent shutdown CPU spinning while waiting for reader completion.
  - Focused regressions and native Linux lifecycle/close checks passed; native Windows/macOS follow-up remains. See [startup/shutdown reliability](STARTUP_SHUTDOWN_RELIABILITY.md).
- [x] Add the documented portable-session Drop safety net for direct adapter owners, terminating and reaping live children.
  - A 40-session native Linux probe left 40 children before and zero after; regression and lifecycle checks passed. [Resource cleanup audit](RESOURCE_CLEANUP_MEMORY_SAFETY.md) records measurements and Windows/macOS acceptance limits. The [GPU crash follow-up](GPU_CONCURRENT_VALIDATION.md) isolates an older Vulkan-loader concurrency failure; Linux GPU tests now serialize their complete lifetimes while raw concurrency remains an upstream/environment limitation.
- [x] Cancel blocked Unix PTY I/O before worker shutdown and join.
  - Deterministic regressions, Linux child/thread/FD cleanup, and before/after shutdown measurements passed. See [blocked PTY shutdown](BLOCKED_PTY_SHUTDOWN.md). Windows cancellation remains open; macOS execution is unverified.

## M4: Window and renderer

- [x] Make Linux native GPU validation reliable on affected Vulkan loaders with test-only isolation.
  - Unchanged concurrent tests crashed 3/3 times on loader 1.4.309 and passed 3/3 on isolated 1.4.345. Guarded native tests passed repeated serial/concurrent-harness runs, all eight GPU entry points passed with Khronos validation, and native Wayland/release presentation passed. No production overhead or dependency changes; see [GPU validation evidence and remaining limits](GPU_CONCURRENT_VALIDATION.md).
- [x] Create the `winit` application shell and `wgpu` surface lifecycle
  - Native GitHub Actions run 35596742589 for commit `b3e06bb98414e2992da37f3c004ca7c1ecc943c9` passed on Linux x86_64/ARM64, macOS x86_64/ARM64, and Windows x86_64/ARM64.
- [x] Implement font discovery, shaping/rasterization, fallback, and bounded glyph caching
  - Completed sub-slices: renderer-owned system discovery/loading, initial monospace-face selection, selected-face shaping, CPU alpha-mask rasterization, deterministic fallback selection, and bounded LRU glyph caching. The later rendering slice supplies bounded GPU atlas upload.
- [x] Render terminal backgrounds, glyphs, decorations, and cursor
  - `terminal-renderer` converts resolved terminal state into renderer-owned backgrounds, glyph alpha-mask quads, underlines, and cursor primitives, using a bounded GPU atlas and existing font fallback/cache pipeline. Windows visual smoke validation confirmed normal/wide/combining glyphs, non-default backgrounds, underlines, cursor, resize, and minimize/restore without corruption. Native GitHub Actions run 35699195505 passed the six-runner baseline; focused validation covers the subsequent wide-cell cursor-advance regression fix.
- [x] Add damage-driven redraw and DPI/resize handling
  - `terminal-app` coalesces invalidation and synchronizes the terminal grid to DPI-aware drawable size. Restore, fullscreen, and surface-recovery paths use one event-driven successor frame after the initial successful recovery present; diagnostics and Windows manual acceptance verify the recovery remains finite.
- [x] Add bounded scrollback viewport navigation
  - `terminal-core` owns the Primary-only history/viewport projection and bounds.
  - App-local PageUp/PageDown navigation never writes navigation keys to the PTY.
  - The renderer projects the selected viewport and hides the live cursor while scrolled back.
- [x] Add Primary-history mouse-wheel navigation and a visual scrollbar
  - The app converts line/pixel wheel motion to bounded row movement through the core viewport API; the renderer derives track/thumb geometry from history length, visible rows, and viewport offset.
  - Alternate screen has neither scrollback navigation nor scrollbar; thumb dragging, mouse reporting, selection, clipboard, config, and keybindings remain out of scope.

## Early integration checkpoint

Run this checkpoint after the basic PTY, parser/`TerminalState`, window, primitive renderer, and keyboard path exist. It proves only the minimum end-to-end shell path:

```text
PTY -> parser -> TerminalState -> primitive renderer
keyboard -> PTY
```

- [x] Open a basic local shell
- [x] Display shell text through the complete output path
- [x] Send keyboard input to the shell
- [x] Execute simple commands and render their output
- [x] Keep later terminal compatibility, workspace, configuration, and UI features out of this checkpoint

Completed on `feat/integration-basic-shell`: Windows manual acceptance covered
PowerShell, basic shell input/output, `echo`/`dir`, and structurally usable
Vim/Neovim rendering. Live resize is acceptable for this checkpoint, but
trails the pointer and temporarily scales text during a drag; retain that as
later performance/polish work.

## M5: Input and configuration

- [x] Add the first mode-aware input slice: cursor keys, focus, bracketed-paste encoding, and terminal mouse reporting (paste source remains for the clipboard task)
- [x] Add viewport selection, Windows clipboard copy/paste, and bounded OSC 52 write policy (denied by default)
- [x] Add visible HTTP/HTTPS URL Hint Mode (Ctrl+Shift+U), deterministic prefix-free A S D F J K L hints, and Ctrl+Click opening; see [verification](URL_HINT_MODE.md)
- [x] Add OSC 8 clickable targets with terminal-owned cell metadata, viewport hit testing, explicit Ctrl+Shift+click activation, and an HTTP(S) allowlist
- [x] Add typed TOML config, validation, themes, keybindings, and partial hot reload
  - Reload treats only a missing file as a request for defaults; other read, parse, or validation errors retain the last valid config. Regression coverage checks complete config preservation, valid updates, and deletion recovery.
- [x] Route keybindings and a basic command palette through centralized commands
- [x] Implement Kitty keyboard protocol negotiation, queries, progressive enhancement, event reporting, and per-screen bounded request stacks; preserve legacy encoding and app-owned shortcuts. See [protocol behavior and pending Linux/Windows manual acceptance](KEYBOARD_PROTOCOL.md).

## M6: Workspaces and release readiness

- [x] Add tabs, panes, layout, and reproducible workspace definitions
  - [x] First structural slice: typed tab/pane/session ownership, recursive split layout, focus and lifecycle commands, startup TOML reproduction, and single-terminal default
  - [x] Show split panes simultaneously with layout geometry and pane focus UI
- [x] Add project roots, startup commands, expanded command palette features, and basic CLI control
- [x] Establish compatibility, fuzzing, and performance baselines
  - Representative shell/TUI fixtures, deterministic CI input tests, isolated libFuzzer targets, and fixed-workload parser/state/projection benchmarks are documented in `docs/BASELINES.md`. Linux campaigns ran both targets for 60 seconds; corpus and findings are recorded there.
- [x] Dedicated input and frame-pacing performance task: investigate delayed typing/input, janky Backspace/delete, non-smooth PageUp/PageDown, live resize trailing the pointer (including temporary text scaling), and overall UI/frame pacing relative to mature terminals such as Alacritty
- [x] Add an in-terminal search UI for Primary-screen scrollback, with next/previous match navigation bounded to terminal-owned history and the visible viewport.
  - Ctrl+F opens app-owned literal search; Enter/Shift+Enter navigate bounded matches, and Escape closes it. The renderer highlights the active match without changing terminal cells or searching Alternate-screen content.
- [x] Add directional pane focus commands (left, right, above, below) that follow pane layout geometry rather than pane creation order.
- [x] Add directional keyboard shortcuts to grow or shrink the active pane while preserving valid, bounded geometry in the existing split layout.
- [x] Add configurable shortcuts to increase, decrease, and reset terminal font size through the existing DPI, grid, renderer, and PTY resize behavior. Ctrl+= / Ctrl++ increase, Ctrl+- decreases, and Ctrl+0 resets to the configured base size. Runtime changes are bounded and do not write config; font config edits still require restart.
- [x] Allow custom tab titles, keeping user-assigned titles distinct from automatically derived terminal or shell titles if those are supported later.
  - Completed: the Rename Tab command palette action edits the active tab title; custom titles remain separate from configured or generated base titles.
- [x] Add pane zoom so the focused pane temporarily fills the workspace; toggling zoom off restores the prior split layout and preserves all panes and sessions.
- [ ] Package and validate supported Windows, Linux, and macOS releases
  - Portable archives, additive Windows x86_64/ARM64 MSI installers, and the six-target native GitHub Actions matrix are configured. Local Windows x86_64 archive smoke and MSI metadata/payload checks pass; complete this item after the first successful six-target CI/release run, hosted installer smoke tests, and interactive platform acceptance.

## M7: Usability, shell integration, and workspace workflows

- [x] Add a keyboard-driven tab picker.
  - Open the picker with Ctrl+Shift+Space.
  - Show explicit tab renames exactly; otherwise use the active pane's last two CWD segments and readable application name, falling back to `Terminal N`.
  - Support j/k and Up/Down navigation, Enter to switch, and Escape to cancel.
  - Allow typing to filter/search the open-tab list.
  - Keep picker input app-owned so navigation/search keystrokes do not reach the PTY.
- [x] Add shell title and working-directory integration.
  - Track OSC 0/2 titles per pane and show the active pane's title unless the tab has an explicit user rename.
  - Track each pane's latest validated OSC 7 `file://` URI independently, including background panes.
  - Local PowerShell prompts report the current filesystem directory through OSC 7 without profile edits or polling; Saved Workspace snapshots use the reported pane CWD.
- [x] Inherit the active pane's local CWD for new tabs and splits.
  - Reuse OSC 7 state and validate only when creating sessions; preserve explicit root precedence and startup behavior.
  - Reject remote authorities, UNC/device paths, and invalid or missing inherited directories. See [implementation and acceptance checks](CWD_INHERITANCE.md) for platform limits and verification status.
- [x] Improve scrollback search.
  - Literal search is case-insensitive by default, with wrap-around next/previous navigation and an active/total match count.
  - Highlight full matched spans and all visible matches, with the active match styled distinctly.
  - Regex search remains out of scope.
- [x] Improve mouse selection behavior.
  - Double-click selects words, triple-click selects lines, Shift+click extends selection, and edge dragging scrolls the viewport.
  - Selection remains terminal-owned across live content and Primary scrollback, including wide and combining cells.
- [x] Add tab activity indicators.
  - Indicate when an unfocused tab receives new terminal output in the tab picker.
  - Clear the indicator when the user focuses the tab.
  - Animate the indicator at low frequency only while the picker is open.
  - Leave richer bell/process-state indicators as possible follow-up work.
- [x] Polish the scrollback scrollbar.
  - Improve hover/visibility behavior and dragging.
  - Consider track interaction and search-match markers where they fit cleanly.
- [x] Improve theme ergonomics.
  - Add optional semantic UI colors and focused search/scrollbar overrides under the existing `[theme]` table, with independent fallbacks.
  - Apply them to app-owned overlays, activity, search, scrollbars, and pane focus borders while preserving existing terminal theme behavior.
  - Keep named presets and advanced visual effects outside this scope.
- [x] Add reusable custom workspace creation and launching.
  - Allow users to build a workspace interactively from tabs/panes and save it under a custom name.
  - Persist the recursive pane layout, pane sizes, tab titles, per-pane working directories, and declarative startup behavior.
  - Do not restore scrollback, shell history, process state, or prior terminal output; each restored pane must start as a fresh session.
  - Preserve local-shell panes and existing direct-command session definitions; do not infer manually launched shell commands.
  - For example, one pane can open a shell in the backend directory, another can open a shell in the frontend directory, and an existing direct-command pane can start `nvim` in the backend directory.
  - Add a searchable workspace picker opened by a shortcut or command palette action.
  - Selecting a saved workspace should recreate its layout and start fresh pane sessions from the saved definitions.
  - Do not attempt to infer or restore arbitrary command history or previously running processes.
  - [x] Add explicit per-pane local-shell startup commands through palette Set/Clear actions. Save them in `workspaces.toml` as user-defined template metadata, and run them through the fresh shell after its prompt-ready signal; never detect running processes.
