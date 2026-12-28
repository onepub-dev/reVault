//! Resolve the Vault before any alias, Profile, credential or agent lookup.
use super::context::{cli_error, CliResult};
use clap::{Arg, ArgMatches};
use revault_vault_api as api;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

pub(super) fn argument() -> Arg {
    Arg::new("vault-selector").long("vault").value_name("NAME|PATH")
        .help("Use a named Vault or directory for this command. Qualify names with user: or system: to disambiguate.")
}

fn digest(value: &[u8]) -> String {
    api::encode_hex(&Sha256::digest(value)[..10])
}

// A pipeline or command substitution still belongs to its controlling
// terminal. Do not use stdin or the immediate parent PID as its identity.
#[cfg(target_os = "linux")]
fn terminal() -> Option<String> {
    let stat = fs::read_to_string("/proc/self/stat").ok()?;
    let fields = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    let sid = fields.get(3)?;
    let tty = fields.get(4)?;
    if *tty == "0" {
        return None;
    }
    let leader = fs::read_to_string(format!("/proc/{sid}/stat")).ok()?;
    let birth = leader.rsplit_once(')')?.1.split_whitespace().nth(19)?;
    Some(format!("{sid}-{tty}-{birth}"))
}

#[cfg(all(unix, not(target_os = "linux")))]
fn terminal() -> Option<String> {
    fs::File::open("/dev/tty").ok()?;
    // SAFETY: zero selects this process, with no pointer arguments.
    let sid = unsafe { libc::getsid(0) };
    (sid > 0).then(|| sid.to_string())
}

#[cfg(windows)]
fn terminal() -> Option<String> {
    // SAFETY: no pointer arguments. Only the opaque window identity is used.
    let handle = unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() };
    (!handle.is_null()).then(|| format!("{handle:p}"))
}

#[cfg(not(any(unix, windows)))]
fn terminal() -> Option<String> {
    None
}

struct Session {
    base: PathBuf,
    legacy: PathBuf,
    terminal: Option<String>,
    state: PathBuf,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl Session {
    fn new() -> CliResult<Self> {
        if env::var_os("LOCKBOX_VAULT_DIR").is_some_and(|v| v.is_empty() || v.to_str().is_none()) {
            return Err(cli_error("LOCKBOX_VAULT_DIR must be a nonempty UTF-8 path"));
        }
        let base = api::session_agent_dir();
        let legacy = api::default_vault_dir()?;
        let terminal = terminal();
        let state = base.join(format!(
            "default-vault-{}",
            terminal
                .as_deref()
                .map(|id| digest(id.as_bytes()))
                .unwrap_or_else(|| "headless".into())
        ));
        Ok(Self {
            base,
            legacy,
            terminal,
            state,
        })
    }

    fn root(&self, system: bool) -> PathBuf {
        if system && env::var_os("LOCKBOX_VAULT_DIR").is_none() {
            PathBuf::from("/etc/revault/vault")
        } else {
            self.legacy.clone()
        }
    }

    fn named(&self, system: bool, name: &str) -> CliResult<PathBuf> {
        if !valid_name(name) {
            return Err(cli_error("Vault names must contain 1-64 ASCII letters, digits, hyphens or underscores. Use ./ or an absolute path for a directory."));
        }
        if system && !cfg!(target_os = "linux") {
            return Err(cli_error("System Vaults require Linux."));
        }
        let root = self.root(system);
        if name == "default" {
            return Ok(root);
        }
        Ok(root.with_file_name("vaults").join(name))
    }

    fn resolve(&self, selector: &str, system: bool, creating: bool) -> CliResult<PathBuf> {
        let path = Path::new(selector);
        if path.is_absolute()
            || selector.starts_with("./")
            || selector.starts_with("../")
            || (cfg!(windows) && (selector.starts_with(".\\") || selector.starts_with("..\\")))
        {
            return Ok(std::path::absolute(path)?);
        }
        if let Some(name) = selector.strip_prefix("system:") {
            if creating && !system {
                return Err(cli_error("Create a system Vault with --machine --system."));
            }
            return self.named(true, name);
        }
        if let Some(name) = selector.strip_prefix("user:") {
            if system {
                return Err(cli_error("A user Vault cannot be selected with --system."));
            }
            return self.named(false, name);
        }
        let user = self.named(system, selector)?;
        if creating || system || selector == "default" || !cfg!(target_os = "linux") {
            return Ok(user);
        }
        let service = self.named(true, selector)?;
        if service != user && service.is_dir() {
            if user.is_dir() {
                return Err(cli_error(format!(
                    "Ambiguous Vault {selector:?}. Use user:{selector} or system:{selector}."
                )));
            }
            return Ok(service);
        }
        Ok(user)
    }

    fn current(&self) -> CliResult<PathBuf> {
        if !self.state.try_exists()? {
            return Ok(self.legacy.clone());
        }
        api::prepare_session_directory()?;
        let value = PathBuf::from(fs::read_to_string(&self.state)?);
        if !value.is_absolute() {
            return Err(cli_error(
                "Invalid session Vault. Run lbx session default --clear-vault.",
            ));
        }
        Ok(value)
    }

    fn bind(&self, root: &Path) -> CliResult<()> {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_owned());
        let legacy = self
            .legacy
            .canonicalize()
            .unwrap_or_else(|_| self.legacy.clone());
        // Preserve non-interactive access to the legacy agent for existing
        // clients. Each terminal and each named Vault gets an isolated cache.
        if self.terminal.is_none() && root == legacy {
            return Ok(());
        }
        api::prepare_session_directory()?;
        let identity = format!(
            "{}\0{}",
            self.terminal.as_deref().unwrap_or("headless"),
            root.to_str()
                .ok_or_else(|| cli_error("The Vault directory must be UTF-8."))?
        );
        let agent = self.base.join(digest(identity.as_bytes()));
        api::select_vault_session(root, agent)?;
        Ok(())
    }

