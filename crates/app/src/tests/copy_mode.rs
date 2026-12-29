use super::*;

fn populate(app: &mut Application) {
    app.parser
        .advance(&mut app.terminal, b"abc def\r\nsecond\x1b[H")
        .unwrap();
}

#[test]
fn copy_mode_activation_owns_a_configured_chord_on_primary_and_is_available_in_palette() {
    let mut app = Application::default();
    let default_key = PhysicalKey::Code(KeyCode::KeyX);
    app.modifiers = ModifiersState::CONTROL | ModifiersState::SHIFT;
    assert_eq!(
        app.terminal_command(default_key),
        Some(Command::ToggleCopyMode)
    );

    app.parser
        .advance(&mut app.terminal, b"\x1b[>3u\x1b[?1000h")
        .unwrap();
    assert_eq!(
        app.terminal_command(default_key),
        Some(Command::ToggleCopyMode)
    );
    app.dispatch_command(Command::ToggleCopyMode);
    assert!(app.terminal.copy_mode_active());
    app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
        b"\x1b[?1049h".to_vec(),
    )));
    assert!(!app.terminal.copy_mode_active());
    assert_eq!(app.terminal_command(default_key), None);

    app.parser
        .advance(&mut app.terminal, b"\x1b[?1049l")
        .unwrap();
    app.config =
        Config::parse("[[bindings]]\nkey = 'Alt+C'\ncommand = 'toggle_copy_mode'").unwrap();
    assert_eq!(app.terminal_command(default_key), None);
    app.modifiers = ModifiersState::ALT;
    assert_eq!(
        app.terminal_command(PhysicalKey::Code(KeyCode::KeyC)),
        Some(Command::ToggleCopyMode)
    );
    app.modifiers = ModifiersState::empty();
    app.dispatch_command(Command::OpenPalette);
    app.handle_palette_key(&Key::Character("c".into()), Some("copy mode"));
    app.handle_palette_key(&Key::Named(NamedKey::Enter), None);
    assert!(app.terminal.copy_mode_active());
    assert!(app.palette.is_none());
}

#[test]
fn copy_mode_accepts_logical_row_end_with_altgr() {
    let altgr = ModifiersState::CONTROL | ModifiersState::ALT;
    assert_eq!(
        copy_mode_motion(&Key::Character("$".into()), altgr),
        Some(CopyModeMotion::RowEnd)
    );
    assert_eq!(copy_mode_motion(&Key::Character("w".into()), altgr), None);
    assert_eq!(
        copy_mode_motion(&Key::Character("b".into()), ModifiersState::empty()),
        Some(CopyModeMotion::PreviousWord)
    );
    assert_eq!(
        copy_mode_motion(&Key::Character("f".into()), ModifiersState::CONTROL),
        None
    );
}

