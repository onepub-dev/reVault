//! Hardware operations shared by Profile commands and Vault migration.
use revault_authenticator::{self as authenticator, Credential, Verification};
use revault_vault_api::{FidoCredential, FidoPolicy, SecretString, VaultDirectory};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn request<T: Send>(
    name: &str,
    operation: &str,
    target: Option<&str>,
    policy: FidoPolicy,
    run: impl FnOnce(Verification<'_>) -> authenticator::Result<T> + Send,
) -> Result<T> {
    let verified = policy == FidoPolicy::Pin;
    if !verified && cfg!(windows) {
        return Err("Windows requires verified FIDO2 keys. Touch-only is unavailable".into());
    }
    let pin = authenticator::desktop::approve(name, operation, target, verified)?;
    let verification = if verified {
        Verification::Verified(pin.as_deref().map(String::as_str))
    } else {
        Verification::Touch
    };
    #[cfg(target_os = "linux")]
    {
        Ok(authenticator::desktop::with_touch_prompt(
            name,
            move || run(verification),
        )?)
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("Touch the security key when it flashes.");
        Ok(run(verification)?)
    }
}

pub(crate) fn authenticator_credential(key: &FidoCredential) -> Credential {
    Credential {
        id: key.id.clone(),
        public_key: key.public_key.clone(),
    }
}

pub(crate) fn assertion(
    profile: &str,
    operation: &str,
    key: &FidoCredential,
    policy: FidoPolicy,
    salt: &[u8; 32],
) -> Result<SecretString> {
    let output = request(profile, operation, None, policy, |v| {
        authenticator::unlock(v, salt, &authenticator_credential(key))
    })?;
    Ok(SecretString::try_from_slice(&*output)?)
}

/// A global PIN credential remains UV-required. Every Profile supplies its own
/// independent salt. A touch-only Profile uses a different device credential.
pub(crate) fn registered(
    vault: &VaultDirectory,
    profile: &str,
    name: &str,
    policy: FidoPolicy,
    salt: &[u8; 32],
) -> Result<(FidoCredential, SecretString)> {
    let dir = vault.device_directory()?;
    let existing = dir.credential(name, policy)?;
    if let Some(key) = existing {
        let secret = assertion(
            profile,
            &format!("Grant Profile access to Vault FIDO2 key {name}"),
            key,
            policy,
            salt,
        )?;
        return Ok((key.clone(), secret));
    }
    #[cfg(windows)]
    return Err("Windows requires PIN verification. Choose a PIN-protected Profile.".into());
    #[cfg(not(windows))]
    {
        let identity = authenticator_credential(dir.identity(name)?);
        let (key, output) = request(
            profile,
            &format!("Enable touch-only access on {name} for this Profile"),
            None,
            FidoPolicy::Pin,
            |v| authenticator::enrol_touch(v, &identity, salt),
        )?;
        let public = FidoCredential {
            id: key.id,
            public_key: key.public_key,
        };
        vault.register_touch_credential(name, public.clone())?;
        Ok((public, SecretString::try_from_slice(&*output)?))
    }
}
