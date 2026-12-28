mod output;
pub use output::CommandInput;
use std::sync::Arc;
use std::{error::Error, fmt};

use unicode_width::UnicodeWidthChar;

use crate::graphics::GraphicsPlacementSpec;
use crate::palette::{DEFAULT_ANSI_COLORS, default_indexed_color};
use crate::reply::{DefaultColorChannel, PendingReplies};
use crate::screens::{ScreenKind, ScreenSet};
use crate::tabs::HorizontalTabStops;
use crate::{
    AutoWrapMode, Cell, CellAttributes, CellColor, CharacterInsertionMode, Cursor, CursorKeyMode,
    CursorVisibility, InputModes, InverseVideo, ItalicStyle, MouseEncoding, ScreenGrid,
    TerminalDimensions, TerminalModes, TerminalReply, TextIntensity, UnderlineStyle,
    VerticalScrollingMargins,
};
use crate::{GraphicsImage, GraphicsPlacement};

const MAX_GRAPHICS_BYTES: usize = 16 * 1024 * 1024;
const MAX_GRAPHICS_IMAGES: usize = 256;
const MAX_GRAPHICS_PLACEMENTS: usize = 1024;

/// Failure to print a character through the terminal semantic boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrintError {
    /// Control functions must use their dedicated semantic operation.
    ControlCharacter(char),
    /// A valid base cell has reached its bounded grapheme-tail capacity.
    CombiningMarkOverflow(char),
    /// Character width is not representable by the current one- or two-cell model.
    UnsupportedCharacter(char),
}

impl fmt::Display for PrintError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ControlCharacter(character) => write!(
                formatter,
                "control character U+{:04X} is not printable terminal output",
                *character as u32
            ),
            Self::CombiningMarkOverflow(character) => write!(
                formatter,
                "character U+{:04X} exceeds the bounded grapheme-tail capacity",
                *character as u32
            ),
            Self::UnsupportedCharacter(character) => write!(
                formatter,
                "character U+{:04X} has unsupported terminal cell width",
                *character as u32
            ),
        }
    }
}

impl Error for PrintError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PrintableWidth {
    Zero,
    One,
    Two,
}

impl PrintableWidth {
    fn classify(character: char) -> Result<Self, PrintError> {
        if character.is_control() {
            return Err(PrintError::ControlCharacter(character));
        }
        if character == '\u{FFFD}' {
            return Err(PrintError::UnsupportedCharacter(character));
        }

        match character.width() {
            Some(1) => Ok(Self::One),
            Some(2) => Ok(Self::Two),
            Some(0) => Ok(Self::Zero),
            _ => Err(PrintError::UnsupportedCharacter(character)),
        }
    }
}

/// Parser-independent cursor movement over zero-based terminal coordinates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CursorMovement {
    Up(usize),
    Down(usize),
    Forward(usize),
    Backward(usize),
    Position { row: usize, column: usize },
    HorizontalAbsolute(usize),
    VerticalAbsolute(usize),
}

/// The terminal area affected by an erase operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EraseRegion {
    Display,
    Line,
}

/// Direction of an inclusive erase relative to the cursor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EraseDirection {
    CursorToEnd,
    StartToCursor,
    EntireRegion,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct CharacterSets {
    graphics: [bool; 2],
    g1_active: bool,
}

impl CharacterSets {
    fn translate(self, character: char) -> char {
        if self.graphics[usize::from(self.g1_active)] && ('_'..='~').contains(&character) {
            const GRAPHICS: [char; 32] = [
                ' ', '◆', '▒', '␉', '␌', '␍', '␊', '°', '±', '␤', '␋', '┘', '┐', '┌', '└', '┼',
                '⎺', '⎻', '─', '⎼', '⎽', '├', '┤', '┴', '┬', '│', '≤', '≥', 'π', '≠', '£', '·',
            ];
            GRAPHICS[character as usize - '_' as usize]
        } else {
            character
        }
    }
}

/// Parser-independent owner of the active terminal semantic state.
///
/// The facade exposes its screen and modes read-only. Mutations that affect the
/// owned state go through semantic methods on `TerminalState`.
///
/// ```compile_fail
/// use terminal_core::{TerminalDimensions, TerminalState};
///
/// let mut state = TerminalState::new(TerminalDimensions::new(80, 24).unwrap());
/// state.screen().clear();
/// ```
///
/// ```compile_fail
/// use terminal_core::{AutoWrapMode, TerminalDimensions, TerminalState};
///
/// let mut state = TerminalState::new(TerminalDimensions::new(80, 24).unwrap());
/// state
///     .terminal_modes()
///     .set_auto_wrap(AutoWrapMode::Disabled);
/// ```
///
/// ```compile_fail
/// use terminal_core::{CursorKeyMode, TerminalDimensions, TerminalState};
///
/// let mut state = TerminalState::new(TerminalDimensions::new(80, 24).unwrap());
/// state
///     .input_modes()
///     .set_cursor_keys(CursorKeyMode::Application);
/// ```
/// ```compile_fail
/// use terminal_core::{TerminalDimensions, TerminalState, VerticalScrollingMargins};
///
/// let mut state = TerminalState::new(TerminalDimensions::new(80, 24).unwrap());
/// state.vertical_scrolling_margins = VerticalScrollingMargins::full_screen(24);
/// ```
#[derive(Debug)]
pub struct TerminalState {
    screen: ScreenSet,
    // Only uninterrupted output may join positive-width scalars. This survives
    // PTY chunk boundaries but is invalidated by movement, editing and resize.
    grapheme_anchor: Option<Cursor>,
    grapheme_ascii: bool,
    terminal_modes: TerminalModes,
    cursor_style: crate::CursorStyle,
    cursor_style_default: crate::CursorStyle,
    cursor_style_overridden: bool,
    input_modes: InputModes,
    keyboard_generation: u64,
    keyboard_reporting_stacks: [crate::keyboard::KeyboardStack; 2],
    current_rendition: CellAttributes,
    character_sets: CharacterSets,
    horizontal_tab_stops: HorizontalTabStops,
    default_foreground: [u8; 3],
    default_background: [u8; 3],
    ansi_colors: [[u8; 3]; 16],
    pending_replies: PendingReplies,
    pub(crate) selection: Option<crate::selection::Selection>,
    pending_osc52_write: Option<String>,
    shell_title: Option<String>,
    shell_title_version: u64,
    working_directory_uri: Option<String>,
    shell_prompt_version: u64,
    // Absolute primary rows, in the same coordinate space as selections.
    prompt_rows: std::collections::VecDeque<usize>,
    detection: output::Detection,
    command_output_start: Option<(usize, usize)>,
    last_command_output: Option<String>,
    targets: std::collections::HashMap<u64, String>,
    current_target: Option<u64>,
    next_target_id: u64,
    graphics_images: std::collections::HashMap<u32, Arc<GraphicsImage>>,
    graphics_placements: Vec<(ScreenKind, u32, Option<u32>, GraphicsPlacement)>,
    graphics_replies: Vec<Vec<u8>>,
}

impl TerminalState {
    pub(crate) fn designate_character_set(&mut self, g1: bool, graphics: bool) {
        self.character_sets.graphics[usize::from(g1)] = graphics;
    }

    pub(crate) fn invoke_character_set(&mut self, g1: bool) {
        self.character_sets.g1_active = g1;
    }

    /// Erases saved Primary rows without changing the live screen or cursor state.
    pub(crate) fn erase_scrollback(&mut self) {
        if self.active_screen() != ScreenKind::Primary {
            return;
        }
        let live_origin = self.selection_history_origin() + self.scrollback_len();
        if self.selection.is_some_and(|selection| {
            !selection.is_copy_mode()
                && selection
                    .reflow_points()
                    .iter()
                    .any(|point| point.row < live_origin)
        }) {
            self.clear_selection();
        }
        self.prompt_rows.retain(|&row| row >= live_origin);
        if self
            .command_output_start
            .is_some_and(|(row, _)| row < live_origin)
        {
            self.command_output_start = None;
        }
        self.erase_scrollback_graphics();
        self.screen.erase_scrollback();
        self.reconcile_copy_mode();
    }

    pub(crate) fn keyboard_reporting_request(&mut self, action: u8, flags: u16, mode: u16) {
        let index = usize::from(self.active_screen() == ScreenKind::Alternate);
        if self.keyboard_reporting_stacks[index].request(action, flags, mode) {
            self.sync_keyboard_reporting();
        }
    }

    pub(crate) fn request_keyboard_flags(&mut self) {
        let _ = self
            .pending_replies
            .push(crate::TerminalReply::KeyboardFlags {
                flags: self.input_modes.keyboard_flags(),
            });
    }

    /// Invalidates held platform events after requests, resets, and screen changes.
    pub const fn keyboard_generation(&self) -> u64 {
        self.keyboard_generation
    }

