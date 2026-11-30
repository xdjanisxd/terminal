use std::collections::HashSet;
use std::ops::{Deref, DerefMut};

use crate::reflow::{Reflow, ReflowPoint};
use crate::selection::Selection;
use crate::{
    Cell, CellAttributes, Cursor, ScreenGrid, TerminalDimensions, VerticalScrollingMargins,
    scrollback::Scrollback,
};

/// Selects the terminal screen receiving semantic operations.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScreenKind {
    /// The normal terminal screen, active by default.
    #[default]
    Primary,
    /// The independent alternate terminal screen.
    Alternate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SavedCursor {
    cursor: Cursor,
    rendition: CellAttributes,
    origin: bool,
    character_sets: crate::state::CharacterSets,
}

#[derive(Debug)]
struct ScreenState {
    grid: ScreenGrid,
    vertical_scrolling_margins: VerticalScrollingMargins,
    wrap_pending: bool,
    saved_cursor: Option<SavedCursor>,
    scrollback: Option<Scrollback>,
    viewport_offset: usize,
    history_origin: usize,
    throughput: Option<crate::CoreThroughputStats>,
}

impl ScreenState {
    fn new(dimensions: TerminalDimensions, owns_scrollback: bool) -> Self {
        Self {
            grid: ScreenGrid::new(dimensions),
            vertical_scrolling_margins: VerticalScrollingMargins::full_screen(dimensions.rows()),
            wrap_pending: false,
            saved_cursor: None,
            scrollback: owns_scrollback.then(Scrollback::new),
            viewport_offset: 0,
            history_origin: 0,
            throughput: crate::throughput::enabled().then(crate::CoreThroughputStats::default),
        }
    }

    fn save_cursor(
        &mut self,
        rendition: CellAttributes,
        origin: bool,
        character_sets: crate::state::CharacterSets,
    ) {
        self.saved_cursor = Some(SavedCursor {
            cursor: self.grid.cursor(),
            rendition,
            origin,
            character_sets,
        });
    }

    fn restore_cursor(&mut self) -> Option<(CellAttributes, bool, crate::state::CharacterSets)> {
        let saved = self.saved_cursor?;
        let dimensions = self.grid.dimensions();
        self.grid
            .set_cursor_position(
                if saved.origin {
                    saved.cursor.row().clamp(
                        self.vertical_scrolling_margins.top(),
                        self.vertical_scrolling_margins.bottom(),
                    )
                } else {
                    saved.cursor.row().min(dimensions.rows() - 1)
                },
                saved.cursor.column().min(dimensions.columns() - 1),
            )
            .expect("clamped saved cursor is always in bounds");
        Some((saved.rendition, saved.origin, saved.character_sets))
    }

    fn reset(&mut self) {
        let owns_scrollback = self.scrollback.is_some();
        *self = Self::new(self.grid.dimensions(), owns_scrollback);
    }

    fn resize(&mut self, dimensions: TerminalDimensions) {
        self.grid.resize(dimensions);
        self.vertical_scrolling_margins = VerticalScrollingMargins::full_screen(dimensions.rows());
        self.wrap_pending = false;
        self.viewport_offset = self.viewport_offset.min(self.scrollback_len());
    }

