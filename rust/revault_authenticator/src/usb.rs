use super::*;
use cmd::{
    get_assertion::HmacSecretRequest, make_credential::CredProtect, Authenticator,
    MakeCredentialOptions,
};

fn open(device: &device::DeviceInfo) -> Result<Authenticator> {
    let mut auth = Authenticator::open(device)?;
    let info = auth.info()?;
    if !info.hmac_secret() || !info.supports_pin_protocol_v1() {
        return Err(Error::Parse(
            "key needs hmac-secret and CTAP PIN protocol 1",
        ));
    }
    Ok(auth)
}

pub fn capabilities() -> Result<bool> {
    for device in devices()? {
        if let Ok(mut auth) = open(&device) {
            return Ok(auth.info()?.client_pin_set());
        }
    }
    Err(Error::Parse("no accessible compatible FIDO2 security key"))
}

fn choose(register: bool) -> Result<Authenticator> {
    use std::io::{IsTerminal, Write};
    let devices = devices()?;
    match &devices[..] {
        [] => {
            return Err(Error::Parse(
                "connect a USB FIDO2 key and check device permissions",
            ))
        }
        [only] => return open(only),
        _ => {}
    }
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    // CTAP 2.0 has no authenticatorSelection command. Offer an explicit
    // choice when the user has a terminal and a device lacks that command.
    if interactive
        && (register
            || devices.iter().any(|device| {
                open(device)
                    .and_then(|mut auth| {
                        Ok(!auth
                            .info()?
                            .versions
                            .iter()
                            .any(|v| matches!(v.as_str(), "FIDO_2_1" | "FIDO_2_2")))
                    })
                    .unwrap_or(false)
            }))
    {
        for (i, device) in devices.iter().enumerate() {
            eprintln!("{}  {}  {:?}", i + 1, describe(device), device.id);
        }
        eprint!("Choose the security key number: ");
        std::io::stderr().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        let key = line
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| devices.get(i))
            .ok_or(Error::Parse("invalid security key selection"))?;
        return open(key);
    }
    eprintln!("Touch the intended key to select it, then touch it again for the assertion.");
    let chosen = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for device in &devices {
            let chosen = &chosen;
            jobs.push(scope.spawn(move || {
                let auth = open(device).ok()?;
                auth.transport.select(chosen).ok()?;
                Some(auth)
            }));
        }
        jobs.into_iter().filter_map(|job|job.join().ok().flatten()).next()
            .ok_or(Error::Parse("no key selected. For keys without CTAP 2.1 selection, connect only the intended key"))
    })
}

fn pin(policy: Verification<'_>) -> Result<Option<&str>> {
    match policy {
        Verification::Touch => Ok(None),
        Verification::Verified(Some(value)) if !value.is_empty() => Ok(Some(value)),
        _ => Err(Error::Parse("FIDO2 PIN required")),
    }
}

pub(super) fn enrol(
    policy: Verification<'_>,
    salt: &[u8; 32],
    existing: &[Vec<u8>],
) -> Result<(Vec<u8>, CredentialPublicKey, Output)> {
    enrol_on(&mut choose(true)?, policy, salt, existing)
}

fn enrol_on(
    auth: &mut Authenticator,
    policy: Verification<'_>,
    salt: &[u8; 32],
    existing: &[Vec<u8>],
) -> Result<(Vec<u8>, CredentialPublicKey, Output)> {
    if auth
        .info()?
        .max_credential_count_in_list
        .is_some_and(|max| existing.len() > max as usize)
    {
        return Err(Error::Parse(
            "this key cannot check all existing credentials during registration",
        ));
    }
    let pin = pin(policy)?;
    let credential = auth.make_credential(
        RP,
        &rand::random(),
        &MakeCredentialOptions {
            pin,
            exclude: existing,
            cred_protect: pin.map(|_| CredProtect::Required),
            ..Default::default()
        },
    )?;
    check_auth_data(&credential.attestation.auth_data, pin.is_some())?;
    if pin.is_some() && credential.extensions.cred_protect != Some(3) {
        return Err(Error::Parse(
            "key did not enforce required user verification",
        ));
    }
    let pair = (credential.id, credential.public_key);
    let output = assert_with(auth, policy, salt, std::slice::from_ref(&pair))?;
    Ok((pair.0, pair.1, output))
}

pub(super) fn assert_key(
    policy: Verification<'_>,
    salt: &[u8; 32],
    allowed: &[Allowed],
) -> Result<Output> {
    assert_with(&mut choose(false)?, policy, salt, allowed)
}
pub(super) fn enrol_touch(
    verification: Verification<'_>,
    identity: Allowed,
    salt: &[u8; 32],
) -> Result<(Vec<u8>, CredentialPublicKey, Output)> {
    let mut auth = choose(true)?;
    assert_with(&mut auth, verification, &rand::random(), &[identity])?;
    enrol_on(&mut auth, Verification::Touch, salt, &[])
}

fn assert_with(
    auth: &mut Authenticator,
    policy: Verification<'_>,
    salt: &[u8; 32],
    allowed: &[Allowed],
) -> Result<Output> {
    if auth
        .info()?
        .max_credential_count_in_list
        .is_some_and(|max| allowed.len() > max as usize)
    {
        return Err(Error::Parse(
            "key credential list limit exceeded. Select one with --authorise-with NAME",
        ));
    }
    // WebAuthn PRF domain separation. Windows applies this internally.
    let salt = Sha256::new()
        .chain_update(b"WebAuthn PRF\0")
        .chain_update(salt)
        .finalize()
        .into();
    let result = auth.get_hmac_secret(&HmacSecretRequest {
        rp_id: RP,
        client_data_hash: &rand::random(),
        allowed,
        salt: &salt,
        salt2: None,
        pin: pin(policy)?,
        request_cred_blob: false,
    })?;
    Ok(Zeroizing::new(result.secret.0))
}
