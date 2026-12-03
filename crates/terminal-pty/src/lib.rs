//! Project-owned boundary for local pseudo-terminal sessions.
//!
//! This crate transports raw bytes only. It neither decodes output nor depends on
//! terminal parsing, screen state, rendering, input encoding, or a backend API.
//! `PortablePtyBackend` implements `PtyBackend` and `PtySession` with
//! `portable-pty` behind this project-owned boundary.

use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
mod linux_ssh;
mod throughput;
#[cfg(unix)]
mod unix_io;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
pub use throughput::PtyThroughputStats;

use portable_pty::{CommandBuilder, MasterPty, PtyPair, PtySystem};

/// A validated character-cell size for a PTY session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PtySize {
    rows: u16,
    columns: u16,
}

impl PtySize {
    pub fn new(rows: u16, columns: u16) -> Result<Self, PtySizeError> {
        if rows == 0 {
            return Err(PtySizeError::ZeroRows);
        }
        if columns == 0 {
            return Err(PtySizeError::ZeroColumns);
        }
        Ok(Self { rows, columns })
    }
    pub const fn rows(self) -> u16 {
        self.rows
    }
    pub const fn columns(self) -> u16 {
        self.columns
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PtySizeError {
    ZeroRows,
    ZeroColumns,
}
impl fmt::Display for PtySizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ZeroRows => "PTY rows must be nonzero",
            Self::ZeroColumns => "PTY columns must be nonzero",
        })
    }
}
impl Error for PtySizeError {}

/// Mechanism-only request for a local child spawn.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PtySpawnConfig {
    program: PathBuf,
    arguments: Vec<OsString>,
    working_directory: Option<PathBuf>,
    environment: Vec<(OsString, OsString)>,
    initial_size: PtySize,
}
impl PtySpawnConfig {
    pub fn new(program: PathBuf, initial_size: PtySize) -> Self {
        Self {
            program,
            arguments: Vec::new(),
            working_directory: None,
            environment: Vec::new(),
            initial_size,
        }
    }
    pub fn with_arguments(mut self, arguments: impl IntoIterator<Item = OsString>) -> Self {
        self.arguments = arguments.into_iter().collect();
        self
    }
    pub fn with_working_directory(mut self, directory: PathBuf) -> Self {
        self.working_directory = Some(directory);
        self
    }
    pub fn with_environment(
        mut self,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Self {
        self.environment = environment.into_iter().collect();
        self
    }
    pub fn program(&self) -> &Path {
        &self.program
    }
    pub fn arguments(&self) -> &[OsString] {
        &self.arguments
    }
    /// Returns the explicit child directory. If absent, the PTY backend inherits
    /// the calling process's current directory.
    pub fn working_directory(&self) -> Option<&Path> {
        self.working_directory.as_deref()
    }
    pub fn environment(&self) -> &[(OsString, OsString)] {
        &self.environment
    }
    pub const fn initial_size(&self) -> PtySize {
        self.initial_size
    }
}

/// Project-owned child exit information; absent code means backend unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PtyExitStatus {
    code: Option<i32>,
}
impl PtyExitStatus {
    pub const fn code(code: i32) -> Self {
        Self { code: Some(code) }
    }
    pub const fn unknown() -> Self {
        Self { code: None }
    }
    pub const fn code_value(self) -> Option<i32> {
        self.code
    }
}

/// A future worker's raw transport event. Bytes are never decoded or normalized.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PtyOutput {
    Bytes(Vec<u8>),
    Eof,
    Exited(PtyExitStatus),
}
impl PtyOutput {
    /// Empty chunks are not events, avoiding meaningless transport wakeups.
    pub fn bytes(bytes: Vec<u8>) -> Option<Self> {
        (!bytes.is_empty()).then_some(Self::Bytes(bytes))
    }
}

/// EOF is an output event, not a lifecycle state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PtyLifecycle {
    Running,
    TerminationRequested,
    Exited(PtyExitStatus),
}
impl PtyLifecycle {
    pub const fn allows_operations(self) -> bool {
        matches!(self, Self::Running)
    }
    pub const fn termination_is_idempotent(self) -> bool {
        matches!(self, Self::TerminationRequested | Self::Exited(_))
    }
}

/// Caller-relevant project-owned PTY failures.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PtyError {
    SpawnFailed,
    ReadFailed,
    WriteFailed,
    ForegroundUnavailable,
    ChildNotForeground,
    ResizeFailed,
    TerminateFailed,
    NotRunning,
}
impl fmt::Display for PtyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SpawnFailed => "PTY spawn failed",
            Self::ReadFailed => "PTY output read failed",
            Self::WriteFailed => "PTY input write failed",
            Self::ForegroundUnavailable => "PTY foreground process group is unavailable",
            Self::ChildNotForeground => "PTY child does not own the foreground process group",
            Self::ResizeFailed => "PTY resize failed",
            Self::TerminateFailed => "PTY termination failed",
            Self::NotRunning => "PTY session is not running",
        })
    }
}
impl Error for PtyError {}