    fn sync_keyboard_reporting(&mut self) {
        self.keyboard_generation = self.keyboard_generation.wrapping_add(1);
        let index = usize::from(self.active_screen() == ScreenKind::Alternate);
        self.input_modes
            .set_keyboard_reporting(self.keyboard_reporting_stacks[index].flags());
    }
    pub(crate) fn modify_other_keys_request(&mut self, level: u16) {
        self.input_modes.set_modify_other_keys(level);
    }
    /// Aggregate work on the active screen when throughput diagnostics are enabled.
    pub fn throughput_stats(&self) -> Option<crate::CoreThroughputStats> {
        self.screen.throughput_stats()
    }

    /// Diagnostic harness only: compare history capacities and initial occupancy.
    /// Production construction always retains the normal fixed history limit.
    #[doc(hidden)]
    pub fn configure_throughput_history(&mut self, capacity: usize, prefill: usize) {
        self.grapheme_anchor = None;
        self.screen.configure_throughput_history(capacity, prefill);
    }
    /// The latest terminal-provided title for this session.
    pub fn shell_title(&self) -> Option<&str> {
        self.shell_title.as_deref()
    }

    pub(crate) fn set_shell_title(&mut self, title: Option<String>) {
        if self.shell_title != title {
            self.shell_title = title;
            self.shell_title_version = self.shell_title_version.wrapping_add(1);
        }
    }

    /// Changes when a reported shell title changes.
    pub fn shell_title_version(&self) -> u64 {
        self.shell_title_version
    }

    /// The latest validated OSC 7 file URI for this session.
    pub fn working_directory_uri(&self) -> Option<&str> {
        self.working_directory_uri.as_deref()
    }

    pub(crate) fn set_working_directory_uri(&mut self, uri: String) {
        self.working_directory_uri = Some(uri);
    }

    /// Increments when shell integration reports a prompt (OSC 133;A).
    pub fn shell_prompt_version(&self) -> u64 {
        self.shell_prompt_version
    }

    pub(crate) fn mark_shell_prompt(&mut self) {
        self.cancel_detection();
        self.command_output_start = None;
        self.shell_prompt_version = self.shell_prompt_version.wrapping_add(1);
        if self.active_screen() == ScreenKind::Primary {
            let row = self.selection_history_origin() + self.scrollback_len() + self.cursor().row();
            // A redrawn prompt can replace one at or below this position.
            while self.prompt_rows.back().is_some_and(|&last| last >= row) {
                self.prompt_rows.pop_back();
            }
            if self.prompt_rows.len() == 4096 {
                self.prompt_rows.pop_front();
            }
            self.prompt_rows.push_back(row);
        }
    }

    /// Align the nearest retained prompt above the viewport with its top edge.
    pub fn previous_prompt(&mut self) -> bool {
        if self.active_screen() != ScreenKind::Primary {
            return false;
        }
        let origin = self.selection_history_origin();
        let top = origin + self.scrollback_len() - self.viewport_offset();
        let Some(&row) = self
            .prompt_rows
            .iter()
            .rev()
            .find(|&&r| r < top && r >= origin)
        else {
            return false;
        };
        self.scroll_viewport_rows((top - row) as i32)
    }

    /// Move to the next prompt, resuming live output after the last history mark.
    pub fn next_prompt(&mut self) -> bool {
        if self.viewport_offset() == 0 {
            return false;
        }
        let live = self.selection_history_origin() + self.scrollback_len();
        let top = live - self.viewport_offset();
        let row = self
            .prompt_rows
            .iter()
            .copied()
            .find(|&r| r > top)
            .unwrap_or(live)
            .min(live);
        self.scroll_viewport_rows(-((row - top) as i32))
    }

    /// Begins capturing the output area for an OSC 133 command.
    pub(crate) fn mark_command_output_start(&mut self) {
        self.cancel_detection();
        self.last_command_output = None;
        if self.active_screen() != ScreenKind::Primary {
            self.command_output_start = None;
            return;
        }
        self.command_output_start = Some((
            self.selection_history_origin() + self.scrollback_len() + self.cursor().row(),
            self.cursor().column(),
        ));
    }

    /// Ends command capture and stores a bounded copy of the visible terminal cells.
    pub(crate) fn finish_command_output(&mut self) {
        let Some((start_row, start_column)) = self.command_output_start.take() else {
            return;
        };
        if self.active_screen() != ScreenKind::Primary {
            return;
        }
        let end_row = self.selection_history_origin() + self.scrollback_len() + self.cursor().row();
        let end_column = self.cursor().column() + usize::from(self.selection_cursor_at_wrap());
        self.capture_output((start_row, start_column), (end_row, end_column));
    }

    fn capture_output(
        &mut self,
        (start_row, start_column): (usize, usize),
        (end_row, end_column): (usize, usize),
    ) {
        if start_row < self.selection_history_origin()
            || end_row < start_row
            || (end_row == start_row && end_column < start_column)
        {
            return;
        }
        const MAX_OUTPUT_BYTES: usize = 256 * 1024;
        let mut output = String::new();
        for row in start_row..=end_row {
            let column_start = if row == start_row { start_column } else { 0 };
            let wrapped_columns = self.screen.selection_row_wrap_columns(row);
            let row_end = if row == end_row {
                end_column
            } else if wrapped_columns > 0 {
                wrapped_columns
            } else {
                self.dimensions().columns()
            };
            // Ignore erased padding, while retaining spaces printed by the command.
            let right = if wrapped_columns == 0 {
                (column_start..row_end)
                    .rfind(|&col| {
                        self.selection_cell(row, col)
                            .is_some_and(Cell::has_printable_base)
                    })
                    .map_or(column_start, |col| col + 1)
            } else {
                row_end
            };
            for column in column_start..right {
                let Some(cell) = self.selection_cell(row, column) else {
                    continue;
                };
                if cell.occupancy() == crate::CellOccupancy::WideContinuation {
                    continue;
                }
                output.push(cell.character());
                output.extend(cell.grapheme_tail().iter().copied());
                if output.len() > MAX_OUTPUT_BYTES {
                    return;
                }
            }
            if row < end_row && wrapped_columns == 0 {
                output.push('\n');
                if output.len() > MAX_OUTPUT_BYTES && row + 1 < end_row {
                    return;
                }
            }
        }
        if output.ends_with('\n') {
            output.pop();
        }
        self.last_command_output = Some(output);
    }

    /// Text emitted by the most recently completed command, when its boundaries are known.
    pub fn last_command_output(&self) -> Option<&str> {
        self.last_command_output
            .as_deref()
            .filter(|_| self.detected_prompt_matches())
    }

    /// Starts or ends an OSC 8 span. The URI is untrusted terminal data.
    pub(crate) fn set_hyperlink(&mut self, uri: Option<String>) {
        self.current_target = None;
        let Some(uri) = uri else { return };
        if uri.is_empty() || uri.len() > 1024 || uri.chars().any(char::is_control) {
            return;
        }
        if self.targets.len() >= 1024 {
            let live = self.screen.target_ids();
            self.targets.retain(|id, _| live.contains(id));
            if self.targets.len() >= 1024 {
                return;
            }
        }
        let Some(id) = self.next_target_id.checked_add(1) else {
            return;
        };
        self.next_target_id = id;
        self.targets.insert(id, uri);
        self.current_target = Some(id);
    }

    /// Looks up only parsed metadata on the currently visible viewport cell.
    pub fn target_at_viewport(&self, row: usize, column: usize) -> Option<&str> {
        let cell = self.viewport_cell(row, column)?;
        let id = if cell.is_wide_continuation() {
            self.viewport_cell(row, column.checked_sub(1)?)?
                .target_id()?
        } else {
            cell.target_id()?
        };
        self.targets.get(&id).map(String::as_str)
    }
    pub(crate) fn queue_osc52_write(&mut self, text: String) {
        self.pending_osc52_write = Some(text);
    }

    /// Returns a policy-approved OSC 52 write for the app to send through the platform boundary.
    pub fn take_osc52_write(&mut self) -> Option<String> {
        self.pending_osc52_write.take()
    }

    /// Creates a terminal in its documented default state.
    pub fn new(dimensions: TerminalDimensions) -> Self {
        Self {
            screen: ScreenSet::new(dimensions),
            grapheme_anchor: None,
            grapheme_ascii: true,
            terminal_modes: TerminalModes::default(),
            cursor_style: crate::CursorStyle::default(),
            cursor_style_default: crate::CursorStyle::default(),
            cursor_style_overridden: false,
            input_modes: InputModes::default(),
            keyboard_generation: 0,
            keyboard_reporting_stacks: Default::default(),
            current_rendition: CellAttributes::default(),
            character_sets: CharacterSets::default(),
            horizontal_tab_stops: HorizontalTabStops::new(dimensions.columns()),
            // Match the application's default terminal theme.
            default_foreground: [230; 3],
            default_background: [0; 3],
            ansi_colors: DEFAULT_ANSI_COLORS,
            pending_replies: PendingReplies::default(),
            selection: None,
            pending_osc52_write: None,
            shell_title: None,
            shell_title_version: 0,
            working_directory_uri: None,
            shell_prompt_version: 0,
            prompt_rows: Default::default(),
            detection: Default::default(),
            command_output_start: None,
            last_command_output: None,
            targets: std::collections::HashMap::new(),
            current_target: None,
            next_target_id: 0,
            graphics_images: std::collections::HashMap::new(),
            graphics_placements: Vec::new(),
            graphics_replies: Vec::new(),
        }
    }

