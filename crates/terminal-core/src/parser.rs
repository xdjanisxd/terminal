use std::time::{Duration, Instant};
use std::{error::Error, fmt};

use crate::GraphicsImage;
use crate::graphics::GraphicsPlacementSpec;
use crate::kitty_codec::{KittyCodec, KittyCommand, PlacementSpec, TransmitAction};
use crate::{
    AutoWrapMode, CellColor, CharacterInsertionMode, CursorKeyMode, CursorMovement,
    CursorVisibility, DefaultColorChannel, EraseDirection, EraseRegion, InverseVideo, ItalicStyle,
    MouseEncoding, PrintError, TerminalState, TextIntensity, UnderlineStyle,
};

// Compile vte without its std feature so OSC buffering uses its fixed-capacity
// ArrayVec instead of an unbounded Vec. Unsupported OSC data beyond this limit
// is discarded by vte. Reject saturated dispatches below rather than applying
// a prefix which may have been truncated by either of vte's OSC limits.
const MAX_OSC_BYTES: usize = 1024;
// vte 0.15's fixed parameter capacity (not exposed by its public API).
const MAX_OSC_PARAMS: usize = 16;
const MAX_INDEXED_COLOR_QUERIES: usize = (MAX_OSC_PARAMS - 1) / 2;
pub const MAX_OSC52_DECODED_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Osc52Policy {
    #[default]
    Deny,
    AllowWrite,
}
const APPLICATION_CURSOR_KEYS_MODE: u16 = 1;
const ALTERNATE_SCREEN_MODE: u16 = 47;
const ALTERNATE_SCREEN_CLEAR_MODE: u16 = 1047;
const ALTERNATE_SCREEN_SAVE_RESTORE_MODE: u16 = 1049;
const INSERT_REPLACE_MODE: u16 = 4;
const ORIGIN_MODE: u16 = 6;
const AUTO_WRAP_MODE: u16 = 7;
const CURSOR_VISIBILITY_MODE: u16 = 25;
const MOUSE_PRESS_MODE: u16 = 1000;
const MOUSE_DRAG_MODE: u16 = 1002;
const MOUSE_ANY_MODE: u16 = 1003;
const ALTERNATE_SCROLL_MODE: u16 = 1007;
const FOCUS_REPORTING_MODE: u16 = 1004;
const SGR_MOUSE_MODE: u16 = 1006;
const BRACKETED_PASTE_MODE: u16 = 2004;
const SYNCHRONIZED_UPDATE_MODE: u16 = 2026;
const SYNCHRONIZED_UPDATE_TIMEOUT: Duration = Duration::from_millis(150);
const MAX_SYNCHRONIZED_UPDATE_BYTES: usize = 2 * 1024 * 1024;
const CLEAR_CURRENT_TAB_STOP: u16 = 0;
const CLEAR_ALL_TAB_STOPS: u16 = 3;

#[derive(Clone, Copy)]
enum ExtendedColorChannel {
    Foreground,
    Background,
    Underline,
}

enum ColorQuery {
    Default(DefaultColorChannel),
    Indexed([Option<u8>; MAX_INDEXED_COLOR_QUERIES]),
}

impl ColorQuery {
    fn parse(params: &[&[u8]]) -> Option<Self> {
        match params {
            [b"10", b"?"] => Some(Self::Default(DefaultColorChannel::Foreground)),
            [b"11", b"?"] => Some(Self::Default(DefaultColorChannel::Background)),
            [b"4", pairs @ ..] => {
                let (pairs, remainder) = pairs.as_chunks::<2>();
                if !remainder.is_empty() {
                    return None;
                }
                let mut indices = [None; MAX_INDEXED_COLOR_QUERIES];
                for (slot, pair) in indices.iter_mut().zip(pairs) {
                    if let [index, b"?"] = pair
                        && index.iter().all(u8::is_ascii_digit)
                    {
                        *slot = std::str::from_utf8(index)
                            .ok()
                            .and_then(|index| index.parse().ok());
                    }
                }
                Some(Self::Indexed(indices))
            }
            _ => None,
        }
    }

    fn reply(&self, terminal: &mut TerminalState, bell_terminated: bool) {
        match self {
            Self::Default(channel) => terminal.request_default_color(*channel, bell_terminated),
            Self::Indexed(indices) => {
                for &index in indices.iter().flatten() {
                    terminal.request_indexed_color(index, bell_terminated);
                }
            }
        }
    }
}

/// Incremental raw-byte parser for the supported terminal-core semantics.
///
/// Parser state is retained between calls to [`Self::advance`]. The underlying
/// parser and callback types are implementation details; callers provide bytes
/// and a [`TerminalState`] only.
///
/// This compatibility stage handles printable characters, carriage return,
/// line feed, backspace, horizontal tabs and tab stops, the supported
/// cursor/erase/scrolling-margin CSI subset, and narrow mode dispatch for
/// existing terminal-core mode state. All other parser actions are safely
/// ignored.
pub struct TerminalParser {
    parser: vte::Parser<MAX_OSC_BYTES>,
    osc52_policy: Osc52Policy,
    pending_color_query: Option<ColorQuery>,
    synchronized_update: Option<SynchronizedUpdate>,
    output_version: u64,
    content_version: u64,
    kitty_codec: KittyCodec,
    apc_state: ApcState,
    control_context: ControlContext,
    next_graphics_id: u32,
}

#[derive(Default)]
enum ApcState {
    #[default]
    Ground,
    EscapePending,
    Body(Vec<u8>),
    BodyEscape(Vec<u8>),
    Discard,
    DiscardEscape,
}

#[derive(Default, Clone, Copy, Eq, PartialEq)]
enum ControlContext {
    #[default]
    Ground,
    Escape,
    Csi,
    Osc,
    String,
    StringEscape,
}

impl TerminalParser {
    pub fn with_osc52_policy(policy: Osc52Policy) -> Self {
        Self {
            parser: vte::Parser::new_with_size(),
            osc52_policy: policy,
            pending_color_query: None,
            synchronized_update: None,
            output_version: 0,
            content_version: 0,
            kitty_codec: KittyCodec::default(),
            apc_state: ApcState::Ground,
            control_context: ControlContext::Ground,
            next_graphics_id: 1,
        }
    }

    /// Creates a parser in its initial ground state.
    pub fn new() -> Self {
        Self::with_osc52_policy(Osc52Policy::Deny)
    }

    /// Changes when output has been dispatched to the terminal model.
    pub fn output_version(&self) -> u64 {
        self.output_version
    }

    /// Changes when published output prints, advances a line, or applies a
    /// screen or scrollback operation. Queries and metadata do not count.
    pub fn content_version(&self) -> u64 {
        self.content_version
    }

    /// Returns the current deadline for publishing buffered output without more input.
    pub fn synchronized_update_deadline(&self) -> Option<Instant> {
        self.synchronized_update
            .as_ref()
            .map(|update| update.deadline)
    }

    /// Publishes buffered output if the current synchronized update has expired.
    /// The result reports the first semantic error, if any, after publishing the update.
    pub fn expire_synchronized_update(
        &mut self,
        terminal: &mut TerminalState,
        now: Instant,
    ) -> Option<Result<(), PrintError>> {
        let deadline = self.synchronized_update_deadline()?;
        (now >= deadline).then(|| self.finish_synchronized_update(terminal))
    }

    /// Advances the parser through one input chunk.
    ///
    /// On a terminal semantic error, parsing stops before any later parser
    /// callback can mutate state. The returned byte count is relative to
    /// `bytes` and lets the caller resume with the unconsumed suffix. It can be
    /// zero when a byte invalidates a UTF-8 prefix retained from an earlier
    /// chunk and must itself be reprocessed. This bounds error storage to one
    /// explicit error without silently discarding later errors.
    /// A synchronized update is published as a unit. If its previously accepted
    /// bytes cause semantic errors, the first is reported at the publication
    /// boundary and `bytes_consumed` still refers only to the current chunk.
    pub fn advance(
        &mut self,
        terminal: &mut TerminalState,
        bytes: &[u8],
    ) -> Result<(), TerminalParserError> {
        self.advance_at(terminal, bytes, Instant::now())
    }

    fn advance_at(
        &mut self,
        terminal: &mut TerminalState,
        bytes: &[u8],
        now: Instant,
    ) -> Result<(), TerminalParserError> {
        if let Some(Err(semantic_error)) = self.expire_synchronized_update(terminal, now) {
            return Err(TerminalParserError {
                bytes_consumed: 0,
                semantic_error,
            });
        }
        let mut offset = 0;
        while offset < bytes.len() {
            if let Some(update) = self.synchronized_update.as_mut() {
                let (consumed, finished) = update.advance(&bytes[offset..]);
                offset += consumed;
                if finished && let Err(semantic_error) = self.finish_synchronized_update(terminal) {
                    return Err(TerminalParserError {
                        bytes_consumed: offset,
                        semantic_error,
                    });
                }
            } else {
                let (consumed, begin) = self
                    .dispatch_bytes(terminal, &bytes[offset..], true)
                    .map_err(|mut error| {
                        error.bytes_consumed += offset;
                        error
                    })?;
                offset += consumed;
                if begin {
                    self.synchronized_update = Some(SynchronizedUpdate {
                        probe: vte::Parser::new_with_size(),
                        deadline: now + SYNCHRONIZED_UPDATE_TIMEOUT,
                        bytes: Vec::new(),
                    });
                }
            }
        }
        Ok(())
    }

