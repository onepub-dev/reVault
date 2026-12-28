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
    profile(
        "work create --device --label home --touch-only --label office",
        true,
    );
    let devices = profile("work devices ls", true);
    assert!(devices.contains("home") && devices.contains("office"));
    assert!(devices.contains("Offline recovery: no"));
    profile("work devices verify office", true);
    profile("work devices remove home", false);
    profile("work devices add travel --authorise-with missing", false);
    assert!(!profile("work devices list", true).contains("travel"));
    profile("work devices add travel --authorise-with office", true);
    profile("work devices add travel", false);
    profile("work devices verify travel", true);
    profile("work devices remove travel", true);
    profile("work devices verify travel", false);
    profile("work keys add legacy", true);
    assert!(profile("work keys list", true).contains("legacy"));
    profile("work keys remove legacy", true);
    assert!(!profile("work devices list", true).contains("legacy"));
    profile("travel create --protect device", true);
    profile("travel devices add backup --authorise-with primary", true);
    profile("travel devices verify backup", true);
    profile(
        "travel devices add web --provider browser --authorise-with backup",
        true,
    );
    profile("travel devices verify web", true);
    profile("travel verify", false);
    profile("travel devices remove web --authorise-with primary", true);
    profile("travel verify --recover --profile-stdin", true);
    profile("travel protect vault --recover --profile-stdin", true);
    profile(
        "travel protect --device --label replacement --label safe --touch-only",
        true,
    );
    profile("travel devices verify replacement", true);
    profile("travel devices verify safe", true);
    profile("travel protect device --label desk --label desk", false);
    profile("travel protect device --label a --label b --label c", false);
    profile("travel verify --authorise-with safe", true);
    profile("travel verify --recover --profile-stdin", false);
    // Exercise browser provider metadata and dispatch with synthetic credentials
    // only; the independent browser transport is qualified separately.
    profile(
        "travel devices add browser --provider browser --authorise-with safe",
        false,
    );
    assert!(!profile("travel devices list", true).contains("browser passkey"));
    profile(
        "cloud create --device --provider browser --touch-only",
        false,
    );
    profile(
        "cloud create --device --provider browser --label one --label two",
        false,
    );
    profile(
        "cloud create --device --provider browser --label laptop",
        true,
    );
    let devices = profile("cloud devices list", true);
    assert!(devices.contains("laptop") && devices.contains("browser passkey (may sync"));
    assert!(devices.contains("Offline recovery: yes"));
    let profiles = profile("list", true);
    assert!(profiles.contains("browser passkey (may sync)"));
    profile("cloud verify", true);
    profile("cloud devices verify laptop", true);
    profile(
        "cloud devices add usb --provider native --authorise-with laptop",
        true,
    );
    profile("cloud verify", false);
    profile("cloud verify --authorise-with usb", true);
    profile("cloud verify --authorise-with laptop", true);
    profile("cloud devices rename laptop renamed", false);
    profile(
        "cloud devices rename laptop renamed --authorise-with usb",
        true,
    );
    profile("cloud devices verify laptop", false);
    profile("cloud devices verify renamed", true);
    profile("cloud devices remove usb --authorise-with usb", false);
    profile("cloud devices remove usb --authorise-with renamed", true);
    profile("cloud devices verify usb", false);
    profile("cloud rename cloud2 --authorise-with renamed", true);
    profile("cloud2 devices verify renamed", true);
    profile("cloud2 verify --recover --profile-stdin", true);
    invoke(false, &["session", "stop"], true);
}
