use std::fs;
use std::io::{IsTerminal, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

const UNIT_PATH: &str = "/etc/systemd/system/revault_key_server.service";
const INSTALL_BINARY_PATH: &str = "/usr/local/bin/revault_key_server";
const CONFIG_DIR: &str = "/etc/revault";
/// Default signed configuration Lockbox.
pub const CONFIG_PATH: &str = "/etc/revault/key-server.lbox";
/// Dedicated root-provisioned machine Vault for the system service.
pub const VAULT_DIR: &str = "/etc/revault/vault";

/// Recover the settings chosen when installing this unit, including the pinned signer.
pub fn installed_options() -> Option<(String, String, String)> {
    let unit = fs::read_to_string(UNIT_PATH).ok()?;
    unit_options(&unit)
}

fn unit_options(unit: &str) -> Option<(String, String, String)> {
    let line = unit
        .lines()
        .find_map(|line| line.strip_prefix("ExecStart="))?;
    match line.split_ascii_whitespace().collect::<Vec<_>>().as_slice() {
        [_, "run", "--config", file, "--profile", profile, "--owner", owner] => {
            Some((file.to_string(), profile.to_string(), owner.to_string()))
        }
        _ => None,
    }
}
const LEGACY_CONFIG_PATH: &str = "/etc/lockbox/key-server.toml";
const STATE_DIR: &str = "/var/lib/revault-key-server";
const CACHE_DIR: &str = "/var/cache/revault-key-server";
const USER: &str = "revault-publish";

/// Install the service and restart it with the selected binary and configuration.
pub fn install_systemd(
    path: &str,
    profile: &str,
    owner: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    require_root("install")?;
    let args = service_arguments(path, profile, owner)?;
    let credential = revault_vault_api::machine::system_directive(Path::new(VAULT_DIR))?;
    // Ask before modifying the binary, configuration, permissions or unit.
    if std::io::stdin().is_terminal()
        && systemctl_state(&["is-active", "revault_key_server.service"]) == "active"
    {
        eprint!("The key server is running. Install and restart it now? [y/N] ");
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !restart_confirmed(&answer) {
            println!("Installation cancelled. The running service is unchanged.");
            return Ok(());
        }
    }
    let user_created = ensure_user()?;
    if user_created {
        println!("created service account: {USER}");
    }
    fs::create_dir_all(CONFIG_DIR)?;
    fs::create_dir_all(STATE_DIR)?;
    fs::create_dir_all(CACHE_DIR)?;
    set_dir_permissions(CONFIG_DIR, 0o755)?;
    set_dir_permissions(STATE_DIR, 0o750)?;
    set_dir_permissions(CACHE_DIR, 0o750)?;
    // Reinstalling must also repair files created by an earlier direct `sudo`
    // run. In particular, a root-owned `server.secret` prevents the service
    // account from opening an otherwise writable state directory.
    chown_tree(STATE_DIR)?;
    chown_tree(CACHE_DIR)?;
    install_binary()?;
    let group = format!("root:{USER}");
    for file in [
        path,
        "/etc/revault/vault/local-vault.lbox",
        "/etc/revault/vault/local-vault.machine",
    ] {
        if !fs::symlink_metadata(file)?.is_file() {
            return Err(format!("expected a regular file: {file}").into());
        }
        chown_owner_group(&group, file)?;
        set_file_permissions(file, 0o640)?;
    }
    chown_owner_group(&group, VAULT_DIR)?;
    set_dir_permissions(VAULT_DIR, 0o750)?;
    fs::write(
        UNIT_PATH,
        unit_file(INSTALL_BINARY_PATH, &credential, &args),
    )?;
    run("systemctl", &["daemon-reload"])?;
    run("systemctl", &["enable", "revault_key_server.service"])?;
    run("systemctl", &["reset-failed", "revault_key_server.service"])?;
    println!("Restarting revault_key_server with {path}...");
    if let Err(err) = run("systemctl", &["restart", "revault_key_server.service"]) {
        return Err(format!(
            "{err}\nRun `sudo {INSTALL_BINARY_PATH} doctor` for an English diagnostic, then inspect logs with:\n  sudo journalctl -u revault_key_server -n 50 --no-pager"
        )
        .into());
    }
    verify_installation()?;
    println!("installed revault_key_server systemd service");
    Ok(())
}

fn restart_confirmed(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Run the same diagnostic report an administrator can request with `doctor`,
/// then make the install fail if systemd did not keep the process running.
/// `systemctl restart` can succeed merely because systemd launched the process;
/// it does not prove the server stayed alive long enough to initialise.
fn verify_installation() -> Result<(), Box<dyn std::error::Error>> {
    // Give a fast startup failure (for example, unreadable config or state
    // directory) a chance to be reported by systemd before checking it.
    thread::sleep(Duration::from_millis(250));

    println!("Verifying installation:");
    let output = Command::new(INSTALL_BINARY_PATH).arg("doctor").output()?;
    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    if !output.status.success() {
        return Err(format!(
            "installation checks failed (doctor exited with {status}). Resolve the diagnostic above, then run:\n  sudo {INSTALL_BINARY_PATH} doctor",
            status = output.status
        )
        .into());
    }

    let active = systemctl_state(&["is-active", "revault_key_server.service"]);
    if active != "active" {
        return Err(format!(
            "the service was installed but did not start successfully (current state: {state}). Check the service journal:\n  sudo journalctl -u revault_key_server -n 50 --no-pager",
            state = human_active(&active)
        )
        .into());
    }
    println!("Installation checks passed: service is running.");
    Ok(())
}

fn install_binary() -> Result<(), Box<dyn std::error::Error>> {
    let current = std::env::current_exe()?;
    let target = Path::new(INSTALL_BINARY_PATH);
    println!(
        "Installer v{} from {}",
        env!("CARGO_PKG_VERSION"),
        current.display()
    );
    if current == target {
        println!("Reusing {INSTALL_BINARY_PATH}. To upgrade, run install from the new executable.");
        set_file_permissions(INSTALL_BINARY_PATH, 0o755)?;
    } else {
        replace_binary(&current, target).map_err(|err| {
            format!("could not install server executable at {INSTALL_BINARY_PATH}: {err}")
        })?;
        println!("Installed executable at {INSTALL_BINARY_PATH}");
    }
    Ok(())
}

fn replace_binary(source: &Path, target: &Path) -> std::io::Result<()> {
    // Linux refuses to overwrite a running executable. Rename a complete
    // replacement on the same filesystem before restarting the service.
    let mut staged = tempfile::NamedTempFile::new_in(target.parent().unwrap())?;
    std::io::copy(&mut fs::File::open(source)?, staged.as_file_mut())?;
    #[cfg(unix)]
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    staged.persist(target)?;
    Ok(())
}

/// Returns the uninstall systemd.
pub fn uninstall_systemd(purge_data: bool) -> Result<(), Box<dyn std::error::Error>> {
    let command = if purge_data {
        "uninstall --purge-data"
    } else {
        "uninstall"
    };
    require_root(command)?;
    let _ = run("systemctl", &["stop", "revault_key_server.service"]);
    let _ = run("systemctl", &["disable", "revault_key_server.service"]);
    if Path::new(UNIT_PATH).exists() {
        fs::remove_file(UNIT_PATH)?;
    }
    run("systemctl", &["daemon-reload"])?;
    if purge_data {
        let _ = fs::remove_dir_all(STATE_DIR);
        let _ = fs::remove_dir_all(CACHE_DIR);
        // Keep the independently managed Lockbox and Vault for recovery.
    }
    println!("uninstalled revault_key_server systemd service");
    Ok(())
}

/// Starts systemd.
pub fn start_systemd() -> Result<(), Box<dyn std::error::Error>> {
    require_root("start")?;
    run("systemctl", &["reset-failed", "revault_key_server.service"])?;
    run("systemctl", &["start", "revault_key_server.service"])?;
    println!("reVault key server started");
    Ok(())
}

/// Stops systemd.
pub fn stop_systemd() -> Result<(), Box<dyn std::error::Error>> {
    require_root("stop")?;
    run("systemctl", &["stop", "revault_key_server.service"])?;
    println!("reVault key server stopped");
    Ok(())
}

/// Returns the print status.
pub fn print_status(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    require_root("doctor")?;
    let installed = Path::new(UNIT_PATH).exists();
    let enabled = systemctl_state(&["is-enabled", "revault_key_server.service"]);
    let active = systemctl_state(&["is-active", "revault_key_server.service"]);
    let result = systemctl_show("Result");
    let exec_status = systemctl_show("ExecMainStatus");
    let main_pid = systemctl_show("MainPID");

    println!("reVault key server v{}", env!("CARGO_PKG_VERSION"));
    println!();
    println!("Service");
    println!("  Installed: {}", yes_no(installed));
    println!("  Enabled at boot: {}", human_enabled(&enabled));
    println!("  Current state: {}", human_active(&active));
    println!("  Unit: {UNIT_PATH}");
    if active == "active" {
        println!("  Main PID: {main_pid}");
        let modified = fs::metadata(path).and_then(|m| m.modified()).ok();
        println!("{}", config_freshness(service_started_at(), modified));
    }

    println!();
    println!("Configuration");
    println!("  Path: {path}");
    println!("  Present: {}", yes_no(Path::new(path).exists()));
    println!(
        "  Service account can read it: {}",
        service_can_read_path(path)
    );
    println!("  State directory: {STATE_DIR}");
    println!(
        "  State directory present: {}",
        yes_no(Path::new(STATE_DIR).exists())
    );
    println!(
        "  Service account can write state: {}",
        service_can_write_path(STATE_DIR)
    );
    println!();
    println!("Logs (systemd journal)");
    println!("  Recent entries: sudo journalctl -u revault_key_server -n 50 --no-pager");
    println!("  Follow live:    sudo journalctl -u revault_key_server -f");
    println!("  Errors:         sudo journalctl -u revault_key_server -p err -n 50 --no-pager");
    if Path::new(LEGACY_CONFIG_PATH).exists() {
        println!();
        println!("Migration warning");
        println!("  Legacy configuration found at {LEGACY_CONFIG_PATH}.");
        println!("  The current installer uses {path}; migrate settings before restarting.");
    }

    if installed {
        println!();
        println!("Startup diagnostics");
        println!("  Systemd result: {result}");
        println!("  Process exit status: {exec_status}");
        if result == "exit-code" && exec_status == "203" {
            println!(
                "  Problem: systemd could not execute the configured server binary (203/EXEC)."
            );
            println!(
                "  Check that the executable exists and is executable by the service account."
            );
        } else if startup_failed(&active, &result) {
            println!("  Problem: the last service start failed.");
            print_recent_service_log();
        }
    }
    std::io::stdout().flush()?;
    Ok(())
}

fn service_started_at() -> Option<chrono::DateTime<chrono::Utc>> {
    // systemctl's default presentation uses the host locale and omits microseconds.
    let output = Command::new("systemctl")
        .env("LC_ALL", "C")
        .args([
            "show",
            "revault_key_server.service",
            "--property=ExecMainStartTimestamp",
            "--timestamp=us+utc",
            "--value",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_start_time(std::str::from_utf8(&output.stdout).ok()?.trim())
}

fn parse_start_time(text: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::NaiveDateTime::parse_from_str(text, "%a %Y-%m-%d %H:%M:%S%.f UTC")
        .ok()
        .map(|time| time.and_utc())
}

fn config_freshness(
    started: Option<chrono::DateTime<chrono::Utc>>,
    modified: Option<std::time::SystemTime>,
) -> String {
    let Some(started) = started else {
        return "  Cannot determine whether the configuration changed since startup.".into();
    };
    let display = |time: chrono::DateTime<chrono::Utc>| {
        time.with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M:%S %:z")
            .to_string()
    };
    let mut report = format!("  Service started: {}", display(started));
    let Some(modified) = modified.map(chrono::DateTime::<chrono::Utc>::from) else {
        report.push_str("\n  Configuration modification time unavailable.");
        return report;
    };
    report.push_str(&format!(
        "\n  Configuration last modified: {}",
        display(modified)
    ));
    if modified > started {
        report.push_str("\n  WARNING: The configuration file changed after the service started.\n  The running server may still be using the previous settings.\n  After checking the file, run: sudo systemctl restart revault_key_server");
    }
    report
}

fn startup_failed(active: &str, result: &str) -> bool {
    // During RestartSec systemd reports activating and retains the last result.
    active == "failed"
        || (active == "activating" && !matches!(result, "success" | "not available" | ""))
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "YES"
    } else {
        "NO"
    }
}

fn human_enabled(value: &str) -> &str {
    match value {
        "enabled" => "YES",
        "disabled" => "NO",
        other => other,
    }
}

fn human_active(value: &str) -> &str {
    match value {
        "active" => "RUNNING",
        "inactive" => "STOPPED",
        "failed" => "FAILED",
        other => other,
    }
}

fn systemctl_show(property: &str) -> String {
    systemctl_value(&[
        "show",
        "revault_key_server.service",
        &format!("--property={property}"),
        "--value",
    ])
    .unwrap_or_else(|| "not available".to_string())
}

fn systemctl_state(args: &[&str]) -> String {
    let output = Command::new("systemctl").args(args).output();
    match output {
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if text.is_empty() {
                "not available".to_string()
            } else {
                text
            }
        }
        Err(_) => "not available".to_string(),
    }
}

fn print_recent_service_log() {
    let Ok(output) = Command::new("journalctl")
        .args(["-u", "revault_key_server.service", "-n", "20", "--no-pager"])
        .output()
    else {
        return;
    };
    if output.status.success() {
        println!("  Recent service journal:");
        print!("{}", String::from_utf8_lossy(&output.stdout));
    }
}

/// Returns the service can read path.
pub fn service_can_read_path(path: &str) -> &'static str {
    service_path_access("-r", path)
}

/// Returns the service can write path.
pub fn service_can_write_path(path: &str) -> &'static str {
    service_path_access("-w", path)
}