    /// Returns the current validated screen dimensions.
    pub fn dimensions(&self) -> TerminalDimensions {
        self.screen.dimensions()
    }

    /// Returns read-only access to the active screen.
    pub fn screen(&self) -> &ScreenGrid {
        &self.screen
    }

    /// Returns image placements intersecting the active viewport.
    pub fn graphics_placements(&self) -> Vec<GraphicsPlacement> {
        self.graphics_at_offset(self.viewport_offset())
    }

    /// Project an intermediate scrollback view without mutating the live viewport.
    pub fn graphics_at_offset(&self, offset: usize) -> Vec<GraphicsPlacement> {
        let rows = self.dimensions().rows() as u32;
        let columns = self.dimensions().columns() as u32;
        let active_screen = self.active_screen();
        let first_row =
            self.screen.selection_history_origin() + self.scrollback_len().saturating_sub(offset);
        self.graphics_placements
            .iter()
            .filter_map(|(screen, _, _, placement)| {
                if *screen != active_screen {
                    return None;
                }
                let relative_row = placement.row as i64 - first_row as i64;
                if (placement.rows != 0 && relative_row + i64::from(placement.rows) <= 0)
                    || relative_row >= i64::from(rows)
                    || placement.column >= columns
                {
                    return None;
                }
                let mut placement = placement.clone();
                placement.row = relative_row.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
                Some(placement)
            })
            .collect()
    }

    pub(crate) fn set_graphics_image(&mut self, id: u32, image: GraphicsImage) -> bool {
        let bytes = image.rgba.len();
        let expected = u64::from(image.width)
            .checked_mul(u64::from(image.height))
            .and_then(|pixels| pixels.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok());
        if image.width == 0
            || image.height == 0
            || expected != Some(bytes)
            || bytes > MAX_GRAPHICS_BYTES
        {
            return false;
        }
        let used = self
            .graphics_images
            .values()
            .map(|image| image.rgba.len())
            .sum::<usize>();
        let replaced = self
            .graphics_images
            .get(&id)
            .map_or(0, |image| image.rgba.len());
        if used.saturating_sub(replaced).saturating_add(bytes) > MAX_GRAPHICS_BYTES
            || (replaced == 0 && self.graphics_images.len() >= MAX_GRAPHICS_IMAGES)
        {
            return false;
        }
        let image = Arc::new(image);
        self.graphics_placements
            .retain(|(_, image_id, _, _)| *image_id != id);
        self.graphics_images.insert(id, image.clone());
        true
    }

    pub(crate) fn place_graphics_image(
        &mut self,
        id: u32,
        placement_id: Option<u32>,
        spec: GraphicsPlacementSpec,
    ) -> bool {
        let Some(image) = self.graphics_images.get(&id).cloned() else {
            return false;
        };
        self.graphics_placements
            .retain(|(_, image_id, stored_placement_id, _)| {
                *image_id != id || *stored_placement_id != placement_id
            });
        if self.graphics_placements.len() >= MAX_GRAPHICS_PLACEMENTS {
            self.graphics_placements.remove(0);
        }
        let row =
            (self.screen.selection_history_origin() + self.scrollback_len() + spec.row as usize)
                .min(u32::MAX as usize) as u32;
        self.graphics_placements.push((
            self.active_screen(),
            id,
            placement_id,
            GraphicsPlacement {
                image,
                column: spec.column,
                row: row.min(i32::MAX as u32) as i32,
                pixel_offset_x: spec.pixel_offset_x,
                pixel_offset_y: spec.pixel_offset_y,
                columns: spec.columns,
                rows: spec.rows,
            },
        ));
        true
    }

    pub(crate) fn has_graphics_image(&self, id: u32) -> bool {
        self.graphics_images.contains_key(&id)
    }

    pub(crate) fn has_placed_graphics_image(&self, id: u32) -> bool {
        self.graphics_placements
            .iter()
            .any(|(_, image_id, _, _)| *image_id == id)
    }

    pub(crate) fn graphics_image_dimensions(&self, id: u32) -> Option<(u32, u32)> {
        self.graphics_images
            .get(&id)
            .map(|image| (image.width, image.height))
    }

    pub(crate) fn delete_graphics(
        &mut self,
        id: Option<u32>,
        placement_id: Option<u32>,
        selector: Option<u8>,
    ) {
        let active_screen = self.active_screen();
        match selector {
            Some(b'a') => self
                .graphics_placements
                .retain(|(screen, _, _, _)| *screen != active_screen),
            Some(b'A') => {
                self.graphics_images.clear();
                self.graphics_placements.clear();
            }
            Some(b'p') => self
                .graphics_placements
                .retain(|(screen, image_id, stored_id, _)| {
                    let screen_matches = *screen == active_screen;
                    let image_matches = id.is_none_or(|id| *image_id == id);
                    !(screen_matches && image_matches && *stored_id == placement_id)
                }),
            Some(b'i' | b'I') if id.is_some() => {
                let id = id.unwrap();
                self.graphics_images.remove(&id);
                self.graphics_placements
                    .retain(|(_, image_id, _, _)| *image_id != id);
            }
            Some(b'i' | b'I') => {
                self.graphics_images.clear();
                self.graphics_placements.clear();
            }
            None if id.is_some() => {
                let id = id.unwrap();
                self.graphics_images.remove(&id);
                self.graphics_placements
                    .retain(|(_, image_id, _, _)| *image_id != id);
            }
            None => self
                .graphics_placements
                .retain(|(screen, _, _, _)| *screen != active_screen),
            Some(_) => {}
        }
    }

    fn erase_graphics_cells(&mut self, start: usize, end: usize) {
        if start >= end {
            return;
        }
        let columns = self.dimensions().columns();
        let active_screen = self.active_screen();
        let live_origin = self.screen.selection_history_origin() + self.scrollback_len();
        let first_erased_row = start / columns;
        let last_erased_row = (end - 1) / columns;
        let first_erased_column = start % columns;
        let end_erased_column = if end.is_multiple_of(columns) {
            columns
        } else {
            end % columns
        };

        self.graphics_placements
            .retain(|(screen, _, _, placement)| {
                if *screen != active_screen {
                    return true;
                }
                let placement_row = placement.row.max(0) as usize;
                let placement_rows = if placement.rows == 0 {
                    placement.image.height.saturating_add(15) as usize / 16
                } else {
                    placement.rows as usize
                }
                .max(1);
                let placement_end_row = placement_row.saturating_add(placement_rows);
                let placement_columns = if placement.columns == 0 {
                    placement.image.width.saturating_add(7) / 8
                } else {
                    placement.columns
                }
                .max(1) as usize;
                let placement_start_column = placement.column as usize;
                let placement_end_column = placement_start_column.saturating_add(placement_columns);

                (first_erased_row..=last_erased_row).all(|row| {
                    let absolute_row = live_origin.saturating_add(row);
                    if absolute_row < placement_row || absolute_row >= placement_end_row {
                        return true;
                    }
                    let erase_start_column = if row == first_erased_row {
                        first_erased_column
                    } else {
                        0
                    };
                    let erase_end_column = if row == last_erased_row {
                        end_erased_column
                    } else {
                        columns
                    };
                    erase_start_column >= placement_end_column
                        || placement_start_column >= erase_end_column
                })
            });
    }

    fn erase_scrollback_graphics(&mut self) {
        if self.active_screen() != ScreenKind::Primary {
            return;
        }
        let active_screen = self.active_screen();
        let live_origin = self.screen.selection_history_origin() + self.scrollback_len();
        self.graphics_placements
            .retain(|(screen, _, _, placement)| {
                *screen != active_screen || placement.row.max(0) as usize >= live_origin
            });
    }

    pub(crate) fn queue_graphics_reply(&mut self, reply: Vec<u8>) {
        if self.graphics_replies.len() == 16 {
            self.graphics_replies.remove(0);
        }
        self.graphics_replies.push(reply);
    }

    /// Returns the next protocol reply generated by a graphics query.
    pub fn take_graphics_reply(&mut self) -> Option<Vec<u8>> {
        (!self.graphics_replies.is_empty()).then(|| self.graphics_replies.remove(0))
    }

    /// Returns the number of historical rows retained from the Primary screen.
    ///
    /// The result is independent of the active screen; Alternate never owns or
    /// contributes scrollback in this foundation.
    pub fn scrollback_len(&self) -> usize {
        self.screen.primary_scrollback_len()
    }

    /// Returns an immutable historical Primary-screen row by chronological index.
    ///
    /// Rows retain the exact width and complete `Cell` payload they had when
    /// captured. No viewport composition or mutable storage access is exposed.
    pub fn scrollback_row(&self, index: usize) -> Option<&[Cell]> {
        self.screen.primary_scrollback_row(index)
    }

    /// Returns the number of historical rows between the viewport and the live bottom.
    ///
    /// The offset is zero while following normal output. It is nonzero only after
    /// viewport navigation on Primary; Alternate has no history and always reports zero.
    pub fn viewport_offset(&self) -> usize {
        self.screen.viewport_offset()
    }

