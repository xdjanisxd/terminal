use terminal_core::{TerminalDimensions, TerminalParser, TerminalState};

fn session() -> (TerminalParser, TerminalState) {
    (
        TerminalParser::new(),
        TerminalState::new(TerminalDimensions::new(8, 2).unwrap()),
    )
}

#[test]
fn osc_0_and_2_update_and_clear_the_shell_title() {
    let (mut parser, mut terminal) = session();
    parser
        .advance(&mut terminal, b"\x1b]0;Build; debug\x07")
        .unwrap();
    assert_eq!(terminal.shell_title(), Some("Build; debug"));
    parser
        .advance(&mut terminal, b"\x1b]2;Editor\x1b\\")
        .unwrap();
    assert_eq!(terminal.shell_title(), Some("Editor"));
    parser.advance(&mut terminal, b"\x1b]2;\x07").unwrap();
    assert_eq!(terminal.shell_title(), None);
}

#[test]
fn osc_7_preserves_the_latest_valid_file_uri() {
    let (mut parser, mut terminal) = session();
    parser
        .advance(&mut terminal, b"\x1b]7;file://host/home/user%20name\x07")
        .unwrap();
    assert_eq!(
        terminal.working_directory_uri(),
        Some("file://host/home/user%20name")
    );
    parser
        .advance(&mut terminal, b"\x1b]7;file:///C:/Work%3BNotes\x1b\\")
        .unwrap();
    assert_eq!(
        terminal.working_directory_uri(),
        Some("file:///C:/Work%3BNotes")
    );
}

#[test]
fn osc_133_prompt_ready_signal_is_incremental_and_pane_local() {
    let (mut parser, mut terminal) = session();
    parser.advance(&mut terminal, b"\x1b]133;").unwrap();
    assert_eq!(terminal.shell_prompt_version(), 0);
    parser.advance(&mut terminal, b"A\x07").unwrap();
    assert_eq!(terminal.shell_prompt_version(), 1);
    parser
        .advance(&mut terminal, b"\x1b]133;B\x07\x1b]133;A\x1b\\")
        .unwrap();
    assert_eq!(terminal.shell_prompt_version(), 2);
    let (_, other) = session();
    assert_eq!(other.shell_prompt_version(), 0);
}

#[test]
fn invalid_or_unsupported_osc_does_not_replace_reported_metadata() {
    let (mut parser, mut terminal) = session();
    parser
        .advance(&mut terminal, b"\x1b]2;Good\x07\x1b]7;file:///good\x07")
        .unwrap();
    for bytes in [
        b"\x1b]1;Icon\x07".as_slice(),
        b"\x1b]2;\xff\x07",
        b"\x1b]7;https://host/path\x07",
        b"\x1b]7;file://host/invalid%GG\x07",
        b"\x1b]7;file://host/invalid%00\x07",
        b"\x1b]7;file://host/invalid%FF\x07",
        b"\x1b]7;file://host/with space\x07",
        b"\x1b]7;file://host\x07",
        b"\x1b]7;file://bad_host/path\x07",
    ] {
        parser.advance(&mut terminal, bytes).unwrap();
        assert_eq!(terminal.shell_title(), Some("Good"));
        assert_eq!(terminal.working_directory_uri(), Some("file:///good"));
    }
    let oversized = format!("\x1b]2;{}\x07", "x".repeat(513));
    parser.advance(&mut terminal, oversized.as_bytes()).unwrap();
    assert_eq!(terminal.shell_title(), Some("Good"));
}

#[test]
fn fragmented_reports_and_sessions_remain_independent() {
    let (mut first_parser, mut first) = session();
    let (mut second_parser, mut second) = session();
    first_parser.advance(&mut first, b"\x1b]0;Fir").unwrap();
    first_parser
        .advance(&mut first, b"st\x07\x1b]7;file:///first\x07")
        .unwrap();
    second_parser
        .advance(&mut second, b"\x1b]2;Second\x07\x1b]7;file:///second\x07")
        .unwrap();
    assert_eq!(first.shell_title(), Some("First"));
    assert_eq!(first.working_directory_uri(), Some("file:///first"));
    assert_eq!(second.shell_title(), Some("Second"));
    assert_eq!(second.working_directory_uri(), Some("file:///second"));
}

