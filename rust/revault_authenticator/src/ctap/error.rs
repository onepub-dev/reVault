//! Typed errors for every CTAP status byte.

use core::fmt;
use std::{error::Error as StdError, io, result};

/// CTAP2 / CTAPHID status codes that callers might want to distinguish.
///
/// Anything besides PIN retry, credential probing, and timeout
/// handling collapses to [`CtapStatus::Other`] with the
/// raw byte.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CtapStatus {
    /// 0x00: success.
    Ok,
    /// 0x01: invalid command.
    InvalidCommand,
    /// 0x06: CTAPHID channel busy. Only ever arrives in a `CTAPHID_ERROR`
    /// frame (cmd=0xBF). Do not expect it inside a CBOR response.
    ChannelBusy,
    /// 0x11: CBOR map value had an unexpected major type.
    CborUnexpectedType,
    /// 0x12: CBOR parse failure.
    InvalidCbor,
    /// 0x13: required CBOR parameter was missing.
    MissingParameter,
    /// 0x27: operation denied (often "user touched cancel" or policy refusal).
    OperationDenied,
    /// 0x2D: in-flight operation was cancelled via `CTAPHID_CANCEL`.
    KeepaliveCancel,
    /// 0x2E: no credentials match the request.
    NoCredentials,
    /// 0x2F: user action timeout (no touch in time).
    UserActionTimeout,
    /// 0x31: PIN is invalid.
    PinInvalid,
    /// 0x32: PIN is blocked (all retries exhausted).
    PinBlocked,
    /// 0x33: pinUvAuthParam failed validation.
    PinAuthInvalid,
    /// 0x34: pinUvAuth blocked for this boot.
    PinAuthBlocked,
    /// 0x35: authenticator does not have a PIN set.
    PinNotSet,
    /// 0x36: PIN is required for this operation.
    PinRequired,
    /// 0x37: PIN policy violation (e.g. PIN too short).
    PinPolicyViolation,
    /// Any other CTAP byte.
    Other(u8),
}

impl CtapStatus {
    /// Build a status from a raw CTAP response byte.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Self {
        match byte {
            0x00 => Self::Ok,
            0x01 => Self::InvalidCommand,
            0x06 => Self::ChannelBusy,
            0x11 => Self::CborUnexpectedType,
            0x12 => Self::InvalidCbor,
            0x13 => Self::MissingParameter,
            0x27 => Self::OperationDenied,
            0x2D => Self::KeepaliveCancel,
            0x2E => Self::NoCredentials,
            0x2F => Self::UserActionTimeout,
            0x31 => Self::PinInvalid,
            0x32 => Self::PinBlocked,
            0x33 => Self::PinAuthInvalid,
            0x34 => Self::PinAuthBlocked,
            0x35 => Self::PinNotSet,
            0x36 => Self::PinRequired,
            0x37 => Self::PinPolicyViolation,
            other => Self::Other(other),
        }
    }

    /// Raw byte the authenticator sent on the wire.
    #[must_use]
    pub const fn as_byte(self) -> u8 {
        match self {
            Self::Ok => 0x00,
            Self::InvalidCommand => 0x01,
            Self::ChannelBusy => 0x06,
            Self::CborUnexpectedType => 0x11,
            Self::InvalidCbor => 0x12,
            Self::MissingParameter => 0x13,
            Self::OperationDenied => 0x27,
            Self::KeepaliveCancel => 0x2D,
            Self::NoCredentials => 0x2E,
            Self::UserActionTimeout => 0x2F,
            Self::PinInvalid => 0x31,
            Self::PinBlocked => 0x32,
            Self::PinAuthInvalid => 0x33,
            Self::PinAuthBlocked => 0x34,
            Self::PinNotSet => 0x35,
            Self::PinRequired => 0x36,
            Self::PinPolicyViolation => 0x37,
            Self::Other(byte) => byte,
        }
    }
}