/// Backend-independent live output-reader capability.
///
/// `read` returns arbitrary raw bytes. A return value of zero means raw output
/// EOF; it does not imply that child exit has or has not been observed.
pub trait PtyOutputReader {
    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, PtyError>;
}

/// Wakes blocked backend I/O without borrowing the session or killing its child.
/// Implementations must be idempotent. Session termination still owns child cleanup.
pub trait PtyIoCancellation: Send + Sync {
    fn cancel(&self) -> Result<(), PtyError>;
}

/// Backend-independent live session capability.
///
/// The session owner calls `terminate` for deterministic shutdown; `Drop` is only
/// a backend safety net. Calls after exit or termination request return
/// `PtyError::NotRunning`; repeated termination succeeds without another effect.
pub trait PtySession {
    fn lifecycle(&self) -> PtyLifecycle;

    /// Transfers the optional out-of-band I/O cancellation capability to a worker.
    fn take_io_cancellation(&mut self) -> Option<Box<dyn PtyIoCancellation>> {
        None
    }

    /// Transfers the single raw-output reader to the caller.
    ///
    /// The first successful call has exclusive ownership. Later calls return
    /// `PtyError::NotRunning`, without creating a competing reader. The reader
    /// remains usable to drain output independently of child-exit observation.
    fn take_output_reader(&mut self) -> Result<Box<dyn PtyOutputReader + Send>, PtyError>;

    fn write(&mut self, bytes: &[u8]) -> Result<(), PtyError>;

    /// Writes only if the spawned child leads the current foreground process group.
    /// Foreground ownership can change between the check and the write.
    fn write_when_child_foreground(&mut self, _bytes: &[u8]) -> Result<(), PtyError> {
        Err(PtyError::ForegroundUnavailable)
    }

    /// Returns the SSH destination when an SSH process owns the foreground PTY.
    fn foreground_ssh_target(&self) -> Option<String> {
        None
    }

    fn resize(&mut self, size: PtySize) -> Result<(), PtyError>;
    fn terminate(&mut self) -> Result<(), PtyError>;
}

/// A backend seam that keeps adapter types out of the rest of the project.
pub trait PtyBackend {
    type Session: PtySession;
    fn spawn(&self, configuration: PtySpawnConfig) -> Result<Self::Session, PtyError>;
}

/// Concrete `portable-pty` adapter hidden behind project-owned types.
pub struct PortablePtyBackend {
    system: Box<dyn PtySystem + Send>,
}

impl PortablePtyBackend {
    pub fn new() -> Self {
        Self {
            system: portable_pty::native_pty_system(),
        }
    }
}

impl Default for PortablePtyBackend {
    fn default() -> Self {
        Self::new()
    }
}

/// `portable-pty` session state kept entirely behind the project-owned traits.
pub struct PortablePtySession {
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    writer: Option<Box<dyn Write + Send>>,
    reader: Option<Box<dyn Read + Send>>,
    io_cancellation: Option<Box<dyn PtyIoCancellation>>,
    startup_observer: Option<PtyStartupObserver>,
    lifecycle: Mutex<PtyLifecycle>,
}

