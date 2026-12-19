//! The Vault contains only the random enrolment ID. The keyring stores a
//! random factor and retry count, never the PIN or a standalone PIN verifier.
use super::*;
use crate::platform_secret_store::pin_item;
use zeroize::Zeroizing;
const LIMIT: u8 = 5;

fn validate(pin: &str) -> Result<()> {
    if !(6..=12).contains(&pin.len()) || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::InvalidInput(
            "Use 6 to 12 digits for your Profile PIN.".into(),
        ));
    }
    Ok(())
}
fn item(salt: &[u8; 32]) -> String {
    format!("profile-pin-{}", crate::encode_hex(salt))
}
fn missing() -> Error {
    Error::VaultUnavailable("Profile PIN secret missing or damaged. Use protect pin --recover with your offline recovery code.".into())
}

// Each enrolment has one retry counter, even across restored or renamed Vaults.
// Hold a process-scoped reservation from before the read until after the last write.
#[cfg(target_os = "linux")]
fn reserve(id: &str) -> std::io::Result<std::os::unix::net::UnixDatagram> {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixDatagram},
    };
    UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(id.as_bytes())?)
}

#[cfg(target_os = "macos")]
fn reserve(id: &str) -> std::io::Result<std::fs::File> {
    use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
    // Use Darwin's per-user location, independent of TMPDIR and the Vault path.
    let mut dir = [0u8; libc::PATH_MAX as usize];
    // SAFETY: dir is writable for the supplied byte count. confstr includes the NUL.
    let len = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            dir.as_mut_ptr().cast(),
            dir.len(),
        )
    };
    if len <= 1 || len > dir.len() {
        return Err(std::io::Error::other("No private temporary directory"));
    }
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(&dir[..len - 1]))
        .join(format!("revault-{id}.lock"));
    // Keep the empty file so concurrent opens always lock the same inode.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    file.try_lock()?;
    Ok(file)
}

#[cfg(windows)]
fn reserve(id: &str) -> std::io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_ALREADY_EXISTS},
        System::Threading::CreateMutexW,
    };
    let name: Vec<u16> = format!("Global\\reVault-{id}")
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: name is NUL terminated. The non-inheritable kernel object exists
    // until the last handle closes, including on process termination.
    unsafe {
        let raw = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if raw.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let handle = OwnedHandle::from_raw_handle(raw);
        if exists {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        Ok(handle)
    }
}

struct State {
    factor: Zeroizing<String>,
    attempts: u8,
}
impl State {
    fn load(id: &str) -> Result<Self> {
        let stored = pin_item(id, None)?.ok_or_else(missing)?;
        stored.with_str(|s| {
            if s.len() != 65
                || !s.as_bytes()[0].is_ascii_digit()
                || !s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
            {
                return Err(missing());
            }
            Ok(Self {
                factor: Zeroizing::new(s[1..].to_owned()),
                attempts: s.as_bytes()[0] - b'0',
            })
        })?
    }
    fn save(&self, id: &str) -> Result<()> {
        let bytes = Zeroizing::new(format!("{}{}", self.attempts, self.factor.as_str()));
        let saved = pin_item(id, Some(bytes.as_bytes()))?.ok_or_else(missing)?;
        if !saved.with_bytes(|b| b == bytes.as_bytes())? {
            return Err(missing());
        }
        Ok(())
    }
    fn credential(&self, pin: &str) -> Result<SecretString> {
        let mut bytes = SecretVec::new();
        bytes.try_extend_from_slice(b"RPP1-desktop-pin")?;
        bytes.try_extend_from_slice(self.factor.as_bytes())?;
        bytes.try_extend_from_slice(pin.as_bytes())?;
        Ok(SecretString::from_secure_vec(bytes))
    }
}

impl ProfileEnrollment {
    /// Bind this enrolment to the local desktop and a separate recovery code.
    pub fn desktop_pin(pin: &str, recovery: SecretString) -> Result<Self> {
        validate(pin)?;
        let mut factors = Self::start(None, None)?;
        let mut random = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *random).map_err(|e| Error::Io(e.to_string()))?;
        let state = State {
            factor: Zeroizing::new(crate::encode_hex(&*random)),
            attempts: 0,
        };
        factors.passphrase = Some(state.credential(pin)?);
        factors.desktop_pin = true;
        factors.set_recovery(recovery)?;
        state.save(&item(&factors.challenge))?;
        Ok(factors)
    }
}

