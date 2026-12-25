# Terminal

Terminal is a keyboard-focused, GPU-rendered terminal emulator with tabs, split panes, and reusable workspaces. It is built in Rust for Windows, Linux, and macOS. The automated release workflow is configured to package Windows x64 and Linux GNU artifacts; source builds are supported for other targets.

## Features

- Tabs, nested horizontal and vertical splits, a searchable tab picker, directional pane focus and resizing, and per-tab pane zoom.
- Independent PTYs per pane, terminal scrollback with a draggable scrollbar, literal scrollback search, and mouse selection.
- A searchable command palette, configurable physical-key shortcuts, project shortcuts in the palette, and custom tab titles.
- Configurable fonts, runtime font sizing, terminal and ANSI colors, and semantic colors for app UI, search, and scrollbars.
- Shell-reported titles and PowerShell current-directory tracking.
- Saved Workspaces that recreate layouts, working directories, and explicit per-pane shell startup commands.

Mouse text selection [automatically scrolls near pane edges](docs/SELECTION_AUTOSCROLL.md)
while the left button is held, including with a stationary pointer.

See [Feature ideas](docs/FEATURE_IDEAS.md) for the development backlog and [Configuration](docs/CONFIG.md#motion) for optional cursor animation and smooth wheel scrolling. Programming ligatures are enabled by default for compatible fonts.

Use the command palette to try [custom shaders](docs/CONFIG.md#custom-shaders), including CRT, scanlines and glow.

## Developer HUD

Press `Shift+F12` or choose **Toggle Developer HUD** in the command palette
(`Ctrl+Shift+P`) to show or hide the upper-right panel. It starts closed and
keeps input in the terminal. If you use [custom bindings](docs/CONFIG.md#key-bindings-and-commands),
add `toggle_developer_hud` to your list.

The HUD refreshes twice a second. FPS counts presented frames over the last
second and Frame shows their average CPU draw time. Refreshes triggered solely
by the HUD are excluded. An idle terminal can show zero FPS and `N/A` frame time.

Renderer identifies the graphics backend. Glyphs shows cache entries and capacity.
Memory reports resident memory for the terminal process. PTY in measures output
received per second across all tabs, and Panes counts all panes in the window.
Scrollback shows the focused pane's history in lines.

## Installation

Current [GitHub Releases](https://github.com/xdjanisxd/terminal/releases) provide portable Linux x86_64 and ARM64 GNU archives. Recent releases do not include Windows or macOS packages; build from source on those systems using the instructions below. Older releases in the history include Windows and macOS assets, but they are older versions of Terminal. Each current Linux archive contains the `terminal` executable, this README, `config.example.toml`, the MIT license, and Linux desktop installation files. Extract it to a directory you keep; you can run the executable there or put it on PATH. You do not need to copy `config.example.toml`: Terminal uses built-in defaults when no user config exists.

On Linux, run `python3 install_linux.py install` from the extracted archive to
install Terminal for your user, including application menu/search and dock icons.
Use `python3 install_linux.py uninstall` to remove it. See
[Linux desktop installation](docs/LINUX_DESKTOP_INTEGRATION.md) for source-build
commands, XDG paths, requirements, and verification.

### Windows

There is no Windows installer or portable ZIP in the current published release. The repository's **Windows MSI** workflow can build and upload x64 Windows inspection artifacts, and the next tagged release is configured to publish them. Until then, [build from source](#build-from-source) on Windows, then run `target\release\terminal.exe` or copy it to a stable directory and [add that directory to PATH](#add-terminal-to-path). See [Windows MSI build and manual workflow](docs/RELEASE.md#windows-msi-build-and-manual-workflow) for details.

### Linux

Download `terminal-linux-x86_64.tar.gz` for x64 Linux or `terminal-linux-aarch64.tar.gz` for ARM64 Linux. Extract and run it, for example:

```sh
tar -xzf terminal-linux-x86_64.tar.gz
./terminal
```

The Linux archive uses the GNU libc target and needs compatible system graphics, window-system, and font libraries. It is not a fully static binary; see [release requirements](docs/RELEASE.md).

Check an extracted binary's version with `./terminal --version` or `./terminal -V`.

### macOS

There is no macOS archive in the current release. [Build from source](#build-from-source) on macOS, then run `target/release/terminal`. This command-line application is unsigned and not notarized. macOS Gatekeeper may warn or block it; see [Apple's guidance for opening an unverified app](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unidentified-developer-mh40616/mac).

### Build from source

Install a current stable Rust toolchain with Cargo. Native graphics, window-system, and font support must be available on the build host.

```sh
git clone https://github.com/xdjanisxd/terminal.git
cd terminal
cargo build --release -p terminal-app
cargo run --release -p terminal-app
```

The executable is `target/release/terminal` (`target/release/terminal.exe` on Windows).

### Add Terminal to PATH

**Windows:** Keep `terminal.exe` in a stable directory such as `%LOCALAPPDATA%\Programs\Terminal`. Open **Edit environment variables for your account**, edit the user **Path**, and add that directory. Open a new terminal session and verify with `terminal --help`.

**Linux:** For a user-local install without `sudo`:

```sh
mkdir -p ~/.local/bin
install -m 755 terminal ~/.local/bin/terminal
```

If `~/.local/bin` is not on PATH, add `export PATH="$HOME/.local/bin:$PATH"` to your shell startup file (`~/.bashrc` for Bash or `~/.zshrc` for Zsh), then reopen the shell or source that file. For a system-wide install instead, run `sudo install -m 755 terminal /usr/local/bin/terminal`.

**macOS:** After building from source, install to your user-local directory with `mkdir -p ~/.local/bin` and `install -m 755 target/release/terminal ~/.local/bin/terminal`. If needed, add `export PATH="$HOME/.local/bin:$PATH"` to `~/.zshrc`, then reopen the shell or run `source ~/.zshrc`. A common system-wide alternative is `sudo install -m 755 target/release/terminal /usr/local/bin/terminal`. Run `terminal --help` from a new shell to check PATH.

## Command execution

Run a program directly in a PTY using any of these equivalent forms:

```sh
terminal -e vim "notes with spaces.txt"
terminal --execute nvim "çalışma 日本語.txt"
terminal -- btop
```

Place Terminal options (`--project-root DIRECTORY`, `--workspace CONFIG.toml`)
before the execution delimiter. Every argument after it belongs to the child,
including flags such as `--help`. A command is required. Your calling shell
handles its own quoting; Terminal preserves the resulting argument boundaries
without interpreting shell syntax. To request shell syntax explicitly, use
`terminal -e sh -c 'command1 && command2'`.

Command launches use one pane, the caller's working directory (or
`--project-root`), and the configured appearance. They bypass configured shell
arguments, shell integration, workspace layouts, and pane startup commands.
The command is runtime state and is not saved as a workspace startup command.
The last pane's exit closes the window for both successful and unsuccessful
child exits; a failed spawn reports the executable and closes without fallback.
Terminal retains its existing application exit-status policy rather than
forwarding the child's exit code. Normal launches and Saved Workspaces keep
their existing behavior. See [KDE integration](docs/LINUX_DESKTOP_INTEGRATION.md#kde-default-terminal-and-command-launches).

## Configuration

The default file is `%APPDATA%\terminal\config.toml` on Windows and `${XDG_CONFIG_HOME:-$HOME/.config}/terminal/config.toml` on Linux and macOS. `TERMINAL_CONFIG` selects a different file. A missing file uses built-in defaults; the app does not create it. To customize Terminal, create a config at that path using [config.example.toml](config.example.toml) as a reference. See the [configuration reference](docs/CONFIG.md) for validation, paths, and reload behavior.

An optional shell override selects the executable and separate arguments for future local-shell tabs, splits, and reopened Saved Workspaces:

```toml
[shell]
program = "pwsh"
args = ["-NoLogo"]
```

Executable names use platform PATH lookup; absolute paths are supported. Without `[shell]`, the existing Windows PowerShell/default selection or Unix `$SHELL` (otherwise `/bin/sh`) behavior remains unchanged. Explicit launch failures report the program without falling back. See the [shell reference](docs/CONFIG.md#shell) for Windows path escaping, examples, and integration behavior.

Adding any `[[bindings]]` entries replaces the entire built-in shortcut list. Keep every default binding you still want.

Applications can opt into [Kitty keyboard protocol](docs/KEYBOARD_PROTOCOL.md) negotiation, distinct modified keys, and press/repeat/release reports. Ordinary shells retain legacy input encoding; platform limits and native acceptance steps are documented there.

## Default keyboard shortcuts

These are the bindings in `terminal-config` on this branch. Commands without a default shortcut remain available in the command palette or through custom bindings.

| Shortcut | Action | Description |
| --- | --- | --- |
| `Ctrl+Shift+Y` | `copy_last_output` | [Copy the last completed command output](docs/CONFIG.md#copy-last-output) in an integrated shell. |
| `Ctrl+Shift+C` | `copy` | Copy the selection. |
| `Ctrl+Shift+V` | `paste` | Paste from the clipboard. |
| `Shift+Insert` (Linux) | `paste` | Paste from the clipboard. |
| `Ctrl+Shift+PageUp` | `previous_prompt` | Jump to an earlier shell prompt in scrollback. |
| `Ctrl+Shift+PageDown` | `next_prompt` | Jump to a later prompt or return to live output. |
| `PageUp` | `page_up` | Scroll one page up on the primary screen. |
| `PageDown` | `page_down` | Scroll one page down on the primary screen. |
| `Ctrl+=` | `increase_font_size` | Increase font size. |
| `Ctrl+Shift+=` | `increase_font_size` | Increase font size. |
| `Ctrl+-` | `decrease_font_size` | Decrease font size. |
| `Ctrl+0` | `reset_font_size` | Reset to the configured size. |
| `Ctrl+Shift+U` | `open_url_hints` | Show keyboard hints beside visible HTTP/HTTPS URLs. |
| `Ctrl+Shift+G` | `open_file_hints` | Open a file from visible output in the current Linux Bash or Zsh pane. |
| `Ctrl+Shift+X` | `toggle_copy_mode` | Navigate and copy terminal output with the keyboard. |
| `Ctrl+Shift+P` | `open_palette` | Open the command palette. |
| `Shift+F12` | `toggle_developer_hud` | Show or hide the [Developer HUD](#developer-hud). |
| `Ctrl+Shift+Space` | `open_tab_picker` | Open the searchable tab picker with the active tab selected. |
| `Ctrl+Shift+T` | `new_tab` | Open a new tab. |
| `Ctrl+Shift+E` | `split_vertical` | Split into left and right panes. |
| `Ctrl+Shift+O` | `split_horizontal` | Split into top and bottom panes. |
| `Ctrl+Tab` | `next_tab` | Focus the next tab. |
| `Ctrl+Shift+Tab` | `previous_tab` | Focus the previous tab. |
| `Shift+ArrowLeft` | `select_left` | Extend selection one character left. |
| `Shift+ArrowRight` | `select_right` | Extend selection one character right. |
| `Ctrl+Shift+ArrowLeft` | `select_word_left` | Extend selection one word left. |
| `Ctrl+Shift+ArrowRight` | `select_word_right` | Extend selection one word right. |
| `Ctrl+Shift+H` | `focus_pane_left` | Focus the pane to the left. |
| `Ctrl+Shift+L` | `focus_pane_right` | Focus the pane to the right. |
| `Ctrl+Shift+K` | `focus_pane_up` | Focus the pane above. |
| `Ctrl+Shift+J` | `focus_pane_down` | Focus the pane below. |
| `Ctrl+Alt+H` | `resize_pane_left` | Move the nearest split boundary left. |
| `Ctrl+Alt+L` | `resize_pane_right` | Move the nearest split boundary right. |
| `Ctrl+Alt+K` | `resize_pane_up` | Move the nearest split boundary up. |
| `Ctrl+Alt+J` | `resize_pane_down` | Move the nearest split boundary down. |
| `Ctrl+Shift+Z` | `toggle_pane_zoom` | Zoom or restore the focused pane. |
| `Ctrl+Shift+W` | `close_pane` | Close the focused pane. |

`Ctrl+F` opens scrollback search through the app's input handling; it is not a configurable default binding. Search matches text across soft-wrapped rows, but not across line breaks.

Open **Copy Mode** with `Ctrl+Shift+X` or from the command palette. In the
primary screen, use `h`/`j`/`k`/`l` or the arrow keys to move, `0` and `$` to
go to the start or end of a screen row, and `w` to go to the next word.
Use `d` and `u` to move one screen down or up. Press `v` to start or stop a
visual selection. Press `y` or the configured Copy shortcut to copy the
selection to the clipboard and continue navigating. `Esc` returns to live
terminal input. An accent border marks the active mode, and **Copied** appears
briefly after a successful copy.

URL Hint Mode uses A S D F J K L, filters by prefix, opens immediately on a
complete hint, supports Backspace, and cancels with Escape. Ctrl+left-click
opens visible URL text; dragging still selects. Both features stay inactive on
alternate screens and while an application requests mouse reporting. See
[URL Hint Mode](docs/URL_HINT_MODE.md) for detection and verification details.

On Linux, press `Ctrl+Shift+G` or choose **Open File Hints** at an empty
integrated Bash or Zsh prompt. Type a label to open a file from the visible
output, or press `Esc` to cancel. This works with paths such as `src/main.rs`
from `git status` and locations such as `src/main.rs:42:7` from compiler
diagnostics. Relative paths use the pane's reported local working directory.

The shell uses `VISUAL`, then `EDITOR`, then `nvim` to open the file in the
same pane. Set either variable to your terminal editor, for example
`export EDITOR=nvim`. Vim and Neovim receive the reported line and column when
present. Closing the editor returns to the existing shell session.


## Saved Workspaces

1. Arrange tabs and splits, then change each pane to the desired working directory.
2. Optionally focus a local-shell pane and choose **Set Pane Startup Command** from the command palette. Enter a command such as `nvim` or `npm run dev`. Setting it does not run it now; **Clear Pane Startup Command** removes it.
3. Choose **Save Current Workspace**, name it, and later use **Open Workspace** to reopen it.

Saved Workspaces are reusable templates stored in the app's `workspaces.toml`, separate from `config.toml`. Reopening creates fresh PTYs and processes. It restores the layout, known pane directories, and explicitly configured startup commands, but not terminal contents, scrollback, live processes, shell history, editor buffers, or SSH state. A startup command runs inside a new local shell, so the shell remains available after the command exits. The app never infers commands from running processes.

## Shell integration

**Copy Last Output** can [detect output over SSH](docs/CONFIG.md#copying-output-over-ssh) without installing anything on the server.

New tabs and splits inherit the focused pane's latest local OSC 7 directory when the new pane has no explicit project, tab, or workspace root. Inheritance is best effort: an unavailable, remote, invalid, or deleted directory uses the normal launch default. Explicit roots keep their existing precedence and launch errors. See [CWD inheritance](docs/CWD_INHERITANCE.md) for platform rules, limitations, and manual acceptance checks.

On Windows, local PowerShell sessions keep the user's normal profile and add a session-local prompt hook that reports the current filesystem directory with OSC 7. Saved Workspaces use that report to capture pane directories. Shell titles can also appear in the app UI. On Linux, local interactive Bash and Zsh sessions add session-local OSC 7 directory and OSC 133 prompt readiness hooks. Existing user rc files, prompts, and hooks are retained; saved startup commands run once after readiness. An explicit saved pane root is applied after initialization, and a missing root produces a launch error. Fish directory reporting is not implemented.

Bash login shells retain their original launch semantics and require user-provided OSC 7/133 hooks. Built-in Linux integration supports Bash's normal interactive mode, `-i`, `--noprofile`, `--norc`, and `--rcfile`/`--init-file`, plus Zsh's normal interactive mode and `-i`, `-l`, `-f` combinations. Scripts, command mode, and unrecognized options keep their original arguments and do not receive automatic startup input. See [Linux workspace restoration](docs/LINUX_WORKSPACE_RESTORE.md) for details and limitations.

## Themes and customization

Built-in theme presets include Midnight, Solarized Dark, Solarized Light, Catppuccin Mocha, Tokyo Night, Dracula, Gruvbox Dark, Retro Terminal, CyberPunk, and Neon Light. Select one with `[theme].preset`, then override individual terminal, ANSI, selection, semantic UI, search, or scrollbar colors as needed. Choose an installed monospace family and base font size under `[font]`; the font shortcuts adjust size for the current run. [config.example.toml](config.example.toml) lists every field and its fallback.

Installed fallback fonts can supply color emoji, including Noto Color Emoji on Linux. Color glyphs retain their own colors and fit within terminal-owned cell widths. Bounded extended grapheme support keeps combining marks, presentation selectors, modifiers, flags and ZWJ emoji together, with up to nine scalars per cluster. Whole-cluster fallback honors explicit emoji presentation when a suitable color face is installed. See [Unicode grapheme support](docs/UNICODE_GRAPHEME_SUPPORT.md) and [emoji rendering](docs/EMOJI_FONT_RENDERING.md) for limits and acceptance checks.

## Project status and development

The automated release workflow packages Windows x64 ZIP/MSI artifacts and Linux x86_64 and ARM64 GNU archives. The separate **Windows MSI** workflow can be run manually to verify, smoke-test, and upload x64 Windows artifacts. macOS release packaging is not configured. Signing remains future work. See [release engineering](docs/RELEASE.md), [current state](docs/CURRENT_STATE.md), and the [roadmap](docs/ROADMAP.md) for details. Repository validation uses:

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo test --workspace --all-targets
cargo test --workspace --doc
cargo clippy --workspace --all-targets -- -D warnings
```

## License

MIT; see [LICENSE](LICENSE).