/// Optional mechanism-only startup observation. Callbacks should be brief and must not panic.
/// Stages describe PTY creation, initial sizing, command construction, child
/// creation, and the first nonempty raw read. No terminal decoding is performed.
pub type PtyStartupObserver = Arc<dyn Fn(&'static str) + Send + Sync>;

struct PortableOutputReader {
    reader: Box<dyn Read + Send>,
    observer: Option<PtyStartupObserver>,
}
impl PtyOutputReader for PortableOutputReader {
    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, PtyError> {
        let count = self.reader.read(bytes).map_err(|_| PtyError::ReadFailed)?;
        if count != 0
            && let Some(observer) = self.observer.take()
        {
            observer("first-pty-bytes");
        }
        Ok(count)
    }
}

impl PtyBackend for PortablePtyBackend {
    type Session = PortablePtySession;

    fn spawn(&self, configuration: PtySpawnConfig) -> Result<Self::Session, PtyError> {
        self.spawn_observed(configuration, None)
    }
}

impl PortablePtyBackend {
    /// Spawns as in PtyBackend::spawn, with optional startup observation.
    pub fn spawn_observed(
        &self,
        configuration: PtySpawnConfig,
        observer: Option<PtyStartupObserver>,
    ) -> Result<PortablePtySession, PtyError> {
        let observe = |stage| {
            if let Some(observer) = &observer {
                observer(stage);
            }
        };
        observe("pty-create-begin");
        let size = portable_pty::PtySize {
            rows: configuration.initial_size.rows(),
            cols: configuration.initial_size.columns(),
            pixel_width: 0,
            pixel_height: 0,
        };
        let PtyPair { master, slave } = self
            .system
            .openpty(size)
            .map_err(|_| PtyError::SpawnFailed)?;
        observe("pty-created");
        observe("initial-size-sent");
        #[cfg(not(unix))]
        let reader = master
            .try_clone_reader()
            .map_err(|_| PtyError::SpawnFailed)?;
        #[cfg(not(unix))]
        let writer = master.take_writer().map_err(|_| PtyError::SpawnFailed)?;
        #[cfg(not(unix))]
        let io_cancellation = None;
        #[cfg(unix)]
        let (reader, writer, io_cancellation) =
            unix_io::open(master.as_raw_fd().ok_or(PtyError::SpawnFailed)?)
                .map_err(|_| PtyError::SpawnFailed)?;
        observe("environment-build-begin");
        let command = spawn_command(&configuration)?;
        observe("environment-build-end");
        observe("child-spawn-requested");
        let child = slave
            .spawn_command(command)
            .map_err(|_| PtyError::SpawnFailed)?;
        observe("child-spawned");
        Ok(PortablePtySession {
            master: Mutex::new(Some(master)),
            child: Mutex::new(child),
            writer: Some(writer),
            reader: Some(reader),
            io_cancellation,
            startup_observer: observer,
            lifecycle: Mutex::new(PtyLifecycle::Running),
        })
    }
}

fn spawn_command(configuration: &PtySpawnConfig) -> Result<CommandBuilder, PtyError> {
    let mut command = CommandBuilder::new(configuration.program());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    initialize_term(&mut command);
    command.args(configuration.arguments());
    let directory = match configuration.working_directory() {
        Some(directory) => directory.to_owned(),
        None => std::env::current_dir().map_err(|_| PtyError::SpawnFailed)?,
    };
    command.cwd(directory);
    for (key, value) in configuration.environment() {
        command.env(key, value);
    }
    Ok(command)
}

/// Supply terminal capabilities only to the child. Explicit spawn overrides
/// are applied afterwards, including an intentionally configured TERM=dumb.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn initialize_term(command: &mut CommandBuilder) {
    if command
        .get_env("TERM")
        .is_none_or(|value| value.is_empty() || value == "dumb")
    {
        command.env("TERM", "xterm-256color");
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod term_tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn term_default_repairs_missing_empty_and_dumb_but_preserves_other_values() {
        let parent = std::env::var_os("TERM");
        for inherited in [
            None,
            Some(""),
            Some("dumb"),
            Some("screen-256color"),
            Some("vt100"),
        ] {
            let mut command = CommandBuilder::new("sh");
            command.env_remove("TERM");
            if let Some(value) = inherited {
                command.env("TERM", value);
            }
            initialize_term(&mut command);
            let expected = match inherited {
                None | Some("" | "dumb") => "xterm-256color",
                Some(value) => value,
            };
            assert_eq!(command.get_env("TERM"), Some(OsStr::new(expected)));
        }
        assert_eq!(std::env::var_os("TERM"), parent);
    }

    #[test]
    fn explicit_spawn_term_wins_over_defaults_including_empty_and_dumb() {
        for explicit in ["", "dumb", "vt100", "xterm-256color"] {
            let configuration = PtySpawnConfig::new("sh".into(), PtySize::new(24, 80).unwrap())
                .with_environment([("TERM".into(), explicit.into())]);
            assert_eq!(
                spawn_command(&configuration).unwrap().get_env("TERM"),
                Some(OsStr::new(explicit))
            );
        }
    }
}

impl PortablePtySession {
    fn write_running(&mut self, bytes: &[u8]) -> Result<(), PtyError> {
        self.writer
            .as_mut()
            .ok_or(PtyError::NotRunning)?
            .write_all(bytes)
            .map_err(|_| PtyError::WriteFailed)
    }

    fn refresh_lifecycle(&self) -> PtyLifecycle {
        let mut lifecycle = self
            .lifecycle
            .lock()
            .expect("PTY lifecycle mutex is not poisoned");
        if matches!(*lifecycle, PtyLifecycle::Exited(_)) {
            return *lifecycle;
        }
        let mut child = self.child.lock().expect("PTY child mutex is not poisoned");
        if let Ok(Some(status)) = child.try_wait() {
            *lifecycle = PtyLifecycle::Exited(
                i32::try_from(status.exit_code())
                    .map(PtyExitStatus::code)
                    .unwrap_or_else(|_| PtyExitStatus::unknown()),
            );
            self.master
                .lock()
                .expect("PTY master mutex is not poisoned")
                .take();
        }
        *lifecycle
    }
}

impl PtySession for PortablePtySession {
    fn take_io_cancellation(&mut self) -> Option<Box<dyn PtyIoCancellation>> {
        self.io_cancellation.take()
    }

    fn lifecycle(&self) -> PtyLifecycle {
        self.refresh_lifecycle()
    }

    fn foreground_ssh_target(&self) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            let foreground_group = self
                .master
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_ref()?
                .process_group_leader()?;
            linux_ssh::target(u32::try_from(foreground_group).ok()?)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn take_output_reader(&mut self) -> Result<Box<dyn PtyOutputReader + Send>, PtyError> {
        self.reader
            .take()
            .map(|reader| {
                Box::new(PortableOutputReader {
                    reader,
                    observer: self.startup_observer.take(),
                }) as Box<dyn PtyOutputReader + Send>
            })
            .ok_or(PtyError::NotRunning)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), PtyError> {
        if !self.lifecycle().allows_operations() {
            return Err(PtyError::NotRunning);
        }
        self.write_running(bytes)
    }

    #[cfg(unix)]
    fn write_when_child_foreground(&mut self, bytes: &[u8]) -> Result<(), PtyError> {
        if !self.lifecycle().allows_operations() {
            return Err(PtyError::NotRunning);
        }
        let child_id = self
            .child
            .lock()
            .expect("PTY child mutex is not poisoned")
            .process_id()
            .ok_or(PtyError::ForegroundUnavailable)?;
        let foreground_group = self
            .master
            .lock()
            .expect("PTY master mutex is not poisoned")
            .as_ref()
            .and_then(|master| master.process_group_leader())
            .and_then(|group| u32::try_from(group).ok())
            .ok_or(PtyError::ForegroundUnavailable)?;
        if foreground_group != child_id {
            return Err(PtyError::ChildNotForeground);
        }
        self.write_running(bytes)
    }

    fn resize(&mut self, size: PtySize) -> Result<(), PtyError> {
        if !self.lifecycle().allows_operations() {
            return Err(PtyError::NotRunning);
        }
        self.master
            .lock()
            .expect("PTY master mutex is not poisoned")
            .as_ref()
            .ok_or(PtyError::NotRunning)?
            .resize(portable_pty::PtySize {
                rows: size.rows(),
                cols: size.columns(),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|_| PtyError::ResizeFailed)
    }

    fn terminate(&mut self) -> Result<(), PtyError> {
        let mut lifecycle = self
            .lifecycle
            .lock()
            .expect("PTY lifecycle mutex is not poisoned");
        if !lifecycle.allows_operations() {
            return Ok(());
        }
        *lifecycle = PtyLifecycle::TerminationRequested;
        self.child
            .lock()
            .expect("PTY child mutex is not poisoned")
            .kill()
            .map_err(|_| PtyError::TerminateFailed)?;
        // portable-pty's writer Drop can itself write EOT. Terminate first.
        self.writer.take();
        Ok(())
    }
}

impl Drop for PortablePtySession {
    fn drop(&mut self) {
        let child = self
            .child
            .get_mut()
            .unwrap_or_else(|error| error.into_inner());
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        // Child handles do not terminate or reap a live process when dropped.
        if child.kill().is_ok() {
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod session_drop_tests {
    use super::*;
    use std::io;

    #[derive(Debug, Default)]
    struct ChildState {
        exited: bool,
        kill_failed: bool,
        kills: usize,
        waits: usize,
    }

    #[derive(Debug, Clone)]
    struct Child(Arc<Mutex<ChildState>>);

    struct Writer(Arc<Mutex<ChildState>>);

    impl Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for Writer {
        fn drop(&mut self) {
            let state = self.0.lock().unwrap();
            assert!(
                state.exited || state.kill_failed,
                "terminate before dropping the writer"
            );
        }
    }

    impl portable_pty::ChildKiller for Child {
        fn kill(&mut self) -> io::Result<()> {
            let mut state = self.0.lock().unwrap();
            state.kills += 1;
            if state.kill_failed {
                return Err(io::Error::other("kill failed"));
            }
            state.exited = true;
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
            Box::new(self.clone())
        }
    }

    impl portable_pty::Child for Child {
        fn try_wait(&mut self) -> io::Result<Option<portable_pty::ExitStatus>> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .exited
                .then(|| portable_pty::ExitStatus::with_exit_code(0)))
        }

        fn wait(&mut self) -> io::Result<portable_pty::ExitStatus> {
            let mut state = self.0.lock().unwrap();
            assert!(
                state.exited,
                "must not wait for a child that failed to terminate"
            );
            state.waits += 1;
            Ok(portable_pty::ExitStatus::with_exit_code(0))
        }

        fn process_id(&self) -> Option<u32> {
            None
        }

        #[cfg(windows)]
        fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
            None
        }
    }

    #[test]
    fn session_drop_terminates_and_reaps_only_live_children() {
        for (exited, kill_failed, expected) in [
            (false, false, (1, 1)),
            (true, false, (0, 0)),
            (false, true, (1, 0)),
        ] {
            let state = Arc::new(Mutex::new(ChildState {
                exited,
                kill_failed,
                ..Default::default()
            }));
            drop(PortablePtySession {
                master: Mutex::new(None),
                child: Mutex::new(Box::new(Child(Arc::clone(&state)))),
                writer: Some(Box::new(Writer(Arc::clone(&state)))),
                reader: None,
                io_cancellation: None,
                startup_observer: None,
                lifecycle: Mutex::new(PtyLifecycle::Running),
            });
            let state = state.lock().unwrap();
            assert_eq!((state.kills, state.waits), expected);
        }
    }

    #[test]
    fn explicit_termination_kills_before_writer_drop_and_retries_on_drop_after_failure() {
        for kill_failed in [false, true] {
            let state = Arc::new(Mutex::new(ChildState {
                kill_failed,
                ..Default::default()
            }));
            let mut session = PortablePtySession {
                master: Mutex::new(None),
                child: Mutex::new(Box::new(Child(Arc::clone(&state)))),
                writer: Some(Box::new(Writer(Arc::clone(&state)))),
                reader: None,
                io_cancellation: None,
                startup_observer: None,
                lifecycle: Mutex::new(PtyLifecycle::Running),
            };
            assert_eq!(
                session.terminate(),
                if kill_failed {
                    Err(PtyError::TerminateFailed)
                } else {
                    Ok(())
                }
            );
            assert_eq!(session.writer.is_some(), kill_failed);
            drop(session);
            let state = state.lock().unwrap();
            assert_eq!(
                (state.kills, state.waits),
                if kill_failed { (2, 0) } else { (1, 0) }
            );
        }
    }
}

/// Maximum queued commands. Eight commands bounds controller memory while allowing
/// short write/resize bursts; a full queue rejects the newest command explicitly.
pub const PTY_COMMAND_CAPACITY: usize = 8;
/// Maximum queued events. At most eight 1 KiB raw chunks (plus terminal events)
/// await the consumer; a full queue blocks the producer instead of dropping data.
pub const PTY_EVENT_CAPACITY: usize = 8;
/// Largest raw output payload placed in one event. Reads remain arbitrary chunks.
pub const PTY_READ_CHUNK_SIZE: usize = 1024;
const LIFECYCLE_POLL_INTERVAL: Duration = Duration::from_millis(20);
const SSH_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Owned operations accepted by a PTY worker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PtyCommand {
    Write(Vec<u8>),
    WriteWhenChildForeground(Vec<u8>),
    /// Short keyboard input stays inline through the bounded queue.
    WriteInline {
        bytes: [u8; 64],
        len: u8,
    },
    Resize(PtySize),
    Terminate,
}

/// Bounded worker event stream. Output remains raw and exit remains distinct from EOF.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PtyWorkerEvent {
    Output(PtyOutput),
    Error(PtyWorkerError),
    /// The foreground SSH destination changed. `None` means SSH left the foreground.
    SshTargetChanged(Option<String>),
}

/// Project-owned worker failures; channel and backend implementation errors stay hidden.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PtyWorkerError {
    CommandQueueFull,
    WorkerUnavailable,
    Pty(PtyError),
    JoinFailed,
}
impl fmt::Display for PtyWorkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CommandQueueFull => f.write_str("PTY worker command queue is full"),
            Self::WorkerUnavailable => f.write_str("PTY worker is unavailable"),
            Self::Pty(error) => write!(f, "PTY worker operation failed: {error}"),
            Self::JoinFailed => f.write_str("PTY worker thread panicked"),
        }
    }
}
impl Error for PtyWorkerError {}