    fn finish_synchronized_update(
        &mut self,
        terminal: &mut TerminalState,
    ) -> Result<(), PrintError> {
        let update = self.synchronized_update.take().unwrap();
        let mut remaining = update.bytes.as_slice();
        let mut first_error = None;
        while !remaining.is_empty() {
            match self.dispatch_bytes(terminal, remaining, false) {
                Ok(_) => break,
                Err(error) => {
                    first_error.get_or_insert(error.semantic_error);
                    // A zero count cleared an invalid partial UTF-8 sequence.
                    // Parse the same byte again in the new parser state.
                    remaining = &remaining[error.bytes_consumed..];
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn dispatch_bytes(
        &mut self,
        terminal: &mut TerminalState,
        bytes: &[u8],
        stop_on_begin: bool,
    ) -> Result<(usize, bool), TerminalParserError> {
        let mut performer =
            SemanticPerformer::new(terminal, self.osc52_policy, &mut self.pending_color_query);
        let mut result = Ok((bytes.len(), false));
        let mut published_kitty = false;
        let mut changed_kitty = false;

        for (index, byte) in bytes.iter().enumerate() {
            let byte = *byte;
            let mut dispatch_vte = true;
            if matches!(self.apc_state, ApcState::Ground)
                && byte != 0x1b
                && self.control_context != ControlContext::Escape
            {
                // Keep the common non-escape path allocation-free and avoid
                // moving the APC state machine on ordinary terminal bytes.
            } else {
                match std::mem::take(&mut self.apc_state) {
                    ApcState::Ground => {
                        if byte == b'_' && self.control_context == ControlContext::Escape {
                            self.apc_state = ApcState::Body(Vec::new());
                        } else if byte == 0x1b && self.control_context == ControlContext::Ground {
                            self.apc_state = ApcState::EscapePending;
                        }
                    }
                    ApcState::EscapePending if byte == b'_' => {
                        self.apc_state = ApcState::Body(Vec::new());
                    }
                    ApcState::EscapePending => {
                        self.apc_state = if byte == 0x1b {
                            ApcState::EscapePending
                        } else {
                            ApcState::Ground
                        };
                    }
                    ApcState::Body(mut body) => {
                        dispatch_vte = false;
                        if matches!(byte, 0x18 | 0x1a) {
                            self.apc_state = ApcState::Ground;
                            self.control_context = ControlContext::Ground;
                            self.kitty_codec.cancel_transfer();
                            dispatch_vte = true;
                        } else if byte == 0x1b {
                            self.apc_state = ApcState::BodyEscape(body);
                        } else if body.len() < crate::kitty_codec::MAX_APC_BYTES {
                            body.push(byte);
                            self.apc_state = ApcState::Body(body);
                        } else {
                            self.kitty_codec.cancel_transfer();
                            self.apc_state = ApcState::Discard;
                        }
                    }
                    ApcState::BodyEscape(mut body) => {
                        dispatch_vte = false;
                        if byte == b'\\' {
                            let (published, changed) = Self::dispatch_kitty(
                                &mut self.kitty_codec,
                                &mut self.next_graphics_id,
                                performer.terminal,
                                &body,
                            );
                            published_kitty |= published;
                            changed_kitty |= changed;
                            // The VTE parser saw the APC introducer but not its
                            // body. Complete its string terminator so following
                            // text returns to the ground state.
                            performer.dispatch_byte = 0x1b;
                            let _ = self
                                .parser
                                .advance_until_terminated(&mut performer, b"\x1b");
                            performer.dispatch_byte = b'\\';
                            let _ = self.parser.advance_until_terminated(&mut performer, b"\\");
                            self.apc_state = ApcState::Ground;
                            self.control_context = ControlContext::Ground;
                            dispatch_vte = false;
                        } else if byte == 0x1b {
                            if body.len() < crate::kitty_codec::MAX_APC_BYTES {
                                body.push(0x1b);
                                self.apc_state = ApcState::BodyEscape(body);
                            } else {
                                self.apc_state = ApcState::DiscardEscape;
                            }
                        } else {
                            // A non-ST escape interrupts APC parsing (for
                            // example RIS). Replay both bytes into VTE.
                            self.kitty_codec.cancel_transfer();
                            self.apc_state = ApcState::Ground;
                            self.control_context = ControlContext::Escape;
                            performer.dispatch_byte = 0x1b;
                            let _ = self
                                .parser
                                .advance_until_terminated(&mut performer, b"\x1b");
                            performer.dispatch_byte = byte;
                            let _ = self.parser.advance_until_terminated(
                                &mut performer,
                                std::slice::from_ref(&byte),
                            );
                            Self::advance_control_context(&mut self.control_context, byte);
                        }
                    }
                    ApcState::Discard => {
                        dispatch_vte = false;
                        self.apc_state = if byte == 0x1b {
                            ApcState::DiscardEscape
                        } else {
                            ApcState::Discard
                        };
                    }
                    ApcState::DiscardEscape => {
                        dispatch_vte = false;
                        self.apc_state = match byte {
                            b'\\' => {
                                performer.dispatch_byte = 0x1b;
                                let _ = self
                                    .parser
                                    .advance_until_terminated(&mut performer, b"\x1b");
                                performer.dispatch_byte = b'\\';
                                let _ = self.parser.advance_until_terminated(&mut performer, b"\\");
                                self.control_context = ControlContext::Ground;
                                ApcState::Ground
                            }
                            0x1b => ApcState::DiscardEscape,
                            _ => ApcState::Discard,
                        };
                    }
                }
            }
            if !dispatch_vte {
                continue;
            }
            if byte == 0x1b
                || self.control_context != ControlContext::Ground
                || matches!(byte, 0x90 | 0x98 | 0x9b | 0x9d | 0x9e | 0x9f)
            {
                Self::advance_control_context(&mut self.control_context, byte);
            }
            if let Some(query) = performer.pending_color_query.as_ref() {
                if byte == b'\\' {
                    query.reply(performer.terminal, false);
                    performer.published_output = true;
                }
                *performer.pending_color_query = None;
            }
            performer.dispatch_byte = byte;
            let consumed = self
                .parser
                .advance_until_terminated(&mut performer, std::slice::from_ref(&byte));

            if performer.semantic_error.is_some() || (stop_on_begin && performer.begin_update) {
                result = match performer.semantic_error {
                    Some(semantic_error) => Err(TerminalParserError {
                        bytes_consumed: index + consumed,
                        semantic_error,
                    }),
                    None => Ok((index + consumed, true)),
                };
                break;
            }

            debug_assert_eq!(consumed, 1);
        }

        performer.published_output |= published_kitty;
        performer.published_content |= changed_kitty;
        self.output_version = self
            .output_version
            .wrapping_add(u64::from(performer.published_output));
        self.content_version = self
            .content_version
            .wrapping_add(u64::from(performer.published_content));
        result
    }

    fn advance_control_context(context: &mut ControlContext, byte: u8) {
        if matches!(byte, 0x18 | 0x1a) {
            *context = ControlContext::Ground;
            return;
        }
        *context = match (*context, byte) {
            (ControlContext::Ground, 0x1b) => ControlContext::Escape,
            (ControlContext::Ground, 0x9b) => ControlContext::Csi,
            (ControlContext::Ground, 0x9d) => ControlContext::Osc,
            (ControlContext::Ground, 0x90 | 0x98 | 0x9e | 0x9f) => ControlContext::String,
            (ControlContext::Escape, b'[') => ControlContext::Csi,
            (ControlContext::Escape, b']') => ControlContext::Osc,
            (ControlContext::Escape, b'P' | b'X' | b'^' | b'_') => ControlContext::String,
            (ControlContext::Escape, 0x1b) => ControlContext::Escape,
            (ControlContext::Escape, 0x30..=0x7e) => ControlContext::Ground,
            (ControlContext::Csi, 0x1b) => ControlContext::Escape,
            (ControlContext::Csi, 0x40..=0x7e) => ControlContext::Ground,
            (ControlContext::Osc, 0x07 | 0x9c) => ControlContext::Ground,
            (ControlContext::String, 0x9c) => ControlContext::Ground,
            (ControlContext::Osc | ControlContext::String, 0x1b) => ControlContext::StringEscape,
            (ControlContext::StringEscape, b'\\') => ControlContext::Ground,
            (ControlContext::StringEscape, 0x1b) => ControlContext::StringEscape,
            (ControlContext::StringEscape, b'[') => ControlContext::Csi,
            (ControlContext::StringEscape, b']') => ControlContext::Osc,
            (ControlContext::StringEscape, b'P' | b'X' | b'^') => ControlContext::String,
            (ControlContext::StringEscape, 0x30..=0x7e) => ControlContext::Ground,
            (ControlContext::StringEscape, _) => ControlContext::String,
            (ControlContext::Osc, _) => ControlContext::Osc,
            (ControlContext::String, _) => ControlContext::String,
            (context, _) => context,
        };
    }

    fn dispatch_kitty(
        codec: &mut KittyCodec,
        next_id: &mut u32,
        terminal: &mut TerminalState,
        body: &[u8],
    ) -> (bool, bool) {
        let quiet = codec.quiet_level_for_apc(body);
        let command = match codec.handle_apc(body) {
            Ok(Some(command)) => command,
            Ok(None) => return (false, false),
            Err(_) => {
                if body.starts_with(b"G") && quiet != 2 {
                    terminal.queue_graphics_reply(b"\x1b_G;EINVAL\x1b\\".to_vec());
                    return (true, false);
                }
                return (false, false);
            }
        };
        let cursor = terminal.cursor();
        let place = |terminal: &mut TerminalState, id: u32, spec: PlacementSpec| {
            let columns = spec.columns.unwrap_or(0);
            let rows = spec.rows.unwrap_or(0);
            terminal.place_graphics_image(
                id,
                spec.placement_id,
                GraphicsPlacementSpec {
                    column: cursor.column() as u32,
                    row: cursor.row() as u32,
                    columns,
                    rows,
                    pixel_offset_x: spec.offset_x.unwrap_or(0),
                    pixel_offset_y: spec.offset_y.unwrap_or(0),
                },
            )
        };
        match command {
            KittyCommand::Transmit {
                action,
                id,
                image_number,
                placement,
                image,
                quiet,
            } => {
                let id = id.or(image_number).unwrap_or_else(|| {
                    let id = (*next_id).max(1);
                    *next_id = id.wrapping_add(1).max(1);
                    id
                });
                let graphics_image = GraphicsImage {
                    width: image.width,
                    height: image.height,
                    rgba: image.rgba,
                };
                let height = graphics_image.height;
                let replaced_visible = terminal.has_placed_graphics_image(id);
                if !terminal.set_graphics_image(id, graphics_image) {
                    return (true, false);
                }
                let mut displayed = false;
                if action == TransmitAction::TransmitAndDisplay {
                    let placed = place(terminal, id, placement);
                    displayed = placed;
                    if placed && placement.cursor_move {
                        let rows = placement.rows.unwrap_or(height.saturating_add(15) / 16);
                        let row =
                            (cursor.row() + rows as usize).min(terminal.dimensions().rows() - 1);
                        terminal.move_cursor(CursorMovement::Position {
                            row,
                            column: cursor.column(),
                        });
                    }
                }
                if graphics_reply_allowed(quiet, true) {
                    terminal.queue_graphics_reply(format!("\x1b_Gi={id};OK\x1b\\").into_bytes());
                }
                (true, replaced_visible || displayed)
            }
            KittyCommand::Place {
                id: Some(id),
                placement,
                quiet,
                ..
            } => {
                if let Some(image) = terminal.graphics_image_dimensions(id) {
                    let changed = place(terminal, id, placement);
                    if changed && placement.cursor_move {
                        let rows = placement.rows.unwrap_or(image.1.saturating_add(15) / 16);
                        let row =
                            (cursor.row() + rows as usize).min(terminal.dimensions().rows() - 1);
                        terminal.move_cursor(CursorMovement::Position {
                            row,
                            column: cursor.column(),
                        });
                    }
                    (true, changed)
                } else {
                    if graphics_reply_allowed(quiet, false) {
                        terminal.queue_graphics_reply(
                            format!("\x1b_Gi={id};ENOENT: image not found\x1b\\").into_bytes(),
                        );
                    }
                    (true, false)
                }
            }
            KittyCommand::Delete {
                id,
                placement_id,
                selector,
                quiet,
            } => {
                terminal.delete_graphics(id, placement_id, selector);
                if graphics_reply_allowed(quiet, true) {
                    let reply = id.map_or_else(
                        || b"\x1b_G;OK\x1b\\".to_vec(),
                        |id| format!("\x1b_Gi={id};OK\x1b\\").into_bytes(),
                    );
                    terminal.queue_graphics_reply(reply);
                }
                (true, true)
            }
            KittyCommand::Query { id, quiet, .. } => {
                let status = if terminal.has_graphics_image(id) {
                    b"OK".as_slice()
                } else {
                    b"ENOENT".as_slice()
                };
                if graphics_reply_allowed(quiet, status == b"OK") {
                    let mut reply = format!("\x1b_Gi={id};").into_bytes();
                    reply.extend_from_slice(status);
                    reply.extend_from_slice(b"\x1b\\");
                    terminal.queue_graphics_reply(reply);
                }
                (true, false)
            }
            KittyCommand::Control { .. } | KittyCommand::Place { id: None, .. } => (true, false),
        }
    }
}

fn graphics_reply_allowed(quiet: u8, success: bool) -> bool {
    match quiet {
        0 => true,
        1 => !success,
        _ => false,
    }
}

struct SynchronizedUpdate {
    probe: vte::Parser<MAX_OSC_BYTES>,
    deadline: Instant,
    bytes: Vec<u8>,
}

impl SynchronizedUpdate {
    fn advance(&mut self, input: &[u8]) -> (usize, bool) {
        // Run the same escape syntax parser across chunks so a canceled or
        // embedded sequence cannot end the update. The terminal's semantic
        // parser stays at the begin boundary until these bytes are published.
        let available = MAX_SYNCHRONIZED_UPDATE_BYTES - self.bytes.len();
        let input = &input[..input.len().min(available)];
        let mut end = SynchronizedUpdateEnd::default();
        let consumed = self.probe.advance_until_terminated(&mut end, input);
        let len = self.bytes.len() + consumed;
        if len > self.bytes.capacity() {
            let capacity = (self.bytes.capacity() * 2).clamp(len, MAX_SYNCHRONIZED_UPDATE_BYTES);
            self.bytes.reserve_exact(capacity - self.bytes.len());
        }
        self.bytes.extend_from_slice(&input[..consumed]);
        (
            consumed,
            end.reached || len == MAX_SYNCHRONIZED_UPDATE_BYTES,
        )
    }
}

#[derive(Default)]
struct SynchronizedUpdateEnd {
    reached: bool,
}

impl vte::Perform for SynchronizedUpdateEnd {
    fn esc_dispatch(&mut self, intermediates: &[u8], ignored: bool, action: u8) {
        self.reached = !ignored && intermediates.is_empty() && action == b'c';
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        ignored: bool,
        action: char,
    ) {
        self.reached = !ignored
            && match (intermediates, action) {
                (b"?", 'l') => params
                    .into_iter()
                    .any(|param| param == [SYNCHRONIZED_UPDATE_MODE]),
                (b"!", 'p') => is_soft_reset(params),
                _ => false,
            };
    }

    fn terminated(&self) -> bool {
        self.reached
    }
}

impl Default for TerminalParser {
    fn default() -> Self {
        Self::new()
    }
}

/// A terminal semantic failure encountered while parsing an input chunk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalParserError {
    bytes_consumed: usize,
    semantic_error: PrintError,
}

impl TerminalParserError {
    /// Returns the number of bytes consumed from the submitted chunk.
    pub const fn bytes_consumed(self) -> usize {
        self.bytes_consumed
    }

    /// Returns the project-owned terminal semantic error.
    pub const fn semantic_error(self) -> PrintError {
        self.semantic_error
    }
}

impl fmt::Display for TerminalParserError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "terminal semantic error after consuming {} input bytes: {}",
            self.bytes_consumed, self.semantic_error
        )
    }
}

