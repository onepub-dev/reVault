//! Direct OS passkeys. A positive OS probe permits a trial only.
//! Registration commits only after two fresh, verified assertions agree.
use super::*;

#[cfg(not(windows))]
fn unsupported() -> Error {
    #[cfg(target_os="macos")]
    let message="Platform passkeys unavailable. macOS requires a signed app with an associated passkey domain.";
    #[cfg(not(target_os = "macos"))]
    let message = "Platform passkeys unavailable. No supported direct PRF backend on this OS.";
    Error::Parse(message)
}

pub fn available() -> Result<()> {
    #[cfg(windows)]
    {
        platform::available()
    }
    #[cfg(not(windows))]
    {
        Err(unsupported())
    }
}

#[cfg(windows)]
pub fn enrol(salt: &[u8; 32], existing: &[Credential]) -> Result<(Credential, Output)> {
    available()?;
    let ids = existing
        .iter()
        .map(|c| decode(&c.id))
        .collect::<Result<Vec<_>>>()?;
    let (id, key, output) = platform::enrol_platform(salt, &ids)?;
    Ok((
        Credential {
            id: STANDARD.encode(id),
            public_key: STANDARD.encode(key.as_cose_bytes()),
        },
        output,
    ))
}

#[cfg(windows)]
pub fn unlock(salt: &[u8; 32], credentials: &[Credential]) -> Result<Output> {
    available()?;
    platform::assert_platform(salt, &decode_allowed(credentials)?)
}

#[cfg(not(windows))]
pub fn enrol(_: &[u8; 32], _: &[Credential]) -> Result<(Credential, Output)> {
    Err(unsupported())
}
#[cfg(not(windows))]
pub fn unlock(_: &[u8; 32], _: &[Credential]) -> Result<Output> {
    Err(unsupported())
}

#[cfg(any(windows, test))]
pub(super) fn repeatable(first: Output, second: Output) -> Result<Output> {
    use subtle::ConstantTimeEq;
    if bool::from(first.ct_eq(&second[..]) & !first.ct_eq(&[0; 32])) {
        Ok(first)
    } else {
        Err(Error::Parse("Platform PRF output missing or inconsistent"))
    }
}

#[cfg(any(windows, test))]
pub(super) fn windows_error(status: i32) -> Error {
    Error::Parse(match status as u32 {
        0x80090036 | 0x800704c7 => "Windows WebAuthn cancelled by user",
        0x800705b4 => "Windows WebAuthn timed out",
        0x80070032 | 0x80090029 => "Windows WebAuthn operation or PRF unsupported",
        0x800704ec => "Windows WebAuthn disabled by policy",
        0x80070005 => "Windows WebAuthn access denied",
        _ => "Windows WebAuthn failed or credential unavailable",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_missing_or_unstable_platform_secrets() {
        let secret = |b| Zeroizing::new([b; 32]);
        assert!(repeatable(secret(1), secret(1)).is_ok());
        assert!(repeatable(secret(0), secret(0)).is_err());
        assert!(repeatable(secret(1), secret(2)).is_err());
    }
    #[test]
    fn distinguishes_platform_failures() {
        for (status, reason) in [
            (0x80090036u32, "cancelled"),
            (0x800704ec, "disabled"),
            (0x80070032, "unsupported"),
            (0x800705b4, "timed out"),
            (0, "unavailable"),
        ] {
            assert!(windows_error(status as i32).to_string().contains(reason));
        }
    }
    #[cfg(not(windows))]
    #[test]
    fn no_implicit_provider_on_unsupported_hosts() {
        assert!(available().is_err());
        assert!(enrol(&[0; 32], &[]).is_err());
        assert!(unlock(&[0; 32], &[]).is_err());
    }
}
