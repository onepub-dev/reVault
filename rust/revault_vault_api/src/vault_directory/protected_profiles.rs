//! Independent key-pair identities. Never put these into the ordinary
//! private-key variables, owner cache or automatic credential enumeration.
use super::*;

const ROOT: &str = "/protected-profiles";
const MAGIC: &[u8; 4] = b"RPP1";

pub(super) fn path(name: &str) -> Result<LockboxPath> {
    LockboxPath::new(format!("{ROOT}/{}.lbox", validate_record_name(name)?))
}

/// The authenticator must enforce this policy on each assertion.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum FidoPolicy {
    /// User presence only.
    Touch,
    /// User verification and user presence.
    Pin,
}

/// Public, non-discoverable FIDO2 credential. The device retains the secret.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct FidoCredential {
    /// Base64 credential ID.
    pub id: String,
    /// Base64-encoded COSE verification key.
    pub public_key: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Header {
    salt: [u8; 32],
    policy: Option<FidoPolicy>,
    devices: Vec<FidoCredential>,
    recovery: bool,
    contact: Vec<u8>,
    signing: Vec<u8>,
}

/// Public metadata available before an independent unlock.
pub struct ProtectedProfileInfo {
    /// Public recipient key.
    pub contact: ContactPublicKey,
    /// Public signing key for fingerprint checks and publication.
    pub signing: Vec<u8>,
    /// Per-enrolment hmac-secret salt.
    pub salt: [u8; 32],
    /// Required hardware policy, absent for passphrases.
    pub policy: Option<FidoPolicy>,
    /// Primary credential followed by the optional spare.
    pub devices: Vec<FidoCredential>,
    /// Whether offline recovery is available.
    pub recovery: bool,
}

/// One passphrase or one or two independently enrolled FIDO2 credentials.
pub struct ProfileEnrollment {
    challenge: [u8; 32],
    passphrase: Option<SecretString>,
    policy: Option<FidoPolicy>,
    devices: Vec<(FidoCredential, SecretString)>,
    recovery: Option<SecretString>,
}

impl ProfileEnrollment {
    fn start(passphrase: Option<SecretString>, policy: Option<FidoPolicy>) -> Result<Self> {
        let mut challenge = [0; 32];
        getrandom::fill(&mut challenge).map_err(|e| Error::Io(e.to_string()))?;
        Ok(Self {
            challenge,
            passphrase,
            policy,
            devices: Vec::new(),
            recovery: None,
        })
    }

    /// Enrol a passphrase independent of the Vault.
    pub fn new(passphrase: SecretString) -> Result<Self> {
        Self::start(Some(passphrase), None)
    }

    /// Enrol hardware without a Profile passphrase.
    pub fn fido2(policy: FidoPolicy) -> Result<Self> {
        Self::start(None, Some(policy))
    }

    /// Stable salt for the hmac-secret extension, distinct from the fresh assertion challenge.
    pub fn challenge(&self) -> &[u8; 32] {
        &self.challenge
    }

    /// Supply the verified authenticator output for this salt.
    pub fn add_device(&mut self, device: FidoCredential, response: SecretString) -> Result<()> {
        if self.policy.is_none()
            || self.devices.len() >= 2
            || self
                .devices
                .iter()
                .any(|(d, r)| d.id == device.id || *r == response)
            || !response.with_bytes(|b| b.len() == 32)?
        {
            return Err(Error::InvalidInput(
                "expected a distinct FIDO2 credential and 32-byte secret".into(),
            ));
        }
        self.devices.push((device, response));
        Ok(())
    }

    /// Enrol an independent offline recovery passphrase.
    pub fn set_recovery(&mut self, recovery: SecretString) -> Result<()> {
        if self.passphrase.as_ref() == Some(&recovery) {
            return Err(Error::InvalidInput("recovery must be independent".into()));
        }
        self.recovery = Some(recovery);
        Ok(())
    }
}

