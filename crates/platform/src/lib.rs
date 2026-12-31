//! Narrow platform services used by the terminal application.

use raw_window_handle::HasWindowHandle;
use std::io;

/// Returns the resident memory used by the current process, in bytes.
/// Returns `None` when the operating system cannot provide the measurement.
pub fn resident_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
        let kibibytes = line.split_whitespace().nth(1)?.parse::<u64>().ok()?;
        kibibytes.checked_mul(1024)
    }
    #[cfg(target_os = "macos")]
    {
        let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
        let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
        // SAFETY: the buffer matches PROC_PIDTASKINFO and is writable for size bytes.
        let written = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDTASKINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        // SAFETY: only access a complete task record returned by proc_pidinfo.
        (written == size).then(|| unsafe { info.assume_init() }.pti_resident_size)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        // SAFETY: counters has the size declared in cb and is writable.
        let ok = unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut counters,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
        };
        (ok != 0).then_some(counters.WorkingSetSize as u64)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    None
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn resident_memory_in_bytes() {
    if std::path::Path::new("/proc/self/status").is_file() {
        assert!(resident_memory_bytes().is_some_and(|bytes| bytes >= 1024));
    }
}

/// Exact names supplied by the local OS, without DNS lookup or trusting the
/// shell's HOSTNAME/COMPUTERNAME environment. Failure rejects named authorities.
pub fn local_hostnames() -> Vec<String> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let mut bytes = [0u8; 256];
        // SAFETY: the writable buffer is valid for the supplied length.
        if unsafe { libc::gethostname(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
            return Vec::new();
        }
        let Some(end) = bytes.iter().position(|byte| *byte == 0) else {
            return Vec::new();
        };
        String::from_utf8(bytes[..end].to_vec())
            .ok()
            .filter(|name| !name.is_empty())
            .into_iter()
            .collect()
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{
            ComputerNameDnsFullyQualified, ComputerNameDnsHostname, ComputerNameNetBIOS,
            GetComputerNameExW,
        };
        [
            ComputerNameDnsFullyQualified,
            ComputerNameDnsHostname,
            ComputerNameNetBIOS,
        ]
        .into_iter()
        .filter_map(|format| {
            let mut buffer = [0u16; 256];
            let mut length = buffer.len() as u32;
            // SAFETY: buffer and length point to valid writable storage.
            let ok = unsafe { GetComputerNameExW(format, buffer.as_mut_ptr(), &mut length) };
            (ok != 0)
                .then(|| String::from_utf16(&buffer[..length as usize]).ok())
                .flatten()
        })
        .filter(|name| !name.is_empty())
        .collect()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    Vec::new()
}

pub fn write_clipboard(text: &str, owner: Option<&impl HasWindowHandle>) -> io::Result<()> {
    #[cfg(windows)]
    {
        let owner = owner.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "clipboard window unavailable")
        })?;
        windows::write(text, owner)
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let _ = owner;
        unix_clipboard::with_clipboard(|clipboard| clipboard.set_text(text))
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (text, owner);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "clipboard unavailable",
        ))
    }
}

pub fn read_clipboard(max_utf16_bytes: usize) -> io::Result<String> {
    #[cfg(windows)]
    {
        windows::read(max_utf16_bytes)
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let text = unix_clipboard::with_clipboard(|clipboard| clipboard.get_text())?;
        validate_clipboard_text(&text, max_utf16_bytes)?;
        Ok(text)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = max_utf16_bytes;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "clipboard unavailable",
        ))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn validate_clipboard_text(text: &str, max_utf16_bytes: usize) -> io::Result<()> {
    // Match the Windows limit, including the terminating UTF-16 NUL.
    if text.encode_utf16().count().saturating_add(1) > max_utf16_bytes / 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "clipboard text exceeds limit",
        ));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix_clipboard {
    use std::{io, sync::Mutex};

    // X11 and Wayland need the owner alive to serve selection requests.
    // Keep the backend across copy, OSC 52, and paste operations. Failed
    // initialization is retried next time (e.g. after a display reconnect).
    static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

    pub(super) fn with_clipboard<T>(
        operation: impl FnOnce(&mut arboard::Clipboard) -> Result<T, arboard::Error>,
    ) -> io::Result<T> {
        let mut clipboard = CLIPBOARD
            .lock()
            .map_err(|_| io::Error::other("clipboard lock poisoned"))?;
        if clipboard.is_none() {
            *clipboard = Some(arboard::Clipboard::new().map_err(io::Error::other)?);
        }
        operation(clipboard.as_mut().expect("clipboard initialized")).map_err(io::Error::other)
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod clipboard_tests {
    use super::*;

    #[test]
    fn clipboard_limit_counts_utf16_units_and_terminator() {
        assert!(validate_clipboard_text("", 2).is_ok());
        assert!(validate_clipboard_text("", 1).is_err());
        assert!(validate_clipboard_text("abc", 8).is_ok());
        assert!(validate_clipboard_text("abc", 7).is_err());
        assert!(validate_clipboard_text("é", 4).is_ok());
        assert!(validate_clipboard_text("🦀", 6).is_ok());
        assert!(validate_clipboard_text("🦀", 5).is_err());
    }

    #[test]
    #[ignore = "requires a native desktop clipboard; temporarily replaces its text"]
    fn native_clipboard_ownership_and_external_round_trip() {
        let original = read_clipboard(2 * 1024 * 1024).ok();
        let mut external = arboard::Clipboard::new().unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Serving is still possible after the platform write call returns.
            unix_clipboard::with_clipboard(|clipboard| clipboard.set_text("owned é 🦀\nline 2"))
                .unwrap();
            assert_eq!(external.get_text().unwrap(), "owned é 🦀\nline 2");
            external.set_text("external é 🦀\nline 2").unwrap();
            assert_eq!(read_clipboard(1024).unwrap(), "external é 🦀\nline 2");
            assert_eq!(
                read_clipboard(2).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }));
        if let Some(original) = original {
            unix_clipboard::with_clipboard(|clipboard| clipboard.set_text(original)).unwrap();
        }
        result.unwrap();
    }
}

