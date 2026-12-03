//! Typed, validated persistent configuration. Runtime state stays in the app.

use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    fmt, fs,
    path::Path,
};
use terminal_workspace::{LayoutDefinition, Workspace, WorkspaceDefinition};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemePreset {
    Midnight,
    SolarizedDark,
    SolarizedLight,
    CatppuccinMocha,
    TokyoNight,
    Dracula,
    GruvboxDark,
    RetroTerminal,
    Cyberpunk,
    NeonLight,
}

impl ThemePreset {
    pub const ALL: [Self; 10] = [
        Self::Midnight,
        Self::SolarizedDark,
        Self::SolarizedLight,
        Self::CatppuccinMocha,
        Self::TokyoNight,
        Self::Dracula,
        Self::GruvboxDark,
        Self::RetroTerminal,
        Self::Cyberpunk,
        Self::NeonLight,
    ];

    pub const fn identifier(self) -> &'static str {
        match self {
            Self::Midnight => "midnight",
            Self::SolarizedDark => "solarized_dark",
            Self::SolarizedLight => "solarized_light",
            Self::CatppuccinMocha => "catppuccin_mocha",
            Self::TokyoNight => "tokyo_night",
            Self::Dracula => "dracula",
            Self::GruvboxDark => "gruvbox_dark",
            Self::RetroTerminal => "retro_terminal",
            Self::Cyberpunk => "cyberpunk",
            Self::NeonLight => "neon_light",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Midnight => "Midnight",
            Self::SolarizedDark => "Solarized Dark",
            Self::SolarizedLight => "Solarized Light",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::TokyoNight => "Tokyo Night",
            Self::Dracula => "Dracula",
            Self::GruvboxDark => "Gruvbox Dark",
            Self::RetroTerminal => "Retro Terminal",
            Self::Cyberpunk => "CyberPunk",
            Self::NeonLight => "Neon Light",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "midnight" => Ok(Self::Midnight),
            "solarized_dark" => Ok(Self::SolarizedDark),
            "solarized_light" => Ok(Self::SolarizedLight),
            "catppuccin_mocha" => Ok(Self::CatppuccinMocha),
            "tokyo_night" => Ok(Self::TokyoNight),
            "dracula" => Ok(Self::Dracula),
            "gruvbox_dark" => Ok(Self::GruvboxDark),
            "retro_terminal" => Ok(Self::RetroTerminal),
            "cyberpunk" => Ok(Self::Cyberpunk),
            "neon_light" => Ok(Self::NeonLight),
            _ => Err(format!("unknown theme preset {value:?}")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Theme {
    pub preset: Option<ThemePreset>,
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub selection_foreground: Rgb,
    pub selection_background: Rgb,
    pub ansi: [Rgb; 16],
    pub ui_background: Option<Rgb>,
    pub ui_foreground: Option<Rgb>,
    pub ui_selected_background: Option<Rgb>,
    pub ui_muted: Option<Rgb>,
    pub ui_accent: Option<Rgb>,
    pub ui_border: Option<Rgb>,
    pub search_match_background: Option<Rgb>,
    pub search_active_background: Option<Rgb>,
    pub scrollbar_thumb: Option<Rgb>,
    pub scrollbar_thumb_hover: Option<Rgb>,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            preset: None,
            foreground: Rgb(230, 230, 230),
            background: Rgb(0, 0, 0),
            cursor: Rgb(230, 230, 230),
            selection_foreground: Rgb(255, 255, 255),
            selection_background: Rgb(46, 89, 166),
            ui_background: None,
            ui_foreground: None,
            ui_selected_background: None,
            ui_muted: None,
            ui_accent: None,
            ui_border: None,
            search_match_background: None,
            search_active_background: None,
            scrollbar_thumb: None,
            scrollbar_thumb_hover: None,
            ansi: [
                Rgb(0, 0, 0),
                Rgb(205, 49, 49),
                Rgb(13, 188, 121),
                Rgb(229, 229, 16),
                Rgb(36, 114, 200),
                Rgb(188, 63, 188),
                Rgb(17, 168, 205),
                Rgb(229, 229, 229),
                Rgb(102, 102, 102),
                Rgb(241, 76, 76),
                Rgb(35, 209, 139),
                Rgb(245, 245, 67),
                Rgb(59, 142, 234),
                Rgb(214, 112, 214),
                Rgb(41, 184, 219),
                Rgb(255, 255, 255),
            ],
        }
    }
}

impl Theme {
    pub fn from_preset(preset: ThemePreset) -> Self {
        let mut theme = Self {
            preset: Some(preset),
            ..Self::default()
        };
        match preset {
            ThemePreset::Midnight => {}
            ThemePreset::SolarizedDark => {
                theme.foreground = Rgb(131, 148, 150);
                theme.background = Rgb(0, 43, 54);
                theme.cursor = Rgb(147, 161, 161);
                theme.selection_foreground = Rgb(253, 246, 227);
                theme.selection_background = Rgb(88, 110, 117);
                theme.ui_muted = Some(Rgb(101, 123, 131));
                theme.ui_accent = Some(Rgb(38, 139, 210));
                theme.ui_border = Some(Rgb(88, 110, 117));
                theme.ansi = [
                    Rgb(7, 54, 66),
                    Rgb(220, 50, 47),
                    Rgb(133, 153, 0),
                    Rgb(181, 137, 0),
                    Rgb(38, 139, 210),
                    Rgb(211, 54, 130),
                    Rgb(42, 161, 152),
                    Rgb(238, 232, 213),
                    Rgb(0, 43, 54),
                    Rgb(203, 75, 22),
                    Rgb(88, 110, 117),
                    Rgb(101, 123, 131),
                    Rgb(131, 148, 150),
                    Rgb(108, 113, 196),
                    Rgb(147, 161, 161),
                    Rgb(253, 246, 227),
                ];
            }
            ThemePreset::SolarizedLight => {
                theme.foreground = Rgb(101, 123, 131);
                theme.background = Rgb(253, 246, 227);
                theme.cursor = Rgb(88, 110, 117);
                theme.selection_foreground = Rgb(0, 43, 54);
                theme.selection_background = Rgb(238, 232, 213);
                theme.ui_muted = Some(Rgb(131, 148, 150));
                theme.ui_accent = Some(Rgb(38, 139, 210));
                theme.ui_border = Some(Rgb(147, 161, 161));
                theme.ansi = [
                    Rgb(7, 54, 66),
                    Rgb(220, 50, 47),
                    Rgb(133, 153, 0),
                    Rgb(181, 137, 0),
                    Rgb(38, 139, 210),
                    Rgb(211, 54, 130),
                    Rgb(42, 161, 152),
                    Rgb(238, 232, 213),
                    Rgb(0, 43, 54),
                    Rgb(203, 75, 22),
                    Rgb(88, 110, 117),
                    Rgb(101, 123, 131),
                    Rgb(131, 148, 150),
                    Rgb(108, 113, 196),
                    Rgb(147, 161, 161),
                    Rgb(253, 246, 227),
                ];
            }
            ThemePreset::CatppuccinMocha => {
                theme.foreground = Rgb(205, 214, 244);
                theme.background = Rgb(30, 30, 46);
                theme.cursor = Rgb(245, 224, 220);
                theme.selection_foreground = Rgb(245, 224, 220);
                theme.selection_background = Rgb(88, 91, 112);
                theme.ansi = [
                    Rgb(69, 71, 90),
                    Rgb(243, 139, 168),
                    Rgb(166, 227, 161),
                    Rgb(249, 226, 175),
                    Rgb(137, 180, 250),
                    Rgb(245, 194, 231),
                    Rgb(148, 226, 213),
                    Rgb(186, 194, 222),
                    Rgb(88, 91, 112),
                    Rgb(243, 139, 168),
                    Rgb(166, 227, 161),
                    Rgb(249, 226, 175),
                    Rgb(137, 180, 250),
                    Rgb(245, 194, 231),
                    Rgb(148, 226, 213),
                    Rgb(166, 173, 200),
                ];
            }
            ThemePreset::TokyoNight => {
                theme.foreground = Rgb(192, 202, 245);
                theme.background = Rgb(26, 27, 38);
                theme.cursor = Rgb(192, 202, 245);
                theme.selection_foreground = Rgb(192, 202, 245);
                theme.selection_background = Rgb(40, 52, 87);
                theme.ansi = [
                    Rgb(21, 22, 30),
                    Rgb(247, 118, 142),
                    Rgb(158, 206, 106),
                    Rgb(224, 175, 104),
                    Rgb(122, 162, 247),
                    Rgb(187, 154, 247),
                    Rgb(125, 207, 255),
                    Rgb(169, 177, 214),
                    Rgb(65, 72, 104),
                    Rgb(255, 137, 157),
                    Rgb(159, 224, 68),
                    Rgb(250, 186, 74),
                    Rgb(141, 176, 255),
                    Rgb(199, 169, 255),
                    Rgb(164, 218, 255),
                    Rgb(192, 202, 245),
                ];
            }
            ThemePreset::Dracula => {
                theme.foreground = Rgb(248, 248, 242);
                theme.background = Rgb(40, 42, 54);
                theme.cursor = Rgb(248, 248, 242);
                theme.selection_foreground = Rgb(248, 248, 242);
                theme.selection_background = Rgb(68, 71, 90);
                theme.ansi = [
                    Rgb(33, 34, 44),
                    Rgb(255, 85, 85),
                    Rgb(80, 250, 123),
                    Rgb(241, 250, 140),
                    Rgb(189, 147, 249),
                    Rgb(255, 121, 198),
                    Rgb(139, 233, 253),
                    Rgb(248, 248, 242),
                    Rgb(98, 114, 164),
                    Rgb(255, 110, 110),
                    Rgb(105, 255, 148),
                    Rgb(255, 255, 165),
                    Rgb(214, 172, 255),
                    Rgb(255, 146, 223),
                    Rgb(164, 255, 255),
                    Rgb(255, 255, 255),
                ];
            }
            ThemePreset::GruvboxDark => {
                theme.foreground = Rgb(235, 219, 178);
                theme.background = Rgb(40, 40, 40);
                theme.cursor = Rgb(254, 128, 25);
                theme.selection_foreground = Rgb(251, 241, 199);
                theme.selection_background = Rgb(80, 73, 69);
                theme.ansi = [
                    Rgb(40, 40, 40),
                    Rgb(204, 36, 29),
                    Rgb(152, 151, 26),
                    Rgb(215, 153, 33),
                    Rgb(69, 133, 136),
                    Rgb(177, 98, 134),
                    Rgb(104, 157, 106),
                    Rgb(168, 153, 132),
                    Rgb(146, 131, 116),
                    Rgb(251, 73, 52),
                    Rgb(184, 187, 38),
                    Rgb(250, 189, 47),
                    Rgb(131, 165, 152),
                    Rgb(211, 134, 155),
                    Rgb(142, 192, 124),
                    Rgb(235, 219, 178),
                ];
            }
            ThemePreset::RetroTerminal => {
                theme.foreground = Rgb(155, 231, 165);
                theme.background = Rgb(4, 14, 8);
                theme.cursor = Rgb(114, 245, 138);
                theme.selection_foreground = Rgb(201, 255, 209);
                theme.selection_background = Rgb(22, 69, 37);
                theme.ansi = [
                    Rgb(8, 19, 11),
                    Rgb(199, 91, 75),
                    Rgb(75, 155, 85),
                    Rgb(179, 163, 64),
                    Rgb(76, 121, 144),
                    Rgb(144, 96, 128),
                    Rgb(79, 155, 145),
                    Rgb(155, 231, 165),
                    Rgb(65, 99, 74),
                    Rgb(240, 114, 96),
                    Rgb(114, 245, 138),
                    Rgb(225, 208, 100),
                    Rgb(115, 176, 200),
                    Rgb(202, 133, 177),
                    Rgb(117, 217, 201),
                    Rgb(201, 255, 209),
                ];
            }
            ThemePreset::Cyberpunk => {
                theme.foreground = Rgb(229, 229, 229);
                theme.background = Rgb(51, 42, 87);
                theme.cursor = Rgb(33, 246, 188);
                theme.selection_foreground = Rgb(0, 0, 0);
                theme.selection_background = Rgb(193, 222, 255);
                theme.ansi = [
                    Rgb(0, 0, 0),
                    Rgb(255, 112, 146),
                    Rgb(0, 251, 172),
                    Rgb(255, 250, 106),
                    Rgb(0, 191, 255),
                    Rgb(223, 149, 255),
                    Rgb(134, 203, 254),
                    Rgb(255, 255, 255),
                    Rgb(89, 89, 89),
                    Rgb(255, 138, 164),
                    Rgb(33, 246, 188),
                    Rgb(255, 247, 135),
                    Rgb(27, 204, 253),
                    Rgb(230, 174, 254),
                    Rgb(153, 214, 252),
                    Rgb(255, 255, 255),
                ];
            }
            ThemePreset::NeonLight => {
                theme.foreground = Rgb(214, 208, 232);
                theme.background = Rgb(8, 6, 18);
                theme.cursor = Rgb(53, 230, 224);
                theme.selection_foreground = Rgb(238, 233, 255);
                theme.selection_background = Rgb(40, 32, 71);
                theme.ansi = [
                    Rgb(16, 13, 29),
                    Rgb(228, 84, 132),
                    Rgb(88, 199, 131),
                    Rgb(199, 169, 68),
                    Rgb(77, 141, 255),
                    Rgb(189, 112, 240),
                    Rgb(53, 201, 219),
                    Rgb(196, 189, 217),
                    Rgb(98, 90, 120),
                    Rgb(255, 109, 162),
                    Rgb(120, 229, 159),
                    Rgb(235, 209, 98),
                    Rgb(115, 167, 255),
                    Rgb(213, 138, 255),
                    Rgb(96, 229, 239),
                    Rgb(238, 233, 255),
                ];
            }
        }
        if let Some((selected, muted, accent, border, search, thumb)) = semantic_colors(preset) {
            theme.ui_background = Some(theme.background);
            theme.ui_foreground = Some(theme.foreground);
            theme.ui_selected_background = Some(selected);
            theme.ui_muted = Some(muted);
            theme.ui_accent = Some(accent);
            theme.ui_border = Some(border);
            theme.search_match_background = Some(search);
            theme.search_active_background = Some(selected);
            theme.scrollbar_thumb = Some(thumb);
            theme.scrollbar_thumb_hover = Some(theme.foreground);
        }
        theme
    }
}

fn semantic_colors(preset: ThemePreset) -> Option<(Rgb, Rgb, Rgb, Rgb, Rgb, Rgb)> {
    Some(match preset {
        ThemePreset::CatppuccinMocha => (
            Rgb(88, 91, 112),
            Rgb(166, 173, 200),
            Rgb(137, 180, 250),
            Rgb(69, 71, 90),
            Rgb(69, 71, 90),
            Rgb(127, 132, 156),
        ),
        ThemePreset::TokyoNight => (
            Rgb(40, 52, 87),
            Rgb(169, 177, 214),
            Rgb(122, 162, 247),
            Rgb(65, 72, 104),
            Rgb(65, 72, 104),
            Rgb(169, 177, 214),
        ),
        ThemePreset::Dracula => (
            Rgb(68, 71, 90),
            Rgb(189, 147, 249),
            Rgb(139, 233, 253),
            Rgb(98, 114, 164),
            Rgb(68, 71, 90),
            Rgb(98, 114, 164),
        ),
        ThemePreset::GruvboxDark => (
            Rgb(80, 73, 69),
            Rgb(189, 174, 147),
            Rgb(250, 189, 47),
            Rgb(102, 92, 84),
            Rgb(102, 92, 84),
            Rgb(168, 153, 132),
        ),
        ThemePreset::RetroTerminal => (
            Rgb(22, 69, 37),
            Rgb(119, 183, 129),
            Rgb(114, 245, 138),
            Rgb(43, 97, 56),
            Rgb(27, 62, 36),
            Rgb(75, 155, 85),
        ),
        ThemePreset::Cyberpunk => (
            Rgb(97, 84, 126),
            Rgb(192, 178, 220),
            Rgb(33, 246, 188),
            Rgb(89, 89, 89),
            Rgb(89, 89, 89),
            Rgb(180, 167, 207),
        ),
        ThemePreset::NeonLight => (
            Rgb(40, 32, 71),
            Rgb(166, 154, 191),
            Rgb(53, 230, 224),
            Rgb(73, 54, 107),
            Rgb(48, 35, 78),
            Rgb(120, 96, 163),
        ),
        ThemePreset::Midnight | ThemePreset::SolarizedDark | ThemePreset::SolarizedLight => {
            return None;
        }
    })
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    Copy,
    ToggleCopyMode,
    SelectLeft,
    SelectRight,
    SelectWordLeft,
    SelectWordRight,
    Paste,
    PageUp,
    PageDown,
    IncreaseFontSize,
    DecreaseFontSize,
    ResetFontSize,
    OpenPalette,
    OpenUrlHints,
    OpenFileHints,
    OpenTabPicker,
    SaveCurrentWorkspace,
    SetPaneStartupCommand,
    ClearPaneStartupCommand,
    OpenWorkspacePicker,
    DeleteWorkspace,
    OpenTarget,
    NewTab,
    SplitHorizontal,
    SplitVertical,
    NextTab,
    PreviousTab,
    NextPane,
    PreviousPane,
    ResizePaneLeft,
    ResizePaneRight,
    ResizePaneUp,
    ResizePaneDown,
    FocusPaneLeft,
    FocusPaneRight,
    FocusPaneUp,
    FocusPaneDown,
    TogglePaneZoom,
    ClosePane,
    RenameTab,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct KeyChord {
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
    /// Winit physical key name, e.g. `KeyC` or `PageUp`.
    pub key: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Binding {
    pub key: KeyChord,
    pub command: Command,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub window: WindowConfig,
    pub terminal: TerminalConfig,
    pub shell: Option<ShellConfig>,
    pub font: FontConfig,
    pub cursor: CursorConfig,
    pub theme: Theme,
    /// Theme presets keyed by normalized OpenSSH destination name.
    pub ssh_themes: HashMap<String, ThemePreset>,
    pub bindings: Vec<Binding>,
    pub workspace: WorkspaceDefinition,
    pub projects: Vec<ProjectRoot>,
}

/// Terminal behavior settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalConfig {
    /// Let new panes inherit the focused pane's reported working directory.
    pub inherit_cwd: bool,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self { inherit_cwd: true }
    }
}

/// Cursor shape and blink defaults used when no application override is active.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CursorConfig {
    pub shape: CursorShape,
    pub blinking: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CursorShape {
    #[default]
    Block,
    Beam,
    Underline,
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self {
            shape: CursorShape::Block,
            blinking: false,
        }
    }
}

