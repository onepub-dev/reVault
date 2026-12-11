use crate::archive_reader::{
    ContactKeyPair, Lockbox, LockboxOpen, ReadOnly, SecretString, SecretVec,
};
use crate::export_archive::export_archive_v1;
use crate::vault_reader::{local_vault, VaultDirectory};
use sha2::{Digest, Sha256};
use std::env;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use zeroize::Zeroizing;

const IPC_MAGIC: &[u8; 8] = b"LBXMIPC1";
const MAX_SECRET_BYTES: usize = 1024 * 1024;
const MAX_SECRET_COUNT: usize = 4096;

pub(super) fn main() {
    // Windows executables start with a smaller main-thread stack than Rust
    // worker threads. Historical key decoding includes stack-heavy
    // cryptographic validation, so perform the export on an explicitly sized
    // stack on every platform for consistent behaviour.
    let worker = std::thread::Builder::new()
        .name("archive-v1-export".to_string())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| run().map_err(|err| err.to_string()));
    let result = match worker {
        Ok(worker) => worker
            .join()
            .unwrap_or_else(|_| Err("historical migration worker panicked".to_string())),
        Err(err) => Err(format!(
            "failed to start historical migration worker: {err}"
        )),
    };
    if let Err(err) = result {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.as_slice() == ["capabilities"] {
        println!(
            "{{\"protocol\":3,\"classify_access\":true,\"artifact\":\"archive\",\"native_version\":1,\"migration_schema\":2}}"
        );
        return Ok(());
    }
    if !args.starts_with(&["migrate".into(), "archive".into(), "export".into()]) {
        return Err("unsupported historical migration command".into());
    }
    let source = args.get(3).ok_or("archive export requires a source")?;
    let output = option(&args, "--output")
        .map(PathBuf::from)
        .ok_or("historical export requires --output")?;
    let source_fingerprint = fingerprint_file(&PathBuf::from(source))?;
    let mut secrets = read_secret_frame()?;
    if secrets.len() < 2 {
        return Err("historical archive export requires two framed passwords".into());
    }
    let mut contact_keys = secrets.split_off(2);
    let raw = if args.iter().any(|arg| arg == "--framed-key") {
        if contact_keys.is_empty() {
            return Err("missing framed content key".into());
        }
        Some(contact_keys.remove(0))
    } else {
        None
    };
    let artifact_password = SecretString::from_secure_vec(secrets.pop().unwrap());
    let vault_password = SecretString::from_secure_vec(secrets.pop().unwrap());
    let artifact_bytes = artifact_password.with_bytes(|bytes| Zeroizing::new(bytes.to_vec()))?;
    let classify = args.iter().any(|arg| arg == "--classify-access");
    let password_count: usize = option(&args, "--password-count").unwrap_or("0").parse()?;
    if password_count > contact_keys.len() {
        return Err("invalid password classification count".into());
    }
    let passwords = contact_keys.split_off(contact_keys.len() - password_count);
    let mut signing_records = Vec::new();
    let contact_keys = if classify {
        if contact_keys.len() % 2 != 0 {
            return Err("classification requires paired opening and signing records".into());
        }
        let mut opening = Vec::new();
        let mut records = contact_keys.into_iter();
        while let Some(key) = records.next() {
            opening.push(key);
            signing_records.push(records.next().unwrap());
        }
        opening
    } else {
        contact_keys
    };
    let mut classification_keys = Vec::new();
    if classify {
        for key in &contact_keys {
            classification_keys.push(key.try_clone()?);
        }
    }
    let lockbox = open_archive(source, &vault_password, contact_keys).or_else(|original| {
        if let Some(key) = raw {
            if let Ok(opened) =
                Lockbox::open(std::path::Path::new(source), LockboxOpen::ContentKey(key))
            {
                return Ok(opened);
            }
        }
        for password in &passwords {
            let password = SecretString::from_secure_vec(password.try_clone()?);
            if let Ok(opened) = Lockbox::open(
                std::path::Path::new(source),
                LockboxOpen::Password(&password),
            ) {
                return Ok(opened);
            }
        }
        Err(original)
    })?;
    if classify {
        let owner = lockbox.owner_inspection()?.fingerprint;
        let mut owner_profile = None;
        let mut local_profiles = Vec::new();
        let mut local_passwords = Vec::new();
        let slots = lockbox.migration_list_key_slots();
        let mut matched = std::collections::BTreeSet::new();
        for (index, (key, signer)) in classification_keys
            .into_iter()
            .zip(signing_records)
            .enumerate()
        {
            let signer =
                crate::archive_reader::OwnerSigningKeyPair::from_private_key_record(signer)?;
            if owner.as_deref() == Some(signer.fingerprint()?.as_str()) {
                owner_profile = Some(index);
            }
            let key = ContactKeyPair::from_private_key_record(key)?;
            let mut opens = false;
            for slot in &slots {
                if lockbox.migration_contact_opens_slot(slot.id, &key)? {
                    matched.insert(slot.id);
                    opens = true;
                }
            }
            if opens {
                local_profiles.push(index);
            }
        }
        let owner_profile = owner_profile.ok_or(
            "verified archive owner is not a locally owned Profile; source was not replaced",
        )?;
        for (index, password) in passwords.into_iter().enumerate() {
            let password = SecretString::from_secure_vec(password);
            let mut opens = false;
            for slot in &slots {
                if lockbox.migration_password_opens_slot(slot.id, &password)? {
                    matched.insert(slot.id);
                    opens = true;
                }
            }
            if opens {
                local_passwords.push(index);
            }
        }
        let removed_slots: Vec<_> = slots
            .iter()
            .filter(|slot| {
                !matched.contains(&slot.id)
                    && matches!(
                        slot.protection,
                        crate::archive_reader::LockboxKeySlotProtection::Contact
                    )
            })
            .map(|slot| slot.id)
            .collect();
        let removed_passwords = slots
            .iter()
            .filter(|slot| {
                !matched.contains(&slot.id)
                    && matches!(
                        slot.protection,
                        crate::archive_reader::LockboxKeySlotProtection::Password
                    )
            })
            .count();
        if fingerprint_file(&PathBuf::from(source))? != source_fingerprint {
            return Err("source archive changed during classification".into());
        }
        // This internal JSON is consumed by the parent, never displayed to users.
        println!(
            "{}",
            serde_json::json!({"owner_profile":owner_profile,"local_profiles":local_profiles,"local_passwords":local_passwords,"removed_slots":removed_slots,"removed_passwords":removed_passwords})
        );
        return Ok(());
    }
    export_archive_v1(&lockbox, &output, &artifact_bytes, random_id()?)?;
    if fingerprint_file(&PathBuf::from(source))? != source_fingerprint {
        return Err("v1 archive changed while it was being exported".into());
    }
    Ok(())
}

