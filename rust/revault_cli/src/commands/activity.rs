//! Per-command visibility, including CLI hits on an already open session.
//! This file is advisory metadata, not a security boundary against the account.
use super::{
    context::{cli_error, CliResult},
    protected,
};
use clap::ArgMatches;
use revault_authenticator::desktop;
use revault_vault_api::default_vault_dir;
use std::{
    fs,
    io::{Read, Write},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

fn mode() -> CliResult<String> {
    let path = default_vault_dir()?.join("desktop-access");
    match fs::read_to_string(path) {
        Ok(value) if matches!(value.as_str(), "silent" | "notify" | "approve") => Ok(value),
        Ok(_) => Err(cli_error("invalid local desktop access policy")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok("silent".into()),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn configure(args: &ArgMatches) -> CliResult<()> {
    let root = default_vault_dir()?;
    match args.get_one::<String>("mode").map(String::as_str) {
        None => println!("Desktop access: {}", mode()?),
        Some("history") => {
            let path = root.join("desktop-access.jsonl");
            if path.try_exists()? {
                for line in fs::read_to_string(path)?.lines() {
                    let record: serde_json::Value = serde_json::from_str(line)?;
                    println!("{record}");
                }
            }
        }
        Some(value) => {
            if !revault_vault_api::default_vault_path()?.try_exists()? {
                return Err(cli_error("initialise the Vault first"));
            }
            if mode()? == "approve" && value != "approve" {
                desktop::confirm(
                    "Local Vault",
                    &format!("Change desktop approval to {value}"),
                    "All local CLI access",
                )?;
            }
            let mut file = tempfile::NamedTempFile::new_in(&root)?;
            file.write_all(value.as_bytes())?;
            file.persist(root.join("desktop-access"))?;
            println!("Desktop access: {value}");
        }
    }
    Ok(())
}

// Whitelist parsed operands. Never include raw argv, secret values, input
// files containing secrets, descriptions, environment or parent arguments.
pub(super) fn operation(command: &str, mut args: &ArgMatches) -> String {
    let mut name = command.to_owned();
    while let Some((verb, next)) = args.subcommand() {
        name.push(' ');
        name.push_str(verb);
        args = next;
    }
    let mut display = name.clone();
    let operands = |id: &str| {
        args.try_get_many::<String>(id)
            .ok()
            .flatten()
            .into_iter()
            .flatten()
    };
    let quote = |s: &str| format!("{s:?}");
    let mut add = |s: &str| {
        display.push(' ');
        display.push_str(&quote(s));
    };
    match name.as_str() {
        "variables import" => {
            display.push_str(" [secret values omitted]");
            if args.get_flag("dry-run") {
                display.push_str(" (preview only)");
            }
            if args.get_flag("skip") {
                display.push_str(" (skip existing)");
            }
        }
        "variables set" | "forms set" => {
            if let Some(value) = operands("args").next() {
                add(value.split('=').next().unwrap_or(""));
            }
            display.push_str(" [REDACTED]");
        }
        "add" => {
            for path in operands("sources") {
                add(path);
            }
        }
        "cat" | "extract" | "list" | "remove" | "move" | "variables get" | "variables move"
        | "variables remove" | "variables list" | "forms get" | "forms move" | "forms remove"
        | "forms show" | "forms list" | "forms add" | "forms edit" | "access grant"
        | "access revoke" => {
            for path in operands("args") {
                add(path);
            }
            if matches!(name.as_str(), "forms add" | "forms edit") {
                display.push_str(" [values hidden]");
            }
        }
        _ if name.ends_with("description set")
            || name.ends_with("description clear")
            || name.ends_with("description get") =>
        {
            for target in operands("target") {
                add(target);
            }
            if name.ends_with(" set") {
                display.push_str(" [REDACTED]");
            }
        }
        _ => {}
    }
    for id in ["to", "output"] {
        for value in operands(id) {
            display.push_str(&format!(" --{id} {}", quote(value)));
        }
    }
    for id in ["recursive", "force", "overwrite", "secret"] {
        if args.try_get_one::<bool>(id).ok().flatten() == Some(&true) {
            display.push_str(&format!(" --{id}"));
        }
    }
    if name.ends_with("remove") || name.ends_with(" clear") || name == "access revoke" {
        display.push_str(" (destructive change)");
    } else if name == "access grant" {
        display.push_str(" (grants decryption access)");
    }
    display
}

fn notify(message: &str) -> std::io::Result<()> {
    // The short-lived UI child has no input terminal or Vault credentials.
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("__access_notice")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for name in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "XAUTHORITY",
        "HOME",
        "LANG",
        "SystemRoot",
        "USERPROFILE",
        "TMPDIR",
    ] {
        if let Some(v) = std::env::var_os(name) {
            cmd.env(name, v);
        }
    }
    let mut child = cmd.spawn()?;
    child
        .stdin
        .take()
        .expect("piped input")
        .write_all(message.as_bytes())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
pub(super) fn notice() -> CliResult<()> {
    let mut message = String::new();
    std::io::stdin().take(4097).read_to_string(&mut message)?;
    desktop::notify(&message);
    Ok(())
}

pub(super) struct Request {
    details: serde_json::Value,
    outstanding: bool,
}
impl Request {
    fn record(&self, status: &str) -> CliResult<()> {
        let path = default_vault_dir()?.join("desktop-access.jsonl");
        let mut options = fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(path)?;
        let event = serde_json::json!({"time":SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),"pid":std::process::id(),"status":status,"request":self.details});
        file.write_all(format!("{event}\n").as_bytes())?;
        Ok(())
    }

    pub(super) fn begin(
        command: &str,
        operation: &str,
        profile: Option<&str>,
        prompts_for_approval: bool,
    ) -> CliResult<Option<Self>> {
        if !super::command_accepts_lockbox(command) || command == "close" {
            return Ok(None);
        }
        let policy = mode()?;
        if policy == "silent" {
            return Ok(None);
        }
        let target = if command == "create"
            || super::command_lockbox().is_some()
            || (protected::supports(command)
                && super::session::default_lockbox_or_none()?.is_some())
        {
            protected::approval_target(command == "create")?
        } else if command == "doctor" || command == "access" || command == "mirrors" {
            "Maintenance or multiple Lockboxes".to_owned()
        } else {
            protected::approval_target(false)?
        };
        let profile = profile.unwrap_or("Session or automatic selection");
        let chain = desktop::ancestry().unwrap_or_else(|_| "Unavailable".to_owned());
        let mut request = Self {
            details: serde_json::json!({"profile":profile,"operation":operation,"target":target,"parents":chain}),
            outstanding: false,
        };
        request.record("requested")?;
        request.outstanding = true;
        if !prompts_for_approval {
            if policy == "approve" {
                if let Err(e) = desktop::confirm(profile, operation, &target) {
                    request.outstanding = false;
                    request.record("denied")?;
                    return Err(e.into());
                }
            } else {
                let text=format!("Caller   {chain}\nProfile   {profile:?}\nLockbox   {target:?}\nOperation   {operation}");
                if notify(&text).is_err() {
                    eprintln!("Desktop notification unavailable. Check session access history.");
                }
            }
        }
        Ok(Some(request))
    }

    pub(super) fn complete(mut self, success: bool) {
        self.finish(if success { "completed" } else { "failed" });
    }

    fn finish(&mut self, status: &str) {
        self.outstanding = false;
        if let Err(error) = self.record(status) {
            eprintln!("Could not record desktop access result: {error}");
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        // A normal early return (e.g. a dispatch option error) after the
        // requested event must not leave it looking indefinitely pending.
        // Abrupt process termination and I/O errors remain advisory limits.
        if self.outstanding {
            self.finish("failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_only_safe_operands() {
        for input in [
            "variables set DB_TOKEN=hidden",
            "variables set DB_TOKEN hidden",
            "variables set DB_TOKEN --value hidden",
            "forms set entry@DB_TOKEN hidden",
            "forms add DB_TOKEN --type login --set password=hidden",
        ] {
            let matches = super::super::help::command(false)
                .try_get_matches_from(
                    ["lbx", "box.lbox"]
                        .into_iter()
                        .chain(input.split_whitespace()),
                )
                .unwrap();
            let (verb, args) = matches.subcommand().unwrap();
            let text = operation(verb, args);
            assert!(text.contains("DB_TOKEN"));
            assert!(!text.contains("password="));
            assert!(!text.contains("=hidden") && !text.contains("\"hidden\""));
        }
    }
}