/// Project-owned bounded worker handle. The controller owns this sender, receiver,
/// and join handle; the worker owns the live session and its exclusive reader.
pub struct PtyWorker {
    throughput: Option<Arc<throughput::Metrics>>,
    commands: Option<SyncSender<PtyCommand>>,
    events: Option<Receiver<PtyWorkerEvent>>,
    join: Option<JoinHandle<()>>,
    io_cancellation: Option<Box<dyn PtyIoCancellation>>,
    shutdown_requested: Arc<AtomicBool>,
    ssh_monitoring: Arc<AtomicBool>,
}

struct SessionEvents {
    notifier: Arc<dyn Fn() + Send + Sync>,
    ssh_monitoring: Arc<AtomicBool>,
}

impl PtyWorker {
    pub fn throughput_stats(&self) -> Option<PtyThroughputStats> {
        self.throughput.as_ref().map(|stats| stats.snapshot())
    }
    /// Starts one session thread and one blocking-reader thread.
    pub fn start<S>(session: S) -> Result<Self, PtyWorkerError>
    where
        S: PtySession + Send + 'static,
    {
        Self::start_with_notifier(session, || {})
    }

    /// Starts one session thread and one blocking-reader thread, notifying the
    /// controller after each event is successfully queued.
    ///
    /// The notifier is intentionally transport-agnostic so the PTY crate does
    /// not acquire a dependency on any particular application event loop.
    pub fn start_with_notifier<S, N>(mut session: S, notifier: N) -> Result<Self, PtyWorkerError>
    where
        S: PtySession + Send + 'static,
        N: Fn() + Send + Sync + 'static,
    {
        let reader = match session.take_output_reader() {
            Ok(reader) => reader,
            Err(error) => {
                // Startup consumes the session even when no worker can own it.
                let _ = session.terminate();
                return Err(PtyWorkerError::Pty(error));
            }
        };
        let io_cancellation = session.take_io_cancellation();
        let throughput = std::env::var_os("TERMINAL_THROUGHPUT_DIAGNOSTICS")
            .is_some_and(|v| v == "1")
            .then(|| Arc::new(throughput::Metrics::default()));
        let reader_throughput = throughput.clone();
        let (command_sender, command_receiver) = mpsc::sync_channel(PTY_COMMAND_CAPACITY);
        let (event_sender, event_receiver) = mpsc::sync_channel(PTY_EVENT_CAPACITY);
        let (reader_done_sender, reader_done_receiver) = mpsc::sync_channel(1);
        let receiver_disconnected = Arc::new(AtomicBool::new(false));
        let reader_failed = Arc::new(AtomicBool::new(false));
        let ssh_monitoring = Arc::new(AtomicBool::new(false));
        let notifier: Arc<dyn Fn() + Send + Sync> = Arc::new(notifier);
        let reader_events = event_sender.clone();
        let reader_disconnected = Arc::clone(&receiver_disconnected);
        let shutdown_requested = Arc::clone(&receiver_disconnected);
        let reader_failed_flag = Arc::clone(&reader_failed);
        let reader_notifier = Arc::clone(&notifier);
        let session_ssh_monitoring = Arc::clone(&ssh_monitoring);

        let join = thread::spawn(move || {
            let reader_join = thread::spawn(move || {
                run_reader(
                    reader_throughput,
                    reader,
                    reader_events,
                    reader_done_sender,
                    reader_disconnected,
                    reader_failed_flag,
                    reader_notifier,
                );
            });
            run_session(
                &mut session,
                command_receiver,
                event_sender,
                reader_done_receiver,
                receiver_disconnected,
                reader_failed,
                SessionEvents {
                    notifier,
                    ssh_monitoring: session_ssh_monitoring,
                },
            );
            let _ = reader_join.join();
        });

        Ok(Self {
            throughput,
            commands: Some(command_sender),
            events: Some(event_receiver),
            join: Some(join),
            io_cancellation,
            shutdown_requested,
            ssh_monitoring,
        })
    }