    fn resize_primary(
        &mut self,
        dimensions: TerminalDimensions,
        selection: &mut Option<Selection>,
        auto_wrap: bool,
    ) {
        let old = self.grid.dimensions();
        if old == dimensions {
            return;
        }
        self.wrap_pending &= auto_wrap;
        if old.columns() == dimensions.columns() {
            self.resize_height(dimensions);
            if let Some(selected) = selection {
                let points = selected.reflow_points();
                if !selected.apply_reflow(
                    &points,
                    self.history_origin,
                    self.history_origin + self.scrollback_len() + dimensions.rows() - 1,
                    dimensions.columns(),
                ) {
                    *selection = None;
                }
            }
            return;
        }
        let history = self.scrollback_len();
        let origin = self.history_origin;
        let cursor = self.grid.cursor();
        let mut points = Vec::with_capacity(8);
        points.push(ReflowPoint::new(
            origin + history + cursor.row(),
            if self.wrap_pending {
                old.columns()
            } else {
                cursor.column()
            },
            false,
        ));
        let saved_index = self.saved_cursor.map(|saved| {
            points.push(ReflowPoint::new(
                origin + history + saved.cursor.row().min(old.rows() - 1),
                saved.cursor.column().min(old.columns() - 1),
                false,
            ));
            points.len() - 1
        });
        let viewport_index = points.len();
        points.push(ReflowPoint::new(
            origin + history - self.viewport_offset,
            0,
            false,
        ));
        let selection_index = points.len();
        if selection.as_ref().is_some_and(|selected| {
            !selected.is_copy_mode() && selected.reflow_points().iter().all(|p| p.row < origin)
        }) {
            *selection = None;
        }
        if let Some(selection) = selection.as_ref() {
            points.extend(selection.reflow_points());
        }
        let selection_end = points.len();
        let grid_index = points.len();
        points.push(ReflowPoint::new(origin + history, 0, false));
        for point in &mut points {
            if point.row < origin {
                point.row = origin;
                point.column = 0;
            }
            point.mapped = (usize::MAX, point.column);
        }
        let capacity = self.scrollback.as_ref().unwrap().capacity();
        let mut reflow = Reflow::new(
            dimensions.columns(),
            capacity + dimensions.rows() + old.rows().max(old.columns()),
        );
        for (row, (cells, wrapped)) in self.scrollback.as_mut().unwrap().drain_rows().enumerate() {
            reflow.push(origin + row, &cells, wrapped, &mut points);
        }
        // Empty rows below the cursor can absorb expansion before scrolling.
        let last = (cursor.row()..old.rows())
            .rfind(|&row| {
                row == cursor.row()
                    || self.grid.row_wrap_columns(row) != 0
                    || self
                        .grid
                        .row(row)
                        .unwrap()
                        .iter()
                        .any(|cell| *cell != Cell::default())
            })
            .unwrap();
        let mut processed = 0;
        for row in 0..old.rows() {
            reflow.push(
                origin + history + row,
                self.grid.row(row).unwrap(),
                self.grid.row_wrap_columns(row),
                &mut points,
            );
            processed += 1;
            if row >= cursor.row()
                && reflow.generated > points[0].mapped.0.saturating_add(dimensions.rows())
            {
                break;
            }
        }
        reflow.finish();
        let padding = if processed == old.rows() {
            (old.rows() - 1 - last).min(
                (reflow.generated - points[grid_index].mapped.0).saturating_sub(dimensions.rows()),
            )
        } else {
            0
        };
        for _ in 0..padding {
            reflow.rows.pop_back();
            reflow.generated -= 1;
        }
        let mut dropped = reflow.generated - reflow.rows.len();
        // Keep the insertion point visible. As with rectangular TUI resizing,
        // rows below the cursor which cannot fit are clipped from the bottom.
        let live_start = reflow
            .generated
            .saturating_sub(dimensions.rows())
            .min(points[0].mapped.0)
            .max(dropped);
        while live_start - dropped > capacity {
            reflow.rows.pop_front();
            dropped += 1;
        }
        reflow
            .rows
            .truncate(live_start - dropped + dimensions.rows());
        let live = reflow.rows.split_off(live_start - dropped);
        self.scrollback
            .as_mut()
            .unwrap()
            .replace_rows(reflow.rows.into_iter());
        self.grid = ScreenGrid::from_rows(dimensions, live);
        self.history_origin = origin + dropped;
        self.viewport_offset = if self.viewport_offset == 0 {
            0
        } else {
            live_start
                .saturating_sub(points[viewport_index].mapped.0)
                .min(self.scrollback_len())
        };
        let (row, column) = points[0].mapped;
        self.grid
            .set_cursor_position(
                row.saturating_sub(live_start).min(dimensions.rows() - 1),
                column.min(dimensions.columns() - 1),
            )
            .unwrap();
        self.wrap_pending = auto_wrap && column == dimensions.columns();
        if let Some(index) = saved_index {
            let (row, column) = points[index].mapped;
            self.saved_cursor
                .as_mut()
                .unwrap()
                .cursor
                .set_position(
                    row.saturating_sub(live_start).min(dimensions.rows() - 1),
                    column.min(dimensions.columns() - 1),
                    dimensions,
                )
                .unwrap();
        }
        if let Some(selected) = selection {
            for point in &mut points[selection_index..selection_end] {
                point.mapped.0 = point.mapped.0.saturating_add(origin);
            }
            if !selected.apply_reflow(
                &points[selection_index..selection_end],
                self.history_origin,
                self.history_origin + self.scrollback_len() + dimensions.rows() - 1,
                dimensions.columns(),
            ) {
                *selection = None;
            }
        }
        self.vertical_scrolling_margins = VerticalScrollingMargins::full_screen(dimensions.rows());
    }

