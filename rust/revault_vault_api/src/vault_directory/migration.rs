use super::*;

fn private_records_match(left: &SecretVec, right: &SecretVec) -> Result<bool> {
    let left =
        zeroize::Zeroizing::new(left.with_bytes(|bytes| <[u8; 32]>::from(Sha256::digest(bytes)))?);
    let right =
        zeroize::Zeroizing::new(right.with_bytes(|bytes| <[u8; 32]>::from(Sha256::digest(bytes)))?);
    Ok(*left == *right)
}

/// Opaque historical key material available only to migration helpers.
/// These bytes must never be parsed as current-format keys.
pub struct MigrationProfileRecord {
    /// Local profile name.
    pub name: String,
    /// Original generation index.
    pub index: u16,
    /// Original lifecycle status.
    pub status: ProfileGenerationStatus,
    /// Original contact fingerprint.
    pub contact_fingerprint: Vec<u8>,
    /// Historical binary private open-key record.
    pub private_open_key: SecretVec,
    /// Historical binary private signing-key record.
    pub owner_signing_key: SecretVec,
}

/// Private working copy of the encrypted historical credentials in a Vault.
pub struct MigrationVault {
    vault: VaultDirectory,
    _directory: tempfile::TempDir,
}

impl std::ops::Deref for MigrationVault {
    type Target = VaultDirectory;
    fn deref(&self) -> &Self::Target {
        &self.vault
    }
}

impl VaultDirectory {
    /// Open a verified staging copy, never the live source.
    #[doc(hidden)]
    pub fn open_staged_v3(root: &Path, password: &SecretString) -> Result<Self> {
        let path = root.join(VAULT_FILE_NAME);
        let guard = VaultFileLock::acquire(&path)?;
        let lockbox = open_vault_lockbox_for_write(&path, password)?;
        let vault = Self {
            root: root.to_path_buf(),
            path,
            lockbox: RefCell::new(lockbox),
            _guard: guard,
        };
        if vault.structure_version()? != 3 {
            return Err(Error::InvalidOperation(
                "Expected a staged structure 3 Vault".into(),
            ));
        }
        Ok(vault)
    }

    /// Finalise only after every legacy hardware grant has been converted.
    #[doc(hidden)]
    pub fn finish_device_migration(&self) -> Result<()> {
        if self.structure_version()? != 3 {
            return Err(Error::InvalidOperation("Expected Vault structure 3".into()));
        }
        self.verify_device_migration()?;
        self.initialize_device_structure()
    }

    /// Check every hardware slot against the directory and its verification class.
    #[doc(hidden)]
    pub fn verify_device_migration(&self) -> Result<()> {
        let directory = self.device_directory()?;
        for name in self.list_protected_profiles()? {
            let info = self.protected_unlock_info(&name)?;
            for (device, provider) in info.devices.iter().zip(&info.providers) {
                if provider.is_passkey() {
                    continue;
                }
                let owner = directory.owner(device).ok_or_else(|| {
                    Error::InvalidOperation(format!(
                        "Incomplete device migration for Profile {name}"
                    ))
                })?;
                let expected =
                    directory.credential(owner, info.policy.ok_or(Error::InvalidKey)?)?;
                if expected.is_none_or(|key| key.id != device.id) {
                    return Err(Error::InvalidKey);
                }
            }
        }
        Ok(())
    }

    /// Retains an opaque historical public Contact in migration-only escrow.
    #[doc(hidden)]
    pub fn store_opaque_migration_contact(
        &self,
        name: &str,
        public: &[u8],
        signing: Option<&[u8]>,
    ) -> Result<()> {
        self.put_record_replace(&contact_record_path(name)?, public)?;
        if let Some(signing) = signing {
            self.put_record_replace(&contact_signing_record_path(name)?, signing)?;
        }
        Ok(())
    }
    /// Stores the independently generated unlock secret for embedded key escrow.
    #[doc(hidden)]
    pub fn store_migration_vault_password(&self, password: &SecretString) -> Result<()> {
        self.put_secret_variable_record(
            &VariableName::new("LOCKBOX_VAULT_MIGRATION_ESCROW_PASSWORD")?,
            password,
        )
    }

