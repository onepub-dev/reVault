//! Command-scoped protected Profile operations.
mod browser_choice;
pub(crate) mod devices;
mod fido;
use super::context::{cli_error, profile_vault, validate_new_password, CliResult};
use crate::secret_prompt::profile_secret;
use clap::{Arg, ArgAction, ArgMatches, Command};
pub(super) use fido::approval_target;
use revault_vault_api::{
    FidoCredential, FidoPolicy, FidoProvider, ProfileEnrollment, ProtectedProfile,
    ProtectedProfileInfo, SecretString, VaultDirectory,
};
use std::io::{self, IsTerminal, Write};
use zeroize::Zeroizing;

pub(super) fn supports(command: &str) -> bool {
    matches!(
        command,
        "create"
            | "add"
            | "extract"
            | "cat"
            | "list"
            | "remove"
            | "move"
            | "variables"
            | "forms"
            | "description"
            | "access"
    )
}

pub(super) fn writes_lockbox(command: &str, args: &ArgMatches) -> bool {
    let sub = args.subcommand_name().unwrap_or_default();
    match command {
        "add" | "remove" | "move" => true,
        "description" => matches!(sub, "set" | "clear"),
        "access" => matches!(sub, "grant" | "revoke"),
        "variables" | "forms" if sub.ends_with("description") => args
            .subcommand()
            .is_some_and(|(_, nested)| matches!(nested.subcommand_name(), Some("set" | "clear"))),
        "variables" if sub == "import" => args
            .subcommand_matches("import")
            .is_some_and(|m| !m.get_flag("dry-run")),
        "variables" | "forms" => matches!(
            sub,
            "set" | "generate" | "edit" | "remove" | "move" | "define" | "use" | "add"
        ),
        _ => false,
    }
}

pub(super) fn discover(path: &str, write: bool) -> CliResult<Option<String>> {
    discover_recipient(path, write, None)
}

pub(super) fn discover_for_migration(
    path: &str,
    password: &SecretString,
) -> CliResult<Option<String>> {
    discover_recipient(path, true, Some(password))
}

fn discover_recipient(
    path: &str,
    write: bool,
    password: Option<&SecretString>,
) -> CliResult<Option<String>> {
    let Ok(file) = revault_lockbox_api::Lockbox::inspect_file(path) else {
        return Ok(None);
    };
    let slots: Vec<_> = file
        .key_slots
        .iter()
        .filter(|s| {
            matches!(
                s.protection,
                revault_lockbox_api::LockboxKeySlotProtection::Contact
                    | revault_lockbox_api::LockboxKeySlotProtection::Password
            )
        })
        .map(|s| s.id)
        .collect();
    if slots.is_empty() {
        return Ok(None);
    }
    // Shell completion deliberately avoids platform credential prompts.
    // Actual commands can also resolve a recipient on a cold desktop.
    let vault = if let Some(password) = password {
        Some(revault_vault_api::ReadOnlyVaultDirectory::open_default(
            password,
        )?)
    } else if super::machine::configured()? {
        let password = super::machine::password()?
            .ok_or_else(|| cli_error("machine credential disappeared"))?;
        Some(revault_vault_api::ReadOnlyVaultDirectory::open_default(
            &password,
        )?)
    } else {
        super::completion::read_only_vault().or_else(|| {
            if revault_vault_api::platform_secret_store_disabled().ok()?
                || !revault_vault_api::default_vault_path().ok()?.exists()
            {
                return None;
            }
            let password = revault_vault_api::get_platform_vault_password().ok()??;
            revault_vault_api::ReadOnlyVaultDirectory::open_default(&password).ok()
        })
    };
    let Some(vault) = vault else { return Ok(None) };
    let (mut names, protected) = vault.recipient_profiles(file.lockbox_id, &slots)?;
    if !protected {
        return Ok(None);
    }
    if write && file.owner_signed && names.len() > 1 {
        if let Some(owner) = vault.known_owner_recipient(file.lockbox_id, &names)? {
            names = vec![owner];
        }
    }
    if names.len() != 1 {
        return Err(cli_error(
            "multiple local recipient Profiles. Select one with --profile NAME",
        ));
    }
    super::COMMAND_LOCKBOX_ID.with(|id| -> CliResult<()> {
        if id
            .borrow()
            .is_some_and(|expected| expected != file.lockbox_id)
        {
            return Err(cli_error("Lockbox identity changed"));
        }
        *id.borrow_mut() = Some(file.lockbox_id);
        Ok(())
    })?;
    Ok(names.pop())
}

fn flag(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::SetTrue)
        .help(help)
}

fn provider_arg() -> Arg {
    Arg::new("provider")
        .long("provider")
        .value_name("PROVIDER")
        .value_parser([
            clap::builder::PossibleValue::new("security-key"),
            clap::builder::PossibleValue::new("browser"),
            clap::builder::PossibleValue::new("platform").hide(revault_authenticator::platform_passkey::available().is_err()),
        ])
        .help("Use security-key (default) for external keys. Passkeys require user verification and PRF support.")
}

