//! Opt-in end-to-end test of the public browser enrol/unlock API and the
//! actual independently protected Vault record. The only authenticator is a
//! disposable CDP virtual authenticator in a new, unsigned-in headless Chrome.
//! The test subprocess has its own PATH, HOME, and disabled platform store:
//! production launcher behavior is exercised without adding a test hook.
#![cfg(all(target_os = "linux", feature = "revault_authenticator"))]

use revault_authenticator::{browser, Credential};
use revault_lockbox_api::LockboxPath;
use revault_vault_api::{
    FidoCredential, FidoPolicy, FidoProvider, ProfileEnrollment, SecretString, VaultDirectory,
};
use std::{
    ffi::OsStr,
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{fs::PermissionsExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use zeroize::{Zeroize, Zeroizing};

const CHILD: &str = "browser_virtual_vault_round_trip_child";
const SENTINEL: &str = "REVAULT_TEST_VIRTUAL_VAULT";
const READY: &str = "request.ready";

// Kill only the private process group we create on timeout/panic; Chrome and
// the test-only launcher are children of these groups, never user processes.
struct Group(Child);
impl Group {
    fn wait_bounded(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.0.try_wait().ok()? {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let group = -(self.0.id() as libc::pid_t);
            // The group ID is that of this just-spawned child only.
            unsafe { libc::kill(group, libc::SIGTERM) };
            if self.wait_bounded(Duration::from_secs(3)).is_none() {
                unsafe { libc::kill(group, libc::SIGKILL) };
                let _ = self.0.wait();
            }
        }
    }
}

fn isolated(command: &mut Command, root: &Path, path: &OsStr) {
    command
        .env_clear()
        .env("PATH", path)
        .env("HOME", root)
        .env("TMPDIR", root)
        .env("XDG_RUNTIME_DIR", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
        .env("LOCKBOX_VAULT_DIR", root.join("default-vault"))
        .env("LOCKBOX_SESSION_AGENT_DIR", root.join("agent"))
        .process_group(0);
}
fn valid_origin(url: &str) -> bool {
    url.strip_prefix("http://session-")
        .and_then(|rest| rest.split_once(".revault.localhost:"))
        .is_some_and(|(session, port)| {
            session.len() == 32
                && session
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port != 0)
        })
}

// Only the test child's stderr and stdin are attached to a new POSIX PTY.
// The real pairing code is never redirected to a file or printed by the
// controller. Keep the PTY reader private and wipe each captured line.
fn private_terminal() -> (fs::File, fs::File) {
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: successful openpty creates two new owned descriptors.
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        },
        0
    );
    let master = unsafe { fs::File::from_raw_fd(master) };
    let slave = unsafe { fs::File::from_raw_fd(slave) };
    // SAFETY: tcgetattr initializes termios for this private, valid slave.
    let mut attrs = std::mem::MaybeUninit::<libc::termios>::uninit();
    assert_eq!(
        unsafe { libc::tcgetattr(slave.as_raw_fd(), attrs.as_mut_ptr()) },
        0
    );
    let mut attrs = unsafe { attrs.assume_init() };
    attrs.c_lflag &= !(libc::ECHO | libc::ECHONL);
    assert_eq!(
        unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &attrs) },
        0
    );
    (master, slave)
}

fn capture_pairing_codes(
    mut terminal: fs::File,
) -> (mpsc::Receiver<Zeroizing<String>>, thread::JoinHandle<()>) {
    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        const PREFIX: &[u8] = b"Browser pairing code: ";
        let mut data = Zeroizing::new([0u8; 256]);
        let mut line = Zeroizing::new(Vec::with_capacity(1024));
        let mut overflow = false;
        loop {
            let count = match terminal.read(&mut *data) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                // Linux returns EIO when the last PTY slave closes.
                Err(_) => break,
            };
            for &byte in &data[..count] {
                if byte == b'\n' {
                    if !overflow {
                        let bytes = line.strip_suffix(b"\r").unwrap_or(&line);
                        if let Some(code) = bytes.strip_prefix(PREFIX) {
                            if code.len() == 16
                                && code
                                    .iter()
                                    .all(|b| b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(b))
                            {
                                let secret =
                                    Zeroizing::new(std::str::from_utf8(code).unwrap().to_owned());
                                if sender.send(secret).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    line.zeroize();
                    line.clear();
                    overflow = false;
                } else if line.len() < 1024 {
                    line.push(byte);
                } else {
                    overflow = true;
                }
            }
            data.zeroize();
        }
    });
    (receiver, reader)
}