    /// Returns a fingerprint of opaque historical Contact bytes without
    /// enabling their algorithm in the current crypto API.
    #[doc(hidden)]
    pub fn migration_contact_fingerprint(&self, name: &str) -> Result<Option<String>> {
        let path = contact_record_path(name)?;
        if self.lockbox.borrow().stat(&path).is_none() {
            return Ok(None);
        }
        let bytes = self.get_record(&path)?;
        Ok(Some(crate::key_format::format_fingerprint_crockford_96(
            &crate::key_format::fingerprint_bytes(&bytes),
        )))
    }
    /// Embeds the separately encrypted migration-key Vault so ordinary Vault
    /// backups retain the ability to migrate historical archives.
    #[doc(hidden)]
    fn retain_migration_vault(&self, escrow: &Path) -> Result<()> {
        let bytes =
            fs::read(escrow.join(VAULT_FILE_NAME)).map_err(|error| Error::Io(error.to_string()))?;
        self.put_record_replace(&LockboxPath::new("/vault/migration-keys.lbox")?, &bytes)
    }

    /// Opens the authenticated escrow embedded in this Vault or its backup.
    #[doc(hidden)]
    pub fn open_migration_vault(&self) -> Result<MigrationVault> {
        let password = self
            .lockbox
            .borrow()
            .with_secret_variable(
                &VariableName::new("LOCKBOX_VAULT_MIGRATION_ESCROW_PASSWORD")?,
                SecretString::try_clone,
            )?
            .transpose()?
            .ok_or_else(|| Error::NotFound("migration escrow unlock secret".into()))?;
        let directory = tempfile::tempdir().map_err(|e| Error::Io(e.to_string()))?;
        let root = directory.path().join("migration-keys");
        create_private_dir(&root)?;
        let path = root.join(VAULT_FILE_NAME);
        let bytes = self.get_record(&LockboxPath::new("/vault/migration-keys.lbox")?)?;
        fs::write(&path, bytes).map_err(|e| Error::Io(e.to_string()))?;
        set_private_file_permissions(&path)?;
        Ok(MigrationVault {
            vault: Self::open_or_create(root, &password)?,
            _directory: directory,
        })
    }
    /// Restores historical private records as opaque, encrypted migration data.
    #[doc(hidden)]
    pub fn restore_opaque_migration_profile(
        &self,
        history: &ProfileHistory,
        generations: Vec<(u16, SecretVec, SecretVec)>,
    ) -> Result<()> {
        for (index, contact, signing) in generations {
            let contact = SecretString::from_secure_vec(hex_encode_secret(contact)?);
            let signing = SecretString::from_secure_vec(hex_encode_secret(signing)?);
            self.put_secret_variable_record(
                &private_key_generation_variable_name(&history.name, index)?,
                &contact,
            )?;
            self.put_secret_variable_record(
                &owner_signing_key_generation_variable_name(&history.name, index)?,
                &signing,
            )?;
            if index == history.active_generation {
                self.put_secret_variable_record(
                    &private_key_variable_name(&history.name)?,
                    &contact,
                )?;
                self.put_secret_variable_record(
                    &owner_signing_key_variable_name(&history.name)?,
                    &signing,
                )?;
            }
        }
        self.write_profile_history(history)
    }
    /// Opens a freshly rekeyed migration output and installs its new container
    /// signer before any profile records are interpreted.
    #[doc(hidden)]
    pub fn open_rekeyed_for_migration(
        root: &Path,
        password: &SecretString,
        signer: &OwnerSigningKeyPair,
    ) -> Result<Self> {
        let path = root.join(VAULT_FILE_NAME);
        let guard = VaultFileLock::acquire(&path)?;
        let lockbox = Lockbox::open_with_signer(&path, LockboxOpen::Password(password), |_| {
            signer.try_clone()
        })?;
        let vault = Self {
            root: root.to_path_buf(),
            path,
            lockbox: RefCell::new(lockbox),
            _guard: guard,
        };
        if root
            .file_name()
            .is_some_and(|name| name == "migration-keys")
        {
            let old = vault
                .lockbox
                .borrow()
                .with_secret_variable(
                    &vault_container_signing_key_variable_name()?,
                    SecretString::try_clone,
                )?
                .transpose()?;
            if let Some(old) = old {
                vault.put_secret_variable_record(
                    &VariableName::new("LOCKBOX_VAULT_LEGACY_CONTAINER_SIGNING_KEY")?,
                    &old,
                )?;
            }
        }
        vault.store_vault_container_signing_key(signer)?;
        if vault.structure_version()? == 3 {
            vault.finish_device_migration()?;
        }
        vault.ensure_structure_version(false)?;
        Ok(vault)
    }