fn enrolment_provider(args: &ArgMatches) -> FidoProvider {
    match args
        .try_get_one::<String>("provider")
        .ok()
        .flatten()
        .map(String::as_str)
    {
        Some("platform") => FidoProvider::WindowsPlatform,
        Some("browser") => FidoProvider::browser(),
        _ => FidoProvider::SecurityKey,
    }
}

pub(super) fn factor_args() -> [Arg; 4] {
    [
        Arg::new("key-name")
            .long("label")
            .alias("key-name")
            .value_name("NAME")
            .requires("method")
            .action(ArgAction::Append)
            .help("Select a registered Vault FIDO2 key or name a passkey (default primary). Repeat --label once for two security keys without a recovery code. Passkey enrolment uses one label and offline recovery."),
        provider_arg().requires("method"),
        flag(
            "touch-only",
            "Require presence only, without verifying the user.",
        )
        .requires("method"),
        flag(
            "passphrase",
            "Protect the Profile with an independent passphrase.",
        )
        .hide(true),
    ]
}

pub(super) fn password_type(args: &ArgMatches) -> bool {
    args.get_flag("password")
        || args
            .get_one::<String>("type")
            .is_some_and(|v| v == "password")
}

pub(super) fn method(args: &ArgMatches) -> &str {
    if args.get_flag("passphrase") {
        "passphrase"
    } else {
        args.get_one::<String>("protection")
            .map_or("vault", String::as_str)
    }
}

pub(super) fn validate_method(args: &ArgMatches) -> CliResult<()> {
    if method(args) != "fido2"
        && (args.contains_id("key-name")
            || args.contains_id("provider")
            || args.get_flag("touch-only"))
    {
        return Err(cli_error("FIDO2 options require FIDO2 protection."));
    }
    if method(args) == "fido2" {
        let (_, second) = enrolment_labels(args)?;
        let provider = enrolment_provider(args);
        if provider == FidoProvider::WindowsPlatform {
            revault_authenticator::platform_passkey::available()?;
        }
        if provider.is_passkey() {
            if args.get_flag("touch-only") {
                return Err(cli_error(
                    "Passkeys require user verification; --touch-only is unavailable.",
                ));
            }
            if second.is_some() {
                return Err(cli_error("Enrol one passkey with offline recovery first. Add more credentials with fido2 add LABEL."));
            }
        }
    }
    Ok(())
}

fn enrolment_labels(args: &ArgMatches) -> CliResult<(&str, Option<&str>)> {
    let mut labels = args
        .get_many::<String>("key-name")
        .into_iter()
        .flatten()
        .map(String::as_str);
    let first = labels.next().unwrap_or("primary");
    let second = labels.next();
    if labels.next().is_some() {
        return Err(cli_error(
            "Use at most two labels during setup. Add more credentials with fido2 add LABEL.",
        ));
    }
    validate_label(first)?;
    if let Some(label) = second {
        validate_label(label)?;
        if first == label {
            return Err(cli_error("Choose a different label for each credential."));
        }
    }
    Ok((first, second))
}

pub(super) const PROFILE_KEY_ACTIONS: &[&str] =
    &["history", "rotate", "fingerprint", "publish", "export"];

