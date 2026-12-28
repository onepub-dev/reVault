//! Loopback-only WebAuthn PRF. The browser is a trusted local intermediary,
//! never a remote authentication service. A verified assertion is required
//! before returning any PRF output; the encrypted Profile checks the secret.
mod launcher;
use crate::{cbor, cose::CredentialPublicKey, Credential, Error, Output, Result};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as URL64},
    Engine as _,
};
use ciborium::Value;
pub use launcher::Browser;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq as _;
use zeroize::{Zeroize, Zeroizing};

/// Stable, product-specific WebAuthn relying-party ID. Never use shared localhost.
pub const RP_ID: &str = "revault.localhost";
const TIMEOUT: Duration = Duration::from_secs(180);
const PAIR_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_PAIR_ATTEMPTS: usize = 4;
const MAX_PAIR_BODY: usize = 256;
const PAIR_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const PAIR_LEN: usize = 16;
const MAX_HEADERS: usize = 8192;
const MAX_BODY: usize = 24 * 1024;
const MAX_REQUESTS: usize = 64;
const MAX_CREDENTIAL: usize = 1024;
const MAX_BINARY: usize = 8192;
const PAGE: &str = include_str!("browser_page.js");
const REJECTED: &str = "browser passkey request rejected";

fn invalid() -> Error {
    Error::Parse(REJECTED)
}
fn timed_out() -> Error {
    Error::Desktop("Browser passkey approval timed out; no credential accepted.")
}
fn cancelled() -> Error {
    Error::Desktop("Browser passkey approval cancelled.")
}
fn random() -> [u8; 32] {
    rand::random()
}
fn token() -> Zeroizing<String> {
    let bytes = Zeroizing::new(random());
    Zeroizing::new(URL64.encode(bytes.as_slice()))
}
fn decode(text: &str, max: usize) -> Result<Vec<u8>> {
    if text.is_empty() || text.len() > max.div_ceil(3) * 4 {
        return Err(invalid());
    }
    let bytes = URL64.decode(text).map_err(|_| invalid())?;
    if bytes.is_empty() || bytes.len() > max || URL64.encode(&bytes) != text {
        return Err(invalid());
    }
    Ok(bytes)
}
fn stored_id(text: &str) -> Result<Vec<u8>> {
    if text.len() > MAX_CREDENTIAL.div_ceil(3) * 4 {
        return Err(invalid());
    }
    let id = STANDARD.decode(text).map_err(|_| invalid())?;
    if id.is_empty() || id.len() > MAX_CREDENTIAL || STANDARD.encode(&id) != text {
        return Err(invalid());
    }
    Ok(id)
}
fn stored_key(text: &str) -> Result<CredentialPublicKey> {
    if text.len() > MAX_BINARY.div_ceil(3) * 4 {
        return Err(invalid());
    }
    CredentialPublicKey::from_cose_bytes(STANDARD.decode(text).map_err(|_| invalid())?)
        .map_err(|_| invalid())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientData<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    challenge: &'a str,
    origin: &'a str,
    cross_origin: bool,
    #[serde(default, deserialize_with = "reject_top_origin")]
    top_origin: Option<&'a str>,
}
fn reject_top_origin<'de, D: serde::Deserializer<'de>>(
    _value: D,
) -> std::result::Result<Option<&'de str>, D::Error> {
    Err(serde::de::Error::custom(
        "cross-origin WebAuthn data is not accepted",
    ))
}
fn check_client_data(bytes: &[u8], kind: &str, challenge: &[u8; 32], origin: &str) -> Result<()> {
    let client: ClientData<'_> = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if client.kind != kind
        || client.origin != origin
        || client.cross_origin
        || client.top_origin.is_some()
        || decode(client.challenge, 32)?.as_slice() != challenge
    {
        return Err(invalid());
    }
    Ok(())
}