impl Error for TerminalParserError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.semantic_error)
    }
}

struct SemanticPerformer<'a> {
    terminal: &'a mut TerminalState,
    semantic_error: Option<PrintError>,
    osc52_policy: Osc52Policy,
    pending_color_query: &'a mut Option<ColorQuery>,
    dispatch_byte: u8,
    begin_update: bool,
    published_output: bool,
    published_content: bool,
}

impl<'a> SemanticPerformer<'a> {
    fn new(
        terminal: &'a mut TerminalState,
        osc52_policy: Osc52Policy,
        pending_color_query: &'a mut Option<ColorQuery>,
    ) -> Self {
        Self {
            terminal,
            semantic_error: None,
            osc52_policy,
            pending_color_query,
            dispatch_byte: 0,
            begin_update: false,
            published_output: false,
            published_content: false,
        }
    }

    fn dispatch_mode(&mut self, params: &vte::Params, private: bool, enabled: bool) {
        for parameter in params {
            let [mode] = parameter else {
                continue;
            };
            if private && *mode == SYNCHRONIZED_UPDATE_MODE {
                self.begin_update = enabled;
                continue;
            }
            self.published_output = true;

            match (private, *mode) {
                (true, MOUSE_PRESS_MODE) => self.terminal.set_mouse_press_tracking(enabled),
                (true, MOUSE_DRAG_MODE) => self.terminal.set_mouse_drag_tracking(enabled),
                (true, MOUSE_ANY_MODE) => self.terminal.set_mouse_any_tracking(enabled),
                (true, ALTERNATE_SCROLL_MODE) => self.terminal.set_alternate_scroll(enabled),
                (true, FOCUS_REPORTING_MODE) => self.terminal.set_focus_reporting(enabled),
                (true, SGR_MOUSE_MODE) => self.terminal.set_mouse_encoding(if enabled {
                    MouseEncoding::Sgr
                } else {
                    MouseEncoding::Legacy
                }),
                (true, BRACKETED_PASTE_MODE) => self.terminal.set_bracketed_paste(enabled),
                (true, APPLICATION_CURSOR_KEYS_MODE) => {
                    let cursor_keys = if enabled {
                        CursorKeyMode::Application
                    } else {
                        CursorKeyMode::Normal
                    };
                    self.terminal.set_cursor_key_mode(cursor_keys);
                }
                (true, ALTERNATE_SCREEN_MODE) => {
                    let previous_screen = self.terminal.active_screen();
                    if enabled {
                        self.terminal.switch_to_alternate_screen();
                    } else {
                        self.terminal.switch_to_primary_screen();
                    }
                    self.published_content |= previous_screen != self.terminal.active_screen();
                }
                (true, ALTERNATE_SCREEN_CLEAR_MODE) => {
                    self.published_content |=
                        enabled || self.terminal.active_screen() == crate::ScreenKind::Alternate;
                    if enabled {
                        self.terminal.enter_alternate_screen_1047();
                    } else {
                        self.terminal.leave_alternate_screen_1047();
                    }
                }
                (true, ALTERNATE_SCREEN_SAVE_RESTORE_MODE) => {
                    let previous_screen = self.terminal.active_screen();
                    if enabled {
                        self.terminal.enter_alternate_screen_1049();
                    } else {
                        self.terminal.leave_alternate_screen_1049();
                    }
                    self.published_content |= previous_screen != self.terminal.active_screen();
                }
                (false, INSERT_REPLACE_MODE) => {
                    let insertion = if enabled {
                        CharacterInsertionMode::Insert
                    } else {
                        CharacterInsertionMode::Replace
                    };
                    self.terminal.set_character_insertion(insertion);
                }
                (true, ORIGIN_MODE) => self.terminal.set_origin_mode(enabled),
                (true, AUTO_WRAP_MODE) => {
                    let auto_wrap = if enabled {
                        AutoWrapMode::Enabled
                    } else {
                        AutoWrapMode::Disabled
                    };
                    self.terminal.set_auto_wrap(auto_wrap);
                }
                (true, CURSOR_VISIBILITY_MODE) => {
                    let visibility = if enabled {
                        CursorVisibility::Visible
                    } else {
                        CursorVisibility::Hidden
                    };
                    self.terminal.set_cursor_visibility(visibility);
                }
                _ => {}
            }
        }
    }