/// Native window settings; opacity is validated before entering runtime state.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowConfig {
    pub opacity: f32,
    pub transparent_background_colors: bool,
    pub blur: bool,
    pub confirm_close: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            transparent_background_colors: true,
            blur: false,
            confirm_close: true,
        }
    }
}

/// Global launch policy for fresh local-shell sessions, never runtime state.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellConfig {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Child-only overrides; applied after inherited environment and defaults.
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

/// Terminal font selection and size in logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct FontConfig {
    pub family: Option<String>,
    pub size: u16,
    pub bold_intensity: f32,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: None,
            size: 16,
            bold_intensity: 1.0,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectRoot {
    pub name: String,
    pub path: std::path::PathBuf,
}

fn normalize_ssh_destination(destination: &str) -> String {
    destination
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            window: WindowConfig::default(),
            terminal: TerminalConfig::default(),
            shell: None,
            font: FontConfig::default(),
            cursor: CursorConfig::default(),
            theme: Theme::default(),
            ssh_themes: HashMap::new(),
            workspace: WorkspaceDefinition::default(),
            projects: Vec::new(),
            bindings: [
                ("Ctrl+Shift+C", Command::Copy),
                ("Ctrl+Shift+X", Command::ToggleCopyMode),
                ("Ctrl+Shift+V", Command::Paste),
                #[cfg(target_os = "linux")]
                ("Shift+Insert", Command::Paste),
                ("PageUp", Command::PageUp),
                ("PageDown", Command::PageDown),
                ("Ctrl+=", Command::IncreaseFontSize),
                ("Ctrl+Shift+=", Command::IncreaseFontSize),
                ("Ctrl+-", Command::DecreaseFontSize),
                ("Ctrl+0", Command::ResetFontSize),
                ("Ctrl+Shift+P", Command::OpenPalette),
                ("Ctrl+Shift+U", Command::OpenUrlHints),
                ("Ctrl+Shift+G", Command::OpenFileHints),
                ("Ctrl+Shift+Space", Command::OpenTabPicker),
                ("Ctrl+Shift+T", Command::NewTab),
                ("Ctrl+Shift+E", Command::SplitVertical),
                ("Ctrl+Shift+O", Command::SplitHorizontal),
                ("Ctrl+Tab", Command::NextTab),
                ("Ctrl+Shift+Tab", Command::PreviousTab),
                ("Shift+ArrowLeft", Command::SelectLeft),
                ("Shift+ArrowRight", Command::SelectRight),
                ("Ctrl+Shift+ArrowLeft", Command::SelectWordLeft),
                ("Ctrl+Shift+ArrowRight", Command::SelectWordRight),
                ("Ctrl+Shift+H", Command::FocusPaneLeft),
                ("Ctrl+Shift+L", Command::FocusPaneRight),
                ("Ctrl+Shift+K", Command::FocusPaneUp),
                ("Ctrl+Shift+J", Command::FocusPaneDown),
                ("Ctrl+Alt+H", Command::ResizePaneLeft),
                ("Ctrl+Alt+L", Command::ResizePaneRight),
                ("Ctrl+Alt+K", Command::ResizePaneUp),
                ("Ctrl+Alt+J", Command::ResizePaneDown),
                ("Ctrl+Shift+Z", Command::TogglePaneZoom),
                ("Ctrl+Shift+W", Command::ClosePane),
            ]
            .into_iter()
            .map(|(key, command)| Binding {
                key: parse_chord(key).expect("valid default key"),
                command,
            })
            .collect(),
        }
    }
}