fn credential(secret: &SecretString, policy: Option<FidoPolicy>) -> Result<SecretString> {
    if policy.is_some() && !secret.with_bytes(|b| b.len() == 32)? {
        return Err(Error::InvalidKey);
    }
    let mut bytes = SecretVec::new();
    bytes.try_extend_from_slice(match policy {
        None => b"RPP1-passphrase",
        Some(FidoPolicy::Touch) => b"RPP1-fido-touch",
        Some(FidoPolicy::Pin) => b"RPP1-fido-pin",
    })?;
    secret.append_to_secure_vec(&mut bytes)?;
    Ok(SecretString::from_secure_vec(bytes))
}

/// An explicitly unlocked operation. Drop to lock. No cache or raw key getters.
pub struct ProtectedProfile {
    name: String,
    vault_id: LockboxId,
    challenge: [u8; 32],
    contact: ContactKeyPair,
    signer: OwnerSigningKeyPair,
    expires: std::time::Instant,
    generations: Vec<(u16, SecretString, SecretString)>,
    wrapping_key: Option<SecretString>,
}

impl ProtectedProfile {
    const LIFETIME: std::time::Duration = std::time::Duration::from_secs(300);

    fn check_live(&self) -> Result<()> {
        if std::time::Instant::now() >= self.expires {
            return Err(Error::VaultUnavailable(
                "protected Profile unlock expired".into(),
            ));
        }
        Ok(())
    }

    /// Drop this unlock. Handles already returned have independent lifetimes.
    pub fn lock(self) {}

    /// Local recipient label for Vault metadata. Never embed it in an archive.
    pub fn recipient_label(&self) -> String {
        format!("profile:{}", self.name)
    }

    /// Create a signed Lockbox with this Profile as its sole recipient.
    pub fn create(&self, path: impl AsRef<Path>) -> Result<Lockbox> {
        self.check_live()?;
        Lockbox::create_file(
            path.as_ref(),
            LockboxProtection::ContactPublicKey {
                name: None,
                contact: self.contact.public_key(),
            },
            &self.signer,
        )
    }

    fn access(&self) -> Result<LockboxOpen<'static>> {
        self.check_live()?;
        Ok(LockboxOpen::ContactKeyPair(
            ContactKeyPair::from_private_key_record(self.contact.private_key_record()?)?,
        ))
    }

    // A rotation does not rewrite existing Lockboxes. Only retry a key
    // mismatch, and only with generations of this same unlocked Profile.
    fn with_generation<T>(
        &self,
        mut open: impl FnMut(LockboxOpen<'static>) -> Result<T>,
    ) -> Result<T> {
        match open(self.access()?) {
            Err(Error::InvalidKey) => {}
            other => return other,
        }
        for (_, key, _) in self.generations.iter().rev() {
            self.check_live()?;
            let mut bytes = SecretVec::new();
            key.append_to_secure_vec(&mut bytes)?;
            let pair = import_private_key(bytes)?;
            if pair.public_key().to_bytes() == self.contact.public_key().to_bytes() {
                continue;
            }
            match open(LockboxOpen::ContactKeyPair(pair)) {
                Err(Error::InvalidKey) => continue,
                other => return other,
            }
        }
        Err(Error::InvalidKey)
    }

    /// Open directly without reading or writing the Session Agent.
    pub fn open(&self, path: impl AsRef<Path>) -> Result<Lockbox<ReadOnly>> {
        self.with_generation(|access| Lockbox::open(path.as_ref(), access))
    }

    /// Open for signed updates using this Profile's owner identity.
    pub fn open_for_write(&self, path: impl AsRef<Path>) -> Result<Lockbox> {
        let mut lockbox = self.with_generation(|access| {
            Lockbox::open_for_write(path.as_ref(), access, &self.signer)
        })?;
        if !self.generations.is_empty() && !lockbox.owner_signing_key_matches(&self.signer)? {
            for (_, _, secret) in &self.generations {
                let mut bytes = SecretVec::new();
                secret.append_to_secure_vec(&mut bytes)?;
                decode_hex_secret_in_place(&mut bytes)?;
                let signer = OwnerSigningKeyPair::from_private_key_record(bytes)?;
                if lockbox.owner_signing_key_matches(&signer)? {
                    lockbox.set_owner_signing_key(signer);
                    break;
                }
            }
        }
        Ok(lockbox)
    }
}