    fn dispatch_decstbm(&mut self, values: [u16; 2], count: usize) {
        if count > 2 {
            return;
        }

        let screen_rows = self.terminal.dimensions().rows();
        let top = usize::from(values[0].max(1));
        let bottom = if count < 2 || values[1] == 0 {
            screen_rows
        } else {
            usize::from(values[1])
        };

        // DECSTBM requires a multi-row region. A one-row screen is the sole
        // exception so its full-screen region remains representable and CSI r
        // can retain its required reset behavior.
        if top > screen_rows
            || bottom > screen_rows
            || top > bottom
            || (top == bottom && screen_rows > 1)
        {
            return;
        }

        let updated = self
            .terminal
            .set_vertical_scrolling_margins(top - 1, bottom - 1);
        debug_assert!(updated, "validated DECSTBM margins must be accepted");
    }

    fn dispatch_sgr(&mut self, params: &vte::Params) {
        let mut parameters = params.iter();
        while let Some(parameter) = parameters.next() {
            let [attribute] = parameter else {
                self.dispatch_sgr_subparameters(parameter);
                continue;
            };

            match *attribute {
                0 => self.terminal.reset_rendition(),
                1 => self.terminal.set_text_intensity(TextIntensity::Bold),
                2 => self.terminal.set_text_intensity(TextIntensity::Faint),
                3 => self.terminal.set_italic_style(ItalicStyle::Italic),
                4 => self.terminal.set_underline_style(UnderlineStyle::Enabled),
                7 => self.terminal.set_inverse_video(InverseVideo::Enabled),
                8 => self.terminal.set_concealed(true),
                9 => self.terminal.set_strikethrough(true),
                22 => self.terminal.set_text_intensity(TextIntensity::Normal),
                23 => self.terminal.set_italic_style(ItalicStyle::Upright),
                24 => self.terminal.set_underline_style(UnderlineStyle::Disabled),
                27 => self.terminal.set_inverse_video(InverseVideo::Disabled),
                28 => self.terminal.set_concealed(false),
                29 => self.terminal.set_strikethrough(false),
                code @ 30..=37 => self
                    .terminal
                    .set_foreground_color(CellColor::Indexed((code - 30) as u8)),
                38 => {
                    self.dispatch_extended_color(&mut parameters, ExtendedColorChannel::Foreground)
                }
                58 => {
                    self.dispatch_extended_color(&mut parameters, ExtendedColorChannel::Underline)
                }
                59 => self.terminal.set_underline_color(CellColor::Default),
                39 => self.terminal.set_foreground_color(CellColor::Default),
                code @ 40..=47 => self
                    .terminal
                    .set_background_color(CellColor::Indexed((code - 40) as u8)),
                48 => {
                    self.dispatch_extended_color(&mut parameters, ExtendedColorChannel::Background)
                }
                49 => self.terminal.set_background_color(CellColor::Default),
                code @ 90..=97 => self
                    .terminal
                    .set_foreground_color(CellColor::Indexed((code - 90 + 8) as u8)),
                code @ 100..=107 => self
                    .terminal
                    .set_background_color(CellColor::Indexed((code - 100 + 8) as u8)),
                _ => {}
            }
        }
    }