    fn switch(&self, target: Option<&str>) -> CliResult<()> {
        api::prepare_session_directory()?;
        let next = match target {
            Some(name) => existing(&self.resolve(name, false, false)?)?,
            None => self.legacy.clone(),
        };
        let previous = self.current()?;
        if previous.canonicalize().unwrap_or_else(|_| previous.clone()) != next {
            self.bind(&previous)?;
            api::stop()?;
        }
        if target.is_some() {
            let mut file = tempfile::NamedTempFile::new_in(&self.base)?;
            file.write_all(
                next.to_str()
                    .ok_or_else(|| cli_error("Vault path must be UTF-8."))?
                    .as_bytes(),
            )?;
            file.persist(&self.state)?;
        } else if self.state.try_exists()? {
            fs::remove_file(&self.state)?;
        }
        println!("Default Vault: {}", next.display());
        Ok(())
    }

    fn list(&self) -> CliResult<()> {
        let current = self.current()?;
        let current = current.canonicalize().unwrap_or(current);
        let mut rows = Vec::new();
        for system in [false, true] {
            if system && (!cfg!(target_os = "linux") || self.root(true) == self.legacy) {
                continue;
            }
            let scope = if system { "system" } else { "user" };
            let mut names = vec!["default".to_owned()];
            let dir = self.root(system).with_file_name("vaults");
            match fs::read_dir(&dir) {
                Ok(entries) => {
                    for entry in entries {
                        let entry = entry?;
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if name != "default" && valid_name(&name) && entry.file_type()?.is_dir() {
                            names.push(name);
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => eprintln!("Cannot list {scope} Vaults in {dir:?}: {e}"),
            }
            names.sort();
            for name in names {
                let root = self.named(system, &name)?;
                let (mode, access) = match listing_access(&root, system) {
                    Ok(Some(info)) => info,
                    Ok(None) => continue,
                    Err(e) => {
                        eprintln!("Cannot inspect {scope}:{name} at {root:?}: {e}");
                        continue;
                    }
                };
                let active = root == current || root.canonicalize().is_ok_and(|p| p == current);
                rows.push(vec![
                    if active { "*" } else { "" }.to_owned(),
                    format!("{scope}:{name}"),
                    mode.to_owned(),
                    access.to_owned(),
                    root.display().to_string(),
                ]);
            }
        }
        if rows.is_empty() {
            println!("No visible Vaults.");
        } else {
            super::output::print_records(
                &["", "Vault", "Protection", "Access", "Directory"],
                rows,
                super::output::OutputFormat::Table,
            )?;
        }
        Ok(())
    }
}

// Test readability without reading credentials, unsealing the TPM or
// starting an agent. System Vaults require machine protection by design.
fn listing_access(
    root: &Path,
    system: bool,
) -> std::io::Result<Option<(&'static str, &'static str)>> {
    use std::io::ErrorKind::{NotFound, PermissionDenied};
    if !root.is_dir() {
        return Ok(None);
    }
    let archive = root.join("local-vault.lbox");
    let envelope = archive.with_extension("machine");
    let mode = match fs::symlink_metadata(&envelope) {
        Ok(meta) if meta.is_file() => "machine",
        Ok(_) => return Ok(Some(("unknown", "Invalid credential"))),
        Err(e) if e.kind() == NotFound => "passphrase",
        Err(e) if e.kind() == PermissionDenied => {
            return Ok(Some((
                if system { "machine" } else { "unknown" },
                "Permission denied",
            )));
        }
        Err(e) => return Err(e),
    };
    match fs::symlink_metadata(&archive) {
        Ok(meta) if !meta.is_file() => return Ok(None),
        Ok(_) => {}
        Err(e) if e.kind() == NotFound => return Ok(None),
        Err(e) if e.kind() == PermissionDenied => return Ok(Some((mode, "Permission denied"))),
        Err(e) => return Err(e),
    }
    let readable = fs::File::open(archive).and_then(|_| {
        if mode == "machine" {
            fs::File::open(envelope)?;
        }
        Ok(())
    });
    match readable {
        Ok(()) => Ok(Some((mode, "Available"))),
        Err(e) if e.kind() == PermissionDenied => Ok(Some((mode, "Permission denied"))),
        Err(e) => Err(e),
    }
}

fn existing(root: &Path) -> CliResult<PathBuf> {
    if !root.join("local-vault.lbox").is_file() {
        return Err(cli_error(format!("No readable Vault at {root:?}. Check the directory and permissions, or run `lbx vault ls`.")));
    }
    fs::File::open(root.join("local-vault.lbox"))
        .map_err(|e| cli_error(format!("Cannot open Vault at {root:?}: {e}")))?;
    Ok(root.canonicalize()?)
}

pub(super) fn select(selector: Option<&str>, create: bool, system: bool) -> CliResult<()> {
    let session = Session::new()?;
    let root = match selector {
        Some(value) => session.resolve(value, system, create)?,
        None if system => session.named(true, "default")?,
        None => session.current()?,
    };
    if !create && (selector.is_some() || system || root != session.legacy) {
        existing(&root)?;
    }
    session.bind(&root)
}

pub(super) fn dispatch(matches: &ArgMatches, command: &str, sub: &ArgMatches) -> CliResult<bool> {
    let selector = matches
        .get_one::<String>("vault-selector")
        .map(String::as_str);
    if command == "session" {
        if let Some(default) = sub.subcommand_matches("default") {
            let target = default.get_one::<String>("default-vault");
            if target.is_some() || default.get_flag("clear-vault") {
                if selector.is_some()
                    || sub.contains_id("format")
                        && sub.value_source("format")
                            == Some(clap::parser::ValueSource::CommandLine)
                {
                    return Err(cli_error(
                        "Set a terminal Vault without a command override or output format.",
                    ));
                }
                Session::new()?.switch(target.map(String::as_str))?;
                return Ok(true);
            }
        }
    }
    let mut leaf = sub;
    while let Some((_, next)) = leaf.subcommand() {
        leaf = next;
    }
    let system =
        command == "vault" && leaf.try_get_one::<bool>("system").ok().flatten() == Some(&true);
    let create = command == "vault" && sub.subcommand_name() == Some("create");
    if command == "vault" && sub.subcommand_name() == Some("list") {
        if selector.is_some() {
            return Err(cli_error("Use lbx vault ls without a Vault selector."));
        }
        Session::new()?.list()?;
        return Ok(true);
    }
    let name = if create {
        leaf.get_one::<String>("vault-name").map(String::as_str)
    } else {
        None
    };
    if name.is_some() && selector.is_some() {
        return Err(cli_error("Select only one Vault to create."));
    }
    select(name.or(selector), create, system)?;
    Ok(false)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn listing_distinguishes_missing_private_and_readable_vaults() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        assert_eq!(listing_access(dir, false).unwrap(), None);
        fs::write(dir.join("local-vault.lbox"), []).unwrap();
        assert_eq!(
            listing_access(dir, false).unwrap(),
            Some(("passphrase", "Available"))
        );
        fs::write(dir.join("local-vault.machine"), []).unwrap();
        assert_eq!(
            listing_access(dir, true).unwrap(),
            Some(("machine", "Available"))
        );
        fs::set_permissions(dir, fs::Permissions::from_mode(0o000)).unwrap();
        // Privileged runners can retain access despite mode 000.
        if dir.join("local-vault.lbox").try_exists().is_err() {
            assert_eq!(
                listing_access(dir, true).unwrap(),
                Some(("machine", "Permission denied"))
            );
            assert_eq!(
                listing_access(dir, false).unwrap(),
                Some(("unknown", "Permission denied"))
            );
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
}
