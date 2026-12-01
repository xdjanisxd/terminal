use super::*;
use std::fs;
use terminal_pty::PtyWorker;

fn wait_for(app: &mut Application, description: &str, condition: impl Fn(&Application) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if condition(app) {
            return;
        }
        if let Some(event) = app
            .pty
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_millis(50))
            .unwrap()
        {
            assert!(!matches!(event, PtyWorkerEvent::Error(_)), "{event:?}");
            app.handle_pty_event(event);
        }
    }
    panic!("Timed out waiting for {description}");
}

fn assert_file_hint_helper_is_hidden(app: &Application) {
    let mut visible = String::new();
    for row in 0..app.terminal.dimensions().rows() {
        for column in 0..app.terminal.dimensions().columns() {
            if let Some(cell) = app.terminal.viewport_cell(row, column) {
                visible.push(cell.character());
            }
        }
        visible.push('\n');
    }
    assert!(!visible.contains("__terminal_open_file_hint"), "{visible}");
    for row in 0..app.terminal.scrollback_len() {
        let history = app.terminal.scrollback_row(row).unwrap();
        let text: String = history.iter().map(|cell| cell.character()).collect();
        assert!(!text.contains("__terminal_open_file_hint"), "{text}");
    }
}

fn open_mode(app: &mut Application) {
    app.modifiers = ModifiersState::CONTROL | ModifiersState::SHIFT;
    let command = app
        .terminal_command(PhysicalKey::Code(KeyCode::KeyG))
        .unwrap();
    assert_eq!(command, Command::OpenFileHints);
    app.dispatch_command(command);
    app.modifiers = ModifiersState::empty();
}

fn select_visible(app: &mut Application, path: &std::path::Path, line: Option<u32>) {
    let hint = app
        .file_hints
        .as_ref()
        .expect("file hints visible")
        .visible()
        .find_map(|(candidate, hint)| {
            (candidate.path == path && candidate.line == line).then(|| hint.to_owned())
        })
        .unwrap_or_else(|| panic!("No hint for {path:?} at {line:?}. {:?}", app.file_hints));
    for letter in hint.chars() {
        let key = Key::Character(letter.to_string().into());
        assert!(app.route_url_hint_key(
            &key,
            PhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Unidentified),
            None,
            false
        ));
    }
    assert!(app.file_hints.is_none());
}