    fn resize_height(&mut self, dimensions: TerminalDimensions) {
        let old = self.grid.dimensions();
        let cursor = self.grid.cursor();
        let mut prefix = std::collections::VecDeque::new();
        let history = self.scrollback.as_mut().unwrap();
        let mut cursor_row = cursor.row();
        let mut skip = 0;
        if dimensions.rows() < old.rows() {
            let shift = (cursor.row() + 1).saturating_sub(dimensions.rows());
            for row in 0..shift {
                if history.len() == history.capacity() {
                    self.history_origin += 1;
                }
                history.push_wrapped(self.grid.row(row).unwrap(), self.grid.row_wrap_columns(row));
            }
            if self.viewport_offset != 0 {
                self.viewport_offset = (self.viewport_offset + shift).min(history.len());
            }
            cursor_row -= shift;
            skip = shift;
        } else {
            let pull = (dimensions.rows() - old.rows()).min(history.len());
            for _ in 0..pull {
                prefix.push_front(history.pop().unwrap());
            }
            cursor_row += pull;
            self.viewport_offset = self.viewport_offset.saturating_sub(pull);
        }
        let shift = cursor_row as isize - cursor.row() as isize;
        if let Some(saved) = &mut self.saved_cursor {
            saved
                .cursor
                .set_position(
                    saved
                        .cursor
                        .row()
                        .saturating_add_signed(shift)
                        .min(dimensions.rows() - 1),
                    saved.cursor.column().min(dimensions.columns() - 1),
                    dimensions,
                )
                .unwrap();
        }
        self.grid = self.grid.with_row_transfer(dimensions, skip, prefix);
        self.grid
            .set_cursor_position(cursor_row, cursor.column())
            .unwrap();
        self.vertical_scrolling_margins = VerticalScrollingMargins::full_screen(dimensions.rows());
    }

    fn scroll_region_up(&mut self, margins: VerticalScrollingMargins, rows: usize, blank: Cell) {
        let height = margins.bottom() - margins.top() + 1;
        let rows = rows.min(height);
        if rows == 0 {
            return;
        }

        if margins == VerticalScrollingMargins::full_screen(self.grid.dimensions().rows())
            && let Some(scrollback) = &mut self.scrollback
        {
            for row in margins.top()..margins.top() + rows {
                let displaced = self
                    .grid
                    .row(row)
                    .expect("scrolling margin row is always in bounds");
                let full = scrollback.capacity() != 0 && scrollback.len() == scrollback.capacity();
                let started = self.throughput.as_ref().map(|_| std::time::Instant::now());
                scrollback.push_wrapped(displaced, self.grid.row_wrap_columns(row));
                if let Some(stats) = &mut self.throughput {
                    stats.history += started.unwrap().elapsed();
                    stats.history_pushes += 1;
                    stats.history_trims += u64::from(full);
                    stats.row_allocations += u64::from(scrollback.capacity() != 0);
                    stats.history_cells_copied += if scrollback.capacity() == 0 {
                        0
                    } else {
                        displaced.len() as u64
                    };
                }
                if full {
                    self.history_origin += 1;
                }
            }
            // History is inserted immediately above the live grid. Keeping the
            // same rows in view therefore requires moving the viewport away from
            // bottom by each captured row, including after oldest-row eviction.
            if self.viewport_offset != 0 {
                self.viewport_offset = self
                    .viewport_offset
                    .saturating_add(rows)
                    .min(scrollback.len());
            }
        }

        let started = self.throughput.as_ref().map(|_| std::time::Instant::now());
        self.grid.scroll_region_up(margins, rows, blank);
        if let Some(stats) = &mut self.throughput {
            stats.grid_scroll += started.unwrap().elapsed();
            stats.scrolls += 1;
            stats.scrolled_rows += rows as u64;
            stats.grid_cells_moved += ((height - rows) * self.grid.dimensions().columns()) as u64;
            stats.grid_cells_cleared += (rows * self.grid.dimensions().columns()) as u64;
        }
    }

