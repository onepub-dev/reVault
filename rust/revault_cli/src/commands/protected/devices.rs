//! Vault FIDO2 key inventory. A name is never evidence of possession.
use super::*;
use revault_vault_api::DeviceDirectory;
use std::collections::BTreeMap;

pub(crate) fn command() -> Command {
    let named = |action: &'static str, about: &'static str| {
        Command::new(action)
            .about(about)
            .arg(Arg::new("key-name").value_name("NAME").required(true))
    };
    Command::new("fido2").about("Manage physical security keys across Profiles")
        .subcommand_required(true)
        .subcommand(Command::new("list").visible_alias("ls").about("List registered FIDO2 keys and linked Profiles"))
        .subcommand(Command::new("status").about("Show backup coverage and unlinked enrolments"))
        .subcommand(named("add","Register a separate FIDO2 identity with PIN and touch. Grants no Profile access."))
        .subcommand(named("rename","Change the Vault name while keeping local Profile labels").arg(Arg::new("new-name").required(true)))
        .subcommand(named("verify","Test each linked Profile and report missing coverage"))
        .subcommand(named("remove","Review removal of all linked slots. Requires another enrolled key for each Profile.")
            .arg(Arg::new("confirm").long("confirm").action(ArgAction::SetTrue).help("Authorise removal after reviewing the affected Profiles")))
        .after_help("Register a key before granting it access.\n  lbx vault fido2 add everyday\n  lbx vault profiles production create --protect fido2 --label everyday\n  lbx vault fido2 add backup\n  lbx vault profiles production fido2 add backup\n  lbx vault fido2 status\n  lbx vault fido2 remove everyday")
}

/// Keep legacy Profile labels usable, but never silently select a different
/// credential when a global name and a local label overlap.
pub(super) fn resolve<'a>(
    vault: &VaultDirectory,
    info: &'a ProtectedProfileInfo<impl Sync>,
    selector: &'a str,
) -> CliResult<&'a str> {
    let dir = vault.device_directory()?;
    let mut found = None;
    for ((label, credential), provider) in info.names.iter().zip(&info.devices).zip(&info.providers)
    {
        if label == selector || (!provider.is_passkey() && dir.owner(credential) == Some(selector))
        {
            if found.is_some() {
                return Err(cli_error(
                    "FIDO2 key name conflicts with a local label. Rename the Vault FIDO2 key first.",
                ));
            }
            found = Some(label.as_str());
        }
    }
    Ok(found.unwrap_or(selector))
}

struct Coverage {
    profile: String,
    linked: BTreeMap<String, String>,
    pending: Vec<String>,
    browser: Vec<String>,
    platform: Vec<String>,
    recovery: bool,
}
fn inventory(vault: &VaultDirectory, dir: &DeviceDirectory) -> CliResult<Vec<Coverage>> {
    let mut rows = Vec::new();
    for profile in vault.list_protected_profiles()? {
        let info = vault.protected_unlock_info(&profile)?;
        if info.policy.is_none() {
            continue;
        }
        let mut linked = BTreeMap::new();
        let mut pending = Vec::new();
        let mut browser = Vec::new();
        let mut platform = Vec::new();
        for ((key, label), provider) in info.devices.iter().zip(info.names).zip(info.providers) {
            if provider == FidoProvider::WindowsPlatform {
                platform.push(label);
                continue;
            }
            if provider.is_browser() {
                browser.push(label);
                continue;
            }
            if let Some(name) = dir.owner(key) {
                if linked.insert(name.to_owned(), label).is_some() {
                    return Err(cli_error("Duplicate FIDO2 key link in Profile"));
                }
            } else {
                pending.push(label);
            }
        }
        rows.push(Coverage {
            profile,
            linked,
            pending,
            browser,
            platform,
            recovery: info.recovery,
        });
    }
    Ok(rows)
}