fn service_path_access(flag: &str, path: &str) -> &'static str {
    let output = Command::new("runuser")
        .args(["-u", USER, "--", "test", flag, path])
        .output();
    match output {
        Ok(output) if output.status.success() => "YES",
        Ok(output) => {
            let detail = String::from_utf8_lossy(&output.stderr);
            if detail.contains("may only be used by root") {
                "RUN DOCTOR WITH SUDO"
            } else {
                "NO"
            }
        }
        Err(_) => "UNAVAILABLE",
    }
}

fn require_root(command: &str) -> Result<(), Box<dyn std::error::Error>> {
    if unsafe { libc_geteuid() } != 0 {
        let executable = std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| "revault_key_server".to_string());
        return Err(format!(
            "`{command}` requires administrator privileges. Run:\n  {}",
            sudo_command(&executable, command)
        )
        .into());
    }
    Ok(())
}

fn sudo_command(executable: &str, command: &str) -> String {
    if command == "install" {
        return format!("sudo '{}' install", executable.replace('\'', "'\\''"));
    }
    format!("sudo revault_key_server {command}")
}

#[cfg(unix)]
unsafe fn libc_geteuid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    unsafe { geteuid() }
}

#[cfg(not(unix))]
unsafe fn libc_geteuid() -> u32 {
    1
}