    fn scrollback_len(&self) -> usize {
        self.scrollback.as_ref().map_or(0, Scrollback::len)
    }

    fn scrollback_row(&self, index: usize) -> Option<&[Cell]> {
        self.scrollback.as_ref()?.row(index)
    }

    fn viewport_offset(&self) -> usize {
        self.viewport_offset
    }

    fn page_up(&mut self) -> bool {
        self.scroll_viewport_rows(self.grid.dimensions().rows() as i32)
    }

    fn page_down(&mut self) -> bool {
        self.scroll_viewport_rows(-(self.grid.dimensions().rows() as i32))
    }

    fn return_to_live_viewport(&mut self) -> bool {
        let changed = self.viewport_offset != 0;
        self.viewport_offset = 0;
        changed
    }

    fn scroll_viewport_rows(&mut self, rows: i32) -> bool {
        let previous = self.viewport_offset;
        if rows >= 0 {
            self.viewport_offset = self
                .viewport_offset
                .saturating_add(rows as usize)
                .min(self.scrollback_len());
        } else {
            self.viewport_offset = self
                .viewport_offset
                .saturating_sub(rows.unsigned_abs() as usize);
        }
        self.viewport_offset != previous
    }

    fn viewport_cell(&self, row: usize, column: usize) -> Option<&Cell> {
        let dimensions = self.grid.dimensions();
        if row >= dimensions.rows() || column >= dimensions.columns() {
            return None;
        }
        let source_row = self.scrollback_len() + row - self.viewport_offset;
        if source_row < self.scrollback_len() {
            return self.scrollback_row(source_row)?.get(column);
        }
        self.grid.cell(source_row - self.scrollback_len(), column)
    }

    fn selection_cell(&self, row: usize, column: usize) -> Option<&Cell> {
        let row = row.checked_sub(self.history_origin)?;
        if row < self.scrollback_len() {
            self.scrollback_row(row)?.get(column)
        } else {
            self.grid.cell(row - self.scrollback_len(), column)
        }
    }
}

/// Owns the independent primary and alternate screen-local state.
#[derive(Debug)]
pub(crate) struct ScreenSet {
    primary: ScreenState,
    alternate: ScreenState,
    active: ScreenKind,
}

impl ScreenSet {
    pub(crate) fn throughput_mut(&mut self) -> Option<&mut crate::CoreThroughputStats> {
        self.active_state_mut().throughput.as_mut()
    }

    pub(crate) fn throughput_stats(&self) -> Option<crate::CoreThroughputStats> {
        self.active_state().throughput
    }

    pub(crate) fn configure_throughput_history(&mut self, capacity: usize, prefill: usize) {
        let state = &mut self.primary;
        let history = state.scrollback.as_mut().unwrap();
        history.configure_diagnostic(capacity);
        assert!(prefill <= capacity);
        let row = vec![Cell::default(); state.grid.dimensions().columns()];
        for _ in 0..prefill {
            history.push(&row);
        }
        state.history_origin = 0;
        state.viewport_offset = 0;
        state.throughput = Some(crate::CoreThroughputStats::default());
    }
    pub(crate) fn target_ids(&self) -> HashSet<u64> {
        let mut ids = HashSet::new();
        for screen in [&self.primary, &self.alternate] {
            for row in 0..screen.grid.dimensions().rows() {
                if let Some(cells) = screen.grid.row(row) {
                    ids.extend(cells.iter().filter_map(|cell| cell.target_id()));
                }
            }
            if let Some(history) = &screen.scrollback {
                for row in 0..history.len() {
                    if let Some(cells) = history.row(row) {
                        ids.extend(cells.iter().filter_map(|cell| cell.target_id()));
                    }
                }
            }
        }
        ids
    }
    pub(crate) fn new(dimensions: TerminalDimensions) -> Self {
        Self {
            primary: ScreenState::new(dimensions, true),
            alternate: ScreenState::new(dimensions, false),
            active: ScreenKind::Primary,
        }
    }