    /// Enables low-rate Linux foreground SSH destination monitoring.
    pub fn set_ssh_monitoring(&self, enabled: bool) {
        self.ssh_monitoring.store(enabled, Ordering::Release);
    }

    pub fn write(&self, bytes: Vec<u8>) -> Result<(), PtyWorkerError> {
        self.send(PtyCommand::Write(bytes))
    }

    /// Checks foreground ownership on the worker in queue order before writing.
    /// Rejected writes are reported through the worker's error events.
    pub fn write_when_child_foreground(&self, bytes: Vec<u8>) -> Result<(), PtyWorkerError> {
        self.send(PtyCommand::WriteWhenChildForeground(bytes))
    }

    /// Queue input without a heap allocation for ordinary keyboard events.
    pub fn write_input(&self, input: &[u8]) -> Result<(), PtyWorkerError> {
        if input.len() > 64 {
            return self.write(input.to_vec());
        }
        let mut bytes = [0; 64];
        bytes[..input.len()].copy_from_slice(input);
        self.send(PtyCommand::WriteInline {
            bytes,
            len: input.len() as u8,
        })
    }

    pub fn resize(&self, size: PtySize) -> Result<(), PtyWorkerError> {
        self.send(PtyCommand::Resize(size))
    }

    pub fn terminate(&self) -> Result<(), PtyWorkerError> {
        self.send(PtyCommand::Terminate)
    }

