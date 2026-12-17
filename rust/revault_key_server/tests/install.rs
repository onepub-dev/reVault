#![cfg(target_os = "linux")]

use std::process::Command;

#[test]
fn missing_sudo_stops_install_before_any_system_changes() {
    // Never reach the system installer or invoke real sudo.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_revault_key_server"))
        .env("PATH", dir.path())
        .env("REVAULT_KEY_SERVER_LOG", dir.path().join("test.log"))
        .arg("install")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("could not start sudo"));
}