fn corrupt() -> Error {
    Error::CorruptVaultRecord("invalid protected Profile".into())
}

// The complete public header is authenticated inside the encrypted Lockbox.
struct Record {
    info: ProtectedProfileInfo,
    header: Vec<u8>,
    encrypted: Vec<u8>,
}

fn encode_header(header: &Header) -> Result<Vec<u8>> {
    let json = serde_json::to_vec(header).map_err(|_| corrupt())?;
    if json.len() > 65536 {
        return Err(corrupt());
    }
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&json);
    Ok(bytes)
}

impl Record {
    fn parse(mut bytes: Vec<u8>) -> Result<Self> {
        if bytes.len() < 8 || &bytes[..4] != MAGIC {
            return Err(corrupt());
        }
        let len = u32::from_le_bytes(bytes[4..8].try_into().map_err(|_| corrupt())?) as usize;
        if len > 65536 || len >= bytes.len() - 8 {
            return Err(corrupt());
        }
        let encrypted = bytes.split_off(8 + len);
        let Header {
            salt,
            policy,
            devices,
            recovery,
            contact,
            signing,
        } = serde_json::from_slice(&bytes[8..]).map_err(|_| corrupt())?;
        if policy.is_some() == devices.is_empty() || devices.len() > 2 {
            return Err(corrupt());
        }
        let info = ProtectedProfileInfo {
            salt,
            policy,
            devices,
            recovery,
            contact: ContactPublicKey::from_bytes(&contact)?,
            signing,
        };
        Ok(Self {
            info,
            header: bytes,
            encrypted,
        })
    }
}

fn binding(name: &str, vault_id: LockboxId, header: &[u8]) -> String {
    format!(
        "{vault_id}/{name}/{}",
        crate::encode_hex(&Sha256::digest(header))
    )
}

impl VaultDirectory {
    /// Check for a protected identity without unlocking it.
    pub fn protected_profile_exists(&self, name: &str) -> Result<bool> {
        Ok(self.lockbox.borrow().stat(&path(name)?).is_some())
    }

    /// Names of independently protected key pairs.
    pub fn list_protected_profiles(&self) -> Result<Vec<String>> {
        self.list_record_names(ROOT, ".lbox")
    }

    fn protected_record(&self, name: &str) -> Result<Record> {
        Record::parse(self.get_record(&path(name)?)?)
    }

    /// Public contact and available unlock methods.
    pub fn protected_profile_info(&self, name: &str) -> Result<ProtectedProfileInfo> {
        Ok(self.protected_record(name)?.info)
    }

    /// Generate independent opening and signing keys. Never copy the default signer.
    pub fn create_protected_profile(&self, name: &str, factors: ProfileEnrollment) -> Result<()> {
        let destination = path(name)?;
        if self.profile_exists(name)?
            || name == Self::DEFAULT_KEY_NAME
            || self.lockbox.borrow().stat(&destination).is_some()
        {
            return Err(Error::AlreadyExists(format!("protected Profile {name}")));
        }
        let profile = ProtectedProfile {
            name: name.to_owned(),
            vault_id: self.lockbox.borrow().lockbox_id(),
            challenge: factors.challenge,
            contact: ContactKeyPair::generate()?,
            signer: OwnerSigningKeyPair::generate()?,
            generations: Vec::new(),
            wrapping_key: None,
            expires: std::time::Instant::now() + ProtectedProfile::LIFETIME,
        };
        self.seal_profile(&profile, factors, false)
    }

    /// Replace all unlock routes after independently unlocking the current record.
    pub fn replace_profile_factors(
        &self,
        profile: ProtectedProfile,
        factors: ProfileEnrollment,
    ) -> Result<()> {
        self.validate_handle(&profile)?;
        self.seal_profile(&profile, factors, true)
    }

