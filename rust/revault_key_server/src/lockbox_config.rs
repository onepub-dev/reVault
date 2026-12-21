//! Read configuration from an independently managed, signed Lockbox.
use super::{
    apply_config_value, parse_server_status, ServerConfig, ServerStatus, TopologyRoute,
    TopologyServer,
};
use revault_key_server::{install::VAULT_DIR, StorageKey};
use revault_lockbox_api::{Error, Lockbox, LockboxOpen, ReadOnly, VariableValueRef};
use revault_vault_api::ReadOnlyVaultDirectory;
use std::collections::BTreeMap;
use std::path::Path;
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) fn load(
    config: &mut ServerConfig,
    path: &str,
    profile: &str,
    owner: Option<&str>,
) -> Result<String> {
    if Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
    {
        return Err(format!("TOML configuration is no longer supported ({path}). Move the settings into a signed Lockbox and use --config /etc/revault/key-server.lbox").into());
    }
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
    let mut topology = Topology::default();
    let mut unknown = Vec::new();
    let mut has_key = false;
    archive.visit_variables(|name, value| {
        // The Lockbox API also visits its own metadata, including the description.
        if name.as_str().starts_with("/.revault/") {
            return Ok(());
        }
        let name = name.as_str().trim_start_matches('/');
        let invalid = || Error::InvalidInput(format!("invalid value for /{name}"));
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
        if (name == "PUBLIC_URL"
            || (name.starts_with("TOPOLOGY/SERVERS/") && name.ends_with("/URL")))
            && text
                .trim_end_matches('/')
                .ends_with("/v1/publish/v1/publish")
        {
            return Err(Error::InvalidInput(format!(
                "/{name} repeats /v1/publish. Include it only once"
            )));
        }
        if let Some(path) = name.strip_prefix("TOPOLOGY/") {
            if !topology.insert(path, text).ok_or_else(invalid)? {
                unknown.push(name.to_owned());
            }
        } else {
            let field = match name.rsplit_once('_') {
                Some((prefix @ ("REPLICATION_PEER_URL" | "PROMOTED_OWNER"), index))
                    if index.parse::<u32>().is_ok() =>
                {
                    prefix
                }
                _ => name,
            };
            if !apply_config_value(config, field, text).map_err(|_| invalid())? {
                unknown.push(name.to_owned());
            }
        }
        Ok(())
    })?;
    if !unknown.is_empty() {
        return Err(format!("Unknown key server variables: /{}. Correct or remove these entries before starting the service.", unknown.join(", /")).into());
    }
    topology.apply(config)?;
    if !has_key {
        return Err("missing secret DATABASE_KEY; restore the original Lockbox for existing encrypted state".into());
    }
    Ok(fingerprint)
}

#[derive(Default)]
struct Member {
    url: Option<String>,
    status: Option<ServerStatus>,
}

#[derive(Default)]
struct Route {
    primary: Option<u8>,
    failovers: BTreeMap<u8, u8>,
}

#[derive(Default)]
struct Topology {
    servers: BTreeMap<u8, Member>,
    routes: BTreeMap<u8, Route>,
}

// One spelling per ID prevents two paths silently overriding the same field.
fn decimal_id(value: &str) -> Option<u8> {
    let id = value.parse::<u8>().ok()?;
    (id < 36 && value == id.to_string()).then_some(id)
}

impl Topology {
    fn insert(&mut self, path: &str, value: String) -> Option<bool> {
        let parts = path.split('/').collect::<Vec<_>>();
        let index = |part: &str| decimal_id(part.strip_prefix('_')?);
        match parts.as_slice() {
            ["SERVERS", id, "URL"] => {
                if value.trim().is_empty() {
                    return None;
                }
                self.servers.entry(index(id)?).or_default().url = Some(value);
            }
            ["SERVERS", id, "STATUS"] => {
                self.servers.entry(index(id)?).or_default().status =
                    Some(parse_server_status(&value).ok()?);
            }
            ["ROUTES", owner, "PRIMARY"] => {
                self.routes.entry(index(owner)?).or_default().primary = Some(decimal_id(&value)?);
            }
            ["ROUTES", owner, "FAILOVER", rank] => {
                self.routes
                    .entry(index(owner)?)
                    .or_default()
                    .failovers
                    .insert(index(rank)?, decimal_id(&value)?);
            }
            _ => return Some(false),
        }
        Some(true)
    }