pub(crate) fn run(args: &ArgMatches) -> CliResult<()> {
    let (action, sub) = args
        .subcommand()
        .ok_or_else(|| cli_error("Choose a FIDO2 action"))?;
    let vault = profile_vault()?;
    let dir = vault.device_directory()?;
    let rows = inventory(&vault, &dir)?;
    if action == "list" {
        if dir.entries().next().is_none() {
            println!(
                "No registered FIDO2 keys. Use lbx vault fido2 status to see unlinked enrolments."
            );
        }
        for (name, _) in dir.entries() {
            let profiles: Vec<_> = rows
                .iter()
                .filter(|r| r.linked.contains_key(name))
                .map(|r| r.profile.as_str())
                .collect();
            println!(
                "{name}  {} linked Profile(s)  {}",
                profiles.len(),
                profiles.join(", ")
            );
        }
        return Ok(());
    }
    if action == "status" {
        if rows.is_empty() {
            println!("No FIDO2 Profiles.");
        }
        let registered = dir.entries().map(|(name, _)| name).collect::<Vec<_>>();
        println!("Registered FIDO2 keys [{}]", registered.join(", "));
        for row in rows {
            let missing = registered
                .iter()
                .copied()
                .filter(|n| !row.linked.contains_key(*n))
                .collect::<Vec<_>>()
                .join(", ");
            let linked = row.linked.keys().cloned().collect::<Vec<_>>().join(", ");
            let warning = if row.linked.len() < 2 {
                "  Fewer than two linked FIDO2 keys"
            } else {
                ""
            };
            println!(
                "{}  linked [{}]  missing [{missing}]  unlinked [{}]  browser [{}]  platform [{}]  recovery {}{warning}",
                row.profile,
                linked,
                row.pending.join(", "),
                row.browser.join(", "),
                row.platform.join(", "),
                if row.recovery { "yes" } else { "no" }
            );
        }
        return Ok(());
    }
    let value = |key: &str| {
        sub.get_one::<String>(key)
            .map(String::as_str)
            .ok_or_else(|| cli_error("Missing FIDO2 key name"))
    };
    let name = value("key-name")?;
    validate_label(name)?;
    match action {
        "add" => {
            if dir.entries().any(|(n, _)| n == name) {
                return Err(cli_error("FIDO2 key name already registered"));
            }
            require_enrolment_terminal()?;
            let existing = dir
                .entries()
                .map(|(_, key)| key.clone())
                .collect::<Vec<_>>();
            vault.register_device(name, fido::register_identity(name, &existing)?)?;
            println!("Registered {name}. No Profile access granted.");
        }
        "rename" => vault.rename_device(name, value("new-name")?)?,
        "verify" => {
            dir.identity(name)?;
            let mut verified = 0;
            for row in &rows {
                let Some(label) = row.linked.get(name) else {
                    println!("{}  No linked enrolment", row.profile);
                    continue;
                };
                let info = vault.protected_unlock_info(&row.profile)?;
                let proof = fido::unlock(
                    &row.profile,
                    &info,
                    Some(label),
                    None,
                    &format!("Verify Vault FIDO2 key {name}"),
                    false,
                )?;
                vault.unlock_fido_profile(&row.profile, &proof)?.lock();
                println!("{}  Verified", row.profile);
                verified += 1;
            }
            println!("{verified} of {} FIDO2 Profiles verified.", rows.len());
            if verified == 0 || verified != rows.len() {
                return Err(cli_error("Incomplete FIDO2 coverage"));
            }
            return Ok(());
        }
        "remove" => {
            dir.identity(name)?;
            remove(
                &vault,
                &rows,
                name,
                sub.get_flag("confirm"),
                key_selector(sub),
            )?;
        }
        _ => return Err(cli_error("Unknown FIDO2 command")),
    }
    println!("Update your encrypted Vault backup.");
    Ok(())
}