    fn seal_profile(
        &self,
        profile: &ProtectedProfile,
        factors: ProfileEnrollment,
        replace: bool,
    ) -> Result<()> {
        for password in factors.passphrase.iter().chain(factors.recovery.iter()) {
            if !password.with_str(|s| s.trim().chars().count() >= 15)? {
                return Err(Error::InvalidInput("use at least 15 characters".into()));
            }
            let vault = self.lockbox.borrow();
            for slot in vault.list_key_slots() {
                if vault.password_opens_slot(slot.id, password)? {
                    return Err(Error::InvalidInput(
                        "use a passphrase independent of the Vault".into(),
                    ));
                }
            }
        }
        if factors.policy.is_some() && factors.devices.len() < 2 && factors.recovery.is_none() {
            return Err(Error::InvalidInput(
                "enrol a spare device or offline recovery".into(),
            ));
        }
        let mut bytes = encode_header(&Header {
            salt: factors.challenge,
            policy: factors.policy,
            devices: factors.devices.iter().map(|(d, _)| d.clone()).collect(),
            recovery: factors.recovery.is_some(),
            contact: profile.contact.public_key().to_bytes(),
            signing: profile.signer.public_key().to_bytes(),
        })?;
        let primary = factors
            .passphrase
            .as_ref()
            .or_else(|| factors.devices.first().map(|(_, r)| r))
            .ok_or_else(|| Error::InvalidInput("missing primary credential".into()))?;
        let first = credential(primary, factors.policy)?;
        let mut inner =
            Lockbox::create_in_memory(LockboxProtection::Password(&first), &profile.signer)?;
        if let Some((_, spare)) = factors.devices.get(1) {
            inner.add_password(&credential(spare, factors.policy)?)?;
            inner.commit()?;
        }
        if let Some(recovery) = factors.recovery {
            inner.add_password(&credential(&recovery, None)?)?;
            inner.commit()?;
        }
        inner.set_variable(
            &VariableName::new("BINDING")?,
            &binding(&profile.name, profile.vault_id, &bytes),
        )?;
        for (key, private) in [
            ("CONTACT", profile.contact.private_key_record()?),
            ("SIGNER", profile.signer.private_key_record()?),
        ] {
            inner.set_secret_variable(
                &VariableName::new(key)?,
                &SecretString::from_secure_vec(hex_encode_secret(private)?),
            )?;
        }
        for (index, opening, signing) in &profile.generations {
            inner.set_secret_variable(&VariableName::new(format!("OPEN_{index}"))?, opening)?;
            inner.set_secret_variable(&VariableName::new(format!("SIGN_{index}"))?, signing)?;
        }
        inner.commit()?;
        bytes.extend_from_slice(&inner.try_to_bytes()?);
        // Verify the persisted representation before replacing a usable identity.
        let verified = self.decode_profile(&profile.name, Record::parse(bytes.clone())?, &first)?;
        if verified.signer.fingerprint()? != profile.signer.fingerprint()? {
            return Err(corrupt());
        }
        let name = &profile.name;
        let destination = path(name)?;
        if replace || !self.private_key_exists(name)? {
            return self.put_record_with_replace(&destination, &bytes, replace);
        }
        // Remove every ordinary key copy in the same Vault commit as the
        // verified sealed record. Public history and email stay in place.
        let mut vault = self.lockbox.borrow_mut();
        vault.create_parent_dirs_for(&destination)?;
        vault.add_file(&destination, &bytes, false)?;
        for (index, _, _) in &profile.generations {
            vault.delete_variable(&private_key_generation_variable_name(name, *index)?)?;
            vault.delete_variable(&owner_signing_key_generation_variable_name(name, *index)?)?;
        }
        vault.delete_variable(&private_key_variable_name(name)?)?;
        vault.delete_variable(&owner_signing_key_variable_name(name)?)?;
        vault.commit()?;
        drop(vault);
        let _ = crate::forget_owner_signing_key(&self.path.to_string_lossy(), name);
        set_private_file_permissions(&self.path)
    }