    fn apply(self, config: &mut ServerConfig) -> Result<()> {
        for (id, member) in self.servers {
            config.topology_servers.push(TopologyServer {
                id,
                url: member
                    .url
                    .ok_or_else(|| format!("missing /TOPOLOGY/SERVERS/_{id}/URL"))?,
                status: member.status.unwrap_or(ServerStatus::Active),
                last_seen_ms: None,
            });
        }
        for (owner_id, route) in self.routes {
            config.topology_routes.push(TopologyRoute {
                owner_id,
                primary_id: route
                    .primary
                    .ok_or_else(|| format!("missing /TOPOLOGY/ROUTES/_{owner_id}/PRIMARY"))?,
                failover_ids: route.failovers.into_values().collect(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use revault_lockbox_api::{LockboxProtection, OwnerSigningKeyPair, SecretString, VariableName};

    fn load_settings(entries: &[(&str, &str)]) -> Result<ServerConfig> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.lbox");
        let pass = SecretString::try_from_slice(b"disposable-test")?;
        let mut archive = Lockbox::create_file(
            &path,
            LockboxProtection::Password(&pass),
            &OwnerSigningKeyPair::generate()?,
        )?;
        archive.set_description("Key server configuration")?;
        archive.set_secret_variable(
            &VariableName::new("DATABASE_KEY")?,
            &SecretString::try_from_slice(&[b'a'; 64])?,
        )?;
        for (name, value) in entries {
            archive.set_variable(&VariableName::new(name)?, value)?;
        }
        archive.commit()?;
        drop(archive);
        let archive = Lockbox::open(&path, LockboxOpen::Password(&pass))?;
        let mut config = ServerConfig::default();
        read(&mut config, &archive, None)?;
        Ok(config)
    }

    #[test]
    fn signed_settings_ignore_lockbox_metadata() {
        let config = load_settings(&[
            ("/.revault/mirrors/example", "metadata"),
            ("RATE_LIMIT_PER_MINUTE", "137"),
        ])
        .unwrap();
        assert_eq!(config.rate_limit_per_minute, 137);
    }

    #[test]
    fn signed_settings_use_numeric_path_order_and_default_status() {
        let config = load_settings(&[
            ("/TOPOLOGY/SERVERS/_0/URL", "https://a.example/v1/publish"),
            ("/TOPOLOGY/SERVERS/_1/URL", "https://b.example/v1/publish"),
            ("/TOPOLOGY/SERVERS/_1/STATUS", "standby"),
            ("/TOPOLOGY/SERVERS/_2/URL", "https://c.example/v1/publish"),
            ("/TOPOLOGY/ROUTES/_0/PRIMARY", "0"),
            ("/TOPOLOGY/ROUTES/_0/FAILOVER/_10", "2"),
            ("/TOPOLOGY/ROUTES/_0/FAILOVER/_2", "1"),
            ("SMTP_TLS", "starttls"),
            ("VERIFICATION_TTL_SECONDS", "123"),
            ("VERIFICATION_EMAIL_TEMPLATE", "hello\n{verification_url}"),
        ])
        .unwrap();
        assert_eq!(config.topology_servers[0].status, ServerStatus::Active);
        assert_eq!(config.topology_servers[1].status, ServerStatus::Standby);
        assert_eq!(config.topology_routes[0].failover_ids, [1, 2]);
        assert_eq!(config.verification_ttl.as_secs(), 123);
        assert_eq!(
            config.verification_email_template,
            "hello\n{verification_url}"
        );
    }

    #[test]
    fn unknown_names_are_reported_together_without_values() {
        let error = load_settings(&[
            ("SMTP_HOTS", "private"),
            ("/.revault_backup/SMTP_HOST", "private"),
            ("/TOPOLOGY/SERVERS/_0/URl", "private"),
        ])
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("/SMTP_HOTS")
                && error.contains("/.revault_backup/SMTP_HOST")
                && error.contains("/TOPOLOGY/SERVERS/_0/URl"),
            "{error}"
        );
        assert!(!error.contains("private"));
    }

    #[test]
    fn incomplete_or_invalid_settings_identify_the_path() {
        for (key, value, expected) in [
            (
                "/TOPOLOGY/SERVERS/_0/STATUS",
                "standby",
                "/TOPOLOGY/SERVERS/_0/URL",
            ),
            (
                "/TOPOLOGY/ROUTES/_0/FAILOVER/_0",
                "1",
                "/TOPOLOGY/ROUTES/_0/PRIMARY",
            ),
            (
                "/TOPOLOGY/ROUTES/_36/PRIMARY",
                "0",
                "/TOPOLOGY/ROUTES/_36/PRIMARY",
            ),
            (
                "PUBLIC_URL",
                "https://a.example/v1/publish/v1/publish",
                "repeats",
            ),
            ("SMTP_PASSWORD", "private", "secret variable"),
        ] {
            let error = load_settings(&[(key, value)]).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains("private"));
        }
    }
}