#[derive(serde::Serialize)]
struct VirtualBrowserRequest<'a> {
    url: &'a str,
    code: &'a str,
    confirm: bool,
}

fn take_request(root: &Path, child: &mut Child) -> String {
    let deadline = Instant::now() + Duration::from_secs(100);
    let path = root.join(READY);
    loop {
        if path.exists() {
            assert!(fs::metadata(&path).unwrap().len() <= 128);
            let url = fs::read_to_string(&path).unwrap();
            fs::remove_file(path).unwrap();
            let url = url.trim_end_matches('\n');
            assert!(valid_origin(url), "unexpected disposable loopback origin");
            return url.into();
        }
        assert!(
            child.try_wait().unwrap().is_none(),
            "isolated Vault subprocess exited before requesting the browser"
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for isolated browser request"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "opt-in; requires Linux, headless Chrome and Node 24; virtual authenticator only"]
fn browser_virtual_vault_round_trip() {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let browser_home = root.path().join("browser-home");
    let vault_home = root.path().join("vault-home");
    let bin = root.path().join("bin");
    for dir in [&browser_home, &vault_home, &bin] {
        fs::create_dir(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    // Public URL only. This wrapper is on the test subprocess's PATH, not
    // installed on the system. Atomically publish exactly one URL per call.
    let wrapper = bin.join("xdg-open");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -eu
[ "$#" -eq 1 ]
case "$1" in http://session-*.revault.localhost:[0-9]*) ;; *) exit 2;; esac
umask 077
tmp=$(mktemp "$REVAULT_TEST_VIRTUAL_VAULT/request.XXXXXXXX")
trap 'rm -f -- "$tmp"' EXIT
printf '%s\n' "$1" > "$tmp"
ln -- "$tmp" "$REVAULT_TEST_VIRTUAL_VAULT/request.ready"
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();

    let original_path = std::env::var_os("PATH").expect("PATH required for test tools");
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../revault_authenticator/tests/browser_virtual.mjs");
    let mut node = Command::new("node");
    node.arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    isolated(&mut node, &browser_home, &original_path);
    let mut node = Group(node.spawn().expect("start disposable virtual browser"));
    let mut node_in = node.0.stdin.take().unwrap();
    let stdout = node.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(30)).unwrap(), "READY");

    let child_path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&original_path)))
            .unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    isolated(&mut command, &vault_home, &child_path);
    let (terminal, slave) = private_terminal();
    command
        .args(["--ignored", "--exact", CHILD, "--nocapture"])
        .env(SENTINEL, root.path())
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stderr(Stdio::from(slave));
    let mut child = Group(
        command
            .spawn()
            .expect("start isolated Vault test subprocess"),
    );
    // Close the parent's slave descriptors; the private capture thread ends
    // when the child exits. It never forwards stderr to the test harness.
    drop(command);
    let (pairing_rx, pairing_reader) = capture_pairing_codes(terminal);

    // Both registration (which includes its verifying assertion) and later
    // unlock use the same virtual authenticator, at independent loopback ports.
    for _ in 0..2 {
        let origin = take_request(root.path(), &mut child.0);
        let code = pairing_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("private browser pairing code");
        // Only the test-only Node pipe receives the pairing code. Serialize
        // borrowed data directly; do not make a non-zeroizing JSON copy.
        serde_json::to_writer(
            &mut node_in,
            &VirtualBrowserRequest {
                url: &origin,
                code: code.as_str(),
                confirm: false,
            },
        )
        .unwrap();
        writeln!(node_in).unwrap();
        node_in.flush().unwrap();
        drop(code);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(80)).unwrap(),
            "VERIFIED"
        );
    }
    assert!(
        child
            .wait_bounded(Duration::from_secs(90))
            .is_some_and(|s| s.success()),
        "isolated Vault round trip did not succeed"
    );
    drop(child);
    pairing_reader.join().unwrap();
    drop(node_in);
    assert!(
        node.wait_bounded(Duration::from_secs(15))
            .is_some_and(|s| s.success()),
        "disposable browser failed to clean up"
    );
    reader.join().unwrap();
}

