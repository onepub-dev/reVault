//! Required Vault structure 4 device record. Existing Profile records remain authoritative.
//! Never infer physical identity from an enrolment label or authenticator model.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

fn directory_path() -> Result<LockboxPath> {
    LockboxPath::new("/vault/fido-devices-v1.json")
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    identity: FidoCredential,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    touch: Option<FidoCredential>,
}

/// Vault-wide device names. Links follow credentials across Profile renames.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceDirectory {
    devices: BTreeMap<String, Device>,
}

impl DeviceDirectory {
    pub(in crate::vault_directory) fn path() -> Result<LockboxPath> {
        directory_path()
    }
    pub(in crate::vault_directory) fn decode(bytes: &[u8]) -> Result<Self> {
        let dir: DeviceDirectory = serde_json::from_slice(bytes).map_err(|_| corrupt())?;
        let mut ids = BTreeSet::new();
        for (name, d) in &dir.devices {
            check_label(name, &[])?;
            for key in std::iter::once(&d.identity).chain(&d.touch) {
                if key.id.is_empty() || key.public_key.is_empty() || !ids.insert(&key.id) {
                    return Err(corrupt());
                }
            }
        }
        Ok(dir)
    }

    /// Registered device names and public identity credentials.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &FidoCredential)> {
        self.devices.iter().map(|(n, d)| (n.as_str(), &d.identity))
    }
    /// Look up a device by its current Vault name.
    pub fn identity(&self, name: &str) -> Result<&FidoCredential> {
        self.devices
            .get(name)
            .map(|d| &d.identity)
            .ok_or_else(|| Error::NotFound(format!("FIDO2 key {name}")))
    }
    /// Unlinked legacy credentials have no global name.
    pub fn owner(&self, c: &FidoCredential) -> Option<&str> {
        self.devices
            .iter()
            .find(|(_, d)| {
                std::iter::once(&d.identity)
                    .chain(&d.touch)
                    .any(|key| key.id == c.id && key.public_key == c.public_key)
            })
            .map(|(n, _)| n.as_str())
    }
    /// A separate presence-only credential keeps the PIN credential UV-required.
    pub fn credential(&self, name: &str, policy: FidoPolicy) -> Result<Option<&FidoCredential>> {
        let device = self.devices.get(name).ok_or_else(|| {
            Error::NotFound(format!(
                "FIDO2 key {name}. Register it with lbx vault fido2 add {name}"
            ))
        })?;
        Ok(match policy {
            FidoPolicy::Pin => Some(&device.identity),
            FidoPolicy::Touch => device.touch.as_ref(),
        })
    }
    fn available(&self, name: &str) -> Result<()> {
        check_label(name, &[])?;
        if self.devices.contains_key(name) {
            return Err(Error::AlreadyExists(format!("FIDO2 key {name}")));
        }
        Ok(())
    }
}
impl VaultDirectory {
    /// The encrypted Profile header holds the authoritative association.
    /// Old Vaults have no directory. Never match by label alone.
    pub fn device_directory(&self) -> Result<DeviceDirectory> {
        let p = directory_path()?;
        if self.lockbox.borrow().stat(&p).is_none() {
            return if self.structure_version()? == 3 {
                Ok(DeviceDirectory::default())
            } else {
                Err(corrupt())
            };
        }
        DeviceDirectory::decode(&self.get_record(&p)?)
    }
    /// A trusted host has verified the PIN credential and created this
    /// presence-only credential over the same open authenticator handle.
    pub fn register_touch_credential(&self, name: &str, key: FidoCredential) -> Result<()> {
        let mut dir = self.device_directory()?;
        if key.id.is_empty()
            || key.public_key.is_empty()
            || dir.devices.values().any(|d| {
                std::iter::once(&d.identity)
                    .chain(&d.touch)
                    .any(|c| c.id == key.id)
            })
        {
            return Err(Error::InvalidKey);
        }
        let d = dir.devices.get_mut(name).ok_or(Error::InvalidKey)?;
        if d.touch.is_some() {
            return Err(Error::AlreadyExists("touch credential".into()));
        }
        d.touch = Some(key);
        self.commit_devices(dir, vec![])
    }

    // Prepare every nested Lockbox first. A cancelled authorisation or a
    // rejected slot edit must never commit a prefix of a lost-key removal.
    fn commit_devices(
        &self,
        dir: DeviceDirectory,
        records: Vec<(LockboxPath, Vec<u8>)>,
    ) -> Result<()> {
        let bytes = serde_json::to_vec(&dir).map_err(|_| corrupt())?;
        let p = directory_path()?;
        let mut outer = self.lockbox.borrow_mut();
        outer.create_parent_dirs_for(&p)?;
        let replace = outer.stat(&p).is_some();
        outer.add_file(&p, &bytes, replace)?;
        for (p, data) in records {
            outer.add_file(&p, &data, true)?;
        }
        outer.commit()?;
        drop(outer);
        set_private_file_permissions(&self.path)
    }

