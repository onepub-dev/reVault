//! Opt-in format compatibility regression against the genuinely sealed CLI
//! 0.7.4 Linux x86_64 executable, not a simulated parser. Download run
//! 52118971322 (source b7567d4527a9ba647e13a0c4d649565cdfc7d836), artifact
//! 17982350380, verify the candidate seal/asset checksums, then set
//! REVAULT_OLD_CLI to its extracted lbx. No publication or user Vault access.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use revault_lockbox_api::{Lockbox, LockboxOpen, LockboxPath};
use revault_vault_api::{
    FidoCredential, FidoPolicy, FidoProvider, ProfileEnrollment, SecretString, VaultDirectory,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::PathBuf,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const OLD_LBX_SHA256: &str = "96fb6c4c3084af87ff4669cf475d6bf9de61f296575d2b460bf1c45cc94835ad";
const OUTER: &str = "synthetic compatibility Vault unlock";
const RECOVERY: &str = "synthetic compatibility offline recovery";

struct Fixture {
    root: tempfile::TempDir,
    old: PathBuf,
}
impl Fixture {
    fn vault(&self) -> PathBuf {
        self.root.path().join("vault/local-vault.lbox")
    }

    fn invoke(&self, args: &[&str]) -> Output {
        let root = self.root.path();
        let mut stdout = tempfile::tempfile_in(root).unwrap();
        let mut stderr = tempfile::tempfile_in(root).unwrap();
        // File output rather than pipes: a short-lived CLI can start a
        // background Session Agent whose inherited file handles outlive it.
        let mut child = Command::new(&self.old)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root)
            .env("XDG_RUNTIME_DIR", root)
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("LOCKBOX_VAULT_DIR", root.join("vault"))
            .env("LOCKBOX_VAULT_PASSWORD", OUTER)
            .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
            .env("LOCKBOX_SESSION_AGENT_DIR", root.join("agent"))
            .env("LOCKBOX_SESSION_AGENT_LOG", root.join("agent.log"))
            .env("LOCKBOX_AGENT_PREVENT_SLEEP", "false")
            .env("LOCKBOX_AGENT_TERMINATE_ON_SUSPEND", "false")
            .current_dir(root)
            // No display, D-Bus, user PATH, or interactive tty. In particular
            // an old device command cannot solicit a physical key approval.
            .stdin(Stdio::null())
            .stdout(stdout.try_clone().unwrap())
            .stderr(stderr.try_clone().unwrap())
            .process_group(0)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
                let _ = child.wait();
                panic!("old compatibility CLI timed out");
            }
            thread::sleep(Duration::from_millis(50));
        };
        let mut stdout_bytes = Vec::new();
        let mut stderr_bytes = Vec::new();
        stdout.seek(SeekFrom::Start(0)).unwrap();
        stderr.seek(SeekFrom::Start(0)).unwrap();
        stdout
            .take(64 * 1024)
            .read_to_end(&mut stdout_bytes)
            .unwrap();
        stderr
            .take(64 * 1024)
            .read_to_end(&mut stderr_bytes)
            .unwrap();
        Output {
            status,
            stdout: stdout_bytes,
            stderr: stderr_bytes,
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if !thread::panicking() {
            let _ = self.invoke(&["session", "stop"]);
        } else {
            // Attempt cleanup without risking a double panic from an already
            // failing fixture; only the private Session Agent is targeted.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.invoke(&["session", "stop"])
            }));
        }
    }
}
fn synthetic_credential(label: &str) -> FidoCredential {
    FidoCredential {
        id: label.into(),
        public_key: "synthetic compatibility credential (no device)".into(),
    }
}