    fn dispatch_sgr_subparameters(&mut self, values: &[u16]) {
        // A colon group is atomic: invalid payload never becomes another SGR.
        let (channel, payload) = match values {
            [38, payload @ ..] => (ExtendedColorChannel::Foreground, payload),
            [48, payload @ ..] => (ExtendedColorChannel::Background, payload),
            [58, payload @ ..] => (ExtendedColorChannel::Underline, payload),
            [4, style] => {
                let underline = match *style {
                    0 => UnderlineStyle::Disabled,
                    1 => UnderlineStyle::Enabled,
                    2 => UnderlineStyle::Double,
                    3 => UnderlineStyle::Curly,
                    4 => UnderlineStyle::Dotted,
                    5 => UnderlineStyle::Dashed,
                    _ => return,
                };
                self.terminal.set_underline_style(underline);
                return;
            }
            _ => return,
        };
        let color = match payload {
            [5, index] => u8::try_from(*index).ok().map(CellColor::Indexed),
            [2, red, green, blue] | [2, 0, red, green, blue] => {
                match (
                    u8::try_from(*red),
                    u8::try_from(*green),
                    u8::try_from(*blue),
                ) {
                    (Ok(red), Ok(green), Ok(blue)) => Some(CellColor::Rgb { red, green, blue }),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(color) = color {
            match channel {
                ExtendedColorChannel::Foreground => self.terminal.set_foreground_color(color),
                ExtendedColorChannel::Background => self.terminal.set_background_color(color),
                ExtendedColorChannel::Underline => self.terminal.set_underline_color(color),
            }
        }
    }

    fn dispatch_extended_color(
        &mut self,
        parameters: &mut vte::ParamsIter<'_>,
        channel: ExtendedColorChannel,
    ) {
        let Some(selector) = parameters.next() else {
            return;
        };
        let [selector] = selector else {
            parameters.for_each(drop);
            return;
        };

        match *selector {
            5 => {
                let Some(index) = parameters.next() else {
                    return;
                };
                let [index] = index else {
                    return;
                };
                let Ok(index) = u8::try_from(*index) else {
                    return;
                };

                match channel {
                    ExtendedColorChannel::Foreground => self
                        .terminal
                        .set_foreground_color(CellColor::Indexed(index)),
                    ExtendedColorChannel::Background => self
                        .terminal
                        .set_background_color(CellColor::Indexed(index)),
                    ExtendedColorChannel::Underline => {
                        self.terminal.set_underline_color(CellColor::Indexed(index))
                    }
                }
            }
            2 => {
                let mut components = [0; 3];
                let mut complete = true;
                for component in &mut components {
                    let Some(parameter) = parameters.next() else {
                        complete = false;
                        continue;
                    };
                    let [value] = parameter else {
                        complete = false;
                        continue;
                    };
                    *component = *value;
                }
                if !complete {
                    return;
                }
                let Ok(red) = u8::try_from(components[0]) else {
                    return;
                };
                let Ok(green) = u8::try_from(components[1]) else {
                    return;
                };
                let Ok(blue) = u8::try_from(components[2]) else {
                    return;
                };
                let color = CellColor::Rgb { red, green, blue };
                match channel {
                    ExtendedColorChannel::Foreground => self.terminal.set_foreground_color(color),
                    ExtendedColorChannel::Background => self.terminal.set_background_color(color),
                    ExtendedColorChannel::Underline => self.terminal.set_underline_color(color),
                }
            }
            // An unknown selector has no defined payload length. Ignore the
            // remainder of this CSI callback so payload cannot leak into SGR.
            _ => parameters.for_each(drop),
        }
    }
}

fn valid_working_directory_uri(uri: &str) -> bool {
    let Some(prefix) = uri.get(..7) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case("file://") {
        return false;
    }
    let Some((host, path)) = uri[7..].split_once('/') else {
        return false;
    };
    if !host
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
    {
        return false;
    }
    let mut decoded = Vec::with_capacity(path.len() + 1);
    decoded.push(b'/');
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let Some(high) = bytes.next().and_then(|digit| (digit as char).to_digit(16)) else {
                return false;
            };
            let Some(low) = bytes.next().and_then(|digit| (digit as char).to_digit(16)) else {
                return false;
            };
            decoded.push((high * 16 + low) as u8);
        } else if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
                    | b'/'
            )
        {
            decoded.push(byte);
        } else {
            return false;
        }
    }
    std::str::from_utf8(&decoded).is_ok_and(|path| !path.chars().any(char::is_control))
}

impl vte::Perform for SemanticPerformer<'_> {
    fn osc_dispatch(&mut self, params: &[&[u8]], bell_terminated: bool) {
        // vte dispatches OSC on CAN/SUB as well as BEL/ESC. Cancellation must
        // not apply OSC actions.
        // Its callback also lacks an overflow flag: saturation is ambiguous,
        // so reject it conservatively. These checks run only on OSC dispatch.
        if self.semantic_error.is_some()
            || matches!(self.dispatch_byte, 0x18 | 0x1a)
            || params.len() >= MAX_OSC_PARAMS
            || params.iter().map(|param| param.len()).sum::<usize>() >= MAX_OSC_BYTES
        {
            return;
        }
        self.published_output = true;
        if let Some(query) = ColorQuery::parse(params) {
            if bell_terminated {
                query.reply(self.terminal, true);
            } else {
                // vte dispatches at ESC, before the backslash that completes ST.
                *self.pending_color_query = Some(query);
            }
            return;
        }
        if params.len() >= 2 && (params[0] == b"0" || params[0] == b"2") {
            let payload = params[1..].join(&b';');
            if payload.len() <= 512
                && let Ok(title) = String::from_utf8(payload)
                && !title.chars().any(char::is_control)
            {
                self.terminal
                    .set_shell_title((!title.is_empty()).then_some(title));
            }
            return;
        }
        if params.len() >= 2 && params[0] == b"7" {
            let payload = params[1..].join(&b';');
            if let Ok(uri) = String::from_utf8(payload)
                && valid_working_directory_uri(&uri)
            {
                self.terminal.set_working_directory_uri(uri);
            }
            return;
        }
        if params.len() == 2 && params[0] == b"133" && params[1] == b"A" {
            self.terminal.mark_shell_prompt();
            return;
        }
        if params.len() >= 2 && params[0] == b"133" && params[1] == b"C" {
            self.terminal.mark_command_output_start();
            return;
        }
        if params.len() >= 2 && params[0] == b"133" && params[1] == b"D" {
            self.terminal.finish_command_output();
            return;
        }
        if params.len() >= 3 && params[0] == b"8" {
            let mut uri = Vec::new();
            for (index, part) in params[2..].iter().enumerate() {
                if index != 0 {
                    uri.push(b';');
                }
                uri.extend_from_slice(part);
            }
            if let Ok(uri) = String::from_utf8(uri) {
                self.terminal
                    .set_hyperlink(if uri.is_empty() { None } else { Some(uri) });
            }
            return;
        }
        use base64::Engine;
        if self.osc52_policy != Osc52Policy::AllowWrite
            || params.len() != 3
            || params[0] != b"52"
            || params[1] != b"c"
        {
            return;
        }
        let encoded = params[2];
        if encoded.is_empty()
            || encoded == b"?"
            || encoded.len() > 4 * MAX_OSC52_DECODED_BYTES / 3 + 4
        {
            return;
        }
        let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
            return;
        };
        if decoded.len() > MAX_OSC52_DECODED_BYTES || decoded.contains(&0) {
            return;
        }
        let Ok(text) = String::from_utf8(decoded) else {
            return;
        };
        self.terminal.queue_osc52_write(text);
    }

    fn print(&mut self, character: char) {
        if self.semantic_error.is_none() {
            self.published_output = true;
            self.semantic_error = self.terminal.print_character(character).err();
            self.published_content |= self.semantic_error.is_none();
        }
    }

    fn execute(&mut self, byte: u8) {
        if self.semantic_error.is_some() {
            return;
        }
        self.published_output = true;

        match byte {
            0x08 => self.terminal.backspace(),
            0x09 => self.terminal.horizontal_tab(),
            0x0A..=0x0C => {
                self.published_content = true;
                self.terminal.line_feed();
            }
            0x0D => self.terminal.carriage_return(),
            0x0E => self.terminal.invoke_character_set(true),
            0x0F => self.terminal.invoke_character_set(false),
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], has_ignored_intermediates: bool, byte: u8) {
        if self.semantic_error.is_some() || has_ignored_intermediates {
            return;
        }
        self.published_output = true;

        if matches!(intermediates, [b'('] | [b')']) && matches!(byte, b'0' | b'B') {
            self.terminal
                .designate_character_set(intermediates == b")", byte == b'0');
            return;
        }
        if !intermediates.is_empty() {
            return;
        }

        self.published_content |= matches!(byte, b'c' | b'D' | b'E' | b'M');
        match byte {
            b'7' => self.terminal.save_cursor(),
            b'8' => self.terminal.restore_cursor(),
            b'c' => self.terminal.hard_reset(),
            b'D' => self.terminal.index(),
            b'E' => self.terminal.next_line(),
            b'H' => self.terminal.set_horizontal_tab_stop(),
            b'M' => self.terminal.reverse_index(),
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        has_ignored_intermediates: bool,
        action: char,
    ) {
        if self.semantic_error.is_some() || has_ignored_intermediates {
            return;
        }

        if matches!(action, 'h' | 'l') {
            let private = match intermediates {
                [] => false,
                [b'?'] => true,
                _ => return,
            };
            self.dispatch_mode(params, private, action == 'h');
            return;
        }
        self.published_output = true;

        if action == 'm' {
            if intermediates == b">"
                && let Some((values, count)) = simple_csi_parameters(params)
                && count >= 1
                && values[0] == 4
            {
                self.terminal
                    .modify_other_keys_request(if count > 1 { values[1] } else { 0 });
            }
            if intermediates.is_empty() {
                self.dispatch_sgr(params);
            }
            return;
        }

        if action == 'p' && intermediates == b"!" {
            if is_soft_reset(params) {
                self.terminal.soft_reset();
            }
            return;
        }

        let Some((values, count)) = simple_csi_parameters(params) else {
            return;
        };

        if action == 'p' && intermediates == b"?$" && count == 1 {
            match values[0] {
                ALTERNATE_SCROLL_MODE => {
                    let _ = self.terminal.request_alternate_scroll_status();
                }
                SYNCHRONIZED_UPDATE_MODE => {
                    // Queries received during an update are dispatched after its buffer
                    // has been taken for publication, when synchronized mode is reset.
                    self.terminal.request_synchronized_update_status();
                }
                _ => {}
            }
            return;
        }

        // DECSCUSR is CSI Ps SP q: the space is an intermediate byte.
        if action == 'q' && intermediates == b" " && count <= 1 {
            if count == 0 || values[0] == 0 {
                self.terminal.reset_cursor_style_from_application();
                return;
            }
            let style = match values[0] {
                1 => Some(crate::CursorStyle {
                    shape: crate::CursorShape::Block,
                    blinking: true,
                }),
                2 => Some(crate::CursorStyle {
                    shape: crate::CursorShape::Block,
                    blinking: false,
                }),
                3 => Some(crate::CursorStyle {
                    shape: crate::CursorShape::Underline,
                    blinking: true,
                }),
                4 => Some(crate::CursorStyle {
                    shape: crate::CursorShape::Underline,
                    blinking: false,
                }),
                5 => Some(crate::CursorStyle {
                    shape: crate::CursorShape::Beam,
                    blinking: true,
                }),
                6 => Some(crate::CursorStyle {
                    shape: crate::CursorShape::Beam,
                    blinking: false,
                }),
                _ => None,
            };
            if let Some(style) = style {
                self.terminal.set_cursor_style_from_application(style);
            }
            return;
        }

        if action == 'u' && intermediates == b"?" && (count == 0 || (count == 1 && values[0] == 0))
        {
            self.terminal.request_keyboard_flags();
            return;
        }

        if action == 'u'
            && intermediates.len() == 1
            && matches!(intermediates[0], b'>' | b'=' | b'<')
            && count <= if intermediates == b"=" { 2 } else { 1 }
        {
            self.terminal.keyboard_reporting_request(
                intermediates[0],
                if count > 0 { values[0] } else { 0 },
                if count > 1 { values[1] } else { 1 },
            );
            return;
        }

        if action == 'c' {
            if count == 0 || (count == 1 && values[0] == 0) {
                match intermediates {
                    [] => {
                        let _ = self.terminal.request_primary_device_attributes();
                    }
                    [b'>'] => {
                        let _ = self.terminal.request_secondary_device_attributes();
                    }
                    _ => {}
                }
            }
            return;
        }

        if !intermediates.is_empty() {
            return;
        }

        if action == 'n' {
            if count == 1 {
                match values[0] {
                    5 => {
                        let _ = self.terminal.request_terminal_status();
                    }
                    6 => {
                        let _ = self.terminal.request_cursor_position_report();
                    }
                    _ => {}
                }
            }
            return;
        }

        if action == 'r' {
            self.dispatch_decstbm(values, count);
            return;
        }

        if action == 'J' && count == 1 && values[0] == 3 {
            self.published_content = true;
            self.terminal.erase_scrollback();
            return;
        }

        if action == 'g' {
            match (count, values[0]) {
                (0 | 1, CLEAR_CURRENT_TAB_STOP) => {
                    self.terminal.clear_horizontal_tab_stop();
                }
                (1, CLEAR_ALL_TAB_STOPS) => self.terminal.clear_all_horizontal_tab_stops(),
                _ => {}
            }
            return;
        }

        if action == '@' && count <= 1 {
            self.published_content = true;
            self.terminal.insert_characters(default_one(values[0]));
            return;
        }

        if action == 'P' && count <= 1 {
            self.published_content = true;
            self.terminal.delete_characters(default_one(values[0]));
            return;
        }

        if action == 'X' && count <= 1 {
            self.published_content = true;
            self.terminal.erase_characters(default_one(values[0]));
            return;
        }

        if matches!(action, 'L' | 'M') && count <= 1 {
            self.published_content = true;
            let rows = default_one(values[0]);
            if action == 'L' {
                self.terminal.insert_lines(rows);
            } else {
                self.terminal.delete_lines(rows);
            }
            return;
        }

        if matches!(action, 'S' | 'T') && count <= 1 {
            self.published_content = true;
            let rows = default_one(values[0]);
            if action == 'S' {
                self.terminal.scroll_up(rows);
            } else {
                self.terminal.scroll_down(rows);
            }
            return;
        }

        if matches!(action, 'E' | 'F') && count <= 1 {
            let rows = default_one(values[0]);
            if action == 'E' {
                self.terminal.cursor_next_line(rows);
            } else {
                self.terminal.cursor_previous_line(rows);
            }
            return;
        }

        let movement = match action {
            'A' if count <= 1 => Some(CursorMovement::Up(default_one(values[0]))),
            'B' if count <= 1 => Some(CursorMovement::Down(default_one(values[0]))),
            'C' if count <= 1 => Some(CursorMovement::Forward(default_one(values[0]))),
            'D' if count <= 1 => Some(CursorMovement::Backward(default_one(values[0]))),
            'H' | 'f' if count <= 2 => Some(CursorMovement::Position {
                row: default_one(values[0]) - 1,
                column: default_one(values[1]) - 1,
            }),
            'G' if count <= 1 => Some(CursorMovement::HorizontalAbsolute(
                default_one(values[0]) - 1,
            )),
            'd' if count <= 1 => Some(CursorMovement::VerticalAbsolute(default_one(values[0]) - 1)),
            _ => None,
        };

        if let Some(movement) = movement {
            self.terminal.move_cursor(movement);
            return;
        }

        let direction = match (action, count, values[0]) {
            ('J' | 'K', 0 | 1, 0) => Some(EraseDirection::CursorToEnd),
            ('J' | 'K', 1, 1) => Some(EraseDirection::StartToCursor),
            ('J' | 'K', 1, 2) => Some(EraseDirection::EntireRegion),
            _ => None,
        };
        if let Some(direction) = direction {
            self.published_content = true;
            let region = if action == 'J' {
                EraseRegion::Display
            } else {
                EraseRegion::Line
            };
            self.terminal.erase(region, direction);
        }
    }

    fn terminated(&self) -> bool {
        self.semantic_error.is_some()
    }
}