fn ensure_user() -> Result<bool, Box<dyn std::error::Error>> {
    // `id` writes "no such user" to stderr when the account is absent. That
    // is the normal first-install path, not an error, so capture the result
    // instead of leaking the diagnostic to the administrator.
    if Command::new("id")
        .arg("-u")
        .arg(USER)
        .output()?
        .status
        .success()
    {
        return Ok(false);
    }
    run(
        "useradd",
        &[
            "--system",
            "--user-group",
            "--home-dir",
            STATE_DIR,
            "--shell",
            "/usr/sbin/nologin",
            USER,
        ],
    )?;
    Ok(true)
}

fn run(command: &str, args: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(command).args(args).output()?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if detail.is_empty() {
            format!("exit status {}", output.status)
        } else {
            detail
        };
        return Err(format!("{command} failed: {detail}").into());
    }
    Ok(())
}

fn systemctl_value(args: &[&str]) -> Option<String> {
    let output = Command::new("systemctl").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn chown_tree(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    run(
        "chown",
        &[
            "--recursive",
            "--no-dereference",
            &format!("{USER}:{USER}"),
            path,
        ],
    )
}

fn chown_owner_group(owner_group: &str, path: &str) -> Result<(), Box<dyn std::error::Error>> {
    run("chown", &[owner_group, path])
}

#[cfg(unix)]
fn set_dir_permissions(path: &str, mode: u32) -> Result<(), Box<dyn std::error::Error>> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_dir_permissions(_path: &str, _mode: u32) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

#[cfg(unix)]
fn set_file_permissions(path: &str, mode: u32) -> Result<(), Box<dyn std::error::Error>> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_file_permissions(_path: &str, _mode: u32) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

fn service_arguments(
    path: &str,
    profile: &str,
    owner: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    if !Path::new(path).is_absolute()
        || !path.ends_with(".lbox")
        || ![path, profile, owner].iter().all(|s| {
            !s.is_empty()
                && !s.starts_with('-')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
        })
    {
        return Err("use an absolute .lbox path and simple service identifiers without spaces or special characters".into());
    }
    Ok(format!(
        "--config {path} --profile {profile} --owner {owner}"
    ))
}

fn unit_file(binary: &str, credential: &str, args: &str) -> String {
    format!(
        "[Unit]
Description=reVault Key Rendezvous Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User={USER}
Group={USER}
{credential}
ExecStart={binary} run {args}
Restart=always
RestartSec=2
Environment=REVAULT_KEY_SERVER_JOURNAL=1
StandardOutput=journal
StandardError=journal
NoNewPrivileges=true
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
UMask=0077
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
PrivateDevices=true
RestrictSUIDSGID=true
LockPersonality=true
MemoryDenyWriteExecute=true
ReadWritePaths={STATE_DIR} {CACHE_DIR}
LimitNOFILE=1048576

[Install]
WantedBy=multi-user.target
"
    )
}

#[cfg(test)]
mod tests {
    use super::{sudo_command, unit_file, CONFIG_PATH};

    #[test]
    fn restart_requires_an_explicit_yes_when_prompted() {
        for answer in ["y\n", " Yes ", "Y"] {
            assert!(super::restart_confirmed(answer));
        }
        for answer in ["", "\n", "no", "maybe"] {
            assert!(!super::restart_confirmed(answer));
        }
    }

    #[test]
    fn doctor_flags_only_edits_after_the_main_process_started() {
        let start = super::parse_start_time("Sun 2026-11-01 06:32:42.315599 UTC").unwrap();
        let delta = chrono::Duration::microseconds(1);
        for modified in [start - delta, start] {
            let report = super::config_freshness(Some(start), Some(modified.into()));
            assert!(!report.contains("WARNING"));
        }
        let stale = super::config_freshness(Some(start), Some((start + delta).into()));
        assert!(stale.contains("WARNING"));
        assert!(stale.contains("sudo systemctl restart revault_key_server"));
        assert!(super::parse_start_time("n/a").is_none());
        assert!(super::config_freshness(None, None).contains("Cannot determine"));
        assert!(super::config_freshness(Some(start), None).contains("unavailable"));
    }

    #[test]
    fn doctor_shows_failures_during_restart_delay() {
        assert!(super::startup_failed("activating", "exit-code"));
        assert!(super::startup_failed("failed", "signal"));
        assert!(!super::startup_failed("activating", "success"));
        assert!(!super::startup_failed("active", "exit-code"));
    }

    #[test]
    fn install_command_preserves_the_invoked_executable() {
        assert_eq!(
            sudo_command("/home/alice/.cargo/bin/revault_key_server", "install"),
            "sudo '/home/alice/.cargo/bin/revault_key_server' install"
        );
    }

    #[cfg(unix)]
    #[test]
    fn replacement_leaves_the_open_executable_intact() {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("new");
        let target = dir.path().join("installed");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        let mut opened = std::fs::File::open(&target).unwrap();
        super::replace_binary(&source, &target).unwrap();
        let mut previous = String::new();
        opened.read_to_string(&mut previous).unwrap();
        assert_eq!(previous, "old");
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(
            target.metadata().unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn other_privileged_commands_use_the_system_path() {
        assert_eq!(
            sudo_command("/usr/local/bin/revault_key_server", "doctor"),
            "sudo revault_key_server doctor"
        );
    }

    #[test]
    fn unit_runs_from_config_and_restarts_on_boot_failures() {
        let args = super::service_arguments(CONFIG_PATH, "default", "abc").unwrap();
        let unit = unit_file(
            "/usr/local/bin/revault_key_server",
            "SetCredentialEncrypted=revault-abc:YWJj",
            &args,
        );
        assert_eq!(
            super::unit_options(&unit),
            Some((CONFIG_PATH.into(), "default".into(), "abc".into()))
        );
        assert!(unit.contains("ExecStart=/usr/local/bin/revault_key_server run --config "));
        assert!(unit.contains(CONFIG_PATH));
        assert!(unit.contains("Restart=always"));
        assert!(unit.contains("Environment=REVAULT_KEY_SERVER_JOURNAL=1"));
        assert!(unit.lines().any(|line| line == "StandardOutput=journal"));
        assert!(!unit.contains("REVAULT_KEY_SERVER_LOG="));
        assert!(!unit.contains("/var/log/"));
        assert!(unit.lines().any(|line| line == "StandardError=journal"));
        assert!(unit.contains("WantedBy=multi-user.target"));
        assert!(!unit.contains("--state-dir"));
    }

    #[test]
    fn refuse_unit_injection() {
        assert!(super::service_arguments(CONFIG_PATH, "x\nExecStart=foo", "owner").is_err());
        assert!(super::service_arguments("/tmp/%n.lbox", "default", "owner").is_err());
    }
}