/// Opens an already policy-approved URL through the host's URL handler.
pub fn open_url(uri: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let verb: Vec<u16> = std::ffi::OsStr::new("open")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let target: Vec<u16> = std::ffi::OsStr::new(uri)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        };
        if result as isize <= 32 {
            Err(io::Error::other(format!(
                "URL handler returned code {}",
                result as isize
            )))
        } else {
            Ok(())
        }
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "macos")]
        let program = "open";
        #[cfg(not(target_os = "macos"))]
        let program = "xdg-open";
        spawn_and_reap(program, uri)
    }
}

#[cfg(not(windows))]
fn spawn_and_reap(program: &str, arg: &str) -> io::Result<()> {
    let mut child = std::process::Command::new(program).arg(arg).spawn()?;
    let _ = std::thread::Builder::new()
        .name("url-opener-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

#[cfg(all(test, not(windows)))]
mod open_url_tests {
    use super::*;

    #[test]
    fn spawn_and_reap_launches_and_reports_missing_program() {
        assert!(spawn_and_reap("true", "").is_ok());
        assert!(
            spawn_and_reap("__nonexistent_url_opener_binary__", "https://example.com").is_err()
        );
    }
}

#[cfg(windows)]
mod windows {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::{io, ptr};
    use windows_sys::Win32::{
        Foundation::GlobalFree,
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        },
    };

    const CF_UNICODETEXT: u32 = 13;

    struct OpenGuard;
    impl OpenGuard {
        fn new(owner: *mut std::ffi::c_void) -> io::Result<Self> {
            if unsafe { OpenClipboard(owner) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self)
            }
        }
    }
    impl Drop for OpenGuard {
        fn drop(&mut self) {
            unsafe {
                CloseClipboard();
            }
        }
    }

    pub(super) fn write(text: &str, owner: &impl HasWindowHandle) -> io::Result<()> {
        let handle = owner
            .window_handle()
            .map_err(|error| io::Error::other(error.to_string()))?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows clipboard requires a Win32 window",
            ));
        };
        let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let bytes = wide.len().checked_mul(2).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "clipboard text too large")
        })?;
        let _open = OpenGuard::new(handle.hwnd.get() as *mut std::ffi::c_void)?;
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let data = unsafe { GlobalLock(handle) };
        if data.is_null() {
            unsafe {
                GlobalFree(handle);
            }
            return Err(io::Error::last_os_error());
        }
        unsafe {
            ptr::copy_nonoverlapping(wide.as_ptr(), data.cast::<u16>(), wide.len());
            GlobalUnlock(handle);
        }
        if unsafe { EmptyClipboard() } == 0 {
            unsafe {
                GlobalFree(handle);
            }
            return Err(io::Error::last_os_error());
        }
        if unsafe { SetClipboardData(CF_UNICODETEXT, handle) }.is_null() {
            unsafe {
                GlobalFree(handle);
            }
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn read(max_bytes: usize) -> io::Result<String> {
        let _open = OpenGuard::new(ptr::null_mut())?;
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
        if handle.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Unicode clipboard text unavailable",
            ));
        }
        let bytes = unsafe { GlobalSize(handle) };
        if bytes > max_bytes || bytes % 2 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "clipboard text exceeds limit",
            ));
        }
        let data = unsafe { GlobalLock(handle) };
        if data.is_null() {
            return Err(io::Error::last_os_error());
        }
        let units = unsafe { std::slice::from_raw_parts(data.cast::<u16>(), bytes / 2) };
        let end = units
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(units.len());
        let text = String::from_utf16(&units[..end])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid clipboard text"));
        unsafe {
            GlobalUnlock(handle);
        }
        text
    }
}