    /// Moves the Primary viewport one terminal page toward older history.
    ///
    /// Returns whether the visible rows changed. Alternate has no scrollback, so this is
    /// a no-op there.
    pub fn page_up(&mut self) -> bool {
        self.screen.page_up()
    }

    /// Moves the Primary viewport one terminal page toward the live bottom.
    ///
    /// Returns whether the visible rows changed. Reaching the bottom resumes following
    /// normal output.
    pub fn page_down(&mut self) -> bool {
        self.screen.page_down()
    }

    /// Returns the active viewport to live output after terminal input is sent.
    /// Alternate has no scrollback, so this is a no-op there.
    pub fn return_to_live_viewport(&mut self) -> bool {
        self.screen.return_to_live_viewport()
    }

    /// Moves the active viewport by signed rows: positive toward older history.
    ///
    /// Movement is clamped to retained Primary history and the live bottom.
    /// Alternate has no history, so movement there is a no-op.
    pub fn scroll_viewport_rows(&mut self, rows: i32) -> bool {
        self.screen.scroll_viewport_rows(rows)
    }

    pub(crate) fn selection_cell(&self, row: usize, column: usize) -> Option<&Cell> {
        self.screen.selection_cell(row, column)
    }

    pub(crate) fn selection_history_origin(&self) -> usize {
        self.screen.selection_history_origin()
    }

    pub(crate) fn selection_row_wrapped(&self, row: usize) -> bool {
        self.selection_row_wrap_columns(row) != 0
    }

    pub(crate) fn selection_row_wrap_columns(&self, row: usize) -> usize {
        self.screen.selection_row_wrap_columns(row)
    }

    /// Soft-wrap width for a retained primary row, indexed from oldest history.
    pub fn primary_row_wrap_columns(&self, row: usize) -> usize {
        if self.active_screen() != ScreenKind::Primary
            || row >= self.scrollback_len() + self.dimensions().rows()
        {
            return 0;
        }
        self.screen
            .selection_row_wrap_columns(self.screen.selection_history_origin() + row)
    }

    pub(crate) fn selection_cursor_at_wrap(&self) -> bool {
        self.screen.wrap_pending()
    }

    /// Soft-wrap width for a visible row; zero denotes a hard line boundary.
    pub fn viewport_wrap_columns(&self, row: usize) -> usize {
        if row >= self.dimensions().rows() {
            return 0;
        }
        let history_top = if self.active_screen() == ScreenKind::Primary {
            self.scrollback_len().saturating_sub(self.viewport_offset())
        } else {
            0
        };
        let absolute = self.screen.selection_history_origin() + history_top + row;
        self.screen.selection_row_wrap_columns(absolute)
    }

    /// Stored width of the projected row. Reflowed historical rows may omit
    /// default blank padding; live rows always have the current grid width.
    pub fn viewport_row_columns(&self, row: usize) -> usize {
        if row >= self.dimensions().rows() {
            return 0;
        }
        if self.active_screen() == ScreenKind::Primary {
            let source = self.scrollback_len().saturating_sub(self.viewport_offset()) + row;
            if source < self.scrollback_len() {
                return self.scrollback_row(source).map_or(0, <[_]>::len);
            }
        }
        self.dimensions().columns()
    }

    /// Whether the viewport starts partway through a retained wrapped line.
    pub fn viewport_starts_in_wrapped_line(&self) -> bool {
        if self.active_screen() != ScreenKind::Primary {
            return false;
        }
        let top = self.scrollback_len().saturating_sub(self.viewport_offset());
        top > 0
            && self
                .screen
                .selection_row_wrap_columns(self.screen.selection_history_origin() + top - 1)
                != 0
    }

    /// Read primary history and screen cells for a view between wheel positions.
    /// The extra bottom row supplies the partially visible edge during scrolling.
    pub fn scrollback_view_cell(&self, offset: usize, row: usize, column: usize) -> Option<&Cell> {
        if self.active_screen() != ScreenKind::Primary
            || row > self.dimensions().rows()
            || column >= self.dimensions().columns()
        {
            return None;
        }
        let top = self.scrollback_len().checked_sub(offset)?;
        self.screen
            .selection_cell(self.screen.selection_history_origin() + top + row, column)
    }

    /// Returns a cell from the current viewport projection.
    ///
    /// A column outside a historical row's stored width is a default blank,
    /// represented by `None`.
    pub fn viewport_cell(&self, row: usize, column: usize) -> Option<&Cell> {
        self.screen.viewport_cell(row, column)
    }

    /// Returns the active screen's bounded cursor.
    pub fn cursor(&self) -> Cursor {
        self.screen.cursor()
    }

    /// Returns the active screen selector.
    pub const fn active_screen(&self) -> ScreenKind {
        self.screen.active_kind()
    }

    fn clear_selection_for_screen_change(&mut self) {
        self.cancel_detection();
        if !self.exit_copy_mode() {
            self.clear_selection();
        }
    }

    /// Activates the independent primary screen without modifying either screen.
    pub fn switch_to_primary_screen(&mut self) {
        self.grapheme_anchor = None;
        self.clear_selection_for_screen_change();
        self.screen.switch_to(ScreenKind::Primary);
        self.sync_keyboard_reporting();
    }

    /// Activates the independent alternate screen without modifying either screen.
    pub fn switch_to_alternate_screen(&mut self) {
        self.grapheme_anchor = None;
        self.clear_selection_for_screen_change();
        self.screen.switch_to(ScreenKind::Alternate);
        self.sync_keyboard_reporting();
    }

    /// Saves cursor, rendition, origin, and character sets in the active screen's slot.
    ///
    /// This does not move the cursor, modify cells, change modes, or enqueue replies.
    /// The slot is separate for each screen, including 1049 save/restore.
    pub fn save_cursor(&mut self) {
        self.screen.save_cursor(
            self.current_rendition,
            self.terminal_modes.origin(),
            self.character_sets,
        );
    }

    /// Restores the active screen's saved cursor, rendition, origin, and character sets.
    ///
    /// Restore before any save is a safe no-op. Saved coordinates are clamped to the
    /// active screen's current dimensions. Primary's saved position follows text
    /// during reflow; Alternate retains its rectangular saved coordinates. Delayed wrap is not saved and
    /// is cancelled on successful restore, matching other explicit cursor movement.
    pub fn restore_cursor(&mut self) {
        self.grapheme_anchor = None;
        if let Some((rendition, origin, character_sets)) = self.screen.restore_cursor() {
            self.terminal_modes.set_origin(origin);
            self.current_rendition = rendition;
            self.character_sets = character_sets;
            self.screen.set_wrap_pending(false);
        }
    }

    /// Resets the alternate screen locally and activates it for DEC private mode 1047.
    ///
    /// This resets only alternate grid/cursor, vertical scrolling margins, delayed-wrap,
    /// and saved-cursor state. Terminal-global state is not modified.
    pub fn enter_alternate_screen_1047(&mut self) {
        self.grapheme_anchor = None;
        self.clear_selection_for_screen_change();
        self.clear_graphics_screen(ScreenKind::Alternate);
        self.screen.enter_alternate_screen_1047();
        self.sync_keyboard_reporting();
    }

    /// Activates the primary screen for DEC private mode 1047 without restoring saved state.
    pub fn leave_alternate_screen_1047(&mut self) {
        self.grapheme_anchor = None;
        self.clear_selection_for_screen_change();
        self.screen.leave_alternate_screen_1047();
        self.sync_keyboard_reporting();
    }

    /// Saves Primary and resets then activates Alternate for DEC private mode 1049.
    ///
    /// Entry is idempotent while Alternate is active: it neither overwrites Primary's
    /// saved slot nor clears the active Alternate buffer. From Primary, it saves the
    /// existing cursor/rendition before applying the established 1047 Alternate reset.
    pub fn enter_alternate_screen_1049(&mut self) {
        self.grapheme_anchor = None;
        if self.active_screen() == ScreenKind::Primary {
            self.clear_selection_for_screen_change();
            self.save_cursor();
            self.clear_graphics_screen(ScreenKind::Alternate);
            self.screen.enter_alternate_screen_1047();
            self.sync_keyboard_reporting();
        }
    }

    /// Activates Primary and restores its saved cursor/rendition for DEC private mode 1049.
    ///
    /// This shares the saved-cursor restore policy: coordinates clamp to the current
    /// dimensions, rendition is restored, delayed wrap is cancelled, and an empty
    /// Primary slot is a safe no-op.
    pub fn leave_alternate_screen_1049(&mut self) {
        self.grapheme_anchor = None;
        self.clear_selection_for_screen_change();
        self.screen.leave_alternate_screen_1047();
        self.sync_keyboard_reporting();
        self.restore_cursor();
    }

    fn clear_graphics_screen(&mut self, screen: ScreenKind) {
        self.graphics_placements
            .retain(|(placement_screen, _, _, _)| *placement_screen != screen);
    }

    /// Returns the active screen's inclusive zero-based vertical scrolling margins.
    pub fn vertical_scrolling_margins(&self) -> VerticalScrollingMargins {
        self.screen.vertical_scrolling_margins()
    }

    /// Returns the number of replies waiting for caller consumption.
    pub const fn pending_reply_count(&self) -> usize {
        self.pending_replies.len()
    }

