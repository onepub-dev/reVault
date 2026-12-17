//! One desktop decision per hardware request, independent of terminal state.
use super::*;
use revault_authenticator::{self as native, Credential, Verification};

fn request<T>(
    name: &str,
    operation: &str,
    target: Option<&str>,
    policy: FidoPolicy,
    run: impl FnOnce(Verification<'_>) -> native::Result<T>,
) -> CliResult<T> {
    let verified = policy == FidoPolicy::Pin;
    if !verified && cfg!(windows) {
        return Err(cli_error(
            "Windows requires verified FIDO2 keys. Touch-only is unavailable",
        ));
    }
    let pin = native::desktop::approve(name, operation, target, verified)?;
    let verification = if verified {
        Verification::Verified(pin.as_deref().map(String::as_str))
    } else {
        Verification::Touch
    };
    eprintln!("Touch the security key when it flashes.");
    Ok(run(verification)?)
}

pub(super) fn enrol(
    name: &str,
    policy: FidoPolicy,
    salt: &[u8; 32],
    spare: bool,
) -> CliResult<(FidoCredential, SecretString)> {
    let action = if spare {
        "Register and test spare key"
    } else {
        "Register and test primary key"
    };
    let (key, output) = request(name, action, None, policy, |v| native::enrol(v, salt))?;
    Ok((
        FidoCredential {
            id: key.id,
            public_key: key.public_key,
        },
        SecretString::try_from_slice(&*output)?,
    ))
}

pub(super) fn unlock(
    name: &str,
    info: &ProtectedProfileInfo,
    spare: bool,
    operation: &str,
    lockbox: bool,
) -> CliResult<SecretString> {
    let key = info
        .devices
        .get(usize::from(spare))
        .ok_or_else(|| cli_error("no such FIDO2 key enrolled"))?;
    let policy = info.policy.ok_or_else(|| cli_error("FIDO2 required"))?;
    let target = lockbox
        .then(|| approval_target(operation == "create"))
        .transpose()?;
    let output = request(name, operation, target.as_deref(), policy, |v| {
        native::unlock(
            v,
            &info.salt,
            &Credential {
                id: key.id.clone(),
                public_key: key.public_key.clone(),
            },
        )
    })?;
    Ok(SecretString::try_from_slice(&*output)?)
}

pub(crate) fn approval_target(create: bool) -> CliResult<String> {
    use super::super::{aliases::TargetPolicy, selected_lockbox, COMMAND_LOCKBOX_ID};
    let path = selected_lockbox(if create {
        TargetPolicy::MustBeMissing
    } else {
        TargetPolicy::Existing
    })?;
    let absolute = if create {
        std::path::absolute(super::super::keys::create_path(&path)?)?
    } else {
        std::path::absolute(&path)?
    };
    let display = absolute
        .to_str()
        .ok_or_else(|| cli_error("cannot display Lockbox path"))?;
    if create {
        return Ok(format!("{display} (new)"));
    }
    let actual = revault_lockbox_api::Lockbox::inspect_file(&path)?.lockbox_id;
    COMMAND_LOCKBOX_ID.with(|slot| -> CliResult<()> {
        if slot.borrow().is_some_and(|expected| expected != actual) {
            return Err(cli_error("Lockbox identity changed before approval"));
        }
        *slot.borrow_mut() = Some(actual);
        Ok(())
    })?;
    Ok(format!("{display} (ID {actual})"))
}
