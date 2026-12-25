use super::{ScreenKind, TerminalState};

/// Input classification retained across a PTY write, without storing typed text.
#[derive(Clone, Copy, Debug)]
pub enum CommandInput {
    Edit,
    Submit,
    Cancel,
}

impl CommandInput {
    pub fn classify(bytes: &[u8]) -> Self {
        match bytes {
            b"\r" => Self::Submit,
            _ if bytes.iter().any(|b| matches!(b, 3 | 4 | 10 | 13)) => Self::Cancel,
            _ => Self::Edit,
        }
    }
}

#[derive(Debug)]
pub(super) struct Prompt {
    text: String,
    columns: usize,
    row: usize,
}

#[derive(Debug, Default)]
pub(super) enum Detection {
    #[default]
    Idle,
    Editing(Prompt),
    Submitted(Prompt),
    Running(Prompt),
    Returned(Prompt),
    Blocked,
}

impl TerminalState {
    fn output_row(&self) -> usize {
        self.selection_history_origin() + self.scrollback_len() + self.cursor().row()
    }

    fn prompt_prefix(&self, row: usize, columns: usize) -> Option<String> {
        let mut text = String::new();
        for column in 0..columns {
            let cell = self.selection_cell(row, column)?;
            if cell.occupancy() != crate::CellOccupancy::WideContinuation {
                text.push(cell.character());
                text.extend(cell.grapheme_tail());
            }
        }
        Some(text)
    }

    fn visible_prompt(&self) -> Option<Prompt> {
        let row = self.output_row();
        let columns = self.cursor().column();
        let text = self.prompt_prefix(row, columns)?;
        if text.trim() == ">" || !text.trim_end().ends_with(['$', '#', '%', '>', '❯', '➜']) {
            return None;
        }
        Some(Prompt { text, columns, row })
    }

    /// Observe only successfully queued keyboard input. Never retain command bytes.
    pub fn record_command_input(&mut self, input: CommandInput) {
        use Detection::*;
        if self.active_screen() != ScreenKind::Primary {
            return;
        }
        if !self.input_modes.bracketed_paste() {
            if matches!(self.detection, Running(_)) {
                self.detection = Blocked;
            }
            return;
        }
        if !self.detected_prompt_matches() {
            self.last_command_output = None;
        }
        let prior = std::mem::take(&mut self.detection);
        if !matches!(input, CommandInput::Edit) {
            self.last_command_output = None;
            // An outer OSC 133 span (e.g. the local ssh invocation) must not
            // capture the entire interactive session on disconnect.
            self.command_output_start = None;
        }
        self.detection = match (prior, input) {
            (Editing(p), CommandInput::Submit) => Submitted(p),
            (Editing(p), CommandInput::Edit) => Editing(p),
            (Idle | Returned(_), CommandInput::Edit) => {
                self.visible_prompt().map_or(Blocked, Editing)
            }
            _ => Blocked,
        };
    }

    pub(super) fn paste_transition(&mut self, enabled: bool) {
        use Detection::*;
        if self.active_screen() != ScreenKind::Primary {
            return;
        }
        if matches!(self.detection, Returned(_)) {
            self.cancel_detection();
        }
        let row = self.output_row();
        // Readline disables paste after the command newline, ZLE before it.
        // Both redraw the prompt on the row where paste becomes enabled.
        self.detection = match (std::mem::take(&mut self.detection), enabled) {
            (Submitted(p), false)
                if (row == p.row || row == p.row + 1)
                    && !self.selection_row_wrapped(p.row)
                    && self.prompt_prefix(p.row, p.columns).as_ref() == Some(&p.text)
                    && (p.columns..self.dimensions().columns()).any(|col| {
                        self.selection_cell(p.row, col)
                            .is_some_and(|c| !c.character().is_whitespace())
                    }) =>
            {
                Running(p)
            }
            (Running(mut p), true) if row > p.row => {
                self.capture_output((p.row + 1, 0), (row, 0));
                p.row = row;
                Returned(p)
            }
            _ => Idle,
        };
    }

    pub(super) fn detected_prompt_matches(&self) -> bool {
        // Bash prints PS1 after enabling paste, possibly in a later PTY read.
        // Validate at copy time so a partial prompt cannot publish a capture.
        match &self.detection {
            Detection::Returned(p) => {
                self.output_row() == p.row
                    && self.cursor().column() == p.columns
                    && self.prompt_prefix(p.row, p.columns).as_ref() == Some(&p.text)
            }
            _ => true,
        }
    }

    pub(super) fn cancel_detection(&mut self) {
        if matches!(self.detection, Detection::Returned(_)) {
            self.last_command_output = None;
        }
        self.detection = Detection::Idle;
    }
}
