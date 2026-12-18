//! Public-facing command API. Submodules carry the wire encoding/parsing.

use zeroize::ZeroizeOnDrop;

use crate::{
    cmd::{
        get_assertion::{AssertionOptions, HmacSecretRequest, HmacSecretResponse},
        make_credential::{CredProtect, Credential},
    },
    device::DeviceInfo,
    error::Result,
    hid::Transport,
    pin,
};

pub mod get_assertion;
pub mod get_info;

pub mod make_credential;

/// COSE algorithms this crate will ask the authenticator for.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Algorithm {
    /// ECDSA P-256 / SHA-256, COSE `-7`.
    Es256,
}

impl Algorithm {
    /// Wire-level COSE algorithm identifier.
    #[must_use]
    pub const fn cose_id(self) -> i32 {
        match self {
            Self::Es256 => -7,
        }
    }
}

impl From<Algorithm> for i32 {
    fn from(alg: Algorithm) -> Self {
        alg.cose_id()
    }
}

/// Parsed `authenticatorGetInfo` response.
///
/// Fields mirror the CTAP2.1 spec; absent values are `None`/empty.
#[derive(Clone, Debug, Default)]
pub struct AuthenticatorInfo {
    /// `versions` (0x01) — protocol versions, e.g. `"FIDO_2_0"`, `"FIDO_2_1"`.
    pub versions: Vec<String>,
    /// `extensions` (0x02) — extension names the device understands.
    pub extensions: Vec<String>,
    /// `aaguid` (0x03) — 16-byte authenticator model identifier.
    pub aaguid: [u8; 16],
    /// `options` (0x04) — capability flags such as `rk`, `up`, `uv`, `plat`,
    /// `clientPin`. Missing keys mean the option isn't supported.
    pub options: Vec<(String, bool)>,
    /// `maxMsgSize` (0x05).
    pub max_msg_size: Option<u32>,
    /// `pinProtocols` (0x06) — PIN protocol versions supported, ordered by
    /// device preference. Empty if `clientPin` is unsupported.
    pub pin_protocols: Vec<u8>,
    /// `maxCredentialCountInList` (0x07).
    pub max_credential_count_in_list: Option<u32>,
    /// `maxCredentialIdLength` (0x08).
    pub max_credential_id_length: Option<u32>,
    /// `transports` (0x09) — `"usb"`, `"nfc"`, `"ble"`, `"internal"`.
    pub transports: Vec<String>,
    /// `algorithms` (0x0A) — COSE algorithm ids the device will sign with.
    pub algorithms: Vec<i32>,
    /// `maxSerializedLargeBlobArray` (0x0B).
    pub max_serialized_large_blob_array: Option<u32>,
    /// `forcePINChange` (0x0C).
    pub force_pin_change: bool,
    /// `minPINLength` (0x0D).
    pub min_pin_length: Option<u32>,
    /// `firmwareVersion` (0x0E).
    pub firmware_version: Option<u32>,
    /// `maxCredBlobLength` (0x0F).
    pub max_cred_blob_length: Option<u32>,
    /// `maxRPIDsForSetMinPINLength` (0x10).
    pub max_rp_ids_for_set_min_pin_length: Option<u32>,
    /// `preferredPlatformUvAttempts` (0x11).
    pub preferred_platform_uv_attempts: Option<u32>,
    /// `uvModality` (0x12).
    pub uv_modality: Option<u32>,
    /// `remainingDiscoverableCredentials` (0x14).
    pub remaining_discoverable_credentials: Option<u32>,
}

/// `authenticatorGetInfo` option ids the crate reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InfoOption {
    /// `clientPin`: a PIN is set.
    ClientPin,
    /// `uv`: built-in user verification, such as a fingerprint sensor, is
    /// configured.
    Uv,
    /// `alwaysUv`: every operation requires user verification.
    AlwaysUv,
    /// `credMgmt`: credential management is supported.
    CredMgmt,
}

impl InfoOption {
    const fn id(self) -> &'static str {
        match self {
            Self::ClientPin => "clientPin",
            Self::Uv => "uv",
            Self::AlwaysUv => "alwaysUv",
            Self::CredMgmt => "credMgmt",
        }
    }
}

impl AuthenticatorInfo {
    /// Read an option, returning `None` if the device didn't advertise it.
    #[must_use]
    pub fn option(&self, option: InfoOption) -> Option<bool> {
        let id = option.id();
        self.options
            .iter()
            .find_map(|&(ref stored_key, value)| (stored_key == id).then_some(value))
    }

    /// True iff a client PIN is currently set on the device.
    #[must_use]
    pub fn client_pin_set(&self) -> bool {
        self.option(InfoOption::ClientPin).unwrap_or(false)
    }

    /// True iff the device advertises the `hmac-secret` extension.
    #[must_use]
    pub fn hmac_secret(&self) -> bool {
        self.extensions.iter().any(|name| name == "hmac-secret")
    }

    /// True iff the device accepts PIN protocol v1 commands. CTAP2.0 devices
    /// that don't advertise `pinProtocols` are treated as v1.
    #[must_use]
    pub fn supports_pin_protocol_v1(&self) -> bool {
        self.pin_protocols.is_empty() || self.pin_protocols.contains(&1)
    }

    /// True iff the device advertises PIN protocol v2. The crate does not
    /// implement v2 yet; this is exposed so callers can detect v2-only
    /// devices and fail early rather than time out on a v1 exchange.
    #[must_use]
    pub fn supports_pin_protocol_v2(&self) -> bool {
        self.pin_protocols.contains(&2)
    }
}