#[test]
#[ignore = "test subprocess only; never invokes a real browser without its private controller"]
fn browser_virtual_vault_round_trip_child() -> Result<(), Box<dyn std::error::Error>> {
    let Some(root) = std::env::var_os(SENTINEL).map(PathBuf::from) else {
        return Ok(()); // Helper is only meaningful under the opt-in controller.
    };
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap();
    assert_eq!(home, root.join("vault-home"));
    assert_eq!(
        std::env::var("LOCKBOX_PLATFORM_SECRET_STORE").unwrap(),
        "disabled"
    );
    // Verify that the injected launcher is the first candidate in PATH.
    assert_eq!(
        std::env::split_paths(&std::env::var_os("PATH").unwrap()).next(),
        Some(root.join("bin"))
    );
    assert!(root.join("bin/xdg-open").is_file());

    let vault_path = home.join("vault.lbox");
    let archive = home.join("signed.lbox");
    let outer = SecretString::try_from_slice(b"synthetic independent Vault unlock")?;
    let recovery = SecretString::try_from_slice(b"separate synthetic offline recovery")?;
    let vault = VaultDirectory::create_file(&vault_path, &outer)?;
    let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
    let (key, prf, code) = browser::enrol(factors.challenge(), &[], "virtual-fixture", "browser")?;
    // The real CLI requires a human to compare this public code. The isolated
    // test controller owns both endpoints and does not display or log it.
    assert!(code.len() == 8 && code.bytes().all(|b| b.is_ascii_hexdigit()));
    let response = SecretString::try_from_slice(&*prf)?;
    drop(prf);
    factors.add_named_device_with_provider(
        "browser",
        FidoCredential {
            id: key.id,
            public_key: key.public_key,
        },
        response.try_clone()?,
        FidoProvider::browser(),
    )?;
    factors.set_recovery(recovery.try_clone()?)?;
    vault.create_protected_profile("virtual-fixture", factors)?;
    assert!(vault.load_private_key("virtual-fixture").is_err());
    let profile = vault.unlock_fido_profile("virtual-fixture", &response)?;
    let payload = LockboxPath::new("/fixture")?;
    let mut lockbox = profile.create(&archive)?;
    lockbox.add_file(&payload, b"synthetic browser-protected archive", false)?;
    lockbox.commit()?;
    drop(lockbox);
    profile.lock();
    drop(response);
    drop(vault);

    let vault = VaultDirectory::open_file(&vault_path, &outer)?;
    let info = vault.protected_profile_info("virtual-fixture")?;
    assert_eq!(info.providers, [FidoProvider::browser()]);
    assert!(info.recovery);
    let wrong = SecretString::try_from_slice(&[0; 32])?;
    assert!(vault
        .unlock_fido_profile("virtual-fixture", &wrong)
        .is_err());
    assert!(vault
        .unlock_protected_profile("virtual-fixture", &outer)
        .is_err());
    let allowed = info
        .devices
        .iter()
        .map(|device| Credential {
            id: device.id.clone(),
            public_key: device.public_key.clone(),
        })
        .collect::<Vec<_>>();
    let prf = browser::unlock(
        &info.salt,
        &allowed,
        "virtual-fixture",
        "Open fixture",
        None,
    )?;
    let response = SecretString::try_from_slice(&*prf)?;
    drop(prf);
    let profile = vault.unlock_fido_profile("virtual-fixture", &response)?;
    let reopened = profile.open(&archive)?;
    assert_eq!(
        reopened.get_file(&payload)?,
        b"synthetic browser-protected archive"
    );
    drop(reopened);
    profile.lock();
    drop(response);
    let recovered = vault.unlock_protected_profile("virtual-fixture", &recovery)?;
    assert_eq!(
        recovered.open(&archive)?.get_file(&payload)?,
        b"synthetic browser-protected archive"
    );
    recovered.lock();
    Ok(())
}
