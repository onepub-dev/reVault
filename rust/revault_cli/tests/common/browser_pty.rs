//! Opt-in test-only private PTY controller. No terminal output is logged.
//! Pairing codes are consumed in memory and wiped from the capture buffer.
#![allow(dead_code)]

use std::{
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

const MAX_OUTPUT: usize = 128 * 1024;
const PAIRING: &[u8] = b"Browser pairing code: ";

pub struct Group(pub Child);
impl Group {
    pub fn wait_bounded(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.0.try_wait().ok()? {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let group = -(self.0.id() as libc::pid_t);
            // SAFETY: caller starts each test child as the leader of its own
            // process group. Signal that private group, never the host group.
            unsafe { libc::kill(group, libc::SIGTERM) };
            if self.wait_bounded(Duration::from_secs(3)).is_none() {
                // SAFETY: same still-owned private group as above.
                unsafe { libc::kill(group, libc::SIGKILL) };
                let _ = self.0.wait();
            }
        }
    }
}

pub struct Pty {
    child: Group,
    master: File,
    output: Zeroizing<Vec<u8>>,
    pairing_cursor: usize,
}
impl Pty {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut master = -1;
        let mut slave = -1;
        // SAFETY: openpty initializes both provided descriptor addresses on
        // success. Optional name/termios/winsize pointers may be null.
        let result = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: these are newly allocated, distinct owned descriptors.
        let master = unsafe { File::from_raw_fd(master) };
        // SAFETY: same ownership guarantee from successful openpty().
        let slave = unsafe { File::from_raw_fd(slave) };
        for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
            // SAFETY: both descriptors are owned and live. In particular the
            // controller's master must not be inherited by the CLI/browser.
            if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
                return Err(io::Error::last_os_error());
            }
        }
        // Input on this test-only terminal must not be echoed into the output.
        let mut attrs = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: fd is a live PTY slave; attr storage is writable.
        if unsafe { libc::tcgetattr(slave.as_raw_fd(), attrs.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful tcgetattr initialized attrs.
        let mut attrs = unsafe { attrs.assume_init() };
        attrs.c_lflag &= !libc::ECHO;
        // SAFETY: fd and initialized termios are valid for this private PTY.
        if unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &attrs) } != 0 {
            return Err(io::Error::last_os_error());
        }
        command
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave))
            .process_group(0);
        let child = Group(command.spawn()?);
        Ok(Self {
            child,
            master,
            output: Zeroizing::new(Vec::with_capacity(MAX_OUTPUT)),
            pairing_cursor: 0,
        })
    }

    pub fn child(&mut self) -> &mut Child {
        &mut self.child.0
    }

    pub fn input_line(&mut self, line: &str) -> io::Result<()> {
        self.master.write_all(line.as_bytes())?;
        self.master.write_all(b"\n")?;
        self.master.flush()
    }

    fn read_more(&mut self, timeout: Duration) -> io::Result<bool> {
        let mut fd = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let milliseconds = timeout.as_millis().min(i32::MAX as u128) as i32;
        // SAFETY: fd points to one initialized pollfd until poll returns.
        let ready = unsafe { libc::poll(&mut fd, 1, milliseconds) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(error)
            };
        }
        if ready == 0 {
            return Ok(false);
        }
        let mut data = Zeroizing::new([0u8; 4096]);
        let size = match self.master.read(&mut *data) {
            Ok(size) => size,
            // Linux PTY master reads EIO after the last slave closes.
            Err(error) if error.raw_os_error() == Some(libc::EIO) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(false),
            Err(error) => return Err(error),
        };
        if self.output.len() + size > MAX_OUTPUT {
            return Err(io::Error::other(
                "private test terminal exceeded output budget",
            ));
        }
        self.output.extend_from_slice(&data[..size]);
        Ok(size > 0)
    }

    /// Consume the next complete pairing line without exposing its secret in
    /// logs or retaining it in the PTY capture; only a zeroizing copy leaves.
    pub fn take_pairing_code(&mut self, timeout: Duration) -> io::Result<Zeroizing<String>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(relative) = self.output[self.pairing_cursor..]
                .windows(PAIRING.len())
                .position(|bytes| bytes == PAIRING)
            {
                let start = self.pairing_cursor + relative + PAIRING.len();
                if let Some(length) = self.output[start..]
                    .iter()
                    .position(|b| *b == b'\n' || *b == b'\r')
                {
                    let end = start + length;
                    let bytes = &self.output[start..end];
                    if bytes.len() != 16
                        || !bytes
                            .iter()
                            .all(|b| b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(b))
                    {
                        self.output[start..end].zeroize();
                        return Err(io::Error::other("invalid private browser pairing format"));
                    }
                    // Validated ASCII before constructing this zeroizing copy.
                    let code = Zeroizing::new(
                        std::str::from_utf8(bytes)
                            .map_err(io::Error::other)?
                            .to_owned(),
                    );
                    self.output[start..end].zeroize();
                    self.pairing_cursor = end;
                    return Ok(code);
                }
            }
            if Instant::now() >= deadline || self.child.0.try_wait()?.is_some() {
                return Err(io::Error::other(
                    "private terminal pairing request did not arrive",
                ));
            }
            self.read_more(Duration::from_millis(50))?;
        }
    }

    pub fn wait_bounded(&mut self, timeout: Duration) -> io::Result<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.0.try_wait()? {
                // Collect remaining output without waiting for any descendants
                // that might still hold an inherited terminal descriptor.
                while self.read_more(Duration::ZERO)? {}
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("private CLI subprocess timed out"));
            }
            self.read_more(Duration::from_millis(50))?;
        }
    }

    /// Drain available terminal bytes without disclosing any of them. Tests
    /// may then assert known synthetic content or classify a static error.
    pub fn drain_pending(&mut self) -> io::Result<()> {
        while self.read_more(Duration::ZERO)? {}
        Ok(())
    }

    pub fn output_contains(&self, expected: &[u8]) -> bool {
        !expected.is_empty()
            && self
                .output
                .windows(expected.len())
                .any(|bytes| bytes == expected)
    }
}