    /// Marks a fully imported and rekeyed Vault; partial output is never resumed
    /// merely because its container and structure versions look current.
    #[doc(hidden)]
    pub fn mark_migration_rekey_complete(&self, escrow: &Path) -> Result<()> {
        self.retain_migration_vault(escrow)?;
        self.verify_migration_profile_rotation()?;
        self.lockbox.borrow_mut().compact()?;
        self.put_record_replace(&LockboxPath::new("/vault/crypto-migration-complete")?, b"6")
    }

    /// Verifies local history preservation and fresh current-suite keys against
    /// authenticated opaque escrow before publishing a migration output.
    #[doc(hidden)]
    pub fn verify_migration_profile_rotation(&self) -> Result<()> {
        let historical = self.open_migration_vault()?;
        if self.list_private_keys()? != historical.list_private_keys()? {
            return Err(Error::CorruptVaultRecord(
                "migrated Profile names changed".into(),
            ));
        }
        for name in historical.list_private_keys()? {
            let mut expected = historical.read_profile_history(&name)?.ok_or_else(|| {
                Error::CorruptVaultRecord("missing historical Profile history".into())
            })?;
            let actual = self.read_profile_history(&name)?.ok_or_else(|| {
                Error::CorruptVaultRecord("missing migrated Profile history".into())
            })?;
            for generation in &mut expected.generations {
                let key = self.load_private_key_generation(&name, generation.index)?;
                let signing = self.load_owner_signing_key_generation(&name, generation.index)?;
                let old_key = historical.migration_private_record(
                    &private_key_generation_variable_name(&name, generation.index)?,
                )?;
                let old_signing = historical.migration_private_record(
                    &owner_signing_key_generation_variable_name(&name, generation.index)?,
                )?;
                let new_key = key.private_key_record()?;
                let new_signing = signing.private_key_record()?;
                if private_records_match(&old_key, &new_key)?
                    || private_records_match(&old_signing, &new_signing)?
                {
                    return Err(Error::CorruptVaultRecord(
                        "historical Profile key was reused".into(),
                    ));
                }
                generation.contact_fingerprint = contact_fingerprint(&key.public_key());
            }
            if expected != actual {
                return Err(Error::CorruptVaultRecord(
                    "migrated Profile history differs from escrow".into(),
                ));
            }
        }
        Ok(())
    }

    /// Checks the encrypted completion record for a current-suite migration.
    #[doc(hidden)]
    pub fn migration_rekey_complete(&self) -> Result<bool> {
        let path = LockboxPath::new("/vault/crypto-migration-complete")?;
        if self.lockbox.borrow().stat(&path).is_none() {
            return Ok(false);
        }
        Ok(self.get_record(&path)? == b"6")
    }

