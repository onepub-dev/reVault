//! Independent key-pair and password Profiles. Never put these into the ordinary
//! private-key variables, owner cache or automatic credential enumeration.
use super::*;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod pin;

mod directory;
pub use directory::DeviceDirectory;

const ROOT: &str = "/protected-profiles";
const MAGIC: &[u8; 4] = b"RPP1";
// Older software must not silently ignore passkey metadata when editing a
// record: it could otherwise drop the provider information and strand that
// unlock route. Security-key-only records retain the original RPP1 representation.
const PASSKEY_MAGIC: &[u8; 4] = b"RPP2";
const BROWSER_RP_ID: &str = "revault.localhost";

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

/// Public FIDO2 credential. The selected provider retains the secret.
/// Browser passkeys may be discoverable and synchronised between devices.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct FidoCredential {
    /// Base64 credential ID.
    pub id: String,
    /// Base64-encoded COSE verification key.
    pub public_key: String,
}

/// How to request and verify a particular enrolled FIDO2 credential.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FidoProvider {
    /// External CTAP2 security key for the fixed reVault RP.
    #[default]
    #[serde(rename = "security-key")]
    SecurityKey,
    /// Verified Windows platform credential for the fixed reVault RP.
    WindowsPlatform,
    /// Browser WebAuthn PRF with user verification. A passkey may be synced;
    /// its presence does not prove possession of an independent physical key.
    Browser {
        /// The relying party identity used during registration and assertions.
        rp_id: String,
    },
}

impl FidoProvider {
    /// Browser provider restricted to the product-specific loopback RP.
    pub fn browser() -> Self {
        Self::Browser {
            rp_id: BROWSER_RP_ID.into(),
        }
    }

    /// Whether this enrolment uses browser WebAuthn.
    pub fn is_browser(&self) -> bool {
        matches!(self, Self::Browser { .. })
    }

    /// Passkeys cannot establish independent physical key coverage.
    pub fn is_passkey(&self) -> bool {
        !matches!(self, Self::SecurityKey)
    }