    /// Removes and returns the oldest pending terminal reply.
    pub fn take_reply(&mut self) -> Option<TerminalReply> {
        self.pending_replies.pop()
    }

    /// Updates the host-configured foreground and background reported by OSC 10/11 queries.
    pub fn set_default_colors(&mut self, foreground: [u8; 3], background: [u8; 3]) {
        self.default_foreground = foreground;
        self.default_background = background;
    }

    /// Updates the host-configured ANSI palette reported by OSC 4 queries for indexes 0–15.
    pub fn set_ansi_colors(&mut self, ansi_colors: [[u8; 3]; 16]) {
        self.ansi_colors = ansi_colors;
    }

    pub(crate) fn request_indexed_color(&mut self, index: u8, bell_terminated: bool) {
        let rgb = self
            .ansi_colors
            .get(usize::from(index))
            .copied()
            .unwrap_or_else(|| default_indexed_color(index));
        self.pending_replies.push(TerminalReply::IndexedColor {
            index,
            rgb,
            bell_terminated,
        });
    }

    pub(crate) fn request_default_color(
        &mut self,
        channel: DefaultColorChannel,
        bell_terminated: bool,
    ) {
        let rgb = match channel {
            DefaultColorChannel::Foreground => self.default_foreground,
            DefaultColorChannel::Background => self.default_background,
        };
        self.pending_replies.push(TerminalReply::DefaultColor {
            channel,
            rgb,
            bell_terminated,
        });
    }

    /// Queues the conservative primary Device Attributes response.
    ///
    /// Returns `false` without replacing an older reply when the fixed-capacity
    /// reply queue is full.
    #[must_use]
    pub fn request_primary_device_attributes(&mut self) -> bool {
        self.pending_replies
            .push(TerminalReply::PrimaryDeviceAttributes)
    }

    /// Queues the conservative fixed secondary Device Attributes response.
    ///
    /// Returns `false` without replacing an older reply when the fixed-capacity
    /// reply queue is full.
    #[must_use]
    pub fn request_secondary_device_attributes(&mut self) -> bool {
        self.pending_replies
            .push(TerminalReply::SecondaryDeviceAttributes)
    }

    /// Queues the fixed ANSI terminal-status response.
    ///
    /// Returns `false` without replacing an older reply when the fixed-capacity
    /// reply queue is full.
    #[must_use]
    pub fn request_terminal_status(&mut self) -> bool {
        self.pending_replies.push(TerminalReply::TerminalStatus)
    }

    /// Queues a cursor-position report, relative to the top margin under DECOM.
    ///
    /// The reply captures one-based coordinates at request time. It returns
    /// `false` without changing terminal state when the fixed-capacity reply
    /// queue is full.
    #[must_use]
    pub fn request_cursor_position_report(&mut self) -> bool {
        let cursor = self.cursor();
        let origin = if self.terminal_modes.origin() {
            self.vertical_scrolling_margins().top()
        } else {
            0
        };
        let row = u16::try_from(cursor.row().saturating_sub(origin) + 1)
            .expect("validated terminal dimensions fit cursor-position reply coordinates");
        let column = u16::try_from(cursor.column() + 1)
            .expect("validated terminal dimensions fit cursor-position reply coordinates");
        self.pending_replies
            .push(TerminalReply::CursorPosition { row, column })
    }

    /// Replaces the vertical scrolling margins when they are valid for the screen.
    ///
    /// A successful update homes the cursor at the current mode origin and cancels
    /// delayed wrap. Invalid input leaves all terminal state unchanged. The
    /// representation permits a one-row region so one-row screens remain valid.
    pub fn set_vertical_scrolling_margins(&mut self, top: usize, bottom: usize) -> bool {
        let Some(margins) = VerticalScrollingMargins::new(top, bottom, self.dimensions().rows())
        else {
            return false;
        };

        self.screen.set_vertical_scrolling_margins(margins);
        self.move_cursor(CursorMovement::Position { row: 0, column: 0 });
        self.screen.set_wrap_pending(false);
        true
    }

    /// Enables or disables DECOM, homing the cursor even on repeated requests.
    pub fn set_origin_mode(&mut self, enabled: bool) {
        self.grapheme_anchor = None;
        self.terminal_modes.set_origin(enabled);
        self.move_cursor(CursorMovement::Position { row: 0, column: 0 });
    }

    /// Moves the cursor to an in-bounds absolute zero-based coordinate.
    pub fn set_cursor_position(
        &mut self,
        row: usize,
        column: usize,
    ) -> Result<(), crate::CursorError> {
        let result = self.screen.set_cursor_position(row, column);
        if result.is_ok() {
            self.grapheme_anchor = None;
            self.screen.set_wrap_pending(false);
        }
        result
    }

    /// Applies cursor movement within screen bounds, or active margins under DECOM.
    pub fn move_cursor(&mut self, movement: CursorMovement) {
        self.grapheme_anchor = None;
        let cursor = self.cursor();
        let dimensions = self.dimensions();
        let (minimum_row, maximum_row) = if self.terminal_modes.origin() {
            let margins = self.vertical_scrolling_margins();
            (margins.top(), margins.bottom())
        } else {
            (0, dimensions.rows() - 1)
        };
        let maximum_column = dimensions.columns() - 1;
        let (row, column) = match movement {
            CursorMovement::Up(amount) => (
                cursor
                    .row()
                    .saturating_sub(amount)
                    .clamp(minimum_row, maximum_row),
                cursor.column(),
            ),
            CursorMovement::Down(amount) => (
                cursor
                    .row()
                    .saturating_add(amount)
                    .clamp(minimum_row, maximum_row),
                cursor.column(),
            ),
            CursorMovement::Forward(amount) => (
                cursor.row(),
                cursor.column().saturating_add(amount).min(maximum_column),
            ),
            CursorMovement::Backward(amount) => {
                (cursor.row(), cursor.column().saturating_sub(amount))
            }
            CursorMovement::Position { row, column } => (
                row.saturating_add(minimum_row).min(maximum_row),
                column.min(maximum_column),
            ),
            CursorMovement::HorizontalAbsolute(column) => {
                (cursor.row(), column.min(maximum_column))
            }
            CursorMovement::VerticalAbsolute(row) => (
                row.saturating_add(minimum_row).min(maximum_row),
                cursor.column(),
            ),
        };

        self.screen
            .set_cursor_position(row, column)
            .expect("clamped semantic cursor position is always in bounds");
        self.screen.set_wrap_pending(false);
    }

    /// Moves down by a bounded count and returns to the first column without scrolling.
    ///
    /// This is CNL-style explicit cursor positioning, not NEL: it uses the
    /// screen bounds, or active margins under DECOM. Zero is
    /// normalized to one for callers using terminal control-function counts.
    pub fn cursor_next_line(&mut self, rows: usize) {
        self.move_cursor(CursorMovement::Down(rows.max(1)));
        self.carriage_return();
    }

    /// Moves up by a bounded count and returns to the first column without scrolling.
    ///
    /// This is CPL-style explicit cursor positioning, not RI: it uses the
    /// screen bounds, or active margins under DECOM. Zero is
    /// normalized to one for callers using terminal control-function counts.
    pub fn cursor_previous_line(&mut self, rows: usize) {
        self.move_cursor(CursorMovement::Up(rows.max(1)));
        self.carriage_return();
    }

