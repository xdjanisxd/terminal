//! Encode input against modes selected by terminal output.

use crate::{CursorKeyMode, InputModes, MouseEncoding, MouseTracking};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CursorKey {
    Up,
    Down,
    Right,
    Left,
}

/// Editing keys whose conventional encodings do not depend on cursor-key mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditingKey {
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FunctionKey {
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct KeyModifiers {
    pub shift: bool,
    pub alt: bool,
    pub control: bool,
}

/// PC-style xterm function keys are independent of cursor/keypad and screen modes.
pub fn encode_function_key(key: FunctionKey, modifiers: KeyModifiers) -> Vec<u8> {
    let modifier = 1
        + u8::from(modifiers.shift)
        + 2 * u8::from(modifiers.alt)
        + 4 * u8::from(modifiers.control);
    let (number, suffix) = match key {
        FunctionKey::F1 => (1, 'P'),
        FunctionKey::F2 => (1, 'Q'),
        FunctionKey::F3 => (1, 'R'),
        FunctionKey::F4 => (1, 'S'),
        FunctionKey::F5 => (15, '~'),
        FunctionKey::F6 => (17, '~'),
        FunctionKey::F7 => (18, '~'),
        FunctionKey::F8 => (19, '~'),
        FunctionKey::F9 => (20, '~'),
        FunctionKey::F10 => (21, '~'),
        FunctionKey::F11 => (23, '~'),
        FunctionKey::F12 => (24, '~'),
    };
    if modifier != 1 {
        format!("\x1b[{number};{modifier}{suffix}").into_bytes()
    } else if suffix == '~' {
        format!("\x1b[{number}~").into_bytes()
    } else {
        vec![0x1b, b'O', suffix as u8]
    }
}

pub fn encode_editing_key(_modes: InputModes, key: EditingKey) -> &'static [u8] {
    match key {
        EditingKey::Delete => b"\x1b[3~",
        EditingKey::Home => b"\x1b[H",
        EditingKey::End => b"\x1b[F",
        EditingKey::PageUp => b"\x1b[5~",
        EditingKey::PageDown => b"\x1b[6~",
    }
}

pub fn encode_cursor_key(modes: InputModes, key: CursorKey) -> &'static [u8] {
    match (modes.cursor_keys(), key) {
        (CursorKeyMode::Normal, CursorKey::Up) => b"\x1b[A",
        (CursorKeyMode::Normal, CursorKey::Down) => b"\x1b[B",
        (CursorKeyMode::Normal, CursorKey::Right) => b"\x1b[C",
        (CursorKeyMode::Normal, CursorKey::Left) => b"\x1b[D",
        (CursorKeyMode::Application, CursorKey::Up) => b"\x1bOA",
        (CursorKeyMode::Application, CursorKey::Down) => b"\x1bOB",
        (CursorKeyMode::Application, CursorKey::Right) => b"\x1bOC",
        (CursorKeyMode::Application, CursorKey::Left) => b"\x1bOD",
    }
}

pub fn encode_control_cursor_key(key: CursorKey) -> Option<&'static [u8]> {
    match key {
        CursorKey::Right => Some(b"\x1b[1;5C"),
        CursorKey::Left => Some(b"\x1b[1;5D"),
        CursorKey::Up | CursorKey::Down => None,
    }
}

/// Xterm modifier parameter: 1 + Shift + 2*Alt + 4*Control.
pub fn encode_modified_cursor_key(modes: InputModes, key: CursorKey, modifier: u8) -> Vec<u8> {
    if modifier == 1 {
        return encode_cursor_key(modes, key).to_vec();
    }
    let suffix = match key {
        CursorKey::Up => 'A',
        CursorKey::Down => 'B',
        CursorKey::Right => 'C',
        CursorKey::Left => 'D',
    };
    format!("\x1b[1;{modifier}{suffix}").into_bytes()
}

pub fn encode_modified_editing_key(modes: InputModes, key: EditingKey, modifier: u8) -> Vec<u8> {
    if modifier == 1 {
        return encode_editing_key(modes, key).to_vec();
    }
    let number = match key {
        EditingKey::Delete => 3,
        EditingKey::PageUp => 5,
        EditingKey::PageDown => 6,
        EditingKey::Home | EditingKey::End => return encode_editing_key(modes, key).to_vec(),
    };
    format!("\x1b[{number};{modifier}~").into_bytes()
}

pub fn encode_focus(modes: InputModes, focused: bool) -> Option<&'static [u8]> {
    modes
        .focus_reporting()
        .then_some(if focused { b"\x1b[I" } else { b"\x1b[O" })
}

/// Preserve pasted text and whitespace while excluding terminal control characters.
pub fn encode_paste(modes: InputModes, text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + if modes.bracketed_paste() { 12 } else { 0 });
    if modes.bracketed_paste() {
        bytes.extend_from_slice(b"\x1b[200~");
    }
    for character in text.chars() {
        if !character.is_control() || matches!(character, '\t' | '\n' | '\r') {
            bytes.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    if modes.bracketed_paste() {
        bytes.extend_from_slice(b"\x1b[201~");
    }
    bytes
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

impl MouseButton {
    fn code(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MouseEvent {
    Press(MouseButton),
    Release(MouseButton),
    Move(Option<MouseButton>),
    WheelUp,
    WheelDown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MouseModifiers {
    pub shift: bool,
    pub alt: bool,
    pub control: bool,
}

/// Coordinates are zero-based terminal cells. Out-of-range legacy reports are omitted.
pub fn encode_mouse(
    modes: InputModes,
    event: MouseEvent,
    column: usize,
    row: usize,
    modifiers: MouseModifiers,
) -> Option<Vec<u8>> {
    let tracking = modes.mouse_tracking();
    if tracking == MouseTracking::Off {
        return None;
    }
    let (base, release) = match event {
        MouseEvent::Press(button) => (button.code(), false),
        MouseEvent::Release(button) => (button.code(), true),
        MouseEvent::Move(button) if tracking == MouseTracking::Any => {
            (button.map_or(3, MouseButton::code) + 32, false)
        }
        MouseEvent::Move(Some(button)) if tracking == MouseTracking::Drag => {
            (button.code() + 32, false)
        }
        MouseEvent::Move(_) => return None,
        MouseEvent::WheelUp => (64, false),
        MouseEvent::WheelDown => (65, false),
    };
    let flags = (u8::from(modifiers.shift) * 4)
        | (u8::from(modifiers.alt) * 8)
        | (u8::from(modifiers.control) * 16);
    let code = base | flags;
    match modes.mouse_encoding() {
        MouseEncoding::Sgr => {
            let column = column.checked_add(1)?;
            let row = row.checked_add(1)?;
            let suffix = if release { 'm' } else { 'M' };
            Some(format!("\x1b[<{code};{column};{row}{suffix}").into_bytes())
        }
        MouseEncoding::Legacy => {
            let column = u8::try_from(column.checked_add(33)?).ok()?;
            let row = u8::try_from(row.checked_add(33)?).ok()?;
            let code = if release { 3 | flags } else { code };
            Some(vec![0x1b, b'[', b'M', code + 32, column, row])
        }
    }
}
