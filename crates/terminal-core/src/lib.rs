//! Platform-independent terminal screen models.

mod cell;
mod cursor;
mod dimensions;
mod grapheme;
mod graphics;
mod grid;
mod input;
mod keyboard;
mod kitty_codec;
pub use keyboard::{
    KeyboardEvent, KeyboardEventKind, KeyboardInput, KeyboardKey, KeyboardModifiers,
    encode_kitty_key,
};
mod modes;
mod palette;
mod parser;
mod reflow;
mod reply;
mod screens;
mod scrollback;
mod scrolling;
mod selection;
mod state;
mod tabs;
mod throughput;

pub use cell::{
    Cell, CellAttributes, CellColor, CellOccupancy, InverseVideo, ItalicStyle, MAX_COMBINING_MARKS,
    MAX_GRAPHEME_SCALARS, TextIntensity, UnderlineStyle,
};
pub use cursor::{Cursor, CursorError};
pub use dimensions::{DimensionsError, MAX_COLUMNS, MAX_GRID_CELLS, MAX_ROWS, TerminalDimensions};
pub use graphics::{GraphicsImage, GraphicsPlacement};
pub use grid::ScreenGrid;
pub use input::{
    CursorKey, EditingKey, FunctionKey, KeyModifiers, MouseButton, MouseEvent, MouseModifiers,
    encode_control_cursor_key, encode_cursor_key, encode_editing_key, encode_focus,
    encode_function_key, encode_modified_cursor_key, encode_modified_editing_key, encode_mouse,
    encode_paste,
};
pub use modes::{
    AutoWrapMode, CharacterInsertionMode, CursorKeyMode, CursorShape, CursorStyle,
    CursorVisibility, InputModes, MouseEncoding, MouseTracking, TerminalModes,
};
pub use palette::default_indexed_color;
pub use parser::{MAX_OSC52_DECODED_BYTES, Osc52Policy, TerminalParser, TerminalParserError};
pub use reply::{DefaultColorChannel, MAX_PENDING_REPLIES, TerminalReply, TerminalReplyBytes};
pub use screens::ScreenKind;
pub use scrollback::MAX_SCROLLBACK_ROWS;
pub use scrolling::VerticalScrollingMargins;
pub use selection::CopyModeMotion;
pub use state::{
    CommandInput, CursorMovement, EraseDirection, EraseRegion, PrintError, TerminalState,
};
pub use throughput::CoreThroughputStats;