    /// Prints one Unicode scalar, extending the previous grapheme when possible.
    ///
    /// Grapheme components attach before resolving delayed wrap. Width changes
    /// update the cursor and occupancy together. Unattached width-zero scalars
    /// are ignored. A two-cell character that cannot fit at the right
    /// margin wraps before writing only when auto-wrap is enabled; otherwise it
    /// is ignored without changing the grid or cursor.
    pub fn print_character(&mut self, character: char) -> Result<(), PrintError> {
        let character = self.character_sets.translate(character);
        if let Some(stats) = self.screen.throughput_mut() {
            stats.prints += 1;
        }
        let mut width = match PrintableWidth::classify(character) {
            Ok(width) => width,
            Err(error) => {
                self.grapheme_anchor = None;
                return Err(error);
            }
        };
        // Ordinary ASCII never visits segmentation or UTF-8 scratch storage.
        if !(character.is_ascii() && self.grapheme_ascii)
            && self.extend_grapheme(character, width == PrintableWidth::Zero)?
        {
            return Ok(());
        }
        let narrow_wide = width == PrintableWidth::Two && self.dimensions().columns() == 1;
        if narrow_wide {
            width = PrintableWidth::One;
        }
        if width == PrintableWidth::Zero {
            self.grapheme_anchor = None;
            return Ok(());
        }

        if self.screen.wrap_pending() {
            self.wrap_before_print();
        }

        let cursor = self.cursor();
        let columns = self.dimensions().columns();
        if width == PrintableWidth::Two && cursor.column() + 1 >= columns {
            if self.terminal_modes.auto_wrap() == AutoWrapMode::Disabled {
                self.grapheme_anchor = None;
                return Ok(());
            }
            self.wrap_before_print();
        }

        let cursor = self.cursor();
        match (self.terminal_modes.character_insertion(), width) {
            (CharacterInsertionMode::Replace, PrintableWidth::One) => self.screen.write_single(
                cursor.row(),
                cursor.column(),
                character,
                self.current_rendition,
            ),
            (CharacterInsertionMode::Replace, PrintableWidth::Two) => self.screen.write_wide(
                cursor.row(),
                cursor.column(),
                character,
                self.current_rendition,
            ),
            (CharacterInsertionMode::Insert, PrintableWidth::One) => self.screen.insert_cells(
                cursor.row(),
                cursor.column(),
                1,
                Cell::new(character, self.current_rendition),
            ),
            (CharacterInsertionMode::Insert, PrintableWidth::Two) => self.screen.insert_wide(
                cursor.row(),
                cursor.column(),
                character,
                self.current_rendition,
            ),
            (_, PrintableWidth::Zero) => unreachable!("width-zero output returns before writing"),
        }
        if let Some(cell) = self
            .screen
            .cell_mut_for_target(cursor.row(), cursor.column())
        {
            cell.set_target_id(self.current_target);
            if narrow_wide {
                cell.mark_narrow_wide();
            }
        }

        let final_column = columns - 1;
        if width == PrintableWidth::Two && cursor.column() + 1 == final_column {
            self.screen.move_cursor(0, 1);
            self.screen
                .set_wrap_pending(self.terminal_modes.auto_wrap() == AutoWrapMode::Enabled);
        } else if width == PrintableWidth::Two {
            self.screen.move_cursor(0, 2);
        } else if cursor.column() < final_column {
            self.screen.move_cursor(0, 1);
        } else {
            self.screen
                .set_wrap_pending(self.terminal_modes.auto_wrap() == AutoWrapMode::Enabled);
        }

        self.grapheme_anchor = Some(cursor);
        self.grapheme_ascii = character.is_ascii();
        Ok(())
    }

