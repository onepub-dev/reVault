#![cfg(any(unix, windows))]

mod common;

use common::{CommandTestExt, TestTempDir};
#[cfg(unix)]
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    process::{Child, Stdio},
    time::{Duration, Instant},
};
use std::{path::Path, process::Command};

const ARCHIVE: &str = "editor.lbox";

fn cli(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_lbx"));
    c.current_dir(dir)
        .env("TERM", "xterm-256color")
        .env(
            "LOCKBOX_KEY",
            "synthetic confidential editor integration fixture",
        )
        .env("LOCKBOX_VAULT_DIR", dir.join("vault"))
        .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
        .env("LOCKBOX_AGENT_TERMINATE_ON_SUSPEND", "false")
        .env("LOCKBOX_AGENT_PREVENT_SLEEP", "false")
        .env(
            "LOCKBOX_SESSION_AGENT_DIR",
            common::agent_socket_dir(&dir.join("agent")),
        )
        .arg(ARCHIVE);
    c
}

fn success(output: std::process::Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[cfg(unix)]
struct Editor {
    child: Child,
    terminal: File,
    slave: File,
    original: libc::termios,
    remaining: Vec<u8>,
}

#[cfg(unix)]
impl Editor {
    fn start(dir: &Path) -> Self {
        let (mut master, mut slave) = (-1, -1);
        let mut size = libc::winsize {
            ws_col: 80,
            ws_row: 24,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty initializes descriptors using valid output pointers.
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &raw mut size,
                )
            },
            0
        );
        // SAFETY: both descriptors were just created and are uniquely owned here.
        let terminal = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        let original = Self::mode(&slave);
        let child = cli(dir)
            .args(["variables", "edit"])
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave.try_clone().unwrap()))
            .spawn()
            .unwrap();
        Self {
            child,
            terminal,
            slave,
            original,
            remaining: Vec::new(),
        }
    }

    fn mode(tty: &File) -> libc::termios {
        let mut mode = std::mem::MaybeUninit::uninit();
        // SAFETY: tcgetattr initializes mode on success.
        assert_eq!(
            unsafe { libc::tcgetattr(tty.as_raw_fd(), mode.as_mut_ptr()) },
            0
        );
        unsafe { mode.assume_init() }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.terminal.write_all(bytes).unwrap();
    }

    fn expect(&mut self, marker: &[u8]) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(pos) = self
                .remaining
                .windows(marker.len())
                .position(|v| v == marker)
            {
                return self.remaining.drain(..pos + marker.len()).collect();
            }
            assert!(
                Instant::now() < deadline,
                "editor failed to display marker {:?}",
                String::from_utf8_lossy(marker)
            );
            let mut p = libc::pollfd {
                fd: self.terminal.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: p owns a terminal descriptor and is a valid one-element pollfd array.
            if unsafe { libc::poll(&mut p, 1, 100) } > 0 {
                let mut bytes = [0u8; 4096];
                let n = self.terminal.read(&mut bytes).unwrap_or_else(|error| {
                    panic!(
                        "editor closed waiting for {:?}: {error}; terminal: {}",
                        String::from_utf8_lossy(marker),
                        String::from_utf8_lossy(&self.remaining)
                    )
                });
                assert_ne!(n, 0);
                self.remaining.extend_from_slice(&bytes[..n]);
            }
        }
    }

    fn finish(&mut self) {
        // macOS waits for pending output to drain on TCSAFLUSH. Read the
        // editor's final screen restoration before waiting for the child.
        self.expect(b"\x1b[?1049l");
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success());
                let restored = Self::mode(&self.slave);
                assert_eq!(restored.c_iflag, self.original.c_iflag);
                assert_eq!(restored.c_oflag, self.original.c_oflag);
                assert_eq!(restored.c_cflag, self.original.c_cflag);
                assert_eq!(restored.c_lflag, self.original.c_lflag);
                assert_eq!(restored.c_cc, self.original.c_cc);
                return;
            }
            assert!(Instant::now() < until, "editor did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
#[cfg(unix)]
impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[cfg(unix)]
fn editor_reveals_only_the_selected_secret_and_commits_multiline_values_together() {
    let dir = TestTempDir::new("variable-editor");
    let dir = dir.path();
    let agent = common::agent_socket_dir(&dir.join("agent"));
    let _agent = common::TestAgentGuard::new(&agent, Some(&dir.join("vault")));
    success(
        cli(dir)
            .args([
                "create",
                "--encryption",
                "chacha20-poly1305",
                "--signing",
                "none",
            ])
            .test_output()
            .unwrap(),
    );
    success(
        cli(dir)
            .args(["variables", "set", "--secret", "A_SECRET", "--stdin"])
            .test_output_with_input(b"fixture-old\nsecond line")
            .unwrap(),
    );
    success(
        cli(dir)
            .args(["variables", "set", "Z_REMOVE", "discard-me"])
            .test_output()
            .unwrap(),
    );

    let mut e = Editor::start(dir);
    let list = e.expect(b"/Z_REMOVE");
    assert!(list.windows(8).any(|b| b == b"********"));
    assert!(!list.windows(11).any(|b| b == b"fixture-old"));
    e.send(b"\r");
    e.expect(b"[SECRET VISIBLE]");
    e.expect(b"second line");
    e.send(b"\x15\x1b[200~fixture-new\r\n\tsecond line\n\x1b[201~\x13");
    let redraw = e.expect(b"Value staged.");
    // The last editor frame can show the value, but the new list frame must not.
    let last_clear = redraw.windows(4).rposition(|b| b == b"\x1b[2J").unwrap();
    assert!(!redraw[last_clear..]
        .windows(11)
        .any(|b| b == b"fixture-new"));
    e.expect(b"/Z_REMOVE");
    e.send(b"\x1b[B");
    e.expect(b"> /Z_REMOVE");
    e.send(b"d");
    e.expect(b"Stage removal of /Z_REMOVE?");
    e.send(b"y");
    e.expect(b"Removal staged.");
    e.send(b"a");
    e.expect(b"New variable path");
    e.send(b"CONFIG\r");
    e.expect(b"/CONFIG");
    e.send("\x1b[200~{\n  \"message\": \"café 🙂\"\n}\x1b[201~\x13".as_bytes());
    e.expect(b"Variable staged.");
    e.send(b"\x13");
    e.expect(b"Save all staged changes?");
    e.send(b"y");
    e.expect(b"Changes saved.");
    e.send(b"q");
    e.finish();

    let old = success(
        cli(dir)
            .args(["variables", "get", "--secret", "A_SECRET"])
            .test_output()
            .unwrap(),
    );
    assert_eq!(old, b"fixture-new\r\n\tsecond line\n\n");
    let config = success(
        cli(dir)
            .args(["variables", "get", "CONFIG"])
            .test_output()
            .unwrap(),
    );
    assert_eq!(config, "{\n  \"message\": \"café 🙂\"\n}\n".as_bytes());
    assert!(!cli(dir)
        .args(["variables", "get", "Z_REMOVE"])
        .test_output()
        .unwrap()
        .status
        .success());

    let mut e = Editor::start(dir);
    e.expect(b"/A_SECRET");
    e.send(b"\r");
    e.expect(b"[SECRET VISIBLE]");
    e.send(b"\x15ignored\x13");
    e.expect(b"Value staged.");
    e.send(b"q");
    e.expect(b"Discard staged changes and quit?");
    e.send(b"y");
    e.finish();
    assert_eq!(
        success(
            cli(dir)
                .args(["variables", "get", "--secret", "A_SECRET"])
                .test_output()
                .unwrap()
        ),
        old
    );
}

#[cfg(unix)]
#[test]
fn rename_preserves_the_draft_on_conflict_and_edits_the_existing_name() {
    let dir = TestTempDir::new("variable-editor-rename");
    let dir = dir.path();
    let agent = common::agent_socket_dir(&dir.join("agent"));
    let _agent = common::TestAgentGuard::new(&agent, Some(&dir.join("vault")));
    success(
        cli(dir)
            .args([
                "create",
                "--encryption",
                "chacha20-poly1305",
                "--signing",
                "none",
            ])
            .test_output()
            .unwrap(),
    );
    success(
        cli(dir)
            .args(["variables", "set", "--secret", "/prod/TOKEN", "--stdin"])
            .test_output_with_input(b"original")
            .unwrap(),
    );
    success(
        cli(dir)
            .args(["variables", "set", "/prod/TOKEN2", "existing"])
            .test_output()
            .unwrap(),
    );

    let mut e = Editor::start(dir);
    e.expect(b"> /prod/TOKEN ");
    e.send(b"n");
    e.expect(b"Rename variable");
    e.expect(b"/prod/TOKEN\x1b[7m");
    e.send(b"2\r");
    e.expect(b"Variable /prod/TOKEN2 already exists.");
    e.expect(b"/prod/TOKEN2\x1b[7m");
    e.send(b"\x1b[D_\r");
    e.expect(b"Rename staged.");
    e.send(b"a");
    e.expect(b"New variable path");
    e.send(b"/prod/.PRIVATE\r");
    e.expect(b"Variable name parts may not start with a dot (.)");
    e.send(b"\x15/prod/2TOKEN\r");
    e.expect(b"Start each variable name part with a letter or underscore.");
    e.send(b"\x15/TOPOLOGY/SERVERS/_0/url\r");
    e.expect(b"/TOPOLOGY/SERVERS/_0/url");
    e.send(b"https://example.com/v1/publish\x13");
    e.expect(b"Variable staged.");
    e.expect(b"> /TOPOLOGY/SERVERS/_0/url");
    e.send(b"a");
    e.expect(b"/TOPOLOGY/SERVERS/_0/\x1b[7m");
    e.send(b"STATUS\r");
    e.expect(b"/TOPOLOGY/SERVERS/_0/STATUS");
    e.send(b"active\x13");
    e.expect(b"Variable staged.");
    e.send(b"n");
    e.expect(b"Rename variable");
    e.send(b"\x15/TOPOLOGY/SERVERS/_0\r");
    e.expect(b"is a directory containing /TOPOLOGY/SERVERS/_0/url");
    e.expect(b"/TOPOLOGY/SERVERS/_0\x1b[7m");
    e.send(b"/STATE\r");
    e.expect(b"Rename staged.");
    e.send(b"s");
    e.expect(b"/TOPOLOGY/SERVERS/_0/\x1b[7m");
    e.send(b"url/child\r");
    e.expect(b"/TOPOLOGY/SERVERS/_0/url is a variable.");
    e.send(b"\x1b");
    e.expect(b"Lockbox variables");
    e.send(b"\x13");
    e.expect(b"Save all staged changes?");
    e.send(b"y");
    e.expect(b"Changes saved.");
    e.send(b"q");
    e.finish();

    for (path, expected) in [
        ("/TOPOLOGY/SERVERS/_0/STATE", "active\n"),
        (
            "/TOPOLOGY/SERVERS/_0/url",
            "https://example.com/v1/publish\n",
        ),
    ] {
        assert_eq!(
            success(
                cli(dir)
                    .args(["variables", "get", path])
                    .test_output()
                    .unwrap()
            ),
            expected.as_bytes()
        );
    }
    assert_eq!(
        success(
            cli(dir)
                .args(["variables", "get", "--secret", "/prod/TOKEN_2"])
                .test_output()
                .unwrap()
        ),
        b"original\n"
    );
    assert_eq!(
        success(
            cli(dir)
                .args(["variables", "get", "/prod/TOKEN2"])
                .test_output()
                .unwrap()
        ),
        b"existing\n"
    );
    assert!(!cli(dir)
        .args(["variables", "get", "--secret", "/prod/TOKEN"])
        .test_output()
        .unwrap()
        .status
        .success());
}

#[cfg(windows)]
#[path = "variable_editor_cli/conpty.rs"]
mod conpty;

#[cfg(windows)]
#[test]
fn windows_console_edits_and_saves_a_multiline_unicode_secret() {
    let dir = TestTempDir::new("variable-editor-windows");
    let dir = dir.path();
    let agent = common::agent_socket_dir(&dir.join("agent"));
    let _agent = common::TestAgentGuard::new(&agent, Some(&dir.join("vault")));
    success(
        cli(dir)
            .args([
                "create",
                "--encryption",
                "chacha20-poly1305",
                "--signing",
                "none",
            ])
            .test_output()
            .unwrap(),
    );
    success(
        cli(dir)
            .args(["variables", "set", "--secret", "SECRET", "--stdin"])
            .test_output_with_input(b"old synthetic fixture")
            .unwrap(),
    );

    let mut editor = conpty::Editor::start(&cli(dir), dir);
    let list = editor.expect(b"********");
    assert!(!list.windows(21).any(|v| v == b"old synthetic fixture"));
    editor.send(b"\r");
    // The cursor highlights the first character with a separate VT sequence.
    editor.expect(b"synthetic fixture");
    editor.send(b"\x15");
    editor.paste("{\"message\":\n  \"café 🙂\"}");
    editor.send(b"\x13");
    editor.expect(b"Value staged.");
    editor.send(b"i");
    editor.expect(b"paste one bracketed block");
    editor.paste("{\"imported\":\"fixture\"}");
    editor.expect(b"Format: json");
    editor.send(b"j");
    editor.expect(b"Stage import?");
    editor.send(b"y");
    editor.expect(b"Import staged.");
    editor.send(b"\x13");
    editor.expect(b"Save all staged changes?");
    editor.send(b"y");
    editor.expect(b"Changes saved.");
    editor.send(b"q");
    editor.finish();
    assert_eq!(
        success(
            cli(dir)
                .args(["var", "get", "--secret", "imported"])
                .test_output()
                .unwrap()
        ),
        b"fixture\n"
    );

    assert_eq!(
        success(
            cli(dir)
                .args(["variables", "get", "--secret", "SECRET"])
                .test_output()
                .unwrap()
        ),
        "{\"message\":\n  \"café 🙂\"}\n".as_bytes()
    );
}

#[test]
fn editor_refuses_redirected_io_without_opening_the_archive() {
    let dir = TestTempDir::new("variable-editor-redirected");
    let redirect = cli(dir.path())
        .args(["variables", "edit"])
        .test_output()
        .unwrap();
    assert!(!redirect.status.success());
    assert!(String::from_utf8_lossy(&redirect.stderr).contains("interactive terminal"));
}

#[test]
#[cfg(unix)]
fn import_paste_requires_confirmation_and_save() {
    let temp = TestTempDir::new("paste-import");
    let dir = temp.path();
    let agent = common::agent_socket_dir(&dir.join("agent"));
    let _guard = common::TestAgentGuard::new(&agent, Some(&dir.join("vault")));
    success(
        cli(dir)
            .args([
                "create",
                "--encryption",
                "chacha20-poly1305",
                "--signing",
                "none",
            ])
            .test_output()
            .unwrap(),
    );
    for save in [false, true] {
        let mut e = Editor::start(dir);
        e.expect(b"Import from paste");
        e.send(b"i");
        e.expect(b"paste one bracketed block");
        e.send(b"\x1b[200~{\"servers\":[{\"host\":\"masked-canary\"}]}\x1b[201~");
        e.expect(b"Format: json");
        e.send(b"j");
        let preview = e.expect(b"Stage import?");
        let preview = String::from_utf8_lossy(&preview);
        assert!(preview.contains("/servers/_0/host") && !preview.contains("masked-canary"));
        e.send(b"y");
        e.expect(b"Import staged.");
        if save {
            // An equals sign in a YAML string suggests TOML. Override it,
            // then retain the unsaved entry when the same path is imported.
            e.send(b"i");
            e.expect(b"paste one bracketed block");
            e.send(b"\x1b[200~servers: [{host: 'another=secret'}]\x1b[201~");
            e.expect(b"Format: toml");
            e.send(b"y");
            let conflict = e.expect(b"S Skip existing");
            let conflict = String::from_utf8_lossy(&conflict);
            assert!(conflict.contains("[exists]") && !conflict.contains("another=secret"));
            e.send(b"s");
            e.expect(b"No variables imported.");
            e.send(b"i");
            e.expect(b"paste one bracketed block");
            e.send(b"\x1b[200~{broken\x1b[201~");
            e.expect(b"Format: json");
            e.send(b"j");
            e.expect(b"Invalid configuration");
            e.send(b"\x1b");
            e.expect(b"No variables imported.");
            e.send(b"\x13");
            e.expect(b"Save all staged changes?");
            e.send(b"y");
            e.expect(b"Changes saved.");
            e.send(b"q");
        } else {
            e.send(b"q");
            e.expect(b"Discard staged changes");
            e.send(b"y");
        }
        e.finish();
        let out = cli(dir)
            .args(["var", "get", "--secret", "/servers/_0/host"])
            .test_output()
            .unwrap();
        if save {
            assert_eq!(success(out), b"masked-canary\n");
        } else {
            assert!(!out.status.success());
        }
    }
}

#[test]
#[cfg(unix)]
fn plaintext_paste_requires_separate_acknowledgement() {
    let temp = TestTempDir::new("plaintext-paste-import");
    let dir = temp.path();
    let agent = common::agent_socket_dir(&dir.join("agent"));
    let _guard = common::TestAgentGuard::new(&agent, Some(&dir.join("vault")));
    success(
        cli(dir)
            .args(["create", "--encryption", "none", "--signing", "none"])
            .test_output()
            .unwrap(),
    );
    let before = std::fs::read(dir.join(ARCHIVE)).unwrap();
    {
        let mut e = Editor::start(dir);
        e.expect(b"Import from paste");
        e.send(b"i");
        let warning = e.expect(b"Import into this unencrypted Lockbox?");
        assert!(String::from_utf8_lossy(&warning).contains("Anyone with the file can read"));
        e.send(b"n");
        e.expect(b"No variables imported.");
        e.send(b"q");
        e.finish();
    }
    assert_eq!(std::fs::read(dir.join(ARCHIVE)).unwrap(), before);
    {
        let mut e = Editor::start(dir);
        e.expect(b"Import from paste");
        e.send(b"i");
        e.expect(b"Import into this unencrypted Lockbox?");
        e.send(b"y");
        e.expect(b"paste one bracketed block");
        e.send(b"\x1b[200~{\"numeric\":18446744073709551616}\x1b[201~");
        e.expect(b"Format: json");
        e.send(b"j");
        let preview = e.expect(b"Stage import?");
        assert!(!String::from_utf8_lossy(&preview).contains("18446744073709551616"));
        e.send(b"y");
        e.expect(b"Import staged.");
        e.send(b"\x13");
        e.expect(b"Save all staged changes?");
        e.send(b"y");
        e.expect(b"Changes saved.");
        e.send(b"q");
        e.finish();
    }
    assert_eq!(
        success(
            cli(dir)
                .args(["var", "get", "--secret", "numeric"])
                .test_output()
                .unwrap()
        ),
        b"18446744073709551616\n"
    );
}
