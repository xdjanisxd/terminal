use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use terminal_pty::{
    PTY_COMMAND_CAPACITY, PTY_EVENT_CAPACITY, PortablePtyBackend, PtyBackend, PtyError,
    PtyExitStatus, PtyIoCancellation, PtyLifecycle, PtyOutput, PtyOutputReader, PtySession,
    PtySize, PtySpawnConfig, PtyWorker, PtyWorkerError, PtyWorkerEvent,
};

const HELPER_MARKER: &[u8] = b"TERMINAL_PTY_HELPER_MARKER";
const DEADLINE: Duration = Duration::from_secs(5);

fn contains_subsequence(bytes: &[u8], expected: &[u8]) -> bool {
    bytes
        .windows(expected.len())
        .any(|window| window == expected)
}

fn helper_worker(arguments: &[&str]) -> PtyWorker {
    let configuration = PtySpawnConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_pty_test_helper")),
        PtySize::new(24, 80).unwrap(),
    )
    .with_arguments(arguments.iter().map(OsString::from));
    PtyWorker::start(PortablePtyBackend::new().spawn(configuration).unwrap()).unwrap()
}

#[test]
fn worker_forwards_raw_helper_output_and_independent_terminal_events() {
    let mut worker = helper_worker(&["exit", "23"]);
    // ConPTY may require CPR before allowing the helper to complete. This remains raw input.
    worker.write(b"\x1b[1;1R".to_vec()).unwrap();

    let deadline = Instant::now() + DEADLINE;
    let mut output = Vec::new();
    let mut saw_eof = false;
    let mut exited = None;
    while !saw_eof || exited.is_none() {
        assert!(Instant::now() < deadline, "worker event deadline elapsed");
        match worker.recv_timeout(Duration::from_millis(50)).unwrap() {
            Some(PtyWorkerEvent::Output(PtyOutput::Bytes(bytes))) => output.extend(bytes),
            Some(PtyWorkerEvent::Output(PtyOutput::Eof)) => saw_eof = true,
            Some(PtyWorkerEvent::Output(PtyOutput::Exited(status))) => exited = Some(status),
            Some(PtyWorkerEvent::Error(error)) => panic!("worker reported error: {error:?}"),
            Some(PtyWorkerEvent::SshTargetChanged(_)) => unreachable!("monitoring is disabled"),
            None => {}
        }
    }

    assert!(contains_subsequence(&output, HELPER_MARKER));
    assert_eq!(exited, Some(PtyExitStatus::code(23)));
    worker.join().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn guarded_write_reaches_the_interactive_shell_and_rejects_its_foreground_job() {
    fn wait_for_output(worker: &mut PtyWorker, marker: &[u8]) {
        let deadline = Instant::now() + DEADLINE;
        let mut output = Vec::new();
        while !contains_subsequence(&output, marker) {
            assert!(
                Instant::now() < deadline,
                "missing marker {marker:?} in PTY output {output:?}"
            );
            match worker.recv_timeout(Duration::from_millis(50)).unwrap() {
                Some(PtyWorkerEvent::Output(PtyOutput::Bytes(bytes))) => output.extend(bytes),
                None => {}
                event => panic!("unexpected worker event: {event:?}"),
            }
        }
    }

    let configuration = PtySpawnConfig::new("/bin/bash".into(), PtySize::new(24, 80).unwrap())
        .with_arguments(["--noprofile", "--norc", "-i"].map(OsString::from))
        .with_environment([
            ("PS1".into(), "GUARDED_WRITE_PROMPT> ".into()),
            ("PROMPT_COMMAND".into(), "".into()),
            ("INPUTRC".into(), "/dev/null".into()),
            (
                "TERMINAL_PTY_TEST_HELPER".into(),
                env!("CARGO_BIN_EXE_pty_test_helper").into(),
            ),
        ]);
    let session = PortablePtyBackend::new().spawn(configuration).unwrap();
    let mut worker = PtyWorker::start(session).unwrap();
    wait_for_output(&mut worker, b"GUARDED_WRITE_PROMPT> ");
    worker
        .write_when_child_foreground(b"\"$TERMINAL_PTY_TEST_HELPER\" wait\r".to_vec())
        .unwrap();
    wait_for_output(&mut worker, HELPER_MARKER);

    worker
        .write_when_child_foreground(b"blocked\r".to_vec())
        .unwrap();
    let deadline = Instant::now() + DEADLINE;
    loop {
        assert!(
            Instant::now() < deadline,
            "guarded write did not report an error"
        );
        match worker.recv_timeout(Duration::from_millis(50)).unwrap() {
            Some(PtyWorkerEvent::Error(PtyWorkerError::Pty(PtyError::ChildNotForeground))) => break,
            Some(PtyWorkerEvent::Output(PtyOutput::Bytes(bytes))) => {
                assert!(bytes.iter().all(|byte| matches!(byte, b'\r' | b'\n')));
            }
            None => {}
            event => panic!("unexpected worker event: {event:?}"),
        }
    }

    worker.write_input(b"\x03").unwrap();
    wait_for_output(&mut worker, b"GUARDED_WRITE_PROMPT> ");
    worker
        .write_when_child_foreground(b"printf 'PTY_GUARD_%s\\n' 'RESUMED'\r".to_vec())
        .unwrap();
    wait_for_output(&mut worker, b"PTY_GUARD_RESUMED");
    worker.shutdown_and_join().unwrap();
}

struct TestState {
    lifecycle: PtyLifecycle,
    writes: Vec<Vec<u8>>,
    resizes: Vec<PtySize>,
    terminated: usize,
    lifecycle_checks: usize,
    ssh_target: Option<String>,
}

impl Default for TestState {
    fn default() -> Self {
        Self {
            lifecycle: PtyLifecycle::Running,
            writes: Vec::new(),
            resizes: Vec::new(),
            terminated: 0,
            lifecycle_checks: 0,
            ssh_target: None,
        }
    }
}

struct ScriptedReader {
    chunks: VecDeque<Vec<u8>>,
}

impl PtyOutputReader for ScriptedReader {
    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, PtyError> {
        let Some(chunk) = self.chunks.pop_front() else {
            return Ok(0);
        };
        assert!(chunk.len() <= bytes.len());
        bytes[..chunk.len()].copy_from_slice(&chunk);
        Ok(chunk.len())
    }
}

struct TestSession {
    state: Arc<Mutex<TestState>>,
    reader: Option<Box<dyn PtyOutputReader + Send>>,
    first_write_started: Option<SyncSender<()>>,
    first_write_gate: Option<Receiver<()>>,
}

impl PtySession for TestSession {
    fn lifecycle(&self) -> PtyLifecycle {
        let mut state = self.state.lock().unwrap();
        state.lifecycle_checks += 1;
        state.lifecycle
    }

    fn foreground_ssh_target(&self) -> Option<String> {
        self.state.lock().unwrap().ssh_target.clone()
    }

    fn take_output_reader(&mut self) -> Result<Box<dyn PtyOutputReader + Send>, PtyError> {
        self.reader.take().ok_or(PtyError::NotRunning)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), PtyError> {
        if let Some(started) = self.first_write_started.take() {
            started.send(()).unwrap();
            self.first_write_gate.take().unwrap().recv().unwrap();
        }
        self.state.lock().unwrap().writes.push(bytes.to_vec());
        Ok(())
    }

    fn resize(&mut self, size: PtySize) -> Result<(), PtyError> {
        self.state.lock().unwrap().resizes.push(size);
        Ok(())
    }

    fn terminate(&mut self) -> Result<(), PtyError> {
        let mut state = self.state.lock().unwrap();
        state.terminated += 1;
        state.lifecycle = PtyLifecycle::Exited(PtyExitStatus::unknown());
        Ok(())
    }
}

fn scripted_worker(
    lifecycle: PtyLifecycle,
    chunks: impl IntoIterator<Item = Vec<u8>>,
) -> (PtyWorker, Arc<Mutex<TestState>>) {
    let state = Arc::new(Mutex::new(TestState {
        lifecycle,
        ..TestState::default()
    }));
    let session = TestSession {
        state: Arc::clone(&state),
        reader: Some(Box::new(ScriptedReader {
            chunks: chunks.into_iter().collect(),
        })),
        first_write_started: None,
        first_write_gate: None,
    };
    (PtyWorker::start(session).unwrap(), state)
}

#[test]
fn worker_reports_ssh_target_changes_only_when_monitoring_is_enabled() {
    let (mut worker, state) = scripted_worker(PtyLifecycle::Running, []);
    assert_eq!(
        worker.recv_timeout(Duration::from_millis(30)).unwrap(),
        Some(PtyWorkerEvent::Output(PtyOutput::Eof))
    );

    worker.set_ssh_monitoring(true);
    state.lock().unwrap().ssh_target = Some("prod".into());
    assert_eq!(
        worker.recv_timeout(Duration::from_secs(1)).unwrap(),
        Some(PtyWorkerEvent::SshTargetChanged(Some("prod".into())))
    );

    state.lock().unwrap().ssh_target = None;
    assert_eq!(
        worker.recv_timeout(Duration::from_secs(1)).unwrap(),
        Some(PtyWorkerEvent::SshTargetChanged(None))
    );
    worker.terminate().unwrap();
    worker.join().unwrap();
}

#[test]
fn exited_child_output_is_drained_across_reads_before_eof() {
    struct GatedReader {
        chunks: VecDeque<Vec<u8>>,
        final_read_started: SyncSender<()>,
        final_read_gate: Receiver<()>,
    }

    impl PtyOutputReader for GatedReader {
        fn read(&mut self, bytes: &mut [u8]) -> Result<usize, PtyError> {
            if self.chunks.len() == 1 {
                self.final_read_started.send(()).unwrap();
                self.final_read_gate
                    .recv_timeout(DEADLINE)
                    .map_err(|_| PtyError::ReadFailed)?;
            }
            let Some(chunk) = self.chunks.pop_front() else {
                // portable-pty normalizes Unix PTY EIO to this EOF result.
                return Ok(0);
            };
            assert!(chunk.len() <= bytes.len());
            bytes[..chunk.len()].copy_from_slice(&chunk);
            Ok(chunk.len())
        }
    }

    let (started_sender, started_receiver) = mpsc::sync_channel(1);
    let (gate_sender, gate_receiver) = mpsc::sync_channel(0);
    let state = Arc::new(Mutex::new(TestState {
        lifecycle: PtyLifecycle::Exited(PtyExitStatus::code(23)),
        ..TestState::default()
    }));
    let session = TestSession {
        state,
        reader: Some(Box::new(GatedReader {
            chunks: [HELPER_MARKER[..10].to_vec(), HELPER_MARKER[10..].to_vec()].into(),
            final_read_started: started_sender,
            final_read_gate: gate_receiver,
        })),
        first_write_started: None,
        first_write_gate: None,
    };
    let mut worker = PtyWorker::start(session).unwrap();
    started_receiver.recv_timeout(DEADLINE).unwrap();

    let deadline = Instant::now() + DEADLINE;
    let mut output = Vec::new();
    let mut saw_exit = false;
    while !saw_exit || output.len() < 10 {
        assert!(Instant::now() < deadline, "exit event deadline elapsed");
        match worker.recv_timeout(Duration::from_millis(50)).unwrap() {
            Some(PtyWorkerEvent::Output(PtyOutput::Bytes(bytes))) => output.extend(bytes),
            Some(PtyWorkerEvent::Output(PtyOutput::Exited(status))) => {
                assert_eq!(status, PtyExitStatus::code(23));
                saw_exit = true;
            }
            Some(PtyWorkerEvent::SshTargetChanged(_)) => unreachable!("monitoring is disabled"),
            Some(event) => panic!("unexpected event before final read: {event:?}"),
            None => {}
        }
    }
    assert_eq!(output, HELPER_MARKER[..10]);

    gate_sender.send(()).unwrap();
    loop {
        assert!(Instant::now() < deadline, "output drain deadline elapsed");
        match worker.recv_timeout(Duration::from_millis(50)).unwrap() {
            Some(PtyWorkerEvent::Output(PtyOutput::Bytes(bytes))) => output.extend(bytes),
            Some(PtyWorkerEvent::Output(PtyOutput::Eof)) => break,
            Some(event) => panic!("unexpected event while draining output: {event:?}"),
            None => {}
        }
    }
    assert_eq!(output, HELPER_MARKER);
    worker.join().unwrap();
}

#[test]
fn bounded_event_queue_backpressures_without_dropping_terminal_events() {
    let chunks = (0_u8..10).map(|byte| vec![byte]).collect::<Vec<_>>();
    let (mut worker, _) = scripted_worker(PtyLifecycle::Exited(PtyExitStatus::code(7)), chunks);
    let deadline = Instant::now() + DEADLINE;
    let mut output = Vec::new();
    let mut eof_count = 0;
    let mut exit_count = 0;

    loop {
        assert!(
            Instant::now() < deadline,
            "bounded event drain deadline elapsed"
        );
        match worker.recv_timeout(Duration::from_millis(50)).unwrap() {
            Some(PtyWorkerEvent::Output(PtyOutput::Bytes(bytes))) => output.extend(bytes),
            Some(PtyWorkerEvent::Output(PtyOutput::Eof)) => eof_count += 1,
            Some(PtyWorkerEvent::Output(PtyOutput::Exited(status))) => {
                assert_eq!(status, PtyExitStatus::code(7));
                exit_count += 1;
            }
            Some(PtyWorkerEvent::Error(error)) => panic!("unexpected worker error: {error:?}"),
            Some(PtyWorkerEvent::SshTargetChanged(_)) => unreachable!("monitoring is disabled"),
            None if eof_count == 1 && exit_count == 1 => break,
            None => {}
        }
        if eof_count == 1 && exit_count == 1 {
            break;
        }
    }

    assert_eq!(output, (0_u8..10).collect::<Vec<_>>());
    assert_eq!(eof_count, 1);
    assert_eq!(exit_count, 1);
    worker.join().unwrap();
}

#[test]
fn worker_notifies_the_controller_after_queueing_each_event() {
    let state = Arc::new(Mutex::new(TestState {
        lifecycle: PtyLifecycle::Exited(PtyExitStatus::code(7)),
        ..TestState::default()
    }));
    let session = TestSession {
        state: Arc::clone(&state),
        reader: Some(Box::new(ScriptedReader {
            chunks: [b"raw".to_vec()].into(),
        })),
        first_write_started: None,
        first_write_gate: None,
    };
    let notifications = Arc::new(AtomicUsize::new(0));
    let notifier = Arc::clone(&notifications);
    let mut worker = PtyWorker::start_with_notifier(session, move || {
        notifier.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();

    let deadline = Instant::now() + DEADLINE;
    let mut event_count = 0;
    while event_count < 3 {
        assert!(Instant::now() < deadline, "worker event deadline elapsed");
        if worker
            .recv_timeout(Duration::from_millis(50))
            .unwrap()
            .is_some()
        {
            event_count += 1;
        }
    }
    worker.join().unwrap();

    assert_eq!(notifications.load(Ordering::Relaxed), event_count);
}

#[test]
fn full_command_queue_rejects_the_newest_command_without_dropping_queued_commands() {
    let state = Arc::new(Mutex::new(TestState::default()));
    let (started_sender, started_receiver) = mpsc::sync_channel(1);
    let (gate_sender, gate_receiver) = mpsc::sync_channel(0);
    let session = TestSession {
        state: Arc::clone(&state),
        reader: Some(Box::new(ScriptedReader {
            chunks: VecDeque::new(),
        })),
        first_write_started: Some(started_sender),
        first_write_gate: Some(gate_receiver),
    };
    let mut worker = PtyWorker::start(session).unwrap();

    worker.write(vec![0]).unwrap();
    started_receiver.recv_timeout(DEADLINE).unwrap();
    for byte in 1..=PTY_COMMAND_CAPACITY {
        worker.write(vec![byte as u8]).unwrap();
    }
    assert_eq!(
        worker.write(vec![255]),
        Err(PtyWorkerError::CommandQueueFull)
    );

    gate_sender.send(()).unwrap();
    let expected = (0..=PTY_COMMAND_CAPACITY)
        .map(|byte| vec![byte as u8])
        .collect::<Vec<_>>();
    let deadline = Instant::now() + DEADLINE;
    while state.lock().unwrap().writes.len() != expected.len() {
        assert!(
            Instant::now() < deadline,
            "queued worker commands were not processed before the deadline"
        );
        std::thread::yield_now();
    }
    assert_eq!(state.lock().unwrap().writes, expected);
    worker.shutdown_and_join().unwrap();
}

#[test]
fn explicit_termination_emits_each_terminal_event_once_and_join_rejects_later_commands() {
    let (mut worker, state) = scripted_worker(PtyLifecycle::Running, [b"raw".to_vec()]);
    worker.resize(PtySize::new(30, 100).unwrap()).unwrap();
    worker.write(vec![0, 0xff, b'\n']).unwrap();
    worker.terminate().unwrap();

    let deadline = Instant::now() + DEADLINE;
    let mut eof_count = 0;
    let mut exit_count = 0;
    while eof_count == 0 || exit_count == 0 {
        assert!(
            Instant::now() < deadline,
            "termination event deadline elapsed"
        );
        match worker.recv_timeout(Duration::from_millis(50)).unwrap() {
            Some(PtyWorkerEvent::Output(PtyOutput::Eof)) => eof_count += 1,
            Some(PtyWorkerEvent::Output(PtyOutput::Exited(_))) => exit_count += 1,
            Some(PtyWorkerEvent::Output(PtyOutput::Bytes(_))) => {}
            Some(PtyWorkerEvent::Error(error)) => panic!("unexpected worker error: {error:?}"),
            Some(PtyWorkerEvent::SshTargetChanged(_)) => unreachable!("monitoring is disabled"),
            None => {}
        }
    }
    worker.join().unwrap();

    assert_eq!(eof_count, 1);
    assert_eq!(exit_count, 1);
    let state = state.lock().unwrap();
    assert_eq!(state.terminated, 1);
    assert_eq!(state.resizes, [PtySize::new(30, 100).unwrap()]);
    assert_eq!(state.writes, [vec![0, 0xff, b'\n']]);
    drop(state);
    assert_eq!(
        worker.write(vec![1]),
        Err(PtyWorkerError::WorkerUnavailable)
    );
}

#[test]
fn dropping_the_controller_terminates_and_joins_the_session() {
    let (worker, state) = scripted_worker(PtyLifecycle::Running, []);
    drop(worker);
    assert_eq!(state.lock().unwrap().terminated, 1);
}

#[test]
fn dropping_the_controller_with_a_full_event_queue_joins_both_workers() {
    let state = Arc::new(Mutex::new(TestState::default()));
    let session = TestSession {
        state: Arc::clone(&state),
        reader: Some(Box::new(ScriptedReader {
            chunks: (0..=PTY_EVENT_CAPACITY).map(|_| vec![b'x']).collect(),
        })),
        first_write_started: None,
        first_write_gate: None,
    };
    let (queued, notifications) = mpsc::channel();
    let worker = PtyWorker::start_with_notifier(session, move || {
        let _ = queued.send(());
    })
    .unwrap();
    // Notifications occur after enqueueing. Without consuming events, this
    // fills the queue and prevents the reader from sending its remaining output.
    for _ in 0..PTY_EVENT_CAPACITY {
        notifications.recv_timeout(DEADLINE).unwrap();
    }
    let (finished, completion) = mpsc::channel();
    let shutdown = std::thread::spawn(move || {
        drop(worker);
        finished.send(()).unwrap();
    });
    completion.recv_timeout(DEADLINE).unwrap();
    shutdown.join().unwrap();
    assert_eq!(state.lock().unwrap().terminated, 1);
    assert_eq!(
        Arc::strong_count(&state),
        1,
        "session must be dropped after joining"
    );
}

#[test]
fn inline_keyboard_writes_and_long_text_keep_fifo_bytes() {
    let (mut worker, state) = scripted_worker(PtyLifecycle::Running, []);
    let expected = [
        b"\x1b[105;5u".to_vec(),
        vec![b'x'; 64],
        vec![b'y'; 65],
        b"\x1b[97;1:3u".to_vec(),
    ];
    for bytes in &expected {
        worker.write_input(bytes).unwrap();
    }
    let deadline = Instant::now() + DEADLINE;
    while state.lock().unwrap().writes.len() != expected.len() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(state.lock().unwrap().writes, expected);
    worker.shutdown_and_join().unwrap();
}

#[test]
fn reader_acquisition_failure_terminates_the_consumed_session() {
    let state = Arc::new(Mutex::new(TestState::default()));
    let session = TestSession {
        state: Arc::clone(&state),
        reader: None,
        first_write_started: None,
        first_write_gate: None,
    };
    assert!(matches!(
        PtyWorker::start(session),
        Err(PtyWorkerError::Pty(PtyError::NotRunning))
    ));
    assert_eq!(state.lock().unwrap().terminated, 1);
}

#[test]
fn shutdown_waiting_for_reader_does_not_spin_on_a_disconnected_command_channel() {
    struct GatedReader(Receiver<()>);
    impl PtyOutputReader for GatedReader {
        fn read(&mut self, _: &mut [u8]) -> Result<usize, PtyError> {
            self.0.recv_timeout(DEADLINE).unwrap();
            Ok(0)
        }
    }
    let state = Arc::new(Mutex::new(TestState::default()));
    let (release, gate) = mpsc::sync_channel(1);
    let session = TestSession {
        state: Arc::clone(&state),
        reader: Some(Box::new(GatedReader(gate))),
        first_write_started: None,
        first_write_gate: None,
    };
    let mut worker = PtyWorker::start(session).unwrap();
    let shutdown = std::thread::spawn(move || worker.shutdown_and_join());
    let deadline = Instant::now() + DEADLINE;
    while state.lock().unwrap().terminated == 0 {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let before = state.lock().unwrap().lifecycle_checks;
    let started = Instant::now();
    std::thread::sleep(Duration::from_millis(100));
    let elapsed = started.elapsed();
    let checks = state.lock().unwrap().lifecycle_checks - before;
    release.send(()).unwrap();
    shutdown.join().unwrap().unwrap();
    // Allow a scheduling boundary and account for an oversleep on busy CI hosts.
    let maximum = elapsed.as_millis() / 20 + 2;
    assert!(
        checks as u128 <= maximum,
        "shutdown busy loop: {checks} lifecycle checks in {elapsed:?}"
    );
    eprintln!("shutdown reader wait: {checks} lifecycle checks in {elapsed:?}");
}

#[derive(Default)]
struct CancellationState {
    calls: AtomicUsize,
    terminated: AtomicUsize,
    writes: AtomicUsize,
    reader_dropped: AtomicBool,
    session_dropped: AtomicBool,
    order: Mutex<Vec<&'static str>>,
}

struct BlockingWriteReader(Arc<CancellationState>);

impl PtyOutputReader for BlockingWriteReader {
    fn read(&mut self, _: &mut [u8]) -> Result<usize, PtyError> {
        Ok(0)
    }
}

impl Drop for BlockingWriteReader {
    fn drop(&mut self) {
        self.0.reader_dropped.store(true, Ordering::Release);
    }
}

struct BlockingWriteCancellation {
    release_write: SyncSender<()>,
    state: Arc<CancellationState>,
    fail: bool,
}

impl PtyIoCancellation for BlockingWriteCancellation {
    fn cancel(&self) -> Result<(), PtyError> {
        self.state.calls.fetch_add(1, Ordering::SeqCst);
        self.state.order.lock().unwrap().push("cancel");
        let _ = self.release_write.send(());
        if self.fail {
            Err(PtyError::WriteFailed)
        } else {
            Ok(())
        }
    }
}

struct BlockingWriteSession {
    state: Arc<CancellationState>,
    reader: Option<Box<dyn PtyOutputReader + Send>>,
    write_started: Option<SyncSender<()>>,
    write_gate: Option<Receiver<()>>,
    cancellation: Option<Box<dyn PtyIoCancellation>>,
}

impl PtySession for BlockingWriteSession {
    fn lifecycle(&self) -> PtyLifecycle {
        if self.state.terminated.load(Ordering::Acquire) == 0 {
            PtyLifecycle::Running
        } else {
            PtyLifecycle::Exited(PtyExitStatus::unknown())
        }
    }

    fn take_io_cancellation(&mut self) -> Option<Box<dyn PtyIoCancellation>> {
        self.cancellation.take()
    }

    fn take_output_reader(&mut self) -> Result<Box<dyn PtyOutputReader + Send>, PtyError> {
        self.reader.take().ok_or(PtyError::NotRunning)
    }

    fn write(&mut self, _: &[u8]) -> Result<(), PtyError> {
        self.state.writes.fetch_add(1, Ordering::SeqCst);
        if let Some(started) = self.write_started.take() {
            started.send(()).unwrap();
            self.write_gate
                .take()
                .unwrap()
                .recv_timeout(DEADLINE)
                .map_err(|_| PtyError::WriteFailed)?;
        }
        Ok(())
    }

    fn resize(&mut self, _: PtySize) -> Result<(), PtyError> {
        Ok(())
    }

    fn terminate(&mut self) -> Result<(), PtyError> {
        self.state.order.lock().unwrap().push("terminate");
        self.state.terminated.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for BlockingWriteSession {
    fn drop(&mut self) {
        self.state.session_dropped.store(true, Ordering::Release);
    }
}

fn blocked_write_worker(
    fail_cancellation: bool,
) -> (
    PtyWorker,
    Receiver<()>,
    SyncSender<()>,
    Arc<CancellationState>,
) {
    let state = Arc::new(CancellationState::default());
    let (started, write_started) = mpsc::sync_channel(1);
    let (release, write_gate) = mpsc::sync_channel(1);
    let fallback_release = release.clone();
    let session = BlockingWriteSession {
        state: Arc::clone(&state),
        reader: Some(Box::new(BlockingWriteReader(Arc::clone(&state)))),
        write_started: Some(started),
        write_gate: Some(write_gate),
        cancellation: Some(Box::new(BlockingWriteCancellation {
            release_write: release,
            state: Arc::clone(&state),
            fail: fail_cancellation,
        })),
    };
    (
        PtyWorker::start(session).unwrap(),
        write_started,
        fallback_release,
        state,
    )
}

#[test]
fn shutdown_cancels_a_blocked_write_before_termination_with_full_command_queue() {
    let (mut worker, write_started, fallback_release, state) = blocked_write_worker(false);
    worker.write(vec![0]).unwrap();
    write_started.recv_timeout(DEADLINE).unwrap();
    for byte in 1..=PTY_COMMAND_CAPACITY {
        worker.write(vec![byte as u8]).unwrap();
    }

    let (finished, completion) = mpsc::sync_channel(1);
    let shutdown = std::thread::spawn(move || {
        let result = worker.shutdown_and_join();
        let _ = finished.send(result);
    });
    let (result, cancellation_finished) = match completion.recv_timeout(DEADLINE) {
        Ok(result) => (result, true),
        Err(_) => {
            // Always release the scripted write before joining, even on regression failure.
            let _ = fallback_release.send(());
            (
                completion
                    .recv_timeout(DEADLINE)
                    .expect("shutdown did not finish after watchdog released blocked write"),
                false,
            )
        }
    };
    shutdown.join().unwrap();
    result.unwrap();
    assert!(
        cancellation_finished,
        "cancellation did not release blocked write"
    );

    // Explicit shutdown and the worker's Drop both invoke idempotent cancellation.
    assert_eq!(state.calls.load(Ordering::SeqCst), 2);
    assert_eq!(state.terminated.load(Ordering::SeqCst), 1);
    assert_eq!(
        state.writes.load(Ordering::SeqCst),
        1,
        "discard queued input during shutdown"
    );
    assert!(state.reader_dropped.load(Ordering::Acquire));
    assert!(state.session_dropped.load(Ordering::Acquire));
    let order = state.order.lock().unwrap();
    assert_eq!(&order[..2], &["cancel", "terminate"]);
}

#[test]
fn blocked_write_shutdown_is_idempotent_and_reports_cancellation_failure_after_cleanup() {
    let (mut worker, write_started, _fallback_release, state) = blocked_write_worker(true);
    worker.write(vec![0]).unwrap();
    write_started.recv_timeout(DEADLINE).unwrap();

    assert_eq!(
        worker.shutdown_and_join(),
        Err(PtyWorkerError::Pty(PtyError::WriteFailed))
    );
    assert_eq!(
        worker.shutdown_and_join(),
        Err(PtyWorkerError::Pty(PtyError::WriteFailed))
    );
    assert_eq!(state.calls.load(Ordering::SeqCst), 2);
    assert_eq!(state.terminated.load(Ordering::SeqCst), 1);
    assert!(state.reader_dropped.load(Ordering::Acquire));
    assert!(state.session_dropped.load(Ordering::Acquire));
}