    /// Select a Vault-protected key pair without putting its keys in the agent.
    pub fn select_key_pair(&self, name: &str) -> Result<ProtectedProfile> {
        let contact = self.load_private_key(name)?;
        let signer = self.load_owner_signing_key_existing(name)?;
        Ok(ProtectedProfile {
            name: name.to_owned(),
            vault_id: self.lockbox.borrow().lockbox_id(),
            challenge: [0; 32],
            contact,
            signer,
            generations: Vec::new(),
            wrapping_key: None,
            expires: std::time::Instant::now() + ProtectedProfile::LIFETIME,
        })
    }

    /// Independently protect the current key pair and retained generations.
    pub fn protect_key_pair(&self, name: &str, factors: ProfileEnrollment) -> Result<()> {
        let mut profile = self.select_key_pair(name)?;
        let history = self.ensure_profile_history(name)?;
        let vault = self.lockbox.borrow();
        if name == Self::DEFAULT_KEY_NAME || vault.owner_signing_key_matches(&profile.signer)? {
            return Err(Error::InvalidOperation(
                "the Vault signer must remain available. Create a separate Profile".into(),
            ));
        }
        for generation in history.generations {
            let index = generation.index;
            let signing = self.load_owner_signing_key_generation(name, index)?;
            if vault.owner_signing_key_matches(&signing)? {
                return Err(Error::InvalidOperation(
                    "a retained generation signs the Vault".into(),
                ));
            }
            let read = |var: VariableName| -> Result<SecretString> {
                Ok(vault
                    .with_secret_variable(&var, SecretString::try_clone)?
                    .ok_or_else(corrupt)??)
            };
            profile.generations.push((
                index,
                read(private_key_generation_variable_name(name, index)?)?,
                read(owner_signing_key_generation_variable_name(name, index)?)?,
            ));
        }
        drop(vault);
        self.seal_profile(&profile, factors, false)
    }

    fn validate_handle(&self, profile: &ProtectedProfile) -> Result<()> {
        profile.check_live()?;
        if profile.wrapping_key.is_none()
            || profile.vault_id != self.lockbox.borrow().lockbox_id()
            || profile.challenge != self.protected_record(&profile.name)?.info.salt
        {
            return Err(Error::InvalidKey);
        }
        Ok(())
    }

    /// Remove a local identity without placing its private keys under Vault-only protection.
    pub fn delete_unlocked_profile(&self, profile: ProtectedProfile) -> Result<()> {
        self.validate_handle(&profile)?;
        let name = &profile.name;
        let mut vault = self.lockbox.borrow_mut();
        for record in [
            path(name)?,
            profile_history_record_path(name)?,
            profile_email_record_path(name)?,
        ] {
            if vault.stat(&record).is_some() {
                vault.delete(&record)?;
            }
        }
        vault.commit()?;
        drop(vault);
        set_private_file_permissions(&self.path)
    }

    /// Return an independently unlocked identity to ordinary Vault protection.
    pub fn protect_with_vault(&self, profile: ProtectedProfile) -> Result<()> {
        self.validate_handle(&profile)?;
        let name = &profile.name;
        let opening =
            SecretString::from_secure_vec(export_private_key(&profile.contact, KeyFormat::RawHex)?);
        let signing =
            SecretString::from_secure_vec(hex_encode_secret(profile.signer.private_key_record()?)?);
        let mut vault = self.lockbox.borrow_mut();
        vault.set_secret_variable(&private_key_variable_name(name)?, &opening)?;
        vault.set_secret_variable(&owner_signing_key_variable_name(name)?, &signing)?;
        for (index, key, signer) in &profile.generations {
            vault.set_secret_variable(&private_key_generation_variable_name(name, *index)?, key)?;
            vault.set_secret_variable(
                &owner_signing_key_generation_variable_name(name, *index)?,
                signer,
            )?;
        }
        vault.delete(&path(name)?)?;
        vault.commit()?;
        drop(vault);
        let _ = crate::forget_owner_signing_key(&self.path.to_string_lossy(), name);
        set_private_file_permissions(&self.path)
    }