    pub fn send(&self, command: PtyCommand) -> Result<(), PtyWorkerError> {
        let Some(sender) = &self.commands else {
            return Err(PtyWorkerError::WorkerUnavailable);
        };
        match sender.try_send(command) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(PtyWorkerError::CommandQueueFull),
            Err(TrySendError::Disconnected(_)) => Err(PtyWorkerError::WorkerUnavailable),
        }
    }

    /// Returns `None` for either a bounded timeout or a closed event stream.
    pub fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<Option<PtyWorkerEvent>, PtyWorkerError> {
        let Some(events) = &self.events else {
            return Err(PtyWorkerError::WorkerUnavailable);
        };
        match events.recv_timeout(timeout) {
            Ok(event) => {
                if let (Some(stats), PtyWorkerEvent::Output(PtyOutput::Bytes(bytes))) =
                    (&self.throughput, &event)
                {
                    stats.received(bytes.len());
                }
                Ok(Some(event))
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => Ok(None),
        }
    }

    /// Joins after natural exit or an earlier explicit termination request.
    pub fn join(&mut self) -> Result<(), PtyWorkerError> {
        let Some(join) = self.join.take() else {
            return Ok(());
        };
        join.join().map_err(|_| PtyWorkerError::JoinFailed)
    }

    /// Discards unread events, requests termination, and joins both worker threads.
    pub fn shutdown_and_join(&mut self) -> Result<(), PtyWorkerError> {
        self.events.take();
        self.shutdown_requested.store(true, Ordering::Release);
        let cancellation = self
            .io_cancellation
            .as_ref()
            .map_or(Ok(()), |cancellation| cancellation.cancel())
            .map_err(PtyWorkerError::Pty);
        if let Some(sender) = &self.commands {
            let _ = sender.send(PtyCommand::Terminate);
        }
        // Keep the sender alive while joining: a disconnected receiver returns
        // immediately and would spin while child exit or the reader is pending.
        let result = self.join();
        self.commands.take();
        if let Some(stats) = &self.throughput {
            stats.clear_pending();
        }
        result.and(cancellation)
    }
}

