# Configuration

The app reads `config.toml` at startup. It does not create the file; when it is
missing, built-in defaults provide one local-shell tab, default bindings, a
default font and theme, and no project palette entries. The complete annotated
[example](../config.example.toml) reproduces those defaults.

## Location and loading

| Platform | Default path |
| --- | --- |
| Windows | `%APPDATA%\terminal\config.toml` |
| Linux and macOS | `$XDG_CONFIG_HOME/terminal/config.toml` when set; otherwise `$HOME/.config/terminal/config.toml` |

`TERMINAL_CONFIG` overrides the full file path. Relative project paths in
the file resolve against the directory containing that file. The same rules
apply to a file loaded with `--workspace`. See [CLI options](#cli-options).
If neither platform base-directory environment variable is available, the
app uses `./terminal` as its storage directory.

TOML is parsed into a typed schema. Unknown fields, malformed TOML, invalid
colors, unsupported or duplicate key chords, unknown commands, invalid font
values, and invalid workspace definitions reject the whole file. Errors name
the file and relevant source location or field. On a reload error the app
reports the error to stderr and retains the last valid configuration. A
file that is absent restores defaults for live-reloaded settings; other read
errors, including permission or I/O failures, retain the last valid configuration.

The app reloads valid changes to Linux window opacity, theme, bindings, project palette entries, and shell selection
while running. Font family, size, bold intensity and startup workspace definitions are applied
when the app starts; restart after editing those. Runtime font shortcuts change
the current size without editing the file, and reset returns to the configured
startup size. Existing running panes are not rebuilt when the file changes.

## Copy Last Output

Choose **Copy Last Output** from the command palette or use `Ctrl+Shift+Y`
in the primary screen. If your configuration replaces the default shortcuts,
add this entry to the bindings list.

```toml
[[bindings]]
key = "Ctrl+Shift+Y"
command = "copy_last_output"
```

Start a new integrated Linux Bash (4.4 or newer) or Zsh session. Try
`printf 'first\nsecond\n'`, wait for the next prompt and copy. The clipboard
should contain the two lines without the command or prompt. Other shells can
supply OSC 133;C before output and OSC 133;D after it. OSC 133;A alone only
marks prompt readiness.

Each pane captures plain text from primary-screen cells. Soft wraps are joined,
line padding and one final newline are removed. The result reflects terminal
rendering, so progress bars, cursor rewrites and full-screen programs may not
yield a transcript. Output that exceeds 256 KiB or loses its start from
scrollback during capture is unavailable. Empty or unavailable output leaves
the clipboard unchanged. Shell markers alone never write to the clipboard.

### Copying output over SSH

Connect with your usual `ssh` command, run a command and wait for the prompt
to return. Press `Ctrl+Shift+Y` before typing the next command. Terminal sends
no setup commands and requires no changes on the server.

OSC 133 command markers take priority. For shells without markers, including
remote Bash and Zsh, Terminal checks for bracketed paste mode switching off
and back on around a command and the same visible single-line prompt returning.
This is a heuristic. It also works in unintegrated local shells. Changing
prompts, multiline commands, interactive input, alternate screens and
multiplexers that filter these sequences can prevent detection. If the
boundaries cannot be confirmed, Terminal leaves the clipboard unchanged.

## Custom shaders

Open the palette with `Ctrl+Shift+P` and search for **Shader**. Choose **CRT**,
**Scanlines**, **Glow** or **Off** for the current session. To persist an effect,
set one option under the existing `[window]` section. Omitting the field turns
the effect off by default.

```toml
[window]
custom_shader = "crt" # or "scanlines", "glow", or a file such as "effects/tint.wgsl"
```

A file path resolves relative to the configuration file. Use trusted UTF-8 WGSL
files up to 256 KiB. Save the configuration again after editing the shader to
reload it. File and GPU validation errors go to stderr and leave the last
working effect in place. A custom shader runs on the GPU for each rendered
frame, including tabs and overlays. It adds no idle animation loop.

Example `effects/tint.wgsl`:

```wgsl
fn effect(rgb: vec3<f32>, pixel: vec2<f32>, size: vec2<f32>) -> vec3<f32> {
    let light = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
    return light * vec3(0.55, 1.0, 0.70);
}
```

`pixel` is the physical pixel center from the top left and `size` is the
frame size in pixels. `rgb` is unpremultiplied RGB in the render target's
sampling space (linear for sRGB targets). Use `sample_rgb(pixel + offset)`
for neighboring pixels with edge clamping. The compositor clamps the result
to 0–1 and retains window alpha. See the [bundled effects](../shaders/).

## Motion

Set `smooth_scrolling = true` in `[window]` to ease local wheel scrolling over
115 ms. Mouse-reporting programs and alternate-screen applications retain their
normal input. Selections and overlays use the exact viewport immediately.
Set `animation = true` in `[cursor]` to ease cursor movement over 75 ms.
Both are off by default and reload while running.

## Cursor

```toml
[cursor]
shape = "beam" # block, beam, or underline
blinking = true
```

The section is optional. Defaults are `shape = "block"` and `blinking = false`,
which preserve the existing steady block cursor. Valid changes apply to running
panes; an application-requested style remains active until that application
resets terminal modes or exits. DECSCUSR (`CSI Ps SP q`) supports `0`/`1` for
blinking block, `2` for steady block, `3`/`4` for blinking/steady underline,
and `5`/`6` for blinking/steady beam. An application request takes precedence
over `[cursor]`; DECSTR (`CSI ! p`) and RIS (`ESC c`) restore configured defaults.
Cursor visibility (`DECTCEM`) remains independent. Blink transitions request
frames only for the focused, visible cursor, and the event loop sleeps between
those deadlines.

## Window opacity and blur

```toml
[window]
opacity = 0.85
transparent_background_colors = true
blur = true
confirm_close = true
```

The section and fields are optional; opacity defaults to `1.0` (fully opaque). Values
must be finite numbers in `0.0..=1.0`; out-of-range values, NaN, infinity, invalid
types, and unknown fields reject the configuration. Invalid reloads retain the
last valid configuration.

`confirm_close` accepts a boolean and defaults to `true`. When the window
contains more than one pane or tab, closing it asks for confirmation. Set it to
`false` to close immediately.

On Linux, valid changes reload while running. `transparent_background_colors`
accepts a boolean and defaults to `true`. This applies opacity to the default
background and to explicit ANSI/RGB and inverse-video backgrounds. With
`false`, opacity applies only to the default background. Painted cells and
cells erased with an explicit color remain opaque, even if that color
matches the theme background. Inverse video uses the effective foreground
color as an opaque background in this mode.

Theme RGB values, foreground glyphs and underlines, cursor, selection, search
highlights, and UI retain their existing rendering. At opacity `0.0`, the
backgrounds affected by opacity disappear while foreground and UI remain
visible. Windows and macOS accept these settings and render opaque windows.

Transparency requires compositor support and a wgpu surface advertising
`PreMultiplied` alpha. Other alpha modes currently fall back to opaque rendering
with a stderr diagnostic; the configured value remains intact. Linux windows
request an alpha-capable native surface at creation to support live reload on
X11. Custom title bars are not implemented. See
[the Linux opacity report](LINUX_WINDOW_OPACITY.md) for verified backends and limits.

`blur` accepts a boolean and defaults to `false`. On KDE Wayland, `true` requests
compositor-managed blur behind the transparent client area. Text, cursor,
selection, and UI keep their existing rendering. Blur and opacity changes reload
while running, including enabling and disabling blur. At opacity `1.0`, the
opaque background hides the effect. Invalid reloads retain both previous values.

Blur requires `ext-background-effect-v1` (Plasma 6.7+) or the legacy KDE blur
protocol and an enabled blur effect;
the request does not guarantee a visible effect. Unsupported compositors retain
opacity-only rendering. X11, Windows, and macOS accept the setting without
applying blur. No system compositor settings are changed. See
[the current KDE Wayland blur report](KDE_WAYLAND_BLUR_FIX.md) for integration and limits.

## Terminal

`[terminal]` controls whether a newly created pane or tab starts in the focused
pane's locally reported working directory (OSC 7). The default is `true`.
Set `inherit_cwd = false` to disable active-pane CWD inheritance. With no
explicit workspace, tab, pane, or project root, normal Windows local shells use
the launching user's profile directory; Linux and macOS use the Terminal
process working directory. Direct `-e`/`--execute` commands keep the caller's
working directory. This setting applies on reload and prevents live pane
directories from being added as roots when saving a workspace.

```toml
[terminal]
inherit_cwd = false
```

Alternate scroll mode (DEC private mode 1007) starts disabled. When a program
enables it, vertical wheel motion on the alternate screen sends Up and Down
cursor keys. Mouse reporting takes precedence.

## Shell

The entire `[shell]` section is optional. When absent, Terminal keeps its existing
platform selection: Windows searches PATH for `pwsh.exe`, then uses Windows
PowerShell from `SystemRoot` or PATH, then `COMSPEC`/the system `cmd.exe`, finally
`cmd.exe`. Linux and macOS use `$SHELL` when set, otherwise `/bin/sh`, without
adding arguments. Terminal does not change the account's default shell.

| Field | Value | Default |
| --- | --- | --- |
| `program` | Nonempty executable name or path; required when `[shell]` exists | No override |
| `args` | Array of separate argument strings | `[]` |

Choose **one** of these examples:

```toml
[shell]
program = "pwsh"
args = ["-NoLogo"]
```

```toml
[shell]
program = "cmd.exe"
```

```toml
[shell]
program = "C:\\Program Files\\PowerShell\\7\\pwsh.exe"
args = ["-NoLogo"]
```

```toml
[shell]
program = "/usr/bin/zsh"
```

Executable names such as `bash`, `zsh`, or `fish` use the PTY backend's platform
PATH lookup (including PATHEXT on Windows). Absolute paths launch that executable.
Paths are not rebased against the config directory; there is no tilde or
environment-variable expansion. In TOML double-quoted strings, escape each
Windows backslash as `\\`; single-quoted literal strings allow unescaped paths,
for example `program = 'C:\Program Files\PowerShell\7\pwsh.exe'`.

Arguments are passed separately and retain spaces and quoting characters as
literal data. Terminal does not split a command string or insert `cmd /C`,
`sh -c`, or another wrapper. The process inherits Terminal's environment and
the pane's existing working-directory rules. A failed explicit launch reports
the configured program in the app notice and stderr; it never retries a default
shell. Invalid types, missing/blank `program`, NUL characters, and unknown shell
fields reject the config.

Optional `shell.env` supplies child-only environment overrides, for example
`env = { TERM = "vt100", EDITOR = "vim" }` inside `[shell]`. Names must be
nonempty and contain neither `=` nor NUL; values must not contain NUL. These
overrides affect future local-shell sessions and never change Terminal's or
the system's environment. Direct command sessions use their own arguments and
do not inherit `[shell]` overrides.

On Linux and macOS, PTY children default to `TERM=xterm-256color` when inherited
TERM is absent, empty, or `dumb`. Other inherited values are preserved.
`shell.env.TERM` (including an intentional `dumb` or empty value) takes
precedence. Shell startup files and explicit command wrappers can still change
TERM afterwards. Windows TERM initialization is unchanged.

For interactive PowerShell, Terminal appends its existing `-NoExit -Command`
prompt hook after configured options. This preserves profiles and emits OSC 7
working-directory reports and OSC 133 prompt readiness. Recognition uses only
the executable basename: `pwsh` or `powershell` on Unix; those names with optional
`.exe`, case-insensitively, on Windows. Other shells receive exactly `args`, with
no PowerShell script. Explicit PowerShell command/file modes (including option
abbreviations, encoded commands, or a positional `.ps1` script) retain their
arguments without the interactive hook. Renamed executables and wrappers are
not detected. Unix default argument selection and integration behavior stay
the same, even for `$SHELL` pointing to PowerShell; the child TERM policy above
applies independently.

On Windows, interactive `cmd`/`cmd.exe` local shells receive an OSC 133 prompt
readiness marker through `PROMPT`. The existing visible prompt is retained
(default `$P$G`), and configured arguments remain exact, including `/k`
initialization. Explicit `/c` launches and direct command sessions receive no
hook. AutoRun scripts, `/k` commands, or prompt extensions that replace `PROMPT`
must retain the marker for Saved Workspace startup commands to dispatch. This
hook does not add OSC 7 CWD reporting to cmd.

Shell edits apply to future local-shell tabs, splits, and reopened Saved
Workspaces. Running processes stay as they are. Saved Workspace files continue
to store `local_shell` or a direct command with its own executable and arguments;
they do not capture the global shell override. Direct command sessions ignore
`[shell]`. Startup commands rely on OSC 133 prompt readiness; Terminal supplies
hooks for interactive PowerShell and Windows cmd local shells. Other shells
need their own readiness integration. Per-pane
selection, presets, WSL management, and automatic login-shell flags are not
provided; any desired flags or launcher arguments must be explicit.

## Font

`[font]` has four optional fields:

| Field | Value | Default |
| --- | --- | --- |
| `family` | Name of an installed monospace font | Platform-selected monospace font |
| `size` | Integer logical pixels from 1 through 256 | `16` |
| `ligatures` | Shape adjacent programming operators together | `true` |
| `bold_intensity` | Finite number from `0.75` through `1.25` | `1.0` |

The renderer scales the size for display DPI. A missing or proportional family
can prevent renderer initialization. The font shortcuts adjust size during the
current run. Only `ligatures` reloads while running. Use a font with programming
ligatures such as JetBrains Mono. Runs of up to eight adjacent ASCII operators
with matching styling can form glyphs such as `=>`, `!=` and `->`. Selection,
copying and cursor addressing continue to use the original cells.

SGR italic uses the family's native Italic or Oblique face when that face
covers the text. SGR bold italic looks for the corresponding heavier face and
applies `bold_intensity` to its weight. If a suitable face is unavailable,
Terminal slants the upright glyph. All styles use the regular face's cell
size and baseline.

`bold_intensity` controls actual font weight for SGR 1 text. Omission or `1.0`
keeps the existing native Bold selection and rasterization exactly. Other values
multiply the selected native Bold face's OpenType weight (usually 700). A usable
variable `wght` axis receives that target, clamped to its supported range, in
both shaping and rasterization. Without a native Bold companion, a usable
variable face uses 700 as the reference for nondefault intensity; `1.0` still
preserves the existing missing-Bold fallback. Consequently this case need not
have a continuous transition through `1.0`.

Static families use the nearest installed compatible Semibold-or-heavier face
(weight 600 or above), matching family, style, and stretch. Equal-distance ties
favor the weight closest to the original Bold, then stable face identity.
For example, a family with weights 600/700/800 typically selects Semibold at
`0.75`, Bold at `1.0`, and ExtraBold at `1.25`. Static adjustment is discrete;
several values may select the same face. If the chosen face lacks a character,
the usual native Bold companion or regular fallback retains Unicode coverage.

Fonts without a usable weight axis or another compatible weight keep their
existing native Bold or restrained synthesis. A nondefault request that cannot
select a closer static weight emits a diagnostic once per resolved regular face
per renderer. Intensity never increases synthesis, dilates outlines, or changes
bitmap alpha. It does not change regular text, ANSI colors, the regular-face
cell grid, or its baseline. Individual fonts can have weight-dependent advances
or overhangs, so supported weights do not guarantee identical glyph placement
or visible thickness across different families. Weight-axis adjustment uses
the existing default values of other axes; custom/named variation instances
are not configurable.

## Theme

All `[theme]` fields are optional. Colors are six-digit `#RRGGBB` strings.
Set `preset` to a built-in theme identifier. Explicit color fields are applied
on top of that preset, including individual entries in the 16-color ANSI
palette. With no preset, the existing default colors are used. The Command
Palette includes `Theme: ...` entries for switching the running theme; this
choice lasts until the configuration is reloaded or the application restarts.
Editing `preset` in the configuration file switches the theme on the next live
reload.

Programs can query the active terminal foreground and background with OSC 10
and OSC 11, and read indexed palette colors with OSC 4. OSC 4 accepts up to
seven `index;?` pairs per sequence. Indexes 0–15 follow the active theme and
indexes 16–255 use the fixed xterm 256-color palette. Replies report the RGB
values before window compositing. OSC 4 is read-only.

```toml
[theme]
preset = "solarized_light"
selection_background = "#d6cdb5" # Optional override on top of the preset.
```

Available presets and palette sources:

| Identifier | Name | Palette basis |
| --- | --- | --- |
| `midnight` | Midnight | Existing terminal defaults. |
| `solarized_dark` | Solarized Dark | Existing built-in palette. |
| `solarized_light` | Solarized Light | Existing built-in palette. |
| `catppuccin_mocha` | Catppuccin Mocha | [Catppuccin Windows Terminal palette](https://github.com/catppuccin/windows-terminal/blob/main/mocha.json). |
| `tokyo_night` | Tokyo Night | [Tokyo Night Kitty palette](https://github.com/folke/tokyonight.nvim/blob/main/extras/kitty/tokyonight_night.conf). |
| `dracula` | Dracula | [Dracula ANSI specification](https://spec.draculatheme.com/). |
| `gruvbox_dark` | Gruvbox Dark | [Gruvbox color definitions](https://github.com/morhetz/gruvbox/blob/master/colors/gruvbox.vim). |
| `cyberpunk` | CyberPunk | Established [iTerm2 Color Schemes Cyberpunk palette](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/master/wezterm/Cyberpunk.toml). |
| `retro_terminal` | Retro Terminal | Project-defined classic CRT phosphor-green variant; no authoritative palette under this name was found. |
| `neon_light` | Neon Light | Project-defined dark neon variant; no authoritative terminal palette under this name was found. |

Retro Terminal is a project-defined CRT-inspired palette. It uses near-black
background `#040e08`, phosphor-green foreground `#9be7a5`, cursor `#72f58a`,
and selection `#164525` / `#c9ffd1`. Its ANSI colors (0–15) are `#08130b`,
`#c75b4b`, `#4b9b55`, `#b3a340`, `#4c7990`, `#906080`, `#4f9b91`, `#9be7a5`,
`#41634a`, `#f07260`, `#72f58a`, `#e1d064`, `#73b0c8`, `#ca85b1`, `#75d9c9`,
`#c9ffd1`.

Neon Light is a project-defined dark neon palette with background `#080612`,
soft lavender foreground `#d6d0e8`, cyan cursor `#35e6e0`, and selection
`#282047` / `#eee9ff`. Its ANSI colors (0–15) are `#100d1d`, `#e45484`,
`#58c783`, `#c7a944`, `#4d8dff`, `#bd70f0`, `#35c9db`, `#c4bdd9`, `#625a78`,
`#ff6da2`, `#78e59f`, `#ebd162`, `#73a7ff`, `#d58aff`, `#60e5ef`, `#eee9ff`.
Its palette uses cyan accents, purple borders, dark violet selection and search
surfaces, muted lavender text, and a purple scrollbar thumb for readable
contrast.
RGB values use encoded sRGB channels, matching terminal 24-bit RGB colors;
GPU color-space conversion does not redefine palette entries or theme values.
The terminal color fields are `foreground`, `background`, `cursor`,
`selection_foreground`, `selection_background`, and `ansi`. The `ansi`
array contains exactly 16 colors for indexes 0–15. Omitted values use the
built-in defaults shown in the [example](../config.example.toml).

The optional semantic app UI fields are `ui_background`, `ui_foreground`,
`ui_selected_background`, `ui_muted`, `ui_accent`, and `ui_border`. They
control app-owned surfaces and text, selected rows, muted text, accents and
focus borders, and borders. Their fallback and override relationships are:

| Field | Fallback or related use |
| --- | --- |
| `ui_background` | Defaults to terminal `background`. |
| `ui_foreground` | Defaults to terminal `foreground`; when set, also supplies selected UI text and the scrollbar thumb hover color. |
| `ui_selected_background` | Defaults to `selection_background`; also supplies active search color. |
| `ui_muted` | Defaults to a blend of UI foreground (86%) and background (14%) for secondary text. When explicitly set, also supplies the scrollbar thumb. |
| `ui_accent` | Defaults to `selection_foreground`; supplies focus and search accents. |
| `ui_border` | Defaults to a blend of UI foreground (28%) and background (72%) for subtle borders. When explicitly set, also supplies scrollbar track and track hover colors. |

Any remaining UI values keep renderer defaults. The more specific optional
`search_match_background`, `search_active_background`,
`scrollbar_thumb`, and `scrollbar_thumb_hover` fields override their
related semantic UI colors. The example includes every theme field.

Ctrl+Shift+P opens a compact command palette centered below the custom title bar.
It uses semantic UI background, foreground, selection, muted, and border colors,
including live theme changes. Up/Down navigate, Enter executes, and Escape closes;
the active result stays visible in the bounded list. It remains keyboard driven,
and content mouse events do not change terminal selection or pane focus while it
is open. The custom title bar retains its controls and hover behavior.

On Linux, the surrounding terminal keeps its configured opacity and compositor
blur. Palette dimming softens terminal colors without adding background alpha or
a black overlay. The panel alone has a minimum background coverage of 94% for
readability at low window opacity; foreground text is not faded with the window.
At opacity 1 the panel follows the existing opaque path. Tiny windows omit
secondary header/footer text before clipping the query and results.

The compact custom title bar uses terminal `background` (including Linux opacity
and KDE Wayland blur), `ui_muted` for the centered directory, `ui_foreground` for
line controls, and `ui_selected_background`/selected UI text for control hover
and press states. It adds no configuration fields and follows theme reloads.
The active pane's directory stays centered on the window and is truncated when
space is tight. It comes from OSC 7 and shows only its last two nonempty path
segments (percent escapes are decoded), such as `codes/terminal` or `backend/src`.
When unavailable, the bar displays `Working directory unavailable`. Icons,
process titles, and tab renames are not displayed in the bar.

The left controls are close, maximize/restore, and minimize, in that order. Empty title space
supports native dragging and double-click maximize/restore; window edges support
native resizing. It disappears in fullscreen. These native operations depend on
window-manager support. Tabs and other app tools remain accessible through their
existing shortcuts and overlays.

## Key bindings and commands

The default `Shift+F12` shortcut runs **Toggle Developer HUD**. If your config
already defines bindings, add this entry to keep the shortcut or change `key`
to use another combination. Omitting it from a custom list passes Shift+F12
through to the focused terminal application.

```toml
[[bindings]]
key = "Shift+F12"
command = "toggle_developer_hud"
```

The built-in paste shortcuts are Ctrl+Shift+V and, on Linux, Shift+Insert.
They read the regular clipboard (X11 CLIPBOARD, rather than PRIMARY) and paste
into the focused pane, using that pane's bracketed-paste mode. Linux clipboard
access uses native Wayland data-control when available, with X11/XWayland
fallback when the compositor does not expose data-control. Clipboard ownership
is retained while Terminal runs; persistence after exit depends on a clipboard
manager. Explicit binding lists can replace or omit either shortcut.

Omitting `bindings` retains all built-in shortcuts in the
[README table](../README.md#default-keyboard-shortcuts). **Any
`[[bindings]]` entries replace the entire built-in list.** Include every
default shortcut you still want; `bindings = []` disables them all. Each
entry has a `key` and a `command`. The older `action` field is an alias
for `command`.

A key chord puts optional `Ctrl` (or `Control`), `Shift`, and `Alt` in
any order before the physical key, separated by `+`. Modifier and key names
are case-insensitive. Supported keys are A–Z, 0–9, `=`/`Equal`,
`-`/`Minus`, `PageUp`, `PageDown`, `Home`, `End`, `Insert`,
`Delete`, `Backspace`, `Enter`, `Tab`, `Space`, `ArrowLeft`,
`ArrowRight`, `ArrowUp`, `ArrowDown`, and `F1`–`F12`. Plain letters and digits need a
modifier so typing them still reaches the PTY. Exact modifier sets matter;
duplicate chords are rejected. `Ctrl+F` opens scrollback search through app
input handling rather than a configurable default binding.

The complete command names accepted in a binding are:

| Area | Commands |
| --- | --- |
| Clipboard and scrollback | `copy`, `copy_last_output`, `paste`, `page_up`, `page_down`, `previous_prompt`, `next_prompt`, `toggle_copy_mode` |
| Keyboard selection | `select_left`, `select_right`, `select_word_left`, `select_word_right` |
| Font | `increase_font_size`, `decrease_font_size`, `reset_font_size` |
| Pickers and workspaces | `open_palette`, `toggle_developer_hud`, `open_url_hints`, `open_tab_picker`, `save_current_workspace`, `set_pane_startup_command`, `clear_pane_startup_command`, `open_workspace_picker`, `delete_workspace`, `open_target` |
| Tabs and panes | `new_tab`, `split_horizontal`, `split_vertical`, `next_tab`, `previous_tab`, `next_pane`, `previous_pane`, `focus_pane_left`, `focus_pane_right`, `focus_pane_up`, `focus_pane_down`, `resize_pane_left`, `resize_pane_right`, `resize_pane_up`, `resize_pane_down`, `toggle_pane_zoom`, `close_pane`, `rename_tab` |

These are command names, not all default shortcuts. The example has every
default binding with a short comment. The command palette also lists app
commands and project actions. `rename_tab` prompts for a local title;
palette and prompt input do not reach the PTY.

Use `Ctrl+Shift+PageUp` and `Ctrl+Shift+PageDown` or the palette commands
**Previous Shell Prompt** and **Next Shell Prompt** to navigate relative to
the top of the primary viewport. Each pane remembers up to 4096 OSC 133;A
prompt rows in memory. Width changes clear the marks because lines reflow.
No command text is stored by this feature.

If an older configuration lists explicit bindings, add both entries below.
Without them the shell receives the modified page keys and may echo `5~` or `6~`.

```toml
[[bindings]]
key = "Ctrl+Shift+PageUp"
command = "previous_prompt"

[[bindings]]
key = "Ctrl+Shift+PageDown"
command = "next_prompt"
```

The `page_up` and `page_down` shortcuts scroll local history on the primary
screen. On the alternate screen, application input takes over those shortcuts.

`toggle_copy_mode` defaults to `Ctrl+Shift+X` and is available as **Copy Mode**
in the command palette. If you use an explicit binding list, add this action
to assign a shortcut. See [the Copy Mode controls](../README.md#default-keyboard-shortcuts).

`open_url_hints` defaults to Ctrl+Shift+U. Explicit binding lists replace defaults,
and configured chords take precedence during Hint Mode. The mode accepts
A S D F J K L (case insensitive), filters by prefix, opens on completion,
backtracks with Backspace, and cancels with Escape. Ctrl+left-click opens a
visible HTTP/HTTPS URL without a binding. Both gestures are restricted to the
Primary screen with mouse reporting off. See [URL Hint Mode](URL_HINT_MODE.md).

The default Shift+Left/Right and Ctrl+Shift+Left/Right bindings extend the
shared terminal selection. They apply on Primary with mouse reporting off
and no requested keyboard reporting, including application cursor-key mode. Otherwise the
modified arrows reach the application. Custom `[[bindings]]` replace the
default set, including these selection bindings; explicit bindings also
take precedence over Ctrl+Delete and Ctrl+Backspace input handling.
On Primary with normal cursor keys, mouse reporting off, and no requested
keyboard reporting, Ctrl+Delete sends Meta+D and
Ctrl+Backspace sends Ctrl+W. The shell interprets these word-delete inputs.
Plain Backspace remains DEL; there is no separate Backspace-byte setting.

## Startup workspace

An optional `[workspace]` defines the layout created at app startup. It is
distinct from app-managed Saved Workspaces. Without it, startup creates one
local-shell tab. Its fields are:

| Level | Fields |
| --- | --- |
| `[workspace]` | Optional `project_root`, `active_tab` (default `0`), required nonempty `tabs` when present |
| `[[workspace.tabs]]` | Required `title` and `layout`; optional `custom_title`, `project_root`, `active_pane` (default `0`) |
| Pane layout (`kind = "pane"`) | Required `session`; optional `project_root`, `startup_command` |
| Split layout (`kind = "split"`) | Required `axis`, `first`, and `second`; optional `first_share` (default `500000`) |

`active_tab` and `active_pane` are zero-based and must refer to existing
tabs and panes. Pane indices follow the first child and then the second child
recursively. A split's `axis` is `vertical` (left and right) or
`horizontal` (top and bottom). Each child can be another split or a pane.
`first_share` is the first child's share in millionths, from 1 through
999999. The app rejects empty tab lists, missing sessions or split children,
and invalid focus indices or share values.

`project_root` may appear on the workspace, a tab, or a pane. A pane root
wins over its tab root, which wins over the workspace root. Relative roots
resolve against the config file's directory. The effective root becomes the
pane PTY's initial working directory.

A pane's `session = "local_shell"` starts the normal local shell in a fresh
PTY. A direct-command session uses a `command` table with required
`program` and optional `args` (default `[]`), and launches the program
directly without shell interpolation:

```toml
[workspace]
project_root = "../repo"

[[workspace.tabs]]
title = "Development"
active_pane = 0
layout = { kind = "split", axis = "vertical", first_share = 500000, first = { kind = "pane", session = "local_shell", startup_command = "nvim" }, second = { kind = "pane", session = { command = { program = "cargo", args = ["run"] } } } }
```

`startup_command` is an explicit, nonempty, single-line shell command for a
local-shell pane. It is sent inside the fresh shell after shell startup; it
does not convert the pane into a direct-command session. Once that program
exits, the shell remains usable. It is not inferred from a running process.
A direct-command session keeps its existing direct launch behavior.

## Project palette entries

Each `[[projects]]` entry has a nonempty, unique `name` and a nonempty
`path`. The path may be relative to the config file's directory. Entries
add **New Tab: NAME**, **Split Horizontal: NAME**, and **Split Vertical:
NAME** actions to the command palette. These launch fresh local shells rooted
at that project; a new tab owns its root, and a split records it on its new
pane. The default is no project entries.

## Saved Workspaces and shell directories

**Save Current Workspace** stores a reusable template in app-managed
`workspaces.toml` in the same platform config directory. Saved Workspaces are
not defined in `config.toml`, and `TERMINAL_CONFIG` does not move their
storage. Arrange panes, set their working directories, optionally use **Set
Pane Startup Command**, then save and name the workspace. **Clear Pane Startup
Command** removes the explicit command for future launches without changing
the running process. Reopening through **Open Workspace** creates fresh PTYs
and shells. Layout, focus, known directories, and explicit startup commands
can be reused; terminal contents, scrollback, live processes, shell history,
editor buffers, and SSH state are not restored. The app never inspects the
process tree to infer a command.

On Windows, the normal PowerShell profile remains enabled. The app's
session-local prompt integration reports the shell's current directory via
OSC 7, allowing Saved Workspaces to capture CWD changes. This integration is
currently PowerShell-specific; Bash, Zsh, and Fish CWD reporting is not
implemented.

## CLI options

`terminal --project-root DIRECTORY` starts with that workspace-level
root. `terminal --workspace FILE.toml` loads a config-shaped TOML file
containing `[workspace]`; it may also contain font, theme, bindings, and
projects. The options can be combined: `--project-root` replaces the
workspace-level root, while explicit tab and pane roots still win. `--help`
prints usage. Invalid paths or arguments fail before the window opens.

### Linux shell readiness and Saved Workspaces

Interactive Bash/Zsh integration reports each pane's directory through OSC 7 and
prompt readiness through OSC 133. Explicit saved startup commands are queued
once after readiness, including for inactive panes. Restored roots are applied
after shell initialization; missing directories report a launch error.

Bash login shells need user-provided hooks. Supported options and other limits
are described in [Linux workspace restoration](LINUX_WORKSPACE_RESTORE.md).
Shell configuration remains in `config.toml`; Saved Workspaces contain local-shell
session definitions, roots, layout/focus, and explicit commands rather than shell
executable/argument snapshots.

## Bold font rendering

SGR 1 selects the matching native Bold face from the configured font family
when a usable face with matching style/stretch and character coverage exists.
The renderer shapes with that face before rasterization; Bold does not change
ANSI foreground colors or the regular-face terminal grid and baseline.
Unicode fallback faces use their own Bold companions when available. Otherwise,
the renderer applies a restrained synthesized weight to regular outlines;
already weighted faces receive no extra synthesis. Font-family changes retain
the startup/restart behavior described above. See the
[native Bold findings](NATIVE_BOLD_FONT.md) for validation and limitations.