#[test]
#[ignore = "requires exact sealed CLI 0.7.4 Linux x86_64: REVAULT_OLD_CLI"]
fn sealed_074_reader_rejects_browser_profile_without_modify(
) -> Result<(), Box<dyn std::error::Error>> {
    let old = fs::canonicalize(
        std::env::var_os("REVAULT_OLD_CLI").expect("set REVAULT_OLD_CLI to pinned sealed lbx"),
    )?;
    assert_eq!(
        revault_vault_api::encode_hex(&Sha256::digest(fs::read(&old)?)),
        OLD_LBX_SHA256
    );
    let root = tempfile::Builder::new().prefix("rv-old-").tempdir()?;
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
    let fixture = Fixture { root, old };
    let version = fixture.invoke(&["--version"]);
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        "lockbox 0.7.4"
    );
    let vault_dir = fixture.root.path().join("vault");
    fs::create_dir(&vault_dir)?;
    fs::set_permissions(&vault_dir, fs::Permissions::from_mode(0o700))?;
    let outer = SecretString::try_from_slice(OUTER.as_bytes())?;
    let recovery = SecretString::try_from_slice(RECOVERY.as_bytes())?;
    let native_response = SecretString::try_from_slice(&[1; 32])?;
    let browser_response = SecretString::try_from_slice(&[2; 32])?;
    // Use the old outer format so the test exercises the nested RPP2
    // rejection instead of stopping at the Vault 4 version check.
    let init = fixture.invoke(&["vault", "create"]);
    assert!(init.status.success(), "{init:?}");
    let _ = fixture.invoke(&["session", "stop"]);
    let vault = VaultDirectory::open_staged_v3(&vault_dir, &outer)?;
    let mut native = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
    native.add_named_device("native", synthetic_credential("n"), native_response)?;
    native.set_recovery(recovery.try_clone()?)?;
    vault.create_protected_profile("native-fixture", native)?;
    drop(vault);

    // Positive old-reader control: same binary, path, credential and outer
    // format sees the native-only RPP1 Profile without any device prompt.
    let control = fixture.invoke(&["vault", "profiles", "list", "--format", "json"]);
    assert!(
        control.status.success(),
        "old native metadata control failed: {}",
        String::from_utf8_lossy(&control.stderr)
    );
    assert!(String::from_utf8_lossy(&control.stdout).contains("native-fixture"));
    let _ = fixture.invoke(&["session", "stop"]);

    let vault = VaultDirectory::open_staged_v3(&vault_dir, &outer)?;
    let mut browser = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
    browser.add_named_device_with_provider(
        "browser",
        synthetic_credential("b"),
        browser_response.try_clone()?,
        FidoProvider::browser(),
    )?;
    browser.set_recovery(recovery.try_clone()?)?;
    vault.create_protected_profile("browser-fixture", browser)?;
    let profile = vault.unlock_fido_profile("browser-fixture", &browser_response)?;
    let archive = fixture.root.path().join("payload.lbox");
    let payload = LockboxPath::new("/payload")?;
    let mut lockbox = profile.create(&archive)?;
    lockbox.add_file(&payload, b"synthetic compatibility payload", false)?;
    lockbox.commit()?;
    drop(lockbox);
    profile.lock();
    drop(vault);

    // Verify that this is an actual RPP2 nested record in a valid encrypted
    // outer Vault, created by the public enrolment API rather than byte edits.
    let outer_lockbox = Lockbox::open(&fixture.vault(), LockboxOpen::Password(&outer))?;
    let record = outer_lockbox.get_file(&LockboxPath::new(
        "/protected-profiles/browser-fixture.lbox",
    )?)?;
    assert_eq!(&record[..4], b"RPP2");
    drop(outer_lockbox);
    let before = fs::read(fixture.vault())?;
    let archive_before = fs::read(&archive)?;

    for args in [
        &["vault", "profiles", "list", "--format", "json"][..],
        &["vault", "profiles", "browser-fixture", "devices", "list"],
        &[
            "vault",
            "profiles",
            "browser-fixture",
            "devices",
            "verify",
            "browser",
        ],
        &[
            "vault",
            "profiles",
            "browser-fixture",
            "verify",
            "--authorise-with",
            "browser",
        ],
        &[
            "vault",
            "profiles",
            "browser-fixture",
            "devices",
            "add",
            "foreign",
        ],
        &[
            "vault",
            "profiles",
            "browser-fixture",
            "devices",
            "remove",
            "browser",
        ],
    ] {
        let out = fixture.invoke(args);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "old reader unexpectedly accepted RPP2: {args:?}"
        );
        assert!(
            error.contains("invalid protected Profile"),
            "unexpected fail-closed diagnostic for {args:?}: {error}"
        );
        eprintln!(
            "old {args:?}: exit {:?}, invalid protected Profile",
            out.status.code()
        );
        assert!(
            fs::read(fixture.vault())? == before,
            "old reader modified encrypted Vault bytes"
        );
        assert!(
            fs::read(&archive)? == archive_before,
            "old reader modified signed archive bytes"
        );
    }
    let _ = fixture.invoke(&["session", "stop"]);
    assert!(fs::read(fixture.vault())? == before);
    assert!(fs::read(&archive)? == archive_before);

    // A current reader can still open the unchanged RPP2 via either the
    // enrolled secret or independently saved recovery and verify its payload.
    let vault = VaultDirectory::open_staged_v3(&vault_dir, &outer)?;
    assert_eq!(
        vault.protected_profile_info("browser-fixture")?.providers,
        [FidoProvider::browser()]
    );
    let opened = vault.unlock_fido_profile("browser-fixture", &browser_response)?;
    assert_eq!(
        opened.open(&archive)?.get_file(&payload)?,
        b"synthetic compatibility payload"
    );
    opened.lock();
    let recovered = vault.unlock_protected_profile("browser-fixture", &recovery)?;
    assert_eq!(
        recovered.open(&archive)?.get_file(&payload)?,
        b"synthetic compatibility payload"
    );
    recovered.lock();
    Ok(())
}
