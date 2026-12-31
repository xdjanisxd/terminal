use super::{Selection, SelectionPoint, SelectionUnit};
use crate::{Cell, ScreenKind, TerminalState};

/// Moves the copy-mode cursor through the retained Primary screen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyModeMotion {
    Left,
    Right,
    Up,
    Down,
    RowStart,
    RowEnd,
    NextWord,
    PreviousWord,
    PageDown,
    PageUp,
}

impl TerminalState {
    /// Starts navigation at the live cursor or at the top of a scrolled viewport.
    pub fn enter_copy_mode(&mut self) -> bool {
        if self.active_screen() != ScreenKind::Primary || self.copy_mode_active() {
            return false;
        }
        let cursor = self.cursor();
        let (row, column) = if self.viewport_offset() == 0 {
            (cursor.row(), cursor.column())
        } else {
            (0, 0)
        };
        let point = self.normalize_copy_mode_point(SelectionPoint {
            row: self.copy_mode_viewport_top() + row,
            column,
        });
        self.selection = Some(Selection {
            screen: ScreenKind::Primary,
            anchor_start: point,
            anchor_end: point,
            focus_start: point,
            focus_end: point,
            unit: SelectionUnit::CopyMode,
            active: false,
        });
        true
    }

    pub fn copy_mode_active(&self) -> bool {
        self.copy_mode_selection().is_some()
    }

    /// Returns the copy cursor as a viewport-relative `(row, column)` pair.
    pub fn copy_mode_cursor(&self) -> Option<(usize, usize)> {
        let point = self.copy_mode_selection()?.focus_start;
        let row = point.row.checked_sub(self.copy_mode_viewport_top())?;
        (row < self.dimensions().rows()).then_some((row, point.column))
    }

    /// Starts a characterwise selection at the cursor or clears its highlight.
    pub fn toggle_copy_mode_selection(&mut self) -> bool {
        let Some(mut selection) = self.copy_mode_selection() else {
            return false;
        };
        selection.anchor_start = selection.focus_start;
        selection.anchor_end = selection.focus_end;
        selection.active = !selection.active;
        self.selection = Some(selection);
        true
    }

    /// Leaves copy mode and resumes following live output.
    pub fn exit_copy_mode(&mut self) -> bool {
        if !self.copy_mode_active() {
            return false;
        }
        self.selection = None;
        self.return_to_live_viewport();
        true
    }

    /// Keeps the selection and cursor visible after scrollback changes or reflow.
    pub fn reconcile_copy_mode(&mut self) -> bool {
        let Some(mut selection) = self.copy_mode_selection() else {
            return false;
        };
        let anchor = self.normalize_copy_mode_point(selection.anchor_start);
        let focus = self.normalize_copy_mode_point(selection.focus_start);
        let changed = anchor != selection.anchor_start || focus != selection.focus_start;
        selection.anchor_start = anchor;
        selection.anchor_end = anchor;
        selection.focus_start = focus;
        selection.focus_end = focus;
        self.selection = Some(selection);
        self.reveal_copy_mode_point(focus) || changed
    }

    pub fn move_copy_mode(&mut self, motion: CopyModeMotion) -> bool {
        let reconciled = self.reconcile_copy_mode();
        let Some(mut selection) = self.copy_mode_selection() else {
            return false;
        };
        let focus = selection.focus_start;
        let rows = self.dimensions().rows();
        let next = match motion {
            CopyModeMotion::Left | CopyModeMotion::Right => {
                let next = self.caret_step(focus, motion == CopyModeMotion::Right);
                if next.row == focus.row { next } else { focus }
            }
            CopyModeMotion::Up | CopyModeMotion::PageUp => SelectionPoint {
                row: focus
                    .row
                    .saturating_sub(if motion == CopyModeMotion::Up {
                        1
                    } else {
                        rows
                    })
                    .max(self.selection_history_origin()),
                ..focus
            },
            CopyModeMotion::Down | CopyModeMotion::PageDown => SelectionPoint {
                row: focus.row
                    + if motion == CopyModeMotion::Down {
                        1
                    } else {
                        rows
                    },
                ..focus
            },
            CopyModeMotion::RowStart => SelectionPoint { column: 0, ..focus },
            CopyModeMotion::RowEnd => SelectionPoint {
                column: self.copy_mode_row_end(focus.row),
                ..focus
            },
            CopyModeMotion::NextWord => self.copy_mode_next_word(focus),
            CopyModeMotion::PreviousWord => self.copy_mode_previous_word(focus),
        };
        let next = self.normalize_copy_mode_point(next);
        if next == focus {
            return reconciled;
        }
        match motion {
            CopyModeMotion::PageUp => self.scroll_viewport_rows((focus.row - next.row) as i32),
            CopyModeMotion::PageDown => self.scroll_viewport_rows(-((next.row - focus.row) as i32)),
            _ => false,
        };
        if !selection.active {
            selection.anchor_start = next;
            selection.anchor_end = next;
        }
        selection.focus_start = next;
        selection.focus_end = next;
        self.selection = Some(selection);
        self.reveal_copy_mode_point(next);
        true
    }