impl Drop for PtyWorker {
    fn drop(&mut self) {
        let _ = self.shutdown_and_join();
    }
}

fn run_reader(
    throughput: Option<Arc<throughput::Metrics>>,
    mut reader: Box<dyn PtyOutputReader + Send>,
    events: SyncSender<PtyWorkerEvent>,
    done: SyncSender<()>,
    receiver_disconnected: Arc<AtomicBool>,
    reader_failed: Arc<AtomicBool>,
    notifier: Arc<dyn Fn() + Send + Sync>,
) {
    let mut bytes = [0_u8; PTY_READ_CHUNK_SIZE];
    loop {
        match reader.read(&mut bytes) {
            Ok(0) => {
                if !send_event(
                    &events,
                    PtyWorkerEvent::Output(PtyOutput::Eof),
                    &receiver_disconnected,
                    &notifier,
                ) {
                    break;
                }
                break;
            }
            Ok(read) => {
                if let Some(stats) = &throughput {
                    stats.read(read);
                }
                let event = PtyOutput::bytes(bytes[..read].to_vec()).expect("nonzero PTY read");
                if !send_event(
                    &events,
                    PtyWorkerEvent::Output(event),
                    &receiver_disconnected,
                    &notifier,
                ) {
                    if let Some(stats) = &throughput {
                        stats.received(read);
                    }
                    break;
                }
            }
            Err(error) => {
                reader_failed.store(true, Ordering::Release);
                let _ = send_event(
                    &events,
                    PtyWorkerEvent::Error(PtyWorkerError::Pty(error)),
                    &receiver_disconnected,
                    &notifier,
                );
                break;
            }
        }
    }
    let _ = done.send(());
}