fn check_auth_data(bytes: &[u8], attested: bool) -> Result<u8> {
    if bytes.len() < 37 || bytes[..32] != Sha256::digest(RP_ID.as_bytes()).as_slice()[..] {
        return Err(invalid());
    }
    let flags = bytes[32];
    // UP + UV are required regardless of provider. BS without BE is invalid.
    // Attested credential data is present only in registration.
    if flags & 0x05 != 0x05
        || flags & 0x22 != 0
        || (flags & 0x10 != 0 && flags & 0x08 == 0)
        || (flags & 0x40 != 0) != attested
    {
        return Err(invalid());
    }
    Ok(flags)
}
fn extensions(bytes: &[u8], offset: usize, flags: u8) -> Result<()> {
    if offset > bytes.len() {
        return Err(invalid());
    }
    if flags & 0x80 == 0 {
        if offset != bytes.len() {
            return Err(invalid());
        }
    } else if !matches!(
        cbor::decode(&bytes[offset..]).map_err(|_| invalid())?,
        Value::Map(_)
    ) {
        return Err(invalid());
    }
    Ok(())
}
fn check_registration(
    id: &[u8],
    client_data: &[u8],
    attestation: &[u8],
    prf_enabled: bool,
    challenge: &[u8; 32],
    origin: &str,
) -> Result<CredentialPublicKey> {
    if !prf_enabled {
        return Err(Error::MissingExtension("WebAuthn PRF"));
    }
    check_client_data(client_data, "webauthn.create", challenge, origin)?;
    // The requested attestation mode is none; no hardware provenance claim.
    let Value::Map(map) = cbor::decode(attestation).map_err(|_| invalid())? else {
        return Err(invalid());
    };
    let mut fmt = None;
    let mut statement = None;
    let mut auth_data = None;
    for (key, value) in &map {
        let slot = match key.as_text() {
            Some("fmt") => &mut fmt,
            Some("attStmt") => &mut statement,
            Some("authData") => &mut auth_data,
            _ => return Err(invalid()),
        };
        if slot.replace(value).is_some() {
            return Err(invalid());
        }
    }
    if fmt.and_then(Value::as_text) != Some("none")
        || !statement.and_then(Value::as_map).is_some_and(Vec::is_empty)
    {
        return Err(invalid());
    }
    let auth = auth_data.and_then(Value::as_bytes).ok_or_else(invalid)?;
    let flags = check_auth_data(auth, true)?;
    if auth.len() < 55 {
        return Err(invalid());
    }
    let n = usize::from(u16::from_be_bytes([auth[53], auth[54]]));
    let offset = 55usize.checked_add(n).ok_or_else(invalid)?;
    if n == 0 || n > MAX_CREDENTIAL || auth.get(55..offset) != Some(id) {
        return Err(invalid());
    }
    let (key, end) = crate::cose::parse_authdata_pubkey(auth, offset).map_err(|_| invalid())?;
    extensions(auth, end, flags)?;
    Ok(key)
}

struct Allowed {
    id: Vec<u8>,
    key: CredentialPublicKey,
}
fn allowed(credentials: &[Credential]) -> Result<Vec<Allowed>> {
    let mut rows: Vec<Allowed> = Vec::new();
    for c in credentials {
        let id = stored_id(&c.id)?;
        if rows.iter().any(|a| a.id == id) {
            return Err(invalid());
        }
        rows.push(Allowed {
            id,
            key: stored_key(&c.public_key)?,
        });
    }
    Ok(rows)
}
struct AssertionInput<'a> {
    id: &'a [u8],
    client_data: &'a [u8],
    auth: &'a [u8],
    sig: &'a [u8],
    prf: &'a str,
}

