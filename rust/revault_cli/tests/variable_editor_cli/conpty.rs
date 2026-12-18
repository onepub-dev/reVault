use std::{
    ffi::{OsStr, OsString},
    io::{self, PipeWriter, Read, Write},
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    process::Command,
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::{ClosePseudoConsole, CreatePseudoConsole, COORD, HPCON},
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
            InitializeProcThreadAttributeList, TerminateProcess, UpdateProcThreadAttribute,
            WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
            LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            STARTUPINFOEXW,
        },
    },
};

fn check(ok: i32) {
    assert_ne!(ok, 0, "{}", io::Error::last_os_error());
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

struct Console(HPCON);

impl Drop for Console {
    fn drop(&mut self) {
        unsafe { ClosePseudoConsole(self.0) };
    }
}

struct Attributes {
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    _allocation: Vec<usize>,
}

impl Attributes {
    fn for_console(console: &Console) -> Self {
        let mut len = 0;
        // First call queries the allocation size; failure is expected.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut len) };
        assert_ne!(len, 0);
        let mut allocation = vec![0usize; len.div_ceil(size_of::<usize>())];
        let list = allocation.as_mut_ptr().cast();
        unsafe { check(InitializeProcThreadAttributeList(list, 1, 0, &mut len)) };
        let guard = Self {
            list,
            _allocation: allocation,
        };
        unsafe {
            check(UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console.0 as _,
                size_of::<HPCON>(),
                null_mut(),
                null(),
            ));
        }
        guard
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.list) };
    }
}

// A CI runner may give the test process redirected standard handles. Open
// the console devices only in the attached test child so lbx itself retains
// the same redirected-I/O checks as a normal invocation.
#[test]
#[ignore = "invoked inside the test pseudoconsole"]
fn console_child() {
    let console = |device: &str| {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(device)
            .unwrap()
    };
    let status = Command::new(env!("CARGO_BIN_EXE_lbx"))
        .args([super::ARCHIVE, "variables", "edit"])
        .stdin(console("CONIN$"))
        .stdout(console("CONOUT$"))
        .stderr(console("CONOUT$"))
        .status()
        .unwrap();
    assert!(status.success(), "editor failed with {status}");
}

pub(super) struct Editor {
    process: OwnedHandle,
    input: PipeWriter,
    output: Receiver<Vec<u8>>,
    pending: Vec<u8>,
    _console: Console,
}

impl Editor {
    pub(super) fn start(command: &Command, dir: &Path) -> Self {
        let (input_reader, input) = io::pipe().unwrap();
        let (mut output_reader, output_writer) = io::pipe().unwrap();
        let mut handle = 0;
        let status = unsafe {
            CreatePseudoConsole(
                COORD { X: 120, Y: 30 },
                input_reader.as_raw_handle(),
                output_writer.as_raw_handle(),
                0,
                &mut handle,
            )
        };
        assert!(status >= 0, "CreatePseudoConsole failed: {status:#x}");
        let console = Console(handle);
        // ConPTY uses synchronous pipes. Drain output on a separate thread so
        // neither the child nor ClosePseudoConsole can block on terminal output.
        let (sender, output) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = output_reader.read(&mut buf) {
                let _ = sender.send(buf[..n].to_vec());
            }
        });
        let attributes = Attributes::for_console(&console);
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = attributes.list;
        let mut process = PROCESS_INFORMATION::default();
        let exe = wide(std::env::current_exe().unwrap().as_os_str());
        // All arguments here are fixed synthetic test values.
        let mut line = wide(OsStr::new(
            "variable_editor_cli --ignored --exact conpty::console_child --nocapture",
        ));
        let cwd = wide(dir.as_os_str());
        let mut env = Vec::new();
        let mut settings: Vec<_> = [
            "SystemRoot",
            "PATH",
            "TEMP",
            "TMP",
            "LOCALAPPDATA",
            "USERPROFILE",
            "APPDATA",
        ]
        .into_iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (name.into(), value)))
        .collect();
        settings.extend(
            command
                .get_envs()
                .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned()))),
        );
        settings.sort_by_cached_key(|(key, _): &(OsString, OsString)| {
            key.to_string_lossy().to_ascii_uppercase()
        });
        for (mut key, value) in settings {
            key.push("=");
            key.push(value);
            env.extend(wide(&key));
        }
        env.push(0);
        unsafe {
            check(CreateProcessW(
                exe.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env.as_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut process,
            ));
            drop(OwnedHandle::from_raw_handle(process.hThread));
        }
        drop(input_reader);
        drop(output_writer);
        Self {
            process: unsafe { OwnedHandle::from_raw_handle(process.hProcess) },
            input,
            output,
            pending: Vec::new(),
            _console: console,
        }
    }

    pub(super) fn send(&mut self, bytes: &[u8]) {
        self.input.write_all(bytes).unwrap();
    }

    // ConPTY requests Win32 input mode (CSI ? 9001 h). A terminal sends
    // pasted Unicode as UTF-16 key events in that mode, including both
    // halves of a supplementary character. Keep the bracketed paste
    // boundaries separate from the pasted data.
    pub(super) fn paste(&mut self, text: &str) {
        let mut bytes = b"\x1b[200~".to_vec();
        for unit in text.encode_utf16() {
            write!(bytes, "\x1b[0;0;{unit};1;0;1_\x1b[0;0;{unit};0;0;1_").unwrap();
        }
        bytes.extend_from_slice(b"\x1b[201~");
        self.send(&bytes);
    }

    pub(super) fn expect(&mut self, marker: &[u8]) -> Vec<u8> {
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(pos) = self.pending.windows(marker.len()).position(|v| v == marker) {
                return self.pending.drain(..pos + marker.len()).collect();
            }
            let next = self
                .output
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|err| {
                    panic!(
                        "console waiting for {}: {err}; output: {}",
                        String::from_utf8_lossy(marker),
                        String::from_utf8_lossy(&self.pending)
                    )
                });
            self.pending.extend(next);
        }
    }

    pub(super) fn finish(&self) {
        let mut code = 0;
        unsafe {
            assert_eq!(
                WaitForSingleObject(self.process.as_raw_handle(), 15_000),
                WAIT_OBJECT_0
            );
            check(GetExitCodeProcess(self.process.as_raw_handle(), &mut code));
        }
        assert_eq!(code, 0);
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            if WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_TIMEOUT {
                TerminateProcess(self.process.as_raw_handle(), 1);
                WaitForSingleObject(self.process.as_raw_handle(), 5_000);
            }
        }
    }
}