    pub(crate) const fn active_kind(&self) -> ScreenKind {
        self.active
    }

    pub(crate) fn switch_to(&mut self, screen: ScreenKind) {
        self.active = screen;
    }

    pub(crate) fn enter_alternate_screen_1047(&mut self) {
        self.alternate.reset();
        self.active = ScreenKind::Alternate;
    }

    pub(crate) fn leave_alternate_screen_1047(&mut self) {
        self.active = ScreenKind::Primary;
    }

    pub(crate) fn vertical_scrolling_margins(&self) -> VerticalScrollingMargins {
        self.active_state().vertical_scrolling_margins
    }

    pub(crate) fn set_vertical_scrolling_margins(&mut self, margins: VerticalScrollingMargins) {
        self.active_state_mut().vertical_scrolling_margins = margins;
    }

    pub(crate) fn wrap_pending(&self) -> bool {
        self.active_state().wrap_pending
    }

    pub(crate) fn set_wrap_pending(&mut self, pending: bool) {
        self.active_state_mut().wrap_pending = pending;
    }

    pub(crate) fn save_cursor(
        &mut self,
        rendition: CellAttributes,
        origin: bool,
        character_sets: crate::state::CharacterSets,
    ) {
        self.active_state_mut()
            .save_cursor(rendition, origin, character_sets);
    }

    pub(crate) fn restore_cursor(
        &mut self,
    ) -> Option<(CellAttributes, bool, crate::state::CharacterSets)> {
        self.active_state_mut().restore_cursor()
    }

    pub(crate) fn reset_saved_cursor(&mut self) {
        self.active_state_mut().saved_cursor = Some(SavedCursor {
            cursor: Cursor::default(),
            rendition: CellAttributes::default(),
            origin: false,
            character_sets: Default::default(),
        });
    }

    pub(crate) fn erase_scrollback(&mut self) {
        let state = self.active_state_mut();
        if let Some(history) = state.scrollback.as_mut() {
            // Keep absolute live-row identities stable for selections.
            state.history_origin += history.len();
            history.replace_rows(std::iter::empty());
            state.viewport_offset = 0;
        }
    }

    pub(crate) fn resize_all(
        &mut self,
        dimensions: TerminalDimensions,
        selection: &mut Option<Selection>,
        auto_wrap: bool,
    ) {
        if self.active == ScreenKind::Primary {
            self.primary
                .resize_primary(dimensions, selection, auto_wrap);
        } else {
            self.primary
                .resize_primary(dimensions, &mut None, auto_wrap);
            if let Some(selected) = selection {
                let points = selected.reflow_points();
                if !selected.apply_reflow(&points, 0, dimensions.rows() - 1, dimensions.columns()) {
                    *selection = None;
                }
            }
        }
        self.alternate.resize(dimensions);
    }

    pub(crate) fn scroll_region_up(
        &mut self,
        margins: VerticalScrollingMargins,
        rows: usize,
        blank: Cell,
    ) {
        self.active_state_mut()
            .scroll_region_up(margins, rows, blank);
    }

    pub(crate) fn scroll_region_up_without_history(
        &mut self,
        margins: VerticalScrollingMargins,
        rows: usize,
        blank: Cell,
    ) {
        self.active_state_mut()
            .grid
            .scroll_region_up(margins, rows, blank);
    }

    pub(crate) fn primary_scrollback_len(&self) -> usize {
        self.primary.scrollback_len()
    }

