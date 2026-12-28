//! Route each enrolled credential to its registered FIDO2 provider.
use super::*;
use revault_authenticator::{self as authenticator, Credential};

#[path = "../../device_access.rs"]
mod device_access;
use device_access::{authenticator_credential, request};
pub(super) fn registered(
    vault: &VaultDirectory,
    profile: &str,
    name: &str,
    policy: FidoPolicy,
    salt: &[u8; 32],
) -> CliResult<(FidoCredential, SecretString)> {
    #[cfg(all(test, target_os = "linux"))]
    if crate::commands::hardware_fixture::active() {
        let dir = vault.device_directory()?;
        let key = match dir.credential(name, policy)? {
            Some(c) => c.clone(),
            None => {
                let key = FidoCredential {
                    id: format!("touch-{name}"),
                    public_key: "fixture".into(),
                };
                vault.register_touch_credential(name, key.clone())?;
                key
            }
        };
        let response = crate::commands::hardware_fixture::response(&key.id, salt)?;
        return Ok((key, response));
    }
    device_access::registered(vault, profile, name, policy, salt)
}

pub(super) fn register_identity(
    label: &str,
    existing: &[FidoCredential],
) -> CliResult<FidoCredential> {
    #[cfg(all(test, target_os = "linux"))]
    if crate::commands::hardware_fixture::active() {
        return Ok(FidoCredential {
            id: format!("identity-{label}"),
            public_key: "fixture".into(),
        });
    }
    let mut salt = [0; 32];
    getrandom::fill(&mut salt).map_err(|_| cli_error("Cannot generate FIDO2 salt"))?;
    let exclude = existing
        .iter()
        .map(authenticator_credential)
        .collect::<Vec<_>>();
    let (key, _) = request(
        "Vault FIDO2 keys",
        &format!("Register Vault FIDO2 key {label} without granting Profile access"),
        None,
        FidoPolicy::Pin,
        |v| authenticator::enrol_excluding(v, &salt, &exclude),
    )?;
    Ok(FidoCredential {
        id: key.id,
        public_key: key.public_key,
    })
}

