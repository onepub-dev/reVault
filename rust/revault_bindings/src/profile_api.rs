//! Process-local independent Profile access.
use super::*;
use revault_lockbox_api::Error;
use revault_vault_api::{ProfileEnrollment, ProtectedProfile};

/// Unlock an existing Profile or enrol a passphrase and unlock it.
/// The returned handle never populates the Session Agent.
///
/// # Safety
/// Supply a live writable Vault and readable UTF-8 name and credential.
/// Release each successful result exactly once with vault_profile_free.
#[no_mangle]
pub unsafe extern "C" fn vault_profile_unlock(
    vault: *const c_void,
    name: *const c_char,
    name_len: usize,
    credential: *const u8,
    credential_len: usize,
    operation: u32,
) -> *mut c_void {
    let result = (|| -> LockboxResult<ProtectedProfile> {
        let invalid = || Error::InvalidInput("Invalid protected Profile arguments".into());
        let vault = unsafe { vault.cast::<VaultDirectoryHandle>().as_ref() }.ok_or_else(invalid)?;
        let name = unsafe { input_str(name, name_len) }.ok_or_else(invalid)?;
        revault_vault_api::validate_vault_record_name(name)?;
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if operation == 5 && credential_len == 0 {
            return approve(vault, name);
        }
        let raw = unsafe { input(credential, credential_len) }
            .filter(|s| !s.is_empty())
            .ok_or_else(invalid)?;
        let secret = SecretString::try_from_slice(raw)?;
        match operation {
            0 => {}
            1..=4 => {
                let factors = ProfileEnrollment::new(secret.try_clone()?)?;
                match operation {
                    1 => vault.create_protected_profile(name, factors)?,
                    2 => vault.create_protected_password_profile(name, factors)?,
                    3 => vault.protect_key_pair(name, factors)?,
                    _ => vault.protect_password_profile(name, factors)?,
                }
            }
            5 => {
                return Err(Error::InvalidInput(
                    "Desktop approval requires a supported desktop and empty credential".into(),
                ))
            }
            _ => return Err(invalid()),
        }
        vault.unlock_protected_profile(name, &secret)
    })();
    match result {
        Ok(profile) => {
            clear_error();
            Box::into_raw(Box::new(profile)).cast()
        }
        Err(error) => {
            set_error(error);
            ptr::null_mut()
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn approve(vault: &VaultDirectoryHandle, name: &str) -> LockboxResult<ProtectedProfile> {
    use revault_authenticator::{self as native, Verification};
    let info = vault.protected_unlock_info(name)?;
    let action = "Unlock Profile for application access for up to five minutes";
    let failure = |err: native::Error| Error::InvalidOperation(err.to_string());
    if info.desktop_pin {
        let pin = native::desktop::profile_pin(name, action, None).map_err(failure)?;
        return vault.unlock_desktop_pin(name, &pin);
    }
    let policy = info
        .policy
        .ok_or_else(|| Error::InvalidOperation("No device or PIN enrolled".into()))?;
    let verified = policy == revault_vault_api::FidoPolicy::Pin;
    if cfg!(windows) && !verified {
        return Err(Error::InvalidOperation(
            "Windows requires a verified security key".into(),
        ));
    }
    let devices = info
        .devices
        .into_iter()
        .map(|key| native::Credential {
            id: key.id,
            public_key: key.public_key,
        })
        .collect::<Vec<_>>();
    let pin = native::desktop::approve(name, action, None, verified).map_err(failure)?;
    let verification = if verified {
        Verification::Verified(pin.as_deref().map(String::as_str))
    } else {
        Verification::Touch
    };
    let run = || native::unlock_any(verification, &info.salt, &devices);
    #[cfg(target_os = "linux")]
    let response = native::desktop::with_touch_prompt(name, run).map_err(failure)?;
    #[cfg(not(target_os = "linux"))]
    let response = run().map_err(failure)?;
    vault.unlock_fido_profile(name, &SecretString::try_from_slice(&*response)?)
}

/// Release a Profile without closing independently opened Lockboxes.
///
/// # Safety
/// Pass null or a live, exclusively owned vault_profile_unlock result once.
#[no_mangle]
pub unsafe extern "C" fn vault_profile_free(handle: *mut c_void) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle.cast::<ProtectedProfile>()) });
    }
}
