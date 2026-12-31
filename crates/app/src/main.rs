#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

//! Native application lifecycle and component wiring.

mod branding;
mod commands;
#[cfg(test)]
#[path = "tests/copy_mode.rs"]
mod copy_mode_tests;
mod cwd;
mod developer_hud;
mod file_hints;
#[cfg(all(test, target_os = "linux"))]
#[path = "tests/file_hints_native.rs"]
mod file_hints_native_tests;
mod keyboard;
use cwd::local_cwd_from_osc7;
#[cfg(test)]
#[path = "tests/cwd_inheritance.rs"]
mod cwd_inheritance_tests;
#[cfg(all(test, target_os = "linux"))]
#[path = "tests/linux_developer_hud.rs"]
mod linux_developer_hud_tests;
#[cfg(all(test, target_os = "linux"))]
#[path = "tests/linux_palette.rs"]
mod linux_palette_tests;
#[cfg(all(test, target_os = "linux"))]
#[path = "tests/linux_window_effects.rs"]
mod linux_window_effects_tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "tests/bold_intensity_native.rs"]
mod bold_intensity_native_tests;
#[cfg(all(test, target_os = "linux"))]
#[path = "tests/linux_workspace.rs"]
mod linux_workspace_tests;
mod saved_workspaces;
mod search;
mod selection_scroll;
use selection_scroll::SelectionEdge;
mod shell;
#[cfg(test)]
#[path = "tests/shell_lifecycle.rs"]
mod shell_lifecycle;
mod startup;
mod throughput;
#[cfg(test)]
#[path = "tests/url_hints.rs"]
mod url_hint_tests;
mod url_hints;
mod window_chrome;
mod window_effects;

use commands::{Palette, PaletteAction, PaletteEntry};
use saved_workspaces::SavedWorkspaces;
use search::Search;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use terminal_config::{Command, Config, FontConfig, Rgb, ShellConfig, Theme};

use terminal_core::{
    CellColor, CopyModeMotion, CursorKey, EditingKey, InputModes, MAX_COLUMNS, MAX_GRID_CELLS,
    MAX_ROWS, MouseButton as TerminalMouseButton, MouseEvent, MouseModifiers, MouseTracking,
    Osc52Policy, ScreenKind, TerminalDimensions, TerminalParser, TerminalState, UnderlineStyle,
    encode_focus, encode_modified_cursor_key, encode_modified_editing_key, encode_mouse,
    encode_paste,
};
use terminal_pty::{
    PortablePtyBackend, PtyOutput, PtySize, PtySpawnConfig, PtyWorker, PtyWorkerEvent,
};
use terminal_renderer::{
    CellMetrics, FontRequest, OverlayLine, PalettePanel, PaneRenderInput, RedrawOutcome,
    RenderTheme, Renderer, RendererDiagnosticState, Rgba, ScrollbarGeometry, ScrollbarHit,
    ScrollbarRenderData, SearchHighlight, SearchMarker, SurfaceSize, TextOverlay, UiRenderTheme,
    diagnostics_enabled, emit_diagnostic, initialize_startup_diagnostics, startup_milestone,
    startup_stage,
};
use terminal_workspace::{
    LayoutDefinition, PaneDirection, PaneId, PaneRect, SessionDefinition, SplitAxis, Tab, TabId,
    Workspace, WorkspaceDefinition,
};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Window, WindowId};

struct Application {
    chrome: window_chrome::Interaction,
    throughput: Option<throughput::Stats>,
    window_effects: Option<window_effects::WindowEffects>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    startup_presentation: StartupPresentation,
    startup_redraw_requested: bool,
    parser: TerminalParser,
    terminal: TerminalState,
    pty: Option<PtyWorker>,
    pending_startup_command: Option<String>,
    file_hint_shell: FileHintShell,
    inherited_cwd: Option<PathBuf>,
    workspace: Workspace,
    active_runtime_pane: PaneId,
    inactive_panes: HashMap<PaneId, PaneRuntime>,
    workspace_loaded: bool,
    pty_wake_proxy: Option<EventLoopProxy<PtyWake>>,
    pty_wake_pending: Arc<AtomicBool>,
    pty_drain_deferred: bool,
    pty_drain_cursor: usize,
    exited_panes: HashSet<PaneId>,
    session_exit_requested: bool,
    frame: FrameState,
    hud: Option<developer_hud::Hud>,
    occluded: bool,
    dpi_size_sync: PhysicalSizeSync,
    pending_resize: PendingResize,
    surface_restore: SurfaceRestore,
    recovery_redraw: RecoveryRedraw,
    fullscreen: FullscreenTransition,
    last_diagnostic_state: Option<AppDiagnosticState>,
    wheel_remainder: f64,
    alternate_scroll_remainder: f64,
    mouse_wheel_remainder: f64,
    pointer_position: Option<PhysicalPosition<f64>>,
    cursor_icon: Option<CursorIcon>,
    pressed_mouse_button: Option<TerminalMouseButton>,
    selection_dragging: bool,
    scrollbar_drag: Option<f64>,
    scrollbar_click_held: bool,
    scrollbar_hover: Option<ScrollbarHit>,
    selection_click: Option<(Instant, usize, usize, u8)>,
    selection_edge: Option<SelectionEdge>,
    target_click_held: bool,
    pending_target: Option<String>,
    modifiers: ModifiersState,
    config: Config,
    base_font_size: u16,
    font_size: u16,
    config_path: PathBuf,
    config_watcher: Option<ConfigWatcher>,
    saved_workspaces_path: PathBuf,
    project_root_override: Option<PathBuf>,
    execute: Option<ExecuteCommand>,
    palette: Option<Palette>,
    tab_picker: Option<Palette>,
    saved_workspace_picker: Option<(Palette, SavedPickerMode)>,
    workspace_name: Option<String>,
    pane_startup_command_prompt: Option<String>,
    workspace_confirmation: Option<WorkspaceConfirmation>,
    window_close_confirmation: Option<WindowCloseConfirmation>,
    window_close_keys_held: HashSet<PhysicalKey>,
    workspace_notice: Option<String>,
    unseen_tab_activity: HashSet<TabId>,
    activity_frame: usize,
    activity_deadline: Option<Instant>,
    cursor_blink: CursorBlink,
    window_focused: bool,
    search: Option<Search>,
    url_hints: Option<url_hints::Session>,
    file_hints: Option<file_hints::Session>,
    url_click: Option<(url_hints::Occurrence, PhysicalPosition<f64>)>,
    hint_keys_held: HashSet<PhysicalKey>,
    copy_mode_keys_held: HashSet<PhysicalKey>,
    copy_confirmation_until: Option<Instant>,
    keyboard: keyboard::KeyboardState,
    tab_rename: Option<String>,
}

#[derive(Clone, Copy)]
enum SavedPickerMode {
    Open,
    Delete,
}

enum WorkspaceConfirmation {
    Overwrite(String),
    Delete(String),
}

#[derive(Default)]
struct WindowCloseConfirmation {
    cancel_selected: bool,
    pressed_entry: Option<usize>,
}

fn selection_click_count(
    previous: Option<(Instant, usize, usize, u8)>,
    now: Instant,
    row: usize,
    column: usize,
) -> u8 {
    match previous {
        Some((when, previous_row, previous_column, count))
            if now.duration_since(when) <= Duration::from_millis(500)
                && row == previous_row
                && column == previous_column =>
        {
            (count % 3) + 1
        }
        _ => 1,
    }
}

fn normalize_window_title(title: &str) -> String {
    let executable = title.rsplit(['/', '\\']).next().unwrap_or(title);
    let executable = executable
        .get(..executable.len().saturating_sub(4))
        .filter(|_| executable.to_ascii_lowercase().ends_with(".exe"))
        .unwrap_or(executable);
    if executable.eq_ignore_ascii_case("pwsh") || executable.eq_ignore_ascii_case("powershell") {
        "PowerShell".into()
    } else if executable.eq_ignore_ascii_case("cmd") {
        "cmd".into()
    } else if executable.eq_ignore_ascii_case("nvim") {
        "nvim".into()
    } else if executable.eq_ignore_ascii_case("vim") {
        "vim".into()
    } else if title.contains(['/', '\\']) {
        executable.to_owned()
    } else {
        title.to_owned()
    }
}

fn scrollbar_page_delta(hit: ScrollbarHit, visible_rows: usize) -> i32 {
    let page = visible_rows.min(i32::MAX as usize) as i32;
    match hit {
        ScrollbarHit::TrackAbove => page,
        ScrollbarHit::TrackBelow => -page,
        ScrollbarHit::Thumb => 0,
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct CliOptions {
    project_root: Option<PathBuf>,
    workspace: Option<PathBuf>,
    execute: Option<ExecuteCommand>,
}

/// A process launch, kept separate from persisted workspace configuration.
#[derive(Clone, Debug, Eq, PartialEq)]
struct ExecuteCommand {
    program: OsString,
    args: Vec<OsString>,
}

const CLI_USAGE: &str = "Usage: terminal [--project-root DIRECTORY] [--workspace CONFIG.toml] [-e|--execute|-- COMMAND [ARGS...]]";

impl ExecuteCommand {
    fn spawn_config(&self, size: PtySize, root: Option<PathBuf>) -> PtySpawnConfig {
        let config = PtySpawnConfig::new(PathBuf::from(&self.program), size)
            .with_arguments(self.args.clone());
        match root {
            Some(root) => config.with_working_directory(root),
            None => config,
        }
    }
}

impl CliOptions {
    fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Option<Self>, String> {
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("-e" | "--execute" | "--") => {
                    let program = args
                        .next()
                        .filter(|arg| !arg.is_empty())
                        .ok_or("command execution needs a nonempty COMMAND")?;
                    options.execute = Some(ExecuteCommand {
                        program,
                        args: args.collect(),
                    });
                    break;
                }
                Some("--help" | "-h") => return Ok(None),
                Some("--project-root") if options.project_root.is_none() => {
                    let path =
                        PathBuf::from(args.next().ok_or("--project-root needs a directory")?);
                    if !path.is_dir() {
                        return Err(format!(
                            "project root is not a directory: {}",
                            path.display()
                        ));
                    }
                    options.project_root =
                        Some(path.canonicalize().map_err(|error| error.to_string())?);
                }
                Some("--workspace") if options.workspace.is_none() => {
                    let path = PathBuf::from(args.next().ok_or("--workspace needs a TOML file")?);
                    Config::load_workspace_file(&path)
                        .map_err(|error| format!("workspace file: {error}"))?;
                    options.workspace =
                        Some(path.canonicalize().map_err(|error| error.to_string())?);
                }
                _ => {
                    return Err(format!(
                        "unknown or repeated argument: {}",
                        arg.to_string_lossy()
                    ));
                }
            }
        }
        Ok(Some(options))
    }
}

struct FileHintShell {
    requests: Option<shell::FileHintRequests>,
    // A prompt following a submitted line can be reused. Input after that
    // submission may be typeahead, so a later prompt alone cannot clear it.
    awaiting_prompt: Option<u64>,
    pending: Option<u64>,
}

impl Default for FileHintShell {
    fn default() -> Self {
        Self {
            requests: None,
            awaiting_prompt: Some(0),
            pending: None,
        }
    }
}

impl FileHintShell {
    fn cancel_request(&mut self) {
        if self.pending.take().is_some()
            && let Some(requests) = &self.requests
        {
            requests.cancel();
        }
    }

    fn on_prompt(&mut self, version: u64) {
        if self
            .pending
            .is_some_and(|submitted_at| version > submitted_at)
        {
            self.cancel_request();
        }
    }

    fn record_input(&mut self, submitted: bool, prompt_version: u64) {
        self.awaiting_prompt = submitted.then_some(prompt_version);
    }

    fn ready(&self, prompt_version: u64) -> bool {
        self.awaiting_prompt
            .is_some_and(|submitted_at| prompt_version > submitted_at)
    }
}

/// App runtime for one workspace-owned pane and its associated session.
struct PaneRuntime {
    parser: TerminalParser,
    terminal: TerminalState,
    pty: Option<PtyWorker>,
    pending_startup_command: Option<String>,
    file_hint_shell: FileHintShell,
    inherited_cwd: Option<PathBuf>,
}

impl PaneRuntime {
    fn new(dimensions: TerminalDimensions, theme: &Theme) -> Self {
        let mut terminal = TerminalState::new(dimensions);
        set_terminal_theme_colors(&mut terminal, theme);
        Self {
            parser: TerminalParser::with_osc52_policy(Osc52Policy::Deny),
            terminal,
            pty: None,
            pending_startup_command: None,
            file_hint_shell: FileHintShell::default(),
            inherited_cwd: None,
        }
    }
}

/// App-local notifications delivered through the winit event loop.
#[derive(Clone, Copy, Debug)]
enum PtyWake {
    OutputAvailable,
    ConfigChanged,
    ThroughputProbe,
}

/// The minimal key subset needed to drive a line-oriented local shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BasicKey {
    Enter,
    Backspace,
    Tab,
    Escape,
}

/// Windows-only shell-selection sources, retained so the policy is testable
/// without reading the host environment.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WindowsShellSource {
    PowerShellCore,
    WindowsPowerShell,
    ComSpec,
    Cmd,
}

/// App-owned visibility gate; no PTY output is required for an empty first frame.
#[derive(Debug, Default)]
struct StartupPresentation {
    presented: bool,
}

impl StartupPresentation {
    fn presented(&mut self, outcome: RedrawOutcome) -> bool {
        if !self.presented
            && matches!(
                outcome,
                RedrawOutcome::Presented | RedrawOutcome::PresentedSuboptimal
            )
        {
            self.presented = true;
            true
        } else {
            false
        }
    }
}

/// App-owned redraw coalescing; it has no terminal semantics.
#[derive(Debug, Default)]
struct FrameState {
    dirty: bool,
    hud_only: bool,
    redraw_requested: bool,
    #[cfg(test)]
    requests_armed: usize,
}

#[derive(Clone, Copy, Debug)]
struct CursorBlink {
    visible: bool,
    deadline: Option<Instant>,
}

impl Default for CursorBlink {
    fn default() -> Self {
        Self {
            visible: true,
            deadline: None,
        }
    }
}

impl CursorBlink {
    fn update(&mut self, enabled: bool, now: Instant) -> bool {
        if enabled {
            if let Some(deadline) = self.deadline {
                if now >= deadline {
                    self.visible = !self.visible;
                    self.deadline = Some(now + Duration::from_millis(500));
                    return true;
                }
            } else {
                self.visible = true;
                self.deadline = Some(now + Duration::from_millis(500));
            }
        } else {
            self.deadline = None;
            if !self.visible {
                self.visible = true;
                return true;
            }
        }
        false
    }
}

impl FrameState {
    /// Marks the frame dirty and returns whether winit needs one redraw request.
    fn invalidate(&mut self) -> bool {
        self.dirty = true;
        if self.redraw_requested {
            false
        } else {
            self.redraw_requested = true;
            #[cfg(test)]
            {
                self.requests_armed += 1;
            }
            true
        }
    }

    /// Consumes app-owned damage before handling a compositor redraw request.
    ///
    /// A `RedrawRequested` event is itself sufficient reason to present: the
    /// compositor can request one after an expose or surface transition even
    /// when the app has not queued damage.
    fn begin_redraw(&mut self) {
        self.redraw_requested = false;
        self.hud_only = false;
        self.dirty = false;
    }

    /// Drops a queued request when the window is suspended.
    fn suspend(&mut self) {
        self.redraw_requested = false;
    }

    /// Re-arms a redraw after a surface transition may have discarded winit's
    /// earlier queued request.
    fn rearm(&mut self) {
        self.redraw_requested = false;
        self.dirty = true;
    }
}

/// Coalesces scale-factor events until the window's physical size is stable.
#[derive(Debug, Default)]
struct PhysicalSizeSync {
    pending: bool,
}

impl PhysicalSizeSync {
    fn schedule(&mut self) {
        self.pending = true;
    }

    fn take(&mut self) -> bool {
        std::mem::take(&mut self.pending)
    }
}

/// Retains the latest authoritative physical size until winit reaches its
/// event-loop idle boundary. This prevents superseded resize events from
/// repeatedly reconfiguring the surface and resizing terminal-owned storage.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct PendingResize {
    latest_size: Option<PhysicalSize<u32>>,
    recovery_required: bool,
    resized_events: usize,
}

impl PendingResize {
    fn record(&mut self, size: PhysicalSize<u32>, recovery_required: bool) {
        self.latest_size = Some(size);
        self.recovery_required |= recovery_required;
        self.resized_events += 1;
    }

    fn take(&mut self) -> Option<ResizeBatch> {
        let size = self.latest_size.take()?;
        Some(ResizeBatch {
            size,
            recovery_required: std::mem::take(&mut self.recovery_required),
            resized_events: std::mem::take(&mut self.resized_events),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ResizeBatch {
    size: PhysicalSize<u32>,
    recovery_required: bool,
    resized_events: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ResizeWork {
    surface_configures: usize,
    terminal_grid_resizes: usize,
    pty_resize_commands: usize,
    redraw_requests: usize,
}

/// Defers a recovery frame until the window has a drawable physical size.
///
/// Winit can drop a previously requested redraw while a window is minimized.
/// Keeping this state separate from [`FrameState`] makes the next non-zero
/// surface transition explicitly request one replacement frame.
#[derive(Debug, Default)]
struct SurfaceRestore {
    pending: bool,
}

/// Bounds a compositor recovery to an initial present and one successor present.
///
/// The successor is only requested after the initial recovery frame was actually
/// presented. Surface errors and skipped frames therefore cannot form a retry
/// loop.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum RecoveryRedraw {
    #[default]
    Idle,
    AwaitingInitialPresent {
        reconfigure_redraw_issued: bool,
    },
    AwaitingFollowUpPresent,
}

impl RecoveryRedraw {
    fn begin(&mut self) {
        if *self == Self::Idle {
            *self = Self::AwaitingInitialPresent {
                reconfigure_redraw_issued: false,
            };
        }
    }

    /// Re-arms once after a renderer surface recovery, then waits for an OS
    /// redraw rather than retrying indefinitely if the surface stays invalid.
    fn reconfigured(&mut self) -> bool {
        self.begin();
        match self {
            Self::AwaitingInitialPresent {
                reconfigure_redraw_issued,
            } if !*reconfigure_redraw_issued => {
                *reconfigure_redraw_issued = true;
                true
            }
            Self::Idle | Self::AwaitingInitialPresent { .. } | Self::AwaitingFollowUpPresent => {
                false
            }
        }
    }

    /// Records a successful presentation and returns whether to queue the one
    /// compositor follow-up frame.
    fn presented(&mut self) -> bool {
        match self {
            Self::Idle => false,
            Self::AwaitingInitialPresent { .. } => {
                *self = Self::AwaitingFollowUpPresent;
                true
            }
            Self::AwaitingFollowUpPresent => {
                *self = Self::Idle;
                false
            }
        }
    }

    /// A skipped frame deliberately leaves recovery pending without adding work.
    /// Only an actual presentation is allowed to advance this state machine.
    fn skipped(&mut self) {}
}

/// Detects a fullscreen boundary from the authoritative window state observed
/// with resize events, without treating ordinary resizes as recovery.
#[derive(Debug, Default)]
struct FullscreenTransition {
    previous: Option<bool>,
}

impl FullscreenTransition {
    fn observe(&mut self, fullscreen: bool) -> bool {
        let changed = self.previous.is_some_and(|previous| previous != fullscreen);
        self.previous = Some(fullscreen);
        changed
    }
}

/// A compact app-owned lifecycle snapshot used only to suppress duplicate
/// opt-in diagnostic lines.
#[derive(Clone, Copy, Debug, PartialEq)]
struct AppDiagnosticState {
    window_size: Option<(u32, u32)>,
    scale_factor: Option<f64>,
    cell_metrics: Option<CellMetrics>,
    terminal_grid: (usize, usize),
    frame_dirty: bool,
    redraw_queued: bool,
    dpi_sync_pending: bool,
    restore_pending: bool,
    recovery_redraw: RecoveryRedraw,
    renderer: Option<RendererDiagnosticState>,
}

impl SurfaceRestore {
    fn defer(&mut self) {
        self.pending = true;
    }

    fn take_if_drawable(&mut self, size: PhysicalSize<u32>) -> bool {
        if size.width == 0 || size.height == 0 {
            return false;
        }
        std::mem::take(&mut self.pending)
    }
}

fn short_cwd(uri: &str) -> Option<String> {
    if !uri.get(..7)?.eq_ignore_ascii_case("file://") {
        return None;
    }
    let (_, path) = uri[7..].split_once('/')?;
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = (bytes.next()? as char).to_digit(16)?;
            let low = (bytes.next()? as char).to_digit(16)?;
            decoded.push((high * 16 + low) as u8);
        } else {
            decoded.push(byte);
        }
    }
    let path = String::from_utf8(decoded).ok()?;
    let segments: Vec<_> = path
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty() && *segment != "." && *segment != "..")
        .collect();
    (!segments.is_empty()).then(|| segments[segments.len().saturating_sub(2)..].join("/"))
}

fn display_application(name: &str) -> Option<String> {
    let name = name.trim().rsplit(['/', '\\']).next()?.trim();
    let name = name
        .get(..name.len().saturating_sub(4))
        .filter(|_| name.to_ascii_lowercase().ends_with(".exe"))
        .unwrap_or(name);
    if name.is_empty() {
        return None;
    }
    Some(
        if name.eq_ignore_ascii_case("pwsh") || name.eq_ignore_ascii_case("powershell") {
            "PowerShell".into()
        } else {
            name.into()
        },
    )
}

fn tab_picker_label(tab: &Tab, terminal: Option<&TerminalState>, index: usize) -> String {
    if let Some(title) = &tab.custom_title {
        return title.clone();
    }
    let cwd = terminal
        .and_then(TerminalState::working_directory_uri)
        .and_then(short_cwd);
    let startup_program = tab.panes().into_iter().find_map(|pane| {
        (pane.id == tab.active_pane)
            .then_some(pane.startup)
            .and_then(|startup| {
                if let SessionDefinition::Command { program, .. } = startup {
                    program.to_str().map(str::to_owned)
                } else {
                    None
                }
            })
    });
    let app = terminal
        .and_then(TerminalState::shell_title)
        .and_then(display_application)
        .or_else(|| startup_program.as_deref().and_then(display_application));
    match (cwd, app) {
        (Some(cwd), Some(app)) => format!("{cwd}  {app}"),
        (Some(cwd), None) => cwd,
        (None, Some(app)) => app,
        (None, None) => format!("Terminal {}", index + 1),
    }
}

impl Default for Application {
    fn default() -> Self {
        let _state_stage = startup_stage("application-default-state");
        let workspace = Workspace::default();
        let active_runtime_pane = workspace.active_pane();
        let config = Config::default();
        let font_size = config.font.size;
        let mut terminal =
            TerminalState::new(TerminalDimensions::new(80, 24).expect("valid default"));
        set_terminal_theme_colors(&mut terminal, &config.theme);
        if std::env::var_os("TERMINAL_RENDERER_VISUAL_SMOKE").is_some_and(|value| value == "1") {
            populate_visual_smoke_state(&mut terminal);
        }
        Self {
            chrome: window_chrome::Interaction::default(),
            throughput: throughput::enabled().then(throughput::Stats::default),
            window_effects: None,
            window: None,
            renderer: None,
            startup_presentation: StartupPresentation::default(),
            startup_redraw_requested: false,
            parser: TerminalParser::with_osc52_policy(Osc52Policy::Deny),
            terminal,
            pty: None,
            pending_startup_command: None,
            file_hint_shell: FileHintShell::default(),
            inherited_cwd: None,
            workspace,
            active_runtime_pane,
            inactive_panes: HashMap::new(),
            workspace_loaded: false,
            pty_wake_proxy: None,
            pty_wake_pending: Arc::new(AtomicBool::new(false)),
            pty_drain_deferred: false,
            pty_drain_cursor: 0,
            exited_panes: HashSet::new(),
            session_exit_requested: false,
            frame: FrameState::default(),
            hud: None,
            occluded: false,
            dpi_size_sync: PhysicalSizeSync::default(),
            pending_resize: PendingResize::default(),
            surface_restore: SurfaceRestore::default(),
            recovery_redraw: RecoveryRedraw::default(),
            fullscreen: FullscreenTransition::default(),
            last_diagnostic_state: None,
            wheel_remainder: 0.0,
            alternate_scroll_remainder: 0.0,
            mouse_wheel_remainder: 0.0,
            pointer_position: None,
            cursor_icon: None,
            pressed_mouse_button: None,
            selection_dragging: false,
            scrollbar_drag: None,
            scrollbar_click_held: false,
            scrollbar_hover: None,
            selection_click: None,
            selection_edge: None,
            target_click_held: false,
            pending_target: None,
            modifiers: ModifiersState::empty(),
            config,
            base_font_size: font_size,
            font_size,
            config_path: config_path(),
            config_watcher: None,
            saved_workspaces_path: app_storage_directory().join("workspaces.toml"),
            project_root_override: None,
            execute: None,
            palette: None,
            tab_picker: None,
            saved_workspace_picker: None,
            workspace_name: None,
            pane_startup_command_prompt: None,
            workspace_confirmation: None,
            window_close_confirmation: None,
            window_close_keys_held: HashSet::new(),
            workspace_notice: None,
            unseen_tab_activity: HashSet::new(),
            activity_frame: 0,
            activity_deadline: None,
            cursor_blink: CursorBlink::default(),
            window_focused: true,
            search: None,
            url_hints: None,
            file_hints: None,
            url_click: None,
            hint_keys_held: HashSet::new(),
            copy_mode_keys_held: HashSet::new(),
            copy_confirmation_until: None,
            keyboard: keyboard::KeyboardState::default(),
            tab_rename: None,
        }
    }
}

/// Creates deterministic content for manual renderer acceptance checks only.
fn populate_visual_smoke_state(terminal: &mut TerminalState) {
    terminal.set_background_color(CellColor::Rgb {
        red: 20,
        green: 55,
        blue: 120,
    });
    terminal.set_foreground_color(CellColor::Rgb {
        red: 245,
        green: 245,
        blue: 245,
    });
    print_smoke_text(terminal, "GLYPHS  background");
    terminal.line_feed();
    terminal.carriage_return();

    terminal.set_background_color(CellColor::Rgb {
        red: 85,
        green: 25,
        blue: 100,
    });
    terminal.set_foreground_color(CellColor::Rgb {
        red: 40,
        green: 235,
        blue: 100,
    });
    terminal.set_underline_style(UnderlineStyle::Enabled);
    print_smoke_text(terminal, "UNDERLINE  decoration");
    terminal.set_underline_style(UnderlineStyle::Disabled);
    terminal.line_feed();
    terminal.carriage_return();

    terminal.set_background_color(CellColor::Default);
    terminal.set_foreground_color(CellColor::Rgb {
        red: 240,
        green: 200,
        blue: 80,
    });
    print_smoke_text(terminal, "wide: 界   combining: e\u{301}");
}

fn apply_shader(renderer: &mut Renderer, path: Option<&std::path::Path>) {
    let result = match path.and_then(std::path::Path::to_str) {
        None => renderer.set_custom_shader(None),
        Some("crt") => renderer.set_custom_shader(Some(include_str!("../../../shaders/crt.wgsl"))),
        Some("scanlines") => {
            renderer.set_custom_shader(Some(include_str!("../../../shaders/scanlines.wgsl")))
        }
        Some("glow") => {
            renderer.set_custom_shader(Some(include_str!("../../../shaders/glow.wgsl")))
        }
        Some(file) => read_shader(std::path::Path::new(file))
            .and_then(|source| renderer.set_custom_shader(Some(&source))),
    };
    if let Err(error) = result {
        eprintln!("Could not load custom shader {path:?}: {error}");
    }
}

fn read_shader(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    const LIMIT: u64 = 256 * 1024;
    if !path.is_file() {
        return Err("expected a regular WGSL file".into());
    }
    let mut source = String::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_string(&mut source))
        .map_err(|e| e.to_string())?;
    if source.len() as u64 > LIMIT {
        return Err("shader exceeds 256 KiB".into());
    }
    Ok(source)
}

fn configured_cursor_style(config: &Config) -> terminal_core::CursorStyle {
    terminal_core::CursorStyle {
        shape: match config.cursor.shape {
            terminal_config::CursorShape::Block => terminal_core::CursorShape::Block,
            terminal_config::CursorShape::Beam => terminal_core::CursorShape::Beam,
            terminal_config::CursorShape::Underline => terminal_core::CursorShape::Underline,
        },
        blinking: config.cursor.blinking,
    }
}

fn print_smoke_text(terminal: &mut TerminalState, text: &str) {
    for character in text.chars() {
        terminal
            .print_character(character)
            .expect("visual smoke text is printable");
    }
}

fn queue_pty_write(pty: Option<&PtyWorker>, bytes: Vec<u8>) -> bool {
    let Some(pty) = pty else {
        return false;
    };
    if let Err(error) = pty.write(bytes) {
        eprintln!("could not write local shell input: {error}");
        false
    } else {
        true
    }
}

fn issue_startup_command_if_ready(
    pending: &mut Option<String>,
    terminal: &TerminalState,
    pty: Option<&PtyWorker>,
) -> bool {
    if pty.is_none() {
        return false;
    }
    dispatch_startup_command(pending, terminal, |input| queue_pty_write(pty, input))
}

fn dispatch_startup_command(
    pending: &mut Option<String>,
    terminal: &TerminalState,
    write: impl FnOnce(Vec<u8>) -> bool,
) -> bool {
    if terminal.shell_prompt_version() == 0 {
        return false;
    }
    let Some(command) = pending.as_ref() else {
        return false;
    };
    let mut input = command.as_bytes().to_vec();
    input.push(b'\r');
    if write(input) {
        pending.take();
        true
    } else {
        false
    }
}

fn queue_terminal_input(
    terminal: &mut TerminalState,
    bytes: Vec<u8>,
    write: impl FnOnce(Vec<u8>) -> bool,
) -> (bool, bool) {
    let input = terminal_core::CommandInput::classify(&bytes);
    if bytes.is_empty() || !write(bytes) {
        return (false, false);
    }
    terminal.record_command_input(input);
    (true, terminal.return_to_live_viewport())
}

impl Application {
    fn snapshot_workspace(&self) -> WorkspaceDefinition {
        let mut definition = self.workspace.definition();
        for (tab, saved_tab) in self.workspace.tabs().iter().zip(&mut definition.tabs) {
            let roots: Vec<_> = tab
                .pane_ids()
                .map(|pane_id| {
                    let terminal = if pane_id == self.active_runtime_pane {
                        Some(&self.terminal)
                    } else {
                        self.inactive_panes
                            .get(&pane_id)
                            .map(|runtime| &runtime.terminal)
                    };
                    let inherited = if pane_id == self.active_runtime_pane {
                        self.inherited_cwd.as_ref()
                    } else {
                        self.inactive_panes
                            .get(&pane_id)
                            .and_then(|runtime| runtime.inherited_cwd.as_ref())
                    };
                    terminal
                        .filter(|_| self.config.terminal.inherit_cwd)
                        .and_then(TerminalState::working_directory_uri)
                        .and_then(local_cwd_from_osc7)
                        .or_else(|| {
                            self.workspace
                                .pane_launch(pane_id)
                                .and_then(|(root, _)| root)
                        })
                        .or_else(|| inherited.cloned())
                })
                .collect();
            apply_pane_roots(&mut saved_tab.layout, &mut roots.into_iter());
        }
        definition
    }

    fn save_workspace(&mut self, name: String) {
        let result = (|| -> Result<(), String> {
            let mut store = SavedWorkspaces::load(&self.saved_workspaces_path)?;
            store.save(name, self.snapshot_workspace())?;
            store.write(&self.saved_workspaces_path)
        })();
        if let Err(error) = result {
            self.workspace_notice = Some(format!("Could not save workspace: {error}"));
        }
        self.invalidate_frame();
    }

    fn open_saved_workspace_picker(&mut self, mode: SavedPickerMode) {
        match SavedWorkspaces::load(&self.saved_workspaces_path) {
            Ok(store) => {
                let entries = store
                    .workspaces
                    .into_iter()
                    .map(|item| PaletteEntry {
                        action: PaletteAction::SavedWorkspace(item.name.clone()),
                        name: item.name,
                    })
                    .collect();
                self.saved_workspace_picker = Some((Palette::from_entries(entries, 0), mode));
            }
            Err(error) => {
                self.workspace_notice = Some(format!("Could not read saved workspaces: {error}"))
            }
        }
        self.invalidate_frame();
    }

    fn open_saved_workspace(&mut self, name: &str) {
        let result = (|| -> Result<Workspace, String> {
            let store = SavedWorkspaces::load(&self.saved_workspaces_path)?;
            let item = store
                .workspaces
                .iter()
                .find(|item| item.name == name)
                .ok_or("saved workspace no longer exists")?;
            Workspace::from_definition(&item.definition).map_err(|error| error.to_string())
        })();
        match result {
            Ok(workspace) => {
                self.exited_panes.clear();
                self.pty.take();
                self.pending_startup_command = None;
                self.file_hint_shell = FileHintShell::default();
                self.inherited_cwd = None;
                self.inactive_panes.clear();
                let dimensions = self.terminal.dimensions();
                self.keyboard.clear();
                self.terminal = TerminalState::new(dimensions);
                set_terminal_theme_colors(&mut self.terminal, &self.config.theme);
                self.parser = TerminalParser::with_osc52_policy(Osc52Policy::Deny);
                let active = workspace.active_pane();
                self.inactive_panes = workspace
                    .pane_ids()
                    .filter(|&id| id != active)
                    .map(|id| (id, PaneRuntime::new(dimensions, &self.config.theme)))
                    .collect();
                self.workspace = workspace;
                self.active_runtime_pane = active;
                self.search = None;
                self.unseen_tab_activity.clear();
                self.pty_wake_pending.store(false, Ordering::Release);
                self.pty_drain_deferred = false;
                self.pty_drain_cursor = 0;
                if let Some(size) = self.window.as_ref().map(|window| window.inner_size()) {
                    self.resize_terminal_to_viewport(size);
                }
                self.start_local_shell();
                self.update_workspace_title();
                self.invalidate_frame();
            }
            Err(error) => {
                self.workspace_notice = Some(format!("Could not open workspace: {error}"));
                self.invalidate_frame();
            }
        }
    }

    fn delete_saved_workspace(&mut self, name: &str) {
        let result = (|| -> Result<(), String> {
            let mut store = SavedWorkspaces::load(&self.saved_workspaces_path)?;
            if !store.delete(name) {
                return Err("saved workspace no longer exists".into());
            }
            store.write(&self.saved_workspaces_path)
        })();
        if let Err(error) = result {
            self.workspace_notice = Some(format!("Could not delete workspace: {error}"));
        }
        self.invalidate_frame();
    }

    fn with_pty_wake_proxy(pty_wake_proxy: EventLoopProxy<PtyWake>, cli: CliOptions) -> Self {
        let state_stage = startup_stage("application-state-and-paths");
        let mut app = Self {
            pty_wake_proxy: Some(pty_wake_proxy.clone()),
            config_path: cli.workspace.unwrap_or_else(config_path),
            project_root_override: cli.project_root,
            execute: cli.execute,
            ..Self::default()
        };
        drop(state_stage);
        startup_milestone("terminal-state-created");
        app.reload_config();
        startup_milestone("config-loaded");
        app.config_watcher = Some(ConfigWatcher::spawn(
            app.config_path.clone(),
            Duration::from_millis(500),
            move || pty_wake_proxy.send_event(PtyWake::ConfigChanged).is_ok(),
        ));
        app
    }

    fn reload_config(&mut self) {
        let config_stage = startup_stage("config-read-parse");
        let next = Config::load_or_default(&self.config_path);
        drop(config_stage);
        match next {
            Ok(mut config) => {
                if let Some(root) = &self.project_root_override {
                    config.workspace.project_root = Some(root.clone());
                }
                if !self.workspace_loaded {
                    startup_milestone("workspace-restore-begin");
                    if self.execute.is_some() {
                        // Desktop commands must not inherit configured layouts or startup
                        // input. Relative arguments resolve against the caller's directory.
                        let definition = WorkspaceDefinition {
                            project_root: self
                                .project_root_override
                                .clone()
                                .or_else(|| std::env::current_dir().ok()),
                            ..WorkspaceDefinition::default()
                        };
                        self.load_workspace(&definition);
                    } else {
                        self.load_workspace(&config.workspace);
                    }
                    startup_milestone("workspace-restore-end");
                    self.workspace_loaded = true;
                }
                if !config.terminal.inherit_cwd {
                    self.inherited_cwd = None;
                    for runtime in self.inactive_panes.values_mut() {
                        runtime.inherited_cwd = None;
                    }
                }
                if let Some(renderer) = &mut self.renderer
                    && (config.window.custom_shader.is_some()
                        || self.config.window.custom_shader.is_some())
                {
                    apply_shader(renderer, config.window.custom_shader.as_deref());
                    self.invalidate_frame();
                }
                if config.font.ligatures != self.config.font.ligatures {
                    self.invalidate_frame();
                }
                if config.window != self.config.window {
                    if config.window.blur != self.config.window.blur
                        && let Some(effects) = self.window_effects.as_mut()
                    {
                        effects.set_blur(config.window.blur);
                    }
                    if let Some(renderer) = self.renderer.as_mut() {
                        renderer.set_background_opacity(config.window.opacity);
                        renderer.set_transparent_background_colors(
                            config.window.transparent_background_colors,
                        );
                    }
                    self.invalidate_frame();
                }
                if config.theme != self.config.theme {
                    self.apply_terminal_theme(&config.theme);
                }
                if config.cursor != self.config.cursor {
                    let cursor_style = configured_cursor_style(&config);
                    self.terminal.set_cursor_style_default(cursor_style);
                    for pane in self.inactive_panes.values_mut() {
                        pane.terminal.set_cursor_style_default(cursor_style);
                    }
                    self.cursor_blink = CursorBlink::default();
                    if let Some(renderer) = self.renderer.as_mut() {
                        renderer.set_cursor_blink_visible(true);
                    }
                    self.invalidate_frame();
                }
                if self.renderer.is_none() {
                    self.base_font_size = config.font.size;
                    self.font_size = config.font.size;
                }
                self.config = config;
            }
            Err(error) => eprintln!("config reload rejected; keeping last valid config: {error}"),
        }
    }

    fn apply_terminal_theme(&mut self, theme: &Theme) {
        set_terminal_theme_colors(&mut self.terminal, theme);
        for pane in self.inactive_panes.values_mut() {
            set_terminal_theme_colors(&mut pane.terminal, theme);
        }
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.set_theme(render_theme(theme));
        }
        self.invalidate_frame();
    }

    fn load_workspace(&mut self, definition: &WorkspaceDefinition) {
        let _workspace_stage = startup_stage("workspace-model-and-runtimes");
        let workspace = Workspace::from_definition(definition).expect("validated workspace config");
        self.exited_panes.clear();
        self.pending_startup_command = None;
        self.file_hint_shell = FileHintShell::default();
        self.inherited_cwd = None;
        let active = workspace.active_pane();
        let dimensions = self.terminal.dimensions();
        self.inactive_panes = workspace
            .pane_ids()
            .filter(|&id| id != active)
            .map(|id| (id, PaneRuntime::new(dimensions, &self.config.theme)))
            .collect();
        let cursor_style = configured_cursor_style(&self.config);
        for pane in self.inactive_panes.values_mut() {
            pane.terminal.set_cursor_style_default(cursor_style);
        }
        self.terminal.set_cursor_style_default(cursor_style);
        self.workspace = workspace;
        self.active_runtime_pane = active;
        self.update_workspace_title();
    }

    fn content_rect(&self, size: PhysicalSize<u32>) -> PaneRect {
        let height = self.window.as_ref().map_or(0, |window| {
            window_chrome::height(window.scale_factor(), window.fullscreen().is_some())
        });
        window_chrome::content_rect(size, height)
    }

    fn handle_chrome_mouse(
        &mut self,
        event_loop: &ActiveEventLoop,
        state: ElementState,
        button: MouseButton,
    ) -> bool {
        if self.selection_dragging
            || self.scrollbar_click_held
            || self.target_click_held
            || self.pressed_mouse_button.is_some()
        {
            return false;
        }
        let hit = self.chrome_hit();
        if button != MouseButton::Left {
            return hit.is_some() || self.chrome.held;
        }
        if state == ElementState::Released && self.chrome.held {
            self.chrome.held = false;
            let pressed = self.chrome.pressed.take();
            if let (Some(control), Some(window_chrome::Hit::Control(released))) = (pressed, hit)
                && control == released
                && let Some(window) = &self.window
            {
                match control {
                    0 => {
                        if self.request_window_close() {
                            event_loop.exit();
                        }
                    }
                    1 => window.set_maximized(!window.is_maximized()),
                    _ => window.set_minimized(true),
                }
            }
            self.invalidate_frame();
            return true;
        }
        if state == ElementState::Pressed && !self.selection_dragging && !self.scrollbar_click_held
        {
            let Some(hit) = hit else {
                return false;
            };
            self.chrome.held = true;
            if let Some(window) = &self.window {
                match hit {
                    window_chrome::Hit::Control(control) => self.chrome.pressed = Some(control),
                    window_chrome::Hit::Drag => {
                        if self.chrome.double_click(
                            Instant::now(),
                            self.pointer_position.unwrap(),
                            window.scale_factor(),
                        ) {
                            window.set_maximized(!window.is_maximized());
                        } else if let Err(error) = window.drag_window() {
                            eprintln!("could not drag window: {error}");
                        }
                    }
                    window_chrome::Hit::Resize(direction) => {
                        if let Err(error) = window.drag_resize_window(direction) {
                            eprintln!("could not resize window: {error}");
                        }
                    }
                }
            }
            self.invalidate_frame();
            return true;
        }
        hit.is_some() && !self.selection_dragging && !self.scrollbar_click_held
    }

    fn chrome_hit(&self) -> Option<window_chrome::Hit> {
        let window = self.window.as_ref()?;
        window_chrome::hit(
            self.pointer_position?,
            window.inner_size(),
            window.scale_factor(),
            window.is_maximized(),
            window.fullscreen().is_some(),
        )
    }

    fn title_bar_path(&self) -> String {
        self.terminal
            .working_directory_uri()
            .and_then(short_cwd)
            .unwrap_or_else(|| "Working directory unavailable".into())
    }

    fn custom_title_bar(&self) -> Option<terminal_renderer::TitleBar> {
        let window = self.window.as_ref()?;
        if window.fullscreen().is_some() {
            return None;
        }
        Some(terminal_renderer::TitleBar {
            path: self.title_bar_path(),
            hovered_control: self.chrome.hovered,
            pressed_control: self
                .chrome
                .pressed
                .filter(|control| Some(*control) == self.chrome.hovered),
            maximized: window.is_maximized(),
        })
    }

    fn update_workspace_title(&self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        window.set_title(&self.workspace_window_title());
    }

    fn workspace_window_title(&self) -> String {
        let tab = self.workspace.active_tab();
        let pane_count = tab.pane_count();
        if self.workspace.tabs().len() == 1
            && pane_count == 1
            && tab.custom_title.is_none()
            && self.terminal.shell_title().is_none()
        {
            "Terminal".to_owned()
        } else {
            let pane_index = tab.pane_ids().position(|id| id == tab.active_pane).unwrap() + 1;
            format!(
                "Terminal — {} ({}/{}) — Pane {}/{}",
                self.active_tab_title(),
                self.workspace.active_tab_index() + 1,
                self.workspace.tabs().len(),
                pane_index,
                pane_count,
            )
        }
    }

    fn active_tab_title(&self) -> String {
        let tab = self.workspace.active_tab();
        if let Some(title) = &tab.custom_title {
            return title.clone();
        }
        self.terminal
            .shell_title()
            .map(normalize_window_title)
            .unwrap_or_else(|| tab.display_title().to_owned())
    }

    fn activate_pane(&mut self, next: PaneId) {
        self.unseen_tab_activity
            .remove(&self.workspace.active_tab().id);
        let current = self.active_runtime_pane;
        if current == next {
            return;
        }
        self.exit_copy_mode();
        self.search = None;
        self.url_hints = None;
        self.file_hints = None;
        self.url_click = None;
        let next_runtime = self
            .inactive_panes
            .remove(&next)
            .expect("workspace pane has runtime");
        let old = PaneRuntime {
            parser: std::mem::replace(&mut self.parser, next_runtime.parser),
            terminal: std::mem::replace(&mut self.terminal, next_runtime.terminal),
            pty: std::mem::replace(&mut self.pty, next_runtime.pty),
            pending_startup_command: std::mem::replace(
                &mut self.pending_startup_command,
                next_runtime.pending_startup_command,
            ),
            file_hint_shell: std::mem::replace(
                &mut self.file_hint_shell,
                next_runtime.file_hint_shell,
            ),
            inherited_cwd: std::mem::replace(&mut self.inherited_cwd, next_runtime.inherited_cwd),
        };
        self.inactive_panes.insert(current, old);
        self.keyboard.clear();
        self.active_runtime_pane = next;
        if let Some(renderer) = &mut self.renderer {
            renderer.reset_motion();
        }
        self.selection_dragging = false;
        self.scrollbar_drag = None;
        self.scrollbar_click_held = false;
        self.scrollbar_hover = None;
        self.selection_click = None;
        self.selection_edge = None;
        self.pressed_mouse_button = None;
        self.wheel_remainder = 0.0;
        self.alternate_scroll_remainder = 0.0;
        self.mouse_wheel_remainder = 0.0;
        self.update_workspace_title();
        if self.workspace.active_tab().is_zoomed()
            && let Some(size) = self.window.as_ref().map(|window| window.inner_size())
        {
            self.resize_terminal_to_viewport(size);
        }
        self.invalidate_frame();
    }

    fn create_pane(&mut self, axis: Option<SplitAxis>) {
        self.create_pane_at_root(axis, None);
    }

    fn create_pane_at_root(&mut self, axis: Option<SplitAxis>, root: Option<PathBuf>) {
        emit_diagnostic(format_args!("app event=pane-create-start axis={axis:?}"));
        let new_pane = match axis {
            Some(axis) => self.workspace.split_active_at_root(axis, root),
            None => match root {
                Some(root) => self.workspace.new_tab_at_root(Some(root)),
                None => self.workspace.new_tab(),
            },
        };
        emit_diagnostic(format_args!(
            "app event=pane-workspace-created pane={new_pane:?}"
        ));
        let mut runtime = PaneRuntime::new(self.terminal.dimensions(), &self.config.theme);
        if self.config.terminal.inherit_cwd
            && self
                .workspace
                .pane_launch(new_pane)
                .is_some_and(|(root, _)| root.is_none())
        {
            // The active runtime still belongs to the source pane until activate_pane.
            runtime.inherited_cwd = self
                .terminal
                .working_directory_uri()
                .and_then(local_cwd_from_osc7)
                .filter(|path| path.is_dir());
        }
        self.inactive_panes.insert(new_pane, runtime);
        emit_diagnostic(format_args!(
            "app event=pane-runtime-created pane={new_pane:?}"
        ));
        if let Some(size) = self.window.as_ref().map(|window| window.inner_size()) {
            self.resize_terminal_to_viewport(size);
        }
        self.start_local_shell();
        // Native PTY startup can prevent an earlier queued redraw from being
        // delivered. Request a fresh frame after it finishes.
        self.frame.rearm();
        self.activate_pane(new_pane);
        emit_diagnostic(format_args!("app event=pane-activated pane={new_pane:?}"));
        emit_diagnostic(format_args!(
            "app event=pane-create-complete pane={new_pane:?}"
        ));
    }

    fn close_pane(&mut self) {
        self.remove_pane(self.workspace.active_pane());
    }

    fn remove_pane(&mut self, pane: PaneId) {
        let Some(closing_tab) = self
            .workspace
            .tabs()
            .iter()
            .find(|tab| tab.contains_pane(pane))
            .map(|tab| tab.id)
        else {
            return;
        };
        if let Some(closed) = self.workspace.close_pane(pane) {
            if !self
                .workspace
                .tabs()
                .iter()
                .any(|tab| tab.id == closing_tab)
            {
                self.unseen_tab_activity.remove(&closing_tab);
            }
            let next = self.workspace.active_pane();
            self.activate_pane(next);
            self.inactive_panes.remove(&closed);
            if let Some(size) = self.window.as_ref().map(|window| window.inner_size()) {
                self.resize_terminal_to_viewport(size);
            }
            self.update_workspace_title();
            self.invalidate_frame();
        }
    }

    fn close_exited_panes(&mut self) {
        // The diagnostic workload owns its EOF/exit/final-frame completion.
        if self
            .throughput
            .as_ref()
            .is_some_and(|stats| stats.workload.is_some())
        {
            return;
        }
        if self.exited_panes.is_empty() {
            return;
        }
        // Removal follows the drain so queued events retain their original owner.
        // Workspace ordering makes simultaneous exits deterministic.
        let exited = std::mem::take(&mut self.exited_panes);
        let pane_ids: Vec<_> = self.workspace.pane_ids().collect();
        for pane_id in pane_ids {
            if !exited.contains(&pane_id) || self.session_exit_requested {
                continue;
            }
            if self.workspace.pane_count() == 1 {
                self.session_exit_requested = true;
                self.pending_startup_command = None;
                self.file_hint_shell = FileHintShell::default();
                self.inherited_cwd = None;
                self.pty.take();
                emit_diagnostic(format_args!("app event=last-shell-exited"));
            } else {
                self.remove_pane(pane_id);
            }
        }
    }

    fn dispatch_command(&mut self, command: Command) {
        self.url_hints = None;
        self.file_hints = None;
        self.url_click = None;
        if !matches!(command, Command::ToggleCopyMode | Command::Copy) {
            self.exit_copy_mode();
        }
        match command {
            Command::ToggleCopyMode => {
                if !self.exit_copy_mode() && self.terminal.active_screen() == ScreenKind::Primary {
                    self.prepare_panel_input();
                    self.search = None;
                    self.selection_click = None;
                    if self.terminal.enter_copy_mode() {
                        self.invalidate_frame();
                    }
                }
            }
            Command::OpenUrlHints => {
                self.prepare_panel_input();
                self.search = None;
                self.url_hints = url_hints::Session::new(&self.terminal);
                self.invalidate_frame();
            }
            Command::OpenFileHints => self.start_file_hints(),
            Command::SelectLeft
            | Command::SelectRight
            | Command::SelectWordLeft
            | Command::SelectWordRight => {
                let right = matches!(command, Command::SelectRight | Command::SelectWordRight);
                let word = matches!(command, Command::SelectWordLeft | Command::SelectWordRight);
                if terminal_owns_selection_shortcuts(
                    self.terminal.active_screen(),
                    *self.terminal.input_modes(),
                ) {
                    if self.terminal.extend_keyboard_selection(right, word) {
                        self.invalidate_frame();
                    }
                } else {
                    self.write_terminal_input(terminal_cursor_key_input(
                        *self.terminal.input_modes(),
                        if right {
                            CursorKey::Right
                        } else {
                            CursorKey::Left
                        },
                        self.modifiers,
                    ));
                }
            }
            Command::Copy => self.copy_selection(terminal_platform::write_clipboard),
            Command::CopyLastOutput => self.copy_last_output(terminal_platform::write_clipboard),
            Command::Paste => match terminal_platform::read_clipboard(2 * 1024 * 1024) {
                Ok(text) => {
                    self.paste_text(&text);
                }
                Err(error) => eprintln!("could not paste clipboard text: {error}"),
            },
            Command::PageUp | Command::PageDown | Command::PreviousPrompt | Command::NextPrompt => {
                let changed = match command {
                    Command::PageUp => self.terminal.page_up(),
                    Command::PageDown => self.terminal.page_down(),
                    Command::PreviousPrompt => self.terminal.previous_prompt(),
                    _ => self.terminal.next_prompt(),
                };
                if changed {
                    self.invalidate_frame();
                }
            }
            Command::IncreaseFontSize | Command::DecreaseFontSize | Command::ResetFontSize => {
                if let Some(size) =
                    font_size_for_command(command, self.font_size, self.base_font_size)
                {
                    self.set_font_size(size);
                }
            }
            Command::ToggleDeveloperHud => {
                self.hud = self
                    .hud
                    .is_none()
                    .then(|| developer_hud::Hud::new(Instant::now()));
                if let Some(renderer) = &mut self.renderer {
                    renderer.set_developer_hud(None);
                }
                self.invalidate_frame();
            }
            Command::OpenPalette => {
                self.prepare_panel_input();
                self.palette = Some(Palette::with_projects(&self.config.projects));
                self.invalidate_frame();
            }
            Command::OpenTabPicker => {
                self.prepare_panel_input();
                let entries = self
                    .workspace
                    .tabs()
                    .iter()
                    .enumerate()
                    .map(|(index, tab)| {
                        let terminal = if tab.active_pane == self.active_runtime_pane {
                            Some(&self.terminal)
                        } else {
                            self.inactive_panes
                                .get(&tab.active_pane)
                                .map(|runtime| &runtime.terminal)
                        };
                        PaletteEntry {
                            action: PaletteAction::SwitchTab(index),
                            name: tab_picker_label(tab, terminal, index),
                        }
                    })
                    .collect();
                self.tab_picker = Some(Palette::from_entries(
                    entries,
                    self.workspace.active_tab_index(),
                ));
                self.invalidate_frame();
            }
            Command::SaveCurrentWorkspace => {
                self.workspace_name = Some(String::new());
                self.invalidate_frame();
            }
            Command::SetPaneStartupCommand => {
                if !matches!(
                    self.workspace.pane_launch(self.workspace.active_pane()),
                    Some((_, SessionDefinition::LocalShell))
                ) {
                    self.workspace_notice =
                        Some("Startup commands require a local-shell pane".into());
                    self.invalidate_frame();
                    return;
                }
                self.pane_startup_command_prompt = Some(
                    self.workspace
                        .focused_pane_startup_command()
                        .unwrap_or("")
                        .to_owned(),
                );
                self.invalidate_frame();
            }
            Command::ClearPaneStartupCommand => {
                self.workspace.set_focused_pane_startup_command(None);
                self.invalidate_frame();
            }
            Command::OpenWorkspacePicker => self.open_saved_workspace_picker(SavedPickerMode::Open),
            Command::DeleteWorkspace => self.open_saved_workspace_picker(SavedPickerMode::Delete),
            Command::OpenTarget => {
                if let Some(uri) = self.pending_target.take()
                    && commands::allowed_target(&uri)
                    && let Err(error) = terminal_platform::open_url(&uri)
                {
                    eprintln!("could not open terminal target: {error}");
                }
            }
            Command::NewTab => self.create_pane(None),
            Command::SplitHorizontal => self.create_pane(Some(SplitAxis::Horizontal)),
            Command::SplitVertical => self.create_pane(Some(SplitAxis::Vertical)),
            Command::NextTab => {
                let next = self.workspace.focus_tab(1);
                self.activate_pane(next);
            }
            Command::PreviousTab => {
                let next = self.workspace.focus_tab(-1);
                self.activate_pane(next);
            }
            Command::NextPane => {
                let next = self.workspace.focus_pane(1);
                self.activate_pane(next);
            }
            Command::PreviousPane => {
                let next = self.workspace.focus_pane(-1);
                self.activate_pane(next);
            }
            Command::ResizePaneLeft
            | Command::ResizePaneRight
            | Command::ResizePaneUp
            | Command::ResizePaneDown => {
                let Some((size, metrics)) = self
                    .window
                    .as_ref()
                    .zip(self.renderer.as_ref())
                    .map(|(window, renderer)| (window.inner_size(), renderer.cell_metrics()))
                else {
                    return;
                };
                let (direction, step, minimum) = match command {
                    Command::ResizePaneLeft => (
                        PaneDirection::Left,
                        metrics.width() * 2,
                        metrics.width() * 10,
                    ),
                    Command::ResizePaneRight => (
                        PaneDirection::Right,
                        metrics.width() * 2,
                        metrics.width() * 10,
                    ),
                    Command::ResizePaneUp => {
                        (PaneDirection::Up, metrics.height(), metrics.height() * 3)
                    }
                    Command::ResizePaneDown => {
                        (PaneDirection::Down, metrics.height(), metrics.height() * 3)
                    }
                    _ => unreachable!(),
                };
                if self.workspace.resize_focused_pane(
                    direction,
                    self.content_rect(size),
                    step,
                    minimum,
                ) {
                    self.resize_terminal_to_viewport(size);
                    self.invalidate_frame();
                }
            }
            Command::FocusPaneLeft
            | Command::FocusPaneRight
            | Command::FocusPaneUp
            | Command::FocusPaneDown => {
                if let Some(size) = self.window.as_ref().map(|window| window.inner_size()) {
                    let direction = match command {
                        Command::FocusPaneLeft => PaneDirection::Left,
                        Command::FocusPaneRight => PaneDirection::Right,
                        Command::FocusPaneUp => PaneDirection::Up,
                        Command::FocusPaneDown => PaneDirection::Down,
                        _ => unreachable!(),
                    };
                    if let Some(next) = self
                        .workspace
                        .focus_pane_direction(direction, self.content_rect(size))
                    {
                        self.activate_pane(next);
                    }
                }
            }
            Command::TogglePaneZoom => {
                self.workspace.toggle_zoom();
                if let Some(size) = self.window.as_ref().map(|window| window.inner_size()) {
                    self.resize_terminal_to_viewport(size);
                }
                self.invalidate_frame();
            }
            Command::ClosePane => self.close_pane(),
            Command::RenameTab => {
                self.tab_rename = Some(String::new());
                self.invalidate_frame();
            }
        }
    }

    fn set_font_size(&mut self, size: u16) {
        let Some(scale_factor) = self.window.as_ref().map(|window| window.scale_factor()) else {
            return;
        };
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        match renderer.set_font_size(f32::from(size), scale_factor) {
            Ok(metrics_changed) => {
                self.font_size = size;
                if metrics_changed && let Some(window) = self.window.as_ref() {
                    self.resize_terminal_to_viewport(window.inner_size());
                }
                self.invalidate_frame();
            }
            Err(error) => eprintln!("could not change terminal font size: {error}"),
        }
    }

    fn dispatch_palette_action(&mut self, action: PaletteAction) {
        match action {
            PaletteAction::Command(command) => self.dispatch_command(command),
            PaletteAction::SavedWorkspace(name) => self.open_saved_workspace(&name),
            PaletteAction::Shader(preset) => {
                self.config.window.custom_shader = preset.map(PathBuf::from);
                if let Some(renderer) = &mut self.renderer {
                    apply_shader(renderer, self.config.window.custom_shader.as_deref());
                }
                self.invalidate_frame();
            }
            PaletteAction::Theme(preset) => {
                let theme = Theme::from_preset(preset);
                self.apply_terminal_theme(&theme);
                self.config.theme = theme;
            }
            PaletteAction::ProjectTab(root) => self.create_pane_at_root(None, Some(root)),
            PaletteAction::ProjectSplit(root, axis) => {
                self.create_pane_at_root(Some(axis), Some(root));
            }
            PaletteAction::SwitchTab(index) => {
                let current = self
                    .workspace
                    .tabs()
                    .iter()
                    .position(|tab| tab.id == self.workspace.active_tab().id)
                    .unwrap_or(0);
                let pane = self.workspace.focus_tab(index as isize - current as isize);
                self.activate_pane(pane);
            }
        }
    }

    fn handle_tab_picker_key(&mut self, key: &Key, text: Option<&str>) {
        let Some(mut picker) = self.tab_picker.take() else {
            return;
        };
        let mut chosen = None;
        let mut close = false;
        match key {
            Key::Named(NamedKey::Escape) => close = true,
            Key::Named(NamedKey::Enter) => {
                chosen = picker.chosen();
                close = true;
            }
            Key::Named(NamedKey::Backspace) => picker.backspace(),
            Key::Named(NamedKey::ArrowUp) => picker.move_selection(-1),
            Key::Named(NamedKey::ArrowDown) => picker.move_selection(1),
            Key::Character(c) if c == "j" => picker.move_selection(1),
            Key::Character(c) if c == "k" => picker.move_selection(-1),
            _ if !self.modifiers.control_key()
                && !self.modifiers.alt_key()
                && !self.modifiers.super_key() =>
            {
                if let Some(text) = text {
                    picker.push_text(text);
                }
            }
            _ => {}
        }
        if !close {
            self.tab_picker = Some(picker);
        } else {
            self.activity_deadline = None;
        }
        if let Some(action) = chosen {
            self.dispatch_palette_action(action);
        }
        self.invalidate_frame();
    }

    fn record_background_output(&mut self, pane_id: PaneId) {
        let active_tab = self.workspace.active_tab().id;
        if let Some(tab_id) = self
            .workspace
            .tabs()
            .iter()
            .find(|tab| tab.id != active_tab && tab.contains_pane(pane_id))
            .map(|tab| tab.id)
            && self.unseen_tab_activity.insert(tab_id)
            && self.tab_picker.is_some()
        {
            self.invalidate_frame();
        }
    }

    fn tick_tab_activity(&mut self, now: Instant) -> Option<Instant> {
        if self.tab_picker.is_none() || self.unseen_tab_activity.is_empty() {
            self.activity_deadline = None;
            return None;
        }
        let deadline = self
            .activity_deadline
            .get_or_insert(now + Duration::from_millis(300));
        if now >= *deadline {
            self.activity_frame = (self.activity_frame + 1) % 4;
            *deadline = now + Duration::from_millis(300);
            self.invalidate_frame();
        }
        self.activity_deadline
    }

    fn handle_palette_key(&mut self, key: &Key, text: Option<&str>) {
        let Some(mut palette) = self.palette.take() else {
            return;
        };
        let mut command = None;
        let mut close = false;
        match key {
            Key::Named(NamedKey::Escape) => close = true,
            Key::Named(NamedKey::Enter) => {
                command = palette.chosen();
                close = command.is_some();
            }
            Key::Named(NamedKey::Backspace) => palette.backspace(),
            Key::Named(NamedKey::ArrowUp) => palette.move_selection(-1),
            Key::Named(NamedKey::ArrowDown) => palette.move_selection(1),
            _ if !self.modifiers.control_key()
                && !self.modifiers.alt_key()
                && !self.modifiers.super_key() =>
            {
                if let Some(text) = text {
                    palette.push_text(text);
                }
            }
            _ => {}
        }
        if !close {
            self.palette = Some(palette);
        }
        if let Some(command) = command {
            self.dispatch_palette_action(command);
        }
        self.invalidate_frame();
    }

    fn palette_panel(&self) -> Option<PalettePanel> {
        let palette = self.palette.as_ref()?;
        Some(PalettePanel {
            title: "Command Palette",
            placeholder: "Search commands…",
            empty_message: "No matching commands",
            footer: "↑↓ Navigate   Enter Run   Esc Close",
            query: palette.query().into(),
            entries: palette
                .matches()
                .iter()
                .map(|entry| entry.name.clone())
                .collect(),
            selected: palette.selected(),
            ..PalettePanel::default()
        })
    }

    fn tab_picker_panel(&self) -> Option<PalettePanel> {
        let picker = self.tab_picker.as_ref()?;
        let (entries, accent_columns) = picker
            .matches()
            .iter()
            .map(|entry| {
                let active = match &entry.action {
                    PaletteAction::SwitchTab(index) => self
                        .workspace
                        .tabs()
                        .get(*index)
                        .is_some_and(|tab| self.unseen_tab_activity.contains(&tab.id)),
                    _ => false,
                };
                let activity = if active {
                    ['|', '/', '-', '\\'][self.activity_frame]
                } else {
                    ' '
                };
                (format!("{activity} {}", entry.name), active.then_some(0))
            })
            .unzip();
        Some(PalettePanel {
            title: "Tab Picker",
            placeholder: "Search tabs…",
            empty_message: "No matching tabs",
            footer: "↑↓ / j k Navigate   Enter Select   Esc Close",
            query: picker.query().into(),
            entries,
            accent_columns,
            selected: picker.selected(),
        })
    }

    fn panel_open(&self) -> bool {
        self.window_close_confirmation.is_some()
            || self.palette.is_some()
            || self.tab_picker.is_some()
    }

    /// Returns true when the window can close immediately.
    fn request_window_close(&mut self) -> bool {
        if self.window_close_confirmation.is_some() {
            return false;
        }
        if !self.config.window.confirm_close
            || (self.workspace.tabs().len() == 1 && self.workspace.active_tab().pane_count() == 1)
        {
            return true;
        }
        self.prepare_panel_input();
        self.chrome = window_chrome::Interaction::default();
        if let Some(renderer) = &mut self.renderer {
            renderer.set_palette(None);
        }
        self.window_close_confirmation = Some(WindowCloseConfirmation::default());
        self.invalidate_frame();
        false
    }

    fn resolve_window_close(&mut self, close: bool) -> bool {
        self.window_close_confirmation = None;
        if !close {
            self.invalidate_frame();
        }
        close
    }

    fn handle_window_close_key(&mut self, key: &Key) -> bool {
        let Some(confirmation) = &mut self.window_close_confirmation else {
            return false;
        };
        match key {
            Key::Named(NamedKey::Escape) => self.resolve_window_close(false),
            Key::Named(NamedKey::Enter) => {
                let close = !confirmation.cancel_selected;
                self.resolve_window_close(close)
            }
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) => {
                confirmation.cancel_selected = !confirmation.cancel_selected;
                self.invalidate_frame();
                false
            }
            _ => false,
        }
    }

    fn handle_window_close_click(&mut self, state: ElementState) -> bool {
        let Some(confirmation) = &mut self.window_close_confirmation else {
            return false;
        };
        let entry = self.pointer_position.and_then(|position| {
            self.renderer
                .as_ref()?
                .palette_entry_at([position.x, position.y])
        });
        match state {
            ElementState::Pressed => {
                confirmation.pressed_entry = entry;
                false
            }
            ElementState::Released => {
                let pressed = confirmation.pressed_entry.take();
                if let Some(entry) = entry.filter(|entry| Some(*entry) == pressed) {
                    self.resolve_window_close(entry == 0)
                } else {
                    false
                }
            }
        }
    }

    fn window_close_panel(&self) -> Option<PalettePanel> {
        let confirmation = self.window_close_confirmation.as_ref()?;
        Some(PalettePanel {
            title: "Close Window",
            placeholder: "Close all tabs and panes?",
            entries: vec!["Close Window".into(), "Cancel".into()],
            selected: usize::from(confirmation.cancel_selected),
            footer: "↑↓ Navigate   Enter Select   Esc Cancel",
            ..PalettePanel::default()
        })
    }

    fn prepare_panel_input(&mut self) {
        self.url_hints = None;
        self.file_hints = None;
        self.url_click = None;
        if let Some(button) = self.pressed_mouse_button.take() {
            self.send_mouse_event(MouseEvent::Release(button));
        }
        self.target_click_held = false;
        self.selection_dragging = false;
        self.selection_edge = None;
        self.scrollbar_drag = None;
        self.scrollbar_click_held = false;
        self.set_scrollbar_hover(None);
    }

    fn validate_url_hints(&mut self) {
        if self
            .url_hints
            .as_ref()
            .is_some_and(|session| !session.valid(&self.terminal))
        {
            self.url_hints = None;
            self.invalidate_frame();
        }
        if self
            .file_hints
            .as_ref()
            .is_some_and(|session| !session.valid(&self.terminal))
        {
            self.file_hints = None;
            self.invalidate_frame();
        }
    }

    fn start_file_hints(&mut self) {
        self.prepare_panel_input();
        self.search = None;
        let cwd = self
            .terminal
            .working_directory_uri()
            .and_then(local_cwd_from_osc7);
        if self.file_hint_shell.requests.is_none() {
            self.workspace_notice =
                Some("File hints require an integrated Bash or Zsh session".into());
        } else if !self
            .file_hint_shell
            .ready(self.terminal.shell_prompt_version())
            || !url_hints::enabled(&self.terminal)
        {
            self.workspace_notice = Some("File hints require an empty shell prompt".into());
        } else {
            self.file_hints = file_hints::Session::new(&self.terminal, cwd.as_deref());
            if self.file_hints.is_none() {
                self.workspace_notice = Some(if cwd.is_none() {
                    "No files found. The panel's local directory is unknown".into()
                } else {
                    "No existing files found in the visible output".into()
                });
            }
        }
        self.invalidate_frame();
    }

    fn open_file_hint(&mut self, target: file_hints::Target) {
        self.file_hints = None;
        let version = self.terminal.shell_prompt_version();
        let result = (|| {
            let (Some(requests), Some(pty)) = (&self.file_hint_shell.requests, self.pty.as_ref())
            else {
                return Err("File hints require an integrated Bash or Zsh session".to_owned());
            };
            if !self.file_hint_shell.ready(version) {
                return Err("File hints require an empty shell prompt".to_owned());
            }
            if !target.path.is_file() {
                return Err(format!(
                    "File is no longer available: {}",
                    target.path.display()
                ));
            }
            requests
                .create(&target.path, target.line, target.column)
                .map_err(|error| format!("Could not prepare file hint: {error}"))?;
            // Submit an empty line so the shell consumes the request from
            // its prompt hook without echoing anything or adding history.
            if let Err(error) = pty.write_when_child_foreground(vec![b'\r']) {
                requests.cancel();
                return Err(format!("Could not open file: {error}"));
            }
            self.file_hint_shell.pending = Some(version);
            self.file_hint_shell.record_input(true, version);
            self.terminal.return_to_live_viewport();
            Ok(())
        })();
        if let Err(message) = result {
            self.workspace_notice = Some(message);
        }
        self.invalidate_frame();
    }

    fn open_hint_url(&mut self, url: &str) {
        self.url_hints = None;
        self.file_hints = None;
        self.url_click = None;
        if let Err(error) = url_hints::open_with(url, terminal_platform::open_url) {
            self.workspace_notice = Some(format!("Could not open URL: {error}"));
        }
        self.invalidate_frame();
    }

    fn terminal_command(&self, physical: PhysicalKey) -> Option<Command> {
        configured_command(&self.config, physical, self.modifiers).filter(|command| {
            if matches!(
                command,
                Command::SelectLeft
                    | Command::SelectRight
                    | Command::SelectWordLeft
                    | Command::SelectWordRight
            ) {
                return terminal_owns_selection_shortcuts(
                    self.terminal.active_screen(),
                    *self.terminal.input_modes(),
                );
            }
            match command {
                Command::OpenUrlHints | Command::OpenFileHints => {
                    url_hints::enabled(&self.terminal)
                }
                Command::CopyLastOutput
                | Command::PageUp
                | Command::PageDown
                | Command::PreviousPrompt
                | Command::NextPrompt
                | Command::ToggleCopyMode => self.terminal.active_screen() == ScreenKind::Primary,
                _ => true,
            }
        })
    }

    fn exit_copy_mode(&mut self) -> bool {
        self.copy_confirmation_until = None;
        let changed = self.terminal.exit_copy_mode();
        if changed {
            self.invalidate_frame();
        }
        changed
    }

    fn copy_last_output(
        &mut self,
        write: impl FnOnce(&str, Option<&Window>) -> std::io::Result<()>,
    ) {
        match self
            .terminal
            .last_command_output()
            .filter(|s| !s.is_empty())
        {
            Some(text) => match write(text, self.window.as_deref()) {
                Ok(()) => {
                    self.copy_confirmation_until =
                        Some(Instant::now() + Duration::from_millis(1200))
                }
                Err(error) => {
                    self.workspace_notice = Some(format!("Could not copy output: {error}"))
                }
            },
            None => self.workspace_notice = Some("No completed shell output available".into()),
        }
        self.invalidate_frame();
    }

    fn copy_selection(&mut self, write: impl FnOnce(&str, Option<&Window>) -> std::io::Result<()>) {
        let Some(text) = self.terminal.selected_text() else {
            return;
        };
        let copy_mode = self.terminal.copy_mode_active();
        if copy_mode && text.is_empty() {
            return;
        }
        match write(&text, self.window.as_deref()) {
            Ok(()) if copy_mode => {
                self.terminal.toggle_copy_mode_selection();
                self.copy_confirmation_until = Some(Instant::now() + Duration::from_millis(1200));
                self.invalidate_frame();
            }
            Ok(()) => {}
            Err(error) => eprintln!("could not copy selected text: {error}"),
        }
    }

    fn tick_copy_confirmation(&mut self, now: Instant) -> Option<Instant> {
        let deadline = self.copy_confirmation_until?;
        if now < deadline {
            return Some(deadline);
        }
        self.copy_confirmation_until = None;
        self.invalidate_frame();
        None
    }

    fn hold_copy_mode_key(&mut self, physical: PhysicalKey) {
        self.copy_mode_keys_held.insert(physical);
        self.keyboard.discard_press(physical);
    }

    fn should_forward_key_release(&mut self, physical: PhysicalKey, synthetic: bool) -> bool {
        // A focus transition can synthesize release/press for a still-held key.
        !synthetic && !self.copy_mode_keys_held.remove(&physical)
    }

    fn route_copy_mode_key(
        &mut self,
        key: &Key,
        physical: PhysicalKey,
        repeat: bool,
        synthetic: bool,
    ) -> bool {
        if synthetic {
            return self.terminal.copy_mode_active()
                || self.copy_mode_keys_held.contains(&physical);
        }
        if !self.terminal.copy_mode_active() {
            if repeat {
                return self.copy_mode_keys_held.contains(&physical);
            }
            self.copy_mode_keys_held.remove(&physical);
            return false;
        }
        // Keys held by the terminal when copy mode began still receive their
        // original release, but their repeats must not move the copy cursor.
        if repeat && !self.copy_mode_keys_held.contains(&physical) {
            return true;
        }
        if !repeat {
            self.hold_copy_mode_key(physical);
        }
        let configured = configured_command(&self.config, physical, self.modifiers);
        let changed = match (configured, key) {
            (Some(command @ (Command::ToggleCopyMode | Command::Copy)), _) if !repeat => {
                self.dispatch_command(command);
                false
            }
            (Some(Command::ToggleCopyMode | Command::Copy), _) => false,
            (_, Key::Named(NamedKey::Escape)) if !repeat => {
                self.exit_copy_mode();
                false
            }
            _ if let Some(motion) = copy_mode_motion(key, self.modifiers) => {
                self.terminal.move_copy_mode(motion)
            }
            (_, Key::Character(value)) if self.modifiers.is_empty() && value == "v" => {
                !repeat && self.terminal.toggle_copy_mode_selection()
            }
            (_, Key::Character(value)) if self.modifiers.is_empty() && value == "y" => {
                if !repeat {
                    self.dispatch_command(Command::Copy);
                }
                false
            }
            (
                Some(
                    Command::Paste
                    | Command::SelectLeft
                    | Command::SelectRight
                    | Command::SelectWordLeft
                    | Command::SelectWordRight,
                ),
                _,
            ) => false,
            (Some(command), _) if !repeat => {
                self.dispatch_command(command);
                false
            }
            _ => false,
        };
        if changed {
            self.invalidate_frame();
        }
        true
    }

    fn is_search_shortcut(&self, physical: PhysicalKey) -> bool {
        physical == PhysicalKey::Code(KeyCode::KeyF)
            && self.modifiers == ModifiersState::CONTROL
            && self.terminal.active_screen() == ScreenKind::Primary
    }

    fn resize_active_terminal(&mut self, dimensions: TerminalDimensions) {
        self.terminal.resize(dimensions);
        if let Some(search) = self.search.as_mut() {
            search.refresh(&mut self.terminal);
        }
    }

    fn send_kitty_key(&mut self, event: &winit::event::KeyEvent) -> bool {
        let Some(input) = self.keyboard.encode(event, self.modifiers, &self.terminal) else {
            return false;
        };
        if input.as_slice().is_empty() {
            return true;
        }
        let queued = self.pty.as_ref().is_some_and(|pty| {
            pty.write_input(input.as_slice())
                .inspect_err(|error| eprintln!("could not write local shell input: {error}"))
                .is_ok()
        });
        if queued {
            if self.terminal.active_screen() == ScreenKind::Primary {
                self.terminal
                    .record_command_input(terminal_core::CommandInput::classify(input.as_slice()));
                self.file_hint_shell
                    .record_input(false, self.terminal.shell_prompt_version());
            }
            if !self.terminal.copy_mode_active() && self.terminal.return_to_live_viewport() {
                self.invalidate_frame();
            }
        }
        true
    }

    fn route_url_hint_key(
        &mut self,
        key: &Key,
        physical: PhysicalKey,
        text: Option<&str>,
        repeat: bool,
    ) -> bool {
        let active = self.url_hints.is_some() || self.file_hints.is_some();
        let configured = configured_command(&self.config, physical, self.modifiers);
        if repeat && self.hint_keys_held.contains(&physical) && (!active || configured.is_none()) {
            return true;
        }
        // A key arriving during stale-session cancellation still belongs to
        // that session and must not be forwarded to the PTY.
        self.validate_url_hints();
        if !active {
            return false;
        }
        if configured.is_none() {
            self.hint_keys_held.insert(physical);
        } else {
            self.hint_keys_held.remove(&physical);
        }
        self.handle_url_hint_key(key, physical, text, repeat);
        true
    }

    fn handle_url_hint_key(
        &mut self,
        key: &Key,
        physical: PhysicalKey,
        text: Option<&str>,
        repeat: bool,
    ) {
        if let Some(command) = configured_command(&self.config, physical, self.modifiers) {
            if repeat
                && matches!(
                    command,
                    Command::OpenUrlHints | Command::OpenFileHints | Command::ToggleCopyMode
                )
            {
                return;
            }
            self.dispatch_command(command);
            if self.terminal.copy_mode_active() {
                self.hold_copy_mode_key(physical);
            }
            self.invalidate_frame();
            return;
        }
        if repeat {
            return;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                self.url_hints = None;
                self.file_hints = None;
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(session) = &mut self.url_hints {
                    session.backspace();
                }
                if let Some(session) = &mut self.file_hints {
                    session.backspace();
                }
            }
            _ if !self.modifiers.intersects(
                ModifiersState::CONTROL | ModifiersState::ALT | ModifiersState::SUPER,
            ) =>
            {
                let input = match key {
                    Key::Character(c) => Some(c.as_str()),
                    _ => text,
                };
                if let Some(input) = input {
                    if let Some(url) = self
                        .url_hints
                        .as_mut()
                        .and_then(|session| session.push(input))
                    {
                        self.open_hint_url(&url);
                    }
                    if let Some(target) = self
                        .file_hints
                        .as_mut()
                        .and_then(|session| session.push(input))
                    {
                        self.open_file_hint(target);
                    }
                }
            }
            _ => {}
        }
        self.invalidate_frame();
    }

    fn url_at_pointer(&self) -> Option<url_hints::Occurrence> {
        let position = self.local_pointer_position(self.pointer_position?)?;
        let (column, row) = terminal_cell_at(
            position,
            self.renderer.as_ref()?.cell_metrics(),
            self.terminal.dimensions(),
        )?;
        url_hints::at(&self.terminal, row, column)
    }

    fn handle_search_key(&mut self, key: &Key, text: Option<&str>) {
        let Some(mut search) = self.search.take() else {
            return;
        };
        match key {
            Key::Named(NamedKey::Escape) => {}
            Key::Named(NamedKey::Enter) => {
                search.navigate(
                    &mut self.terminal,
                    if self.modifiers.shift_key() { -1 } else { 1 },
                );
                self.search = Some(search);
            }
            Key::Named(NamedKey::Backspace) => {
                search.backspace(&mut self.terminal);
                self.search = Some(search);
            }
            _ => {
                if !self.modifiers.control_key()
                    && !self.modifiers.alt_key()
                    && !self.modifiers.super_key()
                    && let Some(text) = text
                {
                    search.push_text(text, &mut self.terminal);
                }
                self.search = Some(search);
            }
        }
        self.invalidate_frame();
    }

    fn search_overlay(&self) -> Option<TextOverlay> {
        let search = self.search.as_ref()?;
        let status = match search.position() {
            Some(position) => format!("{position}/{}", search.count()),
            None if search.query().is_empty() => "Enter a query".into(),
            None => "No matches".into(),
        };
        Some(TextOverlay {
            lines: vec![OverlayLine {
                text: format!(
                    " Search: {}  [{status}]  Enter next  Shift+Enter previous  Esc close",
                    search.query()
                ),
                selected: true,
                accent_column: None,
            }],
            bottom: search
                .viewport_match(&self.terminal)
                .is_some_and(|(row, _)| row == 0),
            search_matches: search
                .viewport_matches(&self.terminal)
                .into_iter()
                .map(|(row, start_column, end_column, active)| SearchHighlight {
                    row,
                    start_column,
                    end_column,
                    active,
                })
                .collect(),
            search_markers: search
                .markers()
                .into_iter()
                .map(|(row, active)| SearchMarker { row, active })
                .collect(),
        })
    }

    fn handle_tab_rename_key(&mut self, key: &Key, text: Option<&str>) {
        let Some(mut title) = self.tab_rename.take() else {
            return;
        };
        match key {
            Key::Named(NamedKey::Escape) => {
                self.invalidate_frame();
            }
            Key::Named(NamedKey::Enter) => {
                self.workspace
                    .set_active_tab_custom_title((!title.is_empty()).then_some(title));
                self.update_workspace_title();
                self.invalidate_frame();
            }
            Key::Named(NamedKey::Backspace) => {
                title.pop();
                self.tab_rename = Some(title);
                self.invalidate_frame();
            }
            _ => {
                if !self.modifiers.control_key()
                    && !self.modifiers.alt_key()
                    && !self.modifiers.super_key()
                    && let Some(text) = text
                {
                    title.push_str(text);
                }
                self.tab_rename = Some(title);
                self.invalidate_frame();
            }
        }
    }

    fn tab_rename_overlay(&self) -> Option<TextOverlay> {
        let title = self.tab_rename.as_ref()?;
        Some(TextOverlay {
            lines: vec![OverlayLine {
                text: format!(" Rename Tab: {title}  Enter save  Esc cancel  empty resets"),
                selected: true,
                accent_column: None,
            }],
            bottom: false,
            search_matches: Vec::new(),
            search_markers: Vec::new(),
        })
    }

    fn diagnose(&mut self, event: &str) {
        if !diagnostics_enabled() {
            return;
        }
        let dimensions = self.terminal.dimensions();
        let state = AppDiagnosticState {
            window_size: self.window.as_ref().map(|window| {
                let size = window.inner_size();
                (size.width, size.height)
            }),
            scale_factor: self.window.as_ref().map(|window| window.scale_factor()),
            cell_metrics: self.renderer.as_ref().map(Renderer::cell_metrics),
            terminal_grid: (dimensions.columns(), dimensions.rows()),
            frame_dirty: self.frame.dirty,
            redraw_queued: self.frame.redraw_requested,
            dpi_sync_pending: self.dpi_size_sync.pending,
            restore_pending: self.surface_restore.pending,
            recovery_redraw: self.recovery_redraw,
            renderer: self.renderer.as_ref().map(Renderer::diagnostic_state),
        };
        if self.last_diagnostic_state == Some(state) {
            return;
        }
        self.last_diagnostic_state = Some(state);
        emit_diagnostic(format_args!(
            "app state-change trigger={event} state={state:?}"
        ));
    }

    fn create_window_and_renderer(&mut self, event_loop: &ActiveEventLoop) {
        let recreating_surface = self.window.is_some();
        if self.window.is_none() {
            let window_stage = startup_stage("window-create-and-branding");
            let attributes =
                branding::window_attributes().with_visible(self.startup_presentation.presented);
            match event_loop.create_window(attributes) {
                Ok(window) => {
                    let window = Arc::new(window);
                    self.window_effects = Some(window_effects::WindowEffects::new(
                        Arc::clone(&window),
                        event_loop.owned_display_handle(),
                        self.config.window.blur,
                    ));
                    self.window = Some(window);
                    self.cursor_icon = None;
                    drop(window_stage);
                    startup_milestone("window-created");
                }
                Err(error) => {
                    startup_milestone("window-creation-failed");
                    eprintln!("could not create terminal window: {error}");
                    event_loop.exit();
                    return;
                }
            }
        }

        let window = self.window.as_ref().unwrap();
        match Renderer::new_with_bold_intensity(
            Arc::clone(window),
            font_request(&self.config.font),
            f32::from(self.config.font.size),
            self.config.window.opacity,
            self.config.font.bold_intensity,
        ) {
            Ok(mut renderer) => {
                renderer.set_theme(render_theme(&self.config.theme));
                renderer.set_transparent_background_colors(
                    self.config.window.transparent_background_colors,
                );
                apply_shader(&mut renderer, self.config.window.custom_shader.as_deref());
                self.renderer = Some(renderer);
                startup_milestone("renderer-ready");
                self.fullscreen.observe(window.fullscreen().is_some());
                if recreating_surface {
                    self.recovery_redraw.begin();
                }
                let grid_stage = startup_stage("initial-grid-resize");
                self.resize_terminal_to_viewport(window.inner_size());
                drop(grid_stage);
                startup_milestone("initial-grid-ready");
                self.update_workspace_title();
                self.frame.rearm();
                self.invalidate_frame();
                // Hidden windows need not receive native paint events. Present
                // directly, before synchronous shell startup, using the actual
                // configured theme, font, DPI and workspace grid. A transient
                // surface error can recover without waiting for PTY output.
                if !self.startup_presentation.presented {
                    for _ in 0..3 {
                        if self.redraw_window(event_loop) == Some(RedrawOutcome::Exit) {
                            return;
                        }
                        if self.startup_presentation.presented {
                            break;
                        }
                    }
                    if !self.startup_presentation.presented {
                        eprintln!(
                            "could not present the initial terminal frame after surface recovery"
                        );
                        startup_milestone("first-frame-failed");
                        event_loop.exit();
                        return;
                    }
                }
                startup_milestone("pty-started");
                self.start_local_shell();
                startup_milestone("pty-spawn-complete");
                self.update_workspace_title();
                self.invalidate_frame();
                self.diagnose("renderer-created");
            }
            Err(error) => {
                startup_milestone("renderer-failed");
                eprintln!("could not initialize terminal renderer: {error}");
                event_loop.exit();
            }
        }
    }

    fn redraw_window(&mut self, event_loop: &ActiveEventLoop) -> Option<RedrawOutcome> {
        emit_diagnostic(format_args!("app event=redraw-requested"));
        self.diagnose("redraw-requested-received");
        // During a live resize, redraws can arrive before about_to_wait.
        // Apply the latest queued size before acquiring a surface frame;
        // otherwise a suboptimal present can reconfigure the old size
        // repeatedly while newer Resized events wait in the queue.
        self.apply_pending_resize();
        // A PTY worker may have queued another chunk after its wake was
        // handled but before this redraw. Include it in this present.
        let mut output_drained_before_redraw =
            self.expire_synchronized_updates(Instant::now(), false);
        if self.pty_wake_pending.swap(false, Ordering::AcqRel) {
            output_drained_before_redraw |= self.drain_pty_events(false);
        }
        self.validate_url_hints();
        let measure = self
            .hud
            .as_ref()
            .filter(|hud| hud.running() && (!self.frame.hud_only || output_drained_before_redraw))
            .map(|_| Instant::now());
        self.frame.begin_redraw();
        let ui_stage = startup_stage("initial-ui-and-pane-layout");
        let (overlay, palette) = if let Some(confirmation) = self.window_close_panel() {
            (None, Some(confirmation))
        } else {
            let overlay = self
                .workspace_overlay()
                .or_else(|| self.tab_rename_overlay())
                .or_else(|| self.search_overlay());
            let palette = overlay
                .is_none()
                .then(|| self.palette_panel().or_else(|| self.tab_picker_panel()))
                .flatten();
            (overlay, palette)
        };

        let scrollback_input_enabled = self.scrollbar_input_enabled();
        let show_copy_confirmation = self
            .copy_confirmation_until
            .is_some_and(|deadline| Instant::now() < deadline);

        let title_bar = self.custom_title_bar();
        let size = self
            .window
            .as_ref()
            .map(|window| window.inner_size())
            .unwrap_or(PhysicalSize::new(0, 0));
        let surface = self.content_rect(size);
        let renderer = self.renderer.as_mut()?;
        renderer.set_title_bar(title_bar);
        renderer.set_palette(palette);
        renderer.set_url_hints(
            self.url_hints
                .iter()
                .flat_map(|session| session.visible())
                .map(|(candidate, hint)| (candidate.spans[0], hint))
                .chain(
                    self.file_hints
                        .iter()
                        .flat_map(|session| session.visible())
                        .map(|(candidate, hint)| (candidate.spans[0], hint)),
                )
                .map(|(first, hint)| terminal_renderer::HintLabel {
                    row: first.row,
                    start: first.start,
                    end: url_hints::label_end(&self.terminal, first),
                    text: hint.into(),
                })
                .collect(),
        );
        let panes: Vec<_> = self
            .workspace
            .active_tab()
            .pane_rects(surface)
            .into_iter()
            .filter_map(|(pane_id, rect)| {
                let terminal = if pane_id == self.active_runtime_pane {
                    &self.terminal
                } else {
                    &self.inactive_panes.get(&pane_id)?.terminal
                };
                Some(PaneRenderInput {
                    terminal,
                    rect: [rect.x, rect.y, rect.width, rect.height],
                    focused: pane_id == self.workspace.active_pane(),
                    scrollbar_hover: (pane_id == self.workspace.active_pane()
                        && scrollback_input_enabled)
                        .then_some(self.scrollbar_hover)
                        .flatten(),
                })
            })
            .collect();
        drop(ui_stage);
        renderer.set_text_options(self.config.cursor.animation, self.config.font.ligatures);
        renderer.set_cursor_blink_visible(self.cursor_blink.visible);
        let outcome = renderer.redraw_panes(&panes, overlay.as_ref(), show_copy_confirmation);
        if let Some(started) = measure
            && matches!(
                outcome,
                RedrawOutcome::Presented | RedrawOutcome::PresentedSuboptimal
            )
            && let Some(hud) = &mut self.hud
        {
            let now = Instant::now();
            hud.presented(now, now.duration_since(started));
        }
        let animating = renderer.animation_active();
        if matches!(
            outcome,
            RedrawOutcome::Presented | RedrawOutcome::PresentedSuboptimal
        ) && let Some(stats) = &mut self.throughput
        {
            stats.presented();
        }
        emit_diagnostic(format_args!(
            "app event=redraw-complete outcome={outcome:?}"
        ));
        if self.startup_presentation.presented(outcome) {
            startup_milestone("first-frame-presented");
            if let Some(window) = &self.window {
                window.set_visible(true);
                window.focus_window();
                startup_milestone("window-shown");
            }
        }
        match outcome {
            RedrawOutcome::Reconfigured => {
                if self.recovery_redraw.reconfigured() || output_drained_before_redraw {
                    self.invalidate_frame();
                }
            }
            RedrawOutcome::Exit => event_loop.exit(),
            RedrawOutcome::Presented | RedrawOutcome::PresentedSuboptimal => {
                if terminal_renderer::startup_diagnostics_enabled() {
                    for (pane_id, _) in self.workspace.active_tab().pane_rects(surface) {
                        startup::presented(pane_id);
                    }
                }
                if outcome == RedrawOutcome::PresentedSuboptimal {
                    self.recovery_redraw.begin();
                }
                if self.recovery_redraw.presented() || animating {
                    self.invalidate_frame();
                }
            }
            RedrawOutcome::Skipped => {
                self.recovery_redraw.skipped();
                if output_drained_before_redraw {
                    self.invalidate_frame();
                }
            }
        }
        self.diagnose("redraw-handled");
        Some(outcome)
    }

    fn tick_developer_hud(&mut self, now: Instant) -> Option<Instant> {
        let hud = self.hud.as_mut()?;
        let window = self.window.as_ref()?;
        let renderer = self.renderer.as_mut()?;
        if let Some(deadline) = hud.deadline()
            && now < deadline
            && !self.occluded
        {
            return Some(deadline);
        }
        let size = window.inner_size();
        if self.occluded
            || size.width == 0
            || size.height == 0
            || window.is_minimized() == Some(true)
        {
            hud.pause();
            return None;
        }
        if hud.refresh_due(now) {
            renderer.set_developer_hud(Some(hud.values(
                now,
                renderer.hud_metrics(),
                terminal_platform::resident_memory_bytes(),
                self.workspace.pane_count(),
                self.terminal.scrollback_len(),
            )));
            self.invalidate_hud();
        }
        self.hud.as_ref()?.deadline()
    }

    // A regular invalidation can arrive before or after this tick. In either
    // order the coalesced presentation belongs in the frame statistics.
    fn invalidate_hud(&mut self) {
        if !self.frame.dirty {
            self.invalidate_frame();
            self.frame.hud_only = true;
        }
    }

    fn invalidate_frame(&mut self) -> bool {
        self.frame.hud_only = false;
        if self.frame.invalidate()
            && let Some(window) = self.window.as_ref()
        {
            window.request_redraw();
            if let Some(stats) = &mut self.throughput {
                stats.redraws += 1;
            }
            if !self.startup_redraw_requested {
                self.startup_redraw_requested = true;
                startup_milestone("first-redraw-requested");
            }
            self.diagnose("redraw-requested");
            true
        } else {
            self.diagnose("redraw-coalesced");
            false
        }
    }

    /// Requests the one frame needed after a minimized or occluded surface
    /// becomes drawable again. This deliberately replaces a request that the
    /// compositor may have discarded; it is not a continuous retry loop.
    fn invalidate_after_surface_restore(&mut self) -> bool {
        self.frame.rearm();
        self.invalidate_frame()
    }

    /// Applies the latest authoritative physical size after winit has finished
    /// dispatching the current event batch.
    fn apply_pending_resize(&mut self) {
        let Some(batch) = self.pending_resize.take() else {
            return;
        };
        let work = self.resize_renderer(batch.size, batch.recovery_required);
        emit_diagnostic(format_args!(
            "app event=resize-batch resized_events={} latest_size={}x{} surface_configures={} terminal_grid_resizes={} pty_resize_commands={} redraw_requests={}",
            batch.resized_events,
            batch.size.width,
            batch.size.height,
            work.surface_configures,
            work.terminal_grid_resizes,
            work.pty_resize_commands,
            work.redraw_requests,
        ));
    }

    /// Configures the renderer from the latest winit-authoritative physical
    /// resize. Callers must coalesce superseded sizes through [`PendingResize`].
    fn resize_renderer(&mut self, size: PhysicalSize<u32>, force_redraw: bool) -> ResizeWork {
        let mut work = ResizeWork::default();
        self.diagnose("resize-start");
        let surface_started = std::time::Instant::now();
        let surface_changed = self
            .renderer
            .as_mut()
            .is_some_and(|renderer| renderer.resize(size.width, size.height));
        let surface_us = surface_started.elapsed().as_micros();
        work.surface_configures = usize::from(surface_changed);
        let grid_started = std::time::Instant::now();
        let (grid_resizes, pty_resizes) = self.resize_terminal_to_viewport(size);
        let grid_us = grid_started.elapsed().as_micros();
        work.terminal_grid_resizes = grid_resizes;
        work.pty_resize_commands = pty_resizes;
        if force_redraw {
            self.recovery_redraw.begin();
            work.redraw_requests = usize::from(self.invalidate_after_surface_restore());
        } else if surface_changed || grid_resizes != 0 {
            work.redraw_requests = usize::from(self.invalidate_frame());
        }
        emit_diagnostic(format_args!(
            "app event=resize-stages surface_us={surface_us} grid_and_pty_us={grid_us}"
        ));
        self.diagnose("resize-complete");
        work
    }

    fn resize_terminal_to_viewport(&mut self, size: PhysicalSize<u32>) -> (usize, usize) {
        let Some(metrics) = self.renderer.as_ref().map(Renderer::cell_metrics) else {
            return (0, 0);
        };
        if size.width == 0 || size.height == 0 {
            return (0, 0);
        }
        let mut grid_resizes = 0;
        let mut pty_resizes = 0;
        let mut terminal_resize_time = std::time::Duration::ZERO;
        let mut pty_resize_time = std::time::Duration::ZERO;
        let content = self.content_rect(size);
        for (pane_id, dimensions) in pane_dimensions(
            &self.workspace,
            PhysicalSize::new(content.width, content.height),
            metrics,
        ) {
            if pane_id == self.active_runtime_pane {
                if self.terminal.dimensions() != dimensions {
                    self.url_hints = None;
                    self.file_hints = None;
                    self.url_click = None;
                    let started = std::time::Instant::now();
                    self.resize_active_terminal(dimensions);
                    terminal_resize_time += started.elapsed();
                    grid_resizes += 1;
                    let started = std::time::Instant::now();
                    pty_resizes += usize::from(self.resize_pty_to_terminal());
                    pty_resize_time += started.elapsed();
                }
            } else if let Some(runtime) = self.inactive_panes.get_mut(&pane_id)
                && runtime.terminal.dimensions() != dimensions
            {
                let started = std::time::Instant::now();
                runtime.terminal.resize(dimensions);
                terminal_resize_time += started.elapsed();
                grid_resizes += 1;
                if let Some(pty) = runtime.pty.as_ref() {
                    let started = std::time::Instant::now();
                    match pty.resize(pty_size_for_terminal(dimensions)) {
                        Ok(()) => pty_resizes += 1,
                        Err(error) => eprintln!("could not resize background shell: {error}"),
                    }
                    pty_resize_time += started.elapsed();
                }
            }
        }
        emit_diagnostic(format_args!(
            "app event=terminal-grid-resized drawable={}x{} scale_factor={} cell_metrics={metrics:?} grids={} pty_resize_commands={} terminal_us={} pty_us={}",
            size.width,
            size.height,
            self.window
                .as_ref()
                .map_or(1.0, |window| window.scale_factor()),
            grid_resizes,
            pty_resizes,
            terminal_resize_time.as_micros(),
            pty_resize_time.as_micros(),
        ));
        (grid_resizes, pty_resizes)
    }

    fn start_local_shell(&mut self) {
        if self.session_exit_requested {
            return;
        }
        if self
            .throughput
            .as_ref()
            .is_some_and(|stats| stats.workload.is_some())
        {
            self.start_throughput_workload();
            return;
        }
        let Some(proxy) = self.pty_wake_proxy.clone() else {
            return;
        };
        if self.pty.is_none()
            && let Some((root, startup)) = self.workspace.pane_launch(self.active_runtime_pane)
        {
            let root = cwd::launch_root(
                root,
                self.config
                    .terminal
                    .inherit_cwd
                    .then_some(self.inherited_cwd.as_ref())
                    .flatten(),
            );
            let execute = self.execute.take();
            self.pending_startup_command = self
                .workspace
                .pane_startup_command(self.active_runtime_pane)
                .filter(|_| execute.is_none())
                .filter(|_| shell::startup_command_allowed(self.config.shell.as_ref()))
                .map(str::to_owned);
            let configuration = match &execute {
                Some(command) => {
                    command.spawn_config(pty_size_for_terminal(self.terminal.dimensions()), root)
                }
                None => spawn_config_for_session(
                    pty_size_for_terminal(self.terminal.dimensions()),
                    root,
                    startup,
                    self.config.shell.as_ref(),
                ),
            };
            self.pty = match spawn_configured_session(
                proxy.clone(),
                Arc::clone(&self.pty_wake_pending),
                self.active_runtime_pane,
                configuration,
            ) {
                Ok((worker, requests)) => {
                    self.file_hint_shell = FileHintShell {
                        requests,
                        ..FileHintShell::default()
                    };
                    Some(worker)
                }
                Err(error) => {
                    eprintln!("{error}");
                    self.workspace_notice = Some(error);
                    if execute.is_some() {
                        self.session_exit_requested = true;
                    }
                    None
                }
            };
        }
        for (pane_id, runtime) in &mut self.inactive_panes {
            if runtime.pty.is_none()
                && let Some((root, startup)) = self.workspace.pane_launch(*pane_id)
            {
                let root = cwd::launch_root(
                    root,
                    self.config
                        .terminal
                        .inherit_cwd
                        .then_some(runtime.inherited_cwd.as_ref())
                        .flatten(),
                );
                runtime.pending_startup_command = self
                    .workspace
                    .pane_startup_command(*pane_id)
                    .filter(|_| shell::startup_command_allowed(self.config.shell.as_ref()))
                    .map(str::to_owned);
                runtime.pty = match spawn_local_shell(
                    proxy.clone(),
                    Arc::clone(&self.pty_wake_pending),
                    runtime.terminal.dimensions(),
                    *pane_id,
                    root,
                    startup,
                    self.config.shell.as_ref(),
                ) {
                    Ok((worker, requests)) => {
                        runtime.file_hint_shell = FileHintShell {
                            requests,
                            ..FileHintShell::default()
                        };
                        Some(worker)
                    }
                    Err(error) => {
                        eprintln!("{error}");
                        self.workspace_notice = Some(error);
                        None
                    }
                };
            }
        }
    }

    fn resize_pty_to_terminal(&self) -> bool {
        let Some(pty) = self.pty.as_ref() else {
            return false;
        };
        if let Err(error) = pty.resize(pty_size_for_terminal(self.terminal.dimensions())) {
            eprintln!("could not resize local shell: {error}");
            false
        } else {
            let dimensions = self.terminal.dimensions();
            emit_diagnostic(format_args!(
                "app event=pty-resized columns:{} rows:{}",
                dimensions.columns(),
                dimensions.rows(),
            ));
            true
        }
    }

    fn drain_pty_events(&mut self, request_redraw: bool) -> bool {
        let started = std::time::Instant::now();
        // One event-loop turn has one budget, shared by all panes. Resume at
        // the next pane on the following turn so a busy pane cannot starve a
        // quiet pane when processing an event consumes the time allowance.
        let mut budget = PtyDrainBudget::new();
        let mut events = 0;
        let mut bytes = 0;
        let mut visible_output = false;
        let panes: Vec<_> = self.workspace.pane_ids().collect();
        let mut schedule = PtyDrainSchedule::new(panes.len(), self.pty_drain_cursor);
        let visible: HashSet<_> = if self.inactive_panes.is_empty() {
            HashSet::new()
        } else {
            self.workspace.active_tab().pane_ids().collect()
        };
        let mut background_output: Option<HashSet<PaneId>> = None;
        while let Some(index) = schedule.next(&budget) {
            let pane_id = panes[index];
            let worker = if pane_id == self.active_runtime_pane {
                self.pty.as_ref()
            } else {
                self.inactive_panes
                    .get(&pane_id)
                    .and_then(|runtime| runtime.pty.as_ref())
            };
            let event = match worker.map(|pty| pty.recv_timeout(Duration::ZERO)) {
                Some(Ok(Some(event))) => event,
                None | Some(Ok(None)) => {
                    schedule.record(false);
                    continue;
                }
                Some(Err(error)) => {
                    if pane_id == self.active_runtime_pane {
                        eprintln!("could not receive local shell output: {error}");
                    } else {
                        eprintln!("could not receive background shell output: {error}");
                    }
                    schedule.record(false);
                    continue;
                }
            };
            schedule.record(true);
            events += 1;
            budget.record_event();
            if let PtyWorkerEvent::Output(PtyOutput::Bytes(chunk)) = &event {
                bytes += chunk.len();
            }
            if pane_id == self.active_runtime_pane {
                visible_output |= self.handle_pty_event(event);
                continue;
            }
            let is_visible = visible.contains(&pane_id);
            let parse_started = self.throughput.as_ref().map(|_| Instant::now());
            let output_bytes = match &event {
                PtyWorkerEvent::Output(PtyOutput::Bytes(bytes)) => Some(bytes.as_slice()),
                _ => None,
            };
            let is_output = output_bytes.is_some();
            // Record byte totals before moving the event; parsing time below
            // includes the same app-owned apply/reply work as the active pane.
            if let (Some(stats), Some(bytes)) = (&mut self.throughput, output_bytes) {
                let was_dirty = stats.data_dirty;
                stats.output(bytes, Duration::ZERO);
                stats.data_dirty = was_dirty;
            }
            if matches!(event, PtyWorkerEvent::Output(PtyOutput::Exited(_))) {
                self.exited_panes.insert(pane_id);
            }
            if let Some(runtime) = self.inactive_panes.get_mut(&pane_id) {
                let previous_content = runtime.parser.content_version();
                let published = handle_background_pty_event(pane_id, runtime, event);
                visible_output |= is_visible && published;
                if !is_visible && runtime.parser.content_version() != previous_content {
                    background_output
                        .get_or_insert_with(HashSet::new)
                        .insert(pane_id);
                }
            }
            if is_output && let Some(stats) = &mut self.throughput {
                stats.parse += parse_started.unwrap().elapsed();
            }
        }
        if bytes > 0
            && let Some(hud) = &mut self.hud
        {
            hud.output(Instant::now(), bytes);
        }
        self.pty_drain_cursor = schedule.cursor;
        if let Some(background_output) = background_output {
            for pane_id in background_output {
                self.record_background_output(pane_id);
            }
        }
        self.close_exited_panes();
        // Continue on the next event-loop turn. Repeated proxy notifications can
        // run ahead of Windows redraw events even when each drain is bounded.
        if schedule.yielded(&budget) {
            self.pty_drain_deferred = true;
            self.pty_wake_pending.store(true, Ordering::Release);
        }
        let output_us = started.elapsed().as_micros();
        let invalidate_started = std::time::Instant::now();
        self.finish_pty_publication(visible_output, request_redraw);
        if let Some(stats) = &mut self.throughput {
            stats.max_drain = stats.max_drain.max(started.elapsed());
        }
        emit_diagnostic(format_args!(
            "app event=pty-drain events={events} bytes={bytes} elapsed_us={} output_us={output_us} invalidate_us={}",
            started.elapsed().as_micros(),
            invalidate_started.elapsed().as_micros(),
        ));
        visible_output
    }

    fn handle_pty_event(&mut self, event: PtyWorkerEvent) -> bool {
        match event {
            PtyWorkerEvent::Output(PtyOutput::Bytes(bytes)) => {
                let parse_started = std::time::Instant::now();
                let previous_title_version = self.terminal.shell_title_version();
                let previous_output_version = self.parser.output_version();
                let replies = parse_terminal_output(&mut self.parser, &mut self.terminal, &bytes);
                let published = self.parser.output_version() != previous_output_version;
                if published {
                    self.file_hints = None;
                    reconcile_terminal_selection(&mut self.terminal);
                }
                self.finish_active_pty_output(&bytes, previous_title_version, replies);
                emit_diagnostic(format_args!(
                    "app event=parser-feed bytes={} elapsed_us={}",
                    bytes.len(),
                    parse_started.elapsed().as_micros()
                ));
                if let Some(stats) = &mut self.throughput {
                    let was_dirty = stats.data_dirty;
                    stats.output(&bytes, parse_started.elapsed());
                    stats.data_dirty = was_dirty || published;
                    if stats.workload.as_deref() == Some("input")
                        && stats.bytes >= 512 * 1024
                        && stats.probe_requested.is_none()
                    {
                        stats.probe_requested = Some(Instant::now());
                        self.pty_wake_proxy
                            .as_ref()
                            .unwrap()
                            .send_event(PtyWake::ThroughputProbe)
                            .unwrap();
                    }
                }
                published
            }
            PtyWorkerEvent::Output(PtyOutput::Eof) => {
                if let Some(stats) = &mut self.throughput {
                    stats.eof = true;
                }
                emit_diagnostic(format_args!("app pty-output=eof"));
                false
            }
            PtyWorkerEvent::Output(PtyOutput::Exited(status)) => {
                if let Some(stats) = &mut self.throughput {
                    stats.exit_code = status.code_value();
                }
                self.exited_panes.insert(self.active_runtime_pane);
                emit_diagnostic(format_args!("app pty-output=exited status={status:?}"));
                false
            }
            PtyWorkerEvent::Error(error) => {
                use terminal_pty::{PtyError, PtyWorkerError};
                if self.file_hint_shell.pending.is_some() {
                    let message = match &error {
                        PtyWorkerError::Pty(
                            PtyError::ForegroundUnavailable | PtyError::ChildNotForeground,
                        ) => "File hints require the shell in the foreground".into(),
                        _ => format!("Could not open file: {error}"),
                    };
                    self.file_hint_shell.cancel_request();
                    self.workspace_notice = Some(message);
                    self.invalidate_frame();
                }
                eprintln!("local shell worker error: {error}");
                false
            }
        }
    }

    fn finish_active_pty_output(
        &mut self,
        bytes: &[u8],
        previous_title_version: u64,
        replies: Vec<Vec<u8>>,
    ) {
        startup::output(self.active_runtime_pane, bytes, &self.terminal);
        self.file_hint_shell
            .on_prompt(self.terminal.shell_prompt_version());
        if issue_startup_command_if_ready(
            &mut self.pending_startup_command,
            &self.terminal,
            self.pty.as_ref(),
        ) {
            self.file_hint_shell
                .record_input(true, self.terminal.shell_prompt_version());
            startup::milestone(self.active_runtime_pane, "startup-command-dispatched");
        }
        if self.terminal.shell_title_version() != previous_title_version {
            self.update_workspace_title();
        }
        if let Some(text) = self.terminal.take_osc52_write()
            && let Err(error) = terminal_platform::write_clipboard(&text, self.window.as_deref())
        {
            eprintln!("could not write OSC 52 clipboard text: {error}");
        }
        for reply in replies {
            self.write_to_pty(reply);
        }
    }

    fn finish_pty_publication(&mut self, visible_output: bool, request_redraw: bool) {
        if !visible_output {
            return;
        }
        if let Some(stats) = &mut self.throughput {
            stats.data_dirty = true;
        }
        if self.terminal.active_screen() != terminal_core::ScreenKind::Primary {
            self.search = None;
        } else if let Some(search) = self.search.as_mut() {
            search.refresh(&mut self.terminal);
        }
        if request_redraw {
            self.invalidate_frame();
        }
    }

    fn synchronized_update_deadline(&self) -> Option<Instant> {
        self.parser
            .synchronized_update_deadline()
            .into_iter()
            .chain(
                self.inactive_panes
                    .values()
                    .filter_map(|runtime| runtime.parser.synchronized_update_deadline()),
            )
            .min()
    }

    fn expire_synchronized_updates(&mut self, now: Instant, request_redraw: bool) -> bool {
        if self
            .synchronized_update_deadline()
            .is_none_or(|deadline| now < deadline)
        {
            return false;
        }
        let previous_title_version = self.terminal.shell_title_version();
        let mut visible_output = expire_terminal_output(&mut self.parser, &mut self.terminal, now);
        if visible_output {
            self.file_hints = None;
            let replies = take_terminal_replies(&mut self.terminal);
            self.finish_active_pty_output(&[], previous_title_version, replies);
        }

        let mut background_output = Vec::new();
        for (&pane_id, runtime) in &mut self.inactive_panes {
            let previous_content = runtime.parser.content_version();
            if expire_terminal_output(&mut runtime.parser, &mut runtime.terminal, now) {
                let replies = take_terminal_replies(&mut runtime.terminal);
                finish_background_pty_output(pane_id, runtime, &[], replies);
                if self.workspace.active_tab().contains_pane(pane_id) {
                    visible_output = true;
                } else if runtime.parser.content_version() != previous_content {
                    background_output.push(pane_id);
                }
            }
        }
        for pane_id in background_output {
            self.record_background_output(pane_id);
        }
        self.finish_pty_publication(visible_output, request_redraw);
        visible_output
    }

    fn write_to_pty(&self, bytes: Vec<u8>) -> bool {
        queue_pty_write(self.pty.as_ref(), bytes)
    }

    fn write_terminal_input(&mut self, bytes: Vec<u8>) -> bool {
        let submitted = matches!(bytes.as_slice(), [b'\r'] | [3]);
        let (queued, viewport_changed) = queue_terminal_input(&mut self.terminal, bytes, |bytes| {
            queue_pty_write(self.pty.as_ref(), bytes)
        });
        if queued && self.terminal.active_screen() == ScreenKind::Primary {
            self.file_hint_shell
                .record_input(submitted, self.terminal.shell_prompt_version());
        }
        if viewport_changed {
            self.invalidate_frame();
        }
        queued
    }

    fn paste_text(&mut self, text: &str) -> bool {
        self.write_terminal_input(encode_paste(*self.terminal.input_modes(), text))
    }

    fn send_mouse_event(&mut self, event: MouseEvent) {
        if self.terminal.copy_mode_active() {
            return;
        }
        let Some((column, row)) = self.pointer_position.and_then(|position| {
            let metrics = self.renderer.as_ref()?.cell_metrics();
            terminal_cell_at(
                self.local_pointer_position(position)?,
                metrics,
                self.terminal.dimensions(),
            )
        }) else {
            return;
        };
        let modifiers = MouseModifiers {
            shift: self.modifiers.shift_key(),
            alt: self.modifiers.alt_key(),
            control: self.modifiers.control_key(),
        };
        if let Some(bytes) =
            encode_mouse(*self.terminal.input_modes(), event, column, row, modifiers)
        {
            self.write_terminal_input(bytes);
        }
    }

    fn pane_rects(&self) -> Option<Vec<(PaneId, PaneRect)>> {
        let size = self.window.as_ref()?.inner_size();
        Some(
            self.workspace
                .active_tab()
                .pane_rects(self.content_rect(size)),
        )
    }

    fn local_pointer_position(
        &self,
        position: PhysicalPosition<f64>,
    ) -> Option<PhysicalPosition<f64>> {
        let (_, rect) = self
            .pane_rects()?
            .into_iter()
            .find(|(pane, _)| *pane == self.workspace.active_pane())?;
        if !position.x.is_finite()
            || !position.y.is_finite()
            || position.x < rect.x as f64
            || position.y < rect.y as f64
            || position.x >= (rect.x + rect.width) as f64
            || position.y >= (rect.y + rect.height) as f64
        {
            return None;
        }
        Some(PhysicalPosition::new(
            position.x - rect.x as f64,
            position.y - rect.y as f64,
        ))
    }

    fn scrollbar_geometry(&self) -> Option<ScrollbarGeometry> {
        if self.terminal.active_screen() != ScreenKind::Primary {
            return None;
        }
        let (_, rect) = self
            .pane_rects()?
            .into_iter()
            .find(|(pane, _)| *pane == self.workspace.active_pane())?;
        ScrollbarGeometry::new(
            ScrollbarRenderData {
                history_rows: self.terminal.scrollback_len(),
                visible_rows: self.terminal.dimensions().rows(),
                viewport_offset: self.terminal.viewport_offset(),
            },
            SurfaceSize::new(rect.width, rect.height)?,
            self.renderer.as_ref()?.cell_metrics().height() as f32,
        )
    }

    fn scrollbar_hit(&self, position: PhysicalPosition<f64>) -> Option<ScrollbarHit> {
        let local = self.local_pointer_position(position)?;
        self.scrollbar_geometry()?.hit(local.x, local.y)
    }

    fn scrollbar_input_enabled(&self) -> bool {
        self.terminal.input_modes().mouse_tracking() == MouseTracking::Off
            || self.modifiers.shift_key()
    }

    fn set_scrollbar_hover(&mut self, hover: Option<ScrollbarHit>) {
        if self.scrollbar_hover != hover {
            self.scrollbar_hover = hover;
            self.invalidate_frame();
        }
    }

    fn scroll_to_offset(&mut self, offset: usize) {
        self.url_hints = None;
        self.file_hints = None;
        self.url_click = None;
        let current = self.terminal.viewport_offset();
        let delta = (offset as i64 - current as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        if delta != 0 && self.terminal.scroll_viewport_rows(delta) {
            self.invalidate_frame();
        }
    }

    fn page_scrollbar(&mut self, hit: ScrollbarHit) {
        let delta = scrollbar_page_delta(hit, self.terminal.dimensions().rows());
        if self.terminal.scroll_viewport_rows(delta) {
            self.invalidate_frame();
        }
    }

    fn focus_pane_at_pointer(&mut self) {
        let Some(position) = self.pointer_position else {
            return;
        };
        if !position.x.is_finite()
            || !position.y.is_finite()
            || position.x < 0.0
            || position.y < 0.0
        {
            return;
        }
        let Some(pane) = self.pane_rects().and_then(|rects| {
            rects
                .into_iter()
                .find(|(_, rect)| rect.contains(position.x as u32, position.y as u32))
                .map(|(pane, _)| pane)
        }) else {
            return;
        };
        if self.workspace.focus_pane_id(pane) {
            self.activate_pane(pane);
        }
    }

    /// Queues the current authoritative window size for the same bounded batch
    /// as ordinary resize events. This also covers expose/occlusion recovery
    /// that has no accompanying `Resized` event.
    fn queue_window_size(&mut self) {
        let size = self.window.as_ref().map(|window| window.inner_size());
        if let Some(size) = size {
            let recovery_required = self.surface_restore.take_if_drawable(size);
            self.pending_resize.record(size, recovery_required);
        }
    }

    fn queue_resize_event(&mut self, size: PhysicalSize<u32>, fullscreen_changed: bool) {
        let recovery_required = self.surface_restore.take_if_drawable(size) || fullscreen_changed;
        self.pending_resize.record(size, recovery_required);
    }
}

impl ApplicationHandler<PtyWake> for Application {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        emit_diagnostic(format_args!("app event=resumed"));
        self.diagnose("resumed");
        self.occluded = false;
        if self.renderer.is_none() {
            self.create_window_and_renderer(event_loop);
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        emit_diagnostic(format_args!("app event=suspended"));
        self.diagnose("suspended-start");
        self.renderer = None;
        self.frame.suspend();
        if let Some(hud) = &mut self.hud {
            hud.pause();
        }
        self.dpi_size_sync = PhysicalSizeSync::default();
        self.pending_resize = PendingResize::default();
        self.surface_restore = SurfaceRestore::default();
        self.recovery_redraw = RecoveryRedraw::default();
        self.fullscreen = FullscreenTransition::default();
        self.diagnose("suspended-complete");
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(effects) = self.window_effects.as_mut() {
            effects.dispatch_pending();
        }
        if std::mem::take(&mut self.pty_drain_deferred) {
            self.pty_wake_pending.store(false, Ordering::Release);
            self.drain_pty_events(true);
        }
        if self.session_exit_requested {
            event_loop.exit();
            return;
        }
        self.expire_synchronized_updates(Instant::now(), true);
        if self.finish_throughput_workload(event_loop) {
            return;
        }
        if self.dpi_size_sync.take() {
            self.queue_window_size();
        }
        if self.surface_restore.pending
            && self.window.as_ref().is_some_and(|window| {
                let size = window.inner_size();
                size.width > 0 && size.height > 0
            })
        {
            self.queue_window_size();
        }
        self.apply_pending_resize();
        let now = Instant::now();
        if self.selection_edge.is_some() {
            // Pane geometry and terminal modes may change without pointer motion.
            self.refresh_selection_drag(now);
        }
        self.tick_selection_edge(now);
        let now = Instant::now();
        let activity_deadline = self.tick_tab_activity(now);
        let copy_confirmation_deadline = self.tick_copy_confirmation(now);
        let cursor_blinks = self.window_focused
            && !self.terminal.copy_mode_active()
            && self.terminal.cursor_style().blinking
            && self.terminal.terminal_modes().cursor_visibility()
                == terminal_core::CursorVisibility::Visible
            && self.terminal.viewport_offset() == 0;
        if self.cursor_blink.update(cursor_blinks, now) {
            if let Some(renderer) = self.renderer.as_mut() {
                renderer.set_cursor_blink_visible(self.cursor_blink.visible);
            }
            self.invalidate_frame();
        }
        let hud_deadline = self.tick_developer_hud(now);
        let deadline = self
            .selection_edge
            .map(|edge| edge.deadline)
            .into_iter()
            .chain(hud_deadline)
            .chain(activity_deadline)
            .chain(copy_confirmation_deadline)
            .chain(self.cursor_blink.deadline)
            .chain(self.synchronized_update_deadline())
            .chain(
                self.throughput
                    .as_ref()
                    .filter(|stats| stats.workload.is_some())
                    .map(|stats| stats.started + Duration::from_secs(60)),
            )
            .min();
        event_loop.set_control_flow(if self.pty_drain_deferred {
            ControlFlow::Poll
        } else {
            deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil)
        });
        self.diagnose("about-to-wait");
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(active_window_id) = self.window.as_ref().map(|window| window.id()) else {
            return;
        };
        if active_window_id != window_id {
            return;
        }

        match event {
            WindowEvent::CloseRequested => {
                emit_diagnostic(format_args!("app event=close-requested"));
                self.diagnose("close-requested");
                if self.request_window_close() {
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(size) => {
                emit_diagnostic(format_args!(
                    "app event=resized physical_size={}x{}",
                    size.width, size.height
                ));
                self.diagnose("resized-received");
                if size.width == 0 || size.height == 0 {
                    self.surface_restore.defer();
                }
                let fullscreen = self
                    .window
                    .as_ref()
                    .is_some_and(|window| window.fullscreen().is_some());
                let fullscreen_changed = self.fullscreen.observe(fullscreen);
                self.queue_resize_event(size, fullscreen_changed);
                self.diagnose("resized-handled");
            }
            // Winit applies the OS-suggested physical size by default and emits a
            // `Resized` event for it. Repaint here so an unchanged physical size
            // still recovers after an expose/DPI transition without querying a
            // potentially stale window size.
            WindowEvent::ScaleFactorChanged { .. } => {
                let scale_factor = self
                    .window
                    .as_ref()
                    .map(|window| window.scale_factor())
                    .unwrap_or(1.0);
                emit_diagnostic(format_args!(
                    "app event=scale-factor-changed scale_factor={}",
                    scale_factor
                ));
                self.diagnose("scale-factor-changed-received");
                if let Some(renderer) = self.renderer.as_mut() {
                    let _ = renderer.set_scale_factor(scale_factor);
                }
                self.dpi_size_sync.schedule();
                self.invalidate_frame();
                self.diagnose("scale-factor-changed-handled");
            }
            WindowEvent::Occluded(false) => {
                self.occluded = false;
                self.diagnose("occluded-false-received");
                self.surface_restore.defer();
                self.diagnose("occluded-false-handled");
            }
            WindowEvent::Occluded(true) => {
                self.occluded = true;
                self.diagnose("occluded-true-received");
                self.surface_restore.defer();
                self.diagnose("occluded-true-handled");
            }
            WindowEvent::Focused(focused) => {
                self.window_focused = focused;
                self.cursor_blink = CursorBlink::default();
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.set_cursor_blink_visible(true);
                }
                self.invalidate_frame();
                if let Some(bytes) = encode_focus(*self.terminal.input_modes(), focused) {
                    self.write_to_pty(bytes.to_vec());
                }
                if !focused {
                    self.exit_copy_mode();
                    self.url_hints = None;
                    self.file_hints = None;
                    self.url_click = None;
                    self.hint_keys_held.clear();
                    self.keyboard.clear();
                    self.chrome = window_chrome::Interaction::default();
                    self.pressed_mouse_button = None;
                    self.pointer_position = None;
                    self.selection_dragging = false;
                    self.selection_click = None;
                    self.selection_edge = None;
                    self.scrollbar_drag = None;
                    self.scrollbar_click_held = false;
                    self.set_scrollbar_hover(None);
                    if let Some(confirmation) = &mut self.window_close_confirmation {
                        confirmation.pressed_entry = None;
                    }
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
                if !self.scrollbar_click_held {
                    self.set_scrollbar_hover(if self.scrollbar_input_enabled() {
                        self.pointer_position
                            .and_then(|position| self.scrollbar_hit(position))
                    } else {
                        None
                    });
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if self.chrome.hovered.take().is_some() {
                    self.invalidate_frame();
                }
                self.pointer_position = None;
                self.selection_edge = None;
                self.set_scrollbar_hover(None);
            }
            WindowEvent::CursorMoved { position, .. } => {
                if self.selection_dragging {
                    emit_diagnostic(format_args!("app event=selection-move"));
                }
                if self.url_click.as_ref().is_some_and(|(_, press)| {
                    (position.x - press.x).abs() > 3.0 || (position.y - press.y).abs() > 3.0
                }) {
                    self.url_click = None;
                }
                self.pointer_position = Some(position);
                let hit = self.chrome_hit();
                let hovered = match hit {
                    Some(window_chrome::Hit::Control(control)) => Some(control),
                    _ => None,
                };
                if self.chrome.hovered != hovered {
                    self.chrome.hovered = hovered;
                    self.invalidate_frame();
                }
                if !self.selection_dragging
                    && self.scrollbar_drag.is_none()
                    && self.pressed_mouse_button.is_none()
                    && !self.target_click_held
                {
                    if let Some(window) = &self.window {
                        let cursor = match hit {
                            Some(window_chrome::Hit::Resize(direction)) => match direction {
                                winit::window::ResizeDirection::North
                                | winit::window::ResizeDirection::South => CursorIcon::NsResize,
                                winit::window::ResizeDirection::East
                                | winit::window::ResizeDirection::West => CursorIcon::EwResize,
                                winit::window::ResizeDirection::NorthWest
                                | winit::window::ResizeDirection::SouthEast => {
                                    CursorIcon::NwseResize
                                }
                                _ => CursorIcon::NeswResize,
                            },
                            _ => CursorIcon::Default,
                        };
                        if self.cursor_icon != Some(cursor) {
                            window.set_cursor(cursor);
                            self.cursor_icon = Some(cursor);
                        }
                    }
                    if hit.is_some() || self.chrome.held {
                        self.set_scrollbar_hover(None);
                        return;
                    }
                }
                if self.panel_open() {
                    return;
                }
                if let Some(grab_y) = self.scrollbar_drag {
                    if let Some(geometry) = self.scrollbar_geometry()
                        && let Some((_, rect)) = self.pane_rects().and_then(|rects| {
                            rects
                                .into_iter()
                                .find(|(pane, _)| *pane == self.workspace.active_pane())
                        })
                    {
                        self.scroll_to_offset(
                            geometry.offset_for_drag(position.y - rect.y as f64, grab_y),
                        );
                    }
                    self.set_scrollbar_hover(Some(ScrollbarHit::Thumb));
                    return;
                }
                let hover = if self.scrollbar_input_enabled() {
                    self.scrollbar_hit(position)
                } else {
                    None
                };
                self.set_scrollbar_hover(hover);
                if self.scrollbar_click_held {
                    return;
                }
                if self.selection_dragging {
                    self.refresh_selection_drag(Instant::now());
                } else {
                    self.send_mouse_event(MouseEvent::Move(self.pressed_mouse_button));
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if self.window_close_confirmation.is_some() {
                    if button == MouseButton::Left && self.handle_window_close_click(state) {
                        event_loop.exit();
                    }
                    return;
                }
                if button == MouseButton::Left
                    && state == ElementState::Released
                    && let Some((candidate, _)) = self.url_click.take()
                    && self.modifiers == ModifiersState::CONTROL
                    && self.url_at_pointer().as_ref() == Some(&candidate)
                {
                    self.open_hint_url(&candidate.url);
                }
                if button == MouseButton::Left
                    && state == ElementState::Released
                    && self.selection_dragging
                {
                    self.stop_selection_drag();
                    emit_diagnostic(format_args!("app event=selection-end"));
                    return;
                }
                if self.handle_chrome_mouse(event_loop, state, button) {
                    return;
                }
                if self.panel_open() {
                    return;
                }
                if state == ElementState::Pressed {
                    self.exit_copy_mode();
                    self.focus_pane_at_pointer();
                }
                if button == MouseButton::Left && self.target_click_held {
                    if state == ElementState::Released {
                        self.target_click_held = false;
                    }
                    return;
                }
                if button == MouseButton::Left && self.scrollbar_click_held {
                    if state == ElementState::Released {
                        self.scrollbar_drag = None;
                        self.scrollbar_click_held = false;
                        self.set_scrollbar_hover(if self.scrollbar_input_enabled() {
                            self.pointer_position
                                .and_then(|position| self.scrollbar_hit(position))
                        } else {
                            None
                        });
                    }
                    return;
                }
                if button == MouseButton::Left
                    && state == ElementState::Pressed
                    && !self.selection_dragging
                    && self.scrollbar_input_enabled()
                    && let Some(position) = self.pointer_position
                    && let Some(hit) = self.scrollbar_hit(position)
                {
                    self.scrollbar_click_held = true;
                    match hit {
                        ScrollbarHit::Thumb => {
                            if let Some(geometry) = self.scrollbar_geometry()
                                && let Some(local) = self.local_pointer_position(position)
                            {
                                self.scrollbar_drag = Some(local.y - geometry.thumb[1] as f64);
                            }
                        }
                        ScrollbarHit::TrackAbove | ScrollbarHit::TrackBelow => {
                            self.page_scrollbar(hit);
                        }
                    }
                    self.set_scrollbar_hover(self.scrollbar_hit(position));
                    return;
                }
                if button == MouseButton::Left
                    && state == ElementState::Pressed
                    && self.modifiers == ModifiersState::CONTROL
                    && let Some(candidate) = self.url_at_pointer()
                    && let Some(position) = self.pointer_position
                {
                    self.url_hints = None;
                    self.file_hints = None;
                    self.url_click = Some((candidate, position));
                    self.invalidate_frame();
                }
                if button == MouseButton::Left
                    && state == ElementState::Pressed
                    && !self.selection_dragging
                    && self.modifiers.control_key()
                    && self.modifiers.shift_key()
                {
                    self.target_click_held = true;
                    self.pending_target = self.pointer_position.and_then(|position| {
                        let metrics = self.renderer.as_ref()?.cell_metrics();
                        target_at_pointer(
                            &self.terminal,
                            self.local_pointer_position(position)?,
                            metrics,
                        )
                        .map(str::to_owned)
                    });
                    self.dispatch_command(Command::OpenTarget);
                    return;
                }
                if button == MouseButton::Left
                    && (self.selection_dragging
                        || self.terminal.input_modes().mouse_tracking() == MouseTracking::Off
                        || self.modifiers.shift_key())
                {
                    if state == ElementState::Pressed {
                        if let Some((column, row)) = self.pointer_position.and_then(|position| {
                            let metrics = self.renderer.as_ref()?.cell_metrics();
                            terminal_cell_at(
                                self.local_pointer_position(position)?,
                                metrics,
                                self.terminal.dimensions(),
                            )
                        }) {
                            let now = Instant::now();
                            let count = if self.modifiers.shift_key() {
                                1
                            } else {
                                selection_click_count(self.selection_click, now, row, column)
                            };
                            self.selection_click = Some((now, row, column, count));
                            let previous_selection = self.terminal.has_selection();
                            self.selection_dragging =
                                if self.modifiers.shift_key() && previous_selection {
                                    self.selection_click = None;
                                    self.terminal.extend_selection(row, column);
                                    true
                                } else {
                                    match count {
                                        2 => self.terminal.select_word(row, column),
                                        3 => self.terminal.select_line(row, column),
                                        _ => self.terminal.begin_selection(row, column),
                                    }
                                };
                            emit_diagnostic(format_args!("app event=selection-start"));
                            self.refresh_selection_drag(now);
                            if previous_selection || count > 1 {
                                self.invalidate_frame();
                            }
                        }
                    } else {
                        self.stop_selection_drag();
                        emit_diagnostic(format_args!("app event=selection-end"));
                    }
                    return;
                }
                if let Some(button) = terminal_mouse_button(button) {
                    if state == ElementState::Pressed {
                        self.pressed_mouse_button = Some(button);
                        self.send_mouse_event(MouseEvent::Press(button));
                    } else {
                        self.send_mouse_event(MouseEvent::Release(button));
                        if self.pressed_mouse_button == Some(button) {
                            self.pressed_mouse_button = None;
                        }
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let hints_cleared =
                    self.url_hints.take().is_some() | self.file_hints.take().is_some();
                self.url_click = None;
                if hints_cleared {
                    self.invalidate_frame();
                }
                if self.panel_open() || self.chrome_hit().is_some() || self.chrome.held {
                    return;
                }
                self.exit_copy_mode();
                self.focus_pane_at_pointer();
                if let Some(metrics) = self.renderer.as_ref().map(Renderer::cell_metrics) {
                    if self.terminal.input_modes().mouse_tracking() == MouseTracking::Off {
                        self.mouse_wheel_remainder = 0.0;
                        if let Some(inputs) = alternate_scroll_wheel_input(
                            &self.terminal,
                            delta,
                            metrics.height(),
                            &mut self.alternate_scroll_remainder,
                        ) {
                            self.wheel_remainder = 0.0;
                            self.write_terminal_input(inputs);
                            return;
                        }
                        self.alternate_scroll_remainder = 0.0;
                        let old = self.terminal.viewport_offset();
                        if scroll_terminal_for_wheel(
                            &mut self.terminal,
                            delta,
                            metrics.height(),
                            &mut self.wheel_remainder,
                        ) {
                            if self.config.window.smooth_scrolling
                                && let Some(renderer) = &mut self.renderer
                            {
                                renderer.animate_wheel(old, self.terminal.viewport_offset());
                            }
                            self.invalidate_frame();
                        }
                    } else {
                        self.wheel_remainder = 0.0;
                        self.alternate_scroll_remainder = 0.0;
                        let rows = wheel_scroll_rows(
                            delta,
                            metrics.height(),
                            &mut self.mouse_wheel_remainder,
                        );
                        let event = if rows > 0 {
                            MouseEvent::WheelUp
                        } else {
                            MouseEvent::WheelDown
                        };
                        for _ in 0..rows.unsigned_abs().min(100) {
                            self.send_mouse_event(event);
                        }
                    }
                }
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } if event.state == ElementState::Released => {
                self.hint_keys_held.remove(&event.physical_key);
                if !is_synthetic && self.window_close_keys_held.remove(&event.physical_key) {
                    return;
                }
                if self.should_forward_key_release(event.physical_key, is_synthetic) {
                    self.send_kitty_key(&event);
                }
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } if event.state == ElementState::Pressed => {
                if self.window_close_confirmation.is_some() {
                    if !is_synthetic && !event.repeat {
                        self.window_close_keys_held.insert(event.physical_key);
                        self.keyboard.discard_press(event.physical_key);
                        if self.handle_window_close_key(&event.logical_key) {
                            event_loop.exit();
                        }
                    }
                    return;
                }
                // A held dismissal key still belongs to the prompt after it closes.
                if event.repeat && self.window_close_keys_held.contains(&event.physical_key) {
                    return;
                }
                if !event.repeat && !is_synthetic {
                    self.window_close_keys_held.remove(&event.physical_key);
                }
                if is_synthetic && self.terminal.input_modes().keyboard_flags() != 0 {
                    return;
                }
                emit_diagnostic(format_args!(
                    "app event=keyboard logical={:?} physical={:?} text={:?}",
                    event.logical_key, event.physical_key, event.text
                ));
                if self.route_copy_mode_key(
                    &event.logical_key,
                    event.physical_key,
                    event.repeat,
                    is_synthetic,
                ) {
                    return;
                }
                if self.terminal.input_modes().keyboard_flags() != 0
                    && self.keyboard.begin_press(event.physical_key, event.repeat)
                {
                    return;
                }
                if self.route_url_hint_key(
                    &event.logical_key,
                    event.physical_key,
                    event.text.as_deref(),
                    event.repeat,
                ) {
                    return;
                }
                if self.workspace_notice.is_some() {
                    self.workspace_notice = None;
                    self.invalidate_frame();
                } else if self.workspace_confirmation.is_some() {
                    self.handle_workspace_confirmation_key(&event.logical_key);
                } else if self.workspace_name.is_some() {
                    self.handle_workspace_name_key(&event.logical_key, event.text.as_deref());
                } else if self.pane_startup_command_prompt.is_some() {
                    self.handle_pane_startup_command_key(&event.logical_key, event.text.as_deref());
                } else if self.saved_workspace_picker.is_some() {
                    self.handle_saved_workspace_picker_key(
                        &event.logical_key,
                        event.text.as_deref(),
                    );
                } else if self.tab_rename.is_some() {
                    self.handle_tab_rename_key(&event.logical_key, event.text.as_deref());
                } else if self.search.is_some() {
                    self.handle_search_key(&event.logical_key, event.text.as_deref());
                } else if self.palette.is_some() {
                    self.handle_palette_key(&event.logical_key, event.text.as_deref());
                    if self.terminal.copy_mode_active() {
                        self.hold_copy_mode_key(event.physical_key);
                    }
                } else if self.tab_picker.is_some() {
                    self.handle_tab_picker_key(&event.logical_key, event.text.as_deref());
                } else if let Some(command) = self.terminal_command(event.physical_key) {
                    if !event.repeat
                        || !matches!(
                            command,
                            Command::ToggleCopyMode
                                | Command::ToggleDeveloperHud
                                | Command::OpenFileHints
                                | Command::CopyLastOutput
                        )
                    {
                        self.dispatch_command(command);
                        if self.terminal.copy_mode_active() {
                            self.hold_copy_mode_key(event.physical_key);
                        }
                    }
                } else if self.is_search_shortcut(event.physical_key) {
                    self.url_hints = None;
                    self.file_hints = None;
                    self.search = Some(Search::default());
                    self.invalidate_frame();
                } else if self.send_kitty_key(&event) {
                    // Encoded or intentionally suppressed by the negotiated protocol.
                } else if let Some(bytes) =
                    function_key_input(&event.logical_key, event.physical_key, self.modifiers)
                {
                    self.write_terminal_input(bytes);
                } else if let Some(editing_key) =
                    editing_key_from_event(&event.logical_key, event.physical_key)
                {
                    self.write_terminal_input(terminal_editing_key_input(
                        self.terminal.active_screen(),
                        *self.terminal.input_modes(),
                        editing_key,
                        self.modifiers,
                    ));
                } else if let Some(cursor_key) = cursor_key_from_logical_key(&event.logical_key) {
                    self.write_terminal_input(terminal_cursor_key_input(
                        *self.terminal.input_modes(),
                        cursor_key,
                        self.modifiers,
                    ));
                } else {
                    let key = basic_key_from_logical_key(&event.logical_key);
                    let backspace = key == Some(BasicKey::Backspace)
                        || event.physical_key == PhysicalKey::Code(KeyCode::Backspace);
                    let bytes = if backspace {
                        Some(terminal_backspace_input(
                            self.terminal.active_screen(),
                            *self.terminal.input_modes(),
                            self.modifiers,
                        ))
                    } else {
                        terminal_key_input(
                            event.text.as_deref(),
                            key,
                            event.physical_key,
                            self.modifiers,
                        )
                    };
                    if let Some(bytes) = bytes {
                        emit_diagnostic(format_args!("app event=key-input bytes={}", bytes.len()));
                        let is_backspace = key == Some(BasicKey::Backspace)
                            || event.physical_key == PhysicalKey::Code(KeyCode::Backspace);
                        let pty_write_queued = self.write_terminal_input(bytes.clone());
                        if is_backspace {
                            emit_diagnostic(format_args!(
                                "app event=backspace-input state={:?} repeat={} logical={:?} physical={:?} committed_text={:?} committed_bytes={:?} selected_bytes={bytes:?} pty_write_requests=1 pty_write_queued={pty_write_queued}",
                                event.state,
                                event.repeat,
                                event.logical_key,
                                event.physical_key,
                                event.text,
                                event.text.as_deref().map(str::as_bytes),
                            ));
                        }
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                self.redraw_window(event_loop);
                self.finish_throughput_workload(event_loop);
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: PtyWake) {
        match event {
            PtyWake::OutputAvailable => {
                if self.pty_drain_deferred {
                    return;
                }
                // Clear before draining: output queued during the drain can arm a
                // successor wake, so no worker event is stranded by a race.
                self.pty_wake_pending.store(false, Ordering::Release);
                emit_diagnostic(format_args!("app event=pty-wake"));
                self.drain_pty_events(true);
            }
            PtyWake::ConfigChanged => self.reload_config(),
            PtyWake::ThroughputProbe => {
                let queued = self.write_terminal_input(b"probe\r".to_vec());
                assert!(queued, "throughput input command must be queued");
                if let Some(stats) = &mut self.throughput {
                    stats.probe_dispatch = stats.probe_requested.map(|start| start.elapsed());
                    stats.probe_dispatched = Some(Instant::now());
                }
            }
        }
        if self.session_exit_requested {
            event_loop.exit();
            return;
        }
        self.finish_throughput_workload(event_loop);
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.report_throughput();
        self.shutdown_sessions();
        #[cfg(target_os = "linux")]
        {
            // Release GPU/native effects before winit releases the display.
            self.renderer = None;
            self.window_effects = None;
            self.window = None;
            self.cursor_icon = None;
        }
    }
}

impl Application {
    fn shutdown_sessions(&mut self) {
        self.config_watcher.take();
        self.session_exit_requested = true;
        self.exited_panes.clear();
        self.pending_startup_command = None;
        self.file_hint_shell = FileHintShell::default();
        self.inherited_cwd = None;
        self.pty.take();
        self.inactive_panes.clear();
    }
}

fn pty_size_for_terminal(dimensions: TerminalDimensions) -> PtySize {
    PtySize::new(
        u16::try_from(dimensions.rows()).expect("terminal row limit fits PTY size"),
        u16::try_from(dimensions.columns()).expect("terminal column limit fits PTY size"),
    )
    .expect("terminal dimensions are nonzero")
}

fn spawn_local_shell(
    proxy: EventLoopProxy<PtyWake>,
    wake_pending: Arc<AtomicBool>,
    dimensions: TerminalDimensions,
    pane_id: PaneId,
    root: Option<PathBuf>,
    startup: SessionDefinition,
    shell: Option<&ShellConfig>,
) -> Result<(PtyWorker, Option<shell::FileHintRequests>), String> {
    let configuration =
        spawn_config_for_session(pty_size_for_terminal(dimensions), root, startup, shell);
    spawn_configured_session(proxy, wake_pending, pane_id, configuration)
}

fn spawn_configured_session(
    proxy: EventLoopProxy<PtyWake>,
    wake_pending: Arc<AtomicBool>,
    pane_id: PaneId,
    configuration: PtySpawnConfig,
) -> Result<(PtyWorker, Option<shell::FileHintRequests>), String> {
    let observer = startup::observer(pane_id);
    startup::milestone(pane_id, "session-preparation-begin");
    emit_diagnostic(format_args!("app event=pty-backend-start"));
    let backend = PortablePtyBackend::new();
    startup::milestone(pane_id, "pty-backend-created");
    emit_diagnostic(format_args!("app event=pty-session-spawn-start"));
    startup_milestone("pty-config-ready");
    startup::milestone(pane_id, "session-config-ready");
    let session = match shell::spawn(&backend, configuration, observer) {
        Ok(session) => session,
        Err(error) => {
            startup::milestone(pane_id, "session-spawn-failed");
            return Err(error);
        }
    };
    startup_milestone("pty-spawned");
    emit_diagnostic(format_args!("app event=pty-session-spawn-complete"));
    emit_diagnostic(format_args!("app event=pty-worker-start"));
    let file_hint_requests = session.file_hint_requests();
    match PtyWorker::start_with_notifier(session, move || {
        if !wake_pending.swap(true, Ordering::AcqRel)
            && proxy.send_event(PtyWake::OutputAvailable).is_err()
        {
            wake_pending.store(false, Ordering::Release);
        }
    }) {
        Ok(worker) => {
            startup::milestone(pane_id, "pty-worker-ready");
            emit_diagnostic(format_args!("app event=pty-worker-start-complete"));
            Ok((worker, file_hint_requests))
        }
        Err(error) => {
            startup::milestone(pane_id, "pty-worker-failed");
            Err(format!("could not start local shell worker: {error}"))
        }
    }
}

fn handle_background_pty_event(
    pane_id: PaneId,
    runtime: &mut PaneRuntime,
    event: PtyWorkerEvent,
) -> bool {
    match event {
        PtyWorkerEvent::Output(PtyOutput::Bytes(bytes)) => {
            let previous_output_version = runtime.parser.output_version();
            let replies = parse_terminal_output(&mut runtime.parser, &mut runtime.terminal, &bytes);
            let published = runtime.parser.output_version() != previous_output_version;
            if published {
                reconcile_terminal_selection(&mut runtime.terminal);
            }
            finish_background_pty_output(pane_id, runtime, &bytes, replies);
            published
        }
        PtyWorkerEvent::Output(PtyOutput::Eof | PtyOutput::Exited(_)) => false,
        PtyWorkerEvent::Error(error) => {
            runtime.file_hint_shell.cancel_request();
            eprintln!("background shell worker error: {error}");
            false
        }
    }
}

fn finish_background_pty_output(
    pane_id: PaneId,
    runtime: &mut PaneRuntime,
    bytes: &[u8],
    replies: Vec<Vec<u8>>,
) {
    startup::output(pane_id, bytes, &runtime.terminal);
    runtime
        .file_hint_shell
        .on_prompt(runtime.terminal.shell_prompt_version());
    if issue_startup_command_if_ready(
        &mut runtime.pending_startup_command,
        &runtime.terminal,
        runtime.pty.as_ref(),
    ) {
        runtime
            .file_hint_shell
            .record_input(true, runtime.terminal.shell_prompt_version());
        startup::milestone(pane_id, "startup-command-dispatched");
    }
    // OSC 52 is denied by the parser for every pane.
    runtime.terminal.take_osc52_write();
    if let Some(pty) = runtime.pty.as_ref() {
        for reply in replies {
            if let Err(error) = pty.write(reply) {
                eprintln!("could not reply to background shell: {error}");
            }
        }
    }
}

fn local_shell_spawn_config(size: PtySize) -> PtySpawnConfig {
    #[cfg(windows)]
    let (program, source) = windows_shell_program();
    #[cfg(windows)]
    emit_diagnostic(format_args!(
        "app event=local-shell-selected source={source:?} program={}",
        program.display()
    ));
    #[cfg(not(windows))]
    let program = std::env::var_os("SHELL")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/bin/sh"));

    #[cfg(windows)]
    return windows_local_shell_spawn_config(program, source, size);

    #[cfg(not(windows))]
    shell::with_posix_integration(PtySpawnConfig::new(program, size))
}

#[cfg(any(windows, test))]
fn windows_local_shell_spawn_config(
    program: PathBuf,
    source: WindowsShellSource,
    size: PtySize,
) -> PtySpawnConfig {
    startup_milestone("shell-integration-preparation-begin");
    let config = PtySpawnConfig::new(program, size);
    let config = match source {
        WindowsShellSource::PowerShellCore | WindowsShellSource::WindowsPowerShell => {
            shell::with_powershell_integration(config)
        }
        WindowsShellSource::ComSpec | WindowsShellSource::Cmd => {
            shell::with_cmd_integration(config)
        }
    };
    startup_milestone("shell-integration-preparation-end");
    config
}

fn spawn_config_for_session(
    size: PtySize,
    root: Option<PathBuf>,
    startup: SessionDefinition,
    shell: Option<&ShellConfig>,
) -> PtySpawnConfig {
    let root = match (root, &startup) {
        (Some(root), _) => Some(root),
        (None, SessionDefinition::LocalShell) => windows_user_home_directory(),
        (None, SessionDefinition::Command { .. }) => None,
    };
    let config = match startup {
        SessionDefinition::LocalShell => match shell {
            Some(shell) => {
                startup_milestone("shell-integration-preparation-begin");
                let config = shell::configured_spawn_config(shell, size);
                startup_milestone("shell-integration-preparation-end");
                config
            }
            None => local_shell_spawn_config(size),
        },
        SessionDefinition::Command { program, args } => {
            PtySpawnConfig::new(program, size).with_arguments(args.into_iter().map(OsString::from))
        }
    };
    match root {
        Some(root) => config.with_working_directory(root),
        None => config,
    }
}

#[cfg(windows)]
fn windows_user_home_directory() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|directory| directory.is_dir())
}

#[cfg(not(windows))]
fn windows_user_home_directory() -> Option<PathBuf> {
    None
}

fn parse_terminal_output(
    parser: &mut TerminalParser,
    terminal: &mut TerminalState,
    bytes: &[u8],
) -> Vec<Vec<u8>> {
    let mut remaining = bytes;
    while !remaining.is_empty() {
        match parser.advance(terminal, remaining) {
            Ok(()) => break,
            Err(error) => {
                eprintln!("could not apply local shell output: {error}");
                // A zero count cleared an invalid UTF-8 prefix or published an
                // expired update. Retrying starts from the new parser state.
                remaining = &remaining[error.bytes_consumed()..];
            }
        }
    }
    take_terminal_replies(terminal)
}

fn expire_terminal_output(
    parser: &mut TerminalParser,
    terminal: &mut TerminalState,
    now: Instant,
) -> bool {
    let previous_output_version = parser.output_version();
    if let Some(Err(error)) = parser.expire_synchronized_update(terminal, now) {
        eprintln!("could not apply synchronized shell output: {error}");
    }
    let published = parser.output_version() != previous_output_version;
    if published {
        reconcile_terminal_selection(terminal);
    }
    published
}

fn reconcile_terminal_selection(terminal: &mut TerminalState) {
    if terminal.copy_mode_active() {
        terminal.reconcile_copy_mode();
    } else {
        terminal.clear_selection();
    }
}

fn take_terminal_replies(terminal: &mut TerminalState) -> Vec<Vec<u8>> {
    let mut replies = Vec::new();
    while let Some(reply) = terminal.take_reply() {
        replies.push(reply.as_bytes().as_slice().to_vec());
    }
    while let Some(reply) = terminal.take_graphics_reply() {
        replies.push(reply);
    }
    replies
}

fn basic_key_from_logical_key(key: &Key) -> Option<BasicKey> {
    match key {
        Key::Named(NamedKey::Enter) => Some(BasicKey::Enter),
        Key::Named(NamedKey::Backspace) => Some(BasicKey::Backspace),
        Key::Named(NamedKey::Tab) => Some(BasicKey::Tab),
        Key::Named(NamedKey::Escape) => Some(BasicKey::Escape),
        _ => None,
    }
}

fn cursor_key_from_logical_key(key: &Key) -> Option<CursorKey> {
    match key {
        Key::Named(NamedKey::ArrowUp) => Some(CursorKey::Up),
        Key::Named(NamedKey::ArrowDown) => Some(CursorKey::Down),
        Key::Named(NamedKey::ArrowRight) => Some(CursorKey::Right),
        Key::Named(NamedKey::ArrowLeft) => Some(CursorKey::Left),
        _ => None,
    }
}

fn copy_mode_motion(key: &Key, modifiers: ModifiersState) -> Option<CopyModeMotion> {
    // The logical dollar sign may also be typed via AltGr.
    if matches!(key, Key::Character(character) if character == "$") {
        return Some(CopyModeMotion::RowEnd);
    }
    if !modifiers.is_empty() {
        return None;
    }
    match key {
        Key::Named(NamedKey::ArrowLeft) => Some(CopyModeMotion::Left),
        Key::Named(NamedKey::ArrowDown) => Some(CopyModeMotion::Down),
        Key::Named(NamedKey::ArrowUp) => Some(CopyModeMotion::Up),
        Key::Named(NamedKey::ArrowRight) => Some(CopyModeMotion::Right),
        Key::Named(NamedKey::PageDown) => Some(CopyModeMotion::PageDown),
        Key::Named(NamedKey::PageUp) => Some(CopyModeMotion::PageUp),
        Key::Character(character) => match character.as_str() {
            "h" => Some(CopyModeMotion::Left),
            "j" => Some(CopyModeMotion::Down),
            "k" => Some(CopyModeMotion::Up),
            "l" => Some(CopyModeMotion::Right),
            "0" => Some(CopyModeMotion::RowStart),
            "w" => Some(CopyModeMotion::NextWord),
            "b" => Some(CopyModeMotion::PreviousWord),
            "d" => Some(CopyModeMotion::PageDown),
            "u" => Some(CopyModeMotion::PageUp),
            _ => None,
        },
        _ => None,
    }
}

fn editing_key_from_event(key: &Key, physical_key: PhysicalKey) -> Option<EditingKey> {
    let logical = match key {
        Key::Named(NamedKey::Delete) => Some(EditingKey::Delete),
        Key::Named(NamedKey::Home) => Some(EditingKey::Home),
        Key::Named(NamedKey::End) => Some(EditingKey::End),
        Key::Named(NamedKey::PageUp) => Some(EditingKey::PageUp),
        Key::Named(NamedKey::PageDown) => Some(EditingKey::PageDown),
        _ => None,
    };
    logical.or(match physical_key {
        PhysicalKey::Code(KeyCode::Delete) => Some(EditingKey::Delete),
        PhysicalKey::Code(KeyCode::Home) => Some(EditingKey::Home),
        PhysicalKey::Code(KeyCode::End) => Some(EditingKey::End),
        PhysicalKey::Code(KeyCode::PageUp) => Some(EditingKey::PageUp),
        PhysicalKey::Code(KeyCode::PageDown) => Some(EditingKey::PageDown),
        _ => None,
    })
}

fn function_key_input(
    key: &Key,
    physical_key: PhysicalKey,
    modifiers: ModifiersState,
) -> Option<Vec<u8>> {
    use terminal_core::FunctionKey;
    let logical = match key {
        Key::Named(NamedKey::F1) => Some(FunctionKey::F1),
        Key::Named(NamedKey::F2) => Some(FunctionKey::F2),
        Key::Named(NamedKey::F3) => Some(FunctionKey::F3),
        Key::Named(NamedKey::F4) => Some(FunctionKey::F4),
        Key::Named(NamedKey::F5) => Some(FunctionKey::F5),
        Key::Named(NamedKey::F6) => Some(FunctionKey::F6),
        Key::Named(NamedKey::F7) => Some(FunctionKey::F7),
        Key::Named(NamedKey::F8) => Some(FunctionKey::F8),
        Key::Named(NamedKey::F9) => Some(FunctionKey::F9),
        Key::Named(NamedKey::F10) => Some(FunctionKey::F10),
        Key::Named(NamedKey::F11) => Some(FunctionKey::F11),
        Key::Named(NamedKey::F12) => Some(FunctionKey::F12),
        _ => None,
    };
    let key = logical.or(match physical_key {
        PhysicalKey::Code(KeyCode::F1) => Some(FunctionKey::F1),
        PhysicalKey::Code(KeyCode::F2) => Some(FunctionKey::F2),
        PhysicalKey::Code(KeyCode::F3) => Some(FunctionKey::F3),
        PhysicalKey::Code(KeyCode::F4) => Some(FunctionKey::F4),
        PhysicalKey::Code(KeyCode::F5) => Some(FunctionKey::F5),
        PhysicalKey::Code(KeyCode::F6) => Some(FunctionKey::F6),
        PhysicalKey::Code(KeyCode::F7) => Some(FunctionKey::F7),
        PhysicalKey::Code(KeyCode::F8) => Some(FunctionKey::F8),
        PhysicalKey::Code(KeyCode::F9) => Some(FunctionKey::F9),
        PhysicalKey::Code(KeyCode::F10) => Some(FunctionKey::F10),
        PhysicalKey::Code(KeyCode::F11) => Some(FunctionKey::F11),
        PhysicalKey::Code(KeyCode::F12) => Some(FunctionKey::F12),
        _ => None,
    })?;
    Some(terminal_core::encode_function_key(
        key,
        terminal_core::KeyModifiers {
            shift: modifiers.shift_key(),
            alt: modifiers.alt_key(),
            control: modifiers.control_key(),
        },
    ))
}

fn terminal_mouse_button(button: MouseButton) -> Option<TerminalMouseButton> {
    match button {
        MouseButton::Left => Some(TerminalMouseButton::Left),
        MouseButton::Middle => Some(TerminalMouseButton::Middle),
        MouseButton::Right => Some(TerminalMouseButton::Right),
        _ => None,
    }
}

fn terminal_cell_at(
    position: PhysicalPosition<f64>,
    metrics: CellMetrics,
    dimensions: TerminalDimensions,
) -> Option<(usize, usize)> {
    if !position.x.is_finite() || !position.y.is_finite() || position.x < 0.0 || position.y < 0.0 {
        return None;
    }
    let column = (position.x / f64::from(metrics.width())) as usize;
    let row = (position.y / f64::from(metrics.height())) as usize;
    (column < dimensions.columns() && row < dimensions.rows()).then_some((column, row))
}

fn target_at_pointer(
    terminal: &TerminalState,
    position: PhysicalPosition<f64>,
    metrics: CellMetrics,
) -> Option<&str> {
    let (column, row) = terminal_cell_at(position, metrics, terminal.dimensions())?;
    terminal.target_at_viewport(row, column)
}

/// Routes wheel motion through the primary-screen viewport only.
fn scroll_terminal_for_wheel(
    terminal: &mut TerminalState,
    delta: MouseScrollDelta,
    cell_height: u32,
    remainder: &mut f64,
) -> bool {
    if terminal.active_screen() != terminal_core::ScreenKind::Primary
        || terminal.scrollback_len() == 0
    {
        *remainder = 0.0;
        return false;
    }
    terminal.scroll_viewport_rows(wheel_scroll_rows(delta, cell_height, remainder))
}

fn alternate_scroll_wheel_input(
    terminal: &TerminalState,
    delta: MouseScrollDelta,
    cell_height: u32,
    remainder: &mut f64,
) -> Option<Vec<u8>> {
    if terminal.active_screen() != terminal_core::ScreenKind::Alternate
        || !terminal.alternate_scroll()
        || terminal.input_modes().mouse_tracking() != MouseTracking::Off
    {
        return None;
    }
    let rows = wheel_scroll_rows(delta, cell_height, remainder);
    let key = if rows > 0 {
        CursorKey::Up
    } else {
        CursorKey::Down
    };
    Some(
        terminal_cursor_key_input(*terminal.input_modes(), key, ModifiersState::empty())
            .repeat(rows.unsigned_abs().min(100) as usize),
    )
}

/// Converts platform line/pixel wheel deltas to whole terminal rows, retaining
/// sub-row motion so precision wheels and touchpads can eventually move a row.
fn wheel_scroll_rows(delta: MouseScrollDelta, cell_height: u32, remainder: &mut f64) -> i32 {
    let rows = match delta {
        MouseScrollDelta::LineDelta(_, y) => f64::from(y) * 3.0,
        MouseScrollDelta::PixelDelta(position) => position.y / f64::from(cell_height.max(1)),
    };
    if !rows.is_finite() {
        return 0;
    }
    let total = (*remainder + rows).clamp(f64::from(i32::MIN), f64::from(i32::MAX));
    let whole = total.trunc() as i32;
    *remainder = total - f64::from(whole);
    whole
}

fn basic_key_input(text: Option<&str>, key: Option<BasicKey>) -> Option<Vec<u8>> {
    let named_key = match key {
        Some(BasicKey::Enter) => Some(vec![b'\r']),
        Some(BasicKey::Backspace) => Some(vec![basic_backspace_byte_for_platform(cfg!(windows))]),
        Some(BasicKey::Tab) => Some(vec![b'\t']),
        Some(BasicKey::Escape) => Some(vec![0x1b]),
        None => None,
    };
    named_key.or_else(|| {
        text.filter(|text| !text.is_empty())
            .map(|text| text.as_bytes().to_vec())
    })
}

fn terminal_cursor_key_input(
    modes: InputModes,
    key: CursorKey,
    modifiers: ModifiersState,
) -> Vec<u8> {
    encode_modified_cursor_key(modes, key, xterm_modifier(modifiers))
}

fn xterm_modifier(modifiers: ModifiersState) -> u8 {
    1 + u8::from(modifiers.shift_key())
        + 2 * u8::from(modifiers.alt_key())
        + 4 * u8::from(modifiers.control_key())
}

fn terminal_owns_editing_shortcuts(screen: ScreenKind, modes: InputModes) -> bool {
    terminal_owns_selection_shortcuts(screen, modes)
        && modes.cursor_keys() == terminal_core::CursorKeyMode::Normal
}

fn terminal_owns_selection_shortcuts(screen: ScreenKind, modes: InputModes) -> bool {
    screen == ScreenKind::Primary
        && modes.mouse_tracking() == MouseTracking::Off
        && !modes.keyboard_reporting_requested()
}

fn terminal_editing_key_input(
    screen: ScreenKind,
    modes: InputModes,
    key: EditingKey,
    modifiers: ModifiersState,
) -> Vec<u8> {
    if key == EditingKey::Delete
        && modifiers == ModifiersState::CONTROL
        && terminal_owns_editing_shortcuts(screen, modes)
    {
        return b"\x1bd".to_vec();
    }
    encode_modified_editing_key(modes, key, xterm_modifier(modifiers))
}

fn terminal_backspace_input(
    screen: ScreenKind,
    modes: InputModes,
    modifiers: ModifiersState,
) -> Vec<u8> {
    if modes.keyboard_reporting_requested() && !modifiers.is_empty() {
        let modifier = xterm_modifier(modifiers);
        return if modes.modify_other_keys() != 0 {
            format!("\x1b[27;{modifier};127~").into_bytes()
        } else {
            format!("\x1b[127;{modifier}u").into_bytes()
        };
    }
    if modifiers == ModifiersState::CONTROL {
        return if terminal_owns_editing_shortcuts(screen, modes) {
            vec![0x17]
        } else {
            vec![0x08]
        };
    }
    let mut bytes = Vec::new();
    if modifiers.alt_key() {
        bytes.push(0x1b);
    }
    bytes.push(if modifiers.control_key() {
        0x08
    } else {
        basic_backspace_byte_for_platform(cfg!(windows))
    });
    bytes
}

fn terminal_key_input(
    text: Option<&str>,
    key: Option<BasicKey>,
    physical_key: PhysicalKey,
    modifiers: ModifiersState,
) -> Option<Vec<u8>> {
    if modifiers == ModifiersState::CONTROL
        && let PhysicalKey::Code(code) = physical_key
        && let Some(byte) = control_letter_byte(code)
    {
        return Some(vec![byte]);
    }
    basic_key_input(text, key)
}

fn control_letter_byte(code: KeyCode) -> Option<u8> {
    Some(match code {
        KeyCode::KeyA => 0x01,
        KeyCode::KeyB => 0x02,
        KeyCode::KeyC => 0x03,
        KeyCode::KeyD => 0x04,
        KeyCode::KeyE => 0x05,
        KeyCode::KeyF => 0x06,
        KeyCode::KeyG => 0x07,
        KeyCode::KeyH => 0x08,
        KeyCode::KeyI => 0x09,
        KeyCode::KeyJ => 0x0a,
        KeyCode::KeyK => 0x0b,
        KeyCode::KeyL => 0x0c,
        KeyCode::KeyM => 0x0d,
        KeyCode::KeyN => 0x0e,
        KeyCode::KeyO => 0x0f,
        KeyCode::KeyP => 0x10,
        KeyCode::KeyQ => 0x11,
        KeyCode::KeyR => 0x12,
        KeyCode::KeyS => 0x13,
        KeyCode::KeyT => 0x14,
        KeyCode::KeyU => 0x15,
        KeyCode::KeyV => 0x16,
        KeyCode::KeyW => 0x17,
        KeyCode::KeyX => 0x18,
        KeyCode::KeyY => 0x19,
        KeyCode::KeyZ => 0x1a,
        _ => return None,
    })
}

fn basic_backspace_byte_for_platform(_windows: bool) -> u8 {
    0x7f
}

#[cfg(any(windows, test))]
fn select_windows_shell(
    pwsh: Option<PathBuf>,
    windows_powershell: Option<PathBuf>,
    comspec: Option<PathBuf>,
) -> (PathBuf, WindowsShellSource) {
    if let Some(program) = pwsh {
        (program, WindowsShellSource::PowerShellCore)
    } else if let Some(program) = windows_powershell {
        (program, WindowsShellSource::WindowsPowerShell)
    } else if let Some(program) = comspec {
        (program, WindowsShellSource::ComSpec)
    } else {
        (PathBuf::from("cmd.exe"), WindowsShellSource::Cmd)
    }
}

#[cfg(windows)]
fn windows_shell_program() -> (PathBuf, WindowsShellSource) {
    startup_milestone("shell-discovery-begin");
    let pwsh = executable_on_path("pwsh.exe");
    let windows_powershell = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .map(|root| {
            root.join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")
        })
        .filter(|program| program.is_file())
        .or_else(|| executable_on_path("powershell.exe"));
    let comspec = std::env::var_os("COMSPEC")
        .map(PathBuf::from)
        .filter(|program| program.is_file())
        .or_else(|| {
            std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .map(|root| root.join("System32").join("cmd.exe"))
                .filter(|program| program.is_file())
        });
    startup_milestone("shell-discovery-end");
    select_windows_shell(pwsh, windows_powershell, comspec)
}

#[cfg(windows)]
fn executable_on_path(executable: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(executable))
        .find(|program| program.is_file())
}

fn terminal_dimensions_for_viewport(
    size: PhysicalSize<u32>,
    metrics: CellMetrics,
) -> Option<TerminalDimensions> {
    if size.width == 0 || size.height == 0 {
        return None;
    }
    let columns = (size.width as usize / metrics.width() as usize).clamp(1, MAX_COLUMNS);
    let rows = (size.height as usize / metrics.height() as usize)
        .clamp(1, MAX_ROWS)
        .min(MAX_GRID_CELLS / columns);
    TerminalDimensions::new(columns, rows).ok()
}

fn pane_dimensions(
    workspace: &Workspace,
    size: PhysicalSize<u32>,
    metrics: CellMetrics,
) -> Vec<(PaneId, TerminalDimensions)> {
    let surface = PaneRect {
        x: 0,
        y: 0,
        width: size.width,
        height: size.height,
    };
    workspace
        .tabs()
        .iter()
        .flat_map(|tab| tab.pane_rects(surface))
        .filter_map(|(pane, rect)| {
            terminal_dimensions_for_viewport(PhysicalSize::new(rect.width, rect.height), metrics)
                .map(|dimensions| (pane, dimensions))
        })
        .collect()
}

fn config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("TERMINAL_CONFIG") {
        return PathBuf::from(path);
    }
    app_storage_directory().join("config.toml")
}

fn app_storage_directory() -> PathBuf {
    let directory = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    };
    directory
        .unwrap_or_else(|| PathBuf::from("."))
        .join("terminal")
}

fn apply_pane_roots(
    layout: &mut LayoutDefinition,
    roots: &mut impl Iterator<Item = Option<PathBuf>>,
) {
    match layout {
        LayoutDefinition::Pane { project_root, .. } => {
            *project_root = roots.next().expect("one root per pane")
        }
        LayoutDefinition::Split { first, second, .. } => {
            apply_pane_roots(first, roots);
            apply_pane_roots(second, roots);
        }
    }
}

impl Application {
    fn handle_pane_startup_command_key(&mut self, key: &Key, text: Option<&str>) {
        let Some(mut command) = self.pane_startup_command_prompt.take() else {
            return;
        };
        match key {
            Key::Named(NamedKey::Escape) => {}
            Key::Named(NamedKey::Enter) => {
                let trimmed = command.trim();
                if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                    self.pane_startup_command_prompt = Some(command);
                } else {
                    self.workspace
                        .set_focused_pane_startup_command(Some(trimmed.to_owned()));
                }
            }
            Key::Named(NamedKey::Backspace) => {
                command.pop();
                self.pane_startup_command_prompt = Some(command);
            }
            _ => {
                if !self.modifiers.control_key()
                    && !self.modifiers.alt_key()
                    && !self.modifiers.super_key()
                    && let Some(text) = text
                {
                    command.extend(text.chars().filter(|character| !character.is_control()));
                }
                self.pane_startup_command_prompt = Some(command);
            }
        }
        self.invalidate_frame();
    }

    fn handle_workspace_name_key(&mut self, key: &Key, text: Option<&str>) {
        let Some(mut name) = self.workspace_name.take() else {
            return;
        };
        match key {
            Key::Named(NamedKey::Escape) => {}
            Key::Named(NamedKey::Enter) => {
                name = name.trim().to_owned();
                if name.is_empty() {
                    self.workspace_name = Some(name);
                } else {
                    match SavedWorkspaces::load(&self.saved_workspaces_path) {
                        Ok(store) if store.contains(&name) => {
                            self.workspace_confirmation =
                                Some(WorkspaceConfirmation::Overwrite(name))
                        }
                        Ok(_) => self.save_workspace(name),
                        Err(error) => {
                            self.workspace_notice =
                                Some(format!("Could not read saved workspaces: {error}"))
                        }
                    }
                }
            }
            Key::Named(NamedKey::Backspace) => {
                name.pop();
                self.workspace_name = Some(name);
            }
            _ => {
                if !self.modifiers.control_key()
                    && !self.modifiers.alt_key()
                    && !self.modifiers.super_key()
                    && let Some(text) = text
                {
                    name.push_str(text);
                }
                self.workspace_name = Some(name);
            }
        }
        self.invalidate_frame();
    }

    fn handle_saved_workspace_picker_key(&mut self, key: &Key, text: Option<&str>) {
        let Some((mut picker, mode)) = self.saved_workspace_picker.take() else {
            return;
        };
        let mut chosen = None;
        let mut close = false;
        match key {
            Key::Named(NamedKey::Escape) => close = true,
            Key::Named(NamedKey::Enter) => {
                chosen = picker.chosen();
                close = chosen.is_some();
            }
            Key::Named(NamedKey::Backspace) => picker.backspace(),
            Key::Named(NamedKey::ArrowUp) => picker.move_selection(-1),
            Key::Named(NamedKey::ArrowDown) => picker.move_selection(1),
            _ if !self.modifiers.control_key()
                && !self.modifiers.alt_key()
                && !self.modifiers.super_key() =>
            {
                if let Some(text) = text {
                    picker.push_text(text);
                }
            }
            _ => {}
        }
        if !close {
            self.saved_workspace_picker = Some((picker, mode));
        }
        if let Some(PaletteAction::SavedWorkspace(name)) = chosen {
            match mode {
                SavedPickerMode::Open => self.open_saved_workspace(&name),
                SavedPickerMode::Delete => {
                    self.workspace_confirmation = Some(WorkspaceConfirmation::Delete(name))
                }
            }
        }
        self.invalidate_frame();
    }

    fn handle_workspace_confirmation_key(&mut self, key: &Key) {
        let Some(confirmation) = self.workspace_confirmation.take() else {
            return;
        };
        if matches!(key, Key::Character(value) if value.eq_ignore_ascii_case("y")) {
            match confirmation {
                WorkspaceConfirmation::Overwrite(name) => self.save_workspace(name),
                WorkspaceConfirmation::Delete(name) => self.delete_saved_workspace(&name),
            }
        } else if !matches!(
            key,
            Key::Named(NamedKey::Escape) | Key::Named(NamedKey::Enter) | Key::Character(_)
        ) {
            self.workspace_confirmation = Some(confirmation);
        }
        self.invalidate_frame();
    }

    fn workspace_overlay(&self) -> Option<TextOverlay> {
        let lines = if let Some(message) = &self.workspace_notice {
            vec![OverlayLine {
                text: format!(" {message}  Enter/Esc dismiss"),
                selected: true,
                accent_column: None,
            }]
        } else if let Some(confirmation) = &self.workspace_confirmation {
            let prompt = match confirmation {
                WorkspaceConfirmation::Overwrite(name) => {
                    format!(" Replace saved workspace '{name}'?")
                }
                WorkspaceConfirmation::Delete(name) => format!(" Delete saved workspace '{name}'?"),
            };
            vec![OverlayLine {
                text: format!("{prompt}  Y confirm  Esc cancel"),
                selected: true,
                accent_column: None,
            }]
        } else if let Some(name) = &self.workspace_name {
            vec![OverlayLine {
                text: format!(" Save Current Workspace: {name}  Enter save  Esc cancel"),
                selected: true,
                accent_column: None,
            }]
        } else if let Some(command) = &self.pane_startup_command_prompt {
            vec![OverlayLine {
                text: format!(" Set Pane Startup Command: {command}  Enter set  Esc cancel"),
                selected: true,
                accent_column: None,
            }]
        } else if let Some((picker, mode)) = &self.saved_workspace_picker {
            let title = match mode {
                SavedPickerMode::Open => "Open Workspace",
                SavedPickerMode::Delete => "Delete Workspace",
            };
            let mut lines = vec![OverlayLine {
                text: format!(" {title} > {}", picker.query()),
                selected: false,
                accent_column: None,
            }];
            let matches = picker.matches();
            if matches.is_empty() {
                lines.push(OverlayLine {
                    text: " No saved workspaces".into(),
                    selected: false,
                    accent_column: None,
                });
            } else {
                lines.extend(
                    matches
                        .iter()
                        .enumerate()
                        .map(|(index, entry)| OverlayLine {
                            text: format!(
                                " {} {}",
                                if index == picker.selected() { '>' } else { ' ' },
                                entry.name
                            ),
                            selected: index == picker.selected(),
                            accent_column: None,
                        }),
                );
            }
            lines
        } else {
            return None;
        };
        Some(TextOverlay {
            lines,
            bottom: false,
            search_matches: Vec::new(),
            search_markers: Vec::new(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ConfigMetadata {
    len: u64,
    modified: Option<std::time::SystemTime>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ConfigWatchState {
    metadata: Option<ConfigMetadata>,
    fingerprint: Option<u64>,
}

impl ConfigWatchState {
    fn capture(path: &std::path::Path) -> Self {
        let mut state = Self::default();
        let _ = state.poll(path);
        state
    }

    fn poll(&mut self, path: &std::path::Path) -> bool {
        self.poll_with(path, config_fingerprint)
    }

    fn poll_with(
        &mut self,
        path: &std::path::Path,
        read_fingerprint: impl FnOnce(&std::path::Path) -> Option<u64>,
    ) -> bool {
        let metadata = std::fs::metadata(path).ok().map(|meta| ConfigMetadata {
            len: meta.len(),
            modified: meta.modified().ok(),
        });
        self.poll_with_metadata(metadata, || read_fingerprint(path))
    }

    fn poll_with_metadata(
        &mut self,
        metadata: Option<ConfigMetadata>,
        read_fingerprint: impl FnOnce() -> Option<u64>,
    ) -> bool {
        let Some(current_meta) = metadata else {
            let changed = self.fingerprint.is_some();
            self.metadata = None;
            self.fingerprint = None;
            return changed;
        };
        if current_meta.modified.is_some()
            && self.fingerprint.is_some()
            && self.metadata == Some(current_meta)
        {
            return false;
        }
        let current_fingerprint = read_fingerprint();
        self.metadata = current_fingerprint.map(|_| current_meta);
        let changed = current_fingerprint != self.fingerprint;
        self.fingerprint = current_fingerprint;
        changed
    }
}

struct ConfigWatcher {
    stop_tx: Option<std::sync::mpsc::Sender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ConfigWatcher {
    fn spawn(
        path: PathBuf,
        interval: Duration,
        mut on_change: impl FnMut() -> bool + Send + 'static,
    ) -> Self {
        let mut state = ConfigWatchState::capture(&path);
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("config-watcher".into())
            .spawn(move || {
                loop {
                    match stop_rx.recv_timeout(interval) {
                        Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    if state.poll(&path) && !on_change() {
                        break;
                    }
                }
            })
            .ok();
        Self {
            stop_tx: Some(stop_tx),
            handle,
        }
    }

    fn stop(&mut self) {
        self.stop_tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ConfigWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn config_fingerprint(path: &std::path::Path) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let bytes = std::fs::read(path).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    Some(hasher.finish())
}

fn font_request(font: &FontConfig) -> FontRequest {
    match &font.family {
        Some(family) => FontRequest::Family(family.clone()),
        None => FontRequest::SystemMonospace,
    }
}

fn set_terminal_theme_colors(terminal: &mut TerminalState, theme: &Theme) {
    let channels = |Rgb(red, green, blue)| [red, green, blue];
    terminal.set_default_colors(channels(theme.foreground), channels(theme.background));
    terminal.set_ansi_colors(theme.ansi.map(channels));
}

fn render_theme(theme: &terminal_config::Theme) -> RenderTheme {
    let rgba = |color: Rgb, alpha: f32| {
        Rgba([
            color.0 as f32 / 255.0,
            color.1 as f32 / 255.0,
            color.2 as f32 / 255.0,
            alpha,
        ])
    };
    let mut ui = UiRenderTheme {
        background: rgba(theme.ui_background.unwrap_or(theme.background), 1.0),
        foreground: rgba(theme.ui_foreground.unwrap_or(theme.foreground), 1.0),
        selected_background: rgba(
            theme
                .ui_selected_background
                .unwrap_or(theme.selection_background),
            1.0,
        ),
        selected_foreground: rgba(
            theme.ui_foreground.unwrap_or(theme.selection_foreground),
            1.0,
        ),
        accent: rgba(theme.selection_foreground, 1.0),
        ..UiRenderTheme::default()
    };
    // Semantic secondary colors follow either light or dark surfaces by default.
    // Scrollbar defaults retain their independent appearance; explicit overrides
    // below still apply to both their established consumers and the palette.
    for channel in 0..3 {
        ui.muted.0[channel] = ui.foreground.0[channel] * 0.86 + ui.background.0[channel] * 0.14;
        ui.border.0[channel] = ui.foreground.0[channel] * 0.28 + ui.background.0[channel] * 0.72;
    }
    ui.muted.0[3] = 1.0;
    if let Some(muted) = theme.ui_muted {
        ui.muted = rgba(muted, 1.0);
        ui.scrollbar_thumb = ui.muted;
    }
    if let Some(accent) = theme.ui_accent {
        ui.accent = rgba(accent, 1.0);
        ui.focus_border = ui.accent;
        ui.search_marker = rgba(accent, 0.75);
        ui.search_active_marker = ui.accent;
        ui.search_match_foreground = ui.foreground;
        ui.search_match_background = ui.accent;
    }
    if let Some(border) = theme.ui_border {
        ui.border = rgba(border, 1.0);
        ui.scrollbar_track = rgba(border, 0.65);
        ui.scrollbar_track_hover = ui.border;
    }
    if let Some(foreground) = theme.ui_foreground {
        ui.scrollbar_thumb_hover = rgba(foreground, 1.0);
    }
    ui.search_active_background = ui.selected_background;
    if let Some(color) = theme.search_match_background {
        ui.search_match_background = rgba(color, 1.0);
    }
    if let Some(color) = theme.search_active_background {
        ui.search_active_background = rgba(color, 1.0);
    }
    if let Some(color) = theme.scrollbar_thumb {
        ui.scrollbar_thumb = rgba(color, 1.0);
    }
    if let Some(color) = theme.scrollbar_thumb_hover {
        ui.scrollbar_thumb_hover = rgba(color, 1.0);
    }
    RenderTheme {
        foreground: rgba(theme.foreground, 1.0),
        background: rgba(theme.background, 1.0),
        cursor: rgba(theme.cursor, 0.45),
        selection_foreground: rgba(theme.selection_foreground, 1.0),
        selection_background: rgba(theme.selection_background, 1.0),
        ansi: theme.ansi.map(|color| rgba(color, 1.0)),
        ui,
    }
}

#[cfg(test)]
mod theme_resolution_tests {
    use super::{Application, Config, PaletteAction, Rgb, Theme, render_theme};
    use terminal_config::ThemePreset;

    #[test]
    fn secondary_ui_colors_follow_light_and_dark_themes_and_explicit_overrides() {
        let dark =
            Config::parse("[theme]\nbackground = '#101820'\nforeground = '#e0e8f0'").unwrap();
        let light =
            Config::parse("[theme]\nbackground = '#f0f4f8'\nforeground = '#182028'").unwrap();
        let dark = render_theme(&dark.theme).ui;
        let light = render_theme(&light.theme).ui;
        assert!(dark.muted.0[0] > dark.background.0[0]);
        assert!(light.muted.0[0] < light.background.0[0]);
        assert_ne!(light.border, dark.border);
        let explicit =
            Config::parse("[theme]\nui_muted = '#123456'\nui_border = '#654321'").unwrap();
        let resolved = render_theme(&explicit.theme).ui;
        assert_eq!(
            resolved.muted.0,
            [18.0 / 255.0, 52.0 / 255.0, 86.0 / 255.0, 1.0]
        );
        assert_eq!(
            resolved.border.0,
            [101.0 / 255.0, 67.0 / 255.0, 33.0 / 255.0, 1.0]
        );
    }

    #[test]
    fn semantic_colors_fall_back_independently() {
        let config =
            Config::parse("[theme]\nbackground = '#101112'\nui_accent = '#ff79c6'").unwrap();
        let resolved = render_theme(&config.theme);
        assert_eq!(resolved.ui.background, resolved.background);
        assert_eq!(resolved.ui.foreground, resolved.foreground);
        assert_eq!(
            resolved.ui.selected_background,
            resolved.selection_background
        );
        assert_eq!(
            resolved.ui.accent.0,
            [1.0, 121.0 / 255.0, 198.0 / 255.0, 1.0]
        );
        assert_eq!(resolved.ui.focus_border, resolved.ui.accent);
        assert_ne!(resolved.ui.search_marker, resolved.ui.search_active_marker);
        assert_eq!(resolved.ui.search_match_background, resolved.ui.accent);
        assert_eq!(
            resolved.ui.scrollbar_thumb,
            terminal_renderer::UiRenderTheme::default().scrollbar_thumb
        );
    }

    #[test]
    fn specific_colors_override_semantic_colors() {
        let config = Config::parse("[theme]\nui_selected_background = '#010203'\nui_accent = '#040506'\nui_muted = '#070809'\nui_foreground = '#0a0b0c'\nsearch_match_background = '#0d0e0f'\nsearch_active_background = '#101112'\nscrollbar_thumb = '#131415'\nscrollbar_thumb_hover = '#161718'").unwrap();
        let resolved = render_theme(&config.theme).ui;
        let rgb = |c: Rgb| {
            [
                c.0 as f32 / 255.0,
                c.1 as f32 / 255.0,
                c.2 as f32 / 255.0,
                1.0,
            ]
        };
        assert_eq!(resolved.selected_background.0, rgb(Rgb(1, 2, 3)));
        assert_eq!(resolved.selected_foreground.0, rgb(Rgb(10, 11, 12)));
        assert_eq!(resolved.search_match_background.0, rgb(Rgb(13, 14, 15)));
        assert_eq!(resolved.search_active_background.0, rgb(Rgb(16, 17, 18)));
        assert_eq!(resolved.scrollbar_thumb.0, rgb(Rgb(19, 20, 21)));
        assert_eq!(resolved.scrollbar_thumb_hover.0, rgb(Rgb(22, 23, 24)));
        assert_eq!(resolved.search_marker.0[0..3], resolved.accent.0[0..3]);
        assert!(resolved.search_marker.0[3] < resolved.search_active_marker.0[3]);
    }

    #[test]
    fn built_in_themes_resolve_terminal_and_semantic_colors_together() {
        let theme = Theme::from_preset(ThemePreset::SolarizedLight);
        let resolved = render_theme(&theme);
        let rgb = |color: Rgb| {
            [
                color.0 as f32 / 255.0,
                color.1 as f32 / 255.0,
                color.2 as f32 / 255.0,
                1.0,
            ]
        };
        assert_eq!(resolved.background.0, rgb(Rgb(253, 246, 227)));
        assert_eq!(resolved.selection_background.0, rgb(Rgb(238, 232, 213)));
        assert_eq!(resolved.ansi[1].0, rgb(Rgb(220, 50, 47)));
        assert_eq!(resolved.ui.background, resolved.background);
        assert_eq!(
            resolved.ui.selected_background,
            resolved.selection_background
        );
        assert_eq!(resolved.ui.scrollbar_thumb.0, rgb(Rgb(131, 148, 150)));
        assert_eq!(resolved.ui.search_match_background, resolved.ui.accent);

        let overridden = Config::parse(
            "[theme]\npreset = 'solarized_light'\nsearch_match_background = '#010203'\nscrollbar_thumb = '#040506'",
        )
        .unwrap();
        let resolved = render_theme(&overridden.theme);
        assert_eq!(resolved.ui.search_match_background.0, rgb(Rgb(1, 2, 3)));
        assert_eq!(resolved.ui.scrollbar_thumb.0, rgb(Rgb(4, 5, 6)));
    }

    #[test]
    fn palette_theme_action_updates_the_running_configuration() {
        let mut app = Application::default();
        app.dispatch_palette_action(PaletteAction::Theme(ThemePreset::SolarizedDark));
        assert_eq!(app.config.theme.preset, Some(ThemePreset::SolarizedDark));
        assert_eq!(app.config.theme.background, Rgb(0, 43, 54));
    }

    fn contrast_ratio(first: Rgb, second: Rgb) -> f64 {
        fn luminance(color: Rgb) -> f64 {
            let channel = |value: u8| {
                let value = f64::from(value) / 255.0;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(color.0) + 0.7152 * channel(color.1) + 0.0722 * channel(color.2)
        }
        let (lighter, darker) = {
            let first = luminance(first);
            let second = luminance(second);
            (first.max(second), first.min(second))
        };
        (lighter + 0.05) / (darker + 0.05)
    }

    #[test]
    fn added_presets_keep_terminal_and_ui_text_contrast_readable() {
        for preset in [
            ThemePreset::CatppuccinMocha,
            ThemePreset::TokyoNight,
            ThemePreset::Dracula,
            ThemePreset::GruvboxDark,
            ThemePreset::RetroTerminal,
            ThemePreset::Cyberpunk,
            ThemePreset::NeonLight,
        ] {
            let theme = Theme::from_preset(preset);
            let ui_background = theme.ui_background.unwrap();
            let ui_foreground = theme.ui_foreground.unwrap();
            let ui_selection = theme.ui_selected_background.unwrap();
            let ui_muted = theme.ui_muted.unwrap();
            let ui_accent = theme.ui_accent.unwrap();
            let search_background = theme.search_match_background.unwrap();
            let scrollbar = theme.scrollbar_thumb.unwrap();
            assert!(
                contrast_ratio(theme.foreground, theme.background) >= 4.5,
                "{} terminal",
                preset.identifier()
            );
            assert!(
                contrast_ratio(theme.cursor, theme.background) >= 3.0,
                "{} cursor",
                preset.identifier()
            );
            assert!(
                contrast_ratio(theme.selection_foreground, theme.selection_background) >= 4.5,
                "{} selection",
                preset.identifier()
            );
            assert!(
                contrast_ratio(ui_foreground, ui_background) >= 4.5,
                "{} palette",
                preset.identifier()
            );
            assert!(
                contrast_ratio(ui_muted, ui_background) >= 4.5,
                "{} muted UI text",
                preset.identifier()
            );
            assert!(
                contrast_ratio(ui_accent, ui_background) >= 3.0,
                "{} UI accent",
                preset.identifier()
            );
            assert!(
                contrast_ratio(ui_foreground, ui_selection) >= 4.5,
                "{} selected palette row",
                preset.identifier()
            );
            assert!(
                contrast_ratio(ui_foreground, search_background) >= 4.5,
                "{} search match",
                preset.identifier()
            );
            assert!(
                contrast_ratio(ui_foreground, theme.search_active_background.unwrap()) >= 4.5,
                "{} active search",
                preset.identifier()
            );
            assert!(
                contrast_ratio(scrollbar, ui_background) >= 3.0,
                "{} scrollbar",
                preset.identifier()
            );
        }
    }

    #[test]
    fn added_presets_resolve_all_terminal_and_semantic_color_channels() {
        let rgba = |color: Rgb| {
            [
                color.0 as f32 / 255.0,
                color.1 as f32 / 255.0,
                color.2 as f32 / 255.0,
                1.0,
            ]
        };
        for preset in [
            ThemePreset::CatppuccinMocha,
            ThemePreset::TokyoNight,
            ThemePreset::Dracula,
            ThemePreset::GruvboxDark,
            ThemePreset::RetroTerminal,
            ThemePreset::Cyberpunk,
            ThemePreset::NeonLight,
        ] {
            let theme = Theme::from_preset(preset);
            let resolved = render_theme(&theme);
            assert_eq!(
                resolved.foreground.0,
                rgba(theme.foreground),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.background.0,
                rgba(theme.background),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.selection_foreground.0,
                rgba(theme.selection_foreground),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.selection_background.0,
                rgba(theme.selection_background),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.ansi.map(|color| color.0),
                theme.ansi.map(rgba),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.ui.background.0,
                rgba(theme.ui_background.unwrap()),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.ui.foreground.0,
                rgba(theme.ui_foreground.unwrap()),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.ui.selected_background.0,
                rgba(theme.ui_selected_background.unwrap()),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.ui.search_match_background.0,
                rgba(theme.search_match_background.unwrap()),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.ui.search_active_background.0,
                rgba(theme.search_active_background.unwrap()),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.ui.scrollbar_thumb.0,
                rgba(theme.scrollbar_thumb.unwrap()),
                "{}",
                preset.identifier()
            );
            assert_eq!(
                resolved.ui.scrollbar_thumb_hover.0,
                rgba(theme.scrollbar_thumb_hover.unwrap()),
                "{}",
                preset.identifier()
            );
        }
    }
}

fn font_size_for_command(command: Command, current: u16, base: u16) -> Option<u16> {
    match command {
        Command::IncreaseFontSize => Some(current.saturating_add(1).min(256)),
        Command::DecreaseFontSize => Some(current.saturating_sub(1).max(1)),
        Command::ResetFontSize => Some(base),
        _ => None,
    }
}

fn configured_command(
    config: &Config,
    physical_key: PhysicalKey,
    modifiers: ModifiersState,
) -> Option<Command> {
    let PhysicalKey::Code(code) = physical_key else {
        return None;
    };
    let key = format!("{code:?}");
    config
        .bindings
        .iter()
        .find(|binding| {
            binding.key.key == key
                && binding.key.control == modifiers.control_key()
                && binding.key.shift == modifiers.shift_key()
                && binding.key.alt == modifiers.alt_key()
                && !modifiers.super_key()
        })
        .map(|binding| binding.command)
}

/// Bounds one drain across all panes, including panes outside the active tab.
struct PtyDrainBudget {
    started: Instant,
    events: usize,
}

/// Visits each pane once per round and carries the next position across drains.
struct PtyDrainSchedule {
    pane_count: usize,
    cursor: usize,
    idle: usize,
}

impl PtyDrainSchedule {
    fn new(pane_count: usize, cursor: usize) -> Self {
        Self {
            pane_count,
            cursor: if pane_count == 0 {
                0
            } else {
                cursor % pane_count
            },
            idle: 0,
        }
    }

    fn next(&mut self, budget: &PtyDrainBudget) -> Option<usize> {
        if self.idle == self.pane_count || budget.exhausted() {
            return None;
        }
        let index = self.cursor;
        self.cursor = (self.cursor + 1) % self.pane_count;
        Some(index)
    }

    fn record(&mut self, had_event: bool) {
        if had_event {
            self.idle = 0;
        } else {
            self.idle += 1;
        }
    }

    fn yielded(&self, budget: &PtyDrainBudget) -> bool {
        self.pane_count != 0 && self.idle < self.pane_count && budget.exhausted()
    }
}

impl PtyDrainBudget {
    const EVENT_LIMIT: usize = 64;
    const TIME_LIMIT: Duration = Duration::from_millis(4);

    fn new() -> Self {
        Self {
            started: Instant::now(),
            events: 0,
        }
    }

    fn record_event(&mut self) {
        self.events += 1;
    }

    fn exhausted(&self) -> bool {
        self.exhausted_at(self.started.elapsed())
    }

    fn exhausted_at(&self, elapsed: Duration) -> bool {
        self.events >= Self::EVENT_LIMIT || (self.events > 0 && elapsed >= Self::TIME_LIMIT)
    }
}

fn main() {
    let started = Instant::now();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if matches!(args.as_slice(), [arg] if arg == "--version" || arg == "-V") {
        println!("terminal {}", env!("TERMINAL_BUILD_VERSION"));
        return;
    }
    if args.first().is_some_and(|arg| arg == "--throughput-run") {
        assert!(
            throughput::enabled(),
            "set TERMINAL_THROUGHPUT_DIAGNOSTICS=1"
        );
        let name = args
            .get(1)
            .and_then(|name| name.to_str())
            .expect("workload name required");
        assert!(throughput::WORKLOADS.contains(&name));
        let event_loop = EventLoop::<PtyWake>::with_user_event().build().unwrap();
        let mut app = Application {
            pty_wake_proxy: Some(event_loop.create_proxy()),
            ..Application::default()
        };
        app.throughput.as_mut().unwrap().workload = Some(name.to_owned());
        event_loop.run_app(&mut app).unwrap();
        return;
    }
    initialize_startup_diagnostics(started);
    let cli_stage = startup_stage("cli-parse");
    let cli = match CliOptions::parse(std::env::args_os().skip(1)) {
        Ok(Some(cli)) => cli,
        Ok(None) => {
            println!("{CLI_USAGE}");
            return;
        }
        Err(error) => {
            eprintln!("{error}\n{CLI_USAGE}");
            std::process::exit(2);
        }
    };
    drop(cli_stage);
    let loop_stage = startup_stage("event-loop-create");
    let event_loop = EventLoop::<PtyWake>::with_user_event()
        .build()
        .expect("could not create terminal event loop");
    drop(loop_stage);
    event_loop.set_control_flow(ControlFlow::Wait);
    let pty_wake_proxy = event_loop.create_proxy();
    event_loop
        .run_app(&mut Application::with_pty_wake_proxy(pty_wake_proxy, cli))
        .expect("terminal event loop failed");
}

#[cfg(test)]
mod tests {
    #[test]
    fn cursor_blink_sleeps_between_visible_transitions_and_stops_cleanly() {
        use super::CursorBlink;
        use std::time::{Duration, Instant};

        let start = Instant::now();
        let mut blink = CursorBlink::default();
        assert!(!blink.update(true, start));
        assert!(blink.visible);
        assert_eq!(blink.deadline, Some(start + Duration::from_millis(500)));
        assert!(!blink.update(true, start + Duration::from_millis(499)));
        assert!(blink.update(true, start + Duration::from_millis(500)));
        assert!(!blink.visible);
        assert!(blink.update(false, start + Duration::from_millis(600)));
        assert!(blink.visible);
        assert_eq!(blink.deadline, None);
        assert!(!blink.update(false, start + Duration::from_secs(2)));
    }

    #[test]
    fn editing_shortcuts_preserve_application_ownership_and_modifiers() {
        use super::{
            terminal_backspace_input, terminal_editing_key_input, terminal_owns_editing_shortcuts,
        };
        use terminal_core::{EditingKey, ScreenKind};
        let mut terminal = TerminalState::new(TerminalDimensions::new(80, 24).unwrap());
        let modes = *terminal.input_modes();
        assert_eq!(
            terminal_editing_key_input(
                ScreenKind::Primary,
                modes,
                EditingKey::Delete,
                ModifiersState::empty()
            ),
            b"\x1b[3~"
        );
        assert_eq!(
            terminal_editing_key_input(
                ScreenKind::Primary,
                modes,
                EditingKey::Delete,
                ModifiersState::CONTROL
            ),
            b"\x1bd"
        );
        assert_eq!(
            terminal_backspace_input(ScreenKind::Primary, modes, ModifiersState::empty()),
            [0x7f]
        );
        assert_eq!(
            terminal_backspace_input(ScreenKind::Primary, modes, ModifiersState::CONTROL),
            [0x17]
        );
        assert_eq!(
            terminal_backspace_input(ScreenKind::Primary, modes, ModifiersState::ALT),
            b"\x1b\x7f"
        );
        assert_eq!(
            terminal_editing_key_input(
                ScreenKind::Alternate,
                modes,
                EditingKey::Delete,
                ModifiersState::CONTROL
            ),
            b"\x1b[3;5~"
        );
        assert_eq!(
            terminal_backspace_input(ScreenKind::Alternate, modes, ModifiersState::CONTROL),
            [0x08]
        );
        assert_eq!(
            terminal_backspace_input(
                ScreenKind::Alternate,
                modes,
                ModifiersState::CONTROL | ModifiersState::ALT
            ),
            b"\x1b\x08"
        );
        for request in [
            b"\x1b[?1h".as_slice(),
            b"\x1b[?1000h",
            b"\x1b[>1u",
            b"\x1b[>4;2m",
        ] {
            TerminalParser::new()
                .advance(&mut terminal, request)
                .unwrap();
            let modes = *terminal.input_modes();
            assert!(!terminal_owns_editing_shortcuts(ScreenKind::Primary, modes));
            assert_eq!(
                terminal_editing_key_input(
                    ScreenKind::Primary,
                    modes,
                    EditingKey::Delete,
                    ModifiersState::CONTROL
                ),
                b"\x1b[3;5~"
            );
            assert_eq!(
                terminal_cursor_key_input(
                    modes,
                    CursorKey::Left,
                    ModifiersState::CONTROL | ModifiersState::SHIFT
                ),
                b"\x1b[1;6D"
            );
            terminal.reset();
        }
    }

    #[cfg(windows)]
    mod windows_shell_diagnostics;
    use std::ffi::OsString;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use super::PtyDrainBudget;
    use super::{ConfigMetadata, ConfigWatchState, ConfigWatcher, config_fingerprint};
    use super::{Search, StartupPresentation};
    use super::{scrollbar_page_delta, selection_click_count};
    use terminal_renderer::{RedrawOutcome, ScrollbarHit};

    #[test]
    fn pty_drain_budget_always_allows_one_event_and_caps_event_count() {
        let mut budget = PtyDrainBudget::new();
        assert!(!budget.exhausted_at(Duration::from_secs(1)));

        for _ in 0..PtyDrainBudget::EVENT_LIMIT - 1 {
            budget.record_event();
        }
        assert!(!budget.exhausted_at(Duration::ZERO));

        budget.record_event();
        assert!(budget.exhausted_at(Duration::ZERO));
    }

    #[test]
    fn pty_drain_budget_caps_elapsed_time_after_an_event() {
        let mut budget = PtyDrainBudget::new();
        assert!(!budget.exhausted_at(PtyDrainBudget::TIME_LIMIT));

        budget.record_event();
        assert!(!budget.exhausted_at(PtyDrainBudget::TIME_LIMIT - Duration::from_nanos(1)));
        assert!(budget.exhausted_at(PtyDrainBudget::TIME_LIMIT));
    }

    #[test]
    fn startup_command_waits_for_prompt_and_is_consumed_only_after_one_successful_write() {
        let mut terminal = terminal_core::TerminalState::new(
            terminal_core::TerminalDimensions::new(80, 24).unwrap(),
        );
        let mut pending = Some("Write-Output ready".to_owned());
        assert!(!super::dispatch_startup_command(
            &mut pending,
            &terminal,
            |_| panic!("premature write")
        ));
        let mut parser = terminal_core::TerminalParser::new();
        parser.advance(&mut terminal, b"\x1b]133;A\x07").unwrap();
        assert!(!super::issue_startup_command_if_ready(
            &mut pending,
            &terminal,
            None
        ));
        assert!(!super::dispatch_startup_command(
            &mut pending,
            &terminal,
            |_| false
        ));
        assert!(pending.is_some());
        assert!(super::dispatch_startup_command(
            &mut pending,
            &terminal,
            |bytes| {
                assert_eq!(bytes, b"Write-Output ready\r");
                true
            }
        ));
        assert!(pending.is_none());
        assert!(!super::dispatch_startup_command(
            &mut pending,
            &terminal,
            |_| panic!("duplicate write")
        ));
    }

    #[test]
    fn startup_dispatch_is_shell_independent_and_handles_fragmented_prompt_markers() {
        for command in [
            "echo startup-ok",
            "codex --no-daemon",
            "Write-Output 'two words'",
            "echo \"a & b\"",
        ] {
            for marker in [b"\x1b]133;A\x07".as_slice(), b"\x1b]133;A\x1b\\".as_slice()] {
                let mut terminal = terminal_core::TerminalState::new(
                    terminal_core::TerminalDimensions::new(80, 24).unwrap(),
                );
                let mut parser = terminal_core::TerminalParser::new();
                let mut pending = Some(command.to_owned());
                parser
                    .advance(&mut terminal, b"banner\r\nC:\\saved cwd>")
                    .unwrap();
                assert!(!super::dispatch_startup_command(
                    &mut pending,
                    &terminal,
                    |_| panic!("banner is not readiness")
                ));
                let mut writes = 0;
                for (index, byte) in marker.iter().enumerate() {
                    parser.advance(&mut terminal, &[*byte]).unwrap();
                    let dispatched =
                        super::dispatch_startup_command(&mut pending, &terminal, |bytes| {
                            assert_eq!(bytes, format!("{command}\r").as_bytes());
                            writes += 1;
                            true
                        });
                    if index < b"\x1b]133;A".len() {
                        assert!(!dispatched, "unterminated marker");
                    }
                }
                assert_eq!(writes, 1);
                assert!(pending.is_none());
                parser.advance(&mut terminal, marker).unwrap();
                assert!(!super::dispatch_startup_command(
                    &mut pending,
                    &terminal,
                    |_| panic!("second prompt duplicates startup")
                ));
            }
        }
    }

    #[test]
    fn scrollbar_track_click_pages_in_the_expected_direction() {
        assert_eq!(scrollbar_page_delta(ScrollbarHit::TrackAbove, 24), 24);
        assert_eq!(scrollbar_page_delta(ScrollbarHit::TrackBelow, 24), -24);
        assert_eq!(scrollbar_page_delta(ScrollbarHit::Thumb, 24), 0);
    }

    #[test]
    fn scrollbar_hover_invalidates_only_on_change() {
        let mut app = Application::default();
        app.set_scrollbar_hover(Some(ScrollbarHit::TrackAbove));
        assert_eq!(app.scrollbar_hover, Some(ScrollbarHit::TrackAbove));
        assert_eq!(app.frame.requests_armed, 1);
        app.frame.begin_redraw();
        app.set_scrollbar_hover(Some(ScrollbarHit::TrackAbove));
        assert_eq!(app.frame.requests_armed, 1);
        app.set_scrollbar_hover(Some(ScrollbarHit::Thumb));
        assert_eq!(app.frame.requests_armed, 2);
        app.set_scrollbar_hover(None);
        assert_eq!(app.scrollbar_hover, None);
    }

    #[test]
    fn click_count_tracks_same_cell_within_timeout() {
        let now = Instant::now();
        assert_eq!(selection_click_count(None, now, 1, 2), 1);
        assert_eq!(
            selection_click_count(Some((now, 1, 2, 1)), now + Duration::from_millis(100), 1, 2),
            2
        );
        assert_eq!(
            selection_click_count(Some((now, 1, 2, 2)), now + Duration::from_millis(100), 1, 2),
            3
        );
        assert_eq!(
            selection_click_count(Some((now, 1, 2, 3)), now + Duration::from_millis(100), 1, 2),
            1
        );
        assert_eq!(
            selection_click_count(Some((now, 1, 2, 1)), now + Duration::from_millis(501), 1, 2),
            1
        );
        assert_eq!(
            selection_click_count(Some((now, 1, 2, 1)), now + Duration::from_millis(100), 1, 3),
            1
        );
    }

    use super::saved_workspaces;
    use super::{
        Application, BasicKey, CliOptions, FrameState, PaletteAction, PendingResize,
        PhysicalSizeSync, RecoveryRedraw, SurfaceRestore, WindowsShellSource,
        alternate_scroll_wheel_input, basic_backspace_byte_for_platform, basic_key_input,
        configured_command, cursor_key_from_logical_key, editing_key_from_event, font_request,
        pane_dimensions, parse_terminal_output, pty_size_for_terminal, queue_terminal_input,
        scroll_terminal_for_wheel, select_windows_shell, spawn_config_for_session,
        target_at_pointer, terminal_cell_at, terminal_cursor_key_input,
        terminal_dimensions_for_viewport, terminal_key_input, wheel_scroll_rows,
        windows_local_shell_spawn_config,
    };
    use terminal_config::{Command, Config, Rgb, ShellConfig, ThemePreset};
    use terminal_core::{CursorKey, TerminalDimensions, TerminalParser, TerminalState};
    use terminal_pty::{PtyOutput, PtySize, PtyWorkerEvent};
    use terminal_renderer::{
        CellMetrics, FontRequest, ScrollbarGeometry, ScrollbarRenderData, SurfaceSize,
    };
    use terminal_workspace::Workspace;
    use terminal_workspace::{
        LayoutDefinition, PaneDirection, PaneRect, SessionDefinition, SplitAxis,
    };

    fn saved_state_path() -> super::saved_workspaces::TestWorkspaceState {
        super::saved_workspaces::TestWorkspaceState::new()
    }

    #[test]
    fn saved_workspace_round_trips_layout_focus_titles_sessions_and_fresh_runtime() {
        let state = saved_state_path();
        let path = state.path();
        let mut app = Application {
            saved_workspaces_path: path.clone(),
            ..Application::default()
        };
        app.dispatch_command(Command::SplitVertical);
        app.workspace
            .set_active_tab_custom_title(Some("Editor".into()));
        assert!(app.workspace.resize_focused_pane(
            PaneDirection::Left,
            PaneRect {
                x: 0,
                y: 0,
                width: 1000,
                height: 600
            },
            100,
            10
        ));
        let mut definition = app.workspace.definition();
        if let LayoutDefinition::Split { first, .. } = &mut definition.tabs[0].layout
            && let LayoutDefinition::Pane {
                session,
                project_root,
                ..
            } = first.as_mut()
        {
            *session = terminal_workspace::SessionDefinition::Command {
                program: "nvim".into(),
                args: vec!["notes.txt".into()],
            };
            *project_root = Some("project".into());
        }
        if let LayoutDefinition::Split { second, .. } = &mut definition.tabs[0].layout
            && let LayoutDefinition::Pane { project_root, .. } = second.as_mut()
        {
            *project_root = Some("older project root".into());
        }
        app.load_workspace(&definition);
        let reported_uri = if cfg!(windows) {
            "file:///C:/reported%20cwd"
        } else {
            "file:///reported%20cwd"
        };
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            format!("\x1b]7;{reported_uri}\x07\x1b]2;manually launched child\x07").into_bytes(),
        )));
        app.dispatch_command(Command::NewTab);
        app.workspace
            .set_active_tab_custom_title(Some("Shell".into()));
        app.dispatch_command(Command::SplitHorizontal);
        let snapshot = app.snapshot_workspace();
        assert_eq!(snapshot.tabs.len(), 2);
        assert_eq!(snapshot.active_tab, 1);
        assert_eq!(snapshot.tabs[0].custom_title.as_deref(), Some("Editor"));
        if let LayoutDefinition::Split {
            first_share,
            first,
            second,
            ..
        } = &snapshot.tabs[0].layout
        {
            assert_ne!(*first_share, 500_000);
            assert!(matches!(first.as_ref(), LayoutDefinition::Pane {
                session: terminal_workspace::SessionDefinition::Command { program, args },
                project_root: Some(root),
                ..
            } if program == "nvim" && args == &["notes.txt"] && root == &std::path::PathBuf::from("project")));
            assert!(matches!(second.as_ref(), LayoutDefinition::Pane {
                session: terminal_workspace::SessionDefinition::LocalShell,
                project_root: Some(root),
                ..
            } if root == &super::local_cwd_from_osc7(reported_uri).unwrap()));
        } else {
            panic!("split missing");
        }
        assert!(
            matches!(&snapshot.tabs[1].layout, LayoutDefinition::Split { first, second, .. }
            if matches!(first.as_ref(), LayoutDefinition::Pane { session: terminal_workspace::SessionDefinition::LocalShell, project_root: None, .. })
            && matches!(second.as_ref(), LayoutDefinition::Pane { session: terminal_workspace::SessionDefinition::LocalShell, project_root: None, .. }))
        );
        app.save_workspace("Mine".into());
        assert!(app.workspace_notice.is_none(), "{:?}", app.workspace_notice);
        let mut restarted = Application {
            saved_workspaces_path: path.clone(),
            ..Application::default()
        };
        restarted.dispatch_command(Command::NewTab);
        restarted.open_saved_workspace("Mine");
        assert_eq!(restarted.workspace.definition(), snapshot);
        assert_eq!(restarted.workspace.tabs().len(), 2);
        assert_eq!(restarted.inactive_panes.len(), 3);
        assert!(restarted.pty.is_none());
        assert!(
            restarted
                .inactive_panes
                .values()
                .all(|runtime| runtime.pty.is_none())
        );
        assert_eq!(restarted.terminal.shell_title(), None);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn prompt_osc7_updates_pane_cwd_used_by_saved_workspace() {
        let state = saved_state_path();
        let path = state.path();
        let mut app = Application {
            saved_workspaces_path: path.clone(),
            ..Application::default()
        };
        let mut definition = app.workspace.definition();
        if let LayoutDefinition::Pane { project_root, .. } = &mut definition.tabs[0].layout {
            *project_root = Some(PathBuf::from("original project root"));
        } else {
            panic!("expected a pane");
        }
        app.load_workspace(&definition);

        let reported_uri = if cfg!(windows) {
            "file:///C:/new%20directory"
        } else {
            "file:///new%20directory"
        };
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            format!("\x1b]7;{reported_uri}\x07PS> ").into_bytes(),
        )));
        let reported = super::local_cwd_from_osc7(reported_uri).unwrap();
        assert_eq!(app.terminal.working_directory_uri(), Some(reported_uri));
        assert!(matches!(&app.snapshot_workspace().tabs[0].layout,
            LayoutDefinition::Pane { project_root: Some(root), .. } if root == &reported));

        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]7;file:///C:/invalid%GGpath\x07".to_vec(),
        )));
        assert_eq!(app.terminal.working_directory_uri(), Some(reported_uri));
        app.save_workspace("After cd".into());
        let mut reopened = Application {
            saved_workspaces_path: path.clone(),
            ..Application::default()
        };
        reopened.open_saved_workspace("After cd");
        assert!(matches!(&reopened.workspace.definition().tabs[0].layout,
            LayoutDefinition::Pane { project_root: Some(root), .. } if root == &reported));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn pane_startup_prompt_sets_replaces_clears_and_persists_explicit_metadata() {
        let state = saved_state_path();
        let path = state.path();
        let mut app = Application {
            saved_workspaces_path: path.clone(),
            ..Application::default()
        };
        app.dispatch_command(Command::SetPaneStartupCommand);
        app.handle_pane_startup_command_key(&Key::Character(" ".into()), Some("  nvim  "));
        assert_eq!(app.workspace.focused_pane_startup_command(), None);
        assert!(app.pty.is_none());
        app.handle_pane_startup_command_key(&Key::Named(NamedKey::Enter), None);
        assert_eq!(app.workspace.focused_pane_startup_command(), Some("nvim"));
        app.dispatch_command(Command::SetPaneStartupCommand);
        assert_eq!(app.pane_startup_command_prompt.as_deref(), Some("nvim"));
        app.handle_pane_startup_command_key(&Key::Named(NamedKey::Backspace), None);
        app.handle_pane_startup_command_key(&Key::Named(NamedKey::Backspace), None);
        app.handle_pane_startup_command_key(&Key::Named(NamedKey::Backspace), None);
        app.handle_pane_startup_command_key(&Key::Named(NamedKey::Backspace), None);
        app.handle_pane_startup_command_key(&Key::Character("x".into()), Some("npm run dev"));
        app.handle_pane_startup_command_key(&Key::Named(NamedKey::Enter), None);
        assert_eq!(
            app.workspace.focused_pane_startup_command(),
            Some("npm run dev")
        );
        app.dispatch_command(Command::SplitVertical);
        assert_eq!(app.workspace.focused_pane_startup_command(), None);
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"nvim\r\n".to_vec(),
        )));
        app.save_workspace("Explicit".into());
        let mut restarted = Application {
            saved_workspaces_path: path.clone(),
            ..Application::default()
        };
        restarted.open_saved_workspace("Explicit");
        assert!(matches!(&restarted.workspace.definition().tabs[0].layout,
            LayoutDefinition::Split { first, second, .. }
            if matches!(first.as_ref(), LayoutDefinition::Pane { startup_command: Some(command), .. } if command == "npm run dev")
            && matches!(second.as_ref(), LayoutDefinition::Pane { startup_command: None, .. })));
        restarted.workspace.focus_pane(-1);
        restarted.dispatch_command(Command::ClearPaneStartupCommand);
        assert_eq!(restarted.workspace.focused_pane_startup_command(), None);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn saved_workspace_confirmations_delete_and_corrupt_state_are_safe() {
        let state = saved_state_path();
        let path = state.path();
        let mut app = Application {
            saved_workspaces_path: path.clone(),
            ..Application::default()
        };
        app.dispatch_command(Command::SaveCurrentWorkspace);
        app.handle_workspace_name_key(&Key::Character("  ".into()), Some("  "));
        app.handle_workspace_name_key(&Key::Named(NamedKey::Enter), None);
        assert!(app.workspace_name.is_some());
        app.workspace_name = Some("Mine".into());
        app.handle_workspace_name_key(&Key::Named(NamedKey::Enter), None);
        app.dispatch_command(Command::SaveCurrentWorkspace);
        app.workspace_name = Some("Mine".into());
        app.handle_workspace_name_key(&Key::Named(NamedKey::Enter), None);
        assert!(matches!(
            app.workspace_confirmation,
            Some(super::WorkspaceConfirmation::Overwrite(_))
        ));
        app.handle_workspace_confirmation_key(&Key::Named(NamedKey::Escape));
        assert_eq!(
            super::SavedWorkspaces::load(&path)
                .unwrap()
                .workspaces
                .len(),
            1
        );
        app.dispatch_command(Command::DeleteWorkspace);
        app.handle_saved_workspace_picker_key(&Key::Named(NamedKey::Enter), None);
        assert!(matches!(
            app.workspace_confirmation,
            Some(super::WorkspaceConfirmation::Delete(_))
        ));
        app.handle_workspace_confirmation_key(&Key::Character("y".into()));
        assert!(
            !super::SavedWorkspaces::load(&path)
                .unwrap()
                .contains("Mine")
        );
        fs::write(&path, "broken = [").unwrap();
        let before = app.workspace.definition();
        app.open_saved_workspace("Mine");
        assert_eq!(app.workspace.definition(), before);
        assert!(app.workspace_notice.is_some());
        fs::remove_file(&path).unwrap();
        assert!(
            super::SavedWorkspaces::load(&path)
                .unwrap()
                .workspaces
                .is_empty()
        );
    }

    #[test]
    fn saved_workspace_picker_filters_and_owns_its_input() {
        let state = saved_state_path();
        let path = state.path();
        let mut app = Application {
            saved_workspaces_path: path.clone(),
            ..Application::default()
        };
        app.save_workspace("Alpha".into());
        assert!(app.workspace_notice.is_none(), "{:?}", app.workspace_notice);
        app.dispatch_command(Command::NewTab);
        app.save_workspace("Beta".into());
        assert!(app.workspace_notice.is_none(), "{:?}", app.workspace_notice);
        assert_eq!(
            super::saved_workspaces::SavedWorkspaces::load(&path)
                .unwrap()
                .workspaces
                .len(),
            2
        );
        app.dispatch_command(Command::OpenWorkspacePicker);
        let before = app.terminal.screen().cell(0, 0).unwrap().character();
        app.handle_saved_workspace_picker_key(&Key::Character("beta".into()), Some("beta"));
        let (picker, _) = app.saved_workspace_picker.as_ref().unwrap();
        assert_eq!(picker.matches().len(), 1);
        assert_eq!(
            picker.chosen(),
            Some(PaletteAction::SavedWorkspace("Beta".into()))
        );
        assert_eq!(
            app.terminal.screen().cell(0, 0).unwrap().character(),
            before
        );
        app.handle_saved_workspace_picker_key(&Key::Named(NamedKey::Enter), None);
        assert!(app.saved_workspace_picker.is_none());
        assert_eq!(app.workspace.tabs().len(), 2);
        fs::remove_file(path).unwrap();
    }
    use winit::dpi::{PhysicalPosition, PhysicalSize};
    use winit::event::MouseScrollDelta;
    use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

    #[test]
    fn font_size_commands_increase_decrease_reset_and_clamp() {
        assert_eq!(
            crate::font_size_for_command(Command::IncreaseFontSize, 16, 20),
            Some(17)
        );
        assert_eq!(
            crate::font_size_for_command(Command::DecreaseFontSize, 16, 20),
            Some(15)
        );
        assert_eq!(
            crate::font_size_for_command(Command::ResetFontSize, 24, 20),
            Some(20)
        );
        assert_eq!(
            crate::font_size_for_command(Command::IncreaseFontSize, 256, 20),
            Some(256)
        );
        assert_eq!(
            crate::font_size_for_command(Command::DecreaseFontSize, 1, 20),
            Some(1)
        );
        assert_eq!(crate::font_size_for_command(Command::Copy, 16, 20), None);
    }

    #[test]
    fn reset_uses_the_startup_configured_font_size() {
        let config = Config::parse("[font]\nsize = 20").unwrap();
        assert_eq!(
            crate::font_size_for_command(Command::ResetFontSize, 28, config.font.size),
            Some(20)
        );
    }

    #[test]
    fn config_font_family_maps_to_renderer_request() {
        assert_eq!(
            font_request(&Config::default().font),
            FontRequest::SystemMonospace
        );
        let configured = Config::parse("[font]\nfamily = 'Cascadia Mono'\nsize = 20").unwrap();
        assert_eq!(
            font_request(&configured.font),
            FontRequest::Family("Cascadia Mono".into())
        );
    }

    #[test]
    fn invalidation_coalesces_requests_until_redraw_consumes_the_damage() {
        let mut frame = FrameState::default();

        assert!(frame.invalidate());
        assert!(!frame.invalidate());
        frame.begin_redraw();
        assert!(!frame.dirty);
        assert!(!frame.redraw_requested);
        assert!(frame.invalidate());
    }

    #[test]
    fn pty_output_flows_through_the_parser_into_terminal_state() {
        let mut parser = TerminalParser::new();
        let mut terminal = TerminalState::new(TerminalDimensions::new(8, 2).unwrap());

        let replies = parse_terminal_output(&mut parser, &mut terminal, b"echo ok\r\nok");

        assert!(replies.is_empty());
        assert_eq!(terminal.screen().cell(0, 0).unwrap().character(), 'e');
        assert_eq!(terminal.screen().cell(1, 0).unwrap().character(), 'o');
        assert_eq!(terminal.screen().cell(1, 1).unwrap().character(), 'k');
    }

    #[test]
    fn color_queries_follow_loaded_and_previewed_themes_across_panes() {
        let state = saved_state_path();
        let path = state.path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut app = Application {
            config_path: path.clone(),
            ..Application::default()
        };
        app.reload_config();
        app.create_pane(None);
        fs::write(
            &path,
            concat!(
                "[theme]\nforeground = '#fedcba'\nbackground = '#123456'\n",
                "ansi = ['#000000', '#abcdef', '#000000', '#000000', ",
                "'#000000', '#000000', '#000000', '#000000', ",
                "'#000000', '#000000', '#000000', '#000000', ",
                "'#000000', '#000000', '#000000', '#000000']\n",
                "[window]\nopacity = 0.55",
            ),
        )
        .unwrap();
        app.reload_config();
        app.create_pane(None);
        assert_eq!(app.inactive_panes.len(), 2);

        let query = b"\x1b]10;?\x07\x1b]11;?\x07\x1b]4;1;?\x07";
        let expected = [
            b"\x1b]10;rgb:fefe/dcdc/baba\x07".to_vec(),
            b"\x1b]11;rgb:1212/3434/5656\x07".to_vec(),
            b"\x1b]4;1;rgb:abab/cdcd/efef\x07".to_vec(),
        ];
        assert_eq!(
            parse_terminal_output(&mut app.parser, &mut app.terminal, query),
            expected,
        );
        for runtime in app.inactive_panes.values_mut() {
            assert_eq!(
                parse_terminal_output(&mut runtime.parser, &mut runtime.terminal, query),
                expected,
            );
        }

        app.dispatch_palette_action(PaletteAction::Theme(ThemePreset::SolarizedDark));
        let query = b"\x1b]11;?\x07\x1b]4;1;?\x07";
        let expected = [
            b"\x1b]11;rgb:0000/2b2b/3636\x07".to_vec(),
            b"\x1b]4;1;rgb:dcdc/3232/2f2f\x07".to_vec(),
        ];
        assert_eq!(
            parse_terminal_output(&mut app.parser, &mut app.terminal, query),
            expected,
        );
        for runtime in app.inactive_panes.values_mut() {
            assert_eq!(
                parse_terminal_output(&mut runtime.parser, &mut runtime.terminal, query),
                expected,
            );
        }
    }

    fn parsed_row_text(terminal: &TerminalState, row: usize) -> String {
        (0..terminal.dimensions().columns())
            .map(|column| terminal.screen().cell(row, column).unwrap().character())
            .collect()
    }

    #[test]
    fn invalid_split_utf8_reprocesses_ris_and_later_text_and_query() {
        let mut parser = TerminalParser::new();
        let mut terminal = TerminalState::new(TerminalDimensions::new(16, 2).unwrap());
        parser.advance(&mut terminal, &[0xe2]).unwrap();

        let replies = parse_terminal_output(&mut parser, &mut terminal, b"\x1bcok\x1b[5n");

        assert_eq!(parsed_row_text(&terminal, 0), "ok              ");
        assert_eq!(replies, [b"\x1b[0n".to_vec()]);
    }

    #[test]
    fn invalid_split_utf8_reprocesses_decstr_and_later_text() {
        let mut parser = TerminalParser::new();
        let mut terminal = TerminalState::new(TerminalDimensions::new(16, 2).unwrap());
        parser.advance(&mut terminal, &[0xe2]).unwrap();

        let replies = parse_terminal_output(&mut parser, &mut terminal, b"\x1b[!ptext");

        assert!(replies.is_empty());
        assert_eq!(parsed_row_text(&terminal, 0), "text            ");
    }

    #[test]
    fn repeated_malformed_prefixes_still_reach_following_input() {
        let mut parser = TerminalParser::new();
        let mut terminal = TerminalState::new(TerminalDimensions::new(16, 2).unwrap());
        parser.advance(&mut terminal, &[0xe2]).unwrap();

        let replies = parse_terminal_output(&mut parser, &mut terminal, b"\xe2\xe2\x1bcX\x1b[5n");

        assert_eq!(parsed_row_text(&terminal, 0), "X               ");
        assert_eq!(replies, [b"\x1b[0n".to_vec()]);
    }

    #[test]
    fn positive_consumption_errors_advance_to_later_valid_input() {
        let mut parser = TerminalParser::new();
        let mut terminal = TerminalState::new(TerminalDimensions::new(16, 2).unwrap());

        let replies = parse_terminal_output(&mut parser, &mut terminal, b"\xffvalid\x1b[5n");

        assert_eq!(parsed_row_text(&terminal, 0), "valid           ");
        assert_eq!(replies, [b"\x1b[0n".to_vec()]);
    }

    #[test]
    fn malformed_utf8_unicode_and_resets_recover_at_every_chunk_split() {
        let input = b"\xe2\x1bcA\xc3\xa9\x1b[!pB\x1b[5n";

        for split in 0..=input.len() {
            let mut parser = TerminalParser::new();
            let mut terminal = TerminalState::new(TerminalDimensions::new(16, 2).unwrap());
            let mut replies = parse_terminal_output(&mut parser, &mut terminal, &input[..split]);
            replies.extend(parse_terminal_output(
                &mut parser,
                &mut terminal,
                &input[split..],
            ));

            assert_eq!(
                parsed_row_text(&terminal, 0),
                "AéB             ",
                "split {split}"
            );
            assert_eq!(replies, [b"\x1b[0n".to_vec()], "split {split}");
        }
    }

    #[test]
    fn local_shell_sessions_use_current_config_without_changing_saved_metadata() {
        let size = terminal_pty::PtySize::new(24, 80).unwrap();
        let default = super::local_shell_spawn_config(size);
        let absent =
            super::spawn_config_for_session(size, None, SessionDefinition::LocalShell, None);
        assert_eq!(absent.program(), default.program());
        assert_eq!(absent.arguments(), default.arguments());
        assert_eq!(
            absent.working_directory(),
            super::windows_user_home_directory().as_deref()
        );
        let explicit_root = std::env::temp_dir();
        let explicit = super::spawn_config_for_session(
            size,
            Some(explicit_root.clone()),
            SessionDefinition::LocalShell,
            None,
        );
        assert_eq!(explicit.working_directory(), Some(explicit_root.as_path()));
        let saved = saved_workspaces::SavedWorkspaces {
            workspaces: vec![saved_workspaces::SavedWorkspace {
                name: "Local".into(),
                definition: terminal_workspace::WorkspaceDefinition::default(),
            }],
        };
        let serialized = toml::to_string(&saved).unwrap();
        assert!(serialized.contains("local_shell"));
        assert!(!serialized.contains("shell.program"));
        let reopened: saved_workspaces::SavedWorkspaces = toml::from_str(&serialized).unwrap();
        let workspace = Workspace::from_definition(&reopened.workspaces[0].definition).unwrap();
        let (root, session) = workspace.pane_launch(workspace.active_pane()).unwrap();
        for program in ["first-shell", "second-shell"] {
            let shell = ShellConfig {
                env: Default::default(),
                program: program.into(),
                args: vec!["two words".into()],
            };
            let config =
                super::spawn_config_for_session(size, root.clone(), session.clone(), Some(&shell));
            assert_eq!(config.program(), std::path::Path::new(program));
            assert_eq!(config.arguments(), &["two words"]);
        }
        let shell = ShellConfig {
            env: Default::default(),
            program: "ignored".into(),
            args: vec![],
        };
        let direct = super::spawn_config_for_session(
            size,
            None,
            SessionDefinition::Command {
                program: "pwsh".into(),
                args: vec!["-Command".into(), "build".into()],
            },
            Some(&shell),
        );
        assert_eq!(direct.program(), std::path::Path::new("pwsh"));
        assert_eq!(direct.arguments(), &["-Command", "build"]);
        assert_eq!(direct.working_directory(), None);
        let direct_cmd = super::spawn_config_for_session(
            size,
            None,
            SessionDefinition::Command {
                program: "cmd.exe".into(),
                args: vec!["/k".into(), "echo direct".into()],
            },
            Some(&shell),
        );
        assert_eq!(direct_cmd.arguments(), &["/k", "echo direct"]);
        assert_eq!(direct_cmd.working_directory(), None);
        assert!(direct_cmd.environment().is_empty());
    }

    struct SmokeTerminal {
        parser: TerminalParser,
        terminal: TerminalState,
        raw: Vec<u8>,
        replies_generated: Vec<Vec<u8>>,
        replies_queued: Vec<Vec<u8>>,
        reply_queue_failures: Vec<String>,
    }

    impl SmokeTerminal {
        fn new() -> Self {
            Self {
                parser: TerminalParser::new(),
                terminal: TerminalState::new(TerminalDimensions::new(80, 24).unwrap()),
                raw: Vec::new(),
                replies_generated: Vec::new(),
                replies_queued: Vec::new(),
                reply_queue_failures: Vec::new(),
            }
        }

        fn feed(
            &mut self,
            chunk: &[u8],
            mut write: impl FnMut(Vec<u8>) -> Result<(), terminal_pty::PtyWorkerError>,
        ) {
            self.raw.extend_from_slice(chunk);
            // Exactly the production parser, PendingReplies FIFO and typed
            // TerminalReply encoding; diagnostics never generate responses.
            for reply in parse_terminal_output(&mut self.parser, &mut self.terminal, chunk) {
                self.replies_generated.push(reply.clone());
                match write(reply.clone()) {
                    Ok(()) => self.replies_queued.push(reply),
                    Err(error) => self.reply_queue_failures.push(error.to_string()),
                }
            }
        }

        fn visible(&self) -> String {
            (0..24)
                .map(|row| {
                    (0..80)
                        .map(|column| {
                            self.terminal
                                .screen()
                                .cell(row, column)
                                .unwrap()
                                .character()
                        })
                        .collect::<String>()
                        .trim_end()
                        .to_owned()
                })
                .collect::<Vec<_>>()
                .join("\n")
        }

        fn marker_observed(&self, marker: &str) -> bool {
            self.visible().lines().any(|line| line.trim() == marker)
        }

        fn query_candidates(&self) -> Vec<String> {
            // Diagnostic-only extraction from accumulated output, so requests
            // split across reads remain visible, including unsupported DA/DSR.
            self.raw
                .split(|byte| *byte == 0x1b)
                .filter_map(|sequence| {
                    let csi = sequence.strip_prefix(b"[")?;
                    let end = csi.iter().position(|byte| (0x40..=0x7e).contains(byte))?;
                    matches!(csi[end], b'c' | b'n')
                        .then(|| format!("\x1b[{}", String::from_utf8_lossy(&csi[..=end])))
                })
                .collect()
        }
    }

    #[derive(Debug, Default)]
    pub(super) struct SmokeTransport {
        process_state: Option<terminal_pty::PtyLifecycle>,
        pub(super) writes_started: Vec<Vec<u8>>,
        replies_written: Vec<Vec<u8>>,
        reply_write_failures: Vec<(Vec<u8>, terminal_pty::PtyError)>,
    }

    // Observe the real session.write result, not just acceptance by the worker
    // queue. No production API or worker scheduling changes are needed.
    pub(super) struct SmokeSession<S> {
        pub(super) session: S,
        pub(super) transport: std::sync::Arc<std::sync::Mutex<SmokeTransport>>,
    }

    impl<S: terminal_pty::PtySession> terminal_pty::PtySession for SmokeSession<S> {
        fn lifecycle(&self) -> terminal_pty::PtyLifecycle {
            let state = self.session.lifecycle();
            self.transport.lock().unwrap().process_state = Some(state);
            state
        }

        fn take_output_reader(
            &mut self,
        ) -> Result<Box<dyn terminal_pty::PtyOutputReader + Send>, terminal_pty::PtyError> {
            self.session.take_output_reader()
        }

        fn write(&mut self, bytes: &[u8]) -> Result<(), terminal_pty::PtyError> {
            self.transport
                .lock()
                .unwrap()
                .writes_started
                .push(bytes.to_vec());
            let result = self.session.write(bytes);
            let mut transport = self.transport.lock().unwrap();
            match &result {
                Ok(()) => transport.replies_written.push(bytes.to_vec()),
                Err(error) => transport
                    .reply_write_failures
                    .push((bytes.to_vec(), error.clone())),
            }
            result
        }

        fn resize(&mut self, size: PtySize) -> Result<(), terminal_pty::PtyError> {
            self.session.resize(size)
        }

        fn terminate(&mut self) -> Result<(), terminal_pty::PtyError> {
            self.session.terminate()
        }
    }

    #[test]
    fn smoke_terminal_replies_in_order_and_continues_to_marker() {
        use terminal_core::TerminalReply;
        let mut smoke = SmokeTerminal::new();
        let mut written = Vec::new();
        let mut write = |reply| {
            written.push(reply);
            Ok(())
        };
        smoke.feed(b"hello\x1b[3;7H\x1b[", &mut write);
        assert!(smoke.replies_generated.is_empty());
        smoke.feed(b"6n\x1b[5n\x1b[c\x1b[>c", &mut write);
        smoke.feed(b"\r\nSMOKE_MARKER\r\n", &mut write);
        let expected: Vec<_> = [
            TerminalReply::CursorPosition { row: 3, column: 7 },
            TerminalReply::TerminalStatus,
            TerminalReply::PrimaryDeviceAttributes,
            TerminalReply::SecondaryDeviceAttributes,
        ]
        .iter()
        .map(|reply| reply.as_bytes().as_slice().to_vec())
        .collect();
        assert_eq!(written, expected);
        assert_eq!(smoke.replies_generated, expected);
        assert_eq!(smoke.replies_queued, expected);
        assert_eq!(smoke.terminal.pending_reply_count(), 0);
        assert!(smoke.visible().starts_with("hello"));
        assert!(smoke.marker_observed("SMOKE_MARKER"));
        assert_eq!(
            smoke.query_candidates(),
            ["\x1b[6n", "\x1b[5n", "\x1b[c", "\x1b[>c"]
        );
    }

    #[test]
    fn smoke_terminal_yielded_chunks_match_uninterrupted_parser_state() {
        let mut stream = Vec::new();
        for line in 0..30 {
            if line == 0 {
                stream.extend_from_slice(b"\x1b[31mRED\x1b[0m ");
            }
            stream.extend_from_slice(format!("LINE_{line:02}\r\n").as_bytes());
        }
        stream.extend_from_slice(b"\x1b[3;7H\x1b[6n\x1b[5n\x1b[c\x1b[>c\x1b[32mEND\x1b[0m");

        let mut uninterrupted = SmokeTerminal::new();
        uninterrupted.feed(&stream, |_| Ok(()));

        let mut yielded = SmokeTerminal::new();
        // One-byte chunks force yields inside CSI sequences, SGR parameters,
        // CRLF pairs, and queries, as can happen when a drain budget is spent.
        for byte in &stream {
            yielded.feed(std::slice::from_ref(byte), |_| Ok(()));
        }

        assert_eq!(yielded.raw, uninterrupted.raw);
        assert_eq!(yielded.replies_generated, uninterrupted.replies_generated);
        assert_eq!(yielded.replies_queued, uninterrupted.replies_queued);
        assert_eq!(
            yielded.reply_queue_failures,
            uninterrupted.reply_queue_failures
        );
        assert_eq!(yielded.terminal.cursor(), uninterrupted.terminal.cursor());
        assert_eq!(
            yielded.terminal.scrollback_len(),
            uninterrupted.terminal.scrollback_len()
        );
        assert_eq!(
            yielded.terminal.viewport_offset(),
            uninterrupted.terminal.viewport_offset()
        );
        assert_eq!(yielded.visible(), uninterrupted.visible());

        let dimensions = yielded.terminal.dimensions();
        for row in 0..dimensions.rows() {
            for column in 0..dimensions.columns() {
                assert_eq!(
                    yielded.terminal.screen().cell(row, column),
                    uninterrupted.terminal.screen().cell(row, column),
                    "screen cell differs at ({row}, {column})"
                );
            }
        }
        for row in 0..yielded.terminal.scrollback_len() {
            assert_eq!(
                yielded.terminal.scrollback_row(row),
                uninterrupted.terminal.scrollback_row(row),
                "scrollback row differs at {row}"
            );
        }
        assert_eq!(yielded.replies_generated.len(), 4);
        assert!(yielded.visible().contains("END"));
    }

    #[test]
    fn smoke_terminal_does_not_fabricate_replies_for_modes_titles_or_text() {
        let mut smoke = SmokeTerminal::new();
        smoke.feed(
            b"\x1b[?9001h\x1b[?1004h\x1b[m\x1b]0;title\x07\x1b[?25hMARKER",
            |_| panic!("no terminal query was requested"),
        );
        assert!(smoke.replies_generated.is_empty());
        assert!(smoke.query_candidates().is_empty());
        assert!(smoke.marker_observed("MARKER"));
    }

    #[test]
    fn smoke_terminal_retains_reply_queue_failures() {
        let mut smoke = SmokeTerminal::new();
        smoke.feed(b"\x1b[6n", |_| {
            Err(terminal_pty::PtyWorkerError::WorkerUnavailable)
        });
        smoke.feed(b"MARKER", |_| panic!("no second query"));
        assert_eq!(smoke.replies_generated.len(), 1);
        assert!(smoke.replies_queued.is_empty());
        assert_eq!(smoke.reply_queue_failures.len(), 1);
        assert!(smoke.marker_observed("MARKER"));
    }

    // Exercise the same config-to-PTY path as a new tab. Optional shells are
    // probed only when installed; cmd.exe and /bin/sh are platform baselines.
    #[test]
    fn native_shell_launch_smoke() {
        use std::time::{Duration, Instant};
        let expected_home = super::windows_user_home_directory();
        #[cfg(windows)]
        assert!(
            expected_home.is_some(),
            "USERPROFILE must be a valid directory"
        );
        #[cfg(windows)]
        {
            let process_directory = std::env::current_dir().unwrap();
            let home_directory = expected_home.as_ref().unwrap();
            assert_ne!(
                process_directory.to_string_lossy().to_ascii_lowercase(),
                home_directory.to_string_lossy().to_ascii_lowercase(),
                "native shell CWD probe must start outside USERPROFILE"
            );
            eprintln!(
                "native shell CWD probe: process={process_directory:?}, expected_home={home_directory:?}"
            );
        }
        let mut cases: Vec<Option<ShellConfig>> = vec![None];
        #[cfg(windows)]
        {
            cases.push(
                Config::parse("[shell]\nprogram = 'cmd.exe'\nargs = ['/d']")
                    .unwrap()
                    .shell,
            );
            for program in [
                super::executable_on_path("pwsh.exe"),
                super::executable_on_path("powershell.exe"),
            ]
            .into_iter()
            .flatten()
            {
                cases.push(Some(ShellConfig {
                    env: Default::default(),
                    program: program.to_string_lossy().into_owned(),
                    args: vec!["-NoLogo".into(), "-NoProfile".into()],
                }));
            }
            if super::executable_on_path("pwsh.exe").is_some() {
                cases.push(
                    Config::parse("[shell]\nprogram = 'pwsh'\nargs = ['-NoLogo', '-NoProfile']")
                        .unwrap()
                        .shell,
                );
            }
        }
        #[cfg(not(windows))]
        for program in ["sh", "/bin/sh"] {
            cases.push(Some(ShellConfig {
                env: Default::default(),
                program: program.into(),
                args: vec![],
            }));
        }
        for (case, shell) in cases.into_iter().enumerate() {
            let config = super::spawn_config_for_session(
                PtySize::new(24, 80).unwrap(),
                None,
                SessionDefinition::LocalShell,
                shell.as_ref(),
            );
            let program = config.program().to_owned();
            let marker = format!("TERMINAL_SHELL_SMOKE_{}_{}", std::process::id(), case);
            let cwd_marker = format!("TERMINAL_SHELL_CWD_{}_{}=", std::process::id(), case);
            // Keep executable selection and the production-injected integration
            // script under test, but avoid racing interactive readline startup.
            // Invoke the installed prompt hook explicitly; prompt text and user
            // profiles are not part of this smoke test's readiness contract.
            let powershell = config.arguments().iter().any(|arg| arg == "-Command");
            let config = if powershell {
                let mut args = config.arguments().to_vec();
                let integration = args.pop().unwrap();
                assert_eq!(integration, include_str!("powershell_osc7.ps1"));
                assert_eq!(args.pop().unwrap(), "-Command");
                args.retain(|arg| arg != "-NoExit");
                if !args.iter().any(|arg| arg == "-NoProfile") {
                    args.push("-NoProfile".into());
                }
                args.extend([
                    OsString::from("-NonInteractive"),
                    OsString::from("-Command"),
                    OsString::from(format!(
                        "& {{ {} }}; if (!$global:__terminalOsc7Installed) {{ exit 1 }}; & prompt | Out-Null; Write-Output '{marker}'; Write-Output ('{cwd_marker}' + (Get-Location).Path); exit 0",
                        integration.to_string_lossy()
                    )),
                ]);
                config.with_arguments(args)
            } else {
                #[cfg(windows)]
                let args = [
                    OsString::from("/d"),
                    "/c".into(),
                    format!("echo {marker} & echo {cwd_marker}%CD%").into(),
                ];
                #[cfg(not(windows))]
                let args = [
                    OsString::from("-c"),
                    format!("printf '%s\\n' '{marker}'").into(),
                ];
                config.with_arguments(args)
            };
            let args = config.arguments().to_vec();
            let started = Instant::now();
            let transport = std::sync::Arc::new(std::sync::Mutex::new(SmokeTransport::default()));
            let mut worker = terminal_pty::PtyWorker::start(SmokeSession {
                session: super::shell::spawn(&super::PortablePtyBackend::new(), config, None)
                    .unwrap_or_else(|error| {
                        panic!(
                            "{program:?} args={args:?} elapsed={:?}: {error}",
                            started.elapsed()
                        )
                    }),
                transport: transport.clone(),
            })
            .unwrap();
            let deadline = started + Duration::from_secs(15);
            let mut smoke = SmokeTerminal::new();
            let mut passed = false;
            let mut process_state = "no exit observed".to_owned();
            let mut marker_observed = false;
            #[cfg(windows)]
            let mut cwd_reported = false;
            while Instant::now() < deadline {
                match worker.recv_timeout(Duration::from_millis(100)) {
                    Ok(Some(PtyWorkerEvent::Output(PtyOutput::Bytes(chunk)))) => {
                        smoke.feed(&chunk, |reply| worker.write(reply));
                    }
                    Ok(Some(PtyWorkerEvent::Output(PtyOutput::Exited(status)))) => {
                        process_state = format!("exited: {status:?}");
                    }
                    Ok(Some(PtyWorkerEvent::Output(PtyOutput::Eof))) => {
                        process_state.push_str("; output EOF");
                    }
                    Ok(Some(PtyWorkerEvent::Error(error))) | Err(error) => {
                        process_state = format!("worker error: {error}");
                        break;
                    }
                    _ => {}
                }
                let output = String::from_utf8_lossy(&smoke.raw);
                marker_observed = smoke.marker_observed(&marker);
                let cwd_observed = expected_home.as_ref().is_none_or(|home| {
                    let expected = format!("{cwd_marker}{}", home.display())
                        .replace('/', "\\")
                        .to_ascii_lowercase();
                    output
                        .replace('/', "\\")
                        .to_ascii_lowercase()
                        .contains(&expected)
                });
                #[cfg(windows)]
                if marker_observed && cwd_observed && !cwd_reported {
                    eprintln!(
                        "native shell {program:?} reported USERPROFILE {:?} as its initial directory",
                        expected_home.as_ref().unwrap()
                    );
                    cwd_reported = true;
                }
                if marker_observed
                    && cwd_observed
                    && (!powershell
                        || (output.contains("\x1b]7;file:") && output.contains("\x1b]133;A")))
                {
                    passed = true;
                    break;
                }
            }
            let elapsed = started.elapsed();
            let process_before_shutdown = transport.lock().unwrap().process_state;
            let shutdown = worker.shutdown_and_join();
            let transport = transport.lock().unwrap();
            eprintln!(
                "native shell program={program:?} elapsed={elapsed:?} marker_observed={marker_observed} terminal_query_candidates={:?} replies_generated={:?} transport={transport:?}",
                smoke.query_candidates(),
                smoke.replies_generated
            );
            assert!(
                passed && shutdown.is_ok(),
                "program={program:?} args={args:?} elapsed={elapsed:?} process_state={process_state} process_before_shutdown={process_before_shutdown:?} marker={marker:?} marker_observed={marker_observed} shutdown={shutdown:?} terminal_query_candidates={:?} replies_generated={:?} replies_queued={:?} reply_queue_failures={:?} transport={transport:?} visible={:?} raw_vt={:?}",
                smoke.query_candidates(),
                smoke.replies_generated,
                smoke.replies_queued,
                smoke.reply_queue_failures,
                smoke.visible(),
                String::from_utf8_lossy(&smoke.raw)
            );
            if !powershell {
                assert!(!String::from_utf8_lossy(&smoke.raw).contains("__TerminalOsc7"));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the installed external Codex CLI; bounded native acceptance probe"]
    fn cmd_saved_startup_launches_installed_codex() {
        use std::time::{Duration, Instant};
        assert!(super::executable_on_path("codex.exe").is_some());
        let state = saved_state_path();
        let root = state.path().parent().unwrap().to_owned();
        fs::create_dir_all(&root).unwrap();
        let shell = ShellConfig {
            env: Default::default(),
            program: "cmd.exe".into(),
            args: vec!["/d".into()],
        };
        let config = super::spawn_config_for_session(
            PtySize::new(24, 80).unwrap(),
            Some(root.to_owned()),
            SessionDefinition::LocalShell,
            Some(&shell),
        );
        let mut worker = terminal_pty::PtyWorker::start(
            super::shell::spawn(&super::PortablePtyBackend::new(), config, None).unwrap(),
        )
        .unwrap();
        let mut smoke = SmokeTerminal::new();
        let mut pending = Some("codex --no-daemon".to_owned());
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Some(PtyWorkerEvent::Output(PtyOutput::Bytes(chunk))) =
                worker.recv_timeout(Duration::from_millis(20)).unwrap()
            {
                smoke.feed(&chunk, |reply| worker.write(reply));
                super::issue_startup_command_if_ready(&mut pending, &smoke.terminal, Some(&worker));
                let output = String::from_utf8_lossy(&smoke.raw);
                if output.contains("unexpected argument '--no-daemon'")
                    || output.contains("OpenAI Codex")
                    || output.contains("Codex's interactive TUI")
                {
                    break;
                }
            }
        }
        worker.shutdown_and_join().unwrap();
        let output = String::from_utf8_lossy(&smoke.raw);
        assert!(pending.is_none(), "startup command was not dispatched");
        assert!(
            output.contains("unexpected argument '--no-daemon'")
                || output.contains("OpenAI Codex")
                || output.contains("Codex's interactive TUI"),
            "installed Codex did not respond: {output}"
        );
        eprintln!("Codex native startup response:\n{output}");
    }

    #[cfg(windows)]
    #[test]
    fn saved_workspace_native_startup_commands_in_foreground_and_background() {
        use std::time::{Duration, Instant};
        let mut shells = vec![ShellConfig {
            env: Default::default(),
            program: "cmd.exe".into(),
            args: vec![
                "/d".into(),
                "/u".into(),
                "/k".into(),
                "echo initialized>shell-ready.txt".into(),
            ],
        }];
        for program in [
            super::executable_on_path("pwsh.exe"),
            super::executable_on_path("powershell.exe"),
        ]
        .into_iter()
        .flatten()
        {
            shells.push(ShellConfig {
                env: Default::default(),
                program: program.to_string_lossy().into_owned(),
                args: vec!["-NoLogo".into(), "-NoProfile".into()],
            });
        }
        for shell in shells {
            let cmd = shell.program == "cmd.exe";
            let state = saved_state_path();
            let path = state.path();
            let mut definition = terminal_workspace::WorkspaceDefinition::default();
            let roots: Vec<_> = ["first pane", "second pane"]
                .iter()
                .map(|name| path.parent().unwrap().join(name))
                .collect();
            for root in &roots {
                fs::create_dir_all(root).unwrap();
            }
            let pane = |index: usize| LayoutDefinition::Pane {
                session: SessionDefinition::LocalShell,
                project_root: Some(roots[index].clone()),
                startup_command: Some(if cmd {
                    format!(
                        "echo startup-ok-{index}& (echo startup-ok-{index})>>startup-result.txt & cd>>startup-result.txt"
                    )
                } else {
                    format!(
                        "Write-Output startup-ok-{index}; Add-Content startup-result.txt startup-ok-{index} -Encoding utf8; (Get-Location).Path | Add-Content startup-result.txt -Encoding utf8"
                    )
                }),
            };
            definition.tabs[0].layout = LayoutDefinition::Split {
                axis: SplitAxis::Vertical,
                first_share: 400_000,
                first: Box::new(pane(0)),
                second: Box::new(pane(1)),
            };
            definition.tabs[0].active_pane = 1;
            let mut store = super::SavedWorkspaces::default();
            store
                .save("Native startup".into(), definition.clone())
                .unwrap();
            store.write(&path).unwrap();
            let mut app = Application {
                saved_workspaces_path: path,
                ..Application::default()
            };
            app.open_saved_workspace("Native startup");
            assert_eq!(app.workspace.definition(), definition);
            let active = app.active_runtime_pane;
            // Headless tests have no winit wake proxy. Attach real workers via
            // the production session config; use the actual foreground and
            // background event handlers for parsing and command dispatch.
            for pane in app.workspace.panes() {
                let (root, session) = app.workspace.pane_launch(pane.id).unwrap();
                let config = super::spawn_config_for_session(
                    PtySize::new(24, 80).unwrap(),
                    root,
                    session,
                    Some(&shell),
                );
                assert!(
                    config
                        .arguments()
                        .starts_with(&shell.args.iter().map(OsString::from).collect::<Vec<_>>())
                );
                let worker = terminal_pty::PtyWorker::start(
                    super::shell::spawn(&super::PortablePtyBackend::new(), config, None).unwrap(),
                )
                .unwrap();
                let pending = app
                    .workspace
                    .pane_startup_command(pane.id)
                    .map(str::to_owned);
                if pane.id == active {
                    app.pty = Some(worker);
                    app.pending_startup_command = pending;
                } else {
                    let runtime = app.inactive_panes.get_mut(&pane.id).unwrap();
                    runtime.pty = Some(worker);
                    runtime.pending_startup_command = pending;
                }
            }
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut ready = false;
            while Instant::now() < deadline {
                if let Some(event) = app
                    .pty
                    .as_mut()
                    .unwrap()
                    .recv_timeout(Duration::from_millis(20))
                    .unwrap()
                {
                    app.handle_pty_event(event);
                }
                for (pane_id, runtime) in &mut app.inactive_panes {
                    if let Some(event) = runtime
                        .pty
                        .as_mut()
                        .unwrap()
                        .recv_timeout(Duration::from_millis(20))
                        .unwrap()
                    {
                        super::handle_background_pty_event(*pane_id, runtime, event);
                    }
                }
                // Wait for the command to finish and another prompt, proving
                // later output does not dispatch the pending command twice.
                ready = app.terminal.shell_prompt_version() >= 2
                    && app
                        .inactive_panes
                        .values()
                        .all(|runtime| runtime.terminal.shell_prompt_version() >= 2);
                if ready {
                    break;
                }
            }
            app.pty.as_mut().unwrap().shutdown_and_join().unwrap();
            for runtime in app.inactive_panes.values_mut() {
                runtime.pty.as_mut().unwrap().shutdown_and_join().unwrap();
            }
            assert!(
                ready,
                "shell {:?}: foreground prompts={} background prompts={:?}",
                shell.program,
                app.terminal.shell_prompt_version(),
                app.inactive_panes
                    .values()
                    .map(|runtime| runtime.terminal.shell_prompt_version())
                    .collect::<Vec<_>>()
            );
            assert!(app.pending_startup_command.is_none());
            assert!(
                app.inactive_panes
                    .values()
                    .all(|runtime| runtime.pending_startup_command.is_none())
            );
            assert_eq!(app.workspace.definition(), definition);
            for (index, root) in roots.iter().enumerate() {
                let read_result = |name: &str| {
                    let bytes = fs::read(root.join(name)).unwrap();
                    if cmd {
                        String::from_utf16(
                            &bytes
                                .as_chunks::<2>()
                                .0
                                .iter()
                                .map(|pair| u16::from_le_bytes(*pair))
                                .collect::<Vec<_>>(),
                        )
                        .unwrap()
                    } else {
                        String::from_utf8(bytes)
                            .unwrap()
                            .trim_start_matches('\u{feff}')
                            .to_owned()
                    }
                };
                let result = read_result("startup-result.txt");
                let lines = result.lines().collect::<Vec<_>>();
                assert_eq!(lines.len(), 2, "shell {:?}: {result:?}", shell.program);
                assert_eq!(lines[0], format!("startup-ok-{index}"));
                // TEMP may use an 8.3 alias while the shell reports the long
                // path. Compare filesystem paths without changing saved roots.
                assert_eq!(
                    fs::canonicalize(lines[1]).unwrap(),
                    root.canonicalize().unwrap(),
                    "shell {:?}",
                    shell.program
                );
                if cmd {
                    assert_eq!(read_result("shell-ready.txt").trim(), "initialized");
                }
            }
        }
    }

    #[test]
    fn startup_command_builds_a_direct_pty_launch_in_its_project_root() {
        let config = super::spawn_config_for_session(
            terminal_pty::PtySize::new(24, 80).unwrap(),
            Some("project".into()),
            terminal_workspace::SessionDefinition::Command {
                program: "builder".into(),
                args: vec!["--watch".into(), "two words".into()],
            },
            None,
        );
        assert_eq!(config.program(), std::path::Path::new("builder"));
        assert_eq!(config.arguments(), &["--watch", "two words"]);
        assert_eq!(
            config.working_directory(),
            Some(std::path::Path::new("project"))
        );
    }

    #[test]
    fn cli_execution_preserves_all_child_arguments() {
        for delimiter in ["-e", "--execute", "--"] {
            let child: Vec<OsString> = [
                "vim",
                "two words/çalışma 日本語.txt",
                "",
                "'literal'",
                "\"quoted\"",
                "$HOME; touch unexpected",
                "--help",
                "--workspace",
                "-e",
                "--",
            ]
            .into_iter()
            .map(OsString::from)
            .collect();
            let parsed =
                CliOptions::parse(std::iter::once(OsString::from(delimiter)).chain(child.clone()))
                    .unwrap()
                    .unwrap();
            let command = parsed.execute.unwrap();
            assert_eq!(command.program, child[0]);
            assert_eq!(command.args, child[1..]);
            let config = command.spawn_config(PtySize::new(24, 80).unwrap(), Some("root".into()));
            assert_eq!(config.program(), std::path::Path::new("vim"));
            assert_eq!(config.arguments(), &child[1..]);
            assert_eq!(
                config.working_directory(),
                Some(std::path::Path::new("root"))
            );
            assert!(config.environment().is_empty());
            assert!(CliOptions::parse([OsString::from(delimiter)]).is_err());
            assert!(CliOptions::parse([OsString::from(delimiter), OsString::new()]).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn cli_execution_preserves_non_utf8_program_and_arguments() {
        use std::os::unix::ffi::OsStringExt;
        let program = OsString::from_vec(b"./program-\xff".to_vec());
        let argument = OsString::from_vec(b"file-\xfe".to_vec());
        let command = CliOptions::parse(["-e".into(), program.clone(), argument.clone()])
            .unwrap()
            .unwrap()
            .execute
            .unwrap();
        assert_eq!(command.program, program);
        assert_eq!(command.args, [argument]);
    }

    #[test]
    fn cli_execution_uses_one_runtime_pane_without_changing_configured_workspace() {
        let path = std::env::temp_dir().join(format!(
            "terminal-execution-config-{}.toml",
            std::process::id()
        ));
        fs::write(&path, "[shell]\nprogram = 'unused-configured-shell'\n[workspace]\nproject_root = '/configured-root'\n[[workspace.tabs]]\ntitle = 'Saved layout'\nlayout = { kind = 'pane', session = 'local_shell', startup_command = 'must not run' }\n[[workspace.tabs]]\ntitle = 'Second'\nlayout = { kind = 'pane', session = 'local_shell' }\n").unwrap();
        let mut app = Application {
            config_path: path.clone(),
            execute: Some(super::ExecuteCommand {
                program: "vim".into(),
                args: vec!["file.txt".into()],
            }),
            ..Application::default()
        };
        app.reload_config();
        assert_eq!(app.workspace.panes().len(), 1);
        assert_eq!(
            app.workspace
                .pane_launch(app.active_runtime_pane)
                .unwrap()
                .0,
            Some(std::env::current_dir().unwrap())
        );
        assert!(
            app.workspace
                .pane_startup_command(app.active_runtime_pane)
                .is_none()
        );
        assert_eq!(app.config.workspace.tabs.len(), 2);
        let mut normal = Application {
            config_path: path.clone(),
            ..Application::default()
        };
        normal.reload_config();
        assert_eq!(normal.workspace.definition(), normal.config.workspace);
        assert_eq!(normal.workspace.panes().len(), 2);
        assert_eq!(
            normal
                .workspace
                .pane_startup_command(normal.active_runtime_pane),
            Some("must not run")
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn cli_accepts_root_and_workspace_file_and_rejects_bad_input() {
        let root = std::env::temp_dir();
        let file = root.join(format!("terminal-workspace-{}.toml", std::process::id()));
        fs::write(&file, "[workspace]\nactive_tab = 0\n[[workspace.tabs]]\ntitle = 'One'\nactive_pane = 0\n[workspace.tabs.layout]\nkind = 'pane'\nsession = 'local_shell'").unwrap();
        let args = vec![
            "--project-root".into(),
            root.clone().into_os_string(),
            "--workspace".into(),
            file.clone().into_os_string(),
        ];
        let parsed = CliOptions::parse(args).unwrap().unwrap();
        assert_eq!(parsed.project_root, Some(root.canonicalize().unwrap()));
        assert_eq!(parsed.workspace, Some(file.canonicalize().unwrap()));
        let parsed = CliOptions::parse([
            "--workspace".into(),
            file.clone().into_os_string(),
            "--project-root".into(),
            root.into_os_string(),
            "-e".into(),
            "vim".into(),
            "--help".into(),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(parsed.execute.unwrap().args, [OsString::from("--help")]);
        assert!(CliOptions::parse(vec!["--workspace".into(), "missing-file".into()]).is_err());
        assert!(CliOptions::parse(vec!["--unknown".into()]).is_err());
        assert_eq!(CliOptions::parse(vec!["--help".into()]).unwrap(), None);
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn configured_project_actions_create_independent_tab_and_split_sessions() {
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        app.dispatch_palette_action(PaletteAction::ProjectTab("core".into()));
        let tab = app.workspace.active_pane();
        assert_ne!(first, tab);
        assert_eq!(
            app.workspace.pane_launch(tab).unwrap().0,
            Some("core".into())
        );
        app.dispatch_palette_action(PaletteAction::ProjectSplit(
            "core".into(),
            SplitAxis::Horizontal,
        ));
        let split = app.workspace.active_pane();
        assert_eq!(
            app.workspace.pane_launch(split).unwrap().0,
            Some("core".into())
        );
        assert_ne!(
            app.workspace.panes()[0].session,
            app.workspace.panes()[1].session
        );
        app.dispatch_command(Command::ClosePane);
        assert_eq!(app.workspace.active_pane(), tab);
    }

    #[test]
    fn workspace_commands_keep_pane_output_and_focus_separate() {
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"A".to_vec())));

        app.dispatch_command(Command::SplitVertical);
        let second = app.workspace.active_pane();
        assert_ne!(first, second);
        assert_eq!(app.workspace.panes().len(), 2);
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"B".to_vec())));
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'B');

        app.dispatch_command(Command::PreviousPane);
        assert_eq!(app.active_runtime_pane, first);
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'A');
        app.dispatch_command(Command::NextPane);
        assert_eq!(app.active_runtime_pane, second);
        app.dispatch_command(Command::ClosePane);
        assert_eq!(app.active_runtime_pane, first);
        assert_eq!(app.workspace.panes().len(), 1);
        app.dispatch_command(Command::ClosePane);
        assert_eq!(app.workspace.panes().len(), 1);
    }

    #[test]
    fn pane_zoom_command_keeps_runtime_and_background_output() {
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"A".to_vec())));
        app.dispatch_command(Command::SplitVertical);
        let second = app.workspace.active_pane();
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"C".to_vec())));
        let layout = app.workspace.active_tab().layout.clone();
        let panes = app.workspace.panes();
        app.dispatch_command(Command::TogglePaneZoom);
        assert!(app.workspace.active_tab().is_zoomed());
        assert_eq!(app.active_runtime_pane, second);
        assert_eq!(app.workspace.active_tab().layout, layout);
        assert_eq!(app.workspace.panes(), panes);
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'C');

        super::handle_background_pty_event(
            first,
            app.inactive_panes.get_mut(&first).unwrap(),
            PtyWorkerEvent::Output(PtyOutput::Bytes(b"B".to_vec())),
        );
        app.dispatch_command(Command::PreviousPane);
        assert_eq!(app.active_runtime_pane, first);
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'A');
        assert_eq!(app.terminal.screen().cell(0, 1).unwrap().character(), 'B');
        app.dispatch_command(Command::NextPane);
        assert_eq!(app.active_runtime_pane, second);
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'C');
        app.dispatch_command(Command::TogglePaneZoom);
        assert!(!app.workspace.active_tab().is_zoomed());
        assert_eq!(app.workspace.active_tab().layout, layout);
        assert_eq!(app.workspace.panes(), panes);
        assert_pane_runtimes_match_workspace(&app);
    }

    #[test]
    fn consecutive_pty_chunks_can_share_one_requested_frame() {
        let mut app = Application::default();
        assert!(app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"A".to_vec()))));
        assert!(app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"B".to_vec()))));
        assert!(!app.frame.redraw_requested);
        app.invalidate_frame();
        assert_eq!(app.frame.requests_armed, 1);
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'A');
        assert_eq!(app.terminal.screen().cell(0, 1).unwrap().character(), 'B');
    }

    #[test]
    fn synchronized_output_preserves_active_selection_until_publish() {
        let mut app = Application::default();
        assert!(app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"old".to_vec()))));
        assert!(app.terminal.select_word(0, 0));
        assert!(
            !app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
                b"\x1b[?2026h\rnew".to_vec(),
            )))
        );
        assert_eq!(app.terminal.selected_text().as_deref(), Some("old"));
        assert!(
            app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
                b"\x1b[?2026l".to_vec(),
            )))
        );
        assert_eq!(app.terminal.selected_text(), None);
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'n');
    }

    #[test]
    fn synchronized_output_expiry_repaints_a_visible_split_independently() {
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        assert!(
            !app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
                b"\x1b[?2026hA".to_vec(),
            )))
        );
        let deadline = app.synchronized_update_deadline().unwrap();
        app.dispatch_command(Command::SplitVertical);
        assert!(app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"B".to_vec()))));
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'B');
        assert_eq!(app.synchronized_update_deadline(), Some(deadline));
        let before_deadline = deadline - Duration::from_nanos(1);
        app.frame.begin_redraw();
        assert!(!app.expire_synchronized_updates(before_deadline, true));
        assert!(!app.frame.redraw_requested);
        let terminal = &app.inactive_panes[&first].terminal;
        assert_eq!(terminal.screen().cell(0, 0).unwrap().character(), ' ');
        assert!(app.expire_synchronized_updates(deadline, true));
        assert!(app.frame.redraw_requested);
        assert_eq!(app.synchronized_update_deadline(), None);
        let terminal = &app.inactive_panes[&first].terminal;
        assert_eq!(terminal.screen().cell(0, 0).unwrap().character(), 'A');
    }

    #[test]
    fn closing_a_synchronized_pane_discards_its_output_and_deadline() {
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        assert!(app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"A".to_vec()))));
        app.dispatch_command(Command::SplitVertical);
        let split = app.workspace.active_pane();
        assert!(
            !app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
                b"\x1b[?2026hB".to_vec(),
            )))
        );
        let deadline = app.synchronized_update_deadline().unwrap();
        app.close_pane();
        assert_eq!(app.active_runtime_pane, first);
        assert!(!app.inactive_panes.contains_key(&split));
        assert_eq!(app.synchronized_update_deadline(), None);
        assert!(!app.expire_synchronized_updates(deadline, true));
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'A');
        assert_eq!(app.terminal.screen().cell(0, 1).unwrap().character(), ' ');
    }

    #[test]
    fn prompt_commands_navigate_pty_output() {
        let mut app = Application::default();
        app.terminal.resize(TerminalDimensions::new(8, 2).unwrap());
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]133;A\x07one\r\n2\r\n3\r\n\x1b]133;A\x07two".to_vec(),
        )));
        app.config = Config::parse(include_str!("../../../config.example.toml")).unwrap();
        app.modifiers = ModifiersState::CONTROL | ModifiersState::SHIFT;
        for (code, expected, offset) in [
            (KeyCode::PageUp, Command::PreviousPrompt, 2),
            (KeyCode::PageDown, Command::NextPrompt, 0),
        ] {
            let command = app.terminal_command(PhysicalKey::Code(code)).unwrap();
            assert_eq!(command, expected);
            app.dispatch_command(command);
            assert_eq!(app.terminal.viewport_offset(), offset);
        }
    }

    #[test]
    fn app_only_command_keeps_scrollback_position() {
        let mut app = Application::default();
        app.terminal.resize(TerminalDimensions::new(3, 2).unwrap());
        app.terminal.set_cursor_position(1, 0).unwrap();
        app.terminal.index();
        app.dispatch_command(Command::PageUp);
        assert_eq!(app.terminal.viewport_offset(), 1);

        app.dispatch_command(Command::Copy);
        assert_eq!(app.terminal.viewport_offset(), 1);
        assert!(!app.write_terminal_input(b"x".to_vec()));
        assert_eq!(app.terminal.viewport_offset(), 1);
    }

    #[test]
    fn page_up_then_terminal_keys_return_to_live_bottom() {
        let mut app = Application::default();
        app.terminal.resize(TerminalDimensions::new(3, 2).unwrap());
        app.terminal.set_cursor_position(1, 0).unwrap();
        app.terminal.index();

        let inputs = [
            terminal_key_input(
                Some("x"),
                None,
                PhysicalKey::Code(KeyCode::KeyX),
                ModifiersState::empty(),
            )
            .unwrap(),
            terminal_key_input(
                None,
                Some(BasicKey::Enter),
                PhysicalKey::Code(KeyCode::Enter),
                ModifiersState::empty(),
            )
            .unwrap(),
            terminal_key_input(
                Some("c"),
                None,
                PhysicalKey::Code(KeyCode::KeyC),
                ModifiersState::CONTROL,
            )
            .unwrap(),
            terminal_key_input(
                None,
                Some(BasicKey::Backspace),
                PhysicalKey::Code(KeyCode::Backspace),
                ModifiersState::empty(),
            )
            .unwrap(),
            terminal_core::encode_cursor_key(*app.terminal.input_modes(), CursorKey::Left).to_vec(),
        ];
        assert_eq!(inputs[2], vec![0x03]);

        for bytes in inputs {
            app.dispatch_command(Command::PageUp);
            assert_eq!(app.terminal.viewport_offset(), 1);
            let expected = bytes.clone();
            let (queued, changed) = queue_terminal_input(&mut app.terminal, bytes, |written| {
                assert_eq!(written, expected);
                true
            });
            assert!(queued);
            assert!(changed);
            assert_eq!(app.terminal.viewport_offset(), 0);
        }
    }

    #[test]
    fn nested_panes_receive_distinct_grid_sizes_and_hidden_tabs_stay_sized() {
        let mut workspace = terminal_workspace::Workspace::default();
        let left = workspace.active_pane();
        let top_right = workspace.split_active(SplitAxis::Vertical);
        let bottom_right = workspace.split_active(SplitAxis::Horizontal);
        let other_tab = workspace.new_tab();
        let sizes = pane_dimensions(
            &workspace,
            PhysicalSize::new(101, 51),
            CellMetrics::from_physical(10, 10, 10.0),
        );
        assert_eq!(
            sizes,
            vec![
                (left, TerminalDimensions::new(5, 5).unwrap()),
                (top_right, TerminalDimensions::new(5, 2).unwrap()),
                (bottom_right, TerminalDimensions::new(5, 2).unwrap()),
                (other_tab, TerminalDimensions::new(10, 5).unwrap()),
            ]
        );
    }

    #[test]
    fn directional_resize_changes_pane_grid_dimensions_without_replacing_sessions() {
        let mut workspace = terminal_workspace::Workspace::default();
        let first = workspace.active_pane();
        let second = workspace.split_active(SplitAxis::Vertical);
        let panes = workspace.panes();
        let size = PhysicalSize::new(400, 200);
        let metrics = CellMetrics::from_physical(10, 10, 10.0);
        assert_eq!(
            pane_dimensions(&workspace, size, metrics),
            vec![
                (first, TerminalDimensions::new(20, 20).unwrap()),
                (second, TerminalDimensions::new(20, 20).unwrap()),
            ]
        );
        assert!(workspace.resize_focused_pane(
            PaneDirection::Left,
            PaneRect {
                x: 0,
                y: 0,
                width: 400,
                height: 200
            },
            20,
            100,
        ));
        assert_eq!(
            pane_dimensions(&workspace, size, metrics),
            vec![
                (first, TerminalDimensions::new(18, 20).unwrap()),
                (second, TerminalDimensions::new(22, 20).unwrap()),
            ]
        );
        assert!(workspace.resize_focused_pane(
            PaneDirection::Right,
            PaneRect {
                x: 0,
                y: 0,
                width: 400,
                height: 200
            },
            20,
            100,
        ));
        assert_eq!(
            pane_dimensions(&workspace, size, metrics),
            vec![
                (first, TerminalDimensions::new(20, 20).unwrap()),
                (second, TerminalDimensions::new(20, 20).unwrap()),
            ]
        );
        assert_eq!(workspace.panes(), panes);
    }

    #[test]
    fn new_tab_keeps_its_own_terminal_session() {
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        app.dispatch_command(Command::NewTab);
        let second = app.workspace.active_pane();
        assert_ne!(first, second);
        assert_eq!(app.workspace.tabs().len(), 2);
        app.dispatch_command(Command::PreviousTab);
        assert_eq!(app.active_runtime_pane, first);
        app.dispatch_command(Command::NextTab);
        assert_eq!(app.active_runtime_pane, second);
        assert_eq!(app.workspace.definition().tabs.len(), 2);
    }

    fn assert_pane_runtimes_match_workspace(app: &Application) {
        let panes = app.workspace.panes();
        assert_eq!(app.active_runtime_pane, app.workspace.active_pane());
        assert_eq!(app.inactive_panes.len() + 1, panes.len());
        let mut sessions = std::collections::HashSet::new();
        for pane in panes {
            assert!(sessions.insert(pane.session));
            assert_eq!(
                pane.id == app.active_runtime_pane,
                !app.inactive_panes.contains_key(&pane.id)
            );
        }
    }

    #[test]
    fn hud_refresh_only_excludes_frames_without_terminal_damage() {
        let mut app = Application::default();
        app.dispatch_command(Command::ToggleDeveloperHud);
        app.frame.begin_redraw();
        app.invalidate_hud();
        assert!(app.frame.hud_only);
        app.invalidate_frame();
        assert!(!app.frame.hud_only);
        assert!(app.frame.redraw_requested);
        app.frame.begin_redraw();
        app.invalidate_frame();
        app.invalidate_hud();
        assert!(!app.frame.hud_only);
    }

    #[test]
    fn developer_hud_tracks_all_panes_and_focused_history() {
        let mut app = Application::default();
        app.dispatch_command(Command::ToggleDeveloperHud);
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"line\r\n".repeat(200),
        )));
        let original = app.terminal.scrollback_len();
        assert!(original > 0);
        app.dispatch_command(Command::SplitVertical);
        app.dispatch_command(Command::NewTab);
        assert_eq!(app.workspace.panes().len(), 3);
        assert_eq!(app.terminal.scrollback_len(), 0);
        app.dispatch_command(Command::PreviousTab);
        app.dispatch_command(Command::PreviousPane);
        assert_eq!(app.terminal.scrollback_len(), original);
        assert!(app.hud.is_some());
    }

    #[test]
    fn shift_f12_toggles_hud_before_function_key_encoding() {
        let mut app = Application::default();
        let key = PhysicalKey::Code(KeyCode::F12);
        app.modifiers = ModifiersState::SHIFT;
        let command = app.terminal_command(key).unwrap();
        assert_eq!(command, Command::ToggleDeveloperHud);
        app.dispatch_command(command);
        assert!(app.hud.is_some());
        app.config = Config::parse("bindings = []").unwrap();
        assert_eq!(app.terminal_command(key), None);
        assert_eq!(
            super::function_key_input(&Key::Named(NamedKey::F12), key, app.modifiers),
            Some(b"\x1b[24;2~".to_vec())
        );
    }

    #[test]
    fn developer_hud_toggles_from_palette_and_custom_binding() {
        let mut app = Application::default();
        let pane = app.workspace.active_pane();
        assert!(app.hud.is_none());
        app.dispatch_command(Command::OpenPalette);
        app.handle_palette_key(
            &Key::Character("developer hud".into()),
            Some("developer hud"),
        );
        app.handle_palette_key(&Key::Named(NamedKey::Enter), None);
        assert!(app.palette.is_none());
        assert!(app.hud.is_some());
        assert_eq!(app.workspace.active_pane(), pane);
        let config =
            Config::parse("[[bindings]]\nkey = 'Ctrl+Shift+F12'\ncommand = 'toggle_developer_hud'")
                .unwrap();
        app.config = config;
        let key = PhysicalKey::Code(KeyCode::F12);
        app.modifiers = ModifiersState::SHIFT;
        assert!(app.terminal_command(key).is_none());
        app.modifiers |= ModifiersState::CONTROL;
        app.dispatch_command(app.terminal_command(key).unwrap());
        assert!(app.hud.is_none());
    }

    #[test]
    fn palette_creates_second_tab_after_a_pending_redraw() {
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        app.dispatch_command(Command::OpenPalette);
        app.handle_palette_key(&Key::Character("new tab".into()), Some("new tab"));
        assert!(app.frame.redraw_requested);
        assert_eq!(app.frame.requests_armed, 1);
        app.handle_palette_key(&Key::Named(NamedKey::Enter), None);

        assert!(app.palette.is_none());
        assert_eq!(app.workspace.tabs().len(), 2);
        assert_ne!(app.workspace.active_pane(), first);
        assert!(app.frame.redraw_requested);
        assert_eq!(app.frame.requests_armed, 2);
        assert_pane_runtimes_match_workspace(&app);
    }

    fn assert_split_creation(query: &str, axis: SplitAxis) {
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        app.dispatch_command(Command::OpenPalette);
        app.handle_palette_key(&Key::Character(query.into()), Some(query));
        assert_eq!(app.frame.requests_armed, 1);
        app.handle_palette_key(&Key::Named(NamedKey::Enter), None);
        let second = app.workspace.active_pane();

        assert!(app.palette.is_none());
        assert_eq!(app.frame.requests_armed, 2);
        assert_ne!(second, first);
        assert_eq!(app.workspace.tabs().len(), 1);
        assert!(matches!(
            app.workspace.definition().tabs[0].layout,
            LayoutDefinition::Split { axis: actual, .. } if actual == axis
        ));
        assert_pane_runtimes_match_workspace(&app);
        app.dispatch_command(Command::PreviousPane);
        assert_eq!(app.active_runtime_pane, first);
        app.dispatch_command(Command::NextPane);
        assert_eq!(app.active_runtime_pane, second);
    }

    #[test]
    fn horizontal_split_creates_an_independent_pane() {
        assert_split_creation("split horizontal", SplitAxis::Horizontal);
    }

    #[test]
    fn vertical_split_creates_an_independent_pane() {
        assert_split_creation("split vertical", SplitAxis::Vertical);
    }

    #[test]
    fn window_close_confirmation_only_prompts_for_multiple_sessions_when_enabled() {
        let mut app = Application::default();
        assert!(app.request_window_close());
        assert!(app.window_close_panel().is_none());

        app.dispatch_command(Command::NewTab);
        app.config.window.confirm_close = false;
        assert!(app.request_window_close());
        assert!(app.window_close_panel().is_none());

        app.config.window.confirm_close = true;
        assert!(!app.request_window_close());
        let panel = app.window_close_panel().unwrap();
        assert_eq!(panel.entries, ["Close Window", "Cancel"]);
        assert_eq!(panel.selected, 0);
        assert!(!app.handle_window_close_key(&Key::Named(NamedKey::Escape)));
        assert!(app.window_close_panel().is_none());
        assert_eq!(app.workspace.tabs().len(), 2);
        assert_pane_runtimes_match_workspace(&app);
    }

    #[test]
    fn window_close_confirmation_requires_explicit_approval_even_with_zoom() {
        let mut app = Application::default();
        app.dispatch_command(Command::SplitHorizontal);
        app.dispatch_command(Command::TogglePaneZoom);

        assert!(!app.request_window_close());
        assert!(!app.handle_window_close_key(&Key::Named(NamedKey::ArrowDown)));
        assert_eq!(app.window_close_panel().unwrap().selected, 1);
        assert!(!app.handle_window_close_key(&Key::Named(NamedKey::Enter)));
        assert!(app.window_close_panel().is_none());
        assert_pane_runtimes_match_workspace(&app);

        assert!(!app.request_window_close());
        assert!(!app.request_window_close());
        assert!(app.handle_window_close_key(&Key::Named(NamedKey::Enter)));
    }

    #[test]
    fn sequential_creations_keep_every_runtime_and_session_distinct() {
        let mut app = Application::default();
        for command in [
            Command::NewTab,
            Command::SplitHorizontal,
            Command::SplitVertical,
            Command::NewTab,
            Command::SplitHorizontal,
        ] {
            app.dispatch_command(command);
            assert_pane_runtimes_match_workspace(&app);
        }
        assert_eq!(app.workspace.tabs().len(), 3);
        assert_eq!(app.workspace.panes().len(), 6);
        app.dispatch_command(Command::PreviousTab);
        assert_pane_runtimes_match_workspace(&app);
        app.dispatch_command(Command::NextPane);
        assert_pane_runtimes_match_workspace(&app);
    }

    #[test]
    fn close_after_create_releases_panes_and_keeps_remaining_runtime() {
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"A".to_vec())));

        app.dispatch_command(Command::SplitHorizontal);
        let split = app.workspace.active_pane();
        app.dispatch_command(Command::ClosePane);
        assert_eq!(app.workspace.active_pane(), first);
        assert!(!app.inactive_panes.contains_key(&split));
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'A');
        assert_pane_runtimes_match_workspace(&app);

        app.dispatch_command(Command::NewTab);
        let tab = app.workspace.active_pane();
        app.dispatch_command(Command::ClosePane);
        assert_eq!(app.workspace.active_pane(), first);
        assert!(!app.inactive_panes.contains_key(&tab));
        assert_eq!(app.workspace.tabs().len(), 1);
        assert_pane_runtimes_match_workspace(&app);

        app.dispatch_command(Command::SplitVertical);
        assert_pane_runtimes_match_workspace(&app);
    }

    #[test]
    fn terminal_replies_are_returned_to_the_pty_transport() {
        let mut parser = TerminalParser::new();
        let mut terminal = TerminalState::new(TerminalDimensions::new(8, 2).unwrap());

        let replies = parse_terminal_output(&mut parser, &mut terminal, b"\x1b[5n");

        assert_eq!(replies, vec![b"\x1b[0n".to_vec()]);
    }

    #[test]
    fn terminal_grid_dimensions_preserve_their_row_column_order_for_the_pty() {
        let dimensions = TerminalDimensions::new(132, 43).unwrap();

        assert_eq!(pty_size_for_terminal(dimensions).rows(), 43);
        assert_eq!(pty_size_for_terminal(dimensions).columns(), 132);
    }

    #[test]
    fn basic_keyboard_text_and_line_editing_keys_encode_for_the_pty() {
        assert_eq!(
            basic_key_input(Some("echo ok"), None),
            Some(b"echo ok".to_vec())
        );
        assert_eq!(
            basic_key_input(None, Some(BasicKey::Enter)),
            Some(vec![b'\r'])
        );
        assert_eq!(
            basic_key_input(None, Some(BasicKey::Backspace)),
            Some(vec![basic_backspace_byte_for_platform(cfg!(windows))])
        );
        assert_eq!(
            basic_key_input(None, Some(BasicKey::Tab)),
            Some(vec![b'\t'])
        );
        assert_eq!(
            basic_key_input(None, Some(BasicKey::Escape)),
            Some(vec![0x1b])
        );
        assert_eq!(basic_key_input(None, None), None);
    }

    #[test]
    fn unbound_home_end_delete_are_pty_input_and_backspace_stays_distinct() {
        let cases = [
            (
                NamedKey::Delete,
                KeyCode::Delete,
                terminal_core::EditingKey::Delete,
                b"\x1b[3~".as_slice(),
            ),
            (
                NamedKey::Home,
                KeyCode::Home,
                terminal_core::EditingKey::Home,
                b"\x1b[H".as_slice(),
            ),
            (
                NamedKey::End,
                KeyCode::End,
                terminal_core::EditingKey::End,
                b"\x1b[F".as_slice(),
            ),
        ];
        for (logical, physical, encoded_key, expected) in cases {
            let key = editing_key_from_event(&Key::Named(logical), PhysicalKey::Code(physical))
                .expect("physical editing key should reach PTY input");
            assert_eq!(key, encoded_key);
            assert_eq!(
                terminal_core::encode_editing_key(terminal_core::InputModes::default(), key),
                expected
            );
        }
        assert_eq!(
            basic_key_input(None, Some(BasicKey::Backspace)),
            Some(vec![basic_backspace_byte_for_platform(cfg!(windows))])
        );
    }

    #[test]
    fn configured_home_binding_precedes_terminal_input() {
        let config = Config::parse("[[bindings]]\nkey = 'Home'\ncommand = 'focus_pane_left'")
            .expect("Home should remain a valid binding key");
        assert_eq!(
            configured_command(
                &config,
                PhysicalKey::Code(KeyCode::Home),
                ModifiersState::empty()
            ),
            Some(Command::FocusPaneLeft)
        );
        assert_eq!(
            editing_key_from_event(
                &Key::Named(NamedKey::Home),
                PhysicalKey::Code(KeyCode::Home),
            ),
            Some(terminal_core::EditingKey::Home)
        );
    }

    #[test]
    fn function_key_events_encode_and_explicit_bindings_take_precedence() {
        let cases = [
            (NamedKey::F1, KeyCode::F1, "\x1bOP"),
            (NamedKey::F2, KeyCode::F2, "\x1bOQ"),
            (NamedKey::F3, KeyCode::F3, "\x1bOR"),
            (NamedKey::F4, KeyCode::F4, "\x1bOS"),
            (NamedKey::F5, KeyCode::F5, "\x1b[15~"),
            (NamedKey::F6, KeyCode::F6, "\x1b[17~"),
            (NamedKey::F7, KeyCode::F7, "\x1b[18~"),
            (NamedKey::F8, KeyCode::F8, "\x1b[19~"),
            (NamedKey::F9, KeyCode::F9, "\x1b[20~"),
            (NamedKey::F10, KeyCode::F10, "\x1b[21~"),
            (NamedKey::F11, KeyCode::F11, "\x1b[23~"),
            (NamedKey::F12, KeyCode::F12, "\x1b[24~"),
        ];
        for (logical, physical, expected) in cases {
            let physical = PhysicalKey::Code(physical);
            assert_eq!(
                configured_command(&Config::default(), physical, ModifiersState::empty()),
                None
            );
            assert_eq!(
                super::function_key_input(&Key::Named(logical), physical, ModifiersState::empty()),
                Some(expected.as_bytes().to_vec())
            );
            assert_eq!(
                super::function_key_input(
                    &Key::Unidentified(winit::keyboard::NativeKey::Unidentified),
                    physical,
                    ModifiersState::empty()
                ),
                Some(expected.as_bytes().to_vec())
            );
            let config = Config::parse(&format!(
                "[[bindings]]\nkey = 'Ctrl+Shift+{logical:?}'\ncommand = 'copy'\n"
            ))
            .unwrap();
            assert_eq!(
                configured_command(
                    &config,
                    physical,
                    ModifiersState::CONTROL | ModifiersState::SHIFT
                ),
                Some(Command::Copy)
            );
            assert_eq!(
                configured_command(&config, physical, ModifiersState::CONTROL),
                None
            );
        }
        assert_eq!(
            super::function_key_input(
                &Key::Named(NamedKey::F1),
                PhysicalKey::Code(KeyCode::F1),
                ModifiersState::SHIFT | ModifiersState::ALT | ModifiersState::CONTROL
            ),
            Some(b"\x1b[1;8P".to_vec())
        );
        assert_eq!(
            super::function_key_input(
                &Key::Named(NamedKey::F12),
                PhysicalKey::Code(KeyCode::F12),
                ModifiersState::ALT
            ),
            Some(b"\x1b[24;3~".to_vec())
        );
        assert_eq!(
            super::function_key_input(
                &Key::Named(NamedKey::F13),
                PhysicalKey::Code(KeyCode::F13),
                ModifiersState::empty()
            ),
            None
        );
    }

    #[test]
    fn ctrl_c_encodes_etx_instead_of_committed_text() {
        assert_eq!(
            terminal_key_input(
                Some("c"),
                None,
                PhysicalKey::Code(KeyCode::KeyC),
                ModifiersState::CONTROL,
            ),
            Some(vec![0x03])
        );
        assert_eq!(
            terminal_key_input(
                None,
                None,
                PhysicalKey::Code(KeyCode::KeyC),
                ModifiersState::CONTROL,
            ),
            Some(vec![0x03])
        );
    }

    #[test]
    fn control_letters_encode_ascii_control_bytes_without_committed_text() {
        for (key, text, byte) in [
            (KeyCode::KeyA, Some("a"), 0x01),
            (KeyCode::KeyB, None, 0x02),
            (KeyCode::KeyF, Some("f"), 0x06),
            (KeyCode::KeyR, Some("r"), 0x12),
            (KeyCode::KeyW, Some("w"), 0x17),
            (KeyCode::KeyZ, Some("z"), 0x1a),
        ] {
            assert_eq!(
                terminal_key_input(text, None, PhysicalKey::Code(key), ModifiersState::CONTROL),
                Some(vec![byte]),
                "{key:?}"
            );
        }
    }

    #[test]
    fn every_control_letter_maps_to_its_ascii_byte() {
        let letters = [
            KeyCode::KeyA,
            KeyCode::KeyB,
            KeyCode::KeyC,
            KeyCode::KeyD,
            KeyCode::KeyE,
            KeyCode::KeyF,
            KeyCode::KeyG,
            KeyCode::KeyH,
            KeyCode::KeyI,
            KeyCode::KeyJ,
            KeyCode::KeyK,
            KeyCode::KeyL,
            KeyCode::KeyM,
            KeyCode::KeyN,
            KeyCode::KeyO,
            KeyCode::KeyP,
            KeyCode::KeyQ,
            KeyCode::KeyR,
            KeyCode::KeyS,
            KeyCode::KeyT,
            KeyCode::KeyU,
            KeyCode::KeyV,
            KeyCode::KeyW,
            KeyCode::KeyX,
            KeyCode::KeyY,
            KeyCode::KeyZ,
        ];
        for (index, key) in letters.into_iter().enumerate() {
            assert_eq!(
                terminal_key_input(None, None, PhysicalKey::Code(key), ModifiersState::CONTROL),
                Some(vec![index as u8 + 1]),
                "{key:?}"
            );
        }
    }

    #[test]
    fn plain_letters_and_nonletter_keys_keep_their_input() {
        assert_eq!(
            terminal_key_input(
                Some("c"),
                None,
                PhysicalKey::Code(KeyCode::KeyC),
                ModifiersState::empty(),
            ),
            Some(b"c".to_vec())
        );
        assert_eq!(
            terminal_key_input(
                Some("x"),
                None,
                PhysicalKey::Code(KeyCode::KeyX),
                ModifiersState::CONTROL,
            ),
            Some(vec![0x18])
        );
        assert_eq!(
            terminal_key_input(
                None,
                Some(BasicKey::Enter),
                PhysicalKey::Code(KeyCode::Enter),
                ModifiersState::CONTROL,
            ),
            Some(vec![b'\r'])
        );
    }

    #[test]
    fn copy_shortcut_and_configured_ctrl_c_keep_command_precedence() {
        let copy = ModifiersState::CONTROL | ModifiersState::SHIFT;
        assert_eq!(
            configured_command(&Config::default(), PhysicalKey::Code(KeyCode::KeyC), copy),
            Some(Command::Copy)
        );
        assert_eq!(
            terminal_key_input(Some("C"), None, PhysicalKey::Code(KeyCode::KeyC), copy),
            Some(b"C".to_vec())
        );
        let config = Config::parse("[[bindings]]\nkey = 'Ctrl+C'\naction = 'copy'").unwrap();
        assert_eq!(
            configured_command(
                &config,
                PhysicalKey::Code(KeyCode::KeyC),
                ModifiersState::CONTROL,
            ),
            Some(Command::Copy)
        );
        let config = Config::parse("[[bindings]]\nkey = 'Ctrl+B'\ncommand = 'copy'").unwrap();
        assert_eq!(
            configured_command(
                &config,
                PhysicalKey::Code(KeyCode::KeyB),
                ModifiersState::CONTROL,
            ),
            Some(Command::Copy)
        );
    }

    #[test]
    fn paste_bindings_respect_replacement_configuration_and_exact_modifiers() {
        let ctrl_shift = ModifiersState::CONTROL | ModifiersState::SHIFT;
        let v = PhysicalKey::Code(KeyCode::KeyV);
        let insert = PhysicalKey::Code(KeyCode::Insert);
        let defaults = Config::default();
        assert_eq!(
            configured_command(&defaults, v, ctrl_shift),
            Some(Command::Paste)
        );
        assert_eq!(
            configured_command(&defaults, v, ModifiersState::CONTROL),
            None
        );
        assert_eq!(
            configured_command(&defaults, insert, ModifiersState::SHIFT),
            cfg!(target_os = "linux").then_some(Command::Paste)
        );
        for source in [
            "bindings = []",
            "[[bindings]]\nkey = 'Ctrl+B'\ncommand = 'paste'",
        ] {
            let config = Config::parse(source).unwrap();
            assert_eq!(configured_command(&config, v, ctrl_shift), None);
            assert_eq!(
                configured_command(&config, insert, ModifiersState::SHIFT),
                None
            );
        }
        let config = Config::parse("[[bindings]]\nkey = 'Ctrl+Shift+V'\ncommand = 'copy'\n[[bindings]]\nkey = 'Shift+Insert'\ncommand = 'open_palette'").unwrap();
        assert_eq!(
            configured_command(&config, v, ctrl_shift),
            Some(Command::Copy)
        );
        assert_eq!(
            configured_command(&config, insert, ModifiersState::SHIFT),
            Some(Command::OpenPalette)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn paste_routes_to_active_pty_and_uses_that_panes_bracketed_mode() {
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};
        use terminal_pty::{PortablePtyBackend, PtySpawnConfig};
        let tracked_worker = || {
            let config = PtySpawnConfig::new("/bin/cat".into(), PtySize::new(24, 80).unwrap());
            let session = super::shell::spawn(&PortablePtyBackend::new(), config, None).unwrap();
            let transport = Arc::new(Mutex::new(SmokeTransport::default()));
            let worker = terminal_pty::PtyWorker::start(SmokeSession {
                session,
                transport: Arc::clone(&transport),
            })
            .unwrap();
            (worker, transport)
        };
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        app.dispatch_command(Command::SplitVertical);
        let second = app.workspace.active_pane();
        let (first_worker, first_transport) = tracked_worker();
        let (second_worker, second_transport) = tracked_worker();
        app.inactive_panes.get_mut(&first).unwrap().pty = Some(first_worker);
        app.pty = Some(second_worker);
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b[?2004h".to_vec(),
        )));
        assert!(app.paste_text("second\u{1b} é\nline\u{85}"));
        app.dispatch_command(Command::PreviousPane);
        assert_eq!(app.active_runtime_pane, first);
        assert!(!app.terminal.input_modes().bracketed_paste());
        assert!(app.paste_text("first\u{7f} 🦀\nline\u{7}"));
        app.dispatch_command(Command::NextPane);
        assert_eq!(app.active_runtime_pane, second);
        assert!(app.terminal.input_modes().bracketed_paste());
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b[?2004l".to_vec(),
        )));
        assert!(app.paste_text("plain\u{0} second\u{9b}"));
        let deadline = Instant::now() + Duration::from_secs(2);
        while first_transport.lock().unwrap().writes_started.is_empty()
            || second_transport.lock().unwrap().writes_started.len() < 2
        {
            assert!(Instant::now() < deadline, "paste did not reach PTY writers");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            first_transport.lock().unwrap().writes_started,
            ["first 🦀\nline".as_bytes()]
        );
        assert_eq!(
            second_transport.lock().unwrap().writes_started,
            [
                "\x1b[200~second é\nline\x1b[201~".as_bytes(),
                b"plain second"
            ]
        );
        app.pty.as_mut().unwrap().shutdown_and_join().unwrap();
        app.inactive_panes
            .get_mut(&first)
            .unwrap()
            .pty
            .as_mut()
            .unwrap()
            .shutdown_and_join()
            .unwrap();
    }

    #[test]
    fn named_backspace_takes_precedence_over_committed_control_text() {
        assert_eq!(
            basic_key_input(Some("\u{17}"), Some(BasicKey::Backspace)),
            Some(vec![basic_backspace_byte_for_platform(cfg!(windows))])
        );
    }

    #[test]
    fn configured_backspace_binding_precedes_unbound_terminal_input() {
        let config =
            Config::parse("[[bindings]]\nkey = 'Ctrl+Shift+Backspace'\ncommand = 'close_pane'")
                .unwrap();
        let backspace = PhysicalKey::Code(KeyCode::Backspace);
        assert_eq!(
            configured_command(
                &config,
                backspace,
                ModifiersState::CONTROL | ModifiersState::SHIFT,
            ),
            Some(Command::ClosePane)
        );
        assert_eq!(
            configured_command(&config, backspace, ModifiersState::empty()),
            None
        );
        assert_eq!(
            terminal_key_input(
                None,
                Some(BasicKey::Backspace),
                backspace,
                ModifiersState::empty(),
            ),
            Some(vec![basic_backspace_byte_for_platform(cfg!(windows))])
        );
    }

    #[test]
    fn configured_ctrl_shift_enter_binding_dispatches_pane_zoom() {
        let mut app = Application {
            config: Config::parse(
                "[[bindings]]\nkey = 'Ctrl+Shift+Enter'\ncommand = 'toggle_pane_zoom'",
            )
            .unwrap(),
            ..Application::default()
        };
        let enter = PhysicalKey::Code(KeyCode::Enter);
        let command = configured_command(
            &app.config,
            enter,
            ModifiersState::CONTROL | ModifiersState::SHIFT,
        )
        .expect("configured Enter chord should resolve");

        app.dispatch_command(command);
        assert!(!app.workspace.active_tab().is_zoomed());

        app.dispatch_command(Command::SplitVertical);
        app.dispatch_command(command);
        assert!(app.workspace.active_tab().is_zoomed());
    }

    #[test]
    fn unbound_enter_keeps_sending_carriage_return_to_the_terminal() {
        let enter = PhysicalKey::Code(KeyCode::Enter);
        assert_eq!(
            configured_command(&Config::default(), enter, ModifiersState::empty()),
            None
        );
        assert_eq!(
            terminal_key_input(None, Some(BasicKey::Enter), enter, ModifiersState::empty(),),
            Some(vec![b'\r'])
        );
    }

    #[test]
    fn page_navigation_bindings_yield_to_alternate_screen_input() {
        let explicit_config = Config::parse(
            "[[bindings]]\nkey = 'PageUp'\ncommand = 'page_up'\n\
             [[bindings]]\nkey = 'PageDown'\ncommand = 'page_down'",
        )
        .unwrap();
        for config in [Config::default(), explicit_config] {
            let mut app = Application {
                config,
                ..Application::default()
            };
            for (named, code, command, expected) in [
                (
                    NamedKey::PageUp,
                    KeyCode::PageUp,
                    Command::PageUp,
                    b"\x1b[5~",
                ),
                (
                    NamedKey::PageDown,
                    KeyCode::PageDown,
                    Command::PageDown,
                    b"\x1b[6~",
                ),
            ] {
                let physical = PhysicalKey::Code(code);
                assert_eq!(app.terminal_command(physical), Some(command));

                app.parser
                    .advance(&mut app.terminal, b"\x1b[?1049h")
                    .unwrap();
                assert_eq!(app.terminal_command(physical), None);
                let key = editing_key_from_event(&Key::Named(named), physical).unwrap();
                assert_eq!(
                    super::terminal_editing_key_input(
                        app.terminal.active_screen(),
                        *app.terminal.input_modes(),
                        key,
                        ModifiersState::empty(),
                    ),
                    expected
                );

                app.parser
                    .advance(&mut app.terminal, b"\x1b[?1049l")
                    .unwrap();
                assert_eq!(app.terminal_command(physical), Some(command));
            }
        }
    }

    #[test]
    fn configured_bindings_replace_defaults_and_require_exact_modifiers() {
        let config =
            Config::parse("[[bindings]]\nkey = 'Alt+PageUp'\naction = 'page_down'").unwrap();
        assert_eq!(
            configured_command(
                &config,
                PhysicalKey::Code(KeyCode::PageUp),
                ModifiersState::ALT
            ),
            Some(Command::PageDown)
        );
        assert_eq!(
            configured_command(
                &config,
                PhysicalKey::Code(KeyCode::PageUp),
                ModifiersState::empty()
            ),
            None
        );
        assert_eq!(
            configured_command(
                &config,
                PhysicalKey::Code(KeyCode::PageUp),
                ModifiersState::ALT | ModifiersState::SHIFT
            ),
            None
        );
    }

    #[test]
    fn editing_bindings_override_defaults_and_selection_uses_shared_state() {
        for (chord, key, modifiers) in [
            ("Ctrl+Delete", KeyCode::Delete, ModifiersState::CONTROL),
            (
                "Ctrl+Backspace",
                KeyCode::Backspace,
                ModifiersState::CONTROL,
            ),
            ("Shift+ArrowLeft", KeyCode::ArrowLeft, ModifiersState::SHIFT),
            (
                "Shift+ArrowRight",
                KeyCode::ArrowRight,
                ModifiersState::SHIFT,
            ),
            (
                "Ctrl+Shift+ArrowLeft",
                KeyCode::ArrowLeft,
                ModifiersState::CONTROL | ModifiersState::SHIFT,
            ),
            (
                "Ctrl+Shift+ArrowRight",
                KeyCode::ArrowRight,
                ModifiersState::CONTROL | ModifiersState::SHIFT,
            ),
        ] {
            let config =
                Config::parse(&format!("[[bindings]]\nkey = '{chord}'\ncommand = 'copy'")).unwrap();
            assert_eq!(
                configured_command(&config, PhysicalKey::Code(key), modifiers),
                Some(Command::Copy)
            );
            assert_eq!(config.bindings.len(), 1);
        }
        let config = Config::parse("[[bindings]]\nkey = 'Ctrl+B'\ncommand = 'copy'").unwrap();
        assert_eq!(
            configured_command(
                &config,
                PhysicalKey::Code(KeyCode::ArrowLeft),
                ModifiersState::SHIFT
            ),
            None
        );
        let mut app = Application::default();
        app.parser.advance(&mut app.terminal, b"foo bar").unwrap();
        app.dispatch_command(Command::SelectWordLeft);
        assert_eq!(app.terminal.selected_text().as_deref(), Some("bar"));
        app.dispatch_command(Command::SelectRight);
        assert_eq!(app.terminal.selected_text().as_deref(), Some("ar"));
        app.terminal.switch_to_alternate_screen();
        app.dispatch_command(Command::SelectLeft);
        assert_eq!(app.terminal.selected_text(), None);
    }

    #[test]
    fn shift_arrow_defaults_select_characters_and_words_on_normal_screen() {
        for (key, modifiers, text, expected) in [
            (KeyCode::ArrowLeft, ModifiersState::SHIFT, "foo bar", "r"),
            (KeyCode::ArrowRight, ModifiersState::SHIFT, "foo bar\r", "f"),
            (
                KeyCode::ArrowLeft,
                ModifiersState::CONTROL | ModifiersState::SHIFT,
                "foo bar",
                "bar",
            ),
            (
                KeyCode::ArrowRight,
                ModifiersState::CONTROL | ModifiersState::SHIFT,
                "foo bar\r",
                "foo",
            ),
        ] {
            let mut app = Application {
                modifiers,
                ..Application::default()
            };
            app.parser
                .advance(&mut app.terminal, text.as_bytes())
                .unwrap();
            let command =
                configured_command(&app.config, PhysicalKey::Code(key), modifiers).unwrap();
            app.dispatch_command(command);
            assert_eq!(app.terminal.selected_text().as_deref(), Some(expected));
        }
    }

    #[test]
    fn application_cursor_mode_keeps_word_selection_local() {
        for (key, text, expected) in [
            (KeyCode::ArrowLeft, "foo bar", "bar"),
            (KeyCode::ArrowRight, "foo bar\r", "foo"),
        ] {
            let mut app = Application {
                modifiers: ModifiersState::CONTROL | ModifiersState::SHIFT,
                ..Application::default()
            };
            app.parser.advance(&mut app.terminal, b"\x1b[?1h").unwrap();
            app.parser
                .advance(&mut app.terminal, text.as_bytes())
                .unwrap();
            let command = app.terminal_command(PhysicalKey::Code(key)).unwrap();
            app.dispatch_command(command);
            assert_eq!(app.terminal.selected_text().as_deref(), Some(expected));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn word_selection_does_not_write_stray_bytes_to_pty() {
        use crate::shell;
        use terminal_pty::{PortablePtyBackend, PtySpawnConfig, PtyWorker};

        let config = PtySpawnConfig::new("/bin/cat".into(), PtySize::new(24, 80).unwrap());
        let session = shell::spawn(&PortablePtyBackend::new(), config, None).unwrap();
        let transport = std::sync::Arc::new(std::sync::Mutex::new(SmokeTransport::default()));
        let worker = PtyWorker::start(SmokeSession {
            session,
            transport: std::sync::Arc::clone(&transport),
        })
        .unwrap();
        let mut app = Application {
            pty: Some(worker),
            modifiers: ModifiersState::CONTROL | ModifiersState::SHIFT,
            ..Application::default()
        };
        app.parser
            .advance(&mut app.terminal, b"\x1b[?1hfoo bar")
            .unwrap();
        for key in [KeyCode::ArrowLeft, KeyCode::ArrowRight] {
            app.dispatch_command(app.terminal_command(PhysicalKey::Code(key)).unwrap());
        }
        app.write_to_pty(b"barrier\n".to_vec());
        let deadline = Instant::now() + Duration::from_secs(2);
        while transport.lock().unwrap().writes_started.is_empty() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(
            transport.lock().unwrap().writes_started,
            [b"barrier\n".to_vec()]
        );
        app.pty.as_mut().unwrap().shutdown_and_join().unwrap();
    }

    #[test]
    fn primary_search_shortcut_works_in_application_cursor_mode() {
        let mut app = Application {
            modifiers: ModifiersState::CONTROL,
            ..Application::default()
        };
        app.parser.advance(&mut app.terminal, b"\x1b[?1h").unwrap();
        assert!(app.is_search_shortcut(PhysicalKey::Code(KeyCode::KeyF)));
        app.parser.advance(&mut app.terminal, b"\x1b[>1u").unwrap();
        assert!(app.is_search_shortcut(PhysicalKey::Code(KeyCode::KeyF)));
        app.terminal.switch_to_alternate_screen();
        assert!(!app.is_search_shortcut(PhysicalKey::Code(KeyCode::KeyF)));
    }

    #[test]
    fn search_matches_follow_active_terminal_reflow() {
        let mut app = Application {
            terminal: TerminalState::new(TerminalDimensions::new(12, 2).unwrap()),
            ..Application::default()
        };
        app.parser
            .advance(&mut app.terminal, b"123456needle")
            .unwrap();
        app.search = Some(Search::default());
        app.handle_search_key(&Key::Character("needle".into()), Some("needle"));
        assert_eq!(
            app.search
                .as_ref()
                .unwrap()
                .selected_match()
                .unwrap()
                .start_column,
            6
        );
        app.resize_active_terminal(TerminalDimensions::new(6, 2).unwrap());
        let search = app.search.as_ref().unwrap();
        assert_eq!(search.count(), 1);
        assert_eq!(search.selected_match().unwrap().start_column, 0);
        assert!(search.viewport_match(&app.terminal).is_some());
    }

    #[test]
    fn shift_arrow_selection_commands_yield_to_application_modes() {
        for request in [
            b"\x1b[?1049h".as_slice(),
            b"\x1b[?1000h",
            b"\x1b[>1u",
            b"\x1b[>4;2m",
        ] {
            for (key, cursor, modifiers, expected) in [
                (
                    KeyCode::ArrowLeft,
                    CursorKey::Left,
                    ModifiersState::SHIFT,
                    b"\x1b[1;2D",
                ),
                (
                    KeyCode::ArrowRight,
                    CursorKey::Right,
                    ModifiersState::SHIFT,
                    b"\x1b[1;2C",
                ),
                (
                    KeyCode::ArrowLeft,
                    CursorKey::Left,
                    ModifiersState::CONTROL | ModifiersState::SHIFT,
                    b"\x1b[1;6D",
                ),
                (
                    KeyCode::ArrowRight,
                    CursorKey::Right,
                    ModifiersState::CONTROL | ModifiersState::SHIFT,
                    b"\x1b[1;6C",
                ),
            ] {
                let mut app = Application {
                    modifiers,
                    ..Application::default()
                };
                app.parser.advance(&mut app.terminal, request).unwrap();
                app.parser.advance(&mut app.terminal, b"foo bar").unwrap();
                assert!(!super::terminal_owns_editing_shortcuts(
                    app.terminal.active_screen(),
                    *app.terminal.input_modes()
                ));
                let command =
                    configured_command(&app.config, PhysicalKey::Code(key), modifiers).unwrap();
                assert_eq!(app.terminal_command(PhysicalKey::Code(key)), None);
                app.dispatch_command(command);
                assert_eq!(app.terminal.selected_text(), None);
                assert_eq!(
                    terminal_cursor_key_input(*app.terminal.input_modes(), cursor, modifiers),
                    expected
                );

                // An explicit command still wins before default selection or input encoding.
                let chord = if modifiers.control_key() {
                    "Ctrl+Shift"
                } else {
                    "Shift"
                };
                let arrow = if key == KeyCode::ArrowLeft {
                    "ArrowLeft"
                } else {
                    "ArrowRight"
                };
                let config = Config::parse(&format!(
                    "[[bindings]]\nkey = '{chord}+{arrow}'\ncommand = 'copy'"
                ))
                .unwrap();
                assert_eq!(
                    configured_command(&config, PhysicalKey::Code(key), modifiers),
                    Some(Command::Copy)
                );
                app.config = config;
                assert_eq!(
                    app.terminal_command(PhysicalKey::Code(key)),
                    Some(Command::Copy)
                );
            }
        }
    }

    #[test]
    fn binding_and_palette_share_the_page_command_dispatcher() {
        let mut app = Application {
            terminal: TerminalState::new(TerminalDimensions::new(2, 2).unwrap()),
            ..Application::default()
        };
        app.terminal.set_cursor_position(1, 0).unwrap();
        app.terminal.index();
        let bound = configured_command(
            &app.config,
            PhysicalKey::Code(KeyCode::PageUp),
            ModifiersState::empty(),
        )
        .unwrap();
        app.dispatch_command(bound);
        assert_eq!(app.terminal.viewport_offset(), 1);

        app.dispatch_command(Command::OpenPalette);
        assert!(app.palette.is_some());
        app.handle_palette_key(&Key::Character("page down".into()), Some("page down"));
        assert_eq!(
            app.palette.as_ref().unwrap().chosen(),
            Some(PaletteAction::Command(Command::PageDown))
        );
        app.handle_palette_key(&Key::Named(NamedKey::Enter), None);
        assert!(app.palette.is_none());
        assert_eq!(app.terminal.viewport_offset(), 0);
    }

    #[test]
    fn palette_renames_tabs_and_custom_titles_survive_tab_switches() {
        let mut app = Application::default();
        app.dispatch_command(Command::OpenPalette);
        app.handle_palette_key(&Key::Character("rename tab".into()), Some("rename tab"));
        assert_eq!(
            app.palette.as_ref().unwrap().chosen(),
            Some(PaletteAction::Command(Command::RenameTab))
        );
        app.handle_palette_key(&Key::Named(NamedKey::Enter), None);
        assert!(app.palette.is_none());
        assert_eq!(app.tab_rename.as_deref(), Some(""));

        app.handle_tab_rename_key(&Key::Character("First".into()), Some("First"));
        app.handle_tab_rename_key(&Key::Named(NamedKey::Enter), None);
        assert_eq!(app.workspace.active_tab().display_title(), "First");

        app.dispatch_command(Command::NewTab);
        app.dispatch_command(Command::RenameTab);
        app.handle_tab_rename_key(&Key::Character("Second".into()), Some("Second"));
        app.handle_tab_rename_key(&Key::Named(NamedKey::Enter), None);
        assert_eq!(app.workspace.active_tab().display_title(), "Second");

        app.dispatch_command(Command::PreviousTab);
        assert_eq!(app.workspace.active_tab().display_title(), "First");
        app.dispatch_command(Command::NextTab);
        assert_eq!(app.workspace.active_tab().display_title(), "Second");
    }

    #[test]
    fn shell_metadata_follows_panes_and_custom_tab_titles_take_precedence() {
        let mut app = Application::default();
        let first = app.workspace.active_pane();
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]2;First shell\x07\x1b]7;file:///first\x07".to_vec(),
        )));
        assert_eq!(app.active_tab_title(), "First shell");
        assert_eq!(app.terminal.working_directory_uri(), Some("file:///first"));

        app.dispatch_command(Command::SplitVertical);
        let second = app.workspace.active_pane();
        assert_ne!(first, second);
        assert_eq!(app.active_tab_title(), "Terminal 1");
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]0;Second shell\x07\x1b]7;file:///second\x07".to_vec(),
        )));
        assert_eq!(app.active_tab_title(), "Second shell");
        assert_eq!(app.terminal.working_directory_uri(), Some("file:///second"));

        app.workspace
            .set_active_tab_custom_title(Some("Renamed".into()));
        assert_eq!(app.active_tab_title(), "Renamed");
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]2;Updated shell\x07".to_vec(),
        )));
        assert_eq!(app.active_tab_title(), "Renamed");
        app.dispatch_command(Command::PreviousPane);
        assert_eq!(app.active_tab_title(), "Renamed");
        assert_eq!(app.terminal.working_directory_uri(), Some("file:///first"));
        app.workspace.set_active_tab_custom_title(None);
        assert_eq!(app.active_tab_title(), "First shell");
        app.dispatch_command(Command::NextPane);
        assert_eq!(app.active_tab_title(), "Updated shell");

        super::handle_background_pty_event(
            first,
            app.inactive_panes.get_mut(&first).unwrap(),
            PtyWorkerEvent::Output(PtyOutput::Bytes(
                b"\x1b]2;Background shell\x07\x1b]7;file:///background\x07".to_vec(),
            )),
        );
        assert_eq!(app.active_tab_title(), "Updated shell");
        app.dispatch_command(Command::PreviousPane);
        assert_eq!(app.active_tab_title(), "Background shell");
        assert_eq!(
            app.terminal.working_directory_uri(),
            Some("file:///background")
        );
        app.dispatch_command(Command::NextPane);

        app.dispatch_command(Command::NewTab);
        assert_eq!(app.active_tab_title(), "Terminal 2");
        app.dispatch_command(Command::PreviousTab);
        assert_eq!(app.active_tab_title(), "Updated shell");
        assert_eq!(app.terminal.working_directory_uri(), Some("file:///second"));
    }

    #[test]
    fn window_title_normalizes_executable_names_and_paths() {
        for (raw, expected) in [
            ("pwsh.exe", "PowerShell"),
            (
                r"C:\Program Files\WindowsApps\PowerShell\pwsh.exe",
                "PowerShell",
            ),
            ("powershell.exe", "PowerShell"),
            (r"C:\Windows\System32\cmd.exe", "cmd"),
            ("nvim.exe", "nvim"),
            (r"/usr/bin/vim.exe", "vim"),
        ] {
            assert_eq!(super::normalize_window_title(raw), expected);
        }
    }

    #[test]
    fn pty_title_updates_window_title_with_normalization_and_rename_precedence() {
        let mut app = Application::default();
        assert_eq!(app.workspace_window_title(), "Terminal");

        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]2;C:\\Program Files\\WindowsApps\\pwsh.exe\x07".to_vec(),
        )));
        assert_eq!(
            app.workspace_window_title(),
            "Terminal — PowerShell (1/1) — Pane 1/1"
        );

        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]2;C:\\Windows\\System32\\WindowsPowerShell\\powershell.exe\x07".to_vec(),
        )));
        assert_eq!(
            app.workspace_window_title(),
            "Terminal — PowerShell (1/1) — Pane 1/1"
        );

        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]2;backend - nvim\x07".to_vec(),
        )));
        assert_eq!(
            app.workspace_window_title(),
            "Terminal — backend - nvim (1/1) — Pane 1/1"
        );

        let renamed = "  full-stack-workstation  ";
        app.workspace
            .set_active_tab_custom_title(Some(renamed.to_owned()));
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]2;C:\\Program Files\\WindowsApps\\pwsh.exe\x07".to_vec(),
        )));
        assert_eq!(
            app.workspace_window_title(),
            format!("Terminal — {renamed} (1/1) — Pane 1/1")
        );
    }

    #[test]
    fn tab_picker_uses_resolved_titles_and_consumes_filter_navigation_and_cancel() {
        let mut app = Application::default();
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]2;Shell title\x07".to_vec(),
        )));
        app.dispatch_command(Command::NewTab);
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]2;Other shell\x07".to_vec(),
        )));
        app.workspace
            .set_active_tab_custom_title(Some("User title".into()));
        app.dispatch_command(Command::NewTab);
        app.dispatch_palette_action(PaletteAction::SwitchTab(1));
        app.dispatch_command(Command::OpenTabPicker);
        let names: Vec<_> = app
            .tab_picker
            .as_ref()
            .unwrap()
            .matches()
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, ["Shell title", "User title", "Terminal 3"]);
        assert_eq!(app.tab_picker_panel().unwrap().selected, 1);
        app.handle_tab_picker_key(&Key::Character("j".into()), Some("j"));
        assert_eq!(app.tab_picker.as_ref().unwrap().selected(), 2);
        app.handle_tab_picker_key(&Key::Character("k".into()), Some("k"));
        assert_eq!(app.tab_picker.as_ref().unwrap().selected(), 1);
        app.handle_tab_picker_key(&Key::Named(NamedKey::ArrowUp), None);
        assert_eq!(app.tab_picker.as_ref().unwrap().selected(), 0);
        app.handle_tab_picker_key(&Key::Named(NamedKey::ArrowDown), None);
        assert_eq!(app.tab_picker.as_ref().unwrap().selected(), 1);
        let before = app.terminal.screen().cell(0, 0).unwrap().character();
        app.handle_tab_picker_key(&Key::Character("User".into()), Some("User"));
        assert_eq!(app.tab_picker.as_ref().unwrap().matches().len(), 1);
        app.handle_tab_picker_key(&Key::Named(NamedKey::ArrowUp), None);
        app.handle_tab_picker_key(&Key::Named(NamedKey::Escape), None);
        assert!(app.tab_picker.is_none());
        assert_eq!(
            app.workspace.tabs()[1].custom_title.as_deref(),
            Some("User title")
        );
        assert_eq!(
            app.terminal.screen().cell(0, 0).unwrap().character(),
            before
        );

        app.dispatch_command(Command::OpenTabPicker);
        app.handle_tab_picker_key(&Key::Character("Shell".into()), Some("Shell"));
        app.handle_tab_picker_key(&Key::Named(NamedKey::Enter), None);
        assert_eq!(app.active_tab_title(), "Shell title");
    }

    #[test]
    fn title_bar_shows_only_active_pane_cwd_with_fallback() {
        let mut app = Application::default();
        assert_eq!(app.title_bar_path(), "Working directory unavailable");
        app.parser
            .advance(
                &mut app.terminal,
                b"\x1b]7;file://hostname/home/me/codes/terminal\x07\x1b]2;user@host: process\x07",
            )
            .unwrap();
        app.workspace
            .set_active_tab_custom_title(Some("My context".into()));
        assert_eq!(app.title_bar_path(), "codes/terminal");
        let original = app.workspace.active_pane();
        let pane = app.workspace.split_active(SplitAxis::Vertical);
        app.inactive_panes.insert(
            pane,
            super::PaneRuntime::new(app.terminal.dimensions(), &app.config.theme),
        );
        app.activate_pane(pane);
        assert_eq!(app.title_bar_path(), "Working directory unavailable");
        app.parser
            .advance(&mut app.terminal, b"\x1b]7;file:///home/dellian\x07")
            .unwrap();
        assert_eq!(app.title_bar_path(), "home/dellian");
        app.activate_pane(original);
        assert_eq!(app.title_bar_path(), "codes/terminal");
    }

    #[test]
    fn title_bar_path_keeps_only_two_decoded_segments() {
        assert_eq!(
            super::short_cwd("file:///home/me/codes/terminal"),
            Some("codes/terminal".into())
        );
        assert_eq!(
            super::short_cwd("file://host/work/backend/src/"),
            Some("backend/src".into())
        );
        assert_eq!(
            super::short_cwd("file:///C:/work/My%20Project/src"),
            Some("My Project/src".into())
        );
        assert_eq!(super::short_cwd("file:///src"), Some("src".into()));
        assert_eq!(super::short_cwd("file:///"), None);
        assert_eq!(super::short_cwd("file:///bad%Q0"), None);
        assert_eq!(super::short_cwd("https://host/path"), None);
    }

    #[test]
    fn tab_picker_formats_cwd_application_and_fallback_without_changing_renames() {
        let mut app = Application::default();
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]7;file:///home/me/backend/src\x07\x1b]2;C:\\Tools\\nvim.exe\x07".to_vec(),
        )));
        app.dispatch_command(Command::NewTab);
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]7;file:///work/frontend/app\x07\x1b]2;C:\\Program%20Files\\pwsh.exe\x07"
                .to_vec(),
        )));
        app.workspace
            .set_active_tab_custom_title(Some("  full-stack-workstation  ".into()));
        app.dispatch_command(Command::NewTab);
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]7;file:///work/my%20project/src\x07".to_vec(),
        )));
        app.dispatch_command(Command::NewTab);
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]2;/usr/bin/nvim\x07".to_vec(),
        )));
        app.dispatch_command(Command::NewTab);
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
            b"\x1b]7;file:///work/frontend/app\x07\x1b]2;C:\\Tools\\pwsh.exe\x07".to_vec(),
        )));
        app.dispatch_command(Command::NewTab);
        app.dispatch_command(Command::OpenTabPicker);
        let names: Vec<_> = app
            .tab_picker
            .as_ref()
            .unwrap()
            .matches()
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "backend/src  nvim",
                "  full-stack-workstation  ",
                "my project/src",
                "nvim",
                "frontend/app  PowerShell",
                "Terminal 6"
            ]
        );
        assert_eq!(
            app.workspace.tabs()[1].custom_title.as_deref(),
            Some("  full-stack-workstation  ")
        );
        assert_eq!(
            super::display_application("C:\\Tools\\pwsh.exe"),
            Some("PowerShell".into())
        );
    }

    #[test]
    fn background_output_marks_tab_and_focus_clears_activity() {
        let mut app = Application::default();
        let first_pane = app.workspace.active_pane();
        let first_tab = app.workspace.active_tab().id;
        app.dispatch_command(Command::NewTab);
        app.record_background_output(first_pane);
        assert!(app.unseen_tab_activity.contains(&first_tab));
        app.dispatch_command(Command::OpenTabPicker);
        assert!(app.tab_picker_panel().unwrap().entries[0].contains("| Terminal 1"));
        app.dispatch_command(Command::PreviousTab);
        assert!(!app.unseen_tab_activity.contains(&first_tab));
        app.record_background_output(first_pane);
        app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(b"active".to_vec())));
        assert!(app.unseen_tab_activity.is_empty());
    }

    #[test]
    fn synchronized_background_control_sequences_do_not_mark_tabs() {
        let mut app = Application::default();
        app.dispatch_command(Command::NewTab);
        let second = app.workspace.active_pane();
        app.dispatch_command(Command::NewTab);
        let third = app.workspace.active_pane();
        app.dispatch_palette_action(PaletteAction::SwitchTab(0));

        let update = |app: &mut Application, pane, output: &[u8]| {
            let runtime = app.inactive_panes.get_mut(&pane).unwrap();
            let bytes = [b"\x1b[?2026h".as_slice(), output].concat();
            assert!(!super::handle_background_pty_event(
                pane,
                runtime,
                PtyWorkerEvent::Output(PtyOutput::Bytes(bytes)),
            ));
        };
        update(&mut app, second, b"\x1b[5n\x1b[?2004h\x1b[0m");
        update(&mut app, third, b"\x1b]2;SSH\x07\x1b[6n");
        let deadline = app
            .inactive_panes
            .values()
            .filter_map(|runtime| runtime.parser.synchronized_update_deadline())
            .max()
            .unwrap();
        assert!(!app.expire_synchronized_updates(deadline, false));
        app.dispatch_command(Command::OpenTabPicker);
        assert_eq!(app.tab_picker_panel().unwrap().accent_columns, [None; 3]);
        assert_eq!(app.tick_tab_activity(deadline), None);

        update(&mut app, third, b"\x1b[0mremote output");
        let deadline = app.synchronized_update_deadline().unwrap();
        assert!(!app.expire_synchronized_updates(deadline, false));
        assert_eq!(
            app.tab_picker_panel().unwrap().accent_columns,
            [None, None, Some(0)]
        );
        app.dispatch_palette_action(PaletteAction::SwitchTab(2));
        assert!(app.unseen_tab_activity.is_empty());
    }

    #[test]
    fn activity_animation_runs_only_while_picker_is_open() {
        let mut app = Application::default();
        let first_pane = app.workspace.active_pane();
        app.dispatch_command(Command::NewTab);
        app.frame.begin_redraw();
        let requests_before_output = app.frame.requests_armed;
        app.record_background_output(first_pane);
        assert_eq!(app.frame.requests_armed, requests_before_output);
        let now = Instant::now();
        assert_eq!(app.tick_tab_activity(now), None);
        assert_eq!(app.activity_frame, 0);
        app.dispatch_command(Command::OpenTabPicker);
        let deadline = app.tick_tab_activity(now).unwrap();
        assert_eq!(deadline, now + Duration::from_millis(300));
        assert_eq!(
            app.tick_tab_activity(deadline).unwrap(),
            deadline + Duration::from_millis(300)
        );
        assert_eq!(app.activity_frame, 1);
        assert!(app.tab_picker_panel().unwrap().entries[0].contains("/ Terminal 1"));
        app.handle_tab_picker_key(&Key::Named(NamedKey::Escape), None);
        assert_eq!(
            app.tick_tab_activity(deadline + Duration::from_secs(1)),
            None
        );
        assert_eq!(app.activity_frame, 1);
        assert!(app.activity_deadline.is_none());
    }

    #[test]
    fn tab_picker_reload_preserves_state_and_cleans_up_modal_input() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "terminal-picker-{}-{nonce}.toml",
            std::process::id()
        ));
        let mut app = Application {
            config_path: path.clone(),
            workspace_loaded: true,
            ..Application::default()
        };
        app.dispatch_command(Command::NewTab);
        let active = app.workspace.active_pane();
        app.selection_dragging = true;
        app.selection_edge = Some(super::SelectionEdge::new(1, 0, 0, 12.0, Instant::now()));
        app.scrollbar_drag = Some(1.0);
        app.scrollbar_click_held = true;
        app.target_click_held = true;
        app.pressed_mouse_button = Some(terminal_core::MouseButton::Left);
        app.dispatch_command(Command::OpenTabPicker);
        assert!(!app.selection_dragging);
        assert!(app.selection_edge.is_none());
        assert!(app.scrollbar_drag.is_none());
        assert!(!app.scrollbar_click_held);
        assert!(!app.target_click_held);
        assert!(app.pressed_mouse_button.is_none());
        app.handle_tab_picker_key(&Key::Character("Terminal".into()), Some("Terminal"));
        app.handle_tab_picker_key(&Key::Named(NamedKey::ArrowDown), None);
        let chosen = app.tab_picker.as_ref().unwrap().chosen();
        for (background, opacity, blur) in [("#f0f4f8", 0.5, true), ("#15191f", 0.85, false)] {
            fs::write(&path, format!("[theme]\nbackground = '{background}'\n[window]\nopacity = {opacity}\nblur = {blur}")).unwrap();
            app.reload_config();
            let panel = app.tab_picker_panel().unwrap();
            assert_eq!(panel.query, "Terminal");
            assert_eq!(panel.selected, 1);
            assert_eq!(app.tab_picker.as_ref().unwrap().chosen(), chosen);
            assert_eq!(app.config.window.opacity, opacity);
            assert_eq!(app.config.window.blur, blur);
            assert_eq!(app.workspace.active_pane(), active);
        }
        fs::write(&path, "[theme]\nbackground = 'invalid'").unwrap();
        app.reload_config();
        assert_eq!(app.config.theme.background, Rgb(21, 25, 31));
        assert_eq!(app.tab_picker_panel().unwrap().selected, 1);
        app.handle_tab_picker_key(&Key::Named(NamedKey::Escape), None);
        assert!(!app.panel_open());
        assert_eq!(app.workspace.active_pane(), active);
        app.dispatch_command(Command::OpenTabPicker);
        app.handle_tab_picker_key(&Key::Character("no-such-tab".into()), Some("no-such-tab"));
        assert!(app.tab_picker_panel().unwrap().entries.is_empty());
        app.handle_tab_picker_key(&Key::Named(NamedKey::Enter), None);
        assert!(!app.panel_open());
        assert_eq!(app.workspace.active_pane(), active);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn palette_consumes_input_and_escape_closes_it() {
        let mut app = Application::default();
        app.dispatch_command(Command::OpenPalette);
        app.handle_palette_key(&Key::Character("paste".into()), Some("paste"));
        assert_eq!(
            app.palette.as_ref().unwrap().chosen(),
            Some(PaletteAction::Command(Command::Paste))
        );
        let panel = app.palette_panel().unwrap();
        assert_eq!(panel.query, "paste");
        assert_eq!(panel.entries[panel.selected], "Paste");
        app.handle_palette_key(&Key::Named(NamedKey::Escape), None);
        assert!(app.palette.is_none());
    }

    #[test]
    fn palette_reload_preserves_query_selection_and_focus() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "terminal-palette-{}-{nonce}.toml",
            std::process::id()
        ));
        let mut app = Application {
            config_path: path.clone(),
            ..Application::default()
        };
        let active = app.workspace.active_pane();
        app.selection_dragging = true;
        app.scrollbar_drag = Some(1.0);
        app.target_click_held = true;
        app.pressed_mouse_button = Some(terminal_core::MouseButton::Left);
        app.dispatch_command(Command::OpenPalette);
        assert!(!app.selection_dragging);
        assert!(app.scrollbar_drag.is_none());
        assert!(!app.target_click_held);
        assert!(app.pressed_mouse_button.is_none());
        app.handle_palette_key(&Key::Character("page".into()), Some("page"));
        app.handle_palette_key(&Key::Named(NamedKey::ArrowDown), None);
        let chosen = app.palette.as_ref().unwrap().chosen();
        fs::write(&path, "[theme]\nbackground = '#f0f4f8'\nforeground = '#182028'\n[window]\nopacity = 0.5\nblur = true").unwrap();
        app.reload_config();
        let panel = app.palette_panel().unwrap();
        assert_eq!(panel.query, "page");
        assert_eq!(panel.selected, 1);
        assert_eq!(app.palette.as_ref().unwrap().chosen(), chosen);
        assert_eq!(app.config.window.opacity, 0.5);
        fs::write(&path, "[theme]\nbackground = 'invalid'").unwrap();
        app.reload_config();
        assert_eq!(app.config.theme.background, Rgb(240, 244, 248));
        assert_eq!(app.workspace.active_pane(), active);
        app.handle_palette_key(&Key::Named(NamedKey::Escape), None);
        assert!(app.palette_panel().is_none());
        assert_eq!(app.workspace.active_pane(), active);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn search_keys_edit_navigate_and_close_without_terminal_input() {
        let mut app = Application {
            terminal: TerminalState::new(TerminalDimensions::new(12, 2).unwrap()),
            ..Application::default()
        };
        for line in ["find", "other", "find"] {
            for character in line.chars() {
                app.terminal.print_character(character).unwrap();
            }
            app.terminal.carriage_return();
            app.terminal.index();
        }
        app.search = Some(Search::default());
        app.handle_search_key(&Key::Character("find".into()), Some("find"));
        assert_eq!(app.search.as_ref().unwrap().count(), 2);
        let first = app.search.as_ref().unwrap().position();
        app.modifiers = ModifiersState::SHIFT;
        app.handle_search_key(&Key::Named(NamedKey::Enter), None);
        assert_ne!(app.search.as_ref().unwrap().position(), first);
        app.modifiers = ModifiersState::empty();
        app.handle_search_key(&Key::Named(NamedKey::Enter), None);
        assert_eq!(app.search.as_ref().unwrap().position(), first);
        app.handle_search_key(&Key::Named(NamedKey::Backspace), None);
        assert_eq!(app.search.as_ref().unwrap().query(), "fin");
        let overlay = app.search_overlay().unwrap();
        assert!(overlay.lines[0].text.contains("[2/2]"));
        assert!(!overlay.search_matches.is_empty());
        app.handle_search_key(&Key::Named(NamedKey::Escape), None);
        assert!(app.search.is_none());
        assert_eq!(app.terminal.screen().cell(0, 0).unwrap().character(), 'f');
    }

    #[test]
    fn reload_keeps_last_valid_config_and_restores_defaults_when_removed() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "terminal-config-{}-{nonce}.toml",
            std::process::id()
        ));
        let mut app = Application {
            config_path: path.clone(),
            ..Application::default()
        };
        fs::write(
            &path,
            "[font]\nbold_intensity = 0.75\n[window]\nopacity = 0.85\ntransparent_background_colors = false\nblur = true\n[theme]\npreset = 'solarized_dark'\nbackground = '#123456'\n[cursor]\nshape = 'underline'\nblinking = true\n[[bindings]]\nkey = 'Ctrl+Alt+X'\ncommand = 'copy'",
        )
        .unwrap();
        app.reload_config();
        let valid_config = app.config.clone();
        assert_eq!(app.config.theme.background, Rgb(0x12, 0x34, 0x56));
        assert!(!app.config.window.transparent_background_colors);
        assert_eq!(app.config.theme.preset, Some(ThemePreset::SolarizedDark));
        assert_eq!(app.config.font.bold_intensity, 0.75);
        assert_eq!(
            app.config.cursor.shape,
            terminal_config::CursorShape::Underline
        );
        assert!(app.config.cursor.blinking);
        assert_eq!(app.config.bindings.len(), 1);
        fs::write(&path, "[font]\nbold_intensity = nan").unwrap();
        app.reload_config();
        assert_eq!(app.config, valid_config);
        assert_eq!(app.config.font.bold_intensity, 0.75);

        assert_eq!(app.config.window.opacity, 0.85);
        assert!(app.config.window.blur);
        fs::write(&path, "[window]\nopacity = nan").unwrap();
        app.reload_config();
        assert_eq!(app.config, valid_config);
        assert_eq!(app.config.window.opacity, 0.85);
        assert!(app.config.window.blur);
        fs::write(&path, "[window]\nopacity = 0.0\nblur = 'true'").unwrap();
        app.reload_config();
        assert_eq!(app.config, valid_config);
        assert_eq!(app.config.window.opacity, 0.85);
        assert!(app.config.window.blur);
        fs::write(&path, "[theme]\nbackground = 'invalid'").unwrap();
        app.reload_config();
        assert_eq!(app.config, valid_config);
        assert_eq!(app.config.theme.background, Rgb(0x12, 0x34, 0x56));

        fs::write(&path, "[window]\nopacity = 0.5\nblur = false").unwrap();
        app.reload_config();
        assert_eq!(app.config.window.opacity, 0.5);
        assert!(app.config.window.transparent_background_colors);
        assert!(!app.config.window.blur);
        fs::write(&path, "[window]\nblur = true").unwrap();
        app.reload_config();
        app.reload_config();
        assert_eq!(app.config.window.opacity, 1.0);
        assert!(app.config.window.blur);
        fs::write(&path, "[theme]\npreset = 'neon_light'").unwrap();
        app.reload_config();
        assert_eq!(app.config.theme.preset, Some(ThemePreset::NeonLight));
        assert_eq!(app.config.theme.background, Rgb(8, 6, 18));

        fs::remove_file(path).unwrap();
        app.reload_config();
        assert_eq!(app.config, Config::default());
    }

    #[test]
    fn arrow_keys_map_to_core_cursor_keys() {
        assert_eq!(
            cursor_key_from_logical_key(&Key::Named(NamedKey::ArrowUp)),
            Some(CursorKey::Up)
        );
        assert_eq!(
            cursor_key_from_logical_key(&Key::Named(NamedKey::ArrowDown)),
            Some(CursorKey::Down)
        );
        assert_eq!(
            cursor_key_from_logical_key(&Key::Named(NamedKey::ArrowRight)),
            Some(CursorKey::Right)
        );
        assert_eq!(
            cursor_key_from_logical_key(&Key::Named(NamedKey::ArrowLeft)),
            Some(CursorKey::Left)
        );
    }

    #[test]
    fn control_left_and_right_encode_for_pty_after_command_dispatch() {
        let (mut parser, mut terminal) = (
            TerminalParser::new(),
            TerminalState::new(TerminalDimensions::new(80, 24).unwrap()),
        );
        for application_mode in [false, true] {
            if application_mode {
                parser.advance(&mut terminal, b"\x1b[?1h").unwrap();
            }
            let modes = *terminal.input_modes();
            let plain_left = if application_mode {
                b"\x1bOD"
            } else {
                b"\x1b[D"
            };
            let plain_right = if application_mode {
                b"\x1bOC"
            } else {
                b"\x1b[C"
            };
            assert_eq!(
                terminal_cursor_key_input(modes, CursorKey::Left, ModifiersState::empty()),
                plain_left
            );
            assert_eq!(
                terminal_cursor_key_input(modes, CursorKey::Right, ModifiersState::empty()),
                plain_right
            );
            assert_eq!(
                terminal_cursor_key_input(modes, CursorKey::Left, ModifiersState::CONTROL),
                b"\x1b[1;5D"
            );
            assert_eq!(
                terminal_cursor_key_input(modes, CursorKey::Right, ModifiersState::CONTROL),
                b"\x1b[1;5C"
            );
            assert_eq!(
                terminal_cursor_key_input(
                    modes,
                    CursorKey::Left,
                    ModifiersState::CONTROL | ModifiersState::SHIFT
                ),
                b"\x1b[1;6D"
            );
        }

        let defaults = Config::default();
        assert_eq!(
            configured_command(
                &defaults,
                PhysicalKey::Code(KeyCode::ArrowRight),
                ModifiersState::CONTROL | ModifiersState::SHIFT
            ),
            Some(Command::SelectWordRight)
        );
        assert_eq!(
            configured_command(
                &defaults,
                PhysicalKey::Code(KeyCode::ArrowLeft),
                ModifiersState::CONTROL | ModifiersState::SHIFT
            ),
            Some(Command::SelectWordLeft)
        );
        for key in [KeyCode::ArrowLeft, KeyCode::ArrowRight] {
            assert_eq!(
                configured_command(&defaults, PhysicalKey::Code(key), ModifiersState::CONTROL),
                None
            );
        }
        for (key, command) in [
            (KeyCode::KeyH, Command::FocusPaneLeft),
            (KeyCode::KeyL, Command::FocusPaneRight),
            (KeyCode::KeyK, Command::FocusPaneUp),
            (KeyCode::KeyJ, Command::FocusPaneDown),
        ] {
            assert_eq!(
                configured_command(
                    &defaults,
                    PhysicalKey::Code(key),
                    ModifiersState::CONTROL | ModifiersState::SHIFT
                ),
                Some(command)
            );
        }
        let custom =
            Config::parse("[[bindings]]\nkey = 'Ctrl+ArrowLeft'\naction = 'copy'").unwrap();
        assert_eq!(
            configured_command(
                &custom,
                PhysicalKey::Code(KeyCode::ArrowLeft),
                ModifiersState::CONTROL
            ),
            Some(Command::Copy)
        );
    }

    #[test]
    fn pointer_position_maps_only_inside_terminal_cells() {
        let dimensions = TerminalDimensions::new(2, 2).unwrap();
        let metrics = CellMetrics::from_physical(10, 20, 12.0);
        assert_eq!(
            terminal_cell_at(PhysicalPosition::new(19.0, 39.0), metrics, dimensions),
            Some((1, 1))
        );
        assert_eq!(
            terminal_cell_at(PhysicalPosition::new(20.0, 10.0), metrics, dimensions),
            None
        );
        assert_eq!(
            terminal_cell_at(PhysicalPosition::new(-1.0, 10.0), metrics, dimensions),
            None
        );
    }

    #[test]
    fn target_hit_testing_uses_the_scrolled_viewport_and_cell_metrics() {
        let mut terminal = TerminalState::new(TerminalDimensions::new(2, 2).unwrap());
        let mut parser = TerminalParser::new();
        parser
            .advance(
                &mut terminal,
                b"\x1b]8;;https://example.org\x07A\x1b]8;;\x07\r\n\r\n",
            )
            .unwrap();
        let metrics = CellMetrics::from_physical(10, 20, 12.0);
        assert_eq!(
            target_at_pointer(&terminal, PhysicalPosition::new(5.0, 5.0), metrics),
            None
        );
        terminal.page_up();
        assert_eq!(
            target_at_pointer(&terminal, PhysicalPosition::new(5.0, 5.0), metrics),
            Some("https://example.org")
        );
        assert_eq!(
            target_at_pointer(&terminal, PhysicalPosition::new(15.0, 5.0), metrics),
            None
        );
        assert_eq!(
            target_at_pointer(&terminal, PhysicalPosition::new(25.0, 5.0), metrics),
            None
        );
    }

    #[test]
    fn wheel_deltas_accumulate_pixel_motion_and_preserve_direction() {
        let mut remainder = 0.0;
        assert_eq!(
            wheel_scroll_rows(MouseScrollDelta::LineDelta(0.0, 1.0), 20, &mut remainder),
            3
        );
        assert_eq!(
            wheel_scroll_rows(
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 8.0)),
                20,
                &mut remainder
            ),
            0
        );
        assert_eq!(
            wheel_scroll_rows(
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 14.0)),
                20,
                &mut remainder
            ),
            1
        );
        assert!((remainder - 0.1).abs() < 1e-10);
        assert_eq!(
            wheel_scroll_rows(MouseScrollDelta::LineDelta(0.0, -1.0), 20, &mut remainder),
            -2
        );
        assert_eq!(
            wheel_scroll_rows(
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, f64::NAN)),
                20,
                &mut remainder
            ),
            0
        );
    }

    #[test]
    fn wheel_scrolls_primary_history_but_not_alternate_screen() {
        let mut terminal = TerminalState::new(TerminalDimensions::new(2, 2).unwrap());
        terminal.set_cursor_position(1, 0).unwrap();
        terminal.index();
        terminal.index();
        let mut remainder = 0.5;

        assert!(scroll_terminal_for_wheel(
            &mut terminal,
            MouseScrollDelta::LineDelta(0.0, 1.0),
            20,
            &mut remainder,
        ));
        assert_eq!(terminal.viewport_offset(), 2);
        assert!(!scroll_terminal_for_wheel(
            &mut terminal,
            MouseScrollDelta::LineDelta(0.0, 1.0),
            20,
            &mut remainder,
        ));

        terminal.switch_to_alternate_screen();
        assert!(!scroll_terminal_for_wheel(
            &mut terminal,
            MouseScrollDelta::LineDelta(0.0, -1.0),
            20,
            &mut remainder,
        ));
        assert_eq!(remainder, 0.0);
        terminal.switch_to_primary_screen();
        assert_eq!(terminal.viewport_offset(), 2);

        assert!(scroll_terminal_for_wheel(
            &mut terminal,
            MouseScrollDelta::LineDelta(0.0, -1.0),
            20,
            &mut remainder,
        ));
        assert_eq!(terminal.viewport_offset(), 0);
    }

    #[test]
    fn alternate_scroll_emits_cursor_keys_and_defers_to_mouse_reporting() {
        let mut terminal = TerminalState::new(TerminalDimensions::new(4, 2).unwrap());
        terminal.switch_to_alternate_screen();
        let mut remainder = 0.0;
        assert!(
            alternate_scroll_wheel_input(
                &terminal,
                MouseScrollDelta::LineDelta(0.0, 1.0),
                20,
                &mut remainder,
            )
            .is_none()
        );

        terminal.set_alternate_scroll(true);
        assert_eq!(
            alternate_scroll_wheel_input(
                &terminal,
                MouseScrollDelta::LineDelta(0.0, 1.0),
                20,
                &mut remainder,
            )
            .unwrap(),
            b"\x1b[A\x1b[A\x1b[A"
        );
        assert_eq!(
            alternate_scroll_wheel_input(
                &terminal,
                MouseScrollDelta::LineDelta(0.0, -1.0),
                20,
                &mut remainder,
            )
            .unwrap(),
            b"\x1b[B\x1b[B\x1b[B"
        );
        assert_eq!(
            alternate_scroll_wheel_input(
                &terminal,
                MouseScrollDelta::LineDelta(0.0, 1000.0),
                20,
                &mut remainder,
            )
            .unwrap(),
            b"\x1b[A".repeat(100),
        );

        terminal.set_mouse_press_tracking(true);
        assert!(
            alternate_scroll_wheel_input(
                &terminal,
                MouseScrollDelta::LineDelta(0.0, 1.0),
                20,
                &mut remainder,
            )
            .is_none()
        );
    }

    fn terminal_with_history_selection() -> TerminalState {
        let mut terminal = TerminalState::new(TerminalDimensions::new(3, 2).unwrap());
        for (index, word) in ["one", "two", "tri", "for"].into_iter().enumerate() {
            terminal.set_cursor_position(1, 0).unwrap();
            if index > 0 {
                terminal.index();
            }
            for character in word.chars() {
                terminal.print_character(character).unwrap();
            }
        }
        assert!(terminal.scroll_viewport_rows(1));
        assert!(terminal.begin_selection(0, 0));
        assert!(terminal.extend_selection(1, 2));
        assert_eq!(terminal.selected_text().as_deref(), Some("two\ntri"));
        terminal
    }

    #[test]
    fn wheel_scroll_preserves_selected_history_coordinates() {
        let mut terminal = terminal_with_history_selection();
        let mut remainder = 0.0;
        assert!(scroll_terminal_for_wheel(
            &mut terminal,
            MouseScrollDelta::LineDelta(0.0, 1.0),
            20,
            &mut remainder,
        ));
        assert_eq!(terminal.viewport_offset(), 3);
        assert_eq!(terminal.selected_text().as_deref(), Some("two\ntri"));
        assert!(scroll_terminal_for_wheel(
            &mut terminal,
            MouseScrollDelta::LineDelta(0.0, -1.0),
            20,
            &mut remainder,
        ));
        assert_eq!(terminal.viewport_offset(), 0);
        assert_eq!(terminal.selected_text().as_deref(), Some("two\ntri"));
        assert!(terminal.is_selected(0, 0));
    }

    #[test]
    fn scrollbar_thumb_drag_preserves_selection() {
        let mut app = Application {
            terminal: terminal_with_history_selection(),
            ..Application::default()
        };
        let geometry = ScrollbarGeometry::new(
            ScrollbarRenderData {
                history_rows: app.terminal.scrollback_len(),
                visible_rows: app.terminal.dimensions().rows(),
                viewport_offset: app.terminal.viewport_offset(),
            },
            SurfaceSize::new(100, 40).unwrap(),
            20.0,
        )
        .unwrap();
        app.scroll_to_offset(geometry.offset_for_drag(-100.0, 4.0));
        assert_eq!(app.terminal.viewport_offset(), 3);
        assert_eq!(app.terminal.selected_text().as_deref(), Some("two\ntri"));
        app.scroll_to_offset(geometry.offset_for_drag(1000.0, 4.0));
        assert_eq!(app.terminal.viewport_offset(), 0);
        assert_eq!(app.terminal.selected_text().as_deref(), Some("two\ntri"));
    }

    #[test]
    fn scrollbar_track_click_preserves_selection() {
        let mut app = Application {
            terminal: terminal_with_history_selection(),
            ..Application::default()
        };
        app.page_scrollbar(ScrollbarHit::TrackAbove);
        assert_eq!(app.terminal.viewport_offset(), 3);
        assert_eq!(app.terminal.selected_text().as_deref(), Some("two\ntri"));
        app.page_scrollbar(ScrollbarHit::TrackBelow);
        assert_eq!(app.terminal.viewport_offset(), 1);
        assert_eq!(app.terminal.selected_text().as_deref(), Some("two\ntri"));
        assert!(app.terminal.is_selected(0, 0));
    }

    #[test]
    fn basic_backspace_policy_uses_del_for_windows_conpty_and_elsewhere() {
        assert_eq!(basic_backspace_byte_for_platform(true), 0x7f);
        assert_eq!(basic_backspace_byte_for_platform(false), 0x7f);
    }

    #[test]
    fn multiple_resize_events_coalesce_to_the_latest_authoritative_size() {
        let mut pending = PendingResize::default();

        pending.record(PhysicalSize::new(800, 600), false);
        pending.record(PhysicalSize::new(801, 600), false);
        pending.record(PhysicalSize::new(802, 601), false);

        assert_eq!(
            pending.take(),
            Some(super::ResizeBatch {
                size: PhysicalSize::new(802, 601),
                recovery_required: false,
                resized_events: 3,
            })
        );
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn coalesced_resize_preserves_latest_terminal_and_pty_dimensions() {
        let mut pending = PendingResize::default();
        let metrics = CellMetrics::from_physical(10, 20, 16.0);

        pending.record(PhysicalSize::new(800, 600), false);
        pending.record(PhysicalSize::new(1_203, 619), false);

        let batch = pending.take().expect("latest resize is retained");
        let dimensions = terminal_dimensions_for_viewport(batch.size, metrics)
            .expect("nonzero viewport and metrics produce terminal dimensions");

        assert_eq!(batch.resized_events, 2);
        assert_eq!(batch.size, PhysicalSize::new(1_203, 619));
        assert_eq!(dimensions.columns(), 120);
        assert_eq!(dimensions.rows(), 30);
        assert_eq!(pty_size_for_terminal(dimensions).columns(), 120);
        assert_eq!(pty_size_for_terminal(dimensions).rows(), 30);
    }

    #[test]
    fn one_resize_event_is_applied_without_coalescing_away_its_size() {
        let mut pending = PendingResize::default();
        let size = PhysicalSize::new(801, 601);

        pending.record(size, false);

        assert_eq!(
            pending.take(),
            Some(super::ResizeBatch {
                size,
                recovery_required: false,
                resized_events: 1,
            })
        );
    }

    #[test]
    fn restore_recovery_survives_coalescing_to_a_later_nonzero_size() {
        let mut restore = SurfaceRestore::default();
        let mut pending = PendingResize::default();

        restore.defer();
        pending.record(PhysicalSize::new(0, 0), false);
        let restored = PhysicalSize::new(800, 600);
        pending.record(restored, restore.take_if_drawable(restored));
        pending.record(PhysicalSize::new(810, 610), false);

        assert_eq!(
            pending.take(),
            Some(super::ResizeBatch {
                size: PhysicalSize::new(810, 610),
                recovery_required: true,
                resized_events: 3,
            })
        );
    }

    #[test]
    fn windows_shell_selection_prefers_pwsh_then_windows_powershell_then_cmd() {
        let pwsh = PathBuf::from("pwsh.exe");
        let powershell = PathBuf::from("powershell.exe");
        let comspec = PathBuf::from("cmd-from-comspec.exe");

        assert_eq!(
            select_windows_shell(
                Some(pwsh.clone()),
                Some(powershell.clone()),
                Some(comspec.clone())
            ),
            (pwsh, WindowsShellSource::PowerShellCore)
        );
        assert_eq!(
            select_windows_shell(None, Some(powershell.clone()), Some(comspec.clone())),
            (powershell, WindowsShellSource::WindowsPowerShell)
        );
        assert_eq!(
            select_windows_shell(None, None, Some(comspec.clone())),
            (comspec, WindowsShellSource::ComSpec)
        );
        assert_eq!(
            select_windows_shell(None, None, None),
            (PathBuf::from("cmd.exe"), WindowsShellSource::Cmd)
        );
    }

    #[test]
    fn powershell_local_shell_injects_prompt_hook_without_disabling_profiles() {
        let size = PtySize::new(24, 80).unwrap();
        for source in [
            WindowsShellSource::PowerShellCore,
            WindowsShellSource::WindowsPowerShell,
        ] {
            let config =
                windows_local_shell_spawn_config(PathBuf::from("powershell.exe"), source, size);
            assert_eq!(config.arguments()[0], "-NoExit");
            assert_eq!(config.arguments()[1], "-Command");
            assert!(
                config.arguments()[2]
                    .to_string_lossy()
                    .contains("function global:prompt")
            );
            assert!(!config.arguments().iter().any(|arg| arg == "-NoProfile"));
        }
        for source in [WindowsShellSource::ComSpec, WindowsShellSource::Cmd] {
            assert!(
                windows_local_shell_spawn_config(PathBuf::from("cmd.exe"), source, size)
                    .arguments()
                    .is_empty()
            );
        }
        let direct = spawn_config_for_session(
            size,
            None,
            SessionDefinition::Command {
                program: PathBuf::from("powershell.exe"),
                args: vec!["-File".into(), "task.ps1".into()],
            },
            None,
        );
        assert_eq!(
            direct.arguments(),
            &[OsString::from("-File"), OsString::from("task.ps1")]
        );
    }

    #[test]
    fn compositor_redraw_clears_damage_even_without_an_app_queued_request() {
        let mut frame = FrameState::default();

        frame.begin_redraw();
        assert!(!frame.dirty);
        assert!(!frame.redraw_requested);
        assert!(frame.invalidate());
    }

    #[test]
    fn scale_factor_transitions_coalesce_one_physical_size_sync() {
        let mut sync = PhysicalSizeSync::default();

        sync.schedule();
        sync.schedule();
        assert!(sync.take());
        assert!(!sync.take());
    }

    #[test]
    fn restore_rearms_one_redraw_after_a_zero_sized_surface() {
        let mut frame = FrameState::default();
        let mut restore = SurfaceRestore::default();
        let mut recovery = RecoveryRedraw::default();

        assert!(frame.invalidate());
        restore.defer();
        assert!(!restore.take_if_drawable(PhysicalSize::new(0, 0)));
        assert!(restore.take_if_drawable(PhysicalSize::new(800, 600)));

        recovery.begin();
        frame.rearm();
        assert!(frame.invalidate());
        assert!(!frame.invalidate());
        assert!(!restore.take_if_drawable(PhysicalSize::new(800, 600)));

        frame.begin_redraw();
        assert!(recovery.presented());
        assert!(frame.invalidate());
        frame.begin_redraw();
        assert!(!recovery.presented());
        assert_eq!(recovery, RecoveryRedraw::Idle);
    }

    #[test]
    fn restore_waits_for_a_nonzero_size_when_an_expose_arrives_early() {
        let mut restore = SurfaceRestore::default();

        restore.defer();
        assert!(!restore.take_if_drawable(PhysicalSize::new(0, 400)));
        assert!(restore.take_if_drawable(PhysicalSize::new(640, 400)));
    }

    #[test]
    fn ordinary_resize_changes_grid_not_logical_font_metrics() {
        let metrics = CellMetrics::from_physical(10, 20, 16.0);
        let initial =
            terminal_dimensions_for_viewport(PhysicalSize::new(800, 600), metrics).unwrap();
        let wider =
            terminal_dimensions_for_viewport(PhysicalSize::new(1200, 600), metrics).unwrap();

        assert_eq!((initial.columns(), initial.rows()), (80, 30));
        assert_eq!((wider.columns(), wider.rows()), (120, 30));
        assert_eq!(metrics.pixels_per_em(), 16.0);
    }

    #[test]
    fn dpi_metrics_recalculate_the_grid_and_zero_size_defers_it() {
        let one_x = CellMetrics::from_physical(10, 20, 16.0);
        let two_x = CellMetrics::from_physical(20, 40, 32.0);

        assert_eq!(
            terminal_dimensions_for_viewport(PhysicalSize::new(800, 600), one_x)
                .map(|dimensions| (dimensions.columns(), dimensions.rows())),
            Some((80, 30))
        );
        assert_eq!(
            terminal_dimensions_for_viewport(PhysicalSize::new(800, 600), two_x)
                .map(|dimensions| (dimensions.columns(), dimensions.rows())),
            Some((40, 15))
        );
        assert_eq!(
            terminal_dimensions_for_viewport(PhysicalSize::new(0, 600), one_x),
            None
        );
    }

    #[test]
    fn suspension_preserves_damage_but_allows_resume_to_request_a_new_redraw() {
        let mut frame = FrameState::default();

        assert!(frame.invalidate());
        frame.suspend();
        assert!(frame.invalidate());
        frame.begin_redraw();
        assert!(!frame.dirty);
    }

    #[test]
    fn ordinary_dirty_frame_does_not_request_a_recovery_follow_up() {
        let mut frame = FrameState::default();
        let mut recovery = RecoveryRedraw::default();

        assert!(frame.invalidate());
        frame.begin_redraw();
        assert!(!recovery.presented());
        assert!(!frame.redraw_requested);
        assert_eq!(recovery, RecoveryRedraw::Idle);
    }

    #[test]
    fn repeated_idle_iterations_do_not_queue_redraws() {
        let frame = FrameState::default();
        let mut sync = PhysicalSizeSync::default();
        let mut restore = SurfaceRestore::default();
        let recovery = RecoveryRedraw::default();

        for _ in 0..2 {
            assert!(!sync.take());
            assert!(!restore.take_if_drawable(PhysicalSize::new(800, 600)));
        }
        assert!(!frame.dirty);
        assert!(!frame.redraw_requested);
        assert_eq!(recovery, RecoveryRedraw::Idle);
    }

    #[test]
    fn multiple_resize_events_during_recovery_coalesce_to_one_follow_up() {
        let mut frame = FrameState::default();
        let mut recovery = RecoveryRedraw::default();

        recovery.begin();
        frame.rearm();
        assert!(frame.invalidate());
        // Subsequent non-recovery resizes may invalidate changed content, but
        // the already queued redraw stays singular.
        assert!(!frame.invalidate());
        recovery.begin();

        frame.begin_redraw();
        assert!(recovery.presented());
        assert!(frame.invalidate());

        frame.begin_redraw();
        recovery.begin();
        assert!(!recovery.presented());
        assert_eq!(recovery, RecoveryRedraw::Idle);
    }

    #[test]
    fn surface_lost_or_outdated_recovery_rearms_once_then_a_pair_of_presents_completes_recovery() {
        let mut frame = FrameState::default();
        let mut recovery = RecoveryRedraw::default();

        assert!(recovery.reconfigured());
        assert!(frame.invalidate());
        frame.begin_redraw();
        assert!(!recovery.reconfigured());
        assert!(!frame.redraw_requested);

        assert!(recovery.presented());
        assert!(frame.invalidate());
        frame.begin_redraw();
        assert!(!recovery.presented());
        assert_eq!(recovery, RecoveryRedraw::Idle);
    }

    #[test]
    fn startup_window_is_hidden_until_an_empty_frame_is_presented() {
        let mut startup = StartupPresentation::default();
        assert!(!startup.presented);
        // The decision has no PTY or shell-output dependency.
        assert!(startup.presented(RedrawOutcome::Presented));
        assert!(startup.presented);
        assert!(!startup.presented(RedrawOutcome::Presented));
    }

    #[test]
    fn startup_surface_failures_do_not_show_or_consume_the_first_present() {
        let mut startup = StartupPresentation::default();
        for outcome in [
            RedrawOutcome::Skipped,
            RedrawOutcome::Reconfigured,
            RedrawOutcome::Exit,
        ] {
            assert!(!startup.presented(outcome));
            assert!(!startup.presented);
        }
        assert!(startup.presented(RedrawOutcome::PresentedSuboptimal));
        assert!(!startup.presented(RedrawOutcome::Reconfigured));
        assert!(!startup.presented(RedrawOutcome::Skipped));
        assert!(!startup.presented(RedrawOutcome::PresentedSuboptimal));
        assert!(startup.presented);
    }

    #[test]
    fn startup_rearms_damage_queued_before_window_creation() {
        let mut frame = FrameState::default();
        assert!(frame.invalidate());
        assert!(!frame.invalidate());
        frame.rearm();
        assert!(frame.invalidate());
        frame.begin_redraw();
        assert!(!frame.redraw_requested);
    }

    #[test]
    fn skipped_recovery_frames_neither_consume_nor_multiply_the_follow_up() {
        let mut frame = FrameState::default();
        let mut recovery = RecoveryRedraw::default();

        recovery.begin();
        recovery.skipped();
        assert_eq!(
            recovery,
            RecoveryRedraw::AwaitingInitialPresent {
                reconfigure_redraw_issued: false,
            }
        );
        assert!(!frame.redraw_requested);

        assert!(recovery.presented());
        assert!(frame.invalidate());
        frame.begin_redraw();
        recovery.skipped();
        assert_eq!(recovery, RecoveryRedraw::AwaitingFollowUpPresent);
        assert!(!frame.redraw_requested);
        assert!(!recovery.presented());
        assert_eq!(recovery, RecoveryRedraw::Idle);
    }

    #[test]
    fn config_watch_state_skips_reads_when_metadata_unchanged_and_tracks_lifecycle() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "terminal-config-watch-{}-{unique}.toml",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let reads = std::cell::Cell::new(0usize);
        let poll = |state: &mut ConfigWatchState| {
            state.poll_with(&path, |p| {
                reads.set(reads.get() + 1);
                config_fingerprint(p)
            })
        };

        // Missing file -> still missing: no reads, no change.
        let mut state = ConfigWatchState::capture(&path);
        assert!(!poll(&mut state));
        assert_eq!(reads.get(), 0);

        // File created -> read once, reports change.
        std::fs::write(&path, "font.size = 13\n").unwrap();
        assert!(poll(&mut state));
        assert_eq!(reads.get(), 1);

        // Unchanged metadata -> skips read, reports no change.
        assert!(!poll(&mut state));
        assert_eq!(reads.get(), 1);

        // Content & length modified -> reads again, reports change.
        std::fs::write(&path, "font.size = 140\n").unwrap();
        assert!(poll(&mut state));
        assert_eq!(reads.get(), 2);

        // Unchanged again -> skips read.
        assert!(!poll(&mut state));
        assert_eq!(reads.get(), 2);

        // File deleted -> skips read, reports change from Some -> None.
        std::fs::remove_file(&path).unwrap();
        assert!(poll(&mut state));
        assert_eq!(reads.get(), 2);

        // Still deleted -> skips read, reports no change.
        assert!(!poll(&mut state));
        assert_eq!(reads.get(), 2);
    }

    #[test]
    fn config_watch_state_reads_when_modified_time_is_unavailable_and_ignores_same_content() {
        let mut state = ConfigWatchState::default();
        let mut reads = 0usize;

        // Without mtime, every poll reads & hashes; identical fingerprint does not report change.
        let meta_no_mtime = Some(ConfigMetadata {
            len: 10,
            modified: None,
        });
        assert!(state.poll_with_metadata(meta_no_mtime, || {
            reads += 1;
            Some(111)
        }));
        assert_eq!(reads, 1);
        assert!(!state.poll_with_metadata(meta_no_mtime, || {
            reads += 1;
            Some(111)
        }));
        assert_eq!(reads, 2);
        assert!(state.poll_with_metadata(meta_no_mtime, || {
            reads += 1;
            Some(222)
        }));
        assert_eq!(reads, 3);

        // With mtime changing but content fingerprint unchanged, reads once and reports no change,
        // then skips subsequent reads while metadata remains equal.
        let t1 = std::time::UNIX_EPOCH + Duration::from_secs(100);
        let t2 = std::time::UNIX_EPOCH + Duration::from_secs(101);
        assert!(!state.poll_with_metadata(
            Some(ConfigMetadata {
                len: 10,
                modified: Some(t1),
            }),
            || {
                reads += 1;
                Some(222)
            }
        ));
        assert_eq!(reads, 4);
        assert!(!state.poll_with_metadata(
            Some(ConfigMetadata {
                len: 10,
                modified: Some(t1),
            }),
            || {
                reads += 1;
                Some(222)
            }
        ));
        assert_eq!(reads, 4);
        assert!(!state.poll_with_metadata(
            Some(ConfigMetadata {
                len: 10,
                modified: Some(t2),
            }),
            || {
                reads += 1;
                Some(222)
            }
        ));
        assert_eq!(reads, 5);
    }

    #[test]
    fn config_watcher_stops_cleanly_without_waiting_for_poll_interval() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "terminal-config-watcher-stop-{}-{unique}.toml",
            std::process::id()
        ));
        let mut watcher = ConfigWatcher::spawn(path, Duration::from_secs(30), || true);
        let start = Instant::now();
        watcher.stop();
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "watcher stop waited {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn config_watcher_notifies_on_file_change() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "terminal-config-watcher-change-{}-{unique}.toml",
            std::process::id()
        ));
        std::fs::write(&path, "font.size = 12\n").unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher =
            ConfigWatcher::spawn(path.clone(), Duration::from_millis(10), move || {
                let _ = tx.send(());
                false
            });
        std::fs::write(&path, "font.size = 150\n").unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(2)).is_ok());
        watcher.stop();
        let _ = std::fs::remove_file(&path);
    }
}