pub(super) fn enrol_passkey(
    name: &str,
    policy: FidoPolicy,
    salt: &[u8; 32],
    label: &str,
    existing: &[FidoCredential],
    provider: &FidoProvider,
) -> CliResult<(FidoCredential, SecretString)> {
    let route = checked_provider(provider)?;
    if route == Route::SecurityKey || policy != FidoPolicy::Pin {
        return Err(cli_error("Passkeys require user verification."));
    }
    #[cfg(all(test, target_os = "linux"))]
    if crate::commands::hardware_fixture::active() {
        let id = format!("browser:{label}");
        let response = crate::commands::hardware_fixture::response(&id, salt)?;
        return Ok((
            FidoCredential {
                id,
                public_key: "fixture".into(),
            },
            response,
        ));
    }
    let exclude = existing
        .iter()
        .map(authenticator_credential)
        .collect::<Vec<_>>();
    if route == Route::Platform {
        authenticator::platform_passkey::available()?;
        authenticator::desktop::confirm(
            name,
            &format!("Enrol Windows platform passkey {label}"),
            "Profile protection",
        )?;
        let (key, output) = authenticator::platform_passkey::enrol(salt, &exclude)?;
        return Ok((
            FidoCredential {
                id: key.id,
                public_key: key.public_key,
            },
            SecretString::try_from_slice(&*output)?,
        ));
    }
    // A successful browser assertion is insufficient to commit a new
    // enrolment. Confirm the public code from this browser at the private
    // CLI terminal; this binds the visible browser to the initiating user.
    require_enrolment_terminal()?;
    let browser = browser_choice::prompt()?;
    let (key, output, confirmation) = authenticator::browser::enrol_with_browser(
        browser, salt, &exclude, name, label,
    )
    .inspect_err(|_| {
        eprintln!(
            "To try a different PRF-capable browser or open the URL manually, repeat enrolment."
        )
    })?;
    confirm_browser_enrolment(&confirmation)?;
    if let Err(err) = browser_choice::save(&key.id, browser) {
        eprintln!("Could not save the local browser preference: {err}");
    }
    Ok((
        FidoCredential {
            id: key.id,
            public_key: key.public_key,
        },
        SecretString::try_from_slice(&*output)?,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    SecurityKey,
    Browser,
    Platform,
}

fn checked_provider(provider: &FidoProvider) -> CliResult<Route> {
    match provider {
        FidoProvider::SecurityKey => Ok(Route::SecurityKey),
        FidoProvider::WindowsPlatform => Ok(Route::Platform),
        FidoProvider::Browser { rp_id } if rp_id == authenticator::browser::RP_ID => {
            Ok(Route::Browser)
        }
        FidoProvider::Browser { .. } => {
            Err(cli_error("Unsupported browser passkey relying party."))
        }
    }
}

fn read_confirmation(reader: impl io::BufRead, expected: &str) -> CliResult<()> {
    use std::io::BufRead;
    let mut input = Zeroizing::new(String::new());
    reader.take(128).read_line(&mut input)?;
    let entered = input
        .strip_suffix('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s));
    if entered != Some(expected) || expected.is_empty() {
        return Err(cli_error(
            "Browser enrolment cancelled or confirmation did not match; no Profile changes saved.",
        ));
    }
    Ok(())
}

fn await_confirmation(
    wait: std::time::Duration,
    input: impl FnOnce() -> bool + Send + 'static,
) -> CliResult<()> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    // The CLI is a one-shot process. The worker owns only a public matching
    // code and terminal input, never the PRF response or any Vault state. On
    // timeout the caller drops its PRF immediately and exits the process,
    // even if the terminal read itself is still blocked.
    let _worker = std::thread::Builder::new()
        .name("browser-confirmation".into())
        .spawn(move || {
            let _ = send.send(input());
        })?;
    match receive.recv_timeout(wait) {
        Ok(true) => Ok(()),
        Ok(false) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(cli_error(
            "Browser enrolment cancelled or confirmation did not match; no Profile changes saved.",
        )),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(cli_error(
            "Browser enrolment confirmation expired; no Profile changes saved.",
        )),
    }
}

fn confirm_browser_enrolment(expected: &str) -> CliResult<()> {
    require_enrolment_terminal()?;
    eprint!("Type the confirmation code displayed in the reVault browser page (not your PIN or recovery code): ");
    io::stderr().flush()?;
    let expected = expected.to_owned();
    await_confirmation(std::time::Duration::from_secs(120), move || {
        read_confirmation(io::stdin().lock(), &expected).is_ok()
    })
}

struct EligibleKeys {
    route: Route,
    keys: Vec<Credential>,
    names: Vec<String>,
}

fn eligible_keys(
    names: &[String],
    devices: &[FidoCredential],
    providers: &[FidoProvider],
    selected: Option<&str>,
    exclude: Option<&str>,
) -> CliResult<EligibleKeys> {
    if names.len() != devices.len() || names.len() != providers.len() {
        return Err(cli_error("Invalid FIDO2 enrolment provider metadata."));
    }
    let mut chosen = None;
    let mut keys = Vec::new();
    let mut eligible_names = Vec::new();
    for ((label, key), provider) in names.iter().zip(devices).zip(providers) {
        if selected.is_some_and(|s| s != label.as_str()) || exclude == Some(label.as_str()) {
            continue;
        }
        let route = checked_provider(provider)?;
        if chosen.is_some_and(|previous| previous != route) {
            return Err(cli_error("Multiple enrolment providers are eligible. Use --authorise-with LABEL to select an enrolled key or passkey."));
        }
        chosen = Some(route);
        eligible_names.push(label.clone());
        keys.push(authenticator_credential(key));
    }
    let route = chosen.ok_or_else(|| {
        cli_error("no eligible key. Use fido2 list and authorise with a different enrolled key")
    })?;
    Ok(EligibleKeys {
        route,
        keys,
        names: eligible_names,
    })
}

#[test]
fn selected_enrolment_never_falls_back_to_another_key() {
    let names = ["primary".to_owned(), "travel".to_owned()];
    let devices = ["first", "second"].map(|id| FidoCredential {
        id: id.into(),
        public_key: String::new(),
    });
    let security_keys = [FidoProvider::SecurityKey, FidoProvider::SecurityKey];
    let mixed = [FidoProvider::SecurityKey, FidoProvider::browser()];
    let selected = eligible_keys(&names, &devices, &security_keys, Some("travel"), None).unwrap();
    assert_eq!(selected.keys.len(), 1);
    assert_eq!(selected.keys[0].id, "second");
    assert_eq!(selected.route, Route::SecurityKey);
    assert!(eligible_keys(&names, &devices, &security_keys, Some("unknown"), None).is_err());
    assert_eq!(
        eligible_keys(&names, &devices, &security_keys, None, None)
            .unwrap()
            .keys
            .len(),
        2
    );
    assert!(eligible_keys(&names, &devices, &mixed, None, None).is_err());
    let selected = eligible_keys(&names, &devices, &mixed, Some("travel"), None).unwrap();
    assert_eq!(selected.route, Route::Browser);
    let passkeys = [FidoProvider::browser(), FidoProvider::WindowsPlatform];
    assert!(eligible_keys(&names, &devices, &passkeys, None, None).is_err());
    assert_eq!(
        eligible_keys(&names, &devices, &passkeys, Some("travel"), None)
            .unwrap()
            .route,
        Route::Platform
    );
    assert_eq!(selected.keys[0].id, "second");
    let selected = eligible_keys(&names, &devices, &mixed, None, Some("travel")).unwrap();
    assert_eq!(selected.route, Route::SecurityKey);
    assert_eq!(selected.keys[0].id, "first");
    assert!(eligible_keys(&names, &devices, &mixed, Some("travel"), Some("travel")).is_err());
    assert!(eligible_keys(&names, &devices, &[], None, None).is_err());
    let invalid = [
        FidoProvider::SecurityKey,
        FidoProvider::Browser {
            rp_id: "localhost".into(),
        },
    ];
    assert!(eligible_keys(&names, &devices, &invalid, Some("travel"), None).is_err());
}

#[test]
fn browser_confirmation_times_out_without_waiting_for_terminal() {
    use std::time::Duration;
    assert!(await_confirmation(Duration::from_secs(1), || true).is_ok());
    assert!(await_confirmation(Duration::from_secs(1), || false).is_err());
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let result = await_confirmation(Duration::from_millis(5), move || {
        blocked.recv().unwrap();
        true
    });
    release.send(()).unwrap();
    assert!(result.unwrap_err().to_string().contains("expired"));
}

#[test]
fn browser_enrolment_confirmation_must_match_exactly() {
    for valid in ["AB12\n", "AB12\r\n"] {
        assert!(read_confirmation(valid.as_bytes(), "AB12").is_ok());
    }
    for invalid in ["AB12", "ab12\n", " AB12\n", "AB12 \n", "\n", "", "wrong\n"] {
        assert!(read_confirmation(invalid.as_bytes(), "AB12").is_err());
    }
    assert!(read_confirmation("\n".as_bytes(), "").is_err());
    assert!(read_confirmation(format!("{}\n", "x".repeat(256)).as_bytes(), "AB12").is_err());
}

fn approval_operation(operation: &str, names: &[String], selected: Option<&str>) -> String {
    if operation.starts_with("Authorise adding FIDO2 credential ") {
        let eligible = match selected {
            Some(label) => label.to_owned(),
            None => names.join(", "),
        };
        // Leave room for the Profile operation in the desktop label limit.
        if eligible.len() > 160 {
            return format!(
                "{operation} using any of {} enrolled credentials",
                names.len()
            );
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
    let op = "Authorise adding FIDO2 credential backup";
    assert_eq!(
        approval_operation(op, &names, None),
        "Authorise adding FIDO2 credential backup using primary, travel"
    );
    assert_eq!(
        approval_operation(op, &names, Some("travel")),
        "Authorise adding FIDO2 credential backup using travel"
    );
    assert_eq!(
        approval_operation(op, &names[..1], None),
        "Authorise adding FIDO2 credential backup using primary"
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
    let eligible = eligible_keys(
        &info.names,
        &info.devices,
        &info.providers,
        selected,
        exclude,
    )?;
    let policy = info.policy.ok_or_else(|| cli_error("FIDO2 required"))?;
    if eligible.route != Route::SecurityKey && policy != FidoPolicy::Pin {
        return Err(cli_error("Passkeys require user verification."));
    }
    #[cfg(all(test, target_os = "linux"))]
    if crate::commands::hardware_fixture::active() {
        return crate::commands::hardware_fixture::response(&eligible.keys[0].id, &info.salt);
    }
    let target = lockbox
        .then(|| approval_target(operation == "create"))
        .transpose()?;
    let display = approval_operation(operation, &eligible.names, selected);
    let output = if eligible.route == Route::Platform {
        authenticator::platform_passkey::available()?;
        authenticator::desktop::confirm(
            name,
            &display,
            target.as_deref().unwrap_or("Profile protection"),
        )?;
        authenticator::platform_passkey::unlock(&info.salt, &eligible.keys)?
    } else if eligible.route == Route::Browser {
        authenticator::browser::unlock_with_browser(
            browser_choice::for_unlock(&eligible.keys)?,
            &info.salt,
            &eligible.keys,
            name,
            &display,
            target.as_deref(),
        ).inspect_err(|_| eprintln!("To change browser or use manual opening for this same passkey, run lbx vault profiles {name} fido2 browser LABEL."))?
    } else {
        request(name, &display, target.as_deref(), policy, |v| {
            authenticator::unlock_any(v, &info.salt, &eligible.keys)
        })?
    };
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