impl From<u8> for CtapStatus {
    fn from(byte: u8) -> Self {
        Self::from_byte(byte)
    }
}

impl From<CtapStatus> for u8 {
    fn from(status: CtapStatus) -> Self {
        status.as_byte()
    }
}

impl fmt::Display for CtapStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::PinInvalid => "The security key rejected its FIDO2 PIN. Check the selected key and its PIN before trying again. Repeated failures can block the PIN.",
            Self::PinBlocked => "The security key’s FIDO2 PIN is blocked. Stop retrying and use another enrolled device or offline recovery.",
            Self::PinAuthBlocked => "The key temporarily blocked PIN verification. Disconnect and reconnect the key before using a known PIN.",
            Self::PinAuthInvalid => "The security key could not verify the PIN authorisation.",
            Self::PinNotSet => "Set a FIDO2 PIN on the security key before using it for verified access.",
            Self::PinRequired => "The security key requires its FIDO2 PIN.",
            Self::PinPolicyViolation => "The PIN does not meet the security key’s requirements.",
            Self::NoCredentials => "The selected security key has no matching credential.",
            Self::UserActionTimeout => "Timed out waiting for the security key.",
            Self::OperationDenied => "The security key denied the request.",
            Self::KeepaliveCancel => "Security key request cancelled. No approval was received.",
            _ => return write!(f, "CTAP status 0x{:02X}", self.as_byte()),
        };
        write!(f, "{message} (CTAP 0x{:02X})", self.as_byte())
    }
}

#[test]
fn terminal_device_failures_are_distinct() {
    for (code, reason) in [
        (0x27, "denied"),
        (0x2d, "cancelled"),
        (0x2e, "no matching"),
        (0x2f, "Timed out"),
        (0x31, "rejected"),
        (0x32, "blocked"),
        (0x34, "temporarily blocked"),
    ] {
        let status = CtapStatus::from_byte(code);
        assert_eq!(status.as_byte(), code);
        let message = Error::Ctap(status).to_string();
        assert!(
            message.contains(reason) && message.contains(&format!("0x{code:02X}")),
            "{message}"
        );
    }
}

#[test]
fn rejected_pin_explains_the_risk_and_keeps_the_status_code() {
    let message = Error::Ctap(CtapStatus::from_byte(0x31)).to_string();
    assert!(message.contains("FIDO2 PIN") && message.contains("block") && message.contains("0x31"));
    assert!(CtapStatus::from_byte(0x32)
        .to_string()
        .contains("is blocked"));
    assert_eq!(CtapStatus::from_byte(0xfe).to_string(), "CTAP status 0xFE");
}

/// Top-level error type.
#[derive(Debug)]
pub enum Error {
    /// The authenticator returned a non-success CTAP status.
    Ctap(CtapStatus),
    /// An hmac-secret extension was requested but the device didn't return one.
    MissingExtension(&'static str),
    /// The host couldn't reach the device (USB / HID I/O).
    Io(io::Error),
    /// HID error during enumeration or open.
    Hid(String),
    /// CBOR encoding/decoding failure.
    Cbor(String),
    /// PIN protocol step produced an unexpected result.
    Pin(&'static str),
    /// A response field had an unexpected type or shape.
    Parse(&'static str),
    /// Desktop consent or recovery setup could not complete.
    Desktop(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Ctap(ref status) => write!(f, "{status}"),
            Self::MissingExtension(name) => write!(f, "device omitted required extension: {name}"),
            Self::Io(ref err) => write!(f, "hid io: {err}"),
            Self::Hid(ref msg) => write!(f, "HID: {msg}"),
            Self::Cbor(ref msg) => write!(f, "cbor: {msg}"),
            Self::Pin(msg) => write!(f, "pin protocol: {msg}"),
            Self::Desktop(msg) => f.write_str(msg),
            Self::Parse(msg) => write!(f, "parse: {msg}"),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match *self {
            Self::Io(ref err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Crate-wide result alias.
pub type Result<T> = result::Result<T, Error>;
