#![cfg(target_os = "linux")]
mod common;

use common::CommandTestExt;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lbx"))
        .args(args)
        .env("LOCKBOX_VAULT_PASSWORD", "synthetic test vault password")
        .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
        .env_remove("LOCKBOX_PASSWORD")
        .env_remove("LOCKBOX_KEY")
        .test_output()
        .unwrap()
}

fn ok(args: &[&str]) -> String {
    let out = run(args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

// Run this same test in a real controlling terminal. The outer terminal stays
// alive while the nested terminal switches Vaults under the same OS account.
fn terminal(root: &Path, role: &str) {
    let exe = std::env::current_exe().unwrap();
    let quoted = exe.to_str().unwrap().replace('\'', "'\\''");
    let result = Command::new("script")
        .args([
            "-qec",
            &format!("'{quoted}' --exact terminal_vaults --nocapture"),
            "/dev/null",
        ])
        .current_dir(root)
        .env("REVAULT_TEST_TERMINAL_ROLE", role)
        .env("LOCKBOX_VAULT_DIR", root.join("vault"))
        .env("LOCKBOX_SESSION_AGENT_DIR", root.join("session"))
        .env("LOCKBOX_AGENT_CONFIG", root.join("config.toml"))
        .test_output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
}

#[test]
fn terminal_vaults() {
    let Ok(role) = std::env::var("REVAULT_TEST_TERMINAL_ROLE") else {
        let dir = tempfile::tempdir().unwrap();
        terminal(dir.path(), "outer");
        return;
    };
    let root = std::env::current_dir().unwrap();
    if role == "outer" {
        assert!(!run(&["vault", "create", "bad/name"]).status.success());
        for name in ["one", "two"] {
            fs::create_dir(name).unwrap();
            ok(&["vault", "create", name]);
            ok(&["--vault", name, &format!("{name}/config.lbox"), "create"]);
            ok(&["--vault", name, "a@config", "open"]);
            ok(&[
                "--vault",
                name,
                "a@config",
                "variables",
                "set",
                "MARKER",
                name,
            ]);
            ok(&["--vault", name, "session", "stop"]);
        }
        let list = ok(&["vault", "ls"]);
        assert!(
            list.contains("user:one") && list.contains("user:two"),
            "{list}"
        );
        assert!(ok(&["--vault", "user:one", "vault", "profiles", "ls"]).contains("default"));
        assert!(ok(&["--vault", "./vaults/two", "session"]).contains("vaults/two"));
    }
    ok(&["session", "default", "--vault", "one"]);
    if role == "inner" {
        let fresh = ok(&["session"]);
        assert!(fresh.contains("Default lockbox:\n  none"), "{fresh}");
        assert!(fresh.contains("Open lockboxes:\n  none"), "{fresh}");
    }
    ok(&["session", "default", "@config"]);
    ok(&["open"]);
    let helper = Command::new(env!("CARGO_BIN_EXE_lbxv"))
        .arg("MARKER")
        .env_remove("LOCKBOX_KEY")
        .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
        .test_output()
        .unwrap();
    assert!(
        helper.status.success(),
        "{}",
        String::from_utf8_lossy(&helper.stderr)
    );
    assert_eq!(helper.stdout, b"one");
    assert_eq!(ok(&["variables", "get", "MARKER"]).trim(), "one");
    if role == "outer" {
        terminal(&root, "inner");
        let status = ok(&["session"]);
        assert!(
            status.contains("Open lockboxes:\n  ") && !status.contains("Open lockboxes:\n  none"),
            "{status}"
        );
        assert_eq!(ok(&["variables", "get", "MARKER"]).trim(), "one");
    } else {
        assert!(!run(&["session", "default", "--vault", "missing"])
            .status
            .success());
        assert!(!run(&["--vault", "missing", "session"]).status.success());
        assert!(!run(&[
            "--vault",
            "two",
            "one/config.lbox",
            "variables",
            "get",
            "MARKER"
        ])
        .status
        .success());
        ok(&["--vault", "two", "@config", "open"]);
        assert_eq!(
            ok(&["--vault", "two", "@config", "variables", "get", "MARKER"]).trim(),
            "two"
        );
        assert_eq!(ok(&["variables", "get", "MARKER"]).trim(), "one");
        ok(&["session", "default", "--vault", "two"]);
        ok(&["session", "default", "a@config"]);
        assert_eq!(ok(&["variables", "get", "MARKER"]).trim(), "two");
        ok(&["session", "default", "--vault", "one"]);
        let back = ok(&["session"]);
        assert!(back.contains("one/config.lbox"), "{back}");
        assert!(back.contains("Open lockboxes:\n  none"), "{back}");
        assert!(!run(&["variables", "get", "MARKER"]).status.success());
        ok(&["open"]);
        assert_eq!(ok(&["variables", "get", "MARKER"]).trim(), "one");
    }
    ok(&["session", "default", "--clear-vault"]);
    assert!(ok(&["session"]).contains("Default lockbox:\n  none"));
    ok(&["session", "stop"]);
}