    /// Save a newly verified identity. This does not add any unlock slot.
    pub fn register_device(&self, name: &str, identity: FidoCredential) -> Result<()> {
        let mut dir = self.device_directory()?;
        dir.available(name)?;
        if identity.id.is_empty()
            || identity.public_key.is_empty()
            || dir.devices.values().any(|d| {
                std::iter::once(&d.identity)
                    .chain(&d.touch)
                    .any(|c| c.id == identity.id)
            })
        {
            return Err(Error::InvalidInput(
                "invalid or duplicate FIDO2 key identity".into(),
            ));
        }
        for p in self.list_protected_profiles()? {
            if self
                .protected_unlock_info(&p)?
                .devices
                .iter()
                .any(|c| c.id == identity.id)
            {
                return Err(Error::InvalidInput(
                    "use a separate FIDO2 key identity".into(),
                ));
            }
        }
        dir.devices.insert(
            name.into(),
            Device {
                identity,
                touch: None,
            },
        );
        self.commit_devices(dir, vec![])
    }

    /// Change only the display name, preserving all enrolments.
    pub fn rename_device(&self, from: &str, to: &str) -> Result<()> {
        let mut dir = self.device_directory()?;
        dir.available(to)?;
        let device = dir
            .devices
            .remove(from)
            .ok_or_else(|| Error::NotFound(from.into()))?;
        dir.devices.insert(to.into(), device);
        self.commit_devices(dir, vec![])
    }

    /// Vault structure migration only. Verify the legacy slot and rewrap just that
    /// grant with a fresh assertion from the explicitly selected destination.
    #[doc(hidden)]
    pub fn migrate_device_slot(
        &self,
        profile: &str,
        label: &str,
        name: &str,
        old: &SecretString,
        new: &SecretString,
    ) -> Result<()> {
        let dir = self.device_directory()?;
        let info = self.protected_unlock_info(profile)?;
        let index = info
            .names
            .iter()
            .position(|n| n == label)
            .ok_or(Error::InvalidKey)?;
        if info.providers[index].is_browser()
            || dir.owner(&info.devices[index]).is_some()
            || info.devices.iter().any(|c| dir.owner(c) == Some(name))
        {
            return Err(Error::AlreadyExists(
                "FIDO2 key or slot already migrated".into(),
            ));
        }
        let key = dir
            .credential(name, info.policy.ok_or(Error::InvalidKey)?)?
            .ok_or(Error::InvalidKey)?;
        let bytes =
            self.edit_profile_key(profile, old, label, KeyEdit::Migrate(key.clone(), new))?;
        self.put_record_replace(&path(profile)?, &bytes)
    }

    /// Remove all linked slots using fresh independent approval per Profile.
    /// Count and check every link before writing any replacement.
    pub fn remove_device(
        &self,
        name: &str,
        approvals: &BTreeMap<String, SecretString>,
    ) -> Result<()> {
        let mut dir = self.device_directory()?;
        dir.identity(name)?;
        let mut edits = Vec::new();
        for p in self.list_protected_profiles()? {
            let info = self.protected_unlock_info(&p)?;
            for ((label, key), provider) in
                info.names.iter().zip(&info.devices).zip(&info.providers)
            {
                if provider.is_browser() {
                    continue;
                }
                if dir.owner(key) == Some(name) {
                    let proof = approvals.get(&p).ok_or(Error::InvalidKey)?;
                    let data = self.edit_profile_key(&p, proof, label, KeyEdit::Remove)?;
                    edits.push((path(&p)?, data));
                }
            }
        }
        if edits.len() != approvals.len() {
            return Err(Error::InvalidKey);
        }
        dir.devices.remove(name);
        self.commit_devices(dir, edits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: &str) -> FidoCredential {
        FidoCredential {
            id: id.into(),
            public_key: "simulated".into(),
        }
    }
    fn secret(n: u8) -> Result<SecretString> {
        Ok(SecretString::try_from_slice(&[b'A' + n; 32])?)
    }

    #[test]
    fn device_directory_migration_selects_exact_slot() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let path = root.path().join("vault.lbox");
        let outer = SecretString::try_from_slice(b"outer vault passphrase")?;
        let vault = VaultDirectory::create_file(&path, &outer)?;
        let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        factors.add_named_device("first", key("old-a"), secret(1)?)?;
        factors.add_named_device("second", key("old-b"), secret(2)?)?;
        vault.create_protected_profile("signing", factors)?;
        let original = vault.protected_profile_info("signing")?;
        vault.register_device("office", key("global"))?;
        // A valid proof for the wrong slot must not replace the requested key.
        assert!(vault
            .migrate_device_slot("signing", "second", "office", &secret(1)?, &secret(3)?)
            .is_err());
        vault.unlock_fido_profile("signing", &secret(2)?)?.lock();
        vault.migrate_device_slot("signing", "second", "office", &secret(2)?, &secret(3)?)?;
        assert!(vault
            .migrate_device_slot("signing", "first", "office", &secret(1)?, &secret(4)?)
            .is_err());
        drop(vault);
        let vault = VaultDirectory::open_file(&path, &outer)?;
        let updated = vault.protected_profile_info("signing")?;
        assert_eq!(updated.signing, original.signing);
        assert_eq!(updated.salt, original.salt);
        assert_eq!(updated.names, original.names);
        assert_eq!(updated.devices[0].id, "old-a");
        assert_eq!(updated.devices[1].id, "global");
        assert!(vault.unlock_fido_profile("signing", &secret(2)?).is_err());
        vault.unlock_fido_profile("signing", &secret(1)?)?.lock();
        vault.unlock_fido_profile("signing", &secret(3)?)?.lock();
        Ok(())
    }

