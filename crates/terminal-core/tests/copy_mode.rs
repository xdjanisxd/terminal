use terminal_core::{
    CopyModeMotion, MAX_SCROLLBACK_ROWS, TerminalDimensions, TerminalParser, TerminalState,
};

fn terminal(columns: usize, rows: usize, text: &str) -> TerminalState {
    let mut terminal = TerminalState::new(TerminalDimensions::new(columns, rows).unwrap());
    feed(&mut terminal, text);
    terminal
}

fn feed(terminal: &mut TerminalState, text: &str) {
    TerminalParser::new()
        .advance(terminal, text.as_bytes())
        .unwrap();
}

#[test]
fn visual_selection_includes_the_cursor_and_keeps_wide_graphemes_intact() {
    let mut terminal = terminal(8, 2, "a界\u{301}bc");
    terminal.set_cursor_position(0, 2).unwrap();
    let live_cursor = terminal.cursor();
    assert!(terminal.enter_copy_mode());
    assert!(!terminal.enter_copy_mode());
    assert_eq!(terminal.copy_mode_cursor(), Some((0, 1)));
    assert_eq!(terminal.selected_text(), None);
    assert!(!terminal.has_selection());
    assert!(terminal.toggle_copy_mode_selection());
    assert!(terminal.has_selection());
    assert_eq!(terminal.selected_text().as_deref(), Some("界\u{301}"));
    assert!(terminal.is_selected(0, 1));
    assert!(terminal.is_selected(0, 2));

    assert!(terminal.move_copy_mode(CopyModeMotion::Right));
    assert_eq!(terminal.copy_mode_cursor(), Some((0, 3)));
    assert_eq!(terminal.selected_text().as_deref(), Some("界\u{301}b"));
    assert!(terminal.move_copy_mode(CopyModeMotion::Left));
    assert_eq!(terminal.selected_text().as_deref(), Some("界\u{301}"));
    assert!(terminal.move_copy_mode(CopyModeMotion::Left));
    assert_eq!(terminal.selected_text().as_deref(), Some("a界\u{301}"));

    assert!(terminal.toggle_copy_mode_selection());
    assert_eq!(terminal.selected_text(), None);
    assert_eq!(terminal.copy_mode_cursor(), Some((0, 0)));
    assert!(terminal.exit_copy_mode());
    assert!(!terminal.copy_mode_active());
    assert_eq!(terminal.copy_mode_cursor(), None);
    assert_eq!(terminal.cursor(), live_cursor);
}

#[test]
fn selection_crosses_scrollback_with_newlines_only_at_hard_breaks() {
    let mut terminal = terminal(4, 2, "abcdef\r\nxy");
    assert_eq!(terminal.scrollback_len(), 1);
    terminal.enter_copy_mode();
    terminal.move_copy_mode(CopyModeMotion::RowStart);
    terminal.move_copy_mode(CopyModeMotion::Up);
    terminal.toggle_copy_mode_selection();
    terminal.move_copy_mode(CopyModeMotion::Up);
    assert_eq!(terminal.viewport_offset(), 1);
    assert_eq!(terminal.copy_mode_cursor(), Some((0, 0)));
    assert_eq!(terminal.selected_text().as_deref(), Some("abcde"));
    assert!(!terminal.move_copy_mode(CopyModeMotion::Up));
    terminal.move_copy_mode(CopyModeMotion::Down);
    terminal.move_copy_mode(CopyModeMotion::Down);
    assert_eq!(terminal.viewport_offset(), 0);
    assert_eq!(terminal.selected_text().as_deref(), Some("ef\nx"));
    assert!(!terminal.move_copy_mode(CopyModeMotion::Down));
}

#[test]
fn paging_moves_by_viewport_height_and_clamps_to_retained_boundaries() {
    let mut terminal = terminal(4, 3, "0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7");
    terminal.set_cursor_position(2, 0).unwrap();
    terminal.enter_copy_mode();
    assert_eq!(terminal.copy_mode_cursor(), Some((2, 0)));
    terminal.toggle_copy_mode_selection();
    assert!(terminal.move_copy_mode(CopyModeMotion::PageUp));
    assert_eq!(terminal.viewport_offset(), 3);
    assert_eq!(terminal.copy_mode_cursor(), Some((2, 0)));
    assert_eq!(terminal.selected_text().as_deref(), Some("4\n5\n6\n7"));
    assert!(terminal.move_copy_mode(CopyModeMotion::PageUp));
    assert_eq!(terminal.viewport_offset(), 5);
    assert_eq!(terminal.copy_mode_cursor(), Some((1, 0)));
    assert!(terminal.move_copy_mode(CopyModeMotion::PageUp));
    assert_eq!(terminal.copy_mode_cursor(), Some((0, 0)));
    assert!(!terminal.move_copy_mode(CopyModeMotion::PageUp));
    assert!(terminal.move_copy_mode(CopyModeMotion::PageDown));
    assert_eq!(terminal.viewport_offset(), 2);
    assert_eq!(terminal.copy_mode_cursor(), Some((0, 0)));
    assert_eq!(terminal.selected_text().as_deref(), Some("3\n4\n5\n6\n7"));
    assert!(terminal.exit_copy_mode());
    assert_eq!(terminal.viewport_offset(), 0);

    terminal.page_up();
    terminal.enter_copy_mode();
    assert_eq!(terminal.viewport_offset(), 3);
    assert_eq!(terminal.copy_mode_cursor(), Some((0, 0)));
}

