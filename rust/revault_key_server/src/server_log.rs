use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

const LOG_ENV: &str = "REVAULT_KEY_SERVER_LOG";

/// The installed unit sends both output streams to the same journal.
pub fn uses_service_journal() -> bool {
    env::var("REVAULT_KEY_SERVER_JOURNAL").as_deref() == Ok("1")
}

/// Returns the server log path.
pub fn server_log_path() -> PathBuf {
    if let Ok(path) = env::var(LOG_ENV) {
        return PathBuf::from(path);
    }
    fallback_log_path()
}

/// Returns the server log destination.
pub fn server_log_destination() -> String {
    if uses_service_journal() {
        return "systemd journal".to_string();
    }
    if let Ok(path) = env::var(LOG_ENV) {
        return PathBuf::from(path).display().to_string();
    }
    platform_log_destination().to_string()
}

pub(crate) fn log_server_error(message: impl AsRef<str>) {
    if uses_service_journal() {
        let _ = writeln!(std::io::stderr().lock(), "<3>ERROR {}", message.as_ref());
    } else {
        log_server_event(format!("ERROR {}", message.as_ref()));
    }
}

/// Returns the log server event.
pub fn log_server_event(message: impl AsRef<str>) {
    let message = message.as_ref();
    if uses_service_journal() {
        let _ = writeln!(std::io::stdout().lock(), "{message}");
        return;
    }
    if let Ok(path) = env::var(LOG_ENV) {
        write_file_log(PathBuf::from(path), message);
        return;
    }
    if write_platform_log(message).is_ok() {
        return;
    }
    write_file_log(fallback_log_path(), message);
}

/// Use the server's local clock and include the offset across DST changes.
pub fn log_timestamp() -> String {
    chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S %:z")
        .to_string()
}

fn write_file_log(path: PathBuf, message: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    let level = if message.starts_with("ERROR ") {
        ""
    } else {
        "INFO "
    };
    let _ = writeln!(file, "{} {level}{message}", log_timestamp());
}

fn fallback_log_path() -> PathBuf {
    platform_log_dir().join("server.log")
}

#[cfg(windows)]
fn platform_log_destination() -> &'static str {
    "Windows Event Log source reVault Key Server"
}

#[cfg(target_os = "macos")]
fn platform_log_destination() -> &'static str {
    "macOS system log source revault_key_server"
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_log_destination() -> &'static str {
    "system log source revault_key_server"
}

#[cfg(not(any(unix, windows)))]
fn platform_log_destination() -> &'static str {
    "server.log"
}

#[cfg(unix)]
fn write_platform_log(message: &str) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::sync::Once;

    static INIT: Once = Once::new();
    static IDENT: &[u8] = b"revault_key_server\0";
    static FORMAT: &[u8] = b"%s\0";

    let message = CString::new(message.replace('\0', "\\0")).map_err(std::io::Error::other)?;
    INIT.call_once(|| {
        // SAFETY: `IDENT` is a static null-terminated C string retained for the
        // process lifetime, as required by `openlog`.
        unsafe {
            libc::openlog(
                IDENT.as_ptr().cast(),
                libc::LOG_PID | libc::LOG_NDELAY,
                libc::LOG_USER,
            );
        }
    });
    // SAFETY: `FORMAT` and `message` are valid null-terminated C strings. The
    // format string is constant and only contains one `%s` argument.
    unsafe {
        libc::syslog(libc::LOG_INFO, FORMAT.as_ptr().cast(), message.as_ptr());
    }
    Ok(())
}

#[cfg(windows)]
fn write_platform_log(message: &str) -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::EventLog::{
        DeregisterEventSource, RegisterEventSourceW, ReportEventW, EVENTLOG_INFORMATION_TYPE,
    };

    let source = to_wide("reVault Key Server");
    // SAFETY: `source` is a null-terminated UTF-16 string and the local
    // computer argument is intentionally null.
    let handle = unsafe { RegisterEventSourceW(null(), source.as_ptr()) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let message = to_wide(message);
    let strings = [message.as_ptr()];
    // SAFETY: `handle` is valid on success from `RegisterEventSourceW`;
    // `strings` points to one null-terminated UTF-16 message for the duration
    // of the call, and no raw data or SID is supplied.
    let reported = unsafe {
        ReportEventW(
            handle,
            EVENTLOG_INFORMATION_TYPE,
            0,
            0,
            null_mut(),
            1,
            0,
            strings.as_ptr(),
            null::<c_void>(),
        )
    };
    // SAFETY: The event source handle is closed exactly once after the report
    // attempt.
    unsafe {
        DeregisterEventSource(handle);
    }
    if reported == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(any(unix, windows)))]
fn write_platform_log(_message: &str) -> std::io::Result<()> {
    Err(std::io::Error::other("platform logging is unsupported"))
}

#[cfg(windows)]
fn platform_log_dir() -> PathBuf {
    env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|_| env::var("APPDATA").map(PathBuf::from))
        .unwrap_or_else(|_| env::temp_dir())
        .join("reVault")
        .join("Logs")
        .join("KeyServer")
}

#[cfg(target_os = "macos")]
fn platform_log_dir() -> PathBuf {
    home_dir()
        .unwrap_or_else(env::temp_dir)
        .join("Library")
        .join("Logs")
        .join("reVault")
        .join("KeyServer")
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_log_dir() -> PathBuf {
    env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            home_dir()
                .map(|home| home.join(".local").join("state"))
                .unwrap_or_else(env::temp_dir)
        })
        .join("lockbox")
        .join("key-server")
}

#[cfg(not(any(unix, windows)))]
fn platform_log_dir() -> PathBuf {
    env::temp_dir().join("lockbox").join("key-server")
}

#[cfg(unix)]
fn home_dir() -> Option<PathBuf> {
    env::var("HOME").ok().map(PathBuf::from)
}

#[cfg(windows)]
fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_override_writes_file_log() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server.log");
        env::set_var(LOG_ENV, &path);
        log_server_event("test message");
        env::remove_var(LOG_ENV);

        let log = fs::read_to_string(&path).unwrap();
        assert!(log.contains("test message"));
        assert!(log.starts_with("20"));
        let timestamp = log.split_once(" INFO test message").unwrap().0;
        let parsed = chrono::DateTime::parse_from_str(timestamp, "%Y-%m-%d %H:%M:%S %:z").unwrap();
        assert_eq!(
            parsed.offset(),
            parsed.with_timezone(&chrono::Local).offset()
        );
        assert!(!timestamp.contains('T'));
        assert!(!timestamp.contains('.'));
        assert!(!log.contains('Z'));
    }
}