pub(super) fn commands() -> [Command; 5] {
    let named = |action: &'static str, about: &'static str| {
        Command::new(action)
            .about(about)
            .override_usage(format!("lbx vault profiles <NAME> {action} [OPTIONS]"))
            .arg(Arg::new("name").required(true))
    };
    let recovery = || {
        flag("recover", "Use the offline recovery code for this unlock.").conflicts_with("fido-key")
    };
    let devices = named("fido2", "Manage security keys and passkeys (FIDO2) for a Profile.")
        .mut_arg("name", |arg| arg.required(false).value_name("NAME"))
        .override_usage("lbx vault profiles fido2 ls\n       lbx vault profiles <NAME> fido2 <COMMAND>")
        .arg_required_else_help(true)
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommand(Command::new("list").visible_alias("ls")
            .about("List connected FIDO2 security keys. Include a Profile name to see its enrolment labels and recovery status.")
            .override_usage("lbx vault profiles [NAME] fido2 list")
            .after_help("Examples:\n  lbx vault profiles fido2 ls\n  lbx vault profiles production fido2 ls\n  lbx vault profiles production fido2 verify backup"))
        .subcommand(Command::new("add")
            .about("Authorise with an enrolled credential, then register the new credential.")
            .override_usage("lbx vault profiles <NAME> fido2 add <NEW_LABEL> [--provider <PROVIDER>] [--authorise-with <EXISTING_LABEL>]")
            .arg(Arg::new("key-name").value_name("NEW_LABEL").required(true)
                .help("A registered Vault FIDO2 key or new passkey label, such as backup or office."))
            .arg(provider_arg())
            .after_help("Examples:\n  lbx vault profiles production fido2 add backup --authorise-with primary\n  lbx vault profiles production fido2 add laptop --provider browser --authorise-with primary\nFirst register security keys with lbx vault fido2 add. Approve with the enrolled credential; for a security key connect the new key. Passkeys may sync and are not proof of independent physical keys."))
        .subcommand(Command::new("browser")
            .about("Choose a local browser for an enrolled passkey. Use default to reset or manual for URL only.")
            .arg(Arg::new("key-name").value_name("LABEL").required(true).conflicts_with("fido-key"))
            .arg(Arg::new("browser-choice").value_name("BROWSER").value_parser(revault_authenticator::browser::Browser::ALL.map(|b|b.name()))))
        .subcommand(Command::new("verify")
            .about("Test only the enrolment with this label, then lock the Profile again.")
            .override_usage("lbx vault profiles <NAME> fido2 verify <LABEL>")
            .arg(Arg::new("key-name").value_name("LABEL").required(true).conflicts_with("fido-key")))
        .subcommand(Command::new("remove").visible_aliases(["rm","delete"])
            .about("Remove one enrolment. Keep two unlock routes.")
            .override_usage("lbx vault profiles <NAME> fido2 remove <LABEL>")
            .arg(Arg::new("key-name").value_name("LABEL").required(true)))
        .subcommand(Command::new("rename")
            .about("Rename an enrolment label without changing its provider or credential.")
            .override_usage("lbx vault profiles <NAME> fido2 rename <LABEL> <NEW_LABEL> [--authorise-with <EXISTING_LABEL>]")
            .arg(Arg::new("key-name").value_name("LABEL").required(true))
            .arg(Arg::new("new-key-name").value_name("NEW_LABEL").required(true)))
        .after_help("Examples:\n  lbx vault profiles production fido2 list\n  lbx vault profiles production fido2 add backup\n  lbx vault profiles production fido2 verify backup\n  lbx vault profiles production fido2 remove backup");
    // Keep existing scripts working without advertising FIDO2 actions under keys.
    let keys = named("keys", "Manage the Profile’s cryptographic keys.")
        .override_usage("lbx vault profiles <NAME> keys <COMMAND>")
        .subcommand_required(true)
        .disable_help_subcommand(true)
        .subcommands(devices.get_subcommands().filter(|cmd| !matches!(cmd.get_name(),"verify"|"browser")).cloned().map(|cmd| cmd.hide(true)))
        .after_help("Examples:\n  lbx vault profiles laptop keys export laptop.pub\n  lbx vault profiles laptop keys history\n\nTo manage physical security keys, use lbx vault profiles laptop fido2 --help.");
    [
        devices,
        keys,
        named(
            "verify",
            "Unlock and immediately lock the Profile without opening an archive.",
        )
        .arg(recovery().help(
            "Test the saved recovery code without replacing any credentials or changing the code.",
        )),
        named(
            "passphrase",
            "Change the independent passphrase on a passphrase-protected Profile.",
        ),
        named(
            "protect",
            "Replace the unlock methods while preserving the Profile’s keys or generated password.",
        )
        .override_usage("lbx vault profiles <NAME> protect <METHOD> [OPTIONS]")
        .after_help("Examples:\n  lbx vault profiles production protect fido2 --label everyday\n  lbx vault profiles production protect fido2 --label everyday --label backup\n  lbx vault profiles production protect fido2 --provider browser --label laptop\n\nRegister security keys first with lbx vault fido2 add. Choose a local label for a passkey. One key includes an offline recovery code. Two security keys replace that code; passkey enrolment always starts with offline recovery. Changing protection replaces all existing unlock methods.")
        .arg(
            Arg::new("protection")
                .value_name("METHOD")
                .value_parser(["vault", "passphrase", "fido2", "pin"])
                .help("Choose Vault-only access, a separate passphrase, FIDO2 or a desktop Profile PIN."),
        )
        .args(factor_args())
        .arg(
            flag(
                "vault",
                "Remove independent protection after authorising with the existing credential.",
            )
            .hide(true),
        )
        .arg(recovery())
        .group(
            clap::ArgGroup::new("method")
                .args(["passphrase", "vault", "protection"])
                .required(true),
        ),
    ]
}

// Retain the original action-first parser, including names that match a verb.
// Export and restore take --name; backup takes an optional positional Profile.
pub(super) fn target_first(args: &mut Vec<String>) {
    let mut start = 0;
    while let Some(option) = args.get(start) {
        match option.as_str() {
            "--verbose" => start += 1,
            "--vault" => start += 2,
            s if s.starts_with("--vault=") => start += 1,
            _ => break,
        }
    }
    if args.len() < start + 4
        || !matches!(args[start].as_str(), "vault" | "vaults")
        || !matches!(args[start + 1].as_str(), "profile" | "profiles")
    {
        return;
    }
    let i = start + 2;
    let action = |s: &str| {
        matches!(
            s,
            "list"
                | "ls"
                | "create"
                | "rename"
                | "password"
                | "history"
                | "email"
                | "fingerprint"
                | "publish"
                | "backup"
                | "restore"
                | "export"
                | "remove"
                | "rm"
                | "delete"
                | "rotate"
                | "keys"
                | "fido2"
                | "verify"
                | "passphrase"
                | "protect"
        )
    };
    if args[i].starts_with('-') || action(&args[i]) || !action(&args[i + 1]) {
        return;
    }
    if args[i + 1] == "backup" {
        args.swap(i, i + 1);
    } else if matches!(args[i + 1].as_str(), "restore" | "export") {
        args.swap(i, i + 1);
        args.insert(i + 1, "--name".to_owned());
    } else if !matches!(args[i + 1].as_str(), "list" | "ls") {
        args.swap(i, i + 1);
    }
}