fn run_session<S>(
    session: &mut S,
    commands: Receiver<PtyCommand>,
    events: SyncSender<PtyWorkerEvent>,
    reader_done: Receiver<()>,
    receiver_disconnected: Arc<AtomicBool>,
    reader_failed: Arc<AtomicBool>,
    session_events: SessionEvents,
) where
    S: PtySession,
{
    let notifier = &session_events.notifier;
    let mut command_channel_closed = false;
    let mut termination_requested = false;
    let mut exited_emitted = false;
    let mut reader_finished = false;
    let mut ssh_target = None;
    let mut ssh_next_check = None;

    loop {
        if receiver_disconnected.load(Ordering::Acquire)
            || reader_failed.load(Ordering::Acquire)
            || command_channel_closed
        {
            request_termination(
                session,
                &events,
                &receiver_disconnected,
                &mut termination_requested,
                notifier,
            );
        }

        match commands.recv_timeout(LIFECYCLE_POLL_INTERVAL) {
            Ok(command) => handle_command(
                session,
                command,
                &events,
                &receiver_disconnected,
                &mut termination_requested,
                notifier,
            ),
            Err(RecvTimeoutError::Disconnected) => command_channel_closed = true,
            Err(RecvTimeoutError::Timeout) => {}
        }

        let monitoring = session_events.ssh_monitoring.load(Ordering::Acquire);
        let new_ssh_target = if monitoring {
            let now = Instant::now();
            if ssh_next_check.is_none_or(|deadline| now >= deadline) {
                ssh_next_check = Some(now + SSH_POLL_INTERVAL);
                Some(session.foreground_ssh_target())
            } else {
                None
            }
        } else {
            ssh_next_check = None;
            Some(None)
        };
        if let Some(target) = new_ssh_target
            && target != ssh_target
        {
            ssh_target.clone_from(&target);
            let _ = send_event(
                &events,
                PtyWorkerEvent::SshTargetChanged(target),
                &receiver_disconnected,
                notifier,
            );
        }

        match reader_done.try_recv() {
            Ok(()) | Err(TryRecvError::Disconnected) => reader_finished = true,
            Err(TryRecvError::Empty) => {}
        }

        if let PtyLifecycle::Exited(status) = session.lifecycle() {
            if !exited_emitted {
                if !send_event(
                    &events,
                    PtyWorkerEvent::Output(PtyOutput::Exited(status)),
                    &receiver_disconnected,
                    notifier,
                ) {
                    request_termination(
                        session,
                        &events,
                        &receiver_disconnected,
                        &mut termination_requested,
                        notifier,
                    );
                }
                exited_emitted = true;
            }
            if reader_finished {
                break;
            }
        }
    }
}

fn handle_command<S>(
    session: &mut S,
    command: PtyCommand,
    events: &SyncSender<PtyWorkerEvent>,
    receiver_disconnected: &AtomicBool,
    termination_requested: &mut bool,
    notifier: &Arc<dyn Fn() + Send + Sync>,
) where
    S: PtySession,
{
    let result = if *termination_requested {
        Err(PtyError::NotRunning)
    } else {
        match command {
            PtyCommand::Write(bytes) => {
                let result = session.write(&bytes);
                if result.is_ok() && std::env::var_os("TERMINAL_RENDERER_DIAGNOSTICS").is_some() {
                    eprintln!("terminal-pty event=write-submitted bytes={bytes:?}");
                }
                result
            }
            PtyCommand::WriteWhenChildForeground(bytes) => {
                session.write_when_child_foreground(&bytes)
            }
            PtyCommand::WriteInline { bytes, len } => {
                let bytes = &bytes[..usize::from(len).min(bytes.len())];
                let result = session.write(bytes);
                if result.is_ok() && std::env::var_os("TERMINAL_RENDERER_DIAGNOSTICS").is_some() {
                    eprintln!("terminal-pty event=write-submitted bytes={bytes:?}");
                }
                result
            }
            PtyCommand::Resize(size) => session.resize(size),
            PtyCommand::Terminate => {
                *termination_requested = true;
                session.terminate()
            }
        }
    };
    if let Err(error) = result {
        let _ = send_event(
            events,
            PtyWorkerEvent::Error(PtyWorkerError::Pty(error)),
            receiver_disconnected,
            notifier,
        );
    }
}

fn request_termination<S>(
    session: &mut S,
    events: &SyncSender<PtyWorkerEvent>,
    receiver_disconnected: &AtomicBool,
    termination_requested: &mut bool,
    notifier: &Arc<dyn Fn() + Send + Sync>,
) where
    S: PtySession,
{
    if *termination_requested {
        return;
    }
    *termination_requested = true;
    if let Err(error) = session.terminate() {
        let _ = send_event(
            events,
            PtyWorkerEvent::Error(PtyWorkerError::Pty(error)),
            receiver_disconnected,
            notifier,
        );
    }
}

fn send_event(
    events: &SyncSender<PtyWorkerEvent>,
    event: PtyWorkerEvent,
    receiver_disconnected: &AtomicBool,
    notifier: &Arc<dyn Fn() + Send + Sync>,
) -> bool {
    if events.send(event).is_ok() {
        notifier();
        true
    } else {
        receiver_disconnected.store(true, Ordering::Release);
        false
    }
}