    /// Inserts blank cells using the current background from the cursor through the final column.
    ///
    /// The count is normalized so zero inserts one cell, then clamped by the
    /// bounded grid width. This explicit current-row editing operation preserves
    /// the cursor but cancels delayed wrap, matching erase and other cursor edits.
    pub fn insert_characters(&mut self, count: usize) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let cursor = self.cursor();
        self.screen
            .insert_cells(cursor.row(), cursor.column(), count.max(1), blank);
        self.screen.set_wrap_pending(false);
    }

    /// Deletes cells from the cursor through the final column.
    ///
    /// The count is normalized so zero deletes one cell, then clamped by the
    /// bounded grid width. This explicit current-row editing operation preserves
    /// the cursor but cancels delayed wrap, matching ICH and erase.
    pub fn delete_characters(&mut self, count: usize) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let cursor = self.cursor();
        self.screen
            .delete_cells(cursor.row(), cursor.column(), count.max(1), blank);
        self.screen.set_wrap_pending(false);
    }

    /// Erases cells using the current background beginning at the cursor without shifting cells.
    ///
    /// The count is normalized so zero erases one cell, then clamped by the
    /// bounded current-row suffix. This explicit current-row editing operation
    /// preserves the cursor but cancels delayed wrap, matching existing erase,
    /// ICH, and DCH behavior.
    pub fn erase_characters(&mut self, count: usize) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let cursor = self.cursor();
        let columns = self.dimensions().columns();
        let start = cursor.row() * columns + cursor.column();
        let width = count.max(1).min(columns - cursor.column());
        self.screen.erase_cells(start, start + width, blank);
        self.screen.set_wrap_pending(false);
    }

    /// Moves the cursor to the first column of its current row.
    pub fn carriage_return(&mut self) {
        self.grapheme_anchor = None;
        if let Some(stats) = self.screen.throughput_mut() {
            stats.carriage_returns += 1;
            stats.transition_moves += 1;
        }
        let row = self.cursor().row();
        self.screen
            .set_cursor_position(row, 0)
            .expect("first column is always in bounds");
        self.screen.set_wrap_pending(false);
    }

    /// Moves down one row, scrolling the active region at its bottom margin.
    ///
    /// At the bottom scrolling margin, only the active region scrolls. On
    /// Primary, a full-screen scroll captures the displaced top row as history;
    /// Alternate scrolls without history. The cursor column and any
    /// delayed-wrap condition are unchanged.
    pub fn line_feed(&mut self) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let started = self
            .screen
            .throughput_stats()
            .map(|_| std::time::Instant::now());
        let cursor = self.cursor();
        let margins = self.screen.vertical_scrolling_margins();
        if cursor.row() == margins.bottom() {
            self.screen.scroll_region_up(margins, 1, blank);
        } else if cursor.row() + 1 < self.dimensions().rows() {
            self.screen.move_cursor(1, 0);
        }
        let moved = self.cursor() != cursor;
        if let Some(stats) = self.screen.throughput_mut() {
            stats.line_feeds += 1;
            stats.transition_moves += u64::from(moved);
            stats.line_feed += started.unwrap().elapsed();
        }
    }

    /// Advances one row, scrolling the active region at its bottom margin.
    ///
    /// Outside the scrolling region, movement remains bounded by the screen and
    /// never scrolls. The cursor column is preserved and delayed wrap is cancelled.
    pub fn index(&mut self) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let cursor_row = self.cursor().row();
        let margins = self.screen.vertical_scrolling_margins();
        if cursor_row == margins.bottom() {
            self.screen.scroll_region_up(margins, 1, blank);
        } else if cursor_row + 1 < self.dimensions().rows() {
            self.screen.move_cursor(1, 0);
        }
        self.screen.set_wrap_pending(false);
    }

    /// Moves up one row, scrolling the active region at its top margin.
    ///
    /// Outside the scrolling region, movement remains bounded by the screen and
    /// never scrolls. The cursor column is preserved and delayed wrap is cancelled.
    pub fn reverse_index(&mut self) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let cursor_row = self.cursor().row();
        let margins = self.screen.vertical_scrolling_margins();
        if cursor_row == margins.top() {
            self.screen.scroll_region_down(margins, 1, blank);
        } else if cursor_row > 0 {
            self.screen.move_cursor(-1, 0);
        }
        self.screen.set_wrap_pending(false);
    }

    /// Advances one row using index semantics and returns to the first column.
    pub fn next_line(&mut self) {
        self.index();
        self.carriage_return();
    }

    /// Scrolls the active vertical scrolling region upward without moving the cursor.
    ///
    /// The count is clamped to the region height. Newly exposed rows use the
    /// current background color. Current rendition and delayed wrap are
    /// preserved. A full-screen Primary `SU` is deliberate terminal scrolling
    /// and captures each displaced top row; restricted regions do not.
    pub fn scroll_up(&mut self, rows: usize) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let margins = self.screen.vertical_scrolling_margins();
        self.screen.scroll_region_up(margins, rows, blank);
    }

    /// Scrolls the active vertical scrolling region downward without moving the cursor.
    ///
    /// The count is clamped to the region height. Newly exposed rows use the
    /// current background color. Current rendition and delayed wrap are
    /// preserved.
    pub fn scroll_down(&mut self, rows: usize) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let margins = self.screen.vertical_scrolling_margins();
        self.screen.scroll_region_down(margins, rows, blank);
    }

    /// Inserts blank lines from the cursor through the bottom active margin.
    ///
    /// This is a no-op when the cursor is outside the active scrolling region.
    /// The bounded subregion keeps rows above the cursor unchanged; its count
    /// is clamped and exposed rows use current background colors. Delayed
    /// wrap is preserved because this operation does not move the cursor.
    pub fn insert_lines(&mut self, rows: usize) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let cursor_row = self.cursor().row();
        let margins = self.screen.vertical_scrolling_margins();
        if cursor_row < margins.top() || cursor_row > margins.bottom() {
            return;
        }

        let affected =
            VerticalScrollingMargins::new(cursor_row, margins.bottom(), self.dimensions().rows())
                .expect("cursor and active bottom margin define an in-bounds subregion");
        self.screen.scroll_region_down(affected, rows, blank);
    }

    /// Deletes lines from the cursor through the bottom active margin.
    ///
    /// This is a no-op when the cursor is outside the active scrolling region.
    /// The bounded subregion keeps rows above the cursor unchanged; its count
    /// is clamped and exposed rows use current background colors. Delayed
    /// wrap is preserved because this operation does not move the cursor.
    pub fn delete_lines(&mut self, rows: usize) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let cursor_row = self.cursor().row();
        let margins = self.screen.vertical_scrolling_margins();
        if cursor_row < margins.top() || cursor_row > margins.bottom() {
            return;
        }

        let affected =
            VerticalScrollingMargins::new(cursor_row, margins.bottom(), self.dimensions().rows())
                .expect("cursor and active bottom margin define an in-bounds subregion");
        self.screen
            .scroll_region_up_without_history(affected, rows, blank);
    }

    /// Moves left one column without erasing and without reverse wrapping.
    pub fn backspace(&mut self) {
        self.grapheme_anchor = None;
        if self.cursor().column() > 0 {
            self.screen.move_cursor(0, -1);
            self.screen.set_wrap_pending(false);
        }
    }

    /// Moves to the next horizontal tab stop or the final column.
    ///
    /// A stop at the current column is skipped. The operation changes neither
    /// cells nor modes and cancels any delayed right-margin wrap.
    pub fn horizontal_tab(&mut self) {
        self.grapheme_anchor = None;
        let cursor = self.cursor();
        let final_column = self.dimensions().columns() - 1;
        let column = self
            .horizontal_tab_stops
            .next_after(cursor.column())
            .unwrap_or(final_column);
        self.screen
            .set_cursor_position(cursor.row(), column)
            .expect("tab target is always in bounds");
        self.screen.set_wrap_pending(false);
    }

    /// Returns whether an in-bounds zero-based column has a horizontal tab stop.
    pub fn has_horizontal_tab_stop(&self, column: usize) -> bool {
        self.horizontal_tab_stops.has(column)
    }

    /// Sets a horizontal tab stop at the current cursor column.
    pub fn set_horizontal_tab_stop(&mut self) {
        self.horizontal_tab_stops.set(self.cursor().column());
    }

    /// Clears the horizontal tab stop at the current cursor column.
    pub fn clear_horizontal_tab_stop(&mut self) {
        self.horizontal_tab_stops.clear(self.cursor().column());
    }

    /// Clears all horizontal tab stops.
    pub fn clear_all_horizontal_tab_stops(&mut self) {
        self.horizontal_tab_stops.clear_all();
    }

    /// Clears every active-screen cell without moving the cursor.
    pub fn clear_screen(&mut self) {
        self.grapheme_anchor = None;
        self.erase_graphics_cells(0, self.dimensions().cell_count());
        self.screen.clear();
        self.screen.set_wrap_pending(false);
    }

    /// Erases cells using the current background in the selected region without moving the cursor.
    pub fn erase(&mut self, region: EraseRegion, direction: EraseDirection) {
        self.grapheme_anchor = None;
        let blank = Cell::blank(self.current_rendition.background());
        let cursor = self.cursor();
        let columns = self.dimensions().columns();
        let cursor_index = cursor.row() * columns + cursor.column();
        let (region_start, region_end) = match region {
            EraseRegion::Display => (0, self.dimensions().cell_count()),
            EraseRegion::Line => {
                let start = cursor.row() * columns;
                (start, start + columns)
            }
        };
        let (start, end) = match direction {
            EraseDirection::CursorToEnd => (cursor_index, region_end),
            EraseDirection::StartToCursor => (region_start, cursor_index + 1),
            EraseDirection::EntireRegion => (region_start, region_end),
        };

        self.screen.erase_cells(start, end, blank);
        self.erase_graphics_cells(start, end);
        self.screen.set_wrap_pending(false);
    }

    /// Resizes both independent screen buffers and shared horizontal tab stops.
    ///
    /// Existing stops in surviving columns are preserved. Stops beyond a
    /// shrunken width are discarded, while newly exposed columns receive the
    /// conventional default stops. Primary reflows complete logical lines and
    /// maps cursor, selection, viewport and saved position; Alternate preserves
    /// the rectangular intersection. Changed sizes reset both screens' margins.
    /// An unchanged size is a no-op, including delayed wrap and selection.
    pub fn resize(&mut self, dimensions: TerminalDimensions) {
        if self.dimensions() == dimensions {
            return;
        }
        self.grapheme_anchor = None;
        self.cancel_detection();
        // A width change reflows logical lines and invalidates physical row marks.
        if dimensions.columns() != self.dimensions().columns() {
            self.prompt_rows.clear();
            self.command_output_start = None;
        }
        self.screen.resize_all(
            dimensions,
            &mut self.selection,
            self.terminal_modes.auto_wrap() == AutoWrapMode::Enabled,
        );
        self.reconcile_copy_mode();
        self.horizontal_tab_stops.resize(dimensions.columns());
    }

    /// Returns the current rendition copied into newly printed cells.
    pub const fn current_rendition(&self) -> &CellAttributes {
        &self.current_rendition
    }

    /// Restores the complete current rendition to documented defaults.
    pub fn reset_rendition(&mut self) {
        self.current_rendition = CellAttributes::default();
    }

    /// Sets the current text intensity.
    pub fn set_text_intensity(&mut self, intensity: TextIntensity) {
        self.current_rendition.set_intensity(intensity);
    }

    /// Controls SGR conceal without changing stored text or selection data.
    pub fn set_concealed(&mut self, concealed: bool) {
        self.current_rendition.set_concealed(concealed);
    }

    /// Controls SGR strike-through.
    pub fn set_strikethrough(&mut self, strikethrough: bool) {
        self.current_rendition.set_strikethrough(strikethrough);
    }

    /// Sets the current italic style.
    pub fn set_italic_style(&mut self, italic: ItalicStyle) {
        self.current_rendition.set_italic(italic);
    }

    /// Sets the current underline style.
    pub fn set_underline_style(&mut self, underline: UnderlineStyle) {
        self.current_rendition.set_underline(underline);
    }

    /// Sets the current underline decoration color.
    pub fn set_underline_color(&mut self, underline_color: CellColor) {
        self.current_rendition.set_underline_color(underline_color);
    }

    /// Sets whether current output uses inverse video.
    pub fn set_inverse_video(&mut self, inverse: InverseVideo) {
        self.current_rendition.set_inverse(inverse);
    }

    /// Sets the current foreground color.
    pub fn set_foreground_color(&mut self, foreground: CellColor) {
        self.current_rendition.set_foreground(foreground);
    }

    /// Sets the current background color.
    pub fn set_background_color(&mut self, background: CellColor) {
        self.current_rendition.set_background(background);
    }

    /// Returns read-only terminal-global modes.
    pub const fn terminal_modes(&self) -> &TerminalModes {
        &self.terminal_modes
    }

    /// Sets whether the cursor is visible.
    pub fn set_cursor_visibility(&mut self, visibility: CursorVisibility) {
        self.terminal_modes.set_cursor_visibility(visibility);
    }

    /// Returns the effective cursor outline and blink preference.
    pub const fn cursor_style(&self) -> crate::CursorStyle {
        self.cursor_style
    }

    /// Sets configuration defaults, preserving an active application override.
    pub fn set_cursor_style_default(&mut self, style: crate::CursorStyle) {
        self.cursor_style_default = style;
        if !self.cursor_style_overridden {
            self.cursor_style = style;
        }
    }

    /// Applies a DECSCUSR request until a terminal reset restores configuration defaults.
    pub fn set_cursor_style_from_application(&mut self, style: crate::CursorStyle) {
        self.cursor_style = style;
        self.cursor_style_overridden = true;
    }

    /// Restores the configured cursor style when an application requests its default.
    pub fn reset_cursor_style_from_application(&mut self) {
        self.cursor_style = self.cursor_style_default;
        self.cursor_style_overridden = false;
    }

    /// Sets the right-margin wrapping behavior.
    pub fn set_auto_wrap(&mut self, auto_wrap: AutoWrapMode) {
        self.grapheme_anchor = None;
        self.terminal_modes.set_auto_wrap(auto_wrap);
        if auto_wrap == AutoWrapMode::Disabled {
            self.screen.set_wrap_pending(false);
        }
    }

    /// Sets whether new characters replace or insert before existing cells.
    pub fn set_character_insertion(&mut self, insertion: CharacterInsertionMode) {
        self.grapheme_anchor = None;
        self.terminal_modes.set_character_insertion(insertion);
    }

    /// Returns read-only input-related modes.
    pub const fn input_modes(&self) -> &InputModes {
        &self.input_modes
    }

    /// Sets how a future input encoder should encode cursor keys.
    pub fn set_cursor_key_mode(&mut self, cursor_keys: CursorKeyMode) {
        self.input_modes.set_cursor_keys(cursor_keys);
    }

    /// Returns whether alternate-screen wheel motion is translated to cursor keys.
    pub const fn alternate_scroll(&self) -> bool {
        self.input_modes.alternate_scroll()
    }

    /// Sets DEC private mode 1007.
    pub fn set_alternate_scroll(&mut self, enabled: bool) {
        self.input_modes.set_alternate_scroll(enabled);
    }

    /// Queues the current DEC private mode 1007 status.
    #[must_use]
    pub fn request_alternate_scroll_status(&mut self) -> bool {
        self.pending_replies
            .push(crate::TerminalReply::AlternateScrollStatus {
                enabled: self.alternate_scroll(),
            })
    }

    /// Queues the reset DEC private mode 2026 status reported outside synchronization.
    pub(crate) fn request_synchronized_update_status(&mut self) {
        self.pending_replies
            .push(crate::TerminalReply::SynchronizedUpdateStatus);
    }

    /// Updates terminal-requested focus reporting.
    pub fn set_focus_reporting(&mut self, enabled: bool) {
        self.input_modes.set_focus_reporting(enabled);
    }

    /// Updates terminal-requested bracketed paste.
    pub fn set_bracketed_paste(&mut self, enabled: bool) {
        if enabled != self.input_modes.bracketed_paste() {
            self.paste_transition(enabled);
        }
        self.input_modes.set_bracketed_paste(enabled);
    }

    /// Updates the independent mouse tracking requests.
    pub fn set_mouse_press_tracking(&mut self, enabled: bool) {
        self.input_modes.set_mouse_press(enabled);
    }
    pub fn set_mouse_drag_tracking(&mut self, enabled: bool) {
        self.input_modes.set_mouse_drag(enabled);
    }
    pub fn set_mouse_any_tracking(&mut self, enabled: bool) {
        self.input_modes.set_mouse_any(enabled);
    }
    pub fn set_mouse_encoding(&mut self, encoding: MouseEncoding) {
        self.input_modes.set_mouse_encoding(encoding);
    }

    /// Restores this project-owned model to its initial state at the current dimensions.
    ///
    /// This clears the active screen, moves the cursor to `(0, 0)`, and restores all
    /// supported terminal and input modes to their documented defaults. Dimensions,
    /// host-configured defaults, and already-generated pending replies are preserved.
    /// This is not an implementation of DECSTR or RIS.
    pub fn reset(&mut self) {
        let keyboard_generation = self.keyboard_generation.wrapping_add(1);
        let cursor_style_default = self.cursor_style_default;
        let default_foreground = self.default_foreground;
        let default_background = self.default_background;
        let ansi_colors = self.ansi_colors;
        let pending_replies = std::mem::take(&mut self.pending_replies);
        *self = Self::new(self.dimensions());
        self.keyboard_generation = keyboard_generation;
        self.set_cursor_style_default(cursor_style_default);
        self.set_default_colors(default_foreground, default_background);
        self.set_ansi_colors(ansi_colors);
        self.pending_replies = pending_replies;
    }

    /// DECSTR resets supported DEC presentation state without erasing either
    /// buffer, history, selection, tab stops, or moving the active cursor.
    /// Auto-wrap returns to the emulator's enabled startup default.
    pub fn soft_reset(&mut self) {
        self.cancel_detection();
        self.grapheme_anchor = None;
        self.terminal_modes = TerminalModes::default();
        self.cursor_style = self.cursor_style_default;
        self.cursor_style_overridden = false;
        self.input_modes.set_cursor_keys(CursorKeyMode::Normal);
        self.input_modes.set_alternate_scroll(false);
        self.keyboard_reporting_stacks = Default::default();
        self.sync_keyboard_reporting();
        self.current_rendition = CellAttributes::default();
        self.character_sets = CharacterSets::default();
        self.current_target = None;
        self.screen
            .set_vertical_scrolling_margins(VerticalScrollingMargins::full_screen(
                self.dimensions().rows(),
            ));
        self.screen.set_wrap_pending(false);
        self.screen.reset_saved_cursor();
    }

    /// RIS clears both screens/history and restores startup state. Host title
    /// and directory metadata and replies already generated remain available.
    pub fn hard_reset(&mut self) {
        let title = self.shell_title.take();
        let directory = self.working_directory_uri.take();
        let title_version = self.shell_title_version;
        let prompt_version = self.shell_prompt_version;
        let cursor_style_default = self.cursor_style_default;
        self.reset();
        self.set_cursor_style_default(cursor_style_default);
        self.shell_title = title;
        self.working_directory_uri = directory;
        self.shell_title_version = title_version;
        self.shell_prompt_version = prompt_version;
    }

    fn extend_grapheme(&mut self, character: char, width_zero: bool) -> Result<bool, PrintError> {
        let cursor = self.cursor();
        let legacy_column = if self.screen.wrap_pending()
            || self
                .screen
                .cell(cursor.row(), cursor.column())
                .is_some_and(|cell| cell.is_wide_continuation())
        {
            Some(cursor.column())
        } else {
            cursor.column().checked_sub(1)
        };
        let anchor = if let Some(anchor) = self.grapheme_anchor {
            anchor
        } else if width_zero {
            let Some(mut column) = legacy_column else {
                return Ok(false);
            };
            if self
                .screen
                .cell(cursor.row(), column)
                .is_some_and(|cell| cell.is_wide_continuation())
            {
                column = column.saturating_sub(1);
            }
            let mut anchor = cursor;
            anchor
                .set_position(cursor.row(), column, self.dimensions())
                .expect("bounded attachment");
            anchor
        } else {
            return Ok(false);
        };
        let mut cell = *self
            .screen
            .cell(anchor.row(), anchor.column())
            .expect("live grapheme anchor");
        if !cell.has_printable_base() || cell.is_wide_continuation() {
            return Ok(false);
        }
        let Some(width) = crate::grapheme::extended_width(&cell, character) else {
            return Ok(false);
        };
        if !(1..=2).contains(&width) {
            return Err(PrintError::UnsupportedCharacter(character));
        }
        cell.append_combining_mark(character)
            .map_err(|()| PrintError::CombiningMarkOverflow(character))?;
        let old_width = cell.reflow_width();
        if width == old_width {
            *self
                .screen
                .cell_mut_for_target(anchor.row(), anchor.column())
                .unwrap() = cell;
            self.grapheme_ascii = false;
            return Ok(true);
        }
        // Legacy zero-width attachment after cursor positioning must not move
        // that cursor or retroactively change a different cell's footprint.
        if self.grapheme_anchor.is_none() {
            return Ok(true);
        }
        let columns = self.dimensions().columns();
        let old_columns = old_width.min(columns);
        let new_columns = width.min(columns);
        let blank = Cell::blank(cell.attributes().background());
        let (row, column) = if anchor.column() + new_columns > columns {
            if self.terminal_modes.auto_wrap() == AutoWrapMode::Disabled {
                return Err(PrintError::UnsupportedCharacter(character));
            }
            // The previously displayed narrow base moves with its new tail.
            let start = anchor.row() * columns + anchor.column();
            self.screen.erase_cells(start, start + old_columns, blank);
            self.screen.set_wrap_pending(false);
            self.screen
                .set_cursor_position(anchor.row(), anchor.column())
                .unwrap();
            self.wrap_before_print();
            if self.terminal_modes.character_insertion() == CharacterInsertionMode::Insert {
                let row = self.cursor().row();
                self.screen.insert_cells(row, 0, new_columns, blank);
            }
            (self.cursor().row(), 0)
        } else {
            if self.terminal_modes.character_insertion() == CharacterInsertionMode::Insert {
                if new_columns > old_columns {
                    self.screen.insert_cells(
                        anchor.row(),
                        anchor.column() + old_columns,
                        new_columns - old_columns,
                        blank,
                    );
                } else if old_columns > new_columns {
                    self.screen.delete_cells(
                        anchor.row(),
                        anchor.column() + new_columns,
                        old_columns - new_columns,
                        blank,
                    );
                }
            }
            (anchor.row(), anchor.column())
        };
        self.screen
            .write_grapheme(row, column, cell.with_grapheme_width(width, columns));
        self.screen
            .set_cursor_position(row, (column + new_columns).min(columns - 1))
            .unwrap();
        self.screen.set_wrap_pending(
            column + new_columns == columns
                && self.terminal_modes.auto_wrap() == AutoWrapMode::Enabled,
        );
        let mut anchor = self.cursor();
        anchor.set_position(row, column, self.dimensions()).unwrap();
        self.grapheme_anchor = Some(anchor);
        self.grapheme_ascii = false;
        Ok(true)
    }

    fn wrap_before_print(&mut self) {
        let row = self.cursor().row();
        let column = self.cursor().column();
        let columns = if self.screen.wrap_pending() {
            self.dimensions().columns()
        } else if self
            .screen
            .cell(row, column)
            .is_some_and(|cell| cell.is_wide_continuation())
        {
            column + 1
        } else {
            column
        };
        self.screen.mark_row_wrapped(row, columns);
        debug_assert_eq!(
            self.terminal_modes.auto_wrap(),
            AutoWrapMode::Enabled,
            "pending wrap is cleared when auto-wrap is disabled"
        );

        self.line_feed();
        self.carriage_return();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cell, CellAttributes};

    #[test]
    fn reset_clears_existing_screen_content() {
        let dimensions = TerminalDimensions::new(2, 2).unwrap();
        let mut state = TerminalState::new(dimensions);
        *state.screen.cell_mut(1, 1).unwrap() = Cell::new('x', CellAttributes::default());

        state.reset();

        assert_eq!(state.screen.cell(1, 1), Some(&Cell::default()));
    }

    #[test]
    fn clear_screen_clears_owned_screen_content() {
        let dimensions = TerminalDimensions::new(2, 2).unwrap();
        let mut state = TerminalState::new(dimensions);
        *state.screen.cell_mut(0, 1).unwrap() = Cell::new('x', CellAttributes::default());

        state.clear_screen();

        assert_eq!(state.screen.cell(0, 1), Some(&Cell::default()));
    }

    #[test]
    fn resize_preserves_overlap_and_blanks_new_cells_through_facade() {
        let mut state = TerminalState::new(TerminalDimensions::new(2, 1).unwrap());
        *state.screen.cell_mut(0, 1).unwrap() = Cell::new('x', CellAttributes::default());

        state.resize(TerminalDimensions::new(3, 2).unwrap());

        assert_eq!(state.screen.cell(0, 1).unwrap().character(), 'x');
        assert_eq!(state.screen.cell(1, 2), Some(&Cell::default()));
    }
}