    /// Reads opaque profile records for a historical migration helper.
    /// No legacy cryptographic algorithm is enabled by this operation.
    #[doc(hidden)]
    pub fn migration_profile_records(&self) -> Result<Vec<MigrationProfileRecord>> {
        let mut records = Vec::new();
        for name in self.list_private_keys()? {
            let history = self.read_profile_history(&name)?.ok_or_else(|| {
                Error::CorruptVaultRecord(format!(
                    "migration profile {name} has no generation history"
                ))
            })?;
            for generation in history.generations {
                records.push(MigrationProfileRecord {
                    private_open_key: self.migration_private_record(
                        &private_key_generation_variable_name(&name, generation.index)?,
                    )?,
                    owner_signing_key: self.migration_private_record(
                        &owner_signing_key_generation_variable_name(&name, generation.index)?,
                    )?,
                    name: name.clone(),
                    index: generation.index,
                    status: generation.status,
                    contact_fingerprint: generation.contact_fingerprint,
                });
            }
        }
        Ok(records)
    }

    fn migration_private_record(&self, name: &VariableName) -> Result<SecretVec> {
        let value = self
            .lockbox
            .borrow()
            .with_secret_variable(name, SecretString::try_clone)?
            .transpose()?
            .ok_or_else(|| Error::NotFound(format!("migration key {name}")))?;
        let mut bytes = SecretVec::new();
        value.append_to_secure_vec(&mut bytes)?;
        decode_hex_secret_in_place(&mut bytes)?;
        Ok(bytes)
    }

    /// Replaces every local key generation with fresh current-suite material,
    /// retaining names, indices, statuses, timestamps, and email metadata.
    /// The caller must first retain the opaque old records in an encrypted
    /// migration-only vault. Foreign contacts are revoked rather than upgraded.
    #[doc(hidden)]
    pub fn rekey_profiles_for_migration(&self) -> Result<()> {
        let mut retained_key_names = std::collections::BTreeSet::new();
        for name in self.list_private_keys()? {
            retained_key_names.insert(private_key_variable_name(&name)?.to_string());
            retained_key_names.insert(owner_signing_key_variable_name(&name)?.to_string());
            let mut history = self.read_profile_history(&name)?.ok_or_else(|| {
                Error::CorruptVaultRecord(format!(
                    "migration profile {name} has no generation history"
                ))
            })?;
            let mut keys = Vec::new();
            for generation in &mut history.generations {
                retained_key_names.insert(
                    private_key_generation_variable_name(&name, generation.index)?.to_string(),
                );
                retained_key_names.insert(
                    owner_signing_key_generation_variable_name(&name, generation.index)?
                        .to_string(),
                );
                let contact = ContactKeyPair::generate()?;
                let signing = OwnerSigningKeyPair::generate()?;
                generation.contact_fingerprint = contact_fingerprint(&contact.public_key());
                keys.push((generation.index, contact, signing));
            }
            let email = self.profile_email(&name)?;
            self.restore_profile_generations(history, keys, email.as_deref(), true)?;
        }
        let obsolete: Vec<_> = self
            .lockbox
            .borrow()
            .list_variables()?
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| {
                let raw = name.as_str().trim_start_matches('/');
                (raw.starts_with("LOCKBOX_VAULT_PRIVATE_KEY_")
                    || raw.starts_with("LOCKBOX_VAULT_SIGNING_KEY_"))
                    && !retained_key_names.contains(&name.to_string())
            })
            .collect();
        for name in obsolete {
            self.delete_secret_variable_record_if_exists(&name)?;
        }
        // Delete raw records: old contact algorithms deliberately cannot be
        // decoded by the current API, including during migration.
        let mut paths = Vec::new();
        for root in [
            "/contacts",
            "/key_directories",
            "/exchanges",
            "/access_slots",
        ] {
            for entry in self.lockbox.borrow().list(recursive_list(root)?)? {
                let entry = entry?;
                if entry.kind == LockboxEntryKind::File {
                    paths.push(entry.path);
                }
            }
        }
        for path in paths {
            self.delete_record_if_exists(&LockboxPath::new(path)?)?;
        }
        Ok(())
    }
}
