use terminal_core::{CommandInput, TerminalDimensions, TerminalParser, TerminalState};

fn session() -> (TerminalParser, TerminalState) {
    (
        TerminalParser::new(),
        TerminalState::new(TerminalDimensions::new(80, 5).unwrap()),
    )
}

fn submit(parser: &mut TerminalParser, terminal: &mut TerminalState) {
    terminal.record_command_input(CommandInput::Edit);
    parser.advance(terminal, b"echo test").unwrap();
    terminal.record_command_input(CommandInput::Submit);
    parser.advance(terminal, b"\r\n\x1b[?2004l\r").unwrap();
}

#[test]
fn nested_prompt_requires_complete_matching_redraw() {
    let (mut parser, mut t) = session();
    parser
        .advance(&mut t, b"\x1b]133;C\x07banner\r\n\x1b[?2004hremote$ ")
        .unwrap();
    submit(&mut parser, &mut t);
    parser
        .advance(
            &mut t,
            "1\r\n2\r\n3\r\n4\r\n5\r\n\x1b[32m界\x1b[0m\r\n\x1b[?2004hremo".as_bytes(),
        )
        .unwrap();
    assert_eq!(t.last_command_output(), None);
    parser.advance(&mut t, b"te$ ").unwrap();
    assert_eq!(t.last_command_output(), Some("1\n2\n3\n4\n5\n界"));
    submit(&mut parser, &mut t);
    parser
        .advance(&mut t, b"secret\r\n\x1b[?2004hother$ ")
        .unwrap();
    assert_eq!(t.last_command_output(), None);
    t.record_command_input(CommandInput::Edit);
    assert_eq!(t.last_command_output(), None);
}

#[test]
fn interactive_and_ambiguous_output_is_unavailable() {
    for interruption in [
        b"Password: ".as_slice(),
        b"\x1b[?1049hfull screen\x1b[?1049l",
        b"interrupt",
        b"",
        b"no newline",
    ] {
        let (mut parser, mut t) = session();
        parser.advance(&mut t, b"\x1b[?2004hremote$ ").unwrap();
        submit(&mut parser, &mut t);
        parser.advance(&mut t, interruption).unwrap();
        match interruption {
            b"Password: " => t.record_command_input(CommandInput::Edit),
            b"interrupt" => t.record_command_input(CommandInput::Cancel),
            _ => {}
        }
        if !matches!(interruption, b"" | b"no newline") {
            parser.advance(&mut t, b"\r\nprivate\r\n").unwrap();
        }
        parser.advance(&mut t, b"\x1b[?2004hremote$ ").unwrap();
        assert!(
            t.last_command_output().is_none_or(str::is_empty),
            "{interruption:?}"
        );
    }
}

#[test]
fn explicit_boundaries_override_detection_and_local_shell_recovers() {
    let (mut parser, mut t) = session();
    parser.advance(&mut t, b"\x1b[?2004hremote$ ").unwrap();
    submit(&mut parser, &mut t);
    parser
        .advance(
            &mut t,
            b"prefix\x1b]133;C\x07exact\x1b]133;D;0\x07suffix\r\n\x1b[?2004hnew$ ",
        )
        .unwrap();
    assert_eq!(t.last_command_output(), Some("exact"));
    submit(&mut parser, &mut t);
    parser
        .advance(
            &mut t,
            b"logout\r\n\x1b]133;D;0\x07\x1b]133;A\x07\x1b[?2004hlocal$ ",
        )
        .unwrap();
    assert_eq!(t.last_command_output(), None);
    submit(&mut parser, &mut t);
    parser
        .advance(
            &mut t,
            b"\x1b]133;C\x07local\r\n\x1b]133;D;0\x07\x1b]133;A\x07",
        )
        .unwrap();
    assert_eq!(t.last_command_output(), Some("local"));
}

#[cfg(target_os = "linux")]
#[test]
fn replay_interactive_shells_without_integration() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    for shell in ["bash --norc -i", "zsh -fi"] {
        if Command::new(shell.split_whitespace().next().unwrap())
            .arg("--version")
            .output()
            .is_err()
            || Command::new("script").arg("--version").output().is_err()
        {
            continue;
        }
        let mut child = Command::new("script")
            .args(["-qec", shell, "/dev/null"])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("TERM", "xterm-256color")
            .env("PS1", "remote$ ")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"printf 'first\\nsecond\\n'\nexit\n")
            .unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success());
        let stream = &result.stdout;
        let after = |from: usize, needle: &[u8]| {
            from + stream[from..]
                .windows(needle.len())
                .position(|w| w == needle)
                .unwrap_or_else(|| panic!("{shell}: {:?}", String::from_utf8_lossy(stream)))
                + needle.len()
        };
        let prompt_end = |from| {
            let mode = after(from, b"\x1b[?2004h");
            if shell.starts_with("bash") {
                after(mode, b"remote$ ")
            } else {
                mode
            }
        };
        let first = prompt_end(0);
        let disable = b"\x1b[?2004l";
        let enter = after(first, disable) - disable.len();
        let next = prompt_end(enter);
        let (mut parser, mut t) = session();
        parser.advance(&mut t, &stream[..first]).unwrap();
        t.record_command_input(CommandInput::Edit);
        parser.advance(&mut t, &stream[first..enter]).unwrap();
        t.record_command_input(CommandInput::Submit);
        parser.advance(&mut t, &stream[enter..next]).unwrap();
        assert_eq!(
            t.last_command_output(),
            Some("first\nsecond"),
            "{shell}: {:?}",
            String::from_utf8_lossy(stream)
        );
    }
}

#[test]
fn multiline_paste_and_wrapped_commands_do_not_leak_command_text() {
    for (input, echo) in [
        (
            b"\x1b[200~first\nsecond\x1b[201~".as_slice(),
            "first\r\nsecond".to_owned(),
        ),
        (b"x".as_slice(), "x".repeat(90)),
    ] {
        let (mut parser, mut t) = session();
        parser.advance(&mut t, b"\x1b[?2004hhost$ ").unwrap();
        t.record_command_input(CommandInput::classify(input));
        parser.advance(&mut t, echo.as_bytes()).unwrap();
        t.record_command_input(CommandInput::classify(b"\r"));
        parser
            .advance(&mut t, b"\x1b[?2004l\r\nresult\r\n\x1b[?2004hhost$ ")
            .unwrap();
        assert_eq!(t.last_command_output(), None);
    }
}