fn check_assertion(
    allowed: &[Allowed],
    assertion: AssertionInput<'_>,
    challenge: &[u8; 32],
    origin: &str,
) -> Result<Output> {
    let AssertionInput {
        id,
        client_data,
        auth,
        sig,
        prf,
    } = assertion;
    check_client_data(client_data, "webauthn.get", challenge, origin)?;
    let flags = check_auth_data(auth, false)?;
    extensions(auth, 37, flags)?;
    let selected = allowed.iter().find(|a| a.id == id).ok_or_else(invalid)?;
    let mut signed = auth.to_vec();
    signed.extend_from_slice(&Sha256::digest(client_data));
    selected.key.verify(&signed, sig).map_err(|_| invalid())?;
    // Decode directly into a fixed, zeroizing buffer. The browser's PRF
    // extension result is client-side (not itself signed); the local browser
    // is trusted, and the encrypted Profile confirms the actual secret.
    let mut output = Zeroizing::new([0u8; 32]);
    if prf.len() != 43
        || URL64
            .decode_slice(prf, &mut *output)
            .map_err(|_| invalid())?
            != 32
    {
        return Err(Error::MissingExtension("32-byte WebAuthn PRF"));
    }
    // Require canonical encoding without making an extra ordinary String copy.
    let encoded = Zeroizing::new(URL64.encode(output.as_slice()));
    if encoded.as_str() != prf {
        return Err(invalid());
    }
    Ok(output)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Post<'a> {
    Register {
        id: &'a str,
        #[serde(rename = "clientData")]
        client_data: &'a str,
        attestation: &'a str,
        #[serde(rename = "prfEnabled")]
        prf_enabled: bool,
    },
    Assert {
        id: &'a str,
        #[serde(rename = "clientData")]
        client_data: &'a str,
        #[serde(rename = "authData")]
        auth_data: &'a str,
        signature: &'a str,
        prf: &'a str,
    },
    Cancel,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Config<'a> {
    origin: &'a str,
    rp: &'static str,
    profile: &'a str,
    operation: &'a str,
    target: Option<&'a str>,
    ancestry: &'a str,
    enrol: bool,
    ids: Vec<String>,
    challenge: String,
    salt: String,
    user_id: String,
    token: &'a str,
}
#[derive(Serialize)]
struct RegisterReply<'a> {
    token: &'a str,
    challenge: String,
    id: String,
}
#[derive(Serialize)]
struct FinalReply<'a> {
    confirmation: Option<&'a str>,
}

struct Session<'a> {
    salt: &'a [u8; 32],
    profile: &'a str,
    operation: &'a str,
    target: Option<&'a str>,
    ancestry: String,
    enrol: bool,
    token: Zeroizing<String>,
    challenge: [u8; 32],
    allowed: Vec<Allowed>,
    excludes: Vec<Vec<u8>>,
    registered: Option<Credential>,
    paired: bool,
}
struct Completion {
    credential: Option<Credential>,
    output: Output,
    confirmation: Option<String>,
}
enum Step {
    Registered,
    Completed(Completion),
    Cancelled,
}
impl<'a> Session<'a> {
    fn new(
        salt: &'a [u8; 32],
        credentials: &[Credential],
        profile: &'a str,
        operation: &'a str,
        target: Option<&'a str>,
        enrol: bool,
    ) -> Result<Self> {
        let display_safe = |s: &str, max: usize| {
            !s.is_empty() && s.len() <= max && !s.chars().any(|c| {
                c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')
            })
        };
        if !display_safe(profile, 256)
            || !display_safe(operation, 1024)
            || target.is_some_and(|t| !display_safe(t, 4096))
            || credentials.len() > 64
        {
            return Err(invalid());
        }
        let (allowed, excludes) = if enrol {
            let ids = credentials
                .iter()
                .map(|c| stored_id(&c.id))
                .collect::<Result<Vec<_>>>()?;
            if ids.iter().enumerate().any(|(i, id)| ids[..i].contains(id)) {
                return Err(invalid());
            }
            (Vec::new(), ids)
        } else {
            if credentials.is_empty() {
                return Err(invalid());
            }
            (allowed(credentials)?, Vec::new())
        };
        Ok(Self {
            salt,
            profile,
            operation,
            target,
            // Preserve the native consent model: show verified OS process
            // metadata, deny if the parent process cannot be identified.
            ancestry: crate::desktop::ancestry()?,
            enrol,
            token: Zeroizing::new(String::new()),
            challenge: [0; 32],
            allowed,
            excludes,
            registered: None,
            paired: false,
        })
    }
    /// Only called after the one-time native pairing code is verified.
    fn pair(&mut self, origin: &str) -> Result<Zeroizing<String>> {
        if self.paired {
            return Err(invalid());
        }
        self.paired = true;
        self.token = token();
        self.challenge = random();
        let ids = if self.enrol {
            self.excludes.iter().map(|id| URL64.encode(id)).collect()
        } else {
            self.allowed.iter().map(|a| URL64.encode(&a.id)).collect()
        };
        let config = Config {
            origin,
            rp: RP_ID,
            profile: self.profile,
            operation: self.operation,
            target: self.target,
            ancestry: &self.ancestry,
            enrol: self.enrol,
            ids,
            challenge: URL64.encode(self.challenge),
            salt: URL64.encode(self.salt),
            user_id: URL64.encode(random()),
            token: self.token.as_str(),
        };
        // The response is JSON (not executable script); JS uses textContent.
        Ok(Zeroizing::new(
            serde_json::to_string(&config).map_err(|_| invalid())?,
        ))
    }
    fn accept(&mut self, post: Post<'_>, origin: &str) -> Result<Step> {
        if !self.paired || self.token.is_empty() {
            return Err(invalid());
        }
        // The authenticated step token is single-use even if verification fails.
        self.token.zeroize();
        match post {
            Post::Cancel => Ok(Step::Cancelled),
            Post::Register {
                id,
                client_data,
                attestation,
                prf_enabled,
            } if self.enrol && self.registered.is_none() => {
                let id = decode(id, MAX_CREDENTIAL)?;
                if self.excludes.contains(&id) {
                    return Err(invalid());
                }
                let key = check_registration(
                    &id,
                    &decode(client_data, MAX_BINARY)?,
                    &decode(attestation, MAX_BINARY)?,
                    prf_enabled,
                    &self.challenge,
                    origin,
                )?;
                self.registered = Some(Credential {
                    id: STANDARD.encode(&id),
                    public_key: STANDARD.encode(key.as_cose_bytes()),
                });
                self.allowed = vec![Allowed { id, key }];
                self.token = token();
                self.challenge = random();
                Ok(Step::Registered)
            }
            Post::Assert {
                id,
                client_data,
                auth_data,
                signature,
                prf,
            } if !self.enrol || self.registered.is_some() => {
                let output = check_assertion(
                    &self.allowed,
                    AssertionInput {
                        id: &decode(id, MAX_CREDENTIAL)?,
                        client_data: &decode(client_data, MAX_BINARY)?,
                        auth: &decode(auth_data, MAX_BINARY)?,
                        sig: &decode(signature, 128)?,
                        prf,
                    },
                    &self.challenge,
                    origin,
                )?;
                // Public short matching code, not a credential/PRF, shown only
                // after the verified enrolment; CLI requires the user to type it.
                let confirmation = self.enrol.then(|| format!("{:08X}", rand::random::<u32>()));
                Ok(Step::Completed(Completion {
                    credential: self.registered.take(),
                    output,
                    confirmation,
                }))
            }
            _ => Err(invalid()),
        }
    }
}