fn simple_csi_parameters(params: &vte::Params) -> Option<([u16; 2], usize)> {
    let mut values = [0; 2];
    let mut count = 0;
    for parameter in params {
        if count == values.len() || parameter.len() != 1 {
            return None;
        }
        values[count] = parameter[0];
        count += 1;
    }
    Some((values, count))
}

fn is_soft_reset(params: &vte::Params) -> bool {
    matches!(simple_csi_parameters(params), Some(([0, _], 0 | 1)))
}

fn default_one(value: u16) -> usize {
    usize::from(value.max(1))
}

#[cfg(test)]
mod synchronized_update_tests {
    use super::*;
    use crate::TerminalDimensions;

    const BEGIN: &[u8] = b"\x1b[?2026h";
    const END: &[u8] = b"\x1b[?2026l";

    fn terminal() -> TerminalState {
        TerminalState::new(TerminalDimensions::new(8, 2).unwrap())
    }

    fn text(terminal: &TerminalState, columns: usize) -> String {
        (0..columns)
            .map(|column| terminal.screen().cell(0, column).unwrap().character())
            .collect()
    }

    #[test]
    fn content_version_ignores_terminal_queries_and_metadata() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        let output_version = parser.output_version();
        let content_version = parser.content_version();

        for chunk in [
            b"\x1b[6".as_slice(),
            b"n\x1b]10;?\x1b",
            b"\\\x1b]2;SSH\x07\x1b]133;A\x07",
            b"\r\x1b[1A\x1b[?25l\x1b[?2004h\x1b[0m",
        ] {
            parser.advance(&mut terminal, chunk).unwrap();
            assert_eq!(parser.content_version(), content_version);
        }
        assert_ne!(parser.output_version(), output_version);
        assert_eq!(terminal.shell_title(), Some("SSH"));
        assert_eq!(terminal.pending_reply_count(), 2);

