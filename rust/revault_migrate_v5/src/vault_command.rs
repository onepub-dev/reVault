use crate::archive_reader::SecretString;
use crate::export_archive::export_vault;
use crate::vault_reader::default_vault_dir;
use std::env;
use std::io::Read;
use std::path::PathBuf;
use zeroize::Zeroizing;

const IPC_MAGIC: &[u8; 8] = b"LBXMIPC1";
const MAX_SECRET_BYTES: usize = 1024 * 1024;

pub(super) fn main() {
    // Windows executables start with a smaller main-thread stack than Rust
    // worker threads. Historical key decoding includes stack-heavy
    // cryptographic validation, so perform the export on an explicitly sized
    // stack on every platform for consistent behaviour.
    let worker = std::thread::Builder::new()
        .name("vault-v5-export".to_string())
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
            "{{\"protocol\":4,\"artifact\":\"vault\",\"native_version\":5,\"migration_schema\":4,\"container_version\":5,\"structure_versions\":[3],\"migration_schemas\":[4],\"raw_container_export\":true,\"verified_container_owner\":true}}"
        );
        return Ok(());
    }
    if !args.starts_with(&["migrate".into(), "vault".into(), "export".into()]) {
        return Err("unsupported historical migration command".into());
    }
    let output = option(&args, "--output")
        .map(PathBuf::from)
        .ok_or("historical export requires --output")?;
    let source = option(&args, "--source")
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(default_vault_dir)?;
    let mut secrets = read_secret_frame(2)?.into_iter();
    let vault_password = secrets.next().expect("framed vault password");
    let artifact_password = secrets.next().expect("framed artifact password");
    let vault_bytes = vault_password.with_bytes(|bytes| Zeroizing::new(bytes.to_vec()))?;
    let artifact_bytes = artifact_password.with_bytes(|bytes| Zeroizing::new(bytes.to_vec()))?;
    let password = SecretString::try_from_bytes(vault_bytes.to_vec())?;
    // Recovery and any lazy legacy writes occur only in this private copy.
    let source_file = source.join("local-vault.lbox");
    let _source_guard = crate::archive_reader::ScopedFileLock::read_archive(&source_file)?;
    let container = crate::archive_reader::Lockbox::open(
        &source_file,
        crate::archive_reader::LockboxOpen::Password(&password),
    )?;
    if container.format_version() != 5
        || container.format_options().encryption
            != crate::archive_reader::EncryptionMode::ChaCha20Poly1305
    {
        return Err("Vault migration requires an encrypted format-5 container".into());
    }
    drop(container);
    let working = tempfile::tempdir()?;
    std::fs::copy(&source_file, working.path().join("local-vault.lbox"))?;
    crate::output::write_verified(&output, &artifact_bytes, |staged| {
        if args.iter().any(|arg| arg == "--preserve-records") {
            // Materialize missing legacy generation metadata only in the
            // private working copy, so raw export retains every local profile.
            {
                let vault =
                    crate::vault_reader::VaultDirectory::open_or_create(working.path(), &password)?;
                for name in vault.list_private_keys()? {
                    vault.list_profile_generations(&name)?;
                }
            }
            let lockbox = crate::archive_reader::Lockbox::open(
                &working.path().join("local-vault.lbox"),
                crate::archive_reader::LockboxOpen::Password(&password),
            )?;
            if lockbox.format_version() != 5 {
                return Err("exporter requires Vault container format 5".into());
            }
            let signer =
                crate::vault_reader::VaultDirectory::migration_container_signing_key(&lockbox)?;
            if !lockbox.owner_signing_key_matches(&signer)? {
                return Err(
                    "Vault private signer does not match authenticated container owner".into(),
                );
            }
            let structure = lockbox.get_file(&crate::archive_reader::LockboxPath::new(
                "/vault/structure-version",
            )?)?;
            if std::str::from_utf8(&structure)?.trim() != "3" {
                return Err("raw container export requires Vault structure 3".into());
            }
            crate::export_archive::export_archive(
                &lockbox,
                staged,
                &artifact_bytes[..],
                random_id()?,
            )?;
        } else {
            let vault =
                crate::vault_reader::VaultDirectory::open_or_create(working.path(), &password)?;
            export_vault(&vault, staged, &artifact_bytes[..], random_id()?)?;
        }
        Ok(())
    })
}

fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|value| value == name)
        .and_then(|index| args.get(index + 1))
        .map(String::as_str)
}

fn read_secret_frame(count: usize) -> Result<Vec<SecretString>, Box<dyn std::error::Error>> {
    let mut input = std::io::stdin().lock();
    let mut magic = [0u8; 8];
    input.read_exact(&mut magic)?;
    if &magic != IPC_MAGIC {
        return Err("invalid migration IPC protocol".into());
    }
    let mut count_bytes = [0u8; 4];
    input.read_exact(&mut count_bytes)?;
    if u32::from_le_bytes(count_bytes) as usize != count {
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
        values.push(SecretString::try_from_bytes(bytes)?);
    }
    Ok(values)
}

fn random_id() -> Result<[u8; 16], revault_migration_format::MigrationError> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id)
        .map_err(|err| revault_migration_format::MigrationError::Io(err.to_string()))?;
    Ok(id)
}