#[test]
#[ignore = "requires local Bash, Zsh, Git and Neovim"]
fn real_git_status_and_neovim_in_the_same_pane() {
    for (program, args) in [("bash", vec!["--norc".into()]), ("zsh", vec!["-f".into()])] {
        let state = saved_workspaces::TestWorkspaceState::new();
        let directory = state.path().parent().unwrap().to_owned();
        fs::create_dir_all(directory.join("src")).unwrap();
        let file = directory.join("src/new case.rs");
        fs::write(&file, "first\nsecond line\nthird\n").unwrap();
        let git = |args: &[&str]| {
            let result = std::process::Command::new("git")
                .args(args)
                .current_dir(&directory)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        };
        git(&["init", "-q"]);
        git(&["add", "--", "src/new case.rs"]);
        fs::write(&file, "first\nsecond line\nthird modified\n").unwrap();
        let untracked = directory.join("Cargo.toml");
        fs::write(&untracked, "# untracked\n").unwrap();

        let mut app = Application::default();
        let config = spawn_config_for_session(
            pty_size_for_terminal(app.terminal.dimensions()),
            Some(directory.clone()),
            SessionDefinition::LocalShell,
            Some(&ShellConfig {
                program: program.into(),
                args,
                env: [
                    ("LC_ALL".into(), "C".into()),
                    ("VISUAL".into(), "nvim -u NONE -i NONE -n".into()),
                ]
                .into_iter()
                .collect(),
            }),
        );
        let session = shell::spawn(&PortablePtyBackend::new(), config, None).unwrap();
        app.file_hint_shell.requests = session.file_hint_requests();
        app.pty = Some(PtyWorker::start(session).unwrap());
        let pane = app.active_runtime_pane;
        wait_for(&mut app, "initial prompt", |app| {
            app.terminal.shell_prompt_version() == 1
        });

        assert!(app.write_terminal_input(b"git status".to_vec()));
        open_mode(&mut app);
        assert!(
            app.file_hints.is_none(),
            "unfinished command must stay intact"
        );
        assert!(app.workspace_notice.take().unwrap().contains("empty shell"));
        assert!(app.write_terminal_input(vec![b'\r']));
        wait_for(&mut app, "git status", |app| {
            app.terminal.shell_prompt_version() == 2
        });
        open_mode(&mut app);
        assert!(
            app.file_hints
                .as_ref()
                .unwrap()
                .visible()
                .any(|(candidate, _)| candidate.path == untracked)
        );
        let cancel = Key::Named(NamedKey::Escape);
        assert!(app.route_url_hint_key(&cancel, PhysicalKey::Code(KeyCode::Escape), None, false));
        assert!(app.file_hints.is_none());
        open_mode(&mut app);
        select_visible(&mut app, &file, None);
        wait_for(&mut app, "Neovim opened from git status", |app| {
            app.terminal.active_screen() == ScreenKind::Alternate
        });
        assert!(app.write_terminal_input(b":qa!\r".to_vec()));
        wait_for(&mut app, "shell after closing Neovim", |app| {
            app.terminal.shell_prompt_version() == 3
        });
        assert_file_hint_helper_is_hidden(&app);

        assert!(app.write_terminal_input(b"printf '  --> \"src/new case.rs\":2:4\\n'".to_vec()));
        assert!(app.write_terminal_input(vec![b'\r']));
        wait_for(&mut app, "compiler-style output", |app| {
            app.terminal.shell_prompt_version() == 4
        });
        open_mode(&mut app);
        select_visible(&mut app, &file, Some(2));
        wait_for(&mut app, "Neovim reopened with position", |app| {
            app.terminal.active_screen() == ScreenKind::Alternate
        });
        assert!(app.write_terminal_input(
            b":call writefile([string(line('.')), string(col('.'))], 'position')\r:qa!\r".to_vec()
        ));
        wait_for(&mut app, "shell after closing Neovim again", |app| {
            app.terminal.shell_prompt_version() == 5
        });
        assert_file_hint_helper_is_hidden(&app);
        assert_eq!(
            fs::read_to_string(directory.join("position")).unwrap(),
            "2\n4\n"
        );
        open_mode(&mut app);
        assert!(app.file_hint_shell.ready(5));
        select_visible(&mut app, &untracked, None);
        wait_for(&mut app, "Neovim opened the untracked file", |app| {
            app.terminal.active_screen() == ScreenKind::Alternate
        });
        assert!(app.write_terminal_input(b":qa!\r".to_vec()));
        wait_for(&mut app, "shell after the untracked file", |app| {
            app.terminal.shell_prompt_version() == 6
        });
        assert_file_hint_helper_is_hidden(&app);

        assert!(app.write_terminal_input(b"sleep 3".to_vec()));
        assert!(app.write_terminal_input(vec![b'\r']));
        open_mode(&mut app);
        assert!(app.file_hints.is_none());
        assert!(app.workspace_notice.take().unwrap().contains("empty shell"));
        assert!(app.write_terminal_input(vec![3]));
        wait_for(
            &mut app,
            "shell after interrupting the foreground job",
            |app| app.terminal.shell_prompt_version() >= 7,
        );

        assert!(app.write_terminal_input(b"git status".to_vec()));
        assert!(app.write_terminal_input(vec![b'\r']));
        wait_for(&mut app, "new git status", |app| {
            app.terminal.shell_prompt_version() >= 8
        });
        open_mode(&mut app);
        fs::remove_file(&untracked).unwrap();
        select_visible(&mut app, &untracked, None);
        assert!(
            app.workspace_notice
                .as_deref()
                .unwrap()
                .contains("no longer available")
        );
        assert_eq!(app.terminal.active_screen(), ScreenKind::Primary);
        assert_eq!(app.active_runtime_pane, pane);
        assert_eq!(app.workspace.tabs().len(), 1);
        app.pty.as_mut().unwrap().shutdown_and_join().unwrap();
    }
}