    #[test]
    fn device_directory_migration_and_lost_key() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let file = root.path().join("vault.lbox");
        let outer = SecretString::try_from_slice(b"outer vault passphrase")?;
        let vault = VaultDirectory::create_file(&file, &outer)?;
        for (name, n) in [("alpha", 1), ("beta", 2)] {
            let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
            factors.add_device(key(name), secret(n)?)?;
            factors.set_recovery(secret(n + 10)?)?;
            vault.create_protected_password_profile(name, factors)?;
        }
        assert!(vault.device_directory()?.entries().next().is_none());
        let before = vault.get_record(&path("alpha")?)?;
        vault.register_device("primary", key("physical"))?;
        vault.register_device("spare", key("other"))?;
        assert!(vault.register_device("duplicate", key("physical")).is_err());
        assert!(vault
            .migrate_device_slot("alpha", "primary", "primary", &secret(8)?, &secret(5)?)
            .is_err());
        assert_eq!(before, vault.get_record(&path("alpha")?)?);
        vault.migrate_device_slot("alpha", "primary", "primary", &secret(1)?, &secret(5)?)?;
        assert!(vault.unlock_fido_profile("alpha", &secret(1)?).is_err());
        assert_eq!(vault.device_directory()?.owner(&key("beta")), None);
        assert!(vault.rename_device("primary", "spare").is_err());
        vault.rename_device("primary", "everyday")?;
        vault.migrate_device_slot("beta", "primary", "everyday", &secret(2)?, &secret(6)?)?;
        let mut approvals = BTreeMap::new();
        for (name, n) in [("alpha", 1), ("beta", 2)] {
            vault.add_profile_key(
                name,
                &secret(n + 4)?,
                "spare",
                key("other"),
                &secret(n + 2)?,
            )?;
            approvals.insert(name.to_owned(), secret(n + 2)?);
        }
        drop(vault);
        let vault = VaultDirectory::open_file(&file, &outer)?;
        assert_eq!(
            vault.device_directory()?.owner(&key("physical")),
            Some("everyday")
        );
        approvals.insert("beta".into(), secret(6)?);
        assert!(vault.remove_device("everyday", &approvals).is_err());
        vault.unlock_fido_profile("alpha", &secret(5)?)?.lock();
        approvals.insert("beta".into(), secret(4)?);
        vault.remove_device("everyday", &approvals)?;
        drop(vault);
        let vault = VaultDirectory::open_file(&file, &outer)?;
        assert!(vault.device_directory()?.identity("everyday").is_err());
        for (name, n) in [("alpha", 1), ("beta", 2)] {
            assert!(vault.unlock_fido_profile(name, &secret(n + 4)?).is_err());
            vault.unlock_fido_profile(name, &secret(n + 2)?)?.lock();
            vault
                .unlock_protected_profile(name, &secret(n + 10)?)?
                .lock();
        }
        // A pre-directory writer removes and reuses a label.
        vault.add_profile_key("alpha", &secret(3)?, "extra", key("extra"), &secret(8)?)?;
        vault.remove_profile_key("alpha", &secret(8)?, "spare")?;
        vault.add_profile_key(
            "alpha",
            &secret(8)?,
            "spare",
            key("replacement"),
            &secret(9)?,
        )?;
        let dir = vault.device_directory()?;
        assert!(vault
            .protected_unlock_info("alpha")?
            .devices
            .iter()
            .all(|c| dir.owner(c).is_none()));
        assert_eq!(dir.owner(&key("replacement")), None);
        assert_eq!(dir.owner(&key("other")), Some("spare"));
        Ok(())
    }
}