/// Nothing in this generic page identifies a Profile, command, credential,
/// salt, challenge, or authorises a callback. Any loopback TCP client may
/// fetch it; only the one-time code shown by the native user interaction
/// can unlock the actual browser ceremony.
fn pairing_page(nonce: &str) -> String {
    format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8">
<title>reVault browser passkey</title><h1>reVault browser approval</h1>
<section id="pairing"><p>Enter the one-time pairing code shown by the reVault terminal or native dialog you just initiated. Never enter a Vault password, recovery code or passkey PIN here.</p>
<label for="pair-code">Pairing code</label>
<input id="pair-code" type="password" autocomplete="off" autocapitalize="none" spellcheck="false" maxlength="16">
<button id="pair">Pair</button></section>
<section id="approval" hidden><p id="description"></p>
<p>Calling processes (nearest first):</p><pre id="ancestry"></pre>
<p>Only approve an operation you started in reVault. This page is local to your computer.
Your chosen browser or passkey provider may synchronise credentials;
a browser passkey is not proof of an independent physical security key.</p>
<button id="approve" disabled>Approve</button></section>
<p id="status">Pair this browser with the local reVault request.</p><button id="cancel">Cancel</button>
<script nonce="{nonce}">{PAGE}</script></html>"#
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairRequest<'a> {
    code: &'a str,
}

struct Pairing {
    code: Zeroizing<String>,
    attempts: usize,
    consumed: bool,
}
impl Pairing {
    fn new() -> Self {
        // 16 uniformly sampled, unambiguous base32 characters = 80 bits.
        // With at most four online guesses and a 90-second pairing window,
        // this is high entropy without requiring a long case-sensitive code.
        let random = Zeroizing::new(rand::random::<[u8; PAIR_LEN]>());
        let mut code = Zeroizing::new(String::with_capacity(PAIR_LEN));
        for byte in random.iter() {
            code.push(char::from(PAIR_ALPHABET[usize::from(*byte & 31)]));
        }
        Self {
            code,
            attempts: 0,
            consumed: false,
        }
    }
    fn verify(&mut self, body: &[u8]) -> bool {
        if self.consumed || self.attempts >= MAX_PAIR_ATTEMPTS {
            return false;
        }
        self.attempts += 1;
        let Ok(request) = serde_json::from_slice::<PairRequest<'_>>(body) else {
            return false;
        };
        let same = request.code.len() == self.code.len()
            && bool::from(request.code.as_bytes().ct_eq(self.code.as_bytes()));
        if same {
            // Consume the code before creating any request authority.
            self.code.zeroize();
            self.consumed = true;
        }
        same
    }
    fn exhausted(&self) -> bool {
        self.attempts >= MAX_PAIR_ATTEMPTS
    }
}