#[test]
fn prompt_navigation_tracks_scrollback_and_ignores_alternate_screen() {
    let (mut parser, mut terminal) = session();
    parser
        .advance(
            &mut terminal,
            b"\x1b]133;A\x07one\r\n1\r\n\x1b]133;A\x07two\r\n2\r\n\x1b]133;A\x07three",
        )
        .unwrap();
    assert!(terminal.previous_prompt());
    assert_eq!(terminal.viewport_offset(), 1);
    assert!(terminal.previous_prompt());
    assert_eq!(terminal.viewport_offset(), 3);
    assert!(!terminal.previous_prompt());
    assert!(terminal.next_prompt());
    assert_eq!(terminal.viewport_offset(), 1);
    assert!(terminal.next_prompt());
    assert_eq!(terminal.viewport_offset(), 0);
    terminal.switch_to_alternate_screen();
    parser.advance(&mut terminal, b"\x1b]133;A\x07").unwrap();
    assert!(!terminal.previous_prompt());
    terminal.switch_to_primary_screen();
    assert!(terminal.previous_prompt());
    terminal.resize(TerminalDimensions::new(12, 2).unwrap());
    assert!(!terminal.previous_prompt());
}

#[test]
fn erased_history_does_not_leave_prompt_targets() {
    let (mut parser, mut terminal) = session();
    parser
        .advance(&mut terminal, b"\x1b]133;A\x07one\r\n2\r\n3\x1b[3J\r\n4")
        .unwrap();
    assert!(!terminal.previous_prompt());
}

#[test]
fn osc_133_c_and_d_capture_unicode_output_without_prompt_text() {
    let (mut parser, mut terminal) = session();
    parser
        .advance(
            &mut terminal,
            b"\x1b]133;C\x07h\xC3\xA9llo\r\nsecond\x1b]133;D;0\x07\x1b]133;A\x07next",
        )
        .unwrap();
    assert_eq!(terminal.last_command_output(), Some("héllo\nsecond"));
}

#[test]
fn osc_133_command_output_handles_scrollback_and_incremental_sequences() {
    let (mut parser, mut terminal) = session();
    parser.advance(&mut terminal, b"\x1b]133;C").unwrap();
    assert_eq!(terminal.last_command_output(), None);
    parser
        .advance(&mut terminal, b"\x07one\r\ntwo\r\nthree\x1b]133;D;7\x07")
        .unwrap();
    assert_eq!(terminal.last_command_output(), Some("one\ntwo\nthree"));
}

#[test]
fn osc_133_command_output_is_ignored_without_a_primary_start_marker() {
    let (mut parser, mut terminal) = session();
    parser
        .advance(&mut terminal, b"junk\x1b]133;D;0\x07")
        .unwrap();
    assert_eq!(terminal.last_command_output(), None);
    parser
        .advance(&mut terminal, b"\x1b]133;C\x07primary")
        .unwrap();
    terminal.switch_to_alternate_screen();
    parser.advance(&mut terminal, b"\x1b]133;D;0\x07").unwrap();
    assert_eq!(terminal.last_command_output(), None);
}

#[test]
fn new_commands_and_erased_history_clear_stale_captures() {
    let (mut parser, mut terminal) = session();
    parser
        .advance(&mut terminal, b"\x1b]133;C\x07old\x1b]133;D;0\x07")
        .unwrap();
    assert_eq!(terminal.last_command_output(), Some("old"));
    parser
        .advance(&mut terminal, b"\x1b]133;C\x07new\x1b[3J\x1b]133;D;1\x07")
        .unwrap();
    assert_eq!(terminal.last_command_output(), Some("new"));
    terminal.hard_reset();
    assert_eq!(terminal.last_command_output(), None);
}

#[test]
fn command_output_preserves_soft_wrap_spaces_and_joins_wrapped_rows() {
    let (mut parser, mut terminal) = session();
    parser
        .advance(&mut terminal, b"\x1b]133;C\x07abcdefg X\x1b]133;D;0\x07")
        .unwrap();
    assert_eq!(terminal.last_command_output(), Some("abcdefg X"));
}

#[test]
fn command_output_keeps_printed_spaces_and_discards_unfinished_spans() {
    let (mut parser, mut terminal) = session();
    parser
        .advance(
            &mut terminal,
            "\x1b]133;C\x07界  \r\n\r\nz\r\n\x1b]133;D\x07".as_bytes(),
        )
        .unwrap();
    assert_eq!(terminal.last_command_output(), Some("界  \n\nz"));
    parser
        .advance(
            &mut terminal,
            b"\x1b]133;C\x07bad\x1b]133;A\x07prompt\x1b]133;D\x07",
        )
        .unwrap();
    assert_eq!(terminal.last_command_output(), None);
}

#[test]
fn oversized_unicode_output_is_unavailable_instead_of_truncated() {
    let mut terminal = TerminalState::new(TerminalDimensions::new(128, 4).unwrap());
    let mut parser = TerminalParser::new();
    parser.advance(&mut terminal, b"\x1b]133;C\x07").unwrap();
    parser
        .advance(&mut terminal, "€".repeat(90_000).as_bytes())
        .unwrap();
    parser.advance(&mut terminal, b"\x1b]133;D\x07").unwrap();
    assert_eq!(terminal.last_command_output(), None);
}