#[test]
fn row_boundaries_and_word_motions_use_text_runs() {
    let mut terminal = terminal(8, 4, "abcd.ef/ghi !!x\r\nz ");
    terminal.set_cursor_position(0, 0).unwrap();
    terminal.enter_copy_mode();
    assert!(!terminal.move_copy_mode(CopyModeMotion::Left));
    assert!(terminal.move_copy_mode(CopyModeMotion::NextWord));
    assert_eq!(terminal.copy_mode_cursor(), Some((1, 4)));
    assert!(terminal.move_copy_mode(CopyModeMotion::NextWord));
    assert_eq!(terminal.copy_mode_cursor(), Some((1, 6)));
    assert!(terminal.move_copy_mode(CopyModeMotion::NextWord));
    assert_eq!(terminal.copy_mode_cursor(), Some((2, 0)));
    assert!(!terminal.move_copy_mode(CopyModeMotion::NextWord));
    assert!(terminal.move_copy_mode(CopyModeMotion::RowEnd));
    assert_eq!(terminal.copy_mode_cursor(), Some((2, 1)));
    terminal.toggle_copy_mode_selection();
    assert_eq!(terminal.selected_text().as_deref(), Some(" "));
    assert!(terminal.move_copy_mode(CopyModeMotion::RowStart));
    assert_eq!(terminal.selected_text().as_deref(), Some("z "));
    terminal.toggle_copy_mode_selection();
    assert!(terminal.move_copy_mode(CopyModeMotion::Down));
    assert!(terminal.move_copy_mode(CopyModeMotion::Right));
    assert!(terminal.move_copy_mode(CopyModeMotion::RowEnd));
    assert_eq!(terminal.copy_mode_cursor(), Some((3, 0)));
    terminal.toggle_copy_mode_selection();
    assert_eq!(terminal.selected_text().as_deref(), Some(""));
}

#[test]
fn previous_word_motion_moves_to_previous_word_start() {
    let mut state = terminal(12, 2, "abc!ef ghi");
    state.set_cursor_position(0, 4).unwrap();
    state.enter_copy_mode();

    assert!(state.move_copy_mode(CopyModeMotion::PreviousWord));
    assert_eq!(state.copy_mode_cursor(), Some((0, 3)));
}

#[test]
fn output_reflow_and_eviction_keep_the_cursor_on_retained_rows() {
    let mut terminal = terminal(6, 2, "alpha\r\nbeta");
    terminal.set_cursor_position(0, 1).unwrap();
    terminal.enter_copy_mode();
    terminal.toggle_copy_mode_selection();
    terminal.set_cursor_position(1, 4).unwrap();
    feed(&mut terminal, "\r\ngamma\r\nend");
    assert!(terminal.reconcile_copy_mode());
    assert_eq!(terminal.copy_mode_cursor(), Some((0, 1)));
    assert_eq!(terminal.selected_text().as_deref(), Some("l"));

    terminal.resize(TerminalDimensions::new(3, 2).unwrap());
    assert!(terminal.copy_mode_cursor().is_some());
    assert_eq!(terminal.selected_text().as_deref(), Some("l"));

    feed(&mut terminal, &"\r\nx".repeat(MAX_SCROLLBACK_ROWS + 2));
    terminal.reconcile_copy_mode();
    assert_eq!(terminal.copy_mode_cursor(), Some((0, 0)));
    assert_eq!(terminal.viewport_offset(), MAX_SCROLLBACK_ROWS);
    assert_eq!(terminal.selected_text().as_deref(), Some("x"));
}

#[test]
fn entering_alternate_screen_leaves_copy_mode_and_restores_primary_live_view() {
    let mut terminal = terminal(5, 2, "one\r\ntwo\r\nthree");
    terminal.page_up();
    terminal.enter_copy_mode();
    feed(&mut terminal, "\x1b[?1049h");
    assert!(!terminal.copy_mode_active());
    assert!(!terminal.enter_copy_mode());
    assert!(!terminal.reconcile_copy_mode());
    feed(&mut terminal, "\x1b[?1049l");
    assert_eq!(terminal.viewport_offset(), 0);
    assert_eq!(terminal.copy_mode_cursor(), None);
}