struct Request<'a> {
    line: &'a str,
    host: Option<&'a str>,
    origin: Option<&'a str>,
    content_type: Option<&'a str>,
    content_len: Option<usize>,
    token: Option<&'a str>,
    fetch_site: Option<&'a str>,
    fetch_mode: Option<&'a str>,
    fetch_dest: Option<&'a str>,
    body: &'a [u8],
}
fn once<'a>(slot: &mut Option<&'a str>, v: &'a str) -> Result<()> {
    if slot.replace(v).is_some() {
        Err(invalid())
    } else {
        Ok(())
    }
}
fn head_end(data: &[u8]) -> Option<usize> {
    data.windows(4)
        .position(|x| x == b"\r\n\r\n")
        .map(|p| p + 4)
}
impl<'a> Request<'a> {
    fn parse(data: &'a [u8], end: usize) -> Result<Self> {
        if end > MAX_HEADERS {
            return Err(invalid());
        }
        let head = std::str::from_utf8(&data[..end - 4]).map_err(|_| invalid())?;
        let mut lines = head.split("\r\n");
        let mut r = Self {
            line: lines.next().ok_or_else(invalid)?,
            host: None,
            origin: None,
            content_type: None,
            content_len: None,
            token: None,
            fetch_site: None,
            fetch_mode: None,
            fetch_dest: None,
            body: &data[end..],
        };
        for line in lines {
            let (k, v) = line.split_once(':').ok_or_else(invalid)?;
            if k.is_empty()
                || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                || v.bytes().any(|b| b < 32 && b != b'\t' || b == 127)
            {
                return Err(invalid());
            }
            let v = v.trim_matches([' ', '\t']);
            if k.eq_ignore_ascii_case("host") {
                once(&mut r.host, v)?
            } else if k.eq_ignore_ascii_case("origin") {
                once(&mut r.origin, v)?
            } else if k.eq_ignore_ascii_case("content-type") {
                once(&mut r.content_type, v)?
            } else if k.eq_ignore_ascii_case("x-revault-token") {
                once(&mut r.token, v)?
            } else if k.eq_ignore_ascii_case("sec-fetch-site") {
                once(&mut r.fetch_site, v)?
            } else if k.eq_ignore_ascii_case("sec-fetch-mode") {
                once(&mut r.fetch_mode, v)?
            } else if k.eq_ignore_ascii_case("sec-fetch-dest") {
                once(&mut r.fetch_dest, v)?
            } else if k.eq_ignore_ascii_case("transfer-encoding")
                || k.eq_ignore_ascii_case("expect")
            {
                return Err(invalid());
            } else if k.eq_ignore_ascii_case("content-length") {
                if r.content_len.is_some() || v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(invalid());
                }
                let n = v.parse::<usize>().map_err(|_| invalid())?;
                if n > MAX_BODY {
                    return Err(invalid());
                }
                r.content_len = Some(n);
            }
        }
        Ok(r)
    }
}
fn read_request(
    stream: &mut TcpStream,
    deadline: Instant,
    stop: &AtomicBool,
) -> Result<Zeroizing<Vec<u8>>> {
    let mut data = Zeroizing::new(Vec::with_capacity(MAX_HEADERS + MAX_BODY));
    let mut buf = Zeroizing::new([0u8; 2048]);
    let mut target = None;
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(cancelled());
        }

        if let Some(end) = target {
            if data.len() == end {
                return Ok(data);
            }
            if data.len() > end {
                return Err(invalid());
            }
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(timed_out)?;
        stream.set_read_timeout(Some(remaining.min(Duration::from_secs(2))))?;
        let n = stream.read(&mut *buf)?;
        if n == 0 {
            return Err(invalid());
        }
        if data
            .len()
            .checked_add(n)
            .is_none_or(|len| len > MAX_HEADERS + MAX_BODY)
        {
            return Err(invalid());
        }
        data.extend_from_slice(&buf[..n]);
        if target.is_none() {
            if let Some(end) = head_end(&data) {
                let r = Request::parse(&data, end)?;
                target = Some(end + r.content_len.unwrap_or(0));
            } else if data.len() >= MAX_HEADERS {
                return Err(invalid());
            }
        }
    }
}
fn response(
    stream: &mut TcpStream,
    status: &str,
    kind: &str,
    body: &[u8],
    nonce: &str,
) -> Result<()> {
    let header=format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nPragma: no-cache\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nCross-Origin-Opener-Policy: same-origin\r\nPermissions-Policy: publickey-credentials-create=(self), publickey-credentials-get=(self)\r\nContent-Security-Policy: default-src 'none'; script-src 'nonce-{nonce}'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\r\n",body.len());
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}
fn reject(stream: &mut TcpStream, nonce: &str) {
    let _ = response(
        stream,
        "403 Forbidden",
        "text/plain; charset=utf-8",
        b"Request rejected.",
        nonce,
    );
}
fn valid_get(r: &Request<'_>, host: &str) -> bool {
    r.line == "GET / HTTP/1.1"
        && r.host == Some(host)
        && r.origin.is_none()
        && r.body.is_empty()
        && r.token.is_none()
        && r.fetch_site == Some("none")
        && r.fetch_mode == Some("navigate")
        && r.fetch_dest == Some("document")
}
fn same_origin_post(r: &Request<'_>, host: &str, origin: &str) -> bool {
    r.host == Some(host)
        && r.origin == Some(origin)
        && r.content_type == Some("application/json")
        && r.fetch_site == Some("same-origin")
        && r.fetch_mode == Some("same-origin")
        && r.fetch_dest == Some("empty")
        && r.content_len.is_some_and(|n| n != 0 && n == r.body.len())
}
fn valid_pair(r: &Request<'_>, host: &str, origin: &str) -> bool {
    r.line == "POST /pair HTTP/1.1"
        && same_origin_post(r, host, origin)
        && r.token.is_none()
        && r.body.len() <= MAX_PAIR_BODY
}
fn valid_post(r: &Request<'_>, host: &str, origin: &str, token: &str) -> bool {
    r.line == "POST /result HTTP/1.1"
        && same_origin_post(r, host, origin)
        && !token.is_empty()
        && r.token.is_some_and(|t| {
            t.len() == token.len() && bool::from(t.as_bytes().ct_eq(token.as_bytes()))
        })
}
struct Loopback {
    listener: TcpListener,
    host: String,
    origin: String,
    nonce: String,
}
impl Loopback {
    fn bind() -> Result<Self> {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        // A fresh origin includes an unpredictable subdomain as well as the
        // ephemeral port. This avoids reusing previous origin storage or a
        // stale service worker's scope while keeping the credential RP fixed.
        let host = format!(
            "session-{:032x}.{RP_ID}:{}",
            rand::random::<u128>(),
            listener.local_addr()?.port()
        );
        let origin = format!("http://{host}");
        Ok(Self {
            listener,
            host,
            origin,
            nonce: URL64.encode(random()),
        })
    }
}
fn serve(
    session: Session<'_>,
    launch: impl FnOnce(&str, &str) -> Result<()>,
    timeout: Duration,
) -> Result<Completion> {
    let local = Loopback::bind()?;
    let pairing = Pairing::new();
    // Code display is separate from browser launch: the launcher receives
    // only the URL. An anonymous GET cannot reveal the pairing code.
    launch(&local.origin, pairing.code.as_str())?;
    serve_listener(session, local, pairing, timeout, &AtomicBool::new(false))
}
fn serve_listener(
    mut session: Session<'_>,
    local: Loopback,
    mut pairing: Pairing,
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<Completion> {
    let Loopback {
        listener,
        host,
        origin,
        nonce,
    } = local;
    let mut deadline = Instant::now() + timeout.min(PAIR_TIMEOUT);
    for _ in 0..MAX_REQUESTS {
        let (mut stream, peer) = loop {
            if stop.load(Ordering::Acquire) {
                return Err(cancelled());
            }
            if Instant::now() >= deadline {
                return Err(timed_out());
            }
            match listener.accept() {
                Ok(pair) => break pair,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(e) => return Err(e.into()),
            }
        };
        if !peer.ip().is_loopback() {
            reject(&mut stream, &nonce);
            continue;
        }
        let Ok(data) = read_request(&mut stream, deadline, stop) else {
            reject(&mut stream, &nonce);
            continue;
        };
        if stop.load(Ordering::Acquire) {
            reject(&mut stream, &nonce);
            return Err(cancelled());
        }
        if Instant::now() >= deadline {
            reject(&mut stream, &nonce);
            return Err(timed_out());
        }
        let Some(end) = head_end(&data) else {
            reject(&mut stream, &nonce);
            continue;
        };
        let Ok(req) = Request::parse(&data, end) else {
            reject(&mut stream, &nonce);
            continue;
        };
        if valid_get(&req, &host) {
            // Anonymous clients always receive the same generic page. A
            // first GET cannot capture session metadata or claim authority.
            let page = pairing_page(&nonce);
            response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                page.as_bytes(),
                &nonce,
            )?;
            continue;
        }
        if valid_pair(&req, &host, &origin) && !session.paired {
            if !pairing.verify(req.body) {
                reject(&mut stream, &nonce);
                if pairing.exhausted() {
                    return Err(Error::Desktop(
                        "Browser pairing attempts exhausted; no credential accepted.",
                    ));
                }
                continue;
            }
            // Code consumed before the challenge/token/config are generated.
            let config = session.pair(&origin)?;
            deadline = Instant::now() + timeout;
            response(
                &mut stream,
                "200 OK",
                "application/json",
                config.as_bytes(),
                &nonce,
            )?;
            continue;
        }
        if !session.paired || !valid_post(&req, &host, &origin, session.token.as_str()) {
            reject(&mut stream, &nonce);
            continue;
        }
        let post = match serde_json::from_slice::<Post<'_>>(req.body) {
            Ok(p) => p,
            Err(_) => {
                reject(&mut stream, &nonce);
                return Err(invalid());
            }
        };
        match session.accept(post, &origin) {
            Ok(Step::Registered) => {
                let id = URL64.encode(&session.allowed.first().ok_or_else(invalid)?.id);
                let reply = Zeroizing::new(
                    serde_json::to_string(&RegisterReply {
                        token: session.token.as_str(),
                        challenge: URL64.encode(session.challenge),
                        id,
                    })
                    .map_err(|_| invalid())?,
                );
                response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    reply.as_bytes(),
                    &nonce,
                )?;
            }
            Ok(Step::Completed(done)) => {
                let reply = serde_json::to_vec(&FinalReply {
                    confirmation: done.confirmation.as_deref(),
                })
                .map_err(|_| invalid())?;
                if stop.load(Ordering::Acquire) {
                    reject(&mut stream, &nonce);
                    return Err(cancelled());
                }
                // Refuse on detected write error. Successful socket writing
                // only means the OS accepted bytes, not that the browser
                // received them; the page treats a lost reply as ambiguous.
                response(&mut stream, "200 OK", "application/json", &reply, &nonce)?;
                return Ok(done);
            }
            Ok(Step::Cancelled) => {
                let _ = response(&mut stream, "200 OK", "application/json", b"{}", &nonce);
                return Err(cancelled());
            }
            Err(error) => {
                reject(&mut stream, &nonce);
                return Err(error);
            }
        }
    }
    Err(Error::Desktop(
        "Too many rejected browser requests; no credential accepted.",
    ))
}
fn private_terminal() -> bool {
    use std::io::{self, IsTerminal as _};
    io::stdin().is_terminal() && io::stderr().is_terminal()
}
fn terminal_pairing(browser: Browser, origin: &str, code: &str) -> Result<()> {
    // Only write the secret to a verified terminal descriptor. Never to
    // redirected stdout/stderr, a process argument, URL, or a file.
    if !private_terminal() {
        return Err(cancelled());
    }
    let mut terminal = std::io::stderr().lock();
    writeln!(terminal, "Browser pairing code: {code}")?;
    writeln!(
        terminal,
        "Enter this one-time code only in {origin} within 90 seconds of the page opening."
    )?;
    terminal.flush()?;
    drop(terminal);
    launch_browser(browser, origin)
}
fn discard_prf(completed: &mut Result<Completion>) {
    if let Ok(done) = completed {
        done.output.zeroize();
    }
}

