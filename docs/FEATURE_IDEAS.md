# Feature Ideas

This document records possible future improvements discussed for Terminal. Entries are proposals, not commitments. Existing features are identified separately from proposed work.

## Current capabilities

Terminal already provides GPU rendering, tabs, nested split panes, saved workspace layouts, scrollback search, command palette, live theme selection, URL and file hints, opacity on supported platforms, Unicode grapheme handling, and a bounded subset of Kitty Graphics Protocol. Shell integration currently reports working directories and prompt readiness for supported shells. See the README and compatibility documents for exact platform and protocol scope.

## Implemented first steps

- [Developer HUD](../README.md#developer-hud) shows live rendering and terminal metrics.
- Cursor animation and smooth wheel scrolling are available and off by default.
- Programming ligatures are on by default in compatible fonts.
- Copy Last Output uses shell output markers. Custom WGSL shaders and CRT, scanlines and glow presets are available.
- Previous and next prompt navigation uses OSC 133;A shell markers.
- Extended underline styles (`4:2` double, `4:3` curly/undercurl, `4:4` dotted, `4:5` dashed) and underline colors (`SGR 58`/`59`) are supported.

See [configuration](CONFIG.md) for scope, settings, and shortcuts.

## Proposed backlog

### Everyday interaction

- Consider configurable animation durations, cursor trails, and further blink options.
- Add richer tabs with process icons, per-tab colors, pinned tabs, drag reordering, background activity indicators, and an optional status bar.
- Dim inactive panes.
- Add configurable window padding.
- Add an adaptive theme that follows the system appearance and live theme previews.
- Consider optional background images and visual bell feedback.

### Search and shell integration

- Extend literal scrollback search with regular expressions, case-sensitive and smart-case modes, cross-tab and cross-pane search, scrollbar match markers, and result copying.
- Expand shell integration to track command boundaries, exit status, duration, and searchable command history. Use this to navigate commands, mark failures, and fold or expand command output.
- Add desktop notifications for commands that finish while Terminal is unfocused, with configurable duration thresholds and success/failure distinctions, tab badges, and KDE integration.
- Add fish shell directory and prompt integration.

[Kitty’s shell integration](https://sw.kovidgoyal.net/kitty/shell-integration/) provides prompt navigation and last-command output browsing. [WezTerm](https://wezterm.org/scrollback.html) documents regex and smart-case search modes. [Ghostty](https://ghostty.org/docs/config/reference#notify-on-command-finish) documents notifications for completed commands.

### Visual and rendering ideas

- Add undercurl and further text underline styles.
- Consider optional cursor trails and animated shader effects.
- Extend ligature support and verify shaping, fallback, and cell placement across platforms.
- Add a built-in visual test center for RGB triangle, color wheel, rotating cube, 256-color palette, truecolor gradients, Unicode, emoji, text styles, box drawing, Kitty images, scroll stress, and frame pacing.
- Add a terminal inspector that reports a cell's character, Unicode code point, colors, font, coordinates, width, and attributes.

### Workflow and connections

- Add a Quake-style drop-down terminal with a global shortcut, adjustable height, auto-hide, active-monitor placement, and background session retention.
- Add an SSH connection manager sourced from `~/.ssh/config`, with palette launch, host-specific tab colors, reconnection actions, and clear production connection warnings.
- Add broadcast input for sending the same input to multiple panes, with a conspicuous active state.
- Add IPC and CLI controls for managing a running Terminal instance.
- Add session recording and playback.

### Architecture and reliability

- Explore persistent sessions that keep PTY processes alive after the GUI closes, potentially through a separate terminal daemon and IPC. Define session lifetime and recovery behavior before implementation.
- Add crash recovery for layouts and sessions.
- Explore disk-backed scrollback for lower memory use on large logs.
- Expand ANSI and DEC compatibility based on application evidence.
- Improve accessibility, including screen-reader support.
- Add render diagnostics and visual regression coverage.

## Suggested order

1. Shell integration improvements, including command markers and duration/status.
2. Command completion notifications.
3. Regex and richer scrollback search.
4. Inactive-pane dimming.
5. Tab icons and activity indicators.
6. Undercurl and additional text styles.
7. Quake mode.
8. Extended ligature coverage and cross-platform validation.
9. IPC and CLI control.
10. Persistent sessions and daemon architecture.
11. Animated shader effects.

This ordering is a planning suggestion. It does not establish a release schedule.
