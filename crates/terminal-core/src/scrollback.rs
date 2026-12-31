use std::collections::VecDeque;

use crate::{Cell, CellOccupancy};

/// Maximum number of complete Primary-screen rows retained as scrollback.
///
/// At capacity, capturing a newer row evicts the oldest row. This is a fixed
/// project-owned bound; runtime configuration is intentionally deferred.
pub const MAX_SCROLLBACK_ROWS: usize = 10_000;

/// Bounded ordered storage for complete historical screen rows.
#[derive(Debug)]
pub(crate) struct Scrollback {
    rows: VecDeque<Vec<Cell>>,
    wrapped: VecDeque<usize>,
    capacity: usize,
}

impl Scrollback {
    pub(crate) fn new() -> Self {
        Self {
            rows: VecDeque::new(),
            wrapped: VecDeque::new(),
            capacity: MAX_SCROLLBACK_ROWS,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn row(&self, index: usize) -> Option<&[Cell]> {
        self.rows.get(index).map(Vec::as_slice)
    }

    pub(crate) fn push(&mut self, row: &[Cell]) {
        self.push_wrapped(row, 0);
    }

    pub(crate) fn row_wrap_columns(&self, row: usize) -> usize {
        self.wrapped.get(row).copied().unwrap_or(0)
    }

    pub(crate) fn push_wrapped(&mut self, row: &[Cell], wrapped: usize) {
        if self.capacity != 0 {
            self.push_owned(row.to_vec(), wrapped);
        }
    }

    pub(crate) fn push_owned(&mut self, row: Vec<Cell>, wrapped: usize) {
        debug_assert!(row_is_valid(&row));
        if self.capacity == 0 {
            return;
        }
        if self.rows.len() == self.capacity {
            self.rows.pop_front();
            self.wrapped.pop_front();
        }
        self.rows.push_back(row);
        self.wrapped.push_back(wrapped);
    }

    pub(crate) fn pop(&mut self) -> Option<(Vec<Cell>, usize)> {
        Some((self.rows.pop_back()?, self.wrapped.pop_back().unwrap()))
    }

    pub(crate) fn replace_rows(&mut self, rows: impl Iterator<Item = (Vec<Cell>, usize)>) {
        self.rows.clear();
        self.wrapped.clear();
        for (row, wrapped) in rows {
            self.push_owned(row, wrapped);
        }
    }

    pub(crate) fn drain_rows(&mut self) -> impl Iterator<Item = (Vec<Cell>, usize)> + '_ {
        self.rows.drain(..).zip(self.wrapped.drain(..))
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn configure_diagnostic(&mut self, capacity: usize) {
        assert!(crate::throughput::enabled());
        assert!(capacity <= MAX_SCROLLBACK_ROWS);
        self.rows.clear();
        self.wrapped.clear();
        self.capacity = capacity;
    }
}

fn row_is_valid(row: &[Cell]) -> bool {
    row.iter()
        .enumerate()
        .all(|(column, cell)| match cell.occupancy() {
            CellOccupancy::Single => true,
            CellOccupancy::WideLead => row
                .get(column + 1)
                .is_some_and(|next| next.occupancy() == CellOccupancy::WideContinuation),
            CellOccupancy::WideContinuation => {
                column > 0 && row[column - 1].occupancy() == CellOccupancy::WideLead
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_capacities_keep_exact_order_or_retain_no_rows() {
        for capacity in [0, 2] {
            let mut history = Scrollback::new();
            history.capacity = capacity;
            for character in 'a'..='d' {
                history.push(&[Cell::new(character, Default::default())]);
            }
            assert_eq!(history.len(), capacity);
            if capacity != 0 {
                assert_eq!(history.row(0).unwrap()[0].character(), 'c');
                assert_eq!(history.row(1).unwrap()[0].character(), 'd');
            }
        }
    }

    #[test]
    fn evicts_the_oldest_row_when_at_capacity() {
        let mut scrollback = Scrollback::new();
        for character in 0..=MAX_SCROLLBACK_ROWS {
            scrollback.push(&[Cell::new(
                char::from_u32(u32::from(b'A') + u32::try_from(character % 26).unwrap()).unwrap(),
                Default::default(),
            )]);
        }

        assert_eq!(scrollback.len(), MAX_SCROLLBACK_ROWS);
        assert_eq!(scrollback.row(0).unwrap()[0].character(), 'B');
    }

    #[test]
    fn new_allocates_lazily_and_caps_at_max_scrollback_rows() {
        let mut scrollback = Scrollback::new();
        assert_eq!(scrollback.len(), 0);
        assert_eq!(scrollback.rows.capacity(), 0);
        assert_eq!(scrollback.wrapped.capacity(), 0);
        assert_eq!(scrollback.capacity(), MAX_SCROLLBACK_ROWS);

        for row in 0..=MAX_SCROLLBACK_ROWS {
            scrollback.push(&[Cell::new(
                char::from_u32(u32::from(b'a') + u32::try_from(row % 26).unwrap()).unwrap(),
                Default::default(),
            )]);
        }

        assert_eq!(scrollback.len(), MAX_SCROLLBACK_ROWS);
        assert_eq!(scrollback.row(0).unwrap()[0].character(), 'b');
    }
}