fn finish_native_decision(
    approval: Result<()>,
    mut completed: Result<Completion>,
) -> Result<Completion> {
    if let Err(error) = approval {
        // Native denial must win even if the worker already verified a
        // browser assertion. Erase the output before dropping the result.
        discard_prf(&mut completed);
        return Err(error);
    }
    completed
}

fn run_browser(browser: Browser, session: Session<'_>, profile: &str) -> Result<Completion> {
    if private_terminal() {
        return serve(
            session,
            |origin, code| terminal_pairing(browser, origin, code),
            TIMEOUT,
        );
    }
    run_desktop(browser, session, profile)
}

fn run_desktop(browser: Browser, session: Session<'_>, profile: &str) -> Result<Completion> {
    // The native desktop dialog stays on the calling thread while the
    // generic browser page and local listener run on a scoped worker.
    // A background caller cannot receive pairing authority through logs.
    let local = Loopback::bind()?;
    let pairing = Pairing::new();
    let exact_origin = local.origin.clone();
    let operation=Zeroizing::new(format!(
        "Pair the local browser passkey request. Enter this one-time pairing code in the browser page: {}. Code expires in 90 seconds. Cancel to deny the request.",
        pairing.code.as_str()
    ));
    launch_browser(browser, &exact_origin)?;
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| serve_listener(session, local, pairing, TIMEOUT, &stop));
        // Shows native OS process metadata plus exact host and port. Denial,
        // dismissal, unavailable dialog or timeout always rejects the
        // operation, even if a worker already received a valid assertion.
        let approved = crate::desktop::confirm(profile, operation.as_str(), &exact_origin);
        if approved.is_err() {
            stop.store(true, Ordering::Release);
        }
        let completed = worker.join().map_err(|_| cancelled())?;
        finish_native_decision(approved, completed)
    })
}