impl VaultDirectory {
    /// Unlock once, charging the attempt before opening the nested Lockbox.
    pub fn unlock_desktop_pin(&self, name: &str, pin: &str) -> Result<ProtectedProfile> {
        validate(pin)?;
        let record = self.protected_record(name)?;
        if !record.info.desktop_pin {
            return Err(Error::InvalidOperation("No Profile PIN enrolled.".into()));
        }
        let id = item(&record.info.salt);
        let _guard = reserve(&id).map_err(|_| {
            Error::InvalidOperation(
                "Cannot reserve the Profile PIN check. Retry when other requests finish.".into(),
            )
        })?;
        let mut state = State::load(&id)?;
        let locked = || {
            Error::InvalidOperation(
                "Profile PIN locked. Use protect pin --recover with your offline recovery code."
                    .into(),
            )
        };
        if state.attempts >= LIMIT {
            return Err(locked());
        }
        let key = state.credential(pin)?;
        state.attempts += 1;
        state.save(&id)?;
        match self.decode_profile(name, record, &key) {
            Ok(handle) => {
                state.attempts = 0;
                state.save(&id)?;
                Ok(handle)
            }
            Err(Error::InvalidKey) if state.attempts >= LIMIT => Err(locked()),
            Err(Error::InvalidKey) => Err(Error::InvalidInput(format!(
                "Incorrect Profile PIN. {} attempts remaining.",
                LIMIT - state.attempts
            ))),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn key_pair_survives_missing_keyring() -> Result<()> {
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let path = root.path().join("vault.lbox");
        let outer = SecretString::try_from_slice(b"ordinary vault password")?;
        let vault = VaultDirectory::create_file(&path, &outer)?;
        let recovery = SecretString::try_from_slice(b"independent recovery secret")?;
        vault.create_protected_profile(
            "sign",
            ProfileEnrollment::desktop_pin("123456", recovery.try_clone()?)?,
        )?;
        let info = vault.protected_profile_info("sign")?;
        assert!(info.desktop_pin);
        let before = info.contact.to_bytes();
        vault.unlock_desktop_pin("sign", "123456")?.lock();
        // Simulate losing this machine's keyring independently of the Vault.
        pin_item(&item(&info.salt), Some(b""))?;
        assert!(vault.unlock_desktop_pin("sign", "123456").is_err());
        let handle = vault.unlock_protected_profile("sign", &recovery)?;
        vault.replace_profile_factors(
            handle,
            ProfileEnrollment::new(SecretString::try_from_slice(
                b"independent replacement passphrase",
            )?)?,
        )?;
        let info = vault.protected_profile_info("sign")?;
        assert!(!info.desktop_pin);
        assert_eq!(before, info.contact.to_bytes());
        Ok(())
    }

    #[test]
    fn desktop_pin_retry_and_recovery() -> Result<()> {
        for invalid in ["", "12345", "12345a", "1234567890123"] {
            assert!(validate(invalid).is_err());
        }
        let root = tempfile::tempdir().unwrap();
        set_private_dir_permissions(root.path())?;
        let path = root.path().join("vault.lbox");
        let outer = SecretString::try_from_slice(b"ordinary vault password")?;
        let vault = VaultDirectory::create_file(&path, &outer)?;
        let recovery = SecretString::try_from_slice(b"independent recovery secret")?;
        let factors = ProfileEnrollment::desktop_pin("012345", recovery.try_clone()?)?;
        vault.create_protected_password_profile("work", factors)?;
        let id = item(&vault.protected_unlock_info("work")?.salt);
        assert!(vault
            .unlock_protected_profile("work", &SecretString::try_from_slice(b"012345")?)
            .is_err());
        let guard = reserve(&id).unwrap();
        assert!(vault.unlock_desktop_pin("work", "012345").is_err());
        assert_eq!(State::load(&id)?.attempts, 0);
        drop(guard);
        let err = vault
            .unlock_desktop_pin("work", "654321")
            .err()
            .expect("wrong PIN");
        assert!(err.to_string().contains("4 attempts remaining"), "{err}");
        assert_eq!(State::load(&id)?.attempts, 1);
        vault.unlock_desktop_pin("work", "012345")?.lock();
        assert_eq!(State::load(&id)?.attempts, 0);
        let mut state = State::load(&id)?;
        state.attempts = LIMIT - 1;
        state.save(&id)?;
        let err = vault
            .unlock_desktop_pin("work", "654321")
            .err()
            .expect("last attempt");
        assert!(err.to_string().contains("PIN locked"), "{err}");
        drop(vault);
        let vault = VaultDirectory::open_file(&path, &outer)?;
        assert!(vault.unlock_desktop_pin("work", "012345").is_err());
        let handle = vault.unlock_protected_profile("work", &recovery)?;
        vault.replace_profile_factors(
            handle,
            ProfileEnrollment::desktop_pin(
                "123456",
                SecretString::try_from_slice(b"replacement recovery secret")?,
            )?,
        )?;
        vault.unlock_desktop_pin("work", "123456")?.lock();
        assert!(vault.unlock_protected_profile("work", &recovery).is_err());
        Ok(())
    }
}
