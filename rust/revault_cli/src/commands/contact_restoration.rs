use super::*;
use crate::commands::{aliases, context};
use revault_lockbox_api::LockboxId;
use revault_vault_api::{ContactRestoration, RestorationReceipt};

fn load_pending(
    vault: &VaultDirectory,
    id: LockboxId,
    original: &str,
) -> CliResult<ContactRestoration> {
    vault
        .pending_contact_restorations()?
        .into_iter()
        .find(|r| r.id == *id.as_bytes() && r.path == original)
        .ok_or_else(|| cli_error("This Lockbox has no pending Contact access."))
}

pub(super) fn run(command: &str, args: &ArgMatches, access: &Access) -> CliResult<()> {
    let selector = if command == "pending" {
        None
    } else {
        optional_value(args, "lockbox")
    };
    let target = selector
        .map(|s| aliases::resolve_with_policy(s, aliases::TargetPolicy::Remembered))
        .transpose()?;
    let vault = default_vault()?;
    let aliases = vault.list_lockbox_aliases()?;
    let known = vault.list_known_lockboxes()?;
    let name = if command == "pending" {
        None
    } else {
        optional_value(args, "name")
    };
    let key = if command == "restore" {
        Some(vault.load_contact(name.ok_or_else(|| cli_error("Contact name required"))?)?)
    } else {
        None
    };
    let passwords = command == "dismiss" && args.get_flag("passwords");
    let mut rows = Vec::new();
    let mut work = Vec::new();
    let entries = vault.pending_contact_restorations()?;
    for entry in &entries {
        let id = LockboxId::from_bytes(entry.id);
        let mut path = entry.path.clone();
        if let Some((requested, expected)) = &target {
            let same_path = |p: &str| {
                p == requested
                    || fs::canonicalize(p)
                        .ok()
                        .zip(fs::canonicalize(requested).ok())
                        .is_some_and(|(a, b)| a == b)
            };
            if expected.is_some_and(|value| value != id) {
                continue;
            }
            if !same_path(&path)
                && (Path::new(&path).exists()
                    || entries.iter().filter(|r| r.id == entry.id).count() != 1
                    || !known
                        .iter()
                        .any(|k| k.lockbox_id == id && same_path(&k.path)))
            {
                continue;
            }
            path.clone_from(requested);
        } else if !Path::new(&path).exists()
            && entries.iter().filter(|r| r.id == entry.id).count() == 1
        {
            let mut matches = known
                .iter()
                .filter(|k| k.lockbox_id == id && Path::new(&k.path).exists());
            if let Some(first) = matches.next() {
                if matches.next().is_none() {
                    path.clone_from(&first.path);
                }
            }
        }
        let alias = aliases
            .iter()
            .filter(|a| a.lockbox_id == id)
            .map(|a| format!("a@{}", a.name))
            .collect::<Vec<_>>()
            .join(", ");
        let before = rows.len();
        for (contact, details) in &entry.contacts {
            if command == "pending" || name == Some(contact.as_str()) {
                rows.push(vec![
                    path.clone(),
                    alias.clone(),
                    contact.clone(),
                    details.old_fingerprint.clone().unwrap_or_default(),
                ]);
            }
        }
        if (command == "pending" || passwords) && entry.removed_passwords > 0 {
            rows.push(vec![
                path.clone(),
                alias.clone(),
                format!("{} password grant(s) to review", entry.removed_passwords),
                String::new(),
            ]);
        }
        if !passwords && name.is_none() && entry.unidentified != 0 {
            rows.push(vec![
                path.clone(),
                alias,
                format!("{} unidentified recipient(s)", entry.unidentified),
                String::new(),
            ]);
        }
        if before != rows.len() {
            work.push((id, entry.path.clone(), path));
        }
    }
    drop(vault);
    let format = if command == "pending" {
        output_format_from_matches(args)?
    } else {
        OutputFormat::Table
    };
    if rows.is_empty() {
        if format == OutputFormat::Table {
            println!("No Contact access is pending for this selection.");
        }
        return Ok(());
    }
    print_records(
        &["lockbox", "alias", "former_recipient", "former_fingerprint"],
        rows,
        format,
    )?;
    if command == "pending" {
        return Ok(());
    }
    if let Some(key) = &key {
        println!(
            "Verified replacement fingerprint  {}",
            format_fingerprint_code(&public_key_fingerprint(key))
        );
    }
    if !args.get_flag("yes") {
        eprint!("Apply {command} to the listed Lockboxes? [y/N] ");
        io::stderr().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Ok(());
        }
    }
    let mut failures = 0usize;
    for (id, original, path) in work {
        let result = match (name, &key) {
            (Some(name), Some(key)) => restore(id, &original, &path, name, key, access),
            _ => dismiss(id, &original, name, passwords),
        };
        if let Err(error) = result {
            eprintln!("{path}: {error}");
            failures += 1;
        }
    }
    if failures > 0 {
        return Err(cli_error(format!(
            "Review {failures} unresolved Lockbox(es) with lbx vault contact pending."
        )));
    }
    Ok(())
}