impl Config {
    pub fn load_workspace_file(path: &Path) -> Result<Self, ConfigError> {
        let source = fs::read_to_string(path)
            .map_err(|error| ConfigError(format!("{}: {error}", path.display())))?;
        let raw: RawConfig = toml::from_str(&source)
            .map_err(|error| ConfigError(format!("{}: {error}", path.display())))?;
        if raw.workspace.is_none() {
            return Err(ConfigError(format!(
                "{}: missing [workspace] definition",
                path.display()
            )));
        }
        let mut config = Self::from_raw(raw)
            .map_err(|error| ConfigError(format!("{}: {error}", path.display())))?;
        config.resolve_paths(path);
        Ok(config)
    }
    pub fn parse(source: &str) -> Result<Self, ConfigError> {
        let raw: RawConfig =
            toml::from_str(source).map_err(|error| ConfigError(error.to_string()))?;
        Self::from_raw(raw)
    }

    pub fn ssh_theme(&self, destination: &str) -> Option<ThemePreset> {
        self.ssh_themes
            .get(&normalize_ssh_destination(destination))
            .copied()
    }

    fn from_raw(raw: RawConfig) -> Result<Self, ConfigError> {
        let mut config = Self::default();
        if let Some(terminal) = raw.terminal {
            config.terminal.inherit_cwd = terminal.inherit_cwd.unwrap_or(true);
        }
        if let Some(window) = raw.window {
            config.window.blur = window.blur.unwrap_or(false);
            config.window.confirm_close = window.confirm_close.unwrap_or(true);
            if let Some(transparent) = window.transparent_background_colors {
                config.window.transparent_background_colors = transparent;
            }
            if let Some(opacity) = window.opacity {
                if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
                    return Err(ConfigError(
                        "window.opacity: expected a finite number in 0.0..=1.0".into(),
                    ));
                }
                config.window.opacity = opacity as f32;
            }
        }
        if let Some(shell) = raw.shell {
            if shell.program.trim().is_empty() || shell.program.contains('\0') {
                return Err(ConfigError(
                    "shell.program: expected a nonempty executable without NUL".into(),
                ));
            }
            if shell.args.iter().any(|arg| arg.contains('\0')) {
                return Err(ConfigError(
                    "shell.args: arguments must not contain NUL".into(),
                ));
            }
            if shell.env.iter().any(|(key, value)| {
                key.is_empty() || key.contains(['=', '\0']) || value.contains('\0')
            }) {
                return Err(ConfigError(
                    "shell.env: expected nonempty names without '=' or NUL, and values without NUL"
                        .into(),
                ));
            }
            config.shell = Some(shell);
        }
        if let Some(ssh) = raw.ssh {
            for (destination, preset) in ssh.themes {
                let destination = normalize_ssh_destination(&destination);
                if destination.is_empty()
                    || destination.contains(['\0', '/', '\\', '@', ' ', '\t', '\n', '\r'])
                {
                    return Err(ConfigError(format!(
                        "ssh.themes: invalid destination {destination:?}"
                    )));
                }
                let preset = ThemePreset::parse(&preset)
                    .map_err(|reason| ConfigError(format!("ssh.themes.{destination}: {reason}")))?;
                if config
                    .ssh_themes
                    .insert(destination.clone(), preset)
                    .is_some()
                {
                    return Err(ConfigError(format!(
                        "ssh.themes: duplicate destination after normalization {destination:?}"
                    )));
                }
            }
        }
        if let Some(font) = raw.font {
            if let Some(intensity) = font.bold_intensity {
                if !intensity.is_finite() || !(0.75..=1.25).contains(&intensity) {
                    return Err(ConfigError(
                        "font.bold_intensity: expected a finite number in 0.75..=1.25".into(),
                    ));
                }
                config.font.bold_intensity = intensity as f32;
            }
            if let Some(family) = font.family {
                if family.trim().is_empty() {
                    return Err(ConfigError(
                        "font.family: expected a nonempty font family".into(),
                    ));
                }
                config.font.family = Some(family);
            }
            if let Some(size) = font.size {
                if !(1..=256).contains(&size) {
                    return Err(ConfigError(
                        "font.size: expected 1..=256 logical pixels".into(),
                    ));
                }
                config.font.size = size as u16;
            }
        }
        if let Some(cursor) = raw.cursor {
            config.cursor.shape = cursor.shape.unwrap_or_default();
            config.cursor.blinking = cursor.blinking.unwrap_or(false);
        }
        if let Some(workspace) = raw.workspace {
            Workspace::from_definition(&workspace)
                .map_err(|error| ConfigError(format!("workspace: {error}")))?;
            config.workspace = workspace;
        }
        if let Some(projects) = raw.projects {
            let mut names = HashSet::new();
            for project in &projects {
                if project.name.trim().is_empty() || project.path.as_os_str().is_empty() {
                    return Err(ConfigError("projects need a name and path".into()));
                }
                if !names.insert(project.name.clone()) {
                    return Err(ConfigError(format!("duplicate project {:?}", project.name)));
                }
            }
            config.projects = projects;
        }
        if let Some(theme) = raw.theme {
            if let Some(preset) = theme.preset {
                let preset = ThemePreset::parse(&preset)
                    .map_err(|reason| ConfigError(format!("theme.preset: {reason}")))?;
                config.theme = Theme::from_preset(preset);
            }
            for (name, value, slot) in [
                (
                    "theme.foreground",
                    theme.foreground,
                    &mut config.theme.foreground,
                ),
                (
                    "theme.background",
                    theme.background,
                    &mut config.theme.background,
                ),
                ("theme.cursor", theme.cursor, &mut config.theme.cursor),
                (
                    "theme.selection_foreground",
                    theme.selection_foreground,
                    &mut config.theme.selection_foreground,
                ),
                (
                    "theme.selection_background",
                    theme.selection_background,
                    &mut config.theme.selection_background,
                ),
            ] {
                if let Some(value) = value {
                    *slot = parse_color(&value)
                        .map_err(|reason| ConfigError(format!("{name}: {reason}")))?;
                }
            }
            for (name, value, slot) in [
                (
                    "theme.ui_background",
                    theme.ui_background,
                    &mut config.theme.ui_background,
                ),
                (
                    "theme.ui_foreground",
                    theme.ui_foreground,
                    &mut config.theme.ui_foreground,
                ),
                (
                    "theme.ui_selected_background",
                    theme.ui_selected_background,
                    &mut config.theme.ui_selected_background,
                ),
                ("theme.ui_muted", theme.ui_muted, &mut config.theme.ui_muted),
                (
                    "theme.ui_accent",
                    theme.ui_accent,
                    &mut config.theme.ui_accent,
                ),
                (
                    "theme.ui_border",
                    theme.ui_border,
                    &mut config.theme.ui_border,
                ),
                (
                    "theme.search_match_background",
                    theme.search_match_background,
                    &mut config.theme.search_match_background,
                ),
                (
                    "theme.search_active_background",
                    theme.search_active_background,
                    &mut config.theme.search_active_background,
                ),
                (
                    "theme.scrollbar_thumb",
                    theme.scrollbar_thumb,
                    &mut config.theme.scrollbar_thumb,
                ),
                (
                    "theme.scrollbar_thumb_hover",
                    theme.scrollbar_thumb_hover,
                    &mut config.theme.scrollbar_thumb_hover,
                ),
            ] {
                if let Some(value) = value {
                    *slot = Some(
                        parse_color(&value)
                            .map_err(|reason| ConfigError(format!("{name}: {reason}")))?,
                    );
                }
            }
            if let Some(ansi) = theme.ansi {
                if ansi.len() != 16 {
                    return Err(ConfigError(format!(
                        "theme.ansi: expected 16 colors, got {}",
                        ansi.len()
                    )));
                }
                for (index, value) in ansi.iter().enumerate() {
                    config.theme.ansi[index] = parse_color(value)
                        .map_err(|reason| ConfigError(format!("theme.ansi[{index}]: {reason}")))?;
                }
            }
        }
        if let Some(bindings) = raw.bindings {
            let mut seen = HashSet::new();
            config.bindings.clear();
            for (index, binding) in bindings.into_iter().enumerate() {
                let key = parse_chord(&binding.key)
                    .map_err(|reason| ConfigError(format!("bindings[{index}].key: {reason}")))?;
                if !seen.insert(key.clone()) {
                    return Err(ConfigError(format!(
                        "bindings[{index}].key: duplicate chord {}",
                        binding.key
                    )));
                }
                config.bindings.push(Binding {
                    key,
                    command: binding.command,
                });
            }
        }
        Ok(config)
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let source = fs::read_to_string(path)
            .map_err(|error| ConfigError(format!("{}: {error}", path.display())))?;
        let mut config = Self::parse(&source)
            .map_err(|error| ConfigError(format!("{}: {error}", path.display())))?;
        config.resolve_paths(path);
        Ok(config)
    }

    /// Loads configuration, using built-in defaults only when the file is absent.
    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        let source = match fs::read_to_string(path) {
            Ok(source) => source,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(ConfigError(format!("{}: {error}", path.display()))),
        };
        let mut config = Self::parse(&source)
            .map_err(|error| ConfigError(format!("{}: {error}", path.display())))?;
        config.resolve_paths(path);
        Ok(config)
    }

    fn resolve_paths(&mut self, path: &Path) {
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        let resolve = |root: &mut std::path::PathBuf| {
            if root.is_relative() {
                *root = base.join(&*root);
            }
        };
        if let Some(root) = &mut self.workspace.project_root {
            resolve(root);
        }
        for tab in &mut self.workspace.tabs {
            if let Some(root) = &mut tab.project_root {
                resolve(root);
            }
            fn resolve_layout(layout: &mut LayoutDefinition, base: &Path) {
                match layout {
                    LayoutDefinition::Pane {
                        project_root: Some(root),
                        ..
                    } if root.is_relative() => {
                        *root = base.join(&*root);
                    }
                    LayoutDefinition::Split { first, second, .. } => {
                        resolve_layout(first, base);
                        resolve_layout(second, base);
                    }
                    _ => {}
                }
            }
            resolve_layout(&mut tab.layout, base);
        }
        for project in &mut self.projects {
            resolve(&mut project.path);
        }
    }
}