    /// Rename the identity and update the authenticated name without losing
    /// the existing primary, spare or recovery slots.
    pub fn rename_unlocked_profile(&self, profile: ProtectedProfile, to: &str) -> Result<()> {
        self.validate_handle(&profile)?;
        let record = self.protected_record(&profile.name)?;
        let password = profile.wrapping_key.as_ref().ok_or(Error::InvalidKey)?;
        let mut inner = Lockbox::open_bytes_for_write(
            record.encrypted,
            LockboxOpen::PasswordWithBudget {
                password,
                max_derivations: 3,
            },
            &profile.signer,
        )?;
        let mut bytes = record.header;
        inner.set_variable(
            &VariableName::new("BINDING")?,
            &binding(to, profile.vault_id, &bytes),
        )?;
        inner.commit()?;
        bytes.extend_from_slice(&inner.try_to_bytes()?);
        self.decode_profile(to, Record::parse(bytes.clone())?, password)?;
        self.rename_profile_records(&profile.name, to, Some(bytes))
    }

    /// Explicit unlock only. Never consult ordinary Profile or session caches.
    pub fn unlock_protected_profile(
        &self,
        name: &str,
        passphrase: &SecretString,
    ) -> Result<ProtectedProfile> {
        let record = self.protected_record(name)?;
        if record.info.policy.is_some() && !record.info.recovery {
            return Err(Error::InvalidKey);
        }
        self.decode_profile(name, record, &credential(passphrase, None)?)
    }

    /// Add an independent spare without needing the offline recovery secret.
    /// Verify both the current identity and the new route before committing.
    pub fn add_profile_spare(
        &self,
        name: &str,
        primary: &SecretString,
        spare: FidoCredential,
        response: &SecretString,
    ) -> Result<()> {
        let record = self.protected_record(name)?;
        let policy = record.info.policy.ok_or(Error::InvalidKey)?;
        if record.info.devices.len() != 1
            || record.info.devices[0].id == spare.id
            || primary == response
        {
            return Err(Error::InvalidInput(
                "expected an unused spare credential".into(),
            ));
        }
        let profile = self.unlock_fido_profile(name, primary)?;
        let first = credential(primary, Some(policy))?;
        let second = credential(response, Some(policy))?;
        let mut inner = Lockbox::open_bytes_for_write(
            record.encrypted,
            LockboxOpen::PasswordWithBudget {
                password: &first,
                max_derivations: 3,
            },
            &profile.signer,
        )?;
        inner.add_password(&second)?;
        inner.commit()?;
        let mut devices = record.info.devices;
        devices.push(spare);
        let mut bytes = encode_header(&Header {
            salt: profile.challenge,
            policy: Some(policy),
            devices,
            recovery: record.info.recovery,
            contact: profile.contact.public_key().to_bytes(),
            signing: profile.signer.public_key().to_bytes(),
        })?;
        inner.set_variable(
            &VariableName::new("BINDING")?,
            &binding(name, profile.vault_id, &bytes),
        )?;
        inner.commit()?;
        bytes.extend_from_slice(&inner.try_to_bytes()?);
        self.decode_profile(name, Record::parse(bytes.clone())?, &second)?;
        self.put_record_replace(&path(name)?, &bytes)
    }

    /// The caller verifies the fresh FIDO2 assertion before supplying its secret.
    pub fn unlock_fido_profile(
        &self,
        name: &str,
        response: &SecretString,
    ) -> Result<ProtectedProfile> {
        let record = self.protected_record(name)?;
        let policy = record.info.policy.ok_or(Error::InvalidKey)?;
        self.decode_profile(name, record, &credential(response, Some(policy))?)
    }