fn launch_browser(browser: Browser, origin: &str) -> Result<()> {
    eprintln!("Complete the reVault passkey approval in your browser: {origin}");
    if let Err(err) = browser.launch(origin) {
        if !private_terminal() {
            return Err(err);
        }
        eprintln!("{err} Open the URL above manually in a compatible browser, or cancel.");
    }
    Ok(())
}

/// Register an ES256 PRF-capable browser credential, then verify a fresh assertion.
/// The caller must require the user to enter the public confirmation code shown
/// in the browser before persisting this enrolment.
pub fn enrol(
    salt: &[u8; 32],
    existing: &[Credential],
    profile: &str,
    label: &str,
) -> Result<(Credential, Output, String)> {
    enrol_with_browser(Browser::Default, salt, existing, profile, label)
}

pub fn enrol_with_browser(
    browser: Browser,
    salt: &[u8; 32],
    existing: &[Credential],
    profile: &str,
    label: &str,
) -> Result<(Credential, Output, String)> {
    let operation = format!("Register and verify browser passkey {label}");
    let session = Session::new(salt, existing, profile, &operation, None, true)?;
    let done = run_browser(browser, session, profile)?;
    Ok((
        done.credential.ok_or_else(invalid)?,
        done.output,
        done.confirmation.ok_or_else(invalid)?,
    ))
}
/// Application approval always requires native desktop confirmation, even with a TTY.
pub fn unlock_desktop(
    browser: Browser,
    salt: &[u8; 32],
    credentials: &[Credential],
    profile: &str,
    operation: &str,
) -> Result<Output> {
    let session = Session::new(salt, credentials, profile, operation, None, false)?;
    Ok(run_desktop(browser, session, profile)?.output)
}

/// Verify a fresh UV + UP assertion from an explicitly eligible browser passkey.
pub fn unlock(
    salt: &[u8; 32],
    credentials: &[Credential],
    profile: &str,
    operation: &str,
    target: Option<&str>,
) -> Result<Output> {
    unlock_with_browser(
        Browser::Default,
        salt,
        credentials,
        profile,
        operation,
        target,
    )
}

pub fn unlock_with_browser(
    browser: Browser,
    salt: &[u8; 32],
    credentials: &[Credential],
    profile: &str,
    operation: &str,
    target: Option<&str>,
) -> Result<Output> {
    let session = Session::new(salt, credentials, profile, operation, target, false)?;
    Ok(run_browser(browser, session, profile)?.output)
}

#[cfg(test)]
mod tests;
