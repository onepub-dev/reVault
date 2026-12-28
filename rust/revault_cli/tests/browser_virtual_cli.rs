//! Opt-in Linux production CLI + PTY + disposable headless Chrome regression.
//! No real browser account, OS keyring, security key, or user Vault is used.
#![cfg(target_os = "linux")]

#[path = "common/browser_pty.rs"]
mod browser_pty;

use browser_pty::{Group, Pty};
use revault_authenticator::browser;
use revault_lockbox_api::{Lockbox, LockboxPath};
use revault_vault_api::{
    default_vault_path, FidoCredential, FidoPolicy, FidoProvider, ProfileEnrollment, SecretString,
    VaultDirectory,
};
use serde::Serialize;
use std::{
    ffi::OsStr,
    fs,
    io::{self, BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const CHILD: &str = "browser_virtual_cli_round_trip_child";
const SENTINEL: &str = "REVAULT_TEST_VIRTUAL_CLI";
const READY: &str = "request.ready";
const PROFILE: &str = "virtual-fixture";
const PASSWORD: &str = "synthetic independent Vault unlock";
const RECOVERY: &str = "separate synthetic offline recovery";
const PAYLOAD: &[u8] = b"synthetic signed browser archive";

fn isolated(command: &mut Command, home: &Path, path: &OsStr) {
    command
        .env_clear()
        .current_dir(home)
        .env("PATH", path)
        .env("HOME", home)
        .env("TMPDIR", home)
        .env("XDG_RUNTIME_DIR", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
        .env("LOCKBOX_VAULT_DIR", home.join("vault"))
        .env("LOCKBOX_SESSION_AGENT_DIR", home.join("agent"))
        .env("LOCKBOX_AGENT_TERMINATE_ON_SUSPEND", "false")
        .env("LOCKBOX_AGENT_PREVENT_SLEEP", "false")
        .process_group(0);
}
fn valid_origin(url: &str) -> bool {
    url.strip_prefix("http://session-")
        .and_then(|authority| authority.split_once(".revault.localhost:"))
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
            "private CLI exited before requesting a browser"
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for disposable browser request"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

#[derive(Serialize)]
struct BrowserRequest<'a> {
    url: &'a str,
    code: &'a str,
    confirm: bool,
}

#[derive(Clone, Copy)]
enum Confirmation {
    None,
    Correct,
    DeliberatelyWrong,
}

fn browser_line(node_out: &mpsc::Receiver<String>, pty: &mut Pty) -> String {
    match node_out.recv_timeout(Duration::from_secs(80)) {
        Ok(line) => line,
        Err(_) => {
            let _ = pty.drain_pending();
            // Never dump the private terminal or the browser page. These
            // allowlisted static labels distinguish useful failure categories.
            let category = [
                (
                    "PRF unavailable",
                    b"device omitted required extension".as_slice(),
                ),
                (
                    "server rejected",
                    b"browser passkey request rejected".as_slice(),
                ),
                (
                    "pairing attempts exhausted",
                    b"Browser pairing attempts exhausted".as_slice(),
                ),
                (
                    "cancelled",
                    b"Browser passkey approval cancelled".as_slice(),
                ),
                (
                    "approval timed out",
                    b"Browser passkey approval timed out".as_slice(),
                ),
                (
                    "terminal confirmation pending",
                    b"Type the confirmation code".as_slice(),
                ),
            ]
            .into_iter()
            .find(|(_, marker)| pty.output_contains(marker))
            .map_or("no known terminal error", |(label, _)| label);
            panic!("disposable browser controller stopped before completion: {category}");
        }
    }
}

fn drive_browser(
    root: &Path,
    pty: &mut Pty,
    node_in: &mut ChildStdin,
    node_out: &mpsc::Receiver<String>,
    confirmation: Confirmation,
) {
    // Pairing capability travels only over private PTY and Node stdin, is
    // never put into a file, argv, logs, process environment, or URL.
    let code = pty.take_pairing_code(Duration::from_secs(100)).unwrap();
    let url = take_request(root, pty.child());
    let request = Zeroizing::new(
        serde_json::to_string(&BrowserRequest {
            url: &url,
            code: &code,
            confirm: !matches!(confirmation, Confirmation::None),
        })
        .unwrap(),
    );
    node_in.write_all(request.as_bytes()).unwrap();
    node_in.write_all(b"\n").unwrap();
    node_in.flush().unwrap();
    drop(request);
    drop(code);
    if !matches!(confirmation, Confirmation::None) {
        let line = browser_line(node_out, pty);
        let displayed = line.strip_prefix("CONFIRM ").unwrap_or_default();
        assert!(
            displayed.len() == 8 && displayed.bytes().all(|b| b.is_ascii_hexdigit()),
            "disposable browser did not show a matching code"
        );
        let input = match confirmation {
            Confirmation::Correct => displayed,
            Confirmation::DeliberatelyWrong if displayed == "00000000" => "FFFFFFFF",
            Confirmation::DeliberatelyWrong => "00000000",
            Confirmation::None => unreachable!(),
        };
        pty.input_line(input).unwrap();
    }
    assert!(
        browser_line(node_out, pty) == "VERIFIED",
        "disposable browser did not complete verified PRF"
    );
}

/// One persistent disposable virtual authenticator per credential. Reusing
/// the first authenticator at the second registration is correctly refused
/// by WebAuthn excludeCredentials, so deliberately keep their virtual
/// credential stores separate while preserving both across sessions.
struct BrowserController {
    node: Group,
    input: Option<ChildStdin>,
    output: mpsc::Receiver<String>,
    reader: Option<thread::JoinHandle<()>>,
}
impl BrowserController {
    fn start(home: &Path, path: &OsStr) -> Self {
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../revault_authenticator/tests/browser_virtual.mjs");
        let mut node = Command::new("node");
        node.arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        isolated(&mut node, home, path);
        let mut node = Group(node.spawn().expect("start disposable virtual browser"));
        let input = node.0.stdin.take().unwrap();
        let stdout = node.0.stdout.take().unwrap();
        let (tx, output) = mpsc::channel();
        let reader = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        assert!(
            output.recv_timeout(Duration::from_secs(30)).unwrap() == "READY",
            "disposable browser failed to initialise"
        );
        Self {
            node,
            input: Some(input),
            output,
            reader: Some(reader),
        }
    }

    fn drive(&mut self, root: &Path, pty: &mut Pty, confirmation: Confirmation) {
        drive_browser(
            root,
            pty,
            self.input.as_mut().unwrap(),
            &self.output,
            confirmation,
        );
    }

    fn finish(mut self) {
        drop(self.input.take());
        assert!(
            self.node
                .wait_bounded(Duration::from_secs(15))
                .is_some_and(|s| s.success()),
            "disposable browser failed to clean up"
        );
        self.reader.take().unwrap().join().unwrap();
    }
}

/// Stop only the isolated agent, even if an assertion fails. Usually no agent
/// starts at all because the fixture has the platform store disabled.
struct AgentCleanup {
    home: PathBuf,
    path: std::ffi::OsString,
}
impl Drop for AgentCleanup {
    fn drop(&mut self) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lockbox"));
        isolated(&mut cmd, &self.home, &self.path);
        cmd.args(["session", "stop"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(child) = cmd.spawn() {
            let _ = Group(child).wait_bounded(Duration::from_secs(15));
        }
    }
}

#[test]
#[ignore = "opt-in; Linux private PTY, Node 24, headless Chrome virtual authenticator only"]
fn browser_virtual_cli_round_trip() {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let browser_homes = [
        root.path().join("browser-first"),
        root.path().join("browser-second"),
        root.path().join("browser-rejected"),
    ];
    let vault_home = root.path().join("vault-home");
    let bin = root.path().join("bin");
    for dir in browser_homes.iter().chain([&vault_home, &bin]) {
        fs::create_dir(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    // Test-only private launcher. It publishes the public origin, never the
    // pairing code, atomically into the private controller directory.
    let wrapper = bin.join("xdg-open");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -eu
[ "$#" -eq 1 ]
case "$1" in http://session-*.revault.localhost:[0-9]*) ;; *) exit 2;; esac
umask 077
tmp=$(mktemp "$REVAULT_TEST_VIRTUAL_CLI/request.XXXXXXXX")
trap 'rm -f -- "$tmp"' EXIT
printf '%s\n' "$1" > "$tmp"
printf '%s\n' "${0##*/}" > "$REVAULT_TEST_VIRTUAL_CLI/launcher"
ln -- "$tmp" "$REVAULT_TEST_VIRTUAL_CLI/request.ready"
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&wrapper, bin.join("google-chrome")).unwrap();
    let original_path = std::env::var_os("PATH").expect("PATH required for test tools");
    let child_path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&original_path)))
            .unwrap();
    let _agent = AgentCleanup {
        home: vault_home.clone(),
        path: child_path.clone(),
    };
    let mut browsers = browser_homes
        .iter()
        .map(|home| BrowserController::start(home, &original_path))
        .collect::<Vec<_>>();

    // Seed one genuine WebAuthn browser credential through the production
    // enrol API. A synthetic offline recovery route avoids any real desktop
    // recovery-code dialog. All subsequent operations use the actual CLI.
    let mut seed = Command::new(std::env::current_exe().unwrap());
    isolated(&mut seed, &vault_home, &child_path);
    seed.args(["--ignored", "--exact", CHILD, "--nocapture"])
        .env(SENTINEL, root.path());
    let mut pty = Pty::spawn(&mut seed).unwrap();
    eprintln!("Disposable fixture: seed browser registration");
    browsers[0].drive(root.path(), &mut pty, Confirmation::Correct);
    assert!(
        pty.wait_bounded(Duration::from_secs(90)).unwrap().success(),
        "disposable seed Profile creation failed"
    );
    drop(pty);

    let mut cli =
        |args: &[&str], phases: &[(usize, Confirmation)], expected: bool, output: Option<&[u8]>| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_lockbox"));
            isolated(&mut cmd, &vault_home, &child_path);
            cmd.args(args)
                .env(SENTINEL, root.path())
                .env("LOCKBOX_VAULT_PASSWORD", PASSWORD);
            let mut pty = Pty::spawn(&mut cmd).unwrap();
            for (index, (browser, phase)) in phases.iter().enumerate() {
                eprintln!("Disposable CLI phase {} for {args:?}", index + 1);
                if index == 1 {
                    pty.input_line("chrome").unwrap();
                }
                browsers[*browser].drive(root.path(), &mut pty, *phase);
            }
            assert!(
                pty.wait_bounded(Duration::from_secs(100))
                    .unwrap()
                    .success()
                    == expected,
                "production CLI subprocess returned the wrong status for {args:?}"
            );
            if let Some(expected) = output {
                assert!(
                    pty.output_contains(expected),
                    "CLI did not return synthetic expected payload"
                );
            }
        };

    cli(
        &[
            "vault",
            "profiles",
            PROFILE,
            "fido2",
            "add",
            "second",
            "--provider",
            "browser",
            "--authorise-with",
            "first",
        ],
        &[(0, Confirmation::None), (1, Confirmation::Correct)],
        true,
        None,
    );
    cli(
        &["vault", "profiles", PROFILE, "fido2", "verify", "second"],
        &[(1, Confirmation::None)],
        true,
        None,
    );

    let launcher = || fs::read_to_string(root.path().join("launcher")).unwrap();
    assert_eq!(launcher().trim(), "google-chrome");
    let path = vault_home.join("vault/local-vault.lbox");
    let before = fs::read(&path).unwrap();
    assert!(fs::read_dir(vault_home.join("state/revault/browser"))
        .unwrap()
        .any(|entry| fs::read(entry.unwrap().path()).unwrap() == b"chrome"));
    cli(
        &[
            "vault", "profiles", PROFILE, "fido2", "browser", "second", "default",
        ],
        &[],
        true,
        None,
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    cli(
        &["vault", "profiles", PROFILE, "fido2", "verify", "second"],
        &[(1, Confirmation::None)],
        true,
        None,
    );
    assert_eq!(launcher().trim(), "xdg-open");
    cli(
        &[
            "vault",
            "profiles",
            PROFILE,
            "fido2",
            "add",
            "rejected",
            "--provider",
            "browser",
            "--authorise-with",
            "first",
        ],
        &[
            (0, Confirmation::None),
            (2, Confirmation::DeliberatelyWrong),
        ],
        false,
        None,
    );
    assert!(
        fs::read(&path).unwrap() == before,
        "wrong terminal confirmation changed the Vault"
    );

    cli(
        &[
            "signed.lbox",
            "cat",
            "fixture",
            "--profile",
            PROFILE,
            "--authorise-with",
            "second",
        ],
        &[(1, Confirmation::None)],
        true,
        Some(PAYLOAD),
    );
    fs::write(
        vault_home.join("update.txt"),
        b"synthetic subsequent signed write",
    )
    .unwrap();
    cli(
        &[
            "signed.lbox",
            "add",
            "update.txt",
            "--profile",
            PROFILE,
            "--authorise-with",
            "second",
        ],
        &[(1, Confirmation::None)],
        true,
        None,
    );
    cli(
        &[
            "signed.lbox",
            "cat",
            "update.txt",
            "--profile",
            PROFILE,
            "--authorise-with",
            "second",
        ],
        &[(1, Confirmation::None)],
        true,
        Some(b"synthetic subsequent signed write"),
    );
    assert!(
        Lockbox::inspect_file(vault_home.join("signed.lbox"))
            .unwrap()
            .owner_signed
    );

    // Verify persisted device labels, provider, and unaffected offline
    // recovery on the actual generated Vault without using default storage.
    let outer = SecretString::try_from_slice(PASSWORD.as_bytes()).unwrap();
    let recovery = SecretString::try_from_slice(RECOVERY.as_bytes()).unwrap();
    let vault = VaultDirectory::open_file(&path, &outer).unwrap();
    let info = vault.protected_profile_info(PROFILE).unwrap();
    assert_eq!(info.names, ["first", "second"]);
    assert_eq!(
        info.providers,
        [FidoProvider::browser(), FidoProvider::browser()]
    );
    assert!(info.recovery);
    let recovered = vault.unlock_protected_profile(PROFILE, &recovery).unwrap();
    let archive = recovered.open(vault_home.join("signed.lbox")).unwrap();
    assert_eq!(
        archive
            .get_file(&LockboxPath::new("/update.txt").unwrap())
            .unwrap(),
        b"synthetic subsequent signed write"
    );
    drop(archive);
    recovered.lock();
    drop(vault);
    for browser in browsers {
        browser.finish();
    }
}

#[test]
#[ignore = "test subprocess only; never invokes a browser without its isolated controller"]
fn browser_virtual_cli_round_trip_child() -> Result<(), Box<dyn std::error::Error>> {
    let Some(root) = std::env::var_os(SENTINEL).map(PathBuf::from) else {
        return Ok(());
    };
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap();
    assert_eq!(home, root.join("vault-home"));
    assert_eq!(std::env::var("LOCKBOX_PLATFORM_SECRET_STORE")?, "disabled");
    assert_eq!(
        std::env::split_paths(&std::env::var_os("PATH").unwrap()).next(),
        Some(root.join("bin"))
    );
    assert!(root.join("bin/xdg-open").is_file());
    assert_eq!(default_vault_path()?, home.join("vault/local-vault.lbox"));
    let vault_path = default_vault_path()?;
    assert!(!vault_path.exists());
    let outer = SecretString::try_from_slice(PASSWORD.as_bytes())?;
    let recovery = SecretString::try_from_slice(RECOVERY.as_bytes())?;
    let vault = VaultDirectory::create_file(&vault_path, &outer)?;
    let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
    let (credential, prf, confirmation) =
        browser::enrol(factors.challenge(), &[], PROFILE, "first")?;
    // The same private controller reads the public code from the browser and
    // enters it into this seed PTY, as the real CLI will do for the second key.
    let mut typed = Zeroizing::new(String::new());
    io::stdin().lock().read_line(&mut typed)?;
    assert!(
        typed.trim_end_matches(['\r', '\n']) == confirmation,
        "seed matching code refused"
    );
    let response = SecretString::try_from_slice(&*prf)?;
    drop(prf);
    factors.add_named_device_with_provider(
        "first",
        FidoCredential {
            id: credential.id,
            public_key: credential.public_key,
        },
        response.try_clone()?,
        FidoProvider::browser(),
    )?;
    factors.set_recovery(recovery)?;
    vault.create_protected_profile(PROFILE, factors)?;
    let profile = vault.unlock_fido_profile(PROFILE, &response)?;
    let mut archive = profile.create(home.join("signed.lbox"))?;
    archive.add_file(&LockboxPath::new("/fixture")?, PAYLOAD, false)?;
    archive.commit()?;
    drop(archive);
    profile.lock();
    Ok(())
}