fn require_enrolment_terminal() -> CliResult<()> {
    #[cfg(all(test, target_os = "linux"))]
    if super::hardware_fixture::active() {
        return Ok(());
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(cli_error(
            "a private terminal is required for FIDO2 enrolment",
        ));
    }
    Ok(())
}

fn swap_key(label: &str) -> CliResult<()> {
    #[cfg(all(test, target_os = "linux"))]
    if super::hardware_fixture::active() {
        return Ok(());
    }
    eprint!(
        "If you used a security key, remove it. Connect the new security key for {label} and press Enter: "
    );
    io::stderr().flush()?;
    if io::stdin().read_line(&mut String::new())? == 0 {
        return Err(cli_error("enrolment cancelled"));
    }
    Ok(())
}

fn recovery_code(name: &str) -> CliResult<SecretString> {
    #[cfg(all(test, target_os = "linux"))]
    if super::hardware_fixture::active() {
        return Ok(SecretString::try_from_slice(
            super::hardware_fixture::CODE.as_bytes(),
        )?);
    }
    if !io::stderr().is_terminal() || !io::stdin().is_terminal() {
        return Err(cli_error(
            "a private terminal is required to record recovery material",
        ));
    }
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *bytes).map_err(|_| cli_error("recovery code unavailable"))?;
    let code = Zeroizing::new(revault_vault_api::encode_hex(&*bytes));
    let secret = SecretString::try_from_slice(code.as_bytes())?;
    #[cfg(target_os = "linux")]
    revault_authenticator::desktop::confirm_recovery(name, &code)?;
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("Recovery code for {name}\n{}\nKeep it offline, separate from your Vault backup. It can replace your Profile’s unlock method.", code.as_str());
        eprint!("Have you stored the code safely? Type yes to continue: ");
        io::stderr().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if answer.trim() != "yes" {
            return Err(cli_error(
                "recovery setup cancelled, no Profile changes saved",
            ));
        }
    }
    Ok(secret)
}

fn enrollment(
    vault: &VaultDirectory,
    name: &str,
    args: &ArgMatches,
) -> CliResult<ProfileEnrollment> {
    if args
        .try_get_one::<String>("protection")
        .ok()
        .flatten()
        .is_some_and(|m| m == "pin")
    {
        if args.get_flag("profile-stdin")
            || !io::stdin().is_terminal()
            || !io::stderr().is_terminal()
        {
            return Err(cli_error("Set a Profile PIN from a private terminal using the desktop dialog. PIN entry via stdin is disabled."));
        }
        use revault_authenticator::desktop::profile_pin;
        let pin = profile_pin(name, "Choose a new Profile PIN", None)?;
        if pin != profile_pin(name, "Confirm your new Profile PIN", None)? {
            return Err(cli_error("Profile PINs do not match."));
        }
        return Ok(ProfileEnrollment::desktop_pin(&pin, recovery_code(name)?)?);
    }
    if args
        .try_get_one::<String>("protection")
        .ok()
        .flatten()
        .is_some_and(|method| method == "fido2")
    {
        require_enrolment_terminal()?;
        let policy = if args.get_flag("touch-only") {
            FidoPolicy::Touch
        } else {
            FidoPolicy::Pin
        };
        // Confirm the complete setup before starting any new authorisation.
        validate_method(args)?;
        let provider = enrolment_provider(args);
        let mut factors = ProfileEnrollment::fido2(policy)?;
        let (label, second) = enrolment_labels(args)?;
        if provider.is_passkey() {
            let (key, response) =
                fido::enrol_passkey(name, policy, factors.challenge(), label, &[], &provider)?;
            factors.add_named_device_with_provider(label, key, response, provider)?;
        } else {
            let directory = vault.device_directory()?;
            directory.identity(label)?;
            if let Some(other) = second {
                directory.identity(other)?;
            }
            let (key, response) =
                fido::registered(vault, name, label, policy, factors.challenge())?;
            factors.add_named_device(label, key, response)?;
            if let Some(label) = second {
                swap_key(label)?;
                let (key, response) =
                    fido::registered(vault, name, label, policy, factors.challenge())?;
                factors.add_named_device(label, key, response)?;
            }
        }
        if second.is_none() {
            factors.set_recovery(recovery_code(name)?)?;
        }
        return Ok(factors);
    }
    let piped = args.get_flag("profile-stdin");
    let secret = profile_secret("New Profile passphrase: ", piped)?;
    validate_new_password(&secret, "Profile passphrase")?;
    if secret != profile_secret("Confirm Profile passphrase: ", piped)? {
        return Err(cli_error("passphrases do not match"));
    }
    Ok(ProfileEnrollment::new(secret)?)
}