    fn decode_profile(
        &self,
        name: &str,
        record: Record,
        password: &SecretString,
    ) -> Result<ProtectedProfile> {
        let inner = Lockbox::open_bytes(
            record.encrypted,
            LockboxOpen::PasswordWithBudget {
                password,
                max_derivations: 3,
            },
        )?;
        let vault_id = self.lockbox.borrow().lockbox_id();
        if inner.get_variable(&VariableName::new("BINDING")?)?
            != Some(binding(name, vault_id, &record.header))
        {
            return Err(corrupt());
        }
        let read = |key: &str| -> Result<SecretVec> {
            let mut bytes = SecretVec::new();
            inner
                .with_secret_variable(&VariableName::new(key)?, |s| {
                    s.append_to_secure_vec(&mut bytes)
                })?
                .ok_or_else(corrupt)??;
            decode_hex_secret_in_place(&mut bytes)?;
            Ok(bytes)
        };
        let contact = ContactKeyPair::from_private_key_record(read("CONTACT")?)?;
        let signer = OwnerSigningKeyPair::from_private_key_record(read("SIGNER")?)?;
        if contact.public_key().to_bytes() != record.info.contact.to_bytes()
            || signer.public_key().to_bytes() != record.info.signing
            || !inner.owner_signing_key_matches(&signer)?
        {
            return Err(corrupt());
        }
        let mut generations = Vec::new();
        if let Some(history) = self.read_profile_history(name)? {
            for generation in history.generations {
                let index = generation.index;
                let get = |kind: &str| -> Result<SecretString> {
                    Ok(inner
                        .with_secret_variable(
                            &VariableName::new(format!("{kind}_{index}"))?,
                            SecretString::try_clone,
                        )?
                        .ok_or_else(corrupt)??)
                };
                generations.push((index, get("OPEN")?, get("SIGN")?));
            }
        }
        Ok(ProtectedProfile {
            generations,
            wrapping_key: Some(password.try_clone()?),
            name: name.to_owned(),
            vault_id,
            challenge: record.info.salt,
            contact,
            signer,
            expires: std::time::Instant::now() + ProtectedProfile::LIFETIME,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(value: &[u8]) -> SecretString {
        SecretString::try_from_slice(value).unwrap()
    }

    #[test]
    fn converting_rotated_identity_preserves_generations_and_factors() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let vault = VaultDirectory::create_file(
            root.path().join("vault.lbox"),
            &secret(b"ordinary vault password"),
        )?;
        let first = ContactKeyPair::generate()?;
        vault.store_private_key("runner", &first)?;
        let path = root.path().join("prior.lbox");
        let mut original = vault.select_key_pair("runner")?.create(&path)?;
        original.add_file(&LockboxPath::new("/probe")?, b"before rotation", false)?;
        original.commit()?;
        drop(original);
        vault.rotate_private_key("runner")?;
        let signer = vault.load_owner_signing_key("runner")?.fingerprint()?;
        let mut factors = ProfileEnrollment::fido2(FidoPolicy::Touch)?;
        let primary = secret(&[1; 32]);
        let spare = secret(&[2; 32]);
        for (id, response) in [("a", &primary), ("b", &spare)] {
            factors.add_device(
                FidoCredential {
                    id: id.into(),
                    public_key: "simulated".into(),
                },
                response.try_clone()?,
            )?;
        }
        vault.protect_key_pair("runner", factors)?;
        assert!(vault.load_private_key_generation("runner", 1).is_err());
        assert!(vault
            .load_owner_signing_key_generation("runner", 2)
            .is_err());
        let unlocked = vault.unlock_fido_profile("runner", &primary)?;
        let mut prior = unlocked.open_for_write(&path)?;
        prior.add_file(&LockboxPath::new("/next")?, b"after rotation", false)?;
        prior.commit()?;
        drop(prior);
        let reopened = unlocked.open(&path)?;
        assert_eq!(
            reopened.get_file(&LockboxPath::new("/probe")?)?,
            b"before rotation"
        );
        assert_eq!(
            reopened.get_file(&LockboxPath::new("/next")?)?,
            b"after rotation"
        );
        drop(reopened);
        vault.rename_unlocked_profile(unlocked, "admin")?;
        vault.protect_with_vault(vault.unlock_fido_profile("admin", &spare)?)?;
        assert_eq!(
            vault
                .load_private_key_generation("admin", 1)?
                .public_key()
                .to_bytes(),
            first.public_key().to_bytes()
        );
        assert_eq!(
            vault.load_owner_signing_key("admin")?.fingerprint()?,
            signer
        );
        Ok(())
    }

    #[test]
    fn touch_only_without_passphrase_requires_an_independent_spare() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let vault = VaultDirectory::create_file(
            root.path().join("vault.lbox"),
            &secret(b"ordinary vault password"),
        )?;
        let mut factors = ProfileEnrollment::fido2(FidoPolicy::Touch)?;
        let primary = secret(&[1; 32]);
        let spare = secret(&[2; 32]);
        for (id, response) in [("a", &primary), ("b", &spare)] {
            factors.add_device(
                FidoCredential {
                    id: id.into(),
                    public_key: "simulated".into(),
                },
                response.try_clone()?,
            )?;
        }
        vault.create_protected_profile("dev", factors)?;
        vault.unlock_fido_profile("dev", &primary)?.lock();
        vault.unlock_fido_profile("dev", &spare)?.lock();
        assert!(vault.unlock_protected_profile("dev", &primary).is_err());
        assert!(vault.delete_private_key("dev").is_err());
        vault.delete_unlocked_profile(vault.unlock_fido_profile("dev", &spare)?)?;
        assert!(!vault.profile_exists("dev")?);
        Ok(())
    }

    #[test]
    fn independent_devices_recovery_and_replacement() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let file = root.path().join("vault.lbox");
        let archive = root.path().join("release.lbox");
        let outer = secret(b"ordinary vault password");
        let password = secret(b"independent profile unlock");
        let recovery = secret(b"separate offline recovery material");
        let primary = secret(&[0xaa; 32]);
        let spare = secret(&[0xbb; 32]);
        let vault = VaultDirectory::create_file(&file, &outer)?;
        let device = |id: &str| FidoCredential {
            id: id.into(),
            public_key: "simulated".into(),
        };
        let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        factors.add_device(device("primary"), primary.try_clone()?)?;
        assert!(factors
            .add_device(device("primary"), primary.try_clone()?)
            .is_err());
        factors.set_recovery(recovery.try_clone()?)?;
        vault.create_protected_profile("prod", factors)?;
        assert!(!vault.list_private_keys()?.iter().any(|n| n == "prod"));
        vault.add_profile_spare("prod", &primary, device("spare"), &spare)?;
        assert!(vault.load_owner_signing_key("prod").is_err());
        assert!(vault.create_password_profile("prod").is_err());
        assert!(vault.rotate_private_key("prod").is_err());
        let info = vault.protected_profile_info("prod")?;
        assert!(info.recovery);
        assert_eq!(info.devices.len(), 2);
        let mut unlocked = vault.unlock_fido_profile("prod", &primary)?;
        let mut lb = unlocked.create(&archive)?;
        let path = LockboxPath::new("/proof")?;
        lb.add_file(&path, b"signed content", false)?;
        lb.commit()?;
        drop(lb);
        unlocked.expires = std::time::Instant::now();
        assert!(matches!(
            unlocked.open(&archive),
            Err(Error::VaultUnavailable(_))
        ));
        unlocked.lock();
        drop(vault);
        let copy = root.path().join("restored.lbox");
        fs::copy(&file, &copy).unwrap();
        let vault = VaultDirectory::open_file(&copy, &outer)?;
        assert!(vault.unlock_protected_profile("prod", &outer).is_err());
        assert!(vault.unlock_protected_profile("prod", &password).is_err());
        assert!(vault
            .unlock_fido_profile("prod", &secret(&[1; 32]))
            .is_err());
        assert!(vault
            .unlock_fido_profile("prod", &secret(&[0; 20]))
            .is_err());
        let old = vault.unlock_fido_profile("prod", &spare)?;
        assert_eq!(old.open(&archive)?.get_file(&path)?, b"signed content");
        let recovered = vault.unlock_protected_profile("prod", &recovery)?;
        let new = secret(b"replacement profile passphrase");
        vault.replace_profile_factors(recovered, ProfileEnrollment::new(new.try_clone()?)?)?;
        assert!(vault
            .replace_profile_factors(old, ProfileEnrollment::new(password.try_clone()?)?)
            .is_err());
        assert!(vault.unlock_protected_profile("prod", &recovery).is_err());
        let reopened = vault.unlock_protected_profile("prod", &new)?;
        assert_eq!(
            reopened.open_for_write(&archive)?.get_file(&path)?,
            b"signed content"
        );
        Ok(())
    }
}
