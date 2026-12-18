use std::{
    cell::RefCell,
    io::{self, Write},
    mem::{align_of, size_of},
    ptr::null,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::{
            FlushConsoleInputBuffer, GetConsoleMode, GetConsoleScreenBufferInfo, GetStdHandle,
            ReadConsoleInputW, SetConsoleMode, WriteConsoleW, CONSOLE_SCREEN_BUFFER_INFO,
            DISABLE_NEWLINE_AUTO_RETURN, ENABLE_EXTENDED_FLAGS, ENABLE_PROCESSED_OUTPUT,
            ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
            ENABLE_WRAP_AT_EOL_OUTPUT, INPUT_RECORD, KEY_EVENT, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE,
        },
        Threading::WaitForSingleObject,
    },
};
use zeroize::{Zeroize, Zeroizing};

use super::{CLEAR, ENTER_SCREEN, LEAVE_SCREEN};

fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn handle(which: u32) -> io::Result<HANDLE> {
    // SAFETY: uses a standard handle constant; the returned handle is borrowed.
    let handle = unsafe { GetStdHandle(which) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        Err(io::Error::other(
            "variables edit requires a Windows console",
        ))
    } else {
        Ok(handle)
    }
}

struct Mode(HANDLE, u32);

impl Mode {
    fn read(which: u32) -> io::Result<Self> {
        let handle = handle(which)?;
        let mut mode = 0;
        // SAFETY: mode is writable, and the API validates the console handle.
        checked(unsafe { GetConsoleMode(handle, &mut mode) })?;
        Ok(Self(handle, mode))
    }

    fn set(&self, mode: u32) -> io::Result<()> {
        // SAFETY: this handle was verified by GetConsoleMode.
        checked(unsafe { SetConsoleMode(self.0, mode) })
    }
}

impl Drop for Mode {
    fn drop(&mut self) {
        let _ = self.set(self.1);
    }
}

pub(super) struct Terminal {
    input: Mode,
    _output: Mode,
}

impl Terminal {
    pub(super) fn open() -> io::Result<Self> {
        let input = Mode::read(STD_INPUT_HANDLE)?;
        let output = Mode::read(STD_OUTPUT_HANDLE)?;
        // No line buffering, echo or processed Ctrl keys. VT input retains
        // arrows and bracketed paste as terminal sequences.
        input.set(ENABLE_EXTENDED_FLAGS | ENABLE_VIRTUAL_TERMINAL_INPUT)?;
        output.set(
            output.1
                | ENABLE_PROCESSED_OUTPUT
                | ENABLE_WRAP_AT_EOL_OUTPUT
                | ENABLE_VIRTUAL_TERMINAL_PROCESSING
                | DISABLE_NEWLINE_AUTO_RETURN,
        )?;
        // SAFETY: input is a verified console input handle.
        checked(unsafe { FlushConsoleInputBuffer(input.0) })?;
        let terminal = Self {
            input,
            _output: output,
        };
        Out.write_all(ENTER_SCREEN)?;
        Ok(terminal)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = Out.write_all(CLEAR);
        let _ = Out.write_all(LEAVE_SCREEN);
        // SAFETY: input remains a verified console handle until Mode is dropped.
        unsafe { FlushConsoleInputBuffer(self.input.0) };
        INPUT.with(|state| state.borrow_mut().zeroize());
    }
}

// Write directly to the console rather than Rust's buffered stdout. Windows
// accepts UTF-16 independently of the active code page.
pub(super) struct Out;

impl Write for Out {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
        let output = handle(STD_OUTPUT_HANDLE)?;
        let mut utf16 = Zeroizing::new([0u16; 128]);
        let (mut len, mut consumed) = (0, 0);
        for c in text.chars() {
            if len + c.len_utf16() > utf16.len() {
                break;
            }
            len += c.encode_utf16(&mut utf16[len..]).len();
            consumed += c.len_utf8();
        }
        let mut pos = 0;
        while pos < len {
            let mut written = 0;
            // SAFETY: the remaining input slice and written count are valid.
            checked(unsafe {
                WriteConsoleW(
                    output,
                    utf16[pos..].as_ptr(),
                    (len - pos) as u32,
                    &mut written,
                    null(),
                )
            })?;
            if written == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            pos += written as usize;
        }
        Ok(consumed)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default, Zeroize)]
struct Input {
    utf8: [u8; 4],
    len: usize,
    pos: usize,
    high_surrogate: u16,
    unit: u16,
    repeats: u16,
}