    fn copy_mode_selection(&self) -> Option<Selection> {
        self.selection.filter(|selection| {
            selection.is_copy_mode() && selection.screen == self.active_screen()
        })
    }

    fn copy_mode_viewport_top(&self) -> usize {
        self.selection_history_origin() + self.scrollback_len() - self.viewport_offset()
    }

    fn copy_mode_last_row(&self) -> usize {
        self.selection_history_origin() + self.scrollback_len() + self.dimensions().rows() - 1
    }

    fn normalize_copy_mode_point(&self, mut point: SelectionPoint) -> SelectionPoint {
        let origin = self.selection_history_origin();
        if point.row < origin {
            return SelectionPoint {
                row: origin,
                column: 0,
            };
        }
        point.row = point.row.min(self.copy_mode_last_row());
        let width = self.selection_row_wrap_columns(point.row);
        let width = if width == 0 {
            self.dimensions().columns()
        } else {
            width
        };
        point.column = point.column.min(width - 1);
        self.normalize_caret(point)
    }

    fn reveal_copy_mode_point(&mut self, point: SelectionPoint) -> bool {
        let top = self.copy_mode_viewport_top();
        let bottom = top + self.dimensions().rows() - 1;
        if point.row < top {
            self.scroll_viewport_rows((top - point.row) as i32)
        } else if point.row > bottom {
            self.scroll_viewport_rows(-((point.row - bottom) as i32))
        } else {
            false
        }
    }

    fn copy_mode_row(&self, row: usize) -> &[Cell] {
        let Some(row) = row.checked_sub(self.selection_history_origin()) else {
            return &[];
        };
        let history = self.scrollback_len();
        if row < history {
            self.scrollback_row(row).unwrap_or_default()
        } else {
            self.screen().row(row - history).unwrap_or_default()
        }
    }

    fn copy_mode_row_end(&self, row: usize) -> usize {
        self.copy_mode_row(row)
            .iter()
            .rposition(Cell::has_printable_base)
            .unwrap_or(0)
    }

    fn copy_mode_next_word(&self, focus: SelectionPoint) -> SelectionPoint {
        let mut run = self.word_class(focus.row, focus.column);
        let mut start = focus.column + 1;
        for row in focus.row..=self.copy_mode_last_row() {
            let cells = self.copy_mode_row(row);
            let wrap_width = self.selection_row_wrap_columns(row);
            let width = if wrap_width == 0 {
                cells.len()
            } else {
                wrap_width
            };
            for (column, cell) in cells.iter().enumerate().take(width).skip(start) {
                if cell.is_wide_continuation() {
                    continue;
                }
                let class = self.word_class(row, column);
                if class != 0 && class != run {
                    return SelectionPoint { row, column };
                }
                run = class;
            }
            if wrap_width == 0 {
                run = 0;
            }
            start = 0;
        }
        focus
    }

    fn copy_mode_previous_word(&self, focus: SelectionPoint) -> SelectionPoint {
        let class_at = |point: SelectionPoint| self.word_class(point.row, point.column);
        let mut point = focus;
        let current_class = class_at(focus);

        // From inside a run, move to its beginning. From its beginning,
        // continue to the preceding run, as Vim's b motion does.
        if current_class != 0
            && self
                .copy_mode_previous_point(point)
                .is_some_and(|previous| class_at(previous) == current_class)
        {
            while let Some(previous) = self.copy_mode_previous_point(point) {
                if class_at(previous) != current_class {
                    break;
                }
                point = previous;
            }
            return point;
        }

        let mut target_class = 0;
        while let Some(previous) = self.copy_mode_previous_point(point) {
            point = previous;
            let class = class_at(point);
            if class != 0 {
                target_class = class;
                break;
            }
        }
        if target_class == 0 {
            return focus;
        }
        while let Some(previous) = self.copy_mode_previous_point(point) {
            if class_at(previous) != target_class {
                break;
            }
            point = previous;
        }
        point
    }

    fn copy_mode_previous_point(&self, point: SelectionPoint) -> Option<SelectionPoint> {
        if point.column > 0 {
            Some(SelectionPoint {
                column: point.column - 1,
                ..point
            })
        } else if point.row > self.selection_history_origin() {
            let row = point.row - 1;
            Some(SelectionPoint {
                row,
                column: self.copy_mode_row_end(row),
            })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{TerminalDimensions, TerminalState};

    #[test]
    fn copy_mode_row_handles_rows_before_history_origin() {
        let mut state = TerminalState::new(TerminalDimensions::new(4, 2).unwrap());
        state.index();
        state.index();
        assert_eq!(state.scrollback_len(), 1);
        state.erase_scrollback();
        assert_eq!(state.selection_history_origin(), 1);

        assert!(state.copy_mode_row(0).is_empty());
        assert_eq!(state.copy_mode_row(1).len(), 4);
    }
}