fn remove(
    vault: &VaultDirectory,
    rows: &[Coverage],
    name: &str,
    confirm: bool,
    authoriser: Option<&str>,
) -> CliResult<()> {
    let mut affected = Vec::new();
    let mut blocked = false;
    for row in rows {
        if !row.pending.is_empty() {
            eprintln!(
                "{} has unlinked enrolments [{}]. Check these separately for the lost key.",
                row.profile,
                row.pending.join(", ")
            );
        }
        if let Some(label) = row.linked.get(name) {
            let security_keys = row.linked.len() - 1 + row.pending.len();
            let remaining =
                security_keys + row.browser.len() + row.platform.len() + usize::from(row.recovery);
            println!(
                "Remove {name} from {} (label {label}). {remaining} remaining unlock routes.",
                row.profile
            );
            blocked |= remaining < 2 || (security_keys == 0 && !row.recovery);
            affected.push((&row.profile, label));
        }
    }
    if blocked {
        return Err(cli_error(
            "Add a replacement first. Each Profile must retain two unlock routes, including a security key or offline recovery.",
        ));
    }
    if !confirm {
        return Err(cli_error(
            "Preview only. Repeat with --confirm to remove the key and its linked enrolments.",
        ));
    }
    let mut approvals = BTreeMap::new();
    for (profile, label) in affected {
        let info = vault.protected_unlock_info(profile)?;
        let proof = fido::unlock(
            profile,
            &info,
            authoriser.map(|s| resolve(vault, &info, s)).transpose()?,
            Some(label),
            &format!("Remove lost key {name} ({label})"),
            false,
        )?;
        approvals.insert(profile.clone(), proof);
    }
    vault.remove_device(name, &approvals)?;
    println!(
        "Removed {name} and {} linked enrolments. Earlier backups retain access.",
        approvals.len()
    );
    Ok(())
}

/// Called only on the authenticated staging copy in doctor migrate vault/all.
/// A legacy label identifies a slot within one Profile, never a physical key.
pub(crate) fn migrate_v3(vault: &VaultDirectory) -> CliResult<()> {
    for profile in vault.list_protected_profiles()? {
        let info = vault.protected_unlock_info(&profile)?;
        let Some(policy) = info.policy else { continue };
        for ((label, key), provider) in info.names.iter().zip(&info.devices).zip(&info.providers) {
            if provider.is_passkey() {
                continue;
            }
            let directory = vault.device_directory()?;
            if directory.owner(key).is_some() {
                continue;
            }
            require_enrolment_terminal()?;
            let existing = directory.entries().map(|(n, _)| n).collect::<Vec<_>>();
            let name = migration_name(&profile, label, &existing)?;
            validate_label(&name)?;
            let current = vault.protected_unlock_info(&profile)?;
            if current
                .devices
                .iter()
                .any(|c| directory.owner(c) == Some(&name))
            {
                return Err(cli_error(
                    "This key already unlocks the Profile. Choose another key.",
                ));
            }
            let old = fido::unlock(
                &profile,
                &info,
                Some(label),
                None,
                &format!("Transfer legacy enrolment {label} to Vault FIDO2 key {name}"),
                false,
            )?;
            vault.unlock_fido_profile(&profile, &old)?.lock();
            if !existing.contains(&name.as_str()) {
                let exclude = directory
                    .entries()
                    .map(|(_, c)| c.clone())
                    .collect::<Vec<_>>();
                vault.register_device(&name, fido::register_identity(&name, &exclude)?)?;
            }
            let (_, new) = fido::registered(vault, &profile, &name, policy, &info.salt)?;
            vault.migrate_device_slot(&profile, label, &name, &old, &new)?;
            println!("Migrated Profile {profile} enrolment {label} to {name}.");
        }
    }
    Ok(())
}

fn migration_name(profile: &str, label: &str, existing: &[&str]) -> CliResult<String> {
    eprintln!("Profile {profile}, old enrolment {label}. Connect its original key.");
    eprintln!("Registered FIDO2 keys [{}]. Reuse a name for the same key or enter a new name to register it.", existing.join(", "));
    eprint!("Destination FIDO2 key (blank cancels migration): ");
    io::stderr().flush()?;
    let mut name = String::new();
    io::stdin().read_line(&mut name)?;
    if name.trim().is_empty() {
        return Err(cli_error(
            "Vault migration cancelled. The source was preserved.",
        ));
    }
    Ok(name.trim().to_owned())
}
