//! One desktop decision per hardware request, independent of terminal state.
use super::*;
use revault_authenticator::{self as native, Credential, Verification};

fn request<T: Send>(
    name: &str,
    operation: &str,
    target: Option<&str>,
    policy: FidoPolicy,
    run: impl FnOnce(Verification<'_>) -> native::Result<T> + Send,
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
    #[cfg(target_os = "linux")]
    {
        Ok(native::desktop::with_touch_prompt(name, move || {
            run(verification)
        })?)
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("Touch the security key when it flashes.");
        Ok(run(verification)?)
    }
}

pub(super) fn enrol(
    name: &str,
    policy: FidoPolicy,
    salt: &[u8; 32],
    label: &str,
    existing: &[FidoCredential],
) -> CliResult<(FidoCredential, SecretString)> {
    #[cfg(all(test, target_os = "linux"))]
    if crate::commands::hardware_fixture::active() {
        return Ok((
            FidoCredential {
                id: label.into(),
                public_key: "fixture".into(),
            },
            crate::commands::hardware_fixture::response(label, salt)?,
        ));
    }
    let action = if existing.is_empty() {
        format!("Register and test key {label}")
    } else {
        format!("Register new device {label}")
    };
    let exclude = existing.iter().map(native_key).collect::<Vec<_>>();
    let (key, output) = request(name, &action, None, policy, |v| {
        native::enrol_excluding(v, salt, &exclude)
    })?;
    Ok((
        FidoCredential {
            id: key.id,
            public_key: key.public_key,
        },
        SecretString::try_from_slice(&*output)?,
    ))
}

fn native_key(key: &FidoCredential) -> Credential {
    Credential {
        id: key.id.clone(),
        public_key: key.public_key.clone(),
    }
}

fn eligible_keys(
    names: &[String],
    devices: &[FidoCredential],
    selected: Option<&str>,
    exclude: Option<&str>,
) -> Vec<Credential> {
    names
        .iter()
        .zip(devices)
        .filter(|(label, _)| {
            selected.is_none_or(|s| s == label.as_str()) && exclude != Some(label.as_str())
        })
        .map(|(_, key)| native_key(key))
        .collect()
}

#[test]
fn selected_enrolment_never_falls_back_to_another_key() {
    let names = ["primary".to_owned(), "travel".to_owned()];
    let devices = ["first", "second"].map(|id| FidoCredential {
        id: id.into(),
        public_key: String::new(),
    });
    let selected = eligible_keys(&names, &devices, Some("travel"), None);
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].id, "second");
    assert!(eligible_keys(&names, &devices, Some("unknown"), None).is_empty());
    assert_eq!(eligible_keys(&names, &devices, None, None).len(), 2);
}

fn approval_operation(operation: &str, names: &[String], selected: Option<&str>) -> String {
    if operation.starts_with("Authorise adding device ") {
        let eligible = match selected {
            Some(label) => label.to_owned(),
            None => names.join(", "),
        };
        // Leave room for the Profile operation in the desktop label limit.
        if eligible.len() > 160 {
            return format!("{operation} using any of {} enrolled devices", names.len());
        }
        return format!("{operation} using {eligible}");
    }
    match selected {
        Some(label) => format!("{operation} (label: {label})"),
        None => operation.to_owned(),
    }
}

#[test]
fn adding_device_names_only_eligible_authorisers() {
    let names = ["primary".to_owned(), "travel".to_owned()];
    let op = "Authorise adding device backup";
    assert_eq!(
        approval_operation(op, &names, None),
        "Authorise adding device backup using primary, travel"
    );
    assert_eq!(
        approval_operation(op, &names, Some("travel")),
        "Authorise adding device backup using travel"
    );
    assert_eq!(
        approval_operation(op, &names[..1], None),
        "Authorise adding device backup using primary"
    );
}

pub(super) fn unlock(
    name: &str,
    info: &ProtectedProfileInfo<impl Sync>,
    selected: Option<&str>,
    exclude: Option<&str>,
    operation: &str,
    lockbox: bool,
) -> CliResult<SecretString> {
    let keys = eligible_keys(&info.names, &info.devices, selected, exclude);
    if keys.is_empty() {
        return Err(cli_error(
            "no eligible key. Use devices list and authorise with a different enrolled key",
        ));
    }
    #[cfg(all(test, target_os = "linux"))]
    if crate::commands::hardware_fixture::active() {
        return crate::commands::hardware_fixture::response(&keys[0].id, &info.salt);
    }
    let policy = info.policy.ok_or_else(|| cli_error("FIDO2 required"))?;
    let target = lockbox
        .then(|| approval_target(operation == "create"))
        .transpose()?;
    let display = approval_operation(operation, &info.names, selected);
    let output = request(name, &display, target.as_deref(), policy, |v| {
        native::unlock_any(v, &info.salt, &keys)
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
