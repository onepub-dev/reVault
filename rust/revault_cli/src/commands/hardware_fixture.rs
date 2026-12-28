//! Linux test harness only. Each invocation parses CLI arguments and reopens
//! persisted state in a fresh process. Only the hardware and private UI are simulated.
use super::context::CliResult;
use revault_vault_api::SecretString;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::process::{Command, Stdio};

const CHILD: &str = "REVAULT_TEST_HARDWARE_ARGS";
pub(super) const CODE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

pub(super) fn active() -> bool {
    std::env::var_os(CHILD).is_some()
}

pub(super) fn response(label: &str, salt: &[u8; 32]) -> CliResult<SecretString> {
    let digest = Sha256::new()
        .chain_update(salt)
        .chain_update(label)
        .finalize();
    Ok(SecretString::try_from_slice(&digest)?)
}

pub(super) fn system_envelope() -> Option<Vec<u8>> {
    active().then(|| [b"RVS1".as_slice(), &[0; 16], b"YWJj"].concat())
}

// The session launcher re-execs the current binary with __agent. In a test
// executable that argument is a test filter, so forward it to normal dispatch.
#[test]
fn __agent() {
    if active() && std::env::args().nth(1).as_deref() == Some("__agent") {
        super::run().unwrap();
    }
}

#[test]
fn hardware_cli_lifecycle() {
    if let Ok(args) = std::env::var(CHILD) {
        let args = serde_json::from_str(&args).unwrap();
        if let Err(error) = super::run_args(args) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    // Stand in for systemd's credential delivery to a service without a TPM.
    std::fs::write(
        root.join("revault-00000000000000000000000000000000"),
        &CODE[..32],
    )
    .unwrap();
    let invoke = |system: bool, args: &[&str], success: bool| {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "commands::hardware_fixture::hardware_cli_lifecycle",
            "--nocapture",
        ])
        .current_dir(root)
        .env(CHILD, serde_json::to_string(args).unwrap())
        .env("XDG_STATE_HOME", root.join("state"))
        .env(
            "LOCKBOX_VAULT_DIR",
            root.join(if system { "system" } else { "user" }),
        )
        .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
        .env("LOCKBOX_AGENT_PREVENT_SLEEP", "false")
        .env("LOCKBOX_AGENT_TERMINATE_ON_SUSPEND", "false")
        .env("LOCKBOX_SESSION_AGENT_DIR", root.join("agent"))
        .env("CREDENTIALS_DIRECTORY", root)
        .env_remove("LOCKBOX_KEY")
        .env_remove("LOCKBOX_PASSWORD")
        .env_remove("LOCKBOX_VAULT_PASSWORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        if !system {
            cmd.env("LOCKBOX_VAULT_PASSWORD", "isolated hardware fixture");
        }
        let mut child = cmd.spawn().unwrap();
        if args.contains(&"--recover") {
            writeln!(child.stdin.take().unwrap(), "{CODE}").unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.success(), success, "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    invoke(true, &["vault", "create", "--machine", "--system"], true);
    invoke(true, &["vault", "create", "--machine", "--system"], false);
    invoke(true, &["session", "auto-open", "disable", "--yes"], true);
    for file in ["one.pub", "two.pub"] {
        invoke(
            true,
            &[
                "vault", "profiles", "default", "keys", "export", file, "--system",
            ],
            true,
        );
    }
    let first = std::fs::read(root.join("one.pub")).unwrap();
    assert!(!first.is_empty());
    assert_eq!(first, std::fs::read(root.join("two.pub")).unwrap());
    invoke(false, &["vault", "create"], true);
    invoke(false, &["session", "auto-open", "disable", "--yes"], true);
    let profile = |tail: &str, ok| {
        let mut args = vec!["vault", "profiles"];
        args.extend(tail.split_whitespace());
        invoke(false, &args, ok)
    };
    let global = |tail: &str, ok| {
        let mut args = vec!["vault", "fido2"];
        args.extend(tail.split_whitespace());
        invoke(false, &args, ok)
    };
    global("link home work home", false);
    global("migrate home work home", false);
    profile("work create --protect fido2 --label unknown", false);
    for name in [
        "home",
        "office",
        "travel",
        "legacy",
        "primary",
        "backup",
        "replacement",
        "safe",
    ] {
        global(&format!("add {name}"), true);
    }
    profile(
        "work create --protect fido2 --label home --touch-only --label office",
        true,
    );
    let devices = profile("work fido2 ls", true);
    assert!(devices.contains("home") && devices.contains("office"));
    assert!(devices.contains("Offline recovery: no"));
    profile("work fido2 verify office", true);
    profile("work fido2 remove home", false);
    profile("work fido2 add travel --authorise-with missing", false);
    assert!(!profile("work fido2 list", true).contains("travel"));
    profile("work fido2 add travel --authorise-with office", true);
    profile("work fido2 add travel", false);
    profile("work fido2 verify travel", true);
    profile("work fido2 remove travel", true);
    profile("work fido2 verify travel", false);
    profile("work keys add legacy --provider security-key", true);
    assert!(profile("work keys list", true).contains("legacy"));
    profile(
        "work keys rename legacy renamed-legacy --authorise-with office",
        true,
    );
    assert!(profile("work keys list", true).contains("renamed-legacy"));
    profile("work keys remove renamed-legacy", true);
    assert!(!profile("work fido2 list", true).contains("legacy"));
    profile("travel create --protect fido2", true);
    profile("travel fido2 add backup --authorise-with primary", true);
    profile("travel fido2 verify backup", true);
    profile("travel fido2 add unknown", false);
    profile(
        "travel fido2 add web --provider browser --authorise-with backup",
        true,
    );
    profile("travel fido2 verify web", true);
    profile("travel verify", false);
    profile("travel fido2 remove web --authorise-with primary", true);
    profile("travel verify --recover --profile-stdin", true);
    profile("travel protect vault --recover --profile-stdin", true);
    profile(
        "travel protect fido2 --provider security-key --label replacement --label safe --touch-only",
        true,
    );
    profile("travel fido2 verify replacement", true);
    profile("travel fido2 verify safe", true);
    profile("travel protect fido2 --label desk --label desk", false);
    profile("travel protect fido2 --label a --label b --label c", false);
    profile("travel verify --authorise-with safe", true);
    profile("travel verify --recover --profile-stdin", false);
    assert!(global("status", true).contains("linked [home, office]"));
    global("rename home everyday", true);
    assert!(profile("work fido2 list", true).contains("Vault FIDO2 key: everyday"));
    profile("work fido2 verify everyday", true);
    profile("work verify --authorise-with everyday", true);
    global("remove everyday --confirm", false);
    global("add spare", true);
    profile("work fido2 add spare", true);
    global("verify spare", false);
    profile("travel fido2 add spare", true);
    assert!(global("verify spare", true).contains("2 of 2"));
    global("remove spare", false);
    profile("work fido2 verify spare", true);
    global("remove spare --confirm", true);
    profile("work fido2 verify spare", false);
    profile("travel fido2 verify spare", false);
    profile("work fido2 verify home", true);
    // Exercise browser provider metadata and dispatch with synthetic credentials
    // only; the independent browser transport is qualified separately.
    profile(
        "travel fido2 add browser --provider browser --authorise-with safe",
        false,
    );
    assert!(!profile("travel fido2 list", true).contains("browser passkey"));
    profile(
        "cloud create --protect fido2 --provider browser --touch-only",
        false,
    );
    profile(
        "cloud create --protect fido2 --provider browser --label one --label two",
        false,
    );
    profile(
        "cloud create --protect fido2 --provider browser --label laptop",
        true,
    );
    let devices = profile("cloud fido2 list", true);
    assert!(devices.contains("laptop") && devices.contains("browser passkey (may sync"));
    assert!(devices.contains("Offline recovery: yes"));
    let profiles = profile("list", true);
    assert!(profiles.contains("browser passkey (may sync)"));
    profile("cloud verify", true);
    profile("cloud fido2 browser laptop manual", true);
    profile("cloud fido2 browser laptop default", true);
    profile("cloud fido2 verify laptop", true);
    global("add usb", true);
    profile(
        "cloud fido2 add usb --provider security-key --authorise-with laptop",
        true,
    );
    profile("cloud verify", false);
    profile("cloud verify --authorise-with usb", true);
    profile("cloud verify --authorise-with laptop", true);
    profile("cloud fido2 rename laptop renamed", false);
    profile(
        "cloud fido2 rename laptop renamed --authorise-with usb",
        true,
    );
    profile("cloud fido2 verify laptop", false);
    profile("cloud fido2 verify renamed", true);
    profile("cloud fido2 remove usb --authorise-with usb", false);
    let status = global("status", true);
    assert!(status.contains("cloud  linked [usb]") && status.contains("browser [renamed]"));
    global("remove usb --confirm --authorise-with usb", false);
    global("remove usb --confirm --authorise-with renamed", true);
    profile("cloud fido2 verify usb", false);
    profile("cloud rename cloud2 --authorise-with renamed", true);
    profile("cloud2 fido2 verify renamed", true);
    profile("cloud2 verify --recover --profile-stdin", true);
    invoke(false, &["session", "stop"], true);
}

#[test]
#[ignore = "requires the previous 0.7 CLI to create a genuine structure 3 Vault"]
fn vault_device_upgrade_from_previous_cli() -> CliResult<()> {
    use revault_vault_api::{FidoCredential, FidoPolicy, ProfileEnrollment, VaultDirectory};
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let source = root.join("vault");
    let password = "isolated hardware migration";
    let invoke =
        |binary: &std::path::Path, args: &[&str], legacy: bool, input: &str, success: bool| {
            let mut cmd = Command::new(binary);
            cmd.current_dir(root)
                .env("LOCKBOX_VAULT_DIR", &source)
                .env("LOCKBOX_VAULT_PASSWORD", password)
                .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
                .env("LOCKBOX_AGENT_PREVENT_SLEEP", "false")
                .env("LOCKBOX_AGENT_TERMINATE_ON_SUSPEND", "false")
                .env("LOCKBOX_SESSION_AGENT_DIR", root.join("agent"))
                .env_remove("LOCKBOX_PASSWORD")
                .env_remove("LOCKBOX_KEY");
            if legacy {
                cmd.args(args);
            } else {
                cmd.args([
                    "--exact",
                    "commands::hardware_fixture::hardware_cli_lifecycle",
                    "--nocapture",
                ])
                .env(CHILD, serde_json::to_string(args).unwrap());
            }
            let mut child = cmd
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert_eq!(output.status.success(), success, "{args:?}: {output:?}");
            if !success {
                assert!(String::from_utf8_lossy(&output.stderr).contains("migration cancelled"));
            }
            String::from_utf8(output.stdout).unwrap()
        };
    let baseline =
        std::path::PathBuf::from(std::env::var_os("REVAULT_MIGRATION_BASELINE_BIN").unwrap());
    invoke(&baseline, &["vault", "init"], true, "", true);
    invoke(&baseline, &["session", "stop"], true, "", true);
    // Older binaries cannot enrol simulated hardware. Set up two legacy
    // credentials through the original Profile API in this disposable Vault.
    let vault = VaultDirectory::open_staged_v3(
        &source,
        &SecretString::try_from_slice(password.as_bytes())?,
    )?;
    for name in ["alpha", "beta"] {
        let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        let secret = response(name, factors.challenge())?;
        factors.add_device(
            FidoCredential {
                id: name.into(),
                public_key: "fixture".into(),
            },
            secret,
        )?;
        factors.set_recovery(SecretString::try_from_slice(CODE.as_bytes())?)?;
        if name == "alpha" {
            factors.add_named_device_with_provider(
                "web",
                FidoCredential {
                    id: "browser:web".into(),
                    public_key: "fixture".into(),
                },
                response("browser:web", factors.challenge())?,
                revault_vault_api::FidoProvider::browser(),
            )?;
        }
        vault.create_protected_password_profile(name, factors)?;
    }
    drop(vault);
    let original = std::fs::read(source.join("local-vault.lbox"))?;
    let current = std::env::current_exe()?;
    // Cancel after the first slot has been rewritten on the staging copy.
    invoke(
        &current,
        &["doctor", "migrate", "all", "--replace"],
        false,
        "everyday\n\n",
        false,
    );
    assert_eq!(std::fs::read(source.join("local-vault.lbox"))?, original);
    invoke(
        &current,
        &["doctor", "migrate", "all", "--replace"],
        false,
        "everyday\neveryday\n",
        true,
    );
    assert_eq!(
        std::fs::read(root.join("vault.v3-v4.pre-migration/local-vault.lbox"))?,
        original
    );
    assert!(invoke(
        &current,
        &["vault", "fido2", "verify", "everyday"],
        false,
        "",
        true
    )
    .contains("2 of 2"));
    invoke(
        &current,
        &["vault", "profiles", "alpha", "fido2", "verify", "web"],
        false,
        "",
        true,
    );
    assert!(invoke(
        &current,
        &["doctor", "migrate", "vault", "--replace"],
        false,
        "",
        true
    )
    .contains("No migration needed"));
    invoke(&current, &["session", "stop"], false, "", true);
    Ok(())
}