impl Input {
    fn next(&mut self) -> Option<u8> {
        loop {
            if self.pos < self.len {
                let b = self.utf8[self.pos];
                self.utf8[self.pos].zeroize();
                self.pos += 1;
                return Some(b);
            }
            if self.repeats == 0 {
                return None;
            }
            let unit = self.unit;
            self.repeats -= 1;
            if self.repeats == 0 {
                self.unit.zeroize();
            }
            let high = Zeroizing::new(std::mem::take(&mut self.high_surrogate));
            if (0xd800..=0xdbff).contains(&unit) {
                self.high_surrogate = unit;
                continue;
            }
            let scalar = if (0xdc00..=0xdfff).contains(&unit) {
                if *high == 0 {
                    continue;
                }
                0x10000 + ((u32::from(*high) - 0xd800) << 10) + (u32::from(unit) - 0xdc00)
            } else {
                u32::from(unit)
            };
            if let Some(c) = char::from_u32(scalar) {
                self.len = c.encode_utf8(&mut self.utf8).len();
                self.pos = 0;
            }
        }
    }
}

thread_local! {
    static INPUT: RefCell<Zeroizing<Input>> = RefCell::new(Zeroizing::new(Input::default()));
}

pub(super) fn read_byte(timeout: Option<Duration>) -> io::Result<Option<u8>> {
    INPUT.with(|state| {
        let mut state = state.borrow_mut();
        let input = handle(STD_INPUT_HANDLE)?;
        let end = timeout.map(|duration| Instant::now() + duration);
        loop {
            if let Some(b) = state.next() {
                return Ok(Some(b));
            }
            if let Some(end) = end {
                let remaining = end.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Ok(None);
                }
                // SAFETY: console input handles are signalled when records are available.
                match unsafe { WaitForSingleObject(input, remaining.as_millis().max(1) as u32) } {
                    WAIT_OBJECT_0 => {}
                    WAIT_TIMEOUT => return Ok(None),
                    _ => return Err(io::Error::last_os_error()),
                }
            }
            // Use an aligned, zeroising stack slot for a single native input
            // record. Do not retain a list of key events or a paste String.
            const { assert!(align_of::<u32>() >= align_of::<INPUT_RECORD>()) };
            let mut record = Zeroizing::new([0u32; size_of::<INPUT_RECORD>().div_ceil(4)]);
            let event = record.as_mut_ptr().cast::<INPUT_RECORD>();
            let mut read = 0;
            // SAFETY: event is aligned/writable for one INPUT_RECORD and read is writable.
            checked(unsafe { ReadConsoleInputW(input, event, 1, &mut read) })?;
            if read != 1 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            // SAFETY: the record is initialized, and EventType selects the union field.
            unsafe {
                if u32::from((*event).EventType) == KEY_EVENT
                    && (*event).Event.KeyEvent.bKeyDown != 0
                {
                    state.unit = (*event).Event.KeyEvent.uChar.UnicodeChar;
                    if state.unit != 0 {
                        state.repeats = (*event).Event.KeyEvent.wRepeatCount.max(1);
                    }
                }
            }
        }
    })
}

pub(super) fn dimensions() -> (usize, usize) {
    let mut size = CONSOLE_SCREEN_BUFFER_INFO::default();
    if let Ok(output) = handle(STD_OUTPUT_HANDLE) {
        // SAFETY: size is a valid writable buffer.
        if unsafe { GetConsoleScreenBufferInfo(output, &mut size) } != 0 {
            let r = size.srWindow;
            let (columns, rows) = (
                i32::from(r.Right) - i32::from(r.Left) + 1,
                i32::from(r.Bottom) - i32::from(r.Top) + 1,
            );
            if columns > 0 && rows > 0 {
                return super::usable_dimensions(columns as usize, rows as usize);
            }
        }
    }
    (72, 16)
}

#[cfg(test)]
mod tests {
    use super::Input;

    #[test]
    fn utf16_console_input_keeps_unicode_and_repeat_counts() {
        let mut i = Input {
            unit: b'a'.into(),
            repeats: 2,
            ..Input::default()
        };
        assert_eq!(i.next(), Some(b'a'));
        assert_eq!(i.next(), Some(b'a'));
        assert_eq!(i.next(), None);
        i.unit = 0xd83d;
        i.repeats = 1;
        assert_eq!(i.next(), None);
        i.unit = 0xde42;
        i.repeats = 1;
        for b in "🙂".bytes() {
            assert_eq!(i.next(), Some(b));
        }
        assert_eq!(i.next(), None);
        assert_eq!(i.utf8, [0; 4]);
    }
}
