//! Run this test alone since winit allows one native event loop per process.
use super::*;
use winit::platform::wayland::EventLoopBuilderExtWayland;

#[test]
#[ignore = "requires a Wayland compositor and graphics adapter"]
fn native_wayland_developer_hud() {
    // User and system ticks for this process, including renderer threads.
    fn ticks() -> u64 {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        stat.rsplit_once(')')
            .unwrap()
            .1
            .split_whitespace()
            .skip(11)
            .take(2)
            .map(|n| n.parse::<u64>().unwrap())
            .sum()
    }

    struct Driver {
        cpu: u64,
        app: Application,
        phase: usize,
        deadline: Instant,
        draws: usize,
    }

    impl ApplicationHandler<PtyWake> for Driver {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            self.app.resumed(event_loop);
            assert!(self.app.renderer.is_some());
        }

        fn user_event(&mut self, event_loop: &ActiveEventLoop, event: PtyWake) {
            self.app.user_event(event_loop, event);
        }

        fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
            if matches!(event, WindowEvent::RedrawRequested) {
                self.draws += 1;
            }
            self.app.window_event(event_loop, id, event);
        }

        fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
            self.app.about_to_wait(event_loop);
            if Instant::now() >= self.deadline {
                let cpu = ticks();
                eprintln!(
                    "phase={} redraws={} cpu_ticks={} rss={:?} history={}",
                    self.phase,
                    self.draws,
                    cpu - self.cpu,
                    terminal_platform::resident_memory_bytes(),
                    self.app.terminal.scrollback_len()
                );
                self.cpu = cpu;
                let draws = std::mem::take(&mut self.draws);
                match self.phase {
                    0 => assert!(self.app.startup_presentation.presented),
                    1 => self.app.dispatch_command(Command::ToggleDeveloperHud),
                    2 => {
                        assert!(draws >= 2);
                        let hud = self.app.hud.as_mut().unwrap();
                        assert!(hud.running());
                        let values = hud.values(
                            Instant::now(),
                            self.app.renderer.as_ref().unwrap().hud_metrics(),
                            terminal_platform::resident_memory_bytes(),
                            1,
                            0,
                        );
                        assert_eq!(values[1], "0.0", "HUD refreshes counted toward FPS");
                        assert_eq!(values[5], "0 B/s");
                        assert!(self.app.write_to_pty(b"run\n".to_vec()));
                    }
                    3 => {
                        assert!(self.app.terminal.scrollback_len() > 0);
                        self.app.dispatch_command(Command::OpenPalette);
                        self.app
                            .handle_palette_key(&Key::Named(NamedKey::Escape), None);
                        self.app.dispatch_command(Command::ToggleDeveloperHud);
                        assert!(self.app.hud.is_none());
                        assert!(self.app.write_to_pty(b"run\n".to_vec()));
                    }
                    4 => {
                        self.app.dispatch_command(Command::ToggleDeveloperHud);
                        let light = Config::parse("[theme]\npreset = 'solarized_light'").unwrap();
                        self.app.apply_terminal_theme(&light.theme);
                        self.app
                            .renderer
                            .as_mut()
                            .unwrap()
                            .set_custom_shader(Some(include_str!(
                                "../../../../shaders/scanlines.wgsl"
                            )))
                            .unwrap();
                        let _ = self
                            .app
                            .window
                            .as_ref()
                            .unwrap()
                            .request_inner_size(PhysicalSize::new(640, 400));
                    }
                    5 => {
                        assert!(draws > 0);
                        let _ = self
                            .app
                            .window
                            .as_ref()
                            .unwrap()
                            .request_inner_size(PhysicalSize::new(160, 140));
                    }
                    6 => {
                        assert!(draws > 0);
                        event_loop.exit();
                        return;
                    }
                    _ => unreachable!(),
                }
                self.phase += 1;
                self.deadline = Instant::now() + Duration::from_millis(1600);
            }
            if !matches!(event_loop.control_flow(), ControlFlow::WaitUntil(time) if time <= self.deadline)
            {
                event_loop.set_control_flow(ControlFlow::WaitUntil(self.deadline));
            }
        }

        fn exiting(&mut self, event_loop: &ActiveEventLoop) {
            self.app.exiting(event_loop);
        }
    }

    let mut builder = EventLoop::<PtyWake>::with_user_event();
    builder.with_wayland().with_any_thread(true);
    let event_loop = builder.build().unwrap();
    let script = r#"while read -r line; do
        awk 'BEGIN { for(i=0;i<100000;i++) print i, "developer hud throughput test" }'
    done"#;
    let mut driver = Driver {
        cpu: ticks(),
        app: Application {
            pty_wake_proxy: Some(event_loop.create_proxy()),
            execute: Some(ExecuteCommand {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
            }),
            ..Application::default()
        },
        phase: 0,
        deadline: Instant::now() + Duration::from_secs(1),
        draws: 0,
    };
    event_loop.run_app(&mut driver).unwrap();
    assert_eq!(driver.phase, 6);
}