    pub(crate) fn primary_scrollback_row(&self, index: usize) -> Option<&[Cell]> {
        self.primary.scrollback_row(index)
    }

    pub(crate) fn viewport_offset(&self) -> usize {
        self.active_state().viewport_offset()
    }

    pub(crate) fn page_up(&mut self) -> bool {
        self.active_state_mut().page_up()
    }

    pub(crate) fn page_down(&mut self) -> bool {
        self.active_state_mut().page_down()
    }

    pub(crate) fn return_to_live_viewport(&mut self) -> bool {
        self.active_state_mut().return_to_live_viewport()
    }

    pub(crate) fn scroll_viewport_rows(&mut self, rows: i32) -> bool {
        self.active_state_mut().scroll_viewport_rows(rows)
    }

    pub(crate) fn viewport_cell(&self, row: usize, column: usize) -> Option<&Cell> {
        self.active_state().viewport_cell(row, column)
    }

    pub(crate) fn cell(&self, row: usize, column: usize) -> Option<&Cell> {
        self.active_state().grid.cell(row, column)
    }

    pub(crate) fn selection_cell(&self, row: usize, column: usize) -> Option<&Cell> {
        self.active_state().selection_cell(row, column)
    }

    pub(crate) fn selection_history_origin(&self) -> usize {
        self.active_state().history_origin
    }

    pub(crate) fn selection_row_wrap_columns(&self, row: usize) -> usize {
        let state = self.active_state();
        let Some(row) = row.checked_sub(state.history_origin) else {
            return 0;
        };
        if row < state.scrollback_len() {
            state
                .scrollback
                .as_ref()
                .map_or(0, |history| history.row_wrap_columns(row))
        } else {
            state.grid.row_wrap_columns(row - state.scrollback_len())
        }
    }

    fn active_state(&self) -> &ScreenState {
        match self.active {
            ScreenKind::Primary => &self.primary,
            ScreenKind::Alternate => &self.alternate,
        }
    }

    fn active_state_mut(&mut self) -> &mut ScreenState {
        match self.active {
            ScreenKind::Primary => &mut self.primary,
            ScreenKind::Alternate => &mut self.alternate,
        }
    }
}

impl Deref for ScreenSet {
    type Target = ScreenGrid;

    fn deref(&self) -> &Self::Target {
        &self.active_state().grid
    }
}

impl DerefMut for ScreenSet {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.active_state_mut().grid
    }
}

#[cfg(test)]
mod throughput_tests {
    use super::*;

    #[test]
    fn aggregate_scroll_observation_preserves_screen_history_and_order() {
        let dimensions = TerminalDimensions::new(2, 3).unwrap();
        let mut observed = ScreenState::new(dimensions, true);
        let mut plain = ScreenState::new(dimensions, true);
        observed.throughput = Some(crate::CoreThroughputStats::default());
        plain.throughput = None;
        let margins = VerticalScrollingMargins::full_screen(3);
        for character in 'a'..='f' {
            for state in [&mut observed, &mut plain] {
                *state.grid.cell_mut(0, 0).unwrap() = Cell::new(character, Default::default());
                state.scroll_region_up(margins, 1, Cell::default());
            }
            assert_eq!(observed.grid, plain.grid);
            assert_eq!(observed.history_origin, plain.history_origin);
            assert_eq!(observed.scrollback_len(), plain.scrollback_len());
            for row in 0..plain.scrollback_len() {
                assert_eq!(observed.scrollback_row(row), plain.scrollback_row(row));
            }
        }
        assert_eq!(observed.scrollback_row(4).unwrap()[0].character(), 'e');
        assert_eq!(observed.scrollback_row(5).unwrap()[0].character(), 'f');
        let stats = observed.throughput.unwrap();
        assert_eq!(stats.scrolls, 6);
        assert_eq!(stats.history_pushes, 6);
        assert_eq!(stats.history_trims, 0);
        assert_eq!(stats.row_allocations, 6);
        assert_eq!(stats.grid_cells_moved, 24);
        assert_eq!(stats.grid_cells_cleared, 12);
    }
}
