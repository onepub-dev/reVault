//! Read configuration from an independently managed, signed Lockbox.
use super::{apply_config_value, parse_topology_route, parse_topology_server, ServerConfig};
use revault_key_server::{install::VAULT_DIR, StorageKey};
use revault_lockbox_api::{Error, Lockbox, LockboxOpen, ReadOnly, VariableValueRef};
use revault_vault_api::ReadOnlyVaultDirectory;
use std::path::Path;
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) fn load(
    config: &mut ServerConfig,
    path: &str,
    profile: &str,
    owner: Option<&str>,
) -> Result<String> {
    let root = std::env::var_os("LOCKBOX_VAULT_DIR").unwrap_or_else(|| VAULT_DIR.into());
    let vault = ReadOnlyVaultDirectory::open_machine(root)?;
    let key = vault.load_private_key(profile)?;
    drop(vault);
    let archive = Lockbox::open(Path::new(path), LockboxOpen::ContactKeyPair(key))?;
    read(config, &archive, owner)
}

fn read(
    config: &mut ServerConfig,
    archive: &Lockbox<ReadOnly>,
    owner: Option<&str>,
) -> Result<String> {
    let fingerprint = archive
        .owner_inspection()?
        .fingerprint
        .ok_or("configuration requires a signed Lockbox")?;
    if owner.is_some_and(|pin| pin != fingerprint) {
        return Err("configuration signer differs from the trusted owner".into());
    }
    let mut has_key = false;
    archive.visit_variables(|name, value| {
        let name = name.as_str().trim_start_matches('/');
        let invalid =
            || Error::InvalidInput(format!("unknown or invalid key server variable {name}"));
        if name != name.to_ascii_uppercase() || name.contains('/') {
            return Err(invalid());
        }
        if matches!(
            name,
            "DATABASE_KEY" | "SMTP_PASSWORD" | "REPLICATION_TOKEN" | "TOPOLOGY_TOKEN"
        ) && matches!(value, VariableValueRef::Normal(_))
        {
            return Err(Error::InvalidInput(format!(
                "{name} must be a secret variable"
            )));
        }
        if name == "DATABASE_KEY" {
            let VariableValueRef::Secret(secret) = value else {
                return Err(invalid());
            };
            let key = secret.with_bytes(|bytes| {
                if bytes.len() != 64 {
                    return Err(invalid());
                }
                let mut key = Zeroizing::new([0u8; 32]);
                for (byte, pair) in key.iter_mut().zip(bytes.chunks_exact(2)) {
                    let hex = std::str::from_utf8(pair).map_err(|_| invalid())?;
                    if !pair.iter().all(u8::is_ascii_hexdigit) {
                        return Err(invalid());
                    }
                    *byte = u8::from_str_radix(hex, 16).map_err(|_| invalid())?;
                }
                Ok(key)
            })??;
            config.storage_key = StorageKey::new(&key);
            has_key = true;
            return Ok(());
        }
        let text = match value {
            VariableValueRef::Normal(s) => s.to_owned(),
            VariableValueRef::Secret(s) => s.with_str(str::to_owned)?,
        };
        let field = match name.rsplit_once('_') {
            Some((
                prefix @ ("TOPOLOGY_SERVER" | "ROUTE" | "REPLICATION_PEER_URL" | "PROMOTED_OWNER"),
                index,
            )) if index.parse::<u32>().is_ok() => prefix,
            _ => name,
        };
        match field {
            "TOPOLOGY_SERVER" => config
                .topology_servers
                .push(parse_topology_server(&text).map_err(|_| invalid())?),
            "ROUTE" => config
                .topology_routes
                .push(parse_topology_route(&text).map_err(|_| invalid())?),
            _ => apply_config_value(config, &field.to_ascii_lowercase(), text)
                .map_err(|_| invalid())?,
        }
        Ok(())
    })?;
    if !has_key {
        return Err("missing secret DATABASE_KEY; restore the original Lockbox for existing encrypted state".into());
    }
    Ok(fingerprint)
}
