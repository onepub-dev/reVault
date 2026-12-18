use std::io::{self, IsTerminal, Write};
use zeroize::Zeroizing;

use super::{CLEAR, ENTER_SCREEN, LEAVE_SCREEN};

const IN: i32 = libc::STDIN_FILENO;
const OUT: i32 = libc::STDOUT_FILENO;

pub(super) struct Terminal(libc::termios);

impl Terminal {
    pub(super) fn open() -> io::Result<Self> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(io::Error::other(
                "variables edit requires interactive terminal input and output",
            ));
        }
        if std::env::var_os("TERM").is_some_and(|term| term == "dumb") {
            return Err(io::Error::other(
                "variables edit requires an ANSI-capable terminal",
            ));
        }
        let mut original = std::mem::MaybeUninit::uninit();
        // SAFETY: tcgetattr initializes the termios on success.
        if unsafe { libc::tcgetattr(IN, original.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: tcgetattr succeeded above and initialized original.
        let guard = Self(unsafe { original.assume_init() });
        let mut raw = guard.0;
        // SAFETY: raw is a valid copy of the terminal settings.
        unsafe { libc::cfmakeraw(&mut raw) };
        // SAFETY: raw is initialized and lives through tcsetattr. Flush unread input.
        if unsafe { libc::tcsetattr(IN, libc::TCSAFLUSH, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Out.write_all(ENTER_SCREEN)?;
        Ok(guard)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = Out.write_all(CLEAR);
        let _ = Out.write_all(LEAVE_SCREEN);
        // SAFETY: the saved settings came from tcgetattr on this terminal.
        unsafe { libc::tcsetattr(IN, libc::TCSAFLUSH, &self.0) };
    }
}

// Bypass stdout's line buffer for explicit secret reveal.
pub(super) struct Out;
impl Write for Out {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // SAFETY: bytes is valid for the length passed; write does not retain it.
        let n = unsafe { libc::write(OUT, bytes.as_ptr().cast(), bytes.len()) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn read_byte(timeout: Option<std::time::Duration>) -> io::Result<Option<u8>> {
    let mut slot = Zeroizing::new([0u8]);
    loop {
        if let Some(timeout) = timeout {
            let mut fd = libc::pollfd {
                fd: IN,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: fd is a valid one-element pollfd array.
            match unsafe {
                libc::poll(&mut fd, 1, timeout.as_millis().min(i32::MAX as u128) as i32)
            } {
                0 => return Ok(None),
                -1 => {
                    let error = io::Error::last_os_error();
                    if error.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(error);
                }
                _ => {}
            }
        }
        // SAFETY: slot is writable for one byte. No buffered input reader is used.
        match unsafe { libc::read(IN, slot.as_mut_ptr().cast(), 1) } {
            1 => return Ok(Some(slot[0])),
            0 => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "terminal disconnected",
                ))
            }
            _ => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }
}

pub(super) fn dimensions() -> (usize, usize) {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: ioctl fills a valid winsize for this terminal.
    let ok = unsafe { libc::ioctl(OUT, libc::TIOCGWINSZ, &mut size) } == 0;
    if ok && size.ws_col > 0 && size.ws_row > 0 {
        super::usable_dimensions(usize::from(size.ws_col), usize::from(size.ws_row))
    } else {
        (72, 16)
    }
}