        for bytes in [
            b"output".as_slice(),
            b"\x1b[2J",
            b"\x1b[?1049h",
            b"\x1b[?1049l",
        ] {
            let previous = parser.content_version();
            parser.advance(&mut terminal, bytes).unwrap();
            assert_ne!(parser.content_version(), previous);
        }
    }

    #[test]
    fn synchronized_update_publishes_only_after_split_end() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        let now = Instant::now();
        parser.advance_at(&mut terminal, b"old", now).unwrap();
        let version = parser.output_version();
        let content_version = parser.content_version();
        let input = [BEGIN, "\r界B\x1b[5n".as_bytes(), END].concat();
        for byte in &input[..input.len() - 1] {
            parser.advance_at(&mut terminal, &[*byte], now).unwrap();
            assert_eq!(parser.output_version(), version);
            assert_eq!(parser.content_version(), content_version);
            assert_eq!(text(&terminal, 3), "old");
            assert_eq!(terminal.take_reply(), None);
        }
        parser.advance_at(&mut terminal, b"l", now).unwrap();
        assert_ne!(parser.output_version(), version);
        assert_ne!(parser.content_version(), content_version);
        assert_eq!(text(&terminal, 3), "界 B");
        assert_eq!(
            terminal.take_reply(),
            Some(crate::TerminalReply::TerminalStatus)
        );
        assert_eq!(parser.synchronized_update_deadline(), None);
    }

    #[test]
    fn synchronized_update_reports_the_mode_at_dispatch() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        let now = Instant::now();
        let query = b"\x1b[?2026$p";
        let disabled = b"\x1b[?2026;2$y";
        parser.advance_at(&mut terminal, query, now).unwrap();
        assert_eq!(
            terminal.take_reply().unwrap().as_bytes().as_slice(),
            disabled
        );

        parser.advance_at(&mut terminal, BEGIN, now).unwrap();
        parser.advance_at(&mut terminal, query, now).unwrap();
        assert_eq!(terminal.take_reply(), None);
        let end_then_query = [END, query.as_slice()].concat();
        parser
            .advance_at(&mut terminal, &end_then_query, now)
            .unwrap();
        assert_eq!(
            terminal.take_reply().unwrap().as_bytes().as_slice(),
            disabled
        );
        assert_eq!(
            terminal.take_reply().unwrap().as_bytes().as_slice(),
            disabled
        );
        assert_eq!(terminal.take_reply(), None);
    }

    #[test]
    fn adjacent_synchronized_updates_publish_at_their_own_boundaries() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        let now = Instant::now();
        parser
            .advance_at(&mut terminal, b"A\x1b[?2026hB\x1b[?2026l\x1b[?2026hC", now)
            .unwrap();
        assert_eq!(text(&terminal, 4), "AB  ");
        assert!(parser.synchronized_update_deadline().is_some());
        parser
            .advance_at(&mut terminal, b"\x1b[?2026lD", now)
            .unwrap();
        assert_eq!(text(&terminal, 4), "ABCD");
        assert_eq!(parser.synchronized_update_deadline(), None);
    }

    #[test]
    fn synchronized_update_deadline_is_fixed_and_recovers_without_input() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        let now = Instant::now();
        let deadline = now + SYNCHRONIZED_UPDATE_TIMEOUT;
        let before_deadline = deadline - Duration::from_nanos(1);
        parser.advance_at(&mut terminal, BEGIN, now).unwrap();
        parser
            .advance_at(&mut terminal, b"A\x1b[?2026hB", before_deadline)
            .unwrap();
        assert_eq!(parser.synchronized_update_deadline(), Some(deadline));
        assert_eq!(
            parser.expire_synchronized_update(&mut terminal, before_deadline),
            None
        );
        assert_eq!(text(&terminal, 3), "   ");
        assert_eq!(
            parser.expire_synchronized_update(&mut terminal, deadline),
            Some(Ok(()))
        );
        assert_eq!(
            parser.expire_synchronized_update(&mut terminal, deadline),
            None
        );
        parser.advance_at(&mut terminal, b"C", deadline).unwrap();
        assert_eq!(text(&terminal, 3), "ABC");
    }

    #[test]
    fn synchronized_update_cap_flushes_and_resumes_partial_escape_syntax() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        let now = Instant::now();
        parser.advance_at(&mut terminal, BEGIN, now).unwrap();
        // NUL is ignored. An escape prefix ends exactly at the payload cap.
        let padding = vec![0; MAX_SYNCHRONIZED_UPDATE_BYTES - 4];
        parser.advance_at(&mut terminal, b"A", now).unwrap();
        parser.advance_at(&mut terminal, &padding, now).unwrap();
        assert_eq!(text(&terminal, 3), "   ");
        assert!(parser.synchronized_update_deadline().is_some());
        parser.advance_at(&mut terminal, b"\x1b[2GB", now).unwrap();
        assert_eq!(text(&terminal, 3), "AB ");
        assert_eq!(parser.synchronized_update_deadline(), None);
    }

    #[test]
    fn real_reset_ends_the_synchronized_update_but_cancellation_does_not() {
        for (reset, expected) in [(b"\x1bc".as_slice(), "C  "), (b"\x1b[!p", "ABC")] {
            let mut parser = TerminalParser::new();
            let mut terminal = terminal();
            let now = Instant::now();
            parser.advance_at(&mut terminal, b"A", now).unwrap();
            parser.advance_at(&mut terminal, BEGIN, now).unwrap();
            parser
                .advance_at(&mut terminal, b"B\x1b[?2026\x18\x1b[!\x1a", now)
                .unwrap();
            assert_eq!(text(&terminal, 3), "A  ");
            for &byte in reset {
                parser.advance_at(&mut terminal, &[byte], now).unwrap();
            }
            assert_eq!(parser.synchronized_update_deadline(), None);
            parser.advance_at(&mut terminal, b"C", now).unwrap();
            assert_eq!(text(&terminal, 3), expected);
        }
    }

    #[test]
    fn synchronized_update_recovers_replay_error_and_preserves_current_suffix() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        let now = Instant::now();
        parser.advance_at(&mut terminal, BEGIN, now).unwrap();
        parser.advance_at(&mut terminal, b"\xe2", now).unwrap();
        let input = b"A\x1b[?2026lB";
        let error = parser.advance_at(&mut terminal, input, now).unwrap_err();
        assert_eq!(
            error.semantic_error(),
            PrintError::UnsupportedCharacter('\u{fffd}')
        );
        assert_eq!(error.bytes_consumed(), 1 + END.len());
        assert_eq!(text(&terminal, 2), "A ");
        parser
            .advance_at(&mut terminal, &input[error.bytes_consumed()..], now)
            .unwrap();
        assert_eq!(text(&terminal, 2), "AB");
    }
}

#[cfg(test)]
mod kitty_graphics_tests {
    use super::*;
    use crate::TerminalDimensions;
    use base64::Engine as _;

    fn terminal() -> TerminalState {
        TerminalState::new(TerminalDimensions::new(12, 4).unwrap())
    }