fn dismiss(id: LockboxId, original: &str, name: Option<&str>, passwords: bool) -> CliResult<()> {
    let vault = default_vault()?;
    let mut entry = load_pending(&vault, id, original)?;
    if let Some(name) = name {
        entry.contacts.remove(name);
    } else if passwords {
        entry.removed_passwords = 0;
    } else {
        entry.unidentified = 0;
    }
    vault.update_contact_restoration(&entry)?;
    Ok(())
}

fn restore(
    id: LockboxId,
    original: &str,
    path: &str,
    name: &str,
    key: &ContactPublicKey,
    access: &Access,
) -> CliResult<()> {
    let fingerprint = public_key_fingerprint(key);
    let mut lockbox = open_existing(path, access)?;
    if lockbox.lockbox_id() != id {
        return Err(cli_error("Lockbox identity has changed."));
    }
    let vault = default_vault()?;
    let mut entry = load_pending(&vault, id, original)?;
    let contact = entry
        .contacts
        .get_mut(name)
        .ok_or_else(|| cli_error("Contact access is no longer pending."))?;
    if public_key_fingerprint(&vault.load_contact(name)?) != fingerprint {
        return Err(cli_error(
            "Contact key changed after confirmation. Review its fingerprint again.",
        ));
    }
    let owner = lockbox
        .owner_inspection()?
        .fingerprint
        .ok_or_else(|| cli_error("Contact restoration requires a signed Lockbox."))?;
    let signer = vault
        .find_owner_signing_key(&owner)?
        .ok_or_else(|| cli_error("Local owner Profile required."))?;
    lockbox.set_owner_signing_key(signer);
    let mut committed = false;
    if let Some(receipt) = &contact.receipt {
        if lockbox.wrapped_grant_digest(receipt.grant)? == Some(receipt.digest) {
            if receipt.fingerprint != fingerprint {
                return Err(cli_error("An earlier replacement key already has access. Review and revoke that grant first."));
            }
            committed = true;
        }
    }
    if !committed {
        let grant = lockbox.add_contact_named(name, key)?;
        let digest = lockbox
            .wrapped_grant_digest(grant)?
            .ok_or_else(|| cli_error("Prepared grant is missing."))?;
        contact.receipt = Some(RestorationReceipt {
            grant,
            digest,
            fingerprint: fingerprint.clone(),
        });
        vault.update_contact_restoration(&entry)?;
        lockbox.commit()?;
    }
    drop(lockbox);
    drop(vault);
    let reopened = context::open_existing_read_only(path, access)?;
    let vault = default_vault()?;
    let mut entry = load_pending(&vault, id, original)?;
    let receipt = entry
        .contacts
        .get(name)
        .and_then(|r| r.receipt.as_ref())
        .ok_or_else(|| cli_error("Prepared grant could not be verified."))?;
    if reopened.lockbox_id() != id
        || receipt.fingerprint != fingerprint
        || reopened.wrapped_grant_digest(receipt.grant)? != Some(receipt.digest)
    {
        return Err(cli_error(
            "The reopened Lockbox does not contain the prepared Contact grant.",
        ));
    }
    context::mirror_key_directory_with_vault(&reopened, path, &vault)?;
    vault.remember_access_slot_label(id, receipt.grant, format!("contact:{name}"))?;
    entry.contacts.remove(name);
    vault.update_contact_restoration(&entry)?;
    println!("Restored {name} on {path}");
    Ok(())
}