fn recovery_input(name: &str, input: SecretString) -> CliResult<SecretString> {
    let label = revault_authenticator::desktop::recovery_label(name);
    let decoded = input.with_bytes(|bytes| -> CliResult<Option<Zeroizing<[u8; 64]>>> {
        if !bytes.starts_with(b"reVault recovery code for ") {
            return Ok(None);
        }
        let code = bytes.strip_prefix(label.as_bytes()).ok_or_else(|| {
            cli_error(
                "The copied recovery code is labelled for another Profile. Check the Profile name.",
            )
        })?;
        if code.len() != 64 || !code.iter().all(u8::is_ascii_hexdigit) {
            return Err(cli_error(
                "The copied recovery code is incomplete or invalid.",
            ));
        }
        let mut output = Zeroizing::new([0u8; 64]);
        output.copy_from_slice(code);
        Ok(Some(output))
    })??;
    // Allocate protected memory only after the read guard has been released.
    match decoded {
        Some(code) => Ok(SecretString::try_from_slice(&*code)?),
        None => Ok(input),
    }
}

pub(super) fn unlock(
    vault: &VaultDirectory,
    name: &str,
    args: &ArgMatches,
    operation: &str,
    lockbox: bool,
) -> CliResult<ProtectedProfile> {
    let info = vault.protected_unlock_info(name)?;
    let recover = args
        .try_get_one::<bool>("recover")
        .ok()
        .flatten()
        .copied()
        .unwrap_or(false);
    let selected = key_selector(args);
    if info.policy.is_some() && !recover {
        let selected = selected
            .map(|s| devices::resolve(vault, &info, s))
            .transpose()?;
        let response = fido::unlock(name, &info, selected, None, operation, lockbox)?;
        return Ok(vault.unlock_fido_profile(name, &response)?);
    }
    if selected.is_some() || (recover && !info.recovery) {
        return Err(cli_error("that unlock method is not enrolled"));
    }
    if info.desktop_pin && !recover {
        if args.get_flag("profile-stdin") {
            return Err(cli_error(
                "Enter your Profile PIN in the desktop dialog. PIN entry via stdin is disabled.",
            ));
        }
        let target = lockbox
            .then(|| approval_target(operation == "create"))
            .transpose()?;
        let pin = revault_authenticator::desktop::profile_pin(name, operation, target.as_deref())?;
        return Ok(vault.unlock_desktop_pin(name, &pin)?);
    }
    let prompt = if recover {
        "Offline recovery code: "
    } else {
        "Profile passphrase: "
    };
    let secret = profile_secret(prompt, args.get_flag("profile-stdin"))?;
    if secret.is_empty() {
        return Err(cli_error("missing Profile credential"));
    }
    let secret = if recover {
        recovery_input(name, secret)?
    } else {
        secret
    };
    Ok(vault.unlock_protected_profile(name, &secret)?)
}

fn key_selector(args: &ArgMatches) -> Option<&str> {
    args.get_one::<String>("fido-key").map(String::as_str)
}
fn validate_label(label: &str) -> CliResult<()> {
    revault_vault_api::validate_vault_record_name(label)?;
    if label.len() > 64 {
        return Err(cli_error("Enrolment labels cannot exceed 64 characters"));
    }
    Ok(())
}

pub(super) fn list_connected_devices() -> CliResult<()> {
    #[cfg(all(test, target_os = "linux"))]
    if super::hardware_fixture::active() {
        println!("No connected FIDO2 security keys visible.");
        return Ok(());
    }
    let devices = revault_authenticator::connected_devices()?;
    if devices.is_empty() {
        println!("No connected FIDO2 security keys visible.");
    } else {
        println!("Connected FIDO2 security keys (unverified)");
        for device in devices {
            println!("  {device}");
        }
    }
    Ok(())
}