#[test]
fn copy_mode_keeps_selection_on_clipboard_failure_and_clears_it_on_yank() {
    let mut app = Application::default();
    populate(&mut app);
    app.dispatch_command(Command::ToggleCopyMode);
    assert!(app.route_copy_mode_key(
        &Key::Character("v".into()),
        PhysicalKey::Code(KeyCode::KeyV),
        false,
        false
    ));
    assert!(app.route_copy_mode_key(
        &Key::Named(NamedKey::ArrowRight),
        PhysicalKey::Code(KeyCode::ArrowRight),
        false,
        false
    ));
    assert!(app.route_copy_mode_key(
        &Key::Named(NamedKey::ArrowRight),
        PhysicalKey::Code(KeyCode::ArrowRight),
        true,
        false
    ));
    assert_eq!(app.terminal.selected_text().as_deref(), Some("abc"));
    app.handle_pty_event(PtyWorkerEvent::Output(PtyOutput::Bytes(
        b"\x1b[2;7H!".to_vec(),
    )));
    assert_eq!(app.terminal.selected_text().as_deref(), Some("abc"));
    app.copy_selection(|text, _| {
        assert_eq!(text, "abc");
        Err(std::io::Error::other("clipboard unavailable"))
    });
    assert_eq!(app.terminal.selected_text().as_deref(), Some("abc"));
    assert!(app.copy_confirmation_until.is_none());
    app.copy_selection(|text, _| {
        assert_eq!(text, "abc");
        Ok(())
    });
    assert!(app.terminal.copy_mode_active());
    assert!(app.terminal.selected_text().is_none());
    assert_eq!(app.terminal.copy_mode_cursor(), Some((0, 2)));
    app.copy_selection(|_, _| panic!("copy without a visual selection reached the clipboard"));
    let deadline = app.copy_confirmation_until.unwrap();
    assert_eq!(
        app.tick_copy_confirmation(deadline - Duration::from_millis(1)),
        Some(deadline)
    );
    assert_eq!(app.tick_copy_confirmation(deadline), None);
    assert!(app.copy_confirmation_until.is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn copy_mode_consumes_kitty_keys_and_their_repeats_until_release() {
    use super::tests::{SmokeSession, SmokeTransport};

    let config = PtySpawnConfig::new("/bin/cat".into(), PtySize::new(24, 80).unwrap());
    let session = shell::spawn(&PortablePtyBackend::new(), config, None).unwrap();
    let transport = Arc::new(std::sync::Mutex::new(SmokeTransport::default()));
    let worker = PtyWorker::start(SmokeSession {
        session,
        transport: Arc::clone(&transport),
    })
    .unwrap();
    let mut app = Application {
        pty: Some(worker),
        ..Application::default()
    };
    populate(&mut app);
    app.parser.advance(&mut app.terminal, b"\x1b[>3u").unwrap();
    assert_ne!(app.terminal.input_modes().keyboard_flags(), 0);
    app.dispatch_command(Command::ToggleCopyMode);
    let right = Key::Character("l".into());
    let physical = PhysicalKey::Code(KeyCode::KeyL);
    assert!(app.route_copy_mode_key(&right, physical, false, false));
    assert!(app.route_copy_mode_key(&right, physical, true, false));
    assert_eq!(app.terminal.copy_mode_cursor(), Some((0, 2)));

    let escape = Key::Named(NamedKey::Escape);
    let escape_physical = PhysicalKey::Code(KeyCode::Escape);
    assert!(app.route_copy_mode_key(&escape, escape_physical, false, false));
    assert!(!app.terminal.copy_mode_active());
    assert!(app.route_copy_mode_key(&escape, escape_physical, true, false));
    assert!(!app.should_forward_key_release(physical, true));
    assert!(app.route_copy_mode_key(&right, physical, false, true));
    assert!(app.route_copy_mode_key(&right, physical, true, false));
    assert!(!app.should_forward_key_release(physical, false));
    assert!(!app.route_copy_mode_key(&right, physical, false, false));

    // The only write is a normal key after release. The transport recorder
    // observes actual PTY writes and also acts as a barrier for earlier input.
    app.write_terminal_input(b"l".to_vec());
    let deadline = Instant::now() + Duration::from_secs(2);
    while transport.lock().unwrap().writes_started.is_empty() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(transport.lock().unwrap().writes_started, [b"l".to_vec()]);
    app.pty.as_mut().unwrap().shutdown_and_join().unwrap();
}

#[test]
fn last_output_shortcut_and_palette_are_available_without_a_selection() {
    let mut app = Application {
        modifiers: ModifiersState::CONTROL | ModifiersState::SHIFT,
        ..Default::default()
    };
    let y = PhysicalKey::Code(KeyCode::KeyY);
    assert_eq!(app.terminal_command(y), Some(Command::CopyLastOutput));
    let mut palette = Palette::default();
    palette.push_text("copy last output");
    assert_eq!(
        palette.chosen(),
        Some(PaletteAction::Command(Command::CopyLastOutput))
    );
    app.copy_last_output(|_, _| panic!("no output must leave clipboard alone"));
    assert!(app.workspace_notice.is_some());
    app.terminal.switch_to_alternate_screen();
    assert_eq!(app.terminal_command(y), None);
}

#[test]
fn last_output_uses_queued_input_and_waits_for_remote_prompt() {
    let mut app = Application::default();
    app.parser
        .advance(&mut app.terminal, b"\x1b]133;C\x07\x1b[?2004hhost$ ")
        .unwrap();
    for input in [b"ls".as_slice(), b"\r"] {
        assert!(queue_terminal_input(&mut app.terminal, input.to_vec(), |_| true).0);
    }
    app.parser
        .advance(
            &mut app.terminal,
            b"ls\r\n\x1b[?2004l\ra\r\nb\r\n\x1b[?2004h",
        )
        .unwrap();
    app.copy_last_output(|_, _| panic!("incomplete prompt"));
    app.parser.advance(&mut app.terminal, b"host$ ").unwrap();
    assert!(!queue_terminal_input(&mut app.terminal, vec![b'\r'], |_| false).0);
    let mut clipboard = String::new();
    app.copy_last_output(|text, _| {
        clipboard.push_str(text);
        Ok(())
    });
    assert_eq!(clipboard, "a\nb");
}