    #[test]
    fn streamed_rgb_transfer_can_be_placed_and_queried() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        let bytes = b"A\x1b_Ga=t,f=24,s=1,v=1,i=7;AQID\x1b\\\x1b_Ga=p,i=7,c=2,r=1\x1b\\\x1b_Ga=q,i=7\x1b\\B";
        for chunk in bytes.chunks(3) {
            parser.advance(&mut terminal, chunk).unwrap();
        }
        let placements = terminal.graphics_placements();
        assert_eq!(placements.len(), 1);
        assert_eq!(placements[0].image.rgba.as_ref(), &[1, 2, 3, 255]);
        assert_eq!((placements[0].columns, placements[0].rows), (2, 1));
        assert_eq!(
            terminal.take_graphics_reply().unwrap(),
            b"\x1b_Gi=7;OK\x1b\\"
        );
        assert_eq!(terminal.screen().cell(0, 0).unwrap().character(), 'A');
        assert_eq!(terminal.screen().cell(1, 1).unwrap().character(), 'B');
    }

    #[test]
    fn non_kitty_apc_and_oversized_apc_do_not_eat_following_utf8_text() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        parser.advance(&mut terminal, "é".as_bytes()).unwrap();
        parser
            .advance(&mut terminal, b"\x1b_Xanything\x1b\\")
            .unwrap();
        let mut oversized = b"\x1b_G".to_vec();
        oversized.resize(crate::kitty_codec::MAX_APC_BYTES + 8, b'x');
        oversized.extend_from_slice(b"\x1b\\");
        parser.advance(&mut terminal, &oversized).unwrap();
        parser.advance(&mut terminal, "界".as_bytes()).unwrap();
        assert_eq!(terminal.screen().cell(0, 0).unwrap().character(), 'é');
        assert_eq!(terminal.screen().cell(0, 1).unwrap().character(), '界');
        assert!(
            terminal.graphics_placements().is_empty(),
            "{:?} {:?}",
            terminal.graphics_placements(),
            terminal.dimensions()
        );
    }

    #[test]
    fn incomplete_apc_is_retained_across_parser_calls() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        parser.advance(&mut terminal, b"\x1b_").unwrap();
        parser
            .advance(&mut terminal, b"Ga=t,f=24,s=1,v=1,i=3;AQID")
            .unwrap();
        assert!(!terminal.has_graphics_image(3));
        parser.advance(&mut terminal, b"\x1b\\").unwrap();
        assert!(terminal.has_graphics_image(3));
    }

    #[test]
    fn placements_follow_scrollback_and_are_screen_local() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        parser
            .advance(
                &mut terminal,
                b"\x1b_Ga=T,f=24,s=1,v=1,i=9,c=1,r=1;AQID\x1b\\",
            )
            .unwrap();
        assert_eq!(terminal.graphics_placements().len(), 1);
        parser.advance(&mut terminal, b"\x1b[4;1H\n").unwrap();
        assert!(terminal.graphics_placements().is_empty());
        assert!(terminal.page_up());
        assert_eq!(terminal.graphics_placements()[0].row, 0);
        terminal.switch_to_alternate_screen();
        assert!(terminal.graphics_placements().is_empty());
        terminal.switch_to_primary_screen();
        assert_eq!(terminal.graphics_placements()[0].row, 0);
    }

    #[test]
    fn placement_ids_delete_independently_while_images_remain_queryable() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        parser
            .advance(&mut terminal, b"\x1b_Ga=t,f=24,s=1,v=1,i=11;AQID\x1b\\")
            .unwrap();
        parser
            .advance(
                &mut terminal,
                b"\x1b_Ga=p,i=11,p=1,c=1,r=1\x1b\\\x1b_Ga=p,i=11,p=2,c=1,r=1\x1b\\",
            )
            .unwrap();
        assert_eq!(terminal.graphics_placements().len(), 2);
        parser
            .advance(
                &mut terminal,
                b"\x1b_Ga=d,d=p,i=11,p=1\x1b\\\x1b_Ga=q,i=11\x1b\\",
            )
            .unwrap();
        assert_eq!(terminal.graphics_placements().len(), 1);
        assert_eq!(
            terminal.take_graphics_reply().unwrap(),
            b"\x1b_Gi=11;OK\x1b\\"
        );
        parser
            .advance(&mut terminal, b"\x1b_Ga=d,d=a\x1b\\\x1b_Ga=q,i=11\x1b\\")
            .unwrap();
        assert!(terminal.graphics_placements().is_empty());
        assert_eq!(
            terminal.take_graphics_reply().unwrap(),
            b"\x1b_Gi=11;OK\x1b\\"
        );
    }

    #[test]
    fn escape_underscore_inside_osc_is_not_an_apc() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        parser
            .advance(
                &mut terminal,
                b"\x1b]0;title\x1b_Ga=t,f=24,s=1,v=1,i=4;AQID\x1b\\\x07A",
            )
            .unwrap();
        assert!(!terminal.has_graphics_image(4));
        assert_eq!(terminal.screen().cell(0, 0).unwrap().character(), 'A');
    }

    #[test]
    fn resize_clips_and_restores_placements_without_discarding_images() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        terminal.switch_to_alternate_screen();
        parser
            .advance(
                &mut terminal,
                b"\x1b[4;1H\x1b_Ga=T,f=24,s=1,v=1,i=21,c=1,r=1;AQID\x1b\\",
            )
            .unwrap();
        assert_eq!(terminal.graphics_placements()[0].row, 3);
        terminal.resize(TerminalDimensions::new(12, 2).unwrap());
        assert!(terminal.graphics_placements().is_empty());
        terminal.resize(TerminalDimensions::new(12, 4).unwrap());
        assert_eq!(terminal.graphics_placements()[0].row, 3);
    }

    #[test]
    fn fastfetch_q2_multipart_transmit_does_not_reply_and_keeps_cursor() {
        let mut png_data = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_data, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[255, 0, 0, 255])
                .unwrap();
        }
        let payload = base64::engine::general_purpose::STANDARD.encode(png_data);
        let split = (payload.len() / 2 / 4) * 4;
        let first = format!(
            "\x1b_Ga=T,f=100,t=d,s=640,v=474,i=71,c=24,r=9,C=1,q=2,m=1;{}\x1b\\",
            &payload[..split]
        );
        let last = format!("\x1b_Gm=0,q=2;{}\x1b\\", &payload[split..]);
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        parser.advance(&mut terminal, first.as_bytes()).unwrap();
        parser.advance(&mut terminal, last.as_bytes()).unwrap();

        assert_eq!(terminal.take_graphics_reply(), None);
        let placement = terminal.graphics_placements().pop().unwrap();
        assert_eq!((placement.columns, placement.rows), (24, 9));
        assert_eq!(
            (terminal.cursor().row(), terminal.cursor().column()),
            (0, 0)
        );
    }

    #[test]
    fn graphics_quiet_levels_control_success_and_error_replies() {
        for (quiet, success_reply, error_reply) in
            [(0, true, true), (1, false, true), (2, false, false)]
        {
            let mut parser = TerminalParser::new();
            let mut terminal = terminal();
            let valid = format!("\x1b_Ga=t,f=24,s=1,v=1,i=51,q={quiet};AQID\x1b\\");
            parser.advance(&mut terminal, valid.as_bytes()).unwrap();
            assert_eq!(terminal.take_graphics_reply().is_some(), success_reply);

            let mut parser = TerminalParser::new();
            let invalid = format!("\x1b_Ga=t,f=24,s=1,v=1,i=52,q={quiet};AQI*\x1b\\");
            parser.advance(&mut terminal, invalid.as_bytes()).unwrap();
            assert_eq!(terminal.take_graphics_reply().is_some(), error_reply);
        }
    }

    #[test]
    fn multipart_quiet_mode_is_inherited_or_overridden_by_final_chunk() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        parser
            .advance(
                &mut terminal,
                b"\x1b_Ga=t,f=24,s=1,v=1,i=61,q=2,m=1;AQID\x1b\\",
            )
            .unwrap();
        parser
            .advance(&mut terminal, b"\x1b_Gm=0;BA==\x1b\\")
            .unwrap();
        assert_eq!(terminal.take_graphics_reply(), None);

        parser
            .advance(
                &mut terminal,
                b"\x1b_Ga=t,f=24,s=2,v=1,i=62,q=0,m=1;AQID\x1b\\",
            )
            .unwrap();
        parser
            .advance(&mut terminal, b"\x1b_Gm=0,q=2;BAUG\x1b\\")
            .unwrap();
        assert_eq!(terminal.take_graphics_reply(), None);

        parser
            .advance(
                &mut terminal,
                b"\x1b_Ga=t,f=24,s=2,v=1,i=63,q=2,m=1;AQID\x1b\\",
            )
            .unwrap();
        parser
            .advance(&mut terminal, b"\x1b_Gm=0,q=0;BAUG\x1b\\")
            .unwrap();
        assert_eq!(
            terminal.take_graphics_reply().unwrap(),
            b"\x1b_Gi=63;OK\x1b\\"
        );
    }

    #[test]
    fn fastfetch_real_raw_logo_transcript_is_quiet_when_requested() {
        let Some(path) = std::env::var_os("FASTFETCH_RAW_LOGO") else {
            return;
        };
        let transcript = std::fs::read(path).unwrap();
        let mut parser = TerminalParser::new();
        let mut terminal = TerminalState::new(TerminalDimensions::new(80, 24).unwrap());
        for chunk in transcript.chunks(2048) {
            parser.advance(&mut terminal, chunk).unwrap();
        }
        assert_eq!(terminal.take_graphics_reply(), None);
        let placement = terminal.graphics_placements().pop().unwrap();
        assert_eq!((placement.columns, placement.rows), (24, 9));
        assert_eq!((placement.image.width, placement.image.height), (640, 474));
        assert_eq!(
            (terminal.cursor().row(), terminal.cursor().column()),
            (0, 0)
        );
    }

    #[test]
    fn fastfetch_full_pty_capture_keeps_logo_while_rendering_modules() {
        let Some(path) = std::env::var_os("FASTFETCH_PTY_CAPTURE") else {
            return;
        };
        let transcript = std::fs::read(path).unwrap();
        let mut parser = TerminalParser::new();
        let mut terminal = TerminalState::new(TerminalDimensions::new(80, 29).unwrap());
        for chunk in transcript.chunks(2048) {
            parser.advance(&mut terminal, chunk).unwrap();
        }

        assert_eq!(terminal.take_graphics_reply(), None);
        assert_eq!(terminal.graphics_image_dimensions(71), Some((640, 474)));
        // The real capture outputs enough module rows to scroll the logo above the
        // 29-row viewport. Its image data remains available even when its placement
        // is no longer visible.
        assert!(terminal.graphics_placements().is_empty());
    }

    #[test]
    fn erase_display_clear_and_scrollback_erase_remove_graphics_placements() {
        let mut parser = TerminalParser::new();
        let mut terminal = terminal();
        parser
            .advance(
                &mut terminal,
                b"\x1b_Ga=T,f=24,s=1,v=1,i=30,c=2,r=2;AQID\x1b\\",
            )
            .unwrap();
        assert_eq!(terminal.graphics_placements().len(), 1);
        parser.advance(&mut terminal, b"\x1b[H\x1b[2J").unwrap();
        assert!(terminal.graphics_placements().is_empty());

        parser
            .advance(
                &mut terminal,
                b"\x1b_Ga=T,f=24,s=1,v=1,i=31,c=1,r=1;AQID\x1b\\\x1b[4;1H\n",
            )
            .unwrap();
        assert!(terminal.page_up());
        assert_eq!(terminal.graphics_placements().len(), 1);
        parser.advance(&mut terminal, b"\x1b[3J").unwrap();
        assert!(terminal.graphics_placements().is_empty());

        parser
            .advance(
                &mut terminal,
                b"\x1b_Ga=T,f=24,s=1,v=1,i=32,c=1,r=1;AQID\x1b\\",
            )
            .unwrap();
        terminal.hard_reset();
        assert!(terminal.graphics_placements().is_empty());
    }
}