#[derive(Debug)]
pub struct ConfigError(pub String);
impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}
impl std::error::Error for ConfigError {}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawConfig {
    window: Option<RawWindow>,
    terminal: Option<RawTerminal>,
    shell: Option<ShellConfig>,
    ssh: Option<RawSsh>,
    font: Option<RawFont>,
    cursor: Option<RawCursor>,
    theme: Option<RawTheme>,
    bindings: Option<Vec<RawBinding>>,
    workspace: Option<WorkspaceDefinition>,
    projects: Option<Vec<ProjectRoot>>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawSsh {
    themes: HashMap<String, String>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawTerminal {
    inherit_cwd: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawCursor {
    shape: Option<CursorShape>,
    blinking: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawWindow {
    opacity: Option<f64>,
    transparent_background_colors: Option<bool>,
    blur: Option<bool>,
    confirm_close: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawFont {
    family: Option<String>,
    size: Option<i64>,
    bold_intensity: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawTheme {
    preset: Option<String>,
    foreground: Option<String>,
    background: Option<String>,
    cursor: Option<String>,
    selection_foreground: Option<String>,
    selection_background: Option<String>,
    ansi: Option<Vec<String>>,
    ui_background: Option<String>,
    ui_foreground: Option<String>,
    ui_selected_background: Option<String>,
    ui_muted: Option<String>,
    ui_accent: Option<String>,
    ui_border: Option<String>,
    search_match_background: Option<String>,
    search_active_background: Option<String>,
    scrollbar_thumb: Option<String>,
    scrollbar_thumb_hover: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBinding {
    key: String,
    #[serde(alias = "action")]
    command: Command,
}

fn parse_color(value: &str) -> Result<Rgb, String> {
    let bytes = value.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' {
        return Err(format!("expected #RRGGBB, got {value:?}"));
    }
    let channel = |range: std::ops::Range<usize>| {
        u8::from_str_radix(
            std::str::from_utf8(&bytes[range])
                .map_err(|_| format!("expected #RRGGBB, got {value:?}"))?,
            16,
        )
        .map_err(|_| format!("expected #RRGGBB, got {value:?}"))
    };
    Ok(Rgb(channel(1..3)?, channel(3..5)?, channel(5..7)?))
}

fn parse_chord(value: &str) -> Result<KeyChord, String> {
    let value = if value.trim().eq_ignore_ascii_case("Ctrl++") {
        "Ctrl+Shift+="
    } else {
        value
    };
    let mut chord = KeyChord {
        control: false,
        shift: false,
        alt: false,
        key: String::new(),
    };
    for part in value.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" if !chord.control && chord.key.is_empty() => chord.control = true,
            "shift" if !chord.shift && chord.key.is_empty() => chord.shift = true,
            "alt" if !chord.alt && chord.key.is_empty() => chord.alt = true,
            key if chord.key.is_empty() => {
                chord.key = match key {
                    "=" => "Equal".into(),
                    "-" => "Minus".into(),
                    "pageup" => "PageUp".into(),
                    "pagedown" => "PageDown".into(),
                    "home" => "Home".into(),
                    "end" => "End".into(),
                    "insert" => "Insert".into(),
                    "delete" => "Delete".into(),
                    "backspace" => "Backspace".into(),
                    "enter" => "Enter".into(),
                    "space" => "Space".into(),
                    "tab" => "Tab".into(),
                    "arrowright" => "ArrowRight".into(),
                    "arrowleft" => "ArrowLeft".into(),
                    "arrowup" => "ArrowUp".into(),
                    "arrowdown" => "ArrowDown".into(),
                    "f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10"
                    | "f11" | "f12" => key.to_ascii_uppercase(),
                    _ if key.len() == 1 && key.bytes().all(|byte| byte.is_ascii_alphabetic()) => {
                        format!("Key{}", key.to_ascii_uppercase())
                    }
                    _ if key.len() == 1 && key.bytes().all(|byte| byte.is_ascii_digit()) => {
                        format!("Digit{key}")
                    }
                    _ => return Err(format!("unknown key or modifier {part:?}")),
                };
            }
            _ => return Err(format!("duplicate or misplaced key/modifier {part:?}")),
        }
    }
    if chord.key.is_empty() {
        return Err("missing key".into());
    }
    if !chord.control
        && !chord.shift
        && !chord.alt
        && (chord.key.starts_with("Key") || chord.key.starts_with("Digit"))
    {
        return Err("plain text keys cannot be bound".into());
    }
    Ok(chord)
}

#[cfg(test)]
mod tests {
    #[test]
    fn function_key_bindings_accept_only_f1_through_f12_with_modifiers() {
        for number in 1..=12 {
            for prefix in ["", "Shift+", "Alt+", "Ctrl+", "Ctrl+Alt+Shift+"] {
                let chord = super::parse_chord(&format!("{prefix}f{number}")).unwrap();
                assert_eq!(chord.key, format!("F{number}"));
                assert_eq!(chord.shift, prefix.contains("Shift"));
                assert_eq!(chord.alt, prefix.contains("Alt"));
                assert_eq!(chord.control, prefix.contains("Ctrl"));
            }
        }
        for invalid in ["F0", "F13", "F01", "Ctrl+F99"] {
            assert!(super::parse_chord(invalid).is_err());
        }
    }
    use super::*;
    #[test]
    fn ssh_theme_destinations_are_normalized_and_validated() {
        let config =
            Config::parse("[ssh.themes]\nPROD = 'dracula'\n'staging.' = 'solarized_dark'").unwrap();
        assert_eq!(config.ssh_themes.get("prod"), Some(&ThemePreset::Dracula));
        assert_eq!(
            config.ssh_themes.get("staging"),
            Some(&ThemePreset::SolarizedDark)
        );
        assert!(Config::default().ssh_themes.is_empty());

        for (source, expected) in [
            ("[ssh.themes]\nprod = 'unknown'", "ssh.themes.prod"),
            ("[ssh.themes]\n'bad/name' = 'dracula'", "ssh.themes"),
            (
                "[ssh.themes]\nProd = 'dracula'\nprod = 'tokyo_night'",
                "duplicate destination",
            ),
            ("[ssh]\nunknown = true", "unknown"),
        ] {
            let error = Config::parse(source).unwrap_err().to_string();
            assert!(error.contains(expected), "{source}: {error}");
        }
    }

    #[test]
    fn terminal_cwd_inheritance_defaults_on_and_can_be_disabled() {
        assert!(Config::default().terminal.inherit_cwd);
        assert!(Config::parse("").unwrap().terminal.inherit_cwd);
        assert!(
            Config::parse("[terminal]\ninherit_cwd = true")
                .unwrap()
                .terminal
                .inherit_cwd
        );
        assert!(
            !Config::parse("[terminal]\ninherit_cwd = false")
                .unwrap()
                .terminal
                .inherit_cwd
        );
        assert!(Config::parse("[terminal]\nunknown = false").is_err());
    }

    #[test]
    fn optional_shell_parses_names_paths_and_separate_arguments() {
        assert_eq!(Config::parse("").unwrap().shell, None);
        assert_eq!(Config::default().shell, None);
        for program in [
            "cmd.exe",
            "zsh",
            "/usr/bin/fish",
            r"C:\Program Files\PowerShell\7\pwsh.exe",
        ] {
            let source = format!("[shell]\nprogram = '{program}'");
            let shell = Config::parse(&source).unwrap().shell.unwrap();
            assert_eq!(shell.program, program);
            assert!(shell.args.is_empty());
        }
        let shell = Config::parse(
            r#"[shell]
program = "C:\\Program Files\\PowerShell\\7\\pwsh.exe"
args = ["-NoLogo", "two words", "", "'literal'"]
"#,
        )
        .unwrap()
        .shell
        .unwrap();
        assert_eq!(shell.program, r"C:\Program Files\PowerShell\7\pwsh.exe");
        assert_eq!(shell.args, ["-NoLogo", "two words", "", "'literal'"]);
    }

    #[test]
    fn malformed_shell_configuration_names_the_field() {
        for (source, field) in [
            ("[shell]", "program"),
            ("shell = 'pwsh'", "string"),
            ("[shell]\nprogram = 123", "program"),
            ("[shell]\nprogram = ''", "shell.program"),
            ("[shell]\nprogram = '   '", "shell.program"),
            ("[shell]\nprogram = 'pwsh'\nargs = '-NoLogo'", "args"),
            ("[shell]\nprogram = 'pwsh'\nargs = [1]", "args"),
            ("[shell]\nprogram = 'pwsh'\nunknown = true", "unknown"),
            ("[shell]\nprogram = \"bad\\u0000name\"", "shell.program"),
            (
                "[shell]\nprogram = 'pwsh'\nargs = [\"\\u0000\"]",
                "shell.args",
            ),
        ] {
            let error = Config::parse(source).unwrap_err().to_string();
            assert!(error.contains(field), "{source}: {error}");
        }
    }

    #[test]
    fn shell_child_environment_is_optional_and_validated() {
        let shell = Config::parse(
            "[shell]\nprogram = 'bash'\nenv = { TERM = 'dumb', CUSTOM = 'two words' }",
        )
        .unwrap()
        .shell
        .unwrap();
        assert_eq!(shell.env.get("TERM").map(String::as_str), Some("dumb"));
        assert_eq!(
            shell.env.get("CUSTOM").map(String::as_str),
            Some("two words")
        );
        assert!(
            Config::parse("[shell]\nprogram = 'bash'")
                .unwrap()
                .shell
                .unwrap()
                .env
                .is_empty()
        );
        for env in [
            "{ '' = 'bad' }",
            "{ 'A=B' = 'bad' }",
            "{ TERM = \"\\u0000\" }",
            "{ \"A\\u0000B\" = 'bad' }",
        ] {
            let error =
                Config::parse(&format!("[shell]\nprogram = 'bash'\nenv = {env}")).unwrap_err();
            assert!(error.to_string().contains("shell.env"));
        }
    }

    #[test]
    fn workspace_startup_and_project_roots_parse() {
        let source = "[workspace]\nproject_root = 'repo'\nactive_tab = 0\n[[workspace.tabs]]\ntitle = 'Build'\nproject_root = 'tab'\nactive_pane = 0\n[workspace.tabs.layout]\nkind = 'pane'\nproject_root = 'pane'\n[workspace.tabs.layout.session.command]\nprogram = 'cargo'\nargs = ['watch']\n[[projects]]\nname = 'Core'\npath = 'core'";
        let config = Config::parse(source).unwrap();
        assert_eq!(config.projects[0].name, "Core");
        assert_eq!(config.workspace.tabs[0].project_root, Some("tab".into()));
        assert!(matches!(
            config.workspace.tabs[0].layout,
            LayoutDefinition::Pane {
                session: terminal_workspace::SessionDefinition::Command { .. },
                ..
            }
        ));
        assert!(
            Config::parse(
                "[[projects]]\nname = 'x'\npath = 'a'\n[[projects]]\nname = 'x'\npath = 'b'"
            )
            .is_err()
        );
    }
    #[test]
    fn loaded_roots_resolve_relative_to_definition_file() {
        let directory = std::env::temp_dir().join(format!(
            "terminal-config-roots-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let file = directory.join("workspace.toml");
        std::fs::write(&file, "[workspace]\nproject_root = 'root'\n[[workspace.tabs]]\ntitle = 'Build'\nproject_root = 'tab'\n[workspace.tabs.layout]\nkind = 'pane'\nproject_root = 'pane'\nsession = 'local_shell'\n[[projects]]\nname = 'Core'\npath = 'core'").unwrap();
        let config = Config::load_workspace_file(&file).unwrap();
        assert_eq!(config.workspace.project_root, Some(directory.join("root")));
        assert_eq!(
            config.workspace.tabs[0].project_root,
            Some(directory.join("tab"))
        );
        assert!(
            matches!(&config.workspace.tabs[0].layout, LayoutDefinition::Pane { project_root: Some(root), .. } if root == &directory.join("pane"))
        );
        assert_eq!(config.projects[0].path, directory.join("core"));
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn load_or_default_uses_defaults_only_for_a_missing_file() {
        let directory = std::env::temp_dir().join(format!(
            "terminal-config-missing-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let missing = directory.join("missing.toml");
        assert_eq!(
            Config::load_or_default(&missing).unwrap(),
            Config::default()
        );

        let error = Config::load_or_default(&directory).unwrap_err().to_string();
        assert!(error.contains(&directory.display().to_string()));

        std::fs::remove_dir(directory).unwrap();
    }
    #[test]
    fn defaults_and_partial_theme() {
        let config = Config::parse("[theme]\nforeground = '#123abc'").unwrap();
        assert_eq!(config.theme.foreground, Rgb(0x12, 0x3a, 0xbc));
        assert_eq!(config.theme.background, Theme::default().background);
        assert_eq!(config.theme.ui_accent, None);
        assert_eq!(config.bindings, Config::default().bindings);
    }

    #[test]
    fn presets_supply_defaults_and_keep_explicit_overrides() {
        let light = Config::parse("[theme]\npreset = 'solarized_light'").unwrap();
        assert_eq!(light.theme.preset, Some(ThemePreset::SolarizedLight));
        assert_eq!(light.theme.background, Rgb(253, 246, 227));
        assert_eq!(light.theme.foreground, Rgb(101, 123, 131));
        let overridden = Config::parse(
            "[theme]\npreset = 'solarized_dark'\nforeground = '#123456'\nansi = ['#010203', '#cd322f', '#859900', '#b58900', '#268bd2', '#d33682', '#2aa198', '#eee8d5', '#002b36', '#cb4b16', '#586e75', '#657b83', '#839496', '#6c71c4', '#93a1a1', '#fdf6e3']\nui_accent = '#abcdef'",
        )
        .unwrap();
        assert_eq!(overridden.theme.background, Rgb(0, 43, 54));
        assert_eq!(overridden.theme.foreground, Rgb(0x12, 0x34, 0x56));
        assert_eq!(overridden.theme.ansi[0], Rgb(1, 2, 3));
        assert_eq!(overridden.theme.ui_accent, Some(Rgb(0xab, 0xcd, 0xef)));
        assert_eq!(Config::parse("").unwrap().theme.preset, None);
        assert!(
            Config::parse("[theme]\npreset = 'unknown'")
                .unwrap_err()
                .to_string()
                .contains("theme.preset")
        );
    }

    #[test]
    fn every_builtin_preset_has_a_stable_identifier_and_complete_palette() {
        for preset in ThemePreset::ALL {
            assert_eq!(ThemePreset::parse(preset.identifier()).unwrap(), preset);
            let config =
                Config::parse(&format!("[theme]\npreset = '{}'", preset.identifier())).unwrap();
            assert_eq!(config.theme.preset, Some(preset));
            assert_eq!(config.theme.ansi.len(), 16);
        }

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
            assert!(theme.ui_background.is_some(), "{}", preset.identifier());
            assert!(theme.ui_foreground.is_some(), "{}", preset.identifier());
            assert!(
                theme.ui_selected_background.is_some(),
                "{}",
                preset.identifier()
            );
            assert!(theme.ui_muted.is_some(), "{}", preset.identifier());
            assert!(theme.ui_accent.is_some(), "{}", preset.identifier());
            assert!(theme.ui_border.is_some(), "{}", preset.identifier());
            assert!(
                theme.search_match_background.is_some(),
                "{}",
                preset.identifier()
            );
            assert!(
                theme.search_active_background.is_some(),
                "{}",
                preset.identifier()
            );
            assert!(theme.scrollbar_thumb.is_some(), "{}", preset.identifier());
            assert!(
                theme.scrollbar_thumb_hover.is_some(),
                "{}",
                preset.identifier()
            );
        }
    }

    #[test]
    fn corrected_retro_and_neon_presets_keep_their_complete_palettes() {
        let expected = [
            (
                ThemePreset::RetroTerminal,
                Rgb(155, 231, 165),
                Rgb(4, 14, 8),
                [
                    Rgb(8, 19, 11),
                    Rgb(199, 91, 75),
                    Rgb(75, 155, 85),
                    Rgb(179, 163, 64),
                    Rgb(76, 121, 144),
                    Rgb(144, 96, 128),
                    Rgb(79, 155, 145),
                    Rgb(155, 231, 165),
                    Rgb(65, 99, 74),
                    Rgb(240, 114, 96),
                    Rgb(114, 245, 138),
                    Rgb(225, 208, 100),
                    Rgb(115, 176, 200),
                    Rgb(202, 133, 177),
                    Rgb(117, 217, 201),
                    Rgb(201, 255, 209),
                ],
            ),
            (
                ThemePreset::NeonLight,
                Rgb(214, 208, 232),
                Rgb(8, 6, 18),
                [
                    Rgb(16, 13, 29),
                    Rgb(228, 84, 132),
                    Rgb(88, 199, 131),
                    Rgb(199, 169, 68),
                    Rgb(77, 141, 255),
                    Rgb(189, 112, 240),
                    Rgb(53, 201, 219),
                    Rgb(196, 189, 217),
                    Rgb(98, 90, 120),
                    Rgb(255, 109, 162),
                    Rgb(120, 229, 159),
                    Rgb(235, 209, 98),
                    Rgb(115, 167, 255),
                    Rgb(213, 138, 255),
                    Rgb(96, 229, 239),
                    Rgb(238, 233, 255),
                ],
            ),
        ];

        assert_eq!(ThemePreset::RetroTerminal.identifier(), "retro_terminal");
        assert_eq!(ThemePreset::RetroTerminal.name(), "Retro Terminal");
        assert_eq!(ThemePreset::NeonLight.identifier(), "neon_light");
        assert_eq!(ThemePreset::NeonLight.name(), "Neon Light");
        for (preset, foreground, background, ansi) in expected {
            let theme = Theme::from_preset(preset);
            assert_eq!(theme.foreground, foreground, "{}", preset.identifier());
            assert_eq!(theme.background, background, "{}", preset.identifier());
            assert_eq!(theme.ansi, ansi, "{}", preset.identifier());
            assert!(theme.ui_selected_background.is_some());
            assert!(theme.ui_accent.is_some());
            assert!(theme.search_match_background.is_some());
            assert!(theme.scrollbar_thumb.is_some());
        }
    }
    #[test]
    fn old_theme_fields_and_partial_ui_override_parse_together() {
        let config = Config::parse(
            "[theme]\nforeground = '#123abc'\nbackground = '#010203'\ncursor = '#040506'\nselection_foreground = '#070809'\nselection_background = '#0a0b0c'\nui_accent = '#ff79c6'",
        )
        .unwrap();
        assert_eq!(config.theme.foreground, Rgb(0x12, 0x3a, 0xbc));
        assert_eq!(config.theme.background, Rgb(1, 2, 3));
        assert_eq!(config.theme.cursor, Rgb(4, 5, 6));
        assert_eq!(config.theme.selection_foreground, Rgb(7, 8, 9));
        assert_eq!(config.theme.selection_background, Rgb(10, 11, 12));
        assert_eq!(config.theme.ui_accent, Some(Rgb(255, 121, 198)));
        assert_eq!(config.theme.ui_background, None);
        assert_eq!(config.theme.search_match_background, None);
        assert_eq!(config.theme.ansi, Theme::default().ansi);
    }
    #[test]
    fn invalid_ui_colors_name_the_field() {
        for field in ["ui_accent", "search_match_background", "scrollbar_thumb"] {
            let source = format!("[theme]\n{field} = 'red'");
            let error = Config::parse(&source).unwrap_err().to_string();
            assert!(error.contains(&format!("theme.{field}: expected #RRGGBB")));
        }
    }
    #[test]
    fn repository_example_loads_through_config_file_path() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config.example.toml");
        let config = Config::load(&path).unwrap();
        let mut defaults = Config::default();
        // The portable example omits Linux's additional paste alias.
        defaults.bindings.retain(|binding| {
            !(cfg!(target_os = "linux")
                && binding.key.key == "Insert"
                && binding.key.shift
                && binding.command == Command::Paste)
        });
        assert_eq!(config, defaults);
    }
    #[test]
    fn font_defaults_and_partial_settings() {
        assert_eq!(Config::parse("").unwrap().font, FontConfig::default());
        let family = Config::parse("[font]\nfamily = 'Cascadia Mono'").unwrap();
        assert_eq!(family.font.family.as_deref(), Some("Cascadia Mono"));
        assert_eq!(family.font.size, 16);
        let size = Config::parse("[font]\nsize = 20").unwrap();
        assert_eq!(size.font.family, None);
        assert_eq!(size.font.size, 20);
    }

    #[test]
    fn bold_intensity_defaults_boundaries_and_invalid_values() {
        assert_eq!(Config::parse("").unwrap().font.bold_intensity, 1.0);
        for value in ["0.75", "1", "1.0", "1.25"] {
            assert_eq!(
                Config::parse(&format!("[font]\nbold_intensity = {value}"))
                    .unwrap()
                    .font
                    .bold_intensity,
                value.parse::<f32>().unwrap()
            );
        }
        for value in [
            "0.749999999",
            "1.250000001",
            "-1",
            "nan",
            "inf",
            "-inf",
            "'1.0'",
            "true",
            "[]",
        ] {
            assert!(
                Config::parse(&format!("[font]\nbold_intensity = {value}"))
                    .unwrap_err()
                    .to_string()
                    .contains("bold_intensity"),
                "{value}"
            );
        }
    }
    #[test]
    fn invalid_font_settings_name_the_field() {
        for source in [
            "[font]\nsize = -1",
            "[font]\nsize = 0",
            "[font]\nsize = 257",
        ] {
            assert!(
                Config::parse(source)
                    .unwrap_err()
                    .to_string()
                    .contains("font.size")
            );
        }
        assert!(Config::parse("[font]\nsize = 16.5").is_err());
        assert!(
            Config::parse("[font]\nfamily = '  '")
                .unwrap_err()
                .to_string()
                .contains("font.family")
        );
        assert!(Config::parse("[font]\nfallback = 'Other'").is_err());
    }
    #[test]
    fn bindings_replace_defaults_and_are_typed() {
        let config = Config::parse("[[bindings]]\nkey = 'Alt+PageUp'\naction = 'page_up'").unwrap();
        assert_eq!(config.bindings.len(), 1);
        assert_eq!(config.bindings[0].key.key, "PageUp");
        assert_eq!(config.bindings[0].command, Command::PageUp);
        let config =
            Config::parse("[[bindings]]\nkey = 'Ctrl+P'\ncommand = 'open_palette'").unwrap();
        assert_eq!(config.bindings[0].command, Command::OpenPalette);
        assert!(
            Config::default()
                .bindings
                .iter()
                .any(|binding| binding.command == Command::OpenPalette)
        );
    }

    #[test]
    fn font_size_shortcuts_are_configurable_physical_chords() {
        let config = Config::parse(
            "[[bindings]]\nkey = 'Ctrl++'\ncommand = 'increase_font_size'\n[[bindings]]\nkey = 'Ctrl+-'\ncommand = 'decrease_font_size'\n[[bindings]]\nkey = 'Ctrl+0'\ncommand = 'reset_font_size'",
        )
        .unwrap();
        assert_eq!(config.bindings[0].key.key, "Equal");
        assert!(config.bindings[0].key.shift);
        assert_eq!(config.bindings[0].command, Command::IncreaseFontSize);
        assert_eq!(config.bindings[1].key.key, "Minus");
        assert_eq!(config.bindings[1].command, Command::DecreaseFontSize);
        assert_eq!(config.bindings[2].command, Command::ResetFontSize);

        let defaults = Config::default();
        for command in [
            Command::IncreaseFontSize,
            Command::DecreaseFontSize,
            Command::ResetFontSize,
        ] {
            assert!(
                defaults
                    .bindings
                    .iter()
                    .any(|binding| binding.command == command)
            );
        }
    }
    #[test]
    fn backspace_is_a_supported_physical_binding_key() {
        let config =
            Config::parse("[[bindings]]\nkey = 'Ctrl+Shift+Backspace'\ncommand = 'close_pane'")
                .unwrap();
        assert_eq!(config.bindings.len(), 1);
        assert_eq!(config.bindings[0].key.key, "Backspace");
        assert!(config.bindings[0].key.control);
        assert!(config.bindings[0].key.shift);
        assert_eq!(config.bindings[0].command, Command::ClosePane);
    }

    #[test]
    fn copy_mode_can_be_rebound() {
        assert!(Config::default().bindings.contains(&Binding {
            key: parse_chord("Ctrl+Shift+X").unwrap(),
            command: Command::ToggleCopyMode,
        }));
        let config =
            Config::parse("[[bindings]]\nkey = 'Alt+C'\ncommand = 'toggle_copy_mode'").unwrap();
        assert_eq!(
            config.bindings,
            [Binding {
                key: parse_chord("Alt+C").unwrap(),
                command: Command::ToggleCopyMode,
            }]
        );
    }

    #[test]
    fn enter_is_a_supported_physical_binding_key_with_modifiers() {
        for (key, control, shift, alt) in [
            ("Enter", false, false, false),
            ("Ctrl+Enter", true, false, false),
            ("Shift+Enter", false, true, false),
            ("Alt+Enter", false, false, true),
            ("Ctrl+Shift+Enter", true, true, false),
        ] {
            let source = format!("[[bindings]]\nkey = '{key}'\ncommand = 'toggle_pane_zoom'");
            let config = Config::parse(&source).unwrap();
            let chord = &config.bindings[0].key;
            assert_eq!(chord.key, "Enter");
            assert_eq!(chord.control, control);
            assert_eq!(chord.shift, shift);
            assert_eq!(chord.alt, alt);
            assert_eq!(config.bindings[0].command, Command::TogglePaneZoom);
        }
    }
    #[test]
    fn validation_names_the_bad_field() {
        for (source, field) in [
            ("[theme]\nbackground = 'red'", "theme.background"),
            ("[theme]\nansi = ['#000000']", "theme.ansi"),
            (
                "[[bindings]]\nkey = 'Ctrl+Nope'\naction = 'copy'",
                "bindings[0].key",
            ),
            (
                "[[bindings]]\nkey = 'Ctrl+Enteer'\naction = 'copy'",
                "bindings[0].key",
            ),
            (
                "[[bindings]]\nkey = 'A'\naction = 'copy'",
                "bindings[0].key",
            ),
            (
                "[[bindings]]\nkey = 'Ctrl+C'\naction = 'copy'\n[[bindings]]\nkey = 'Control+C'\naction = 'paste'",
                "bindings[1].key",
            ),
        ] {
            assert!(
                Config::parse(source)
                    .unwrap_err()
                    .to_string()
                    .contains(field)
            );
        }
        assert!(Config::parse("[them]\nx = 1").is_err());
    }

    #[test]
    fn workspace_definition_parses_and_validates_focus() {
        let source = "[workspace]\nactive_tab = 0\n[[workspace.tabs]]\ntitle = 'Development'\nactive_pane = 1\nlayout = { kind = 'split', axis = 'vertical', first = { kind = 'pane', session = 'local_shell' }, second = { kind = 'pane', session = 'local_shell' } }";
        let config = Config::parse(source).unwrap();
        assert_eq!(
            Workspace::from_definition(&config.workspace)
                .unwrap()
                .panes()
                .len(),
            2
        );
        assert_eq!(config.workspace.tabs[0].title, "Development");
        assert!(
            Config::parse(&source.replace("active_pane = 1", "active_pane = 2"))
                .unwrap_err()
                .to_string()
                .contains("active_pane")
        );
    }

    #[test]
    fn default_workspace_bindings_use_supported_physical_keys() {
        let config = Config::default();
        assert_eq!(config.workspace, WorkspaceDefinition::default());
        let mut chords = HashSet::new();
        for binding in &config.bindings {
            assert!(
                chords.insert(binding.key.clone()),
                "duplicate default chord"
            );
        }
        for command in [
            Command::NewTab,
            Command::OpenTabPicker,
            Command::SplitHorizontal,
            Command::SplitVertical,
            Command::NextTab,
            Command::PreviousTab,
            Command::ResizePaneLeft,
            Command::ResizePaneRight,
            Command::ResizePaneUp,
            Command::ResizePaneDown,
            Command::FocusPaneLeft,
            Command::FocusPaneRight,
            Command::FocusPaneUp,
            Command::FocusPaneDown,
            Command::TogglePaneZoom,
            Command::ClosePane,
        ] {
            assert!(
                config
                    .bindings
                    .iter()
                    .any(|binding| binding.command == command)
            );
        }
        let mut chords = std::collections::HashSet::new();
        assert!(
            config
                .bindings
                .iter()
                .all(|binding| chords.insert(&binding.key))
        );
    }

    #[test]
    fn directional_pane_commands_accept_configured_up_and_down_chords() {
        let config = Config::parse(
            "[[bindings]]\nkey = 'Ctrl+ArrowUp'\ncommand = 'focus_pane_up'\n[[bindings]]\nkey = 'Ctrl+ArrowDown'\ncommand = 'focus_pane_down'",
        )
        .unwrap();
        assert_eq!(config.bindings.len(), 2);
        assert_eq!(config.bindings[0].key.key, "ArrowUp");
        assert_eq!(config.bindings[0].command, Command::FocusPaneUp);
        assert_eq!(config.bindings[1].key.key, "ArrowDown");
        assert_eq!(config.bindings[1].command, Command::FocusPaneDown);
    }
}

#[cfg(test)]
mod window_tests {
    use super::Config;

    #[test]
    fn transparent_background_colors_defaults_to_true_and_requires_a_boolean() {
        for source in ["", "[window]", "[window]\nopacity = 0.55"] {
            assert!(
                Config::parse(source)
                    .unwrap()
                    .window
                    .transparent_background_colors
            );
        }
        for transparent in [true, false] {
            let config = Config::parse(&format!(
                "[window]\ntransparent_background_colors = {transparent}"
            ))
            .unwrap();
            assert_eq!(config.window.transparent_background_colors, transparent);
        }
        let error = Config::parse("[window]\ntransparent_background_colors = 'false'").unwrap_err();
        assert!(error.to_string().contains("transparent_background_colors"));
    }

    #[test]
    fn blur_defaults_and_boolean_values() {
        for source in ["", "[window]", "[window]\nopacity = 0.85"] {
            assert!(!Config::parse(source).unwrap().window.blur);
        }
        for blur in [false, true] {
            let config =
                Config::parse(&format!("[window]\nopacity = 0.85\nblur = {blur}")).unwrap();
            assert_eq!(config.window.blur, blur);
            assert_eq!(config.window.opacity, 0.85);
        }
    }
    #[test]
    fn blur_rejects_incorrect_types() {
        for value in ["0", "1", "0.85", "'true'", "[]", "{}"] {
            let error = Config::parse(&format!("[window]\nblur = {value}")).unwrap_err();
            assert!(error.to_string().contains("blur"), "{error}");
        }
    }
    #[test]
    fn opacity_defaults_and_valid_boundaries() {
        for source in ["", "[window]"] {
            assert_eq!(Config::parse(source).unwrap().window.opacity, 1.0);
        }
        for opacity in ["0.0", "0.85", "1.0", "0", "1"] {
            let config = Config::parse(&format!("[window]\nopacity = {opacity}")).unwrap();
            assert_eq!(config.window.opacity, opacity.parse::<f32>().unwrap());
        }
    }
    #[test]
    fn opacity_rejects_invalid_values_and_unknown_fields() {
        for value in [
            "-0.01",
            "1.01",
            "1.00000000001",
            "nan",
            "inf",
            "-inf",
            "'0.85'",
            "true",
            "[]",
        ] {
            let error = Config::parse(&format!("[window]\nopacity = {value}")).unwrap_err();
            assert!(error.to_string().contains("opacity"), "{error}");
        }
        assert!(Config::parse("[window]\nopactiy = 0.85").is_err());
    }

    #[test]
    fn confirm_close_defaults_to_true_and_accepts_boolean() {
        assert!(Config::parse("").unwrap().window.confirm_close);
        assert!(Config::parse("[window]").unwrap().window.confirm_close);
        assert!(
            Config::parse("[window]\nconfirm_close = true")
                .unwrap()
                .window
                .confirm_close
        );
        assert!(
            !Config::parse("[window]\nconfirm_close = false")
                .unwrap()
                .window
                .confirm_close
        );
        assert!(Config::parse("[window]\nconfirm_close = 'false'").is_err());
        assert!(Config::parse("[window]\nconfirm_clos = false").is_err());
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::{Config, CursorShape};

    #[test]
    fn cursor_defaults_and_supported_values() {
        let defaults = Config::parse("").unwrap();
        assert_eq!(defaults.cursor.shape, CursorShape::Block);
        assert!(!defaults.cursor.blinking);
        for (shape, expected) in [
            ("block", CursorShape::Block),
            ("beam", CursorShape::Beam),
            ("underline", CursorShape::Underline),
        ] {
            let config =
                Config::parse(&format!("[cursor]\nshape = '{shape}'\nblinking = true")).unwrap();
            assert_eq!(config.cursor.shape, expected);
            assert!(config.cursor.blinking);
        }
    }

    #[test]
    fn cursor_rejects_unknown_shapes_fields_and_invalid_blink_types() {
        for source in [
            "[cursor]\nshape = 'bar'",
            "[cursor]\nshpae = 'beam'",
            "[cursor]\nblinking = 'true'",
        ] {
            assert!(Config::parse(source).is_err(), "accepted {source}");
        }
    }
}