fn manage_devices(vault: &VaultDirectory, name: &str, args: &ArgMatches) -> CliResult<()> {
    if !vault.protected_profile_exists(name)? {
        return Err(cli_error("FIDO2 management requires a FIDO2 Profile."));
    }
    let info = vault.protected_unlock_info(name)?;
    let policy = info
        .policy
        .ok_or_else(|| cli_error("use protect fido2 first"))?;
    let (action, sub) = args
        .subcommand()
        .ok_or_else(|| cli_error("missing FIDO2 command"))?;
    if action == "list" {
        let directory = vault.device_directory()?;
        for ((label, provider), credential) in
            info.names.iter().zip(&info.providers).zip(&info.devices)
        {
            let description = match provider {
                FidoProvider::SecurityKey => "security key",
                FidoProvider::WindowsPlatform => {
                    "Windows platform passkey (independent hardware unverified)"
                }
                FidoProvider::Browser { .. } => {
                    "browser passkey (may sync; not proof of a separate physical key)"
                }
            };
            println!("Enrolment label: {label} [{description}]");
            if !provider.is_passkey() {
                if let Some(device) = directory.owner(credential) {
                    println!("Vault FIDO2 key: {device}");
                }
            }
        }
        println!(
            "Offline recovery: {}",
            if info.recovery { "yes" } else { "no" }
        );
        if let Err(error) = list_connected_devices() {
            eprintln!("Security key enumeration unavailable: {error}");
        }
        return Ok(());
    }
    let label = sub
        .get_one::<String>("key-name")
        .ok_or_else(|| cli_error("missing key name"))?
        .as_str();
    validate_label(label)?;
    let label = if action == "add" {
        label
    } else {
        devices::resolve(vault, &info, label)?
    };
    if action == "browser" {
        let index = info
            .names
            .iter()
            .position(|n| n == label)
            .ok_or_else(|| cli_error("Unknown credential label."))?;
        if !info.providers[index].is_browser() {
            return Err(cli_error("This credential is not a browser passkey."));
        }
        return browser_choice::change(
            &info.devices[index].id,
            sub.get_one::<String>("browser-choice").map(String::as_str),
        );
    }
    if action == "verify" {
        if key_selector(args).is_some() {
            return Err(cli_error("Specify only the label after fido2 verify."));
        }
        if !info.names.iter().any(|item| item == label) {
            return Err(cli_error(
                "No enrolment has this label. Use fido2 list to check the labels.",
            ));
        }
        let response = fido::unlock(name, &info, Some(label), None, "Verify Profile only", false)?;
        vault.unlock_fido_profile(name, &response)?.lock();
        println!("Verified enrolment {label} for Profile {name}.");
        return Ok(());
    }
    let remove = action == "remove";
    let rename = action == "rename";
    let provider = enrolment_provider(sub);
    if provider == FidoProvider::WindowsPlatform {
        revault_authenticator::platform_passkey::available()?;
    }
    let new_label = if rename {
        Some(
            sub.get_one::<String>("new-key-name")
                .ok_or_else(|| cli_error("missing new enrolment label"))?
                .as_str(),
        )
    } else {
        None
    };
    if remove || rename {
        let index = info
            .names
            .iter()
            .position(|n| n == label)
            .ok_or_else(|| cli_error("key is not enrolled"))?;
        if remove {
            if info.devices.len() + usize::from(info.recovery) <= 2 {
                return Err(cli_error("keep two unlock routes. Add a key first"));
            }
            if !info.recovery
                && info
                    .providers
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != index)
                    .all(|(_, p)| p.is_passkey())
            {
                return Err(cli_error(
                    "Keep offline recovery or at least one security key. Passkeys may sync.",
                ));
            }
        }
        if let Some(new_label) = new_label {
            validate_label(new_label)?;
            if info.names.iter().any(|n| n == new_label) {
                return Err(cli_error("Choose a new unique enrolment label."));
            }
        }
    } else if action == "add" {
        if !provider.is_passkey() {
            let dir = vault.device_directory()?;
            dir.identity(label)?;
            if info.devices.iter().any(|c| dir.owner(c) == Some(label)) {
                return Err(cli_error("This key already has access to the Profile."));
            }
        }
        if provider.is_passkey() && policy != FidoPolicy::Pin {
            return Err(cli_error("Passkeys require user verification. Replace touch-only protection before adding one."));
        }
        info.check_new_key(label)?;
        require_enrolment_terminal()?;
    } else {
        return Err(cli_error("unknown FIDO2 command"));
    }
    let operation = if remove {
        format!("Authorise removal of FIDO2 credential {label}")
    } else if let Some(new_label) = new_label {
        format!("Authorise renaming FIDO2 credential {label} to {new_label}")
    } else {
        format!("Authorise adding FIDO2 credential {label}")
    };
    let current = fido::unlock(
        name,
        &info,
        key_selector(args)
            .map(|s| devices::resolve(vault, &info, s))
            .transpose()?,
        remove.then_some(label),
        &operation,
        false,
    )?;
    if remove {
        vault.remove_profile_key(name, &current, label)?;
        eprintln!("Earlier Vault backups retain the removed credential.");
    } else if let Some(new_label) = new_label {
        vault.rename_profile_key(name, &current, label, new_label)?;
    } else {
        vault.unlock_fido_profile(name, &current)?.lock();
        if provider.is_passkey() {
            let existing = info
                .devices
                .iter()
                .zip(&info.providers)
                .filter(|(_, registered)| *registered == &provider)
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>();
            let (key, response) =
                fido::enrol_passkey(name, policy, &info.salt, label, &existing, &provider)?;
            vault.add_profile_key_with_provider(name, &current, label, key, &response, provider)?;
        } else {
            swap_key(label)?;
            let (key, response) = fido::registered(vault, name, label, policy, &info.salt)?;
            vault.add_profile_key(name, &current, label, key, &response)?;
        }
    }
    println!("Profile {name} key {label} {action} succeeded. Update your Vault backup.");
    Ok(())
}

