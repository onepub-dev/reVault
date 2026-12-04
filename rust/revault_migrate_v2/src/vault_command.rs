use crate::export_vault::export_vault_v2;
use crate::vault_archive_reader::SecretString;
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
        .name("vault-v2-export".to_string())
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
            "{{\"protocol\":4,\"artifact\":\"vault\",\"native_version\":2,\"migration_schema\":3,\"container_version\":2,\"structure_versions\":[2,3],\"migration_schemas\":[2,3],\"probe_structure_version\":true,\"raw_container_export\":true,\"verified_container_owner\":true}}"
        );
        return Ok(());
    }
    let probe = args.starts_with(&["migrate".into(), "vault".into(), "probe".into()]);
    if !probe && !args.starts_with(&["migrate".into(), "vault".into(), "export".into()]) {
        return Err("unsupported historical migration command".into());
    }
    let output = option(&args, "--output")
        .map(PathBuf::from)
        .unwrap_or_default();
    if !probe && output.as_os_str().is_empty() {
        return Err("historical export requires --output".into());
    }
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
    if probe || args.iter().any(|arg| arg == "--preserve-records") {
        let password = crate::archive_reader::SecretString::try_from_slice(&vault_bytes)?;
        let lockbox = crate::archive_reader::Lockbox::open(
            &source.join("local-vault.lbox"),
            crate::archive_reader::LockboxOpen::Password(&password),
        )?;
        if lockbox.format_version() != 2 {
            return Err("exporter requires Vault container format 2".into());
        }
        let structure = lockbox.get_file(&crate::archive_reader::LockboxPath::new(
            "/vault/structure-version",
        )?)?;
        let structure: u32 = std::str::from_utf8(&structure)?.trim().parse()?;
        if !matches!(structure, 2 | 3) {
            return Err("unsupported Vault structure in container 2".into());
        }
        if probe {
            println!("{structure}");
            return Ok(());
        }
        if structure != 3 {
            return Err("raw container export requires Vault structure 3".into());
        }
        let mut owner_found = false;
        for (name, _) in lockbox.list_variables()? {
            let raw = name.as_str().trim_start_matches('/');
            if raw != "LOCKBOX_VAULT_CONTAINER_SIGNING_KEY"
                && raw != "LOCKBOX_VAULT_SIGNING_KEY_64656661756C74"
                && !raw.starts_with("LOCKBOX_VAULT_SIGNING_KEY_64656661756C74_GEN_")
            {
                continue;
            }
            let value = lockbox
                .with_secret_variable(&name, crate::archive_reader::SecretString::try_clone)?
                .transpose()?
                .ok_or("missing Vault signer")?;
            let key = value.with_bytes(|bytes| -> Result<_, Box<dyn std::error::Error>> {
                Ok(
                    crate::archive_reader::OwnerSigningKeyPair::from_private_key_record(
                        crate::archive_reader::SecretVec::try_from_vec(
                            crate::vault_reader::decode_hex(std::str::from_utf8(bytes)?)?,
                        )?,
                    )?,
                )
            })??;
            let matches = lockbox.owner_signing_key_matches(&key)?;
            if raw == "LOCKBOX_VAULT_CONTAINER_SIGNING_KEY" && !matches {
                return Err("Vault signer does not match authenticated container owner".into());
            }
            owner_found |= matches;
        }
        if !owner_found {
            return Err("Vault lacks authenticated container owner private signer".into());
        }
        crate::export_archive::export_archive(
            &lockbox,
            &output,
            &artifact_bytes[..],
            random_id()?,
        )?;
        return Ok(());
    }
    let working = tempfile::tempdir()?;
    std::fs::copy(
        source.join("local-vault.lbox"),
        working.path().join("local-vault.lbox"),
    )?;
    let vault = crate::vault_reader::VaultDirectory::open_or_create(working.path(), &password)?;
    export_vault_v2(&vault, &output, &artifact_bytes[..], random_id()?)?;
    Ok(())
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

fn random_id() -> Result<[u8; 16], revault_migration_format_v0_0_4::MigrationError> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id)
        .map_err(|err| revault_migration_format_v0_0_4::MigrationError::Io(err.to_string()))?;
    Ok(id)
}