    fn validate(&self, policy: Option<FidoPolicy>) -> Result<()> {
        match self {
            Self::SecurityKey => Ok(()),
            Self::WindowsPlatform if policy == Some(FidoPolicy::Pin) => Ok(()),
            Self::Browser { rp_id }
                if rp_id == BROWSER_RP_ID && policy == Some(FidoPolicy::Pin) =>
            {
                Ok(())
            }
            _ => Err(Error::InvalidInput(
                "Passkeys require verified FIDO2 and their registered relying party".into(),
            )),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Header {
    #[serde(default)]
    names: Vec<String>,
    #[serde(default)]
    slots: Vec<u64>,
    salt: [u8; 32],
    policy: Option<FidoPolicy>,
    devices: Vec<FidoCredential>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    providers: Option<Vec<FidoProvider>>,
    recovery: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    desktop_pin: bool,
    contact: Vec<u8>,
    signing: Vec<u8>,
}

/// Public metadata available before an independent unlock.
pub struct ProtectedProfileInfo<C = ContactPublicKey> {
    /// Public recipient key.
    pub contact: C,
    /// Public signing key for fingerprint checks and publication.
    pub signing: Vec<u8>,
    /// Stable hmac-secret / WebAuthn PRF salt.
    pub salt: [u8; 32],
    /// Required FIDO2 verification policy, absent for passphrases.
    pub policy: Option<FidoPolicy>,
    /// Local key names in the same order as the credentials.
    pub names: Vec<String>,
    slots: Vec<u64>,
    /// Alternative credentials sharing the same verification policy.
    pub devices: Vec<FidoCredential>,
    /// Provider and relying-party metadata in the same order as the labels,
    /// credentials and slots. RPP1 enrolments default to SecurityKey.
    pub providers: Vec<FidoProvider>,
    /// Whether offline recovery is available.
    pub recovery: bool,
    /// A desktop PIN and local keyring secret protect this Profile.
    pub desktop_pin: bool,
}

const BUDGET: u32 = revault_lockbox_api::DEFAULT_PASSWORD_SLOT_BUDGET;

impl<C> ProtectedProfileInfo<C> {
    /// Check the proposed name and work budget before touching a new key.
    pub fn check_new_key(&self, label: &str) -> Result<()> {
        if self.policy.is_none() {
            return Err(Error::InvalidOperation(
                "keys require a FIDO2 Profile".into(),
            ));
        }
        check_label(label, &self.names)?;
        if self.devices.len() + usize::from(self.recovery) >= BUDGET as usize {
            return Err(Error::InvalidOperation(
                "Profile credential budget exhausted".into(),
            ));
        }
        Ok(())
    }
}

fn check_label(name: &str, names: &[String]) -> Result<()> {
    validate_record_name(name)?;
    if name.len() > 64 || names.iter().any(|n| n == name) {
        return Err(Error::InvalidInput(
            "use a unique key name of at most 64 characters".into(),
        ));
    }
    Ok(())
}

/// One passphrase or independently enrolled FIDO2 credentials.
pub struct ProfileEnrollment {
    names: Vec<String>,
    challenge: [u8; 32],
    desktop_pin: bool,
    passphrase: Option<SecretString>,
    policy: Option<FidoPolicy>,
    devices: Vec<(FidoCredential, SecretString, FidoProvider)>,
    recovery: Option<SecretString>,
}

impl ProfileEnrollment {
    fn start(passphrase: Option<SecretString>, policy: Option<FidoPolicy>) -> Result<Self> {
        let mut challenge = [0; 32];
        getrandom::fill(&mut challenge).map_err(|e| Error::Io(e.to_string()))?;
        Ok(Self {
            challenge,
            desktop_pin: false,
            passphrase,
            policy,
            devices: Vec::new(),
            names: Vec::new(),
            recovery: None,
        })
    }

    /// Enrol a passphrase independent of the Vault.
    pub fn new(passphrase: SecretString) -> Result<Self> {
        Self::start(Some(passphrase), None)
    }

    /// Enrol FIDO2 authentication without a Profile passphrase.
    pub fn fido2(policy: FidoPolicy) -> Result<Self> {
        Self::start(None, Some(policy))
    }

    /// Stable hmac-secret / PRF salt, distinct from a fresh assertion challenge.
    pub fn challenge(&self) -> &[u8; 32] {
        &self.challenge
    }

    /// Supply the verified authenticator output for this salt.
    pub fn add_device(&mut self, device: FidoCredential, response: SecretString) -> Result<()> {
        let label = match self.devices.len() {
            0 => "primary".into(),
            n => format!("key{}", n + 1),
        };
        self.add_named_device(&label, device, response)
    }
    /// Register an independently named key.
    pub fn add_named_device(
        &mut self,
        label: &str,
        device: FidoCredential,
        response: SecretString,
    ) -> Result<()> {
        self.add_named_device_with_provider(label, device, response, FidoProvider::SecurityKey)
    }

    /// Register a named credential with its locally verified provider metadata.
    /// The caller must verify the assertion and obtain the 32-byte PRF output.
    pub fn add_named_device_with_provider(
        &mut self,
        label: &str,
        device: FidoCredential,
        response: SecretString,
        provider: FidoProvider,
    ) -> Result<()> {
        check_label(label, &self.names)?;
        provider.validate(self.policy)?;
        if self.policy.is_none()
            || self.devices.len() + usize::from(self.recovery.is_some()) >= BUDGET as usize
            || self
                .devices
                .iter()
                .any(|(d, r, _)| d.id == device.id || *r == response)
            || !response.with_bytes(|b| b.len() == 32)?
        {
            return Err(Error::InvalidInput(
                "expected a distinct FIDO2 credential and 32-byte secret".into(),
            ));
        }
        self.names.push(label.to_owned());
        self.devices.push((device, response, provider));
        Ok(())
    }

    /// Enrol an independent offline recovery passphrase.
    pub fn set_recovery(&mut self, recovery: SecretString) -> Result<()> {
        if self.devices.len() >= BUDGET as usize || self.passphrase.as_ref() == Some(&recovery) {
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
    material: ProfileMaterial,
    signer: OwnerSigningKeyPair,
    expires: std::time::Instant,
    generations: Vec<(u16, SecretString, SecretString)>,
    wrapping_key: Option<SecretString>,
    revision: [u8; 32],
}

enum ProfileMaterial {
    KeyPair(ContactKeyPair),
    Password(SecretString),
}

impl ProtectedProfile {
    fn public_contact(&self) -> Vec<u8> {
        match &self.material {
            ProfileMaterial::KeyPair(pair) => pair.public_key().to_bytes(),
            ProfileMaterial::Password(_) => Vec::new(),
        }
    }

    /// Retrieve the generated password only from a live, independently unlocked Profile.
    pub fn password(&self) -> Result<Option<SecretString>> {
        self.check_live()?;
        match &self.material {
            ProfileMaterial::Password(secret) => Ok(Some(secret.try_clone()?)),
            ProfileMaterial::KeyPair(_) => Ok(None),
        }
    }

    /// Whether this unlocked Profile holds a generated password.
    pub fn is_password(&self) -> Result<bool> {
        self.check_live()?;
        Ok(matches!(&self.material, ProfileMaterial::Password(_)))
    }

    fn key_pair(&self) -> Result<&ContactKeyPair> {
        match &self.material {
            ProfileMaterial::KeyPair(pair) => Ok(pair),
            ProfileMaterial::Password(_) => Err(Error::InvalidOperation(
                "Password Profiles have no public key.".into(),
            )),
        }
    }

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
                contact: self.key_pair()?.public_key(),
            },
            &self.signer,
        )
    }

    /// Create a signed password Lockbox without returning the Profile password.
    pub fn create_password_lockbox(
        &self,
        path: impl AsRef<Path>,
        signer: &OwnerSigningKeyPair,
    ) -> Result<Lockbox> {
        self.check_live()?;
        let ProfileMaterial::Password(password) = &self.material else {
            return Err(Error::InvalidOperation(
                "this operation requires a password Profile".into(),
            ));
        };
        Lockbox::create_file(path.as_ref(), LockboxProtection::Password(password), signer)
    }

    fn access(&self) -> Result<LockboxOpen<'_>> {
        self.check_live()?;
        match &self.material {
            ProfileMaterial::Password(password) => Ok(LockboxOpen::Password(password)),
            ProfileMaterial::KeyPair(pair) => Ok(LockboxOpen::ContactKeyPair(
                ContactKeyPair::from_private_key_record(pair.private_key_record()?)?,
            )),
        }
    }

    // A rotation does not rewrite existing Lockboxes. Only retry a key
    // mismatch, and only with generations of this same unlocked Profile.
    fn with_generation<T>(&self, mut open: impl FnMut(LockboxOpen<'_>) -> Result<T>) -> Result<T> {
        match open(self.access()?) {
            Err(Error::InvalidKey) => {}
            other => return other,
        }
        for (_, key, _) in self.generations.iter().rev() {
            self.check_live()?;
            let mut bytes = SecretVec::new();
            key.append_to_secure_vec(&mut bytes)?;
            let pair = import_private_key(bytes)?;
            if pair.public_key().to_bytes() == self.public_contact() {
                continue;
            }
            match open(LockboxOpen::ContactKeyPair(pair)) {
                Err(Error::InvalidKey) => continue,
                other => return other,
            }
        }
        Err(Error::InvalidKey)
    }

    /// Open a shared reader for a binding that erases the Rust access type.
    /// The returned handle enforces read-only access at runtime.
    #[cfg(feature = "bindings")]
    pub fn open_profile_reader(
        &self,
        path: &Path,
        options: revault_lockbox_api::LockboxOptions,
    ) -> Result<Lockbox> {
        self.with_generation(|access| {
            Lockbox::open_file_handle_with_access(path, access, None, options, false)
        })
    }

    /// Open directly without reading or writing the Session Agent.
    pub fn open(&self, path: impl AsRef<Path>) -> Result<Lockbox<ReadOnly>> {
        self.with_generation(|access| Lockbox::open(path.as_ref(), access))
    }

    /// Attach the matching active or retained owner key to a migration destination.
    /// The caller supplies the owner fingerprint from the authenticated artifact.
    pub fn sign_migration_destination(&self, destination: &mut Lockbox, owner: &str) -> Result<()> {
        self.check_live()?;
        self.key_pair()?;
        if self.signer.fingerprint()? == owner {
            destination.set_owner_signing_key(self.signer.try_clone()?);
            return Ok(());
        }
        for (_, _, secret) in &self.generations {
            let mut bytes = SecretVec::new();
            secret.append_to_secure_vec(&mut bytes)?;
            decode_hex_secret_in_place(&mut bytes)?;
            let signer = OwnerSigningKeyPair::from_private_key_record(bytes)?;
            if signer.fingerprint()? == owner {
                destination.set_owner_signing_key(signer);
                return Ok(());
            }
        }
        Err(Error::InvalidOperation(
            "the established owner's signing key is required".into(),
        ))
    }

    /// Open for signed updates using this Profile's owner identity.
    pub fn open_for_write(&self, path: impl AsRef<Path>) -> Result<Lockbox> {
        self.key_pair()?;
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

    /// Open a password Lockbox for updates without returning the Profile password.
    /// Supply its owner signing key, or [`revault_lockbox_api::Signing::None`]
    /// for an unsigned Lockbox.
    pub fn open_password_for_write(
        &self,
        path: impl AsRef<Path>,
        signing: revault_lockbox_api::Signing<'_>,
    ) -> Result<Lockbox> {
        self.check_live()?;
        let ProfileMaterial::Password(password) = &self.material else {
            return Err(Error::InvalidOperation(
                "this operation requires a password Profile".into(),
            ));
        };
        Lockbox::open_for_write(path.as_ref(), LockboxOpen::Password(password), signing)
    }
}

fn corrupt() -> Error {
    Error::CorruptVaultRecord("invalid protected Profile".into())
}

// The complete public header is authenticated inside the encrypted Lockbox.
struct Record {
    info: ProtectedProfileInfo<Option<ContactPublicKey>>,
    header: Vec<u8>,
    encrypted: Vec<u8>,
}

// Omit the new field and retain the original magic for security-key-only records.
fn stored_providers(providers: Vec<FidoProvider>) -> Option<Vec<FidoProvider>> {
    providers
        .iter()
        .any(FidoProvider::is_passkey)
        .then_some(providers)
}

fn encode_header(header: &Header) -> Result<Vec<u8>> {
    let json = serde_json::to_vec(header).map_err(|_| corrupt())?;
    if json.len() > 65536 {
        return Err(corrupt());
    }
    let magic = if header.providers.is_some() {
        PASSKEY_MAGIC
    } else {
        MAGIC
    };
    let mut bytes = magic.to_vec();
    bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&json);
    Ok(bytes)
}

impl Record {
    fn parse(mut bytes: Vec<u8>) -> Result<Self> {
        if bytes.len() < 8 || (&bytes[..4] != MAGIC && &bytes[..4] != PASSKEY_MAGIC) {
            return Err(corrupt());
        }
        let passkey_record = &bytes[..4] == PASSKEY_MAGIC;
        let len = u32::from_le_bytes(bytes[4..8].try_into().map_err(|_| corrupt())?) as usize;
        if len > 65536 || len >= bytes.len() - 8 {
            return Err(corrupt());
        }
        let encrypted = bytes.split_off(8 + len);
        let Header {
            mut names,
            slots,
            salt,
            policy,
            devices,
            providers,
            recovery,
            desktop_pin,
            contact,
            signing,
        } = serde_json::from_slice(&bytes[8..]).map_err(|_| corrupt())?;
        if (desktop_pin && (policy.is_some() || !recovery))
            || policy.is_some() == devices.is_empty()
            || devices.len() + usize::from(recovery) > BUDGET as usize
        {
            return Err(corrupt());
        }
        let providers = match (passkey_record, providers) {
            (false, None) => vec![FidoProvider::SecurityKey; devices.len()],
            (true, Some(providers))
                if providers.len() == devices.len()
                    && providers.iter().any(FidoProvider::is_passkey) =>
            {
                providers
            }
            _ => return Err(corrupt()),
        };
        for provider in &providers {
            provider.validate(policy).map_err(|_| corrupt())?;
        }
        if passkey_record && !recovery && providers.iter().all(FidoProvider::is_passkey) {
            return Err(corrupt());
        }
        if !passkey_record && names.is_empty() && slots.is_empty() && devices.len() <= 2 {
            names = ["primary", "spare"]
                .into_iter()
                .take(devices.len())
                .map(String::from)
                .collect();
        } else if slots.len() != devices.len() || names.len() != devices.len() {
            return Err(corrupt());
        }
        for (i, name) in names.iter().enumerate() {
            check_label(name, &names[..i]).map_err(|_| corrupt())?;
            if devices[..i].iter().any(|d| d.id == devices[i].id)
                || slots.get(i).is_some_and(|id| slots[..i].contains(id))
            {
                return Err(corrupt());
            }
        }
        let info = ProtectedProfileInfo {
            names,
            slots,
            salt,
            policy,
            devices,
            providers,
            recovery,
            desktop_pin,
            // An empty contact denotes a password-only payload. The header
            // is bound to the encrypted record and checked again on unlock.
            contact: if contact.is_empty() {
                None
            } else {
                Some(ContactPublicKey::from_bytes(&contact)?)
            },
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

fn signer_path(id: LockboxId) -> Result<LockboxPath> {
    LockboxPath::new(format!("/owner_hints/{id}.fingerprint"))
}

impl ReadOnlyVaultDirectory {
    /// Read enrolment labels without unlocking the Profile or contacting a device.
    pub fn profile_device_labels(&self, name: &str) -> Result<Vec<String>> {
        let path = path(name)?;
        let vault = self.lockbox.borrow();
        if vault.stat(&path).is_none() {
            return Ok(Vec::new());
        }
        Ok(Record::parse(vault.get_file(&path)?)?.info.names)
    }

    /// Select a unique local recipient matching a previously verified signer.
    /// This hint never substitutes for checking the signature on writable open.
    pub fn known_owner_recipient(&self, id: LockboxId, names: &[String]) -> Result<Option<String>> {
        let vault = self.lockbox.borrow();
        let hint = signer_path(id)?;
        if vault.stat(&hint).is_none() {
            return Ok(None);
        }
        let expected = vault.get_file(&hint)?;
        let mut owner = None;
        for name in names {
            let record = path(name)?;
            let fingerprint = if vault.stat(&record).is_some() {
                let info = Record::parse(vault.get_file(&record)?)?.info;
                if info.contact.is_none() {
                    continue;
                }
                OwnerSigningPublicKey::from_bytes(&info.signing)?.fingerprint()?
            } else {
                match self.load_owner_signing_key(name) {
                    Ok(key) => key.fingerprint()?,
                    Err(Error::NotFound(_)) => continue,
                    Err(e) => return Err(e),
                }
            };
            if fingerprint.as_bytes() == expected {
                if owner.is_some() {
                    return Ok(None);
                }
                owner = Some(name.clone());
            }
        }
        Ok(owner)
    }
}

enum KeyEdit<'a> {
    Migrate(FidoCredential, &'a SecretString),
    Add(FidoCredential, &'a SecretString, FidoProvider),
    Remove,
    Rename(&'a str),
}

impl VaultDirectory {
    /// Return the verified signer recorded for this identity.
    /// This is a display hint, never proof about the file currently at a path.
    pub fn remembered_owner_fingerprint(&self, id: LockboxId) -> Result<Option<String>> {
        let path = signer_path(id)?;
        if self.lockbox.borrow().stat(&path).is_none() {
            return Ok(None);
        }
        String::from_utf8(self.get_record(&path)?)
            .map(Some)
            .map_err(|_| Error::CorruptVaultRecord("invalid owner fingerprint".into()))
    }

    /// Existing signing fingerprints and local Profile names, including retired
    /// generations. Never initialise missing keys, history or unlock a Profile.
    pub fn profile_signing_fingerprints(&self) -> Result<Vec<(String, String)>> {
        let mut entries = Vec::new();
        for name in self.list_private_keys()? {
            match self.load_owner_signing_key_existing(&name) {
                Ok(key) => entries.push((key.fingerprint()?, name.clone())),
                Err(Error::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
            if let Some(history) = self.read_profile_history(&name)? {
                for generation in history.generations {
                    if generation.index == history.active_generation {
                        continue;
                    }
                    match self.load_owner_signing_key_generation(&name, generation.index) {
                        Ok(key) => entries.push((key.fingerprint()?, name.clone())),
                        Err(Error::NotFound(_)) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        for name in self.list_protected_profiles()? {
            let info = self.protected_unlock_info(&name)?;
            if info.contact.is_some() {
                let key = OwnerSigningPublicKey::from_bytes(&info.signing)?;
                entries.push((key.fingerprint()?, name));
            }
        }
        Ok(entries)
    }

    /// Remember only the public fingerprint from an authenticated, opened Lockbox.
    pub fn remember_verified_owner<State>(&self, lb: &Lockbox<State>) -> Result<()> {
        if let Some(fingerprint) = lb.owner_inspection()?.fingerprint {
            let path = signer_path(lb.lockbox_id())?;
            if self.lockbox.borrow().stat(&path).is_none() {
                self.put_record(&path, fingerprint.as_bytes())?;
            }
        }
        Ok(())
    }

    /// Check for a protected identity without unlocking it.
    pub fn protected_profile_exists(&self, name: &str) -> Result<bool> {
        Ok(self.lockbox.borrow().stat(&path(name)?).is_some())
    }

    /// Names of independently protected Profiles.
    pub fn list_protected_profiles(&self) -> Result<Vec<String>> {
        self.list_record_names(ROOT, ".lbox")
    }

    fn protected_record(&self, name: &str) -> Result<Record> {
        Record::parse(self.get_record(&path(name)?)?)
    }

    /// Public contact and available unlock methods.
    pub fn protected_profile_info(&self, name: &str) -> Result<ProtectedProfileInfo> {
        let info = self.protected_unlock_info(name)?;
        Ok(ProtectedProfileInfo {
            contact: info.contact.ok_or_else(|| {
                Error::InvalidOperation("Password Profiles have no public key.".into())
            })?,
            signing: info.signing,
            names: info.names,
            slots: info.slots,
            devices: info.devices,
            providers: info.providers,
            salt: info.salt,
            policy: info.policy,
            recovery: info.recovery,
            desktop_pin: info.desktop_pin,
        })
    }

    /// Unlock metadata for both kinds. A password Profile has no public contact.
    pub fn protected_unlock_info(
        &self,
        name: &str,
    ) -> Result<ProtectedProfileInfo<Option<ContactPublicKey>>> {
        Ok(self.protected_record(name)?.info)
    }

    /// Generate a password directly inside independent protection.
    pub fn create_protected_password_profile(
        &self,
        name: &str,
        factors: ProfileEnrollment,
    ) -> Result<()> {
        if self.profile_exists(name)? {
            return Err(Error::AlreadyExists(format!("vault profile {name}")));
        }
        self.seal_password(name, Self::generate_profile_password()?, factors)
    }

    /// Seal an existing Vault-only password without changing its bytes.
    pub fn protect_password_profile(&self, name: &str, factors: ProfileEnrollment) -> Result<()> {
        self.seal_password(name, self.load_profile_password(name)?, factors)
    }

    fn seal_password(
        &self,
        name: &str,
        password: SecretString,
        factors: ProfileEnrollment,
    ) -> Result<()> {
        let profile = ProtectedProfile {
            name: name.into(),
            vault_id: self.lockbox.borrow().lockbox_id(),
            material: ProfileMaterial::Password(password),
            // This signer authenticates only the internal encrypted record.
            signer: OwnerSigningKeyPair::generate()?,
            generations: Vec::new(),
            wrapping_key: None,
            revision: [0; 32],
            expires: std::time::Instant::now() + ProtectedProfile::LIFETIME,
        };
        self.seal_profile(&profile, factors, false)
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
            material: ProfileMaterial::KeyPair(ContactKeyPair::generate()?),
            signer: OwnerSigningKeyPair::generate()?,
            generations: Vec::new(),
            wrapping_key: None,
            revision: [0; 32],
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
                "enrol a second device or set up offline recovery".into(),
            ));
        }
        if factors.policy.is_some()
            && factors.recovery.is_none()
            && factors
                .devices
                .iter()
                .all(|(_, _, provider)| provider.is_passkey())
        {
            return Err(Error::InvalidInput(
                "Passkey-only enrolment requires offline recovery; synced passkeys may not be independent".into(),
            ));
        }
        let primary = factors
            .passphrase
            .as_ref()
            .or_else(|| factors.devices.first().map(|(_, r, _)| r))
            .ok_or_else(|| Error::InvalidInput("missing primary credential".into()))?;
        let first = if factors.desktop_pin {
            primary.try_clone()?
        } else {
            credential(primary, factors.policy)?
        };
        let mut inner =
            Lockbox::create_in_memory(LockboxProtection::Password(&first), &profile.signer)?;
        let mut slots = Vec::new();
        if factors.policy.is_some() {
            slots.push(inner.list_key_slots().first().ok_or_else(corrupt)?.id);
        }
        for (_, response, _) in factors.devices.iter().skip(1) {
            slots.push(inner.add_password(&credential(response, factors.policy)?)?);
            inner.commit()?;
        }
        if let Some(recovery) = &factors.recovery {
            inner.add_password(&credential(recovery, None)?)?;
            inner.commit()?;
        }
        let mut bytes = encode_header(&Header {
            salt: factors.challenge,
            policy: factors.policy,
            devices: factors.devices.iter().map(|(d, _, _)| d.clone()).collect(),
            providers: stored_providers(
                factors
                    .devices
                    .iter()
                    .map(|(_, _, provider)| provider.clone())
                    .collect(),
            ),
            names: factors.names,
            slots,
            recovery: factors.recovery.is_some(),
            desktop_pin: factors.desktop_pin,
            contact: profile.public_contact(),
            signing: profile.signer.public_key().to_bytes(),
        })?;
        inner.set_variable(
            &VariableName::new("BINDING")?,
            &binding(&profile.name, profile.vault_id, &bytes),
        )?;
        inner.set_secret_variable(
            &VariableName::new("SIGNER")?,
            &SecretString::from_secure_vec(hex_encode_secret(
                profile.signer.private_key_record()?,
            )?),
        )?;
        match &profile.material {
            ProfileMaterial::KeyPair(pair) => inner.set_secret_variable(
                &VariableName::new("CONTACT")?,
                &SecretString::from_secure_vec(hex_encode_secret(pair.private_key_record()?)?),
            )?,
            ProfileMaterial::Password(password) => {
                inner.set_secret_variable(&VariableName::new("PASSWORD")?, password)?
            }
        };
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
        if let ProfileMaterial::Password(original) = &profile.material {
            if verified.password()?.as_ref() != Some(original) {
                return Err(corrupt());
            }
            if !replace && self.password_profile_exists(name)? {
                let mut vault = self.lockbox.borrow_mut();
                // Auto Open may have copied this exact password under one or
                // more Lockbox IDs. Remove those shortcuts in the same commit.
                for (variable, _) in vault.list_variables()? {
                    if variable
                        .as_str()
                        .trim_start_matches('/')
                        .starts_with(REMEMBERED_PASSWORD_PREFIX)
                        && vault
                            .with_secret_variable(&variable, |saved| saved == original)?
                            .unwrap_or(false)
                    {
                        vault.delete_variable(&variable)?;
                    }
                }
                vault.create_parent_dirs_for(&destination)?;
                vault.add_file(&destination, &bytes, false)?;
                vault.delete_variable(&password_profiles::variable(name)?)?;
                vault.commit()?;
                drop(vault);
                return set_private_file_permissions(&self.path);
            }
        }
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
            material: ProfileMaterial::KeyPair(contact),
            signer,
            generations: Vec::new(),
            wrapping_key: None,
            revision: [0; 32],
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
            || profile.revision.as_slice()
                != Sha256::digest(&self.protected_record(&profile.name)?.header).as_slice()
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
        if let ProfileMaterial::Password(password) = &profile.material {
            let mut vault = self.lockbox.borrow_mut();
            vault.set_secret_variable(&password_profiles::variable(name)?, password)?;
            vault.delete(&path(name)?)?;
            vault.commit()?;
            drop(vault);
            return set_private_file_permissions(&self.path);
        }
        let opening = SecretString::from_secure_vec(export_private_key(
            profile.key_pair()?,
            KeyFormat::RawHex,
        )?);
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
    /// all enrolled keys and the optional recovery slot.
    pub fn rename_unlocked_profile(&self, profile: ProtectedProfile, to: &str) -> Result<()> {
        self.validate_handle(&profile)?;
        let record = self.protected_record(&profile.name)?;
        let password = profile.wrapping_key.as_ref().ok_or(Error::InvalidKey)?;
        let mut inner = Lockbox::open_bytes_for_write(
            record.encrypted,
            LockboxOpen::PasswordWithBudget {
                password,
                max_derivations: BUDGET,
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

    /// Add a credential without requiring the other devices or recovery secret.
    pub fn add_profile_key(
        &self,
        name: &str,
        current: &SecretString,
        label: &str,
        key: FidoCredential,
        response: &SecretString,
    ) -> Result<()> {
        self.add_profile_key_with_provider(
            name,
            current,
            label,
            key,
            response,
            FidoProvider::SecurityKey,
        )
    }

    /// Add a locally verified credential while preserving its provider and RP.
    pub fn add_profile_key_with_provider(
        &self,
        name: &str,
        current: &SecretString,
        label: &str,
        key: FidoCredential,
        response: &SecretString,
        provider: FidoProvider,
    ) -> Result<()> {
        let bytes =
            self.edit_profile_key(name, current, label, KeyEdit::Add(key, response, provider))?;
        self.put_record_replace(&path(name)?, &bytes)
    }

    /// Remove the named encrypted slot using a different enrolled key.
    pub fn remove_profile_key(
        &self,
        name: &str,
        current: &SecretString,
        label: &str,
    ) -> Result<()> {
        let bytes = self.edit_profile_key(name, current, label, KeyEdit::Remove)?;
        self.put_record_replace(&path(name)?, &bytes)
    }

    /// Rename an existing credential label without changing its encrypted slot,
    /// provider, recovery route or underlying FIDO2 credential.
    pub fn rename_profile_key(
        &self,
        name: &str,
        current: &SecretString,
        old: &str,
        new: &str,
    ) -> Result<()> {
        let bytes = self.edit_profile_key(name, current, old, KeyEdit::Rename(new))?;
        self.put_record_replace(&path(name)?, &bytes)
    }

    fn edit_profile_key(
        &self,
        name: &str,
        current: &SecretString,
        label: &str,
        edit: KeyEdit<'_>,
    ) -> Result<Vec<u8>> {
        let record = self.protected_record(name)?;
        let mut info = record.info;
        let policy = info.policy.ok_or(Error::InvalidKey)?;
        let profile = self.unlock_fido_profile(name, current)?;
        let first = credential(current, Some(policy))?;
        let mut inner = Lockbox::open_bytes_for_write(
            record.encrypted,
            LockboxOpen::PasswordWithBudget {
                password: &first,
                max_derivations: BUDGET,
            },
            &profile.signer,
        )?;
        let slots = inner.list_key_slots();
        if slots.len() != info.devices.len() + usize::from(info.recovery) {
            return Err(corrupt());
        }
        if info.slots.is_empty() {
            // Original records added the spare last, sometimes after recovery.
            info.slots.push(slots.first().ok_or_else(corrupt)?.id);
            if info.devices.len() == 2 {
                info.slots.push(slots.last().ok_or_else(corrupt)?.id);
            }
        }
        if !info
            .slots
            .iter()
            .all(|id| slots.iter().any(|s| s.id == *id))
        {
            return Err(corrupt());
        }
        let verify = match edit {
            KeyEdit::Migrate(key, response) => {
                let index = info
                    .names
                    .iter()
                    .position(|n| n == label)
                    .ok_or(Error::InvalidKey)?;
                if info.providers[index].is_passkey()
                    || !inner.password_opens_slot(info.slots[index], &first)?
                    || info.devices.iter().any(|c| c.id == key.id)
                {
                    return Err(Error::InvalidKey);
                }
                let second = credential(response, Some(policy))?;
                for slot in &slots {
                    if inner.password_opens_slot(slot.id, &second)? {
                        return Err(Error::AlreadyExists("FIDO2 unlock secret".into()));
                    }
                }
                info.slots[index] = inner.replace_password(&first, &second)?;
                info.devices[index] = key;
                second
            }
            KeyEdit::Add(key, response, provider) => {
                info.check_new_key(label)?;
                provider.validate(Some(policy))?;
                if info.devices.iter().any(|d| d.id == key.id) {
                    return Err(Error::AlreadyExists("FIDO2 credential".into()));
                }
                let second = credential(response, Some(policy))?;
                for id in &info.slots {
                    if inner.password_opens_slot(*id, &second)? {
                        return Err(Error::AlreadyExists("FIDO2 unlock secret".into()));
                    }
                }
                info.slots.push(inner.add_password(&second)?);
                inner.commit()?;
                info.devices.push(key);
                info.providers.push(provider);
                info.names.push(label.into());
                second
            }
            KeyEdit::Remove => {
                let index = info
                    .names
                    .iter()
                    .position(|n| n == label)
                    .ok_or_else(|| Error::NotFound(format!("key {label}")))?;
                if slots.len() <= 2 || info.devices.len() <= 1 {
                    return Err(Error::InvalidOperation(
                        "keep two unlock routes. Add another key first".into(),
                    ));
                }
                if !info.recovery
                    && info
                        .providers
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i != index)
                        .all(|(_, provider)| provider.is_passkey())
                {
                    return Err(Error::InvalidOperation(
                    "Keep a security key or offline recovery; synced passkeys may not be independent".into(),
                ));
                }
                let id = info.slots.remove(index);
                if inner.password_opens_slot(id, &first)? {
                    return Err(Error::InvalidOperation(
                        "authorise removal with a different key".into(),
                    ));
                }
                inner.delete_key(id)?;
                info.names.remove(index);
                info.devices.remove(index);
                info.providers.remove(index);
                first
            }
            KeyEdit::Rename(new) => {
                check_label(new, &info.names)?;
                let index = info
                    .names
                    .iter()
                    .position(|name| name == label)
                    .ok_or_else(|| Error::NotFound(format!("key {label}")))?;
                info.names[index] = new.into();
                first
            }
        };
        let mut bytes = encode_header(&Header {
            salt: info.salt,
            policy: Some(policy),
            names: info.names,
            slots: info.slots,
            devices: info.devices,
            providers: stored_providers(info.providers),
            recovery: info.recovery,
            desktop_pin: false,
            contact: profile.public_contact(),
            signing: profile.signer.public_key().to_bytes(),
        })?;
        inner.set_variable(
            &VariableName::new("BINDING")?,
            &binding(name, profile.vault_id, &bytes),
        )?;
        inner.commit()?;
        bytes.extend_from_slice(&inner.try_to_bytes()?);
        self.decode_profile(name, Record::parse(bytes.clone())?, &verify)?;
        Ok(bytes)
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
                max_derivations: BUDGET,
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
        let material = match record.info.contact {
            Some(public) => {
                let pair = ContactKeyPair::from_private_key_record(read("CONTACT")?)?;
                if pair.public_key().to_bytes() != public.to_bytes() {
                    return Err(corrupt());
                }
                ProfileMaterial::KeyPair(pair)
            }
            None => ProfileMaterial::Password(
                inner
                    .with_secret_variable(&VariableName::new("PASSWORD")?, SecretString::try_clone)?
                    .ok_or_else(corrupt)??,
            ),
        };
        let signer = OwnerSigningKeyPair::from_private_key_record(read("SIGNER")?)?;
        if signer.public_key().to_bytes() != record.info.signing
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
            revision: Sha256::digest(&record.header).into(),
            name: name.to_owned(),
            vault_id,
            material,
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

    fn simulated_credential(id: &str) -> FidoCredential {
        FidoCredential {
            id: id.into(),
            public_key: "simulated public key; no real device".into(),
        }
    }

    #[test]
    fn provider_headers_preserve_legacy_and_reject_malformed_metadata() -> Result<()> {
        let encode = |header: &Header| -> Result<Vec<u8>> {
            let mut bytes = encode_header(header)?;
            bytes.push(0); // Parsing public metadata does not open the nested Lockbox.
            Ok(bytes)
        };
        let mut header = Header {
            names: vec!["physical".into(), "travel".into()],
            slots: vec![1, 2],
            salt: [9; 32],
            policy: Some(FidoPolicy::Pin),
            devices: vec![simulated_credential("a"), simulated_credential("b")],
            providers: None,
            recovery: false,
            desktop_pin: false,
            contact: Vec::new(),
            signing: Vec::new(),
        };
        let legacy = encode(&header)?;
        assert_eq!(&legacy[..4], MAGIC);
        assert!(!String::from_utf8_lossy(&legacy).contains("providers"));
        assert_eq!(
            Record::parse(legacy.clone())?.info.providers,
            vec![FidoProvider::SecurityKey; 2]
        );

        let mut missing = legacy;
        missing[..4].copy_from_slice(PASSKEY_MAGIC);
        assert!(Record::parse(missing).is_err());

        header.providers = Some(vec![
            FidoProvider::SecurityKey,
            FidoProvider::WindowsPlatform,
        ]);
        assert_eq!(
            Record::parse(encode(&header)?)?.info.providers,
            header.providers.clone().unwrap()
        );
        assert!(FidoProvider::WindowsPlatform
            .validate(Some(FidoPolicy::Touch))
            .is_err());
        header.providers = Some(vec![FidoProvider::SecurityKey, FidoProvider::browser()]);
        let valid = encode(&header)?;
        assert_eq!(&valid[..4], PASSKEY_MAGIC);
        assert_eq!(
            Record::parse(valid.clone())?.info.providers,
            header.providers.clone().unwrap()
        );
        // A downgraded magic cannot make old-provider defaults apply.
        let mut downgrade = valid;
        downgrade[..4].copy_from_slice(MAGIC);
        assert!(Record::parse(downgrade).is_err());

        for providers in [
            vec![],
            vec![FidoProvider::browser()],
            vec![FidoProvider::SecurityKey; 2],
            vec![
                FidoProvider::SecurityKey,
                FidoProvider::Browser {
                    rp_id: "localhost".into(),
                },
            ],
            vec![FidoProvider::WindowsPlatform, FidoProvider::browser()],
            vec![FidoProvider::browser(); 2], // browser-only must retain offline recovery
        ] {
            header.providers = Some(providers);
            assert!(Record::parse(encode(&header)?).is_err());
        }
        header.providers = Some(vec![FidoProvider::SecurityKey, FidoProvider::browser()]);
        header.policy = Some(FidoPolicy::Touch);
        assert!(Record::parse(encode(&header)?).is_err());
        header.policy = Some(FidoPolicy::Pin);
        header.names.clear();
        header.slots.clear();
        assert!(Record::parse(encode(&header)?).is_err());
        Ok(())
    }

    #[test]
    fn browser_only_profile_requires_verified_presence_and_offline_recovery() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let outer = secret(b"ordinary fixture Vault passphrase");
        let first = secret(&[1; 32]);
        let second = secret(&[2; 32]);
        let recovery = secret(b"separate fixture offline recovery");
        let vault = VaultDirectory::create_file(root.path().join("vault.lbox"), &outer)?;
        let mut touch = ProfileEnrollment::fido2(FidoPolicy::Touch)?;
        assert!(touch
            .add_named_device_with_provider(
                "browser",
                simulated_credential("a"),
                first.try_clone()?,
                FidoProvider::browser()
            )
            .is_err());

        let mut verified = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        assert!(verified
            .add_named_device_with_provider(
                "bad-rp",
                simulated_credential("a"),
                first.try_clone()?,
                FidoProvider::Browser {
                    rp_id: "other.localhost".into()
                }
            )
            .is_err());
        assert!(verified
            .add_named_device_with_provider(
                "short",
                simulated_credential("a"),
                secret(&[1; 31]),
                FidoProvider::browser()
            )
            .is_err());
        verified.add_named_device_with_provider(
            "primary",
            simulated_credential("a"),
            first.try_clone()?,
            FidoProvider::browser(),
        )?;
        assert!(verified
            .add_named_device("duplicate", simulated_credential("a"), second.try_clone()?)
            .is_err());
        assert!(verified
            .add_named_device("duplicate", simulated_credential("c"), first.try_clone()?)
            .is_err());
        verified.add_named_device_with_provider(
            "spare",
            simulated_credential("b"),
            second.try_clone()?,
            FidoProvider::browser(),
        )?;
        assert!(vault
            .create_protected_password_profile("no-recovery", verified)
            .is_err());
        assert!(!vault.profile_exists("no-recovery")?);

        let mut with_recovery = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        with_recovery.add_named_device_with_provider(
            "primary",
            simulated_credential("a"),
            first.try_clone()?,
            FidoProvider::browser(),
        )?;
        with_recovery.set_recovery(recovery.try_clone()?)?;
        vault.create_protected_password_profile("browser", with_recovery)?;
        assert!(vault.load_profile_password("browser").is_err());
        assert!(vault.unlock_fido_profile("browser", &second).is_err());
        assert!(vault.unlock_protected_profile("browser", &outer).is_err());
        let expected = vault
            .unlock_fido_profile("browser", &first)?
            .password()?
            .unwrap();
        assert!(
            vault
                .unlock_protected_profile("browser", &recovery)?
                .password()?
                .unwrap()
                == expected
        );

        let backup = root.path().join("browser.backup");
        vault.backup(&backup, false)?;
        drop(vault);
        let restored_root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(restored_root.path())?;
        let dest = restored_root.path().join("vault.lbox");
        let (mut reader, manifest) = read_vault_backup_manifest(&backup)?;
        let mut output = fs::File::create_new(&dest).map_err(|e| Error::Io(e.to_string()))?;
        copy_verified_vault_backup(&mut reader, &mut output, &manifest)?;
        drop(output);
        set_private_file_permissions(&dest)?;
        let restored = VaultDirectory::open_file(dest, &outer)?;
        let info = restored.protected_unlock_info("browser")?;
        assert_eq!(info.providers, [FidoProvider::browser()]);
        assert!(info.recovery);
        assert!(
            restored
                .unlock_fido_profile("browser", &first)?
                .password()?
                .unwrap()
                == expected
        );
        assert!(
            restored
                .unlock_protected_profile("browser", &recovery)?
                .password()?
                .unwrap()
                == expected
        );
        Ok(())
    }

    #[test]
    fn security_key_provider_has_one_wire_name() {
        assert_eq!(
            serde_json::to_string(&FidoProvider::SecurityKey).unwrap(),
            r#""security-key""#
        );
        assert!(serde_json::from_str::<FidoProvider>(r#""native""#).is_err());
    }

    #[test]
    fn mixed_provider_lifecycle_preserves_authenticated_slots_and_identity() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let path = root.path().join("vault.lbox");
        let vault =
            VaultDirectory::create_file(&path, &secret(b"ordinary fixture Vault passphrase"))?;
        let a = secret(&[1; 32]);
        let b = secret(&[2; 32]);
        let c = secret(&[3; 32]);
        let recovery = secret(b"separate fixture offline recovery");
        let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        factors.add_named_device("external", simulated_credential("a"), a.try_clone()?)?;
        factors.set_recovery(recovery.try_clone()?)?;
        vault.create_protected_profile("mixed", factors)?;
        let original_info = vault.protected_profile_info("mixed")?;
        assert_eq!(original_info.providers, [FidoProvider::SecurityKey]);
        assert_eq!(&vault.protected_record("mixed")?.header[..4], MAGIC);

        vault.add_profile_key_with_provider(
            "mixed",
            &a,
            "browser",
            simulated_credential("b"),
            &b,
            FidoProvider::browser(),
        )?;
        let info = vault.protected_profile_info("mixed")?;
        assert_eq!(
            info.providers,
            [FidoProvider::SecurityKey, FidoProvider::browser()]
        );
        assert_eq!(info.names, ["external", "browser"]);
        assert_eq!(info.salt, original_info.salt);
        assert_eq!(info.signing, original_info.signing);
        let record = vault.protected_record("mixed")?;
        assert_eq!(&record.header[..4], PASSKEY_MAGIC);
        let saved = [record.header.as_slice(), record.encrypted.as_slice()].concat();
        let mut altered: Header =
            serde_json::from_slice(&record.header[8..]).map_err(|_| corrupt())?;
        altered.providers.as_mut().unwrap().swap(0, 1);
        // An ordinary Vault writer can alter the outer public metadata but
        // cannot authenticate it inside the independently sealed Lockbox.
        let mut bytes = encode_header(&altered)?;
        bytes.extend_from_slice(&record.encrypted);
        vault.put_record_replace(&super::path("mixed")?, &bytes)?;
        assert!(vault.unlock_fido_profile("mixed", &a).is_err());
        assert!(vault.unlock_fido_profile("mixed", &b).is_err());
        assert!(vault.unlock_protected_profile("mixed", &recovery).is_err());
        vault.put_record_replace(&super::path("mixed")?, &saved)?;

        let slots_before_rename = vault.protected_profile_info("mixed")?.slots;
        let stale = vault.unlock_fido_profile("mixed", &a)?;
        assert!(vault
            .rename_profile_key("mixed", &b, "browser", "external")
            .is_err());
        assert!(vault
            .rename_profile_key("mixed", &c, "browser", "renamed")
            .is_err());
        vault.rename_profile_key("mixed", &b, "browser", "renamed")?;
        assert!(vault.protect_with_vault(stale).is_err());
        let info = vault.protected_profile_info("mixed")?;
        assert_eq!(
            info.providers,
            [FidoProvider::SecurityKey, FidoProvider::browser()]
        );
        assert_eq!(info.names, ["external", "renamed"]);
        assert_eq!(info.slots, slots_before_rename);
        assert_eq!(info.devices[1].id, "b");
        assert_eq!(info.salt, original_info.salt);

        let archive = root.path().join("signed.lbox");
        let payload = LockboxPath::new("/payload")?;
        let profile = vault.unlock_fido_profile("mixed", &b)?;
        let mut lockbox = profile.create(&archive)?;
        lockbox.add_file(&payload, b"mixed credential fixture", false)?;
        lockbox.commit()?;
        drop(lockbox);
        vault.rename_unlocked_profile(profile, "renamed-profile")?;
        drop(vault);

        let vault =
            VaultDirectory::open_file(&path, &secret(b"ordinary fixture Vault passphrase"))?;
        let info = vault.protected_profile_info("renamed-profile")?;
        assert_eq!(info.names, ["external", "renamed"]);
        assert_eq!(
            info.providers,
            [FidoProvider::SecurityKey, FidoProvider::browser()]
        );
        assert_eq!(info.signing, original_info.signing);
        assert_eq!(info.contact.to_bytes(), original_info.contact.to_bytes());
        for key in [&a, &b] {
            assert_eq!(
                vault
                    .unlock_fido_profile("renamed-profile", key)?
                    .open(&archive)?
                    .get_file(&payload)?,
                b"mixed credential fixture"
            );
        }
        assert_eq!(
            vault
                .unlock_protected_profile("renamed-profile", &recovery)?
                .open(&archive)?
                .get_file(&payload)?,
            b"mixed credential fixture"
        );
        let platform = secret(&[4; 32]);
        vault.add_profile_key_with_provider(
            "renamed-profile",
            &b,
            "local",
            simulated_credential("d"),
            &platform,
            FidoProvider::WindowsPlatform,
        )?;
        let info = vault.protected_profile_info("renamed-profile")?;
        assert_eq!(
            info.providers,
            [
                FidoProvider::SecurityKey,
                FidoProvider::browser(),
                FidoProvider::WindowsPlatform
            ]
        );
        for key in [&platform, &a, &b] {
            assert_eq!(
                vault
                    .unlock_fido_profile("renamed-profile", key)?
                    .open(&archive)?
                    .get_file(&payload)?,
                b"mixed credential fixture"
            );
        }
        vault.remove_profile_key("renamed-profile", &a, "local")?;
        assert!(vault
            .unlock_fido_profile("renamed-profile", &platform)
            .is_err());
        vault.add_profile_key_with_provider(
            "renamed-profile",
            &b,
            "new-browser",
            simulated_credential("c"),
            &c,
            FidoProvider::browser(),
        )?;
        assert!(vault
            .remove_profile_key("renamed-profile", &b, "renamed")
            .is_err());
        vault.remove_profile_key("renamed-profile", &c, "renamed")?;
        assert!(vault.unlock_fido_profile("renamed-profile", &b).is_err());
        let info = vault.protected_profile_info("renamed-profile")?;
        assert_eq!(info.names, ["external", "new-browser"]);
        assert_eq!(
            info.providers,
            [FidoProvider::SecurityKey, FidoProvider::browser()]
        );
        assert_eq!(info.devices[1].id, "c");
        vault.remove_profile_key("renamed-profile", &a, "new-browser")?;
        assert_eq!(
            &vault.protected_record("renamed-profile")?.header[..4],
            MAGIC
        );
        assert_eq!(
            vault.protected_profile_info("renamed-profile")?.providers,
            [FidoProvider::SecurityKey]
        );
        vault
            .unlock_protected_profile("renamed-profile", &recovery)?
            .lock();
        vault.unlock_fido_profile("renamed-profile", &a)?.lock();
        Ok(())
    }

    #[test]
    fn mixed_without_recovery_cannot_drop_last_security_key_route() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let vault = VaultDirectory::create_file(
            root.path().join("vault.lbox"),
            &secret(b"ordinary fixture Vault passphrase"),
        )?;
        let a = secret(&[1; 32]);
        let b = secret(&[2; 32]);
        let c = secret(&[3; 32]);
        let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        factors.add_named_device("external", simulated_credential("a"), a.try_clone()?)?;
        factors.add_named_device_with_provider(
            "first",
            simulated_credential("b"),
            b.try_clone()?,
            FidoProvider::browser(),
        )?;
        vault.create_protected_profile("mixed", factors)?;
        vault.add_profile_key_with_provider(
            "mixed",
            &a,
            "second",
            simulated_credential("c"),
            &c,
            FidoProvider::browser(),
        )?;
        let before = vault.get_record(&super::path("mixed")?)?;
        assert!(vault.remove_profile_key("mixed", &b, "external").is_err());
        assert_eq!(vault.get_record(&super::path("mixed")?)?, before);
        for key in [&a, &b, &c] {
            vault.unlock_fido_profile("mixed", key)?.lock();
        }
        Ok(())
    }

    #[test]
    fn protected_password_device_lifecycle() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let path = root.path().join("vault.lbox");
        let outer = secret(b"ordinary vault password");
        let vault = VaultDirectory::create_file(&path, &outer)?;
        let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        let key = |id: &str| FidoCredential {
            id: id.into(),
            public_key: "simulated".into(),
        };
        let first = secret(&[1; 32]);
        let second = secret(&[2; 32]);
        let recovery = secret(b"independent offline recovery");
        factors.add_device(key("a"), first.try_clone()?)?;
        factors.set_recovery(recovery.try_clone()?)?;
        vault.create_protected_password_profile("deploy", factors)?;
        drop(vault);
        let vault = VaultDirectory::open_file(&path, &outer)?;
        assert!(!vault
            .list_password_profiles()?
            .iter()
            .any(|s| s == "deploy"));
        assert!(vault.load_profile_password("deploy").is_err());
        assert!(vault.protected_profile_info("deploy").is_err());
        assert!(vault.unlock_fido_profile("deploy", &second).is_err());
        let original = vault
            .unlock_fido_profile("deploy", &first)?
            .password()?
            .unwrap();
        assert!(original.with_bytes(|bytes| bytes.len() == 64)?);
        vault.add_profile_key("deploy", &first, "office", key("b"), &second)?;
        vault.remove_profile_key("deploy", &second, "primary")?;
        assert!(vault.unlock_fido_profile("deploy", &first).is_err());
        assert!(
            vault
                .unlock_fido_profile("deploy", &second)?
                .password()?
                .unwrap()
                == original
        );
        let unlocked = vault.unlock_protected_profile("deploy", &recovery)?;
        vault.protect_with_vault(unlocked)?;
        assert!(vault.load_profile_password("deploy")? == original);
        let id = vault.lockbox.borrow().lockbox_id();
        vault.remember_lockbox_password(id, &original)?;
        vault.protect_password_profile(
            "deploy",
            ProfileEnrollment::new(secret(b"a separate profile passphrase"))?,
        )?;
        assert!(vault.remembered_lockbox_password(id)?.is_none());
        Ok(())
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
        assert_eq!(
            vault.protected_profile_info("dev")?.names,
            ["primary", "key2"]
        );
        assert!(vault.remove_profile_key("dev", &primary, "key2").is_err());
        vault.unlock_fido_profile("dev", &primary)?.lock();
        vault.unlock_fido_profile("dev", &spare)?.lock();
        assert!(vault.unlock_protected_profile("dev", &primary).is_err());
        assert!(vault.delete_private_key("dev").is_err());
        vault.delete_unlocked_profile(vault.unlock_fido_profile("dev", &spare)?)?;
        assert!(!vault.profile_exists("dev")?);
        Ok(())
    }

    #[test]
    fn named_keys_survive_removal_and_preserve_recovery() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let path = root.path().join("vault.lbox");
        let outer = secret(b"ordinary vault password");
        let vault = VaultDirectory::create_file(&path, &outer)?;
        let device = |id: &str| FidoCredential {
            id: id.into(),
            public_key: "simulated".into(),
        };
        let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        let a = secret(&[1; 32]);
        let b = secret(&[2; 32]);
        let c = secret(&[3; 32]);
        let recovery = secret(b"independent offline recovery");
        factors.add_device(device("a"), a.try_clone()?)?;
        factors.set_recovery(recovery.try_clone()?)?;
        vault.create_protected_profile("prod", factors)?;
        vault.add_profile_key("prod", &a, "travel", device("b"), &b)?;
        // Recreate the pre-naming header and authenticated binding. Its
        // password slots are primary, recovery, spare, in that order.
        let record = vault.protected_record("prod")?;
        let mut header: serde_json::Value = serde_json::from_slice(&record.header[8..]).unwrap();
        for field in ["names", "slots"] {
            header.as_object_mut().unwrap().remove(field);
        }
        let json = serde_json::to_vec(&header).unwrap();
        let mut legacy = MAGIC.to_vec();
        legacy.extend_from_slice(&(json.len() as u32).to_le_bytes());
        legacy.extend_from_slice(&json);
        let original = vault.unlock_fido_profile("prod", &a)?;
        let mut inner = Lockbox::open_bytes_for_write(
            record.encrypted,
            LockboxOpen::Password(original.wrapping_key.as_ref().unwrap()),
            &original.signer,
        )?;
        inner.set_variable(
            &VariableName::new("BINDING")?,
            &binding("prod", original.vault_id, &legacy),
        )?;
        inner.commit()?;
        legacy.extend_from_slice(&inner.try_to_bytes()?);
        vault.put_record_replace(&super::path("prod")?, &legacy)?;
        assert_eq!(
            vault.protected_profile_info("prod")?.names,
            ["primary", "spare"]
        );
        assert_eq!(
            vault.protected_profile_info("prod")?.providers,
            [FidoProvider::SecurityKey, FidoProvider::SecurityKey]
        );
        let stale = vault.unlock_fido_profile("prod", &a)?;
        vault.add_profile_key("prod", &b, "office", device("c"), &c)?;
        assert!(vault
            .add_profile_key("prod", &a, "office", device("d"), &c)
            .is_err());
        assert!(vault.remove_profile_key("prod", &a, "primary").is_err());
        assert!(vault.remove_profile_key("prod", &c, "missing").is_err());
        vault.remove_profile_key("prod", &c, "primary")?;
        assert!(vault.protect_with_vault(stale).is_err());
        drop(vault);
        let vault = VaultDirectory::open_file(&path, &outer)?;
        assert_eq!(
            vault.protected_profile_info("prod")?.names,
            ["spare", "office"]
        );
        assert!(vault.unlock_fido_profile("prod", &a).is_err());
        vault.unlock_fido_profile("prod", &b)?.lock();
        vault.remove_profile_key("prod", &c, "spare")?;
        assert!(vault.unlock_fido_profile("prod", &b).is_err());
        assert!(vault.remove_profile_key("prod", &c, "office").is_err());
        vault.unlock_protected_profile("prod", &recovery)?.lock();
        vault.unlock_fido_profile("prod", &c)?.lock();
        Ok(())
    }

    #[test]
    fn offline_recovery_from_portable_backup_preserves_signed_access() -> Result<()> {
        // Simulate device responses. Use the backup reader directly so this
        // test never redirects the process-wide default Vault or keyring.
        let root = tempfile::tempdir().unwrap();
        let clean = tempfile::tempdir().unwrap();
        for dir in [root.path(), clean.path()] {
            set_private_dir_permissions(dir)?;
        }
        let outer = secret(b"test portable Vault passphrase");
        let code = secret(b"offline recovery code for test only");
        let primary = secret(&[1; 32]);
        let spare = secret(&[2; 32]);
        let replacement = secret(&[3; 32]);
        let credential = |label: &str| FidoCredential {
            id: label.into(),
            public_key: "simulated".into(),
        };
        let vault = VaultDirectory::create_file(root.path().join("vault.lbox"), &outer)?;
        let mut factors = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        factors.add_device(credential("primary"), primary.try_clone()?)?;
        factors.set_recovery(code.try_clone()?)?;
        vault.create_protected_profile("prod", factors)?;
        vault.add_profile_key("prod", &primary, "spare", credential("spare"), &spare)?;
        let identity = vault.protected_profile_info("prod")?;
        let archive = root.path().join("signed.lbox");
        let path = LockboxPath::new("/original")?;
        let update = LockboxPath::new("/update")?;
        {
            let mut lb = vault
                .unlock_fido_profile("prod", &primary)?
                .create(&archive)?;
            lb.add_file(&path, b"original\0bytes", false)?;
            lb.commit()?;
        }
        assert_eq!(
            vault
                .unlock_fido_profile("prod", &spare)?
                .open(&archive)?
                .get_file(&path)?,
            b"original\0bytes"
        );
        let backup = root.path().join("portable.backup");
        vault.backup(&backup, false)?;
        drop(vault);
        let restore = |name: &str| -> Result<VaultDirectory> {
            let dest = clean.path().join(name);
            let (mut reader, manifest) = read_vault_backup_manifest(&backup)?;
            let mut out = fs::File::create_new(&dest).map_err(|err| Error::Io(err.to_string()))?;
            copy_verified_vault_backup(&mut reader, &mut out, &manifest)?;
            drop(out);
            set_private_file_permissions(&dest)?;
            VaultDirectory::open_file(dest, &outer)
        };
        let restored = restore("restored.lbox")?;
        assert!(restored.unlock_protected_profile("prod", &outer).is_err());
        assert!(restored
            .unlock_protected_profile("prod", &secret(b"wrong code"))
            .is_err());
        let recovered = restored.unlock_protected_profile("prod", &code)?;
        let mut fresh = ProfileEnrollment::fido2(FidoPolicy::Pin)?;
        fresh.add_device(credential("replacement"), replacement.try_clone()?)?;
        let new_code = secret(b"replacement offline recovery material");
        fresh.set_recovery(new_code.try_clone()?)?;
        restored.replace_profile_factors(recovered, fresh)?;
        drop(restored);
        let current = VaultDirectory::open_file(clean.path().join("restored.lbox"), &outer)?;
        let after = current.protected_profile_info("prod")?;
        assert_eq!(
            crate::public_key_fingerprint(&identity.contact),
            crate::public_key_fingerprint(&after.contact)
        );
        assert_eq!(identity.signing, after.signing);
        assert!(current.unlock_protected_profile("prod", &code).is_err());
        current.unlock_protected_profile("prod", &new_code)?.lock();
        for old in [&primary, &spare] {
            assert!(current.unlock_fido_profile("prod", old).is_err());
        }
        {
            let mut lb = current
                .unlock_fido_profile("prod", &replacement)?
                .open_for_write(&archive)?;
            assert_eq!(lb.get_file(&path)?, b"original\0bytes");
            lb.add_file(&update, b"signed again", false)?;
            lb.commit()?;
        }
        assert_eq!(
            current
                .unlock_fido_profile("prod", &replacement)?
                .open(&archive)?
                .get_file(&update)?,
            b"signed again"
        );
        restore("historical.lbox")?
            .unlock_protected_profile("prod", &code)?
            .lock();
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
        vault.add_profile_key("prod", &primary, "office", device("office"), &spare)?;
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
        let reader = unlocked.open(&archive)?;
        // Advance only the test handle's deadline, not the system clock.
        unlocked.expires = std::time::Instant::now();
        let absent = root.path().join("expired-creation.lbox");
        assert!(matches!(
            unlocked.open(&archive),
            Err(Error::VaultUnavailable(_))
        ));
        assert!(matches!(
            unlocked.open_for_write(&archive),
            Err(Error::VaultUnavailable(_))
        ));
        assert!(matches!(
            unlocked.create(&absent),
            Err(Error::VaultUnavailable(_))
        ));
        assert!(matches!(
            unlocked.password(),
            Err(Error::VaultUnavailable(_))
        ));
        assert!(matches!(
            unlocked.is_password(),
            Err(Error::VaultUnavailable(_))
        ));
        assert!(!absent.exists());
        unlocked.lock();
        // Lock consumes the Profile but cannot recall a reader previously
        // issued to the host application. Close derived handles separately.
        assert_eq!(reader.get_file(&path)?, b"signed content");
        drop(reader);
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