pub(super) fn manage(action: &str, args: &ArgMatches) -> CliResult<()> {
    let name = args
        .get_one::<String>("name")
        .ok_or_else(|| cli_error("supply a protected Profile name"))?;
    revault_vault_api::validate_vault_record_name(name)?;
    let vault = profile_vault()?;
    match action {
        "create" => {
            if key_selector(args).is_some() {
                return Err(cli_error("use --label for each new credential"));
            }
            if vault.profile_exists(name)? || vault.protected_profile_exists(name)? {
                return Err(cli_error("Profile name already in use"));
            }
            let factors = enrollment(&vault, name, args)?;
            if password_type(args) {
                vault.create_protected_password_profile(name, factors)?;
            } else {
                vault.create_protected_profile(name, factors)?;
            }
        }
        "protect" | "passphrase" => {
            if action == "protect" {
                validate_method(args)?;
            }
            if action == "passphrase" && {
                let info = vault.protected_unlock_info(name)?;
                info.policy.is_some() || info.desktop_pin
            } {
                return Err(cli_error(
                    "Use protect passphrase to switch this Profile to passphrase protection.",
                ));
            }
            if action == "protect" && !vault.protected_profile_exists(name)? {
                let password = vault.password_profile_exists(name)?;
                if !password && !vault.private_key_exists(name)? {
                    return Err(cli_error("Profile not found."));
                }
                if args.get_flag("recover") || key_selector(args).is_some() {
                    return Err(cli_error(
                        "no independent key or recovery credential enrolled",
                    ));
                }
                if method(args) == "vault" {
                    return Ok(());
                }
                if name == VaultDirectory::DEFAULT_KEY_NAME {
                    return Err(cli_error(
                        "create a separate Profile for independent protection",
                    ));
                }
                eprintln!("Older backups and previously issued keys keep their original access. Use a fresh identity if those copies are untrusted.");
                let factors = enrollment(&vault, name, args)?;
                if password {
                    vault.protect_password_profile(name, factors)?;
                } else {
                    vault.protect_key_pair(name, factors)?;
                }
                revault_vault_api::forget_all()?;
                println!("Profile {name} protection changed. Existing sessions cleared.");
                println!("Other recipients, issued handles and earlier backups retain their access. Review each Lockbox with access list.");
                return Ok(());
            }
            let downgrade = action == "protect" && method(args) == "vault";
            let operation = if downgrade {
                "Remove independent protection and allow Vault-only access"
            } else {
                "Replace ALL unlock methods"
            };
            let old = unlock(&vault, name, args, operation, false)?;
            if downgrade {
                vault.protect_with_vault(old)?;
                println!("Profile {name} now uses Vault protection only.");
                println!("Opening the Vault now permits use of this Profile without independent approval.");
                return Ok(());
            }
            if action == "protect" {
                eprintln!("Replacing all current unlock methods, including all named keys and recovery. Old backups keep their old credentials.");
            }
            if action == "protect"
                && method(args) == "fido2"
                && !enrolment_provider(args).is_passkey()
            {
                eprint!("Connect the new key and press Enter to enrol it: ");
                io::stderr().flush()?;
                if !io::stdin().is_terminal() || io::stdin().read_line(&mut String::new())? == 0 {
                    return Err(cli_error("interactive enrolment required"));
                }
            }
            vault.replace_profile_factors(old, enrollment(&vault, name, args)?)?;
            println!("Other recipients and prior backups retain their access. Review each Lockbox with access list.");
        }
        "verify" => unlock(&vault, name, args, "Verify Profile only", false)?.lock(),
        "fido2" | "keys" => return manage_devices(&vault, name, args),
        _ => return Err(cli_error("unknown protected Profile command")),
    }
    println!("Profile {name} — {action} succeeded");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_accepts_labelled_and_plain_codes() {
        let code = "ab".repeat(32);
        let profile = "owner-2";
        let record = format!(
            "{}{code}",
            revault_authenticator::desktop::recovery_label(profile)
        );
        let secret = |s: &str| SecretString::try_from_slice(s.as_bytes()).unwrap();
        for value in [&record, &code] {
            assert!(recovery_input(profile, secret(value)).unwrap() == secret(&code));
        }
        assert!(recovery_input("other", secret(&record)).is_err());
        assert!(recovery_input(profile, secret(&record[..record.len() - 1])).is_err());
    }

    fn parse(params: &str) -> Result<ArgMatches, clap::Error> {
        let mut args = params.split_whitespace().map(str::to_owned).collect();
        target_first(&mut args);
        super::super::help::command(false)
            .try_get_matches_from(std::iter::once("lbx".to_owned()).chain(args))
    }

    #[test]
    fn named_keys_are_target_first() {
        for args in [
            "vault profiles prod create --protect fido2 --label office",
            "vault profiles prod create --protect fido2 --provider browser --label laptop",
            "vault profiles prod create --type password --protect fido2 --provider browser",
            "vault profiles prod create --protect fido2 --provider security-key",
            "vault profiles prod fido2 add local --provider platform --authorise-with home",
            "vault profiles prod fido2 browser laptop default",
            "vault profiles prod protect fido2 --provider browser --recover",
            "vault profiles prod fido2 add laptop --provider browser --authorise-with home",
            "vault profiles prod fido2 rename laptop newlaptop --authorise-with home",
            "vault profiles prod protect fido2 --label home",
            "vault profiles prod fido2 verify travel",
            "vault profiles prod fido2 list",
            "vault profiles prod fido2 ls",
            "vault profiles prod fido2 add travel",
            "vault profiles prod fido2 add travel --authorise-with home",
            "vault profiles prod fido2 remove travel --fido-key home",
            "vault profiles prod keys list",
            "vault profiles prod keys ls",
            "vault profiles prod keys add travel",
            "vault profiles prod keys remove travel --fido-key home",
            "vault profiles prod create --protect fido2 --key-name home",
            "vault profiles prod verify --fido-key travel",
            "bag.lbox cat manifest --fido-key home",
        ] {
            parse(args).unwrap();
        }
        for args in [
            "vault profiles prod fido2 verify",
            "vault profiles prod fido2 verify travel --provider browser",
            "vault profiles prod fido2 remove travel --provider browser",
            "vault profiles prod fido2 add travel --provider unknown",
            "vault profiles prod fido2 add travel --provider native",
            "vault profiles prod fido2 rename travel",
            "vault profiles prod fido2 rename travel newtravel --provider browser",
            "vault profiles prod create --provider browser",
            "bag.lbox cat manifest --provider browser",
            "vault profiles prod fido2 verify travel --recover",
            "vault profiles prod fido2 verify travel --authorise-with office",
            "vault profiles prod fido2 verify travel --spare",
            "vault profiles prod create --label office",
            "vault profiles prod fido2 remove",
            "vault profiles prod fido2 add",
            "vault profiles prod fido2 add travel --use-label home",
            "vault profiles prod verify --use-label home",
            "vault profiles prod fido2 add travel --authorise-with home --authorise-with office",
            "vault profiles prod keys remove",
            "vault profiles prod keys add",
            "vault profiles prod create --key-name home",
            "vault profiles prod verify --spare",
            "vault profiles prod add-spare",
            "vault profiles prod protect fido2 --with-spare",
        ] {
            assert!(parse(args).is_err(), "{args}");
        }
    }
    #[test]
    fn browser_enrolment_requires_verified_device_and_one_label() {
        let validate = |args: &str| {
            let matches = parse(args).unwrap();
            let (_, sub) = matches
                .subcommand_matches("vault")
                .unwrap()
                .subcommand_matches("profiles")
                .unwrap()
                .subcommand()
                .unwrap();
            validate_method(sub)
        };
        for args in [
            "vault profiles prod create --protect fido2 --provider browser",
            "vault profiles prod protect fido2 --provider browser --label phone",
            "vault profiles prod create --protect fido2 --provider security-key --touch-only --label home --label spare",
        ] {
            validate(args).unwrap();
        }
        for args in [
            "vault profiles prod create --protect fido2 --provider browser --touch-only",
            "vault profiles prod protect fido2 --provider browser --label first --label second",
            "vault profiles prod create --protect passphrase --provider browser",
            "vault profiles prod protect vault --provider security-key",
        ] {
            assert!(validate(args).is_err(), "{args}");
        }
    }

    #[test]
    fn pin_is_a_profile_method_only() {
        for args in [
            "vault profiles prod create --protect pin",
            "vault profiles prod create --type password --protect pin",
            "vault profiles prod protect pin --recover",
        ] {
            let matches = parse(args).unwrap();
            let (_, sub) = matches
                .subcommand_matches("vault")
                .unwrap()
                .subcommand_matches("profiles")
                .unwrap()
                .subcommand()
                .unwrap();
            assert_eq!(method(sub), "pin");
            validate_method(sub).unwrap();
        }
    }
    #[test]
    fn target_first_and_legacy_profile_forms_agree() {
        for args in [
            "vault profiles prod create --protect fido2",
            "vault profile create prod --protect fido2",
        ] {
            let matches = parse(args).unwrap();
            let create = matches
                .subcommand_matches("vault")
                .unwrap()
                .subcommand_matches("profiles")
                .unwrap()
                .subcommand_matches("create")
                .unwrap();
            assert_eq!(create.get_one::<String>("name").unwrap(), "prod");
            assert_eq!(method(create), "fido2");
            assert!(!create.get_flag("touch-only"));
        }
        for args in [
            "vault profiles prod create --touch-only",
            "vault profiles prod create --device",
            "vault profiles prod create --fido2",
            "vault profiles prod create --protect device",
            "vault profiles prod protect device",
            "vault profiles prod protect --device",
            "vault profiles prod protect --fido2",
            "vault profiles prod devices list",
            "vault devices list",
            "vault profiles prod create --passphrase --protect fido2",
            "vault profiles prod create --password --fido2",
            "vault profiles prod protect",
            "vault profiles prod verify --recover --spare",
            "vault profiles prod verify --recover --fido-key office",
            "vault profiles prod create --protect fido2 --with-spare",
        ] {
            assert!(parse(args).is_err(), "{args}");
        }
    }
}