/// Options for [`Authenticator::make_credential`].
#[derive(Clone, Debug)]
pub struct MakeCredentialOptions<'a> {
    /// Algorithm to request.
    pub algorithm: Algorithm,
    pub exclude: &'a [Vec<u8>],
    /// `None` disables UV too. UV-scoped hmac-secret outputs would break
    /// interop with the Go `age-plugin-fido2-hmac`.
    pub pin: Option<&'a str>,
    /// Ask the device to create a resident (discoverable) credential.
    pub resident_key: bool,
    /// `credProtect` policy level to apply to the credential. `None`
    /// leaves the device's default in place.
    pub cred_protect: Option<CredProtect>,
    /// Up to 32 bytes of arbitrary data to store on the device alongside
    /// the credential. Retrievable on every assertion without a second
    /// touch.
    pub cred_blob: Option<&'a [u8]>,
    /// Request the per-credential large-blob key from the device. Returned
    /// in [`Credential::large_blob_key`] when the device supports the
    /// extension.
    pub large_blob_key: bool,
    /// Ask the device to report its current `minPinLength` value in the
    /// extensions echo.
    pub min_pin_length: bool,
}

impl Default for MakeCredentialOptions<'_> {
    fn default() -> Self {
        Self {
            algorithm: Algorithm::Es256,
            exclude: &[],
            pin: None,
            resident_key: false,
            cred_protect: None,
            cred_blob: None,
            large_blob_key: false,
            min_pin_length: false,
        }
    }
}

/// 32-byte hmac-secret output.
#[derive(ZeroizeOnDrop)]
pub struct HmacSecret(pub [u8; 32]);

/// Open CTAP2 authenticator handle.
pub struct Authenticator {
    pub(crate) transport: Transport,
    pub(crate) info: Option<AuthenticatorInfo>,
}

impl Authenticator {
    /// Open a device returned by
    /// the USB device selector. Runs `CTAPHID_INIT`
    /// to allocate a channel id.
    ///
    /// # Errors
    ///
    /// [`Error::Hid`] if `HID` can't open the path, [`Error::Parse`] if
    /// the INIT response is malformed.
    pub fn open(info: &DeviceInfo) -> Result<Self> {
        let transport = Transport::open(info)?;
        Ok(Self {
            transport,
            info: None,
        })
    }

    /// Borrow the underlying [`Transport`] for raw CTAPHID exchanges.
    pub const fn transport_mut(&mut self) -> &mut Transport {
        &mut self.transport
    }

    /// Firmware version reported in the `CTAPHID_INIT` response that ran
    /// during [`Self::open`]. Tuple is `(major, minor, build)`.
    #[must_use]
    pub const fn firmware_version(&self) -> (u8, u8, u8) {
        self.transport.firmware_version()
    }

    /// Cached `authenticatorGetInfo`, fetched on first call.
    ///
    /// # Errors
    ///
    /// Whatever [`get_info::call`] propagates: [`Error::Ctap`],
    /// [`Error::Hid`], [`Error::Cbor`].
    pub fn info(&mut self) -> Result<&AuthenticatorInfo> {
        if let Some(ref info) = self.info {
            return Ok(info);
        }
        let fresh = get_info::call(&mut self.transport)?;
        Ok(self.info.insert(fresh))
    }

    /// Create a non-discoverable credential bound to `hmac-secret`.
    /// Returns the credential id and public key. Persist both: the public
    /// key is required to verify assertion signatures via
    /// [`Self::get_hmac_secret`].
    ///
    /// # Errors
    ///
    /// PIN/touch/policy failures from CTAP, plus the transport and CBOR
    /// errors from the lower layers.
    pub fn make_credential(
        &mut self,
        rp_id: &str,
        client_data_hash: &[u8; 32],
        opts: &MakeCredentialOptions<'_>,
    ) -> Result<Credential> {
        make_credential::call(&mut self.transport, rp_id, client_data_hash, opts)
    }

    /// Remaining PIN attempts. Does not consume one.
    ///
    /// # Errors
    ///
    /// [`Error::Ctap`] if the device rejects `clientPIN.getPinRetries`, or
    /// [`Error::Pin`] if the response is missing the retry count.
    pub fn pin_retries(&mut self) -> Result<u8> {
        pin::get_pin_retries(&mut self.transport)
    }

    /// Return the 32-byte `hmac-secret` output(s) for the given request.
    /// When `req.salt2` is `Some`, the second slot of the returned tuple
    /// holds the second output. When `None`, the second slot is `None`.
    ///
    /// # Errors
    ///
    /// Same as [`Self::make_credential`], plus
    /// [`CtapStatus::NoCredentials`](crate::CtapStatus::NoCredentials)
    /// when `the allow list` is unknown to the device, and
    /// [`Error::MissingExtension`] when a salt2 was requested but the
    /// device returned a single-output response.
    pub fn get_hmac_secret(&mut self, req: &HmacSecretRequest<'_>) -> Result<HmacSecretResponse> {
        // YubiKey Bio 5.8 with alwaysUv returns 0x27 to a PIN-less hmac-secret
        // assertion that omits `uv`.
        let info = self.info()?;
        let options = AssertionOptions {
            up: true,
            uv: req.pin.is_none()
                && info.option(InfoOption::AlwaysUv) == Some(true)
                && info.option(InfoOption::Uv) == Some(true),
        };
        get_assertion::call_hmac_secret(&mut self.transport, req, options)
    }
}