fn open_archive(
    source: &str,
    vault_password: &SecretString,
    contact_key_records: Vec<SecretVec>,
) -> Result<Lockbox<ReadOnly>, Box<dyn std::error::Error>> {
    for record in contact_key_records {
        let key = ContactKeyPair::from_private_key_record(record)?;
        if let Ok(lockbox) = Lockbox::open(&PathBuf::from(source), LockboxOpen::ContactKeyPair(key))
        {
            return Ok(lockbox);
        }
    }
    if let Ok(lockbox) = local_vault().open_lockbox_read_only(source) {
        return Ok(lockbox);
    }

    // A direct archive migration is normally run after the vault itself has
    // been upgraded. This historical binary may therefore be unable to parse
    // the current vault format; password-only archives must still reach the
    // explicit password fallback below.
    if let Ok(vault) = VaultDirectory::open_or_create_default(vault_password) {
        for profile in vault.list_private_keys()? {
            let history = vault.list_profile_generations(&profile)?;
            for generation in history.generations {
                let key = vault.load_private_key_generation(&profile, generation.index)?;
                if let Ok(lockbox) =
                    Lockbox::open(&PathBuf::from(source), LockboxOpen::ContactKeyPair(key))
                {
                    return Ok(lockbox);
                }
            }
        }
    }

    if let Some(password) = SecretString::try_from_env("LOCKBOX_PASSWORD")? {
        return Ok(Lockbox::open(
            &PathBuf::from(source),
            LockboxOpen::Password(&password),
        )?);
    }

    Err(
        "no vault Profile key can open the archive; if it is password-only, set LOCKBOX_PASSWORD"
            .into(),
    )
}

fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|value| value == name)
        .and_then(|index| args.get(index + 1))
        .map(String::as_str)
}

fn read_secret_frame() -> Result<Vec<SecretVec>, Box<dyn std::error::Error>> {
    let mut input = std::io::stdin().lock();
    let mut magic = [0u8; 8];
    input.read_exact(&mut magic)?;
    if &magic != IPC_MAGIC {
        return Err("invalid migration IPC protocol".into());
    }
    let mut count_bytes = [0u8; 4];
    input.read_exact(&mut count_bytes)?;
    let count = u32::from_le_bytes(count_bytes) as usize;
    if !(2..=MAX_SECRET_COUNT).contains(&count) {
        return Err("unexpected migration secret count".into());
    }
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        let mut len_bytes = [0u8; 4];
        input.read_exact(&mut len_bytes)?;
        let len = u32::from_le_bytes(len_bytes) as usize;
        if len == 0 || len > MAX_SECRET_BYTES {
            return Err("invalid migration secret length".into());
        }
        let mut bytes = vec![0u8; len];
        input.read_exact(&mut bytes)?;
        values.push(SecretVec::try_from_vec(bytes)?);
    }
    Ok(values)
}

fn random_id() -> Result<[u8; 16], revault_migration_format::MigrationError> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id)
        .map_err(|err| revault_migration_format::MigrationError::Io(err.to_string()))?;
    Ok(id)
}

fn fingerprint_file(path: &std::path::Path) -> Result<[u8; 32], Box<dyn std::error::Error>> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(digest.finalize().into())
}
