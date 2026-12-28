use super::*;
use p256::ecdsa::{signature::Signer as _, Signature, SigningKey};
use std::{
    io::BufRead,
    process::{Command, Stdio},
    thread,
};

// Test convenience wrapper; production separates untrusted assertion
// fields from the independently selected challenge/origin/credential list.
#[allow(clippy::too_many_arguments)]
fn check_assertion(
    allowed: &[Allowed],
    id: &[u8],
    client_data: &[u8],
    auth: &[u8],
    sig: &[u8],
    prf: &str,
    challenge: &[u8; 32],
    origin: &str,
) -> Result<Output> {
    super::check_assertion(
        allowed,
        AssertionInput {
            id,
            client_data,
            auth,
            sig,
            prf,
        },
        challenge,
        origin,
    )
}

const ORIGIN: &str = "http://session-0123456789abcdef0123456789abcdef.revault.localhost:57777";
const SYNTHETIC_ID: &[u8] = b"disposable credential";
fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32].into()).unwrap()
}
fn cose(key: &SigningKey) -> Vec<u8> {
    let public = key.verifying_key().to_sec1_point(false);
    let bytes = public.as_bytes();
    cbor::encode(&Value::Map(vec![
        (1.into(), 2.into()),
        (3.into(), (-7).into()),
        ((-1).into(), 1.into()),
        ((-2).into(), Value::Bytes(bytes[1..33].to_vec())),
        ((-3).into(), Value::Bytes(bytes[33..].to_vec())),
    ]))
    .unwrap()
}
fn client(kind: &str, challenge: &[u8; 32], origin: &str, cross: bool) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"type":kind,"challenge":URL64.encode(challenge),"origin":origin,"crossOrigin":cross})).unwrap()
}
fn auth(flags: u8) -> Vec<u8> {
    let mut data = Sha256::digest(RP_ID).to_vec();
    data.push(flags);
    data.extend_from_slice(&[0; 4]);
    data
}
fn attestation(flags: u8, id: &[u8], key: &SigningKey) -> Vec<u8> {
    let mut data = auth(flags);
    data.extend_from_slice(&[0; 16]);
    data.extend_from_slice(&(id.len() as u16).to_be_bytes());
    data.extend_from_slice(id);
    data.extend_from_slice(&cose(key));
    cbor::encode(&Value::Map(vec![
        ("fmt".into(), "none".into()),
        ("attStmt".into(), Value::Map(vec![])),
        ("authData".into(), Value::Bytes(data)),
    ]))
    .unwrap()
}
fn signature(key: &SigningKey, auth: &[u8], client: &[u8]) -> Vec<u8> {
    let mut signed = auth.to_vec();
    signed.extend_from_slice(&Sha256::digest(client));
    let sig: Signature = key.sign(&signed);
    sig.to_der().as_bytes().to_vec()
}
fn credential() -> Credential {
    Credential {
        id: STANDARD.encode(SYNTHETIC_ID),
        public_key: STANDARD.encode(cose(&key())),
    }
}

#[test]
fn browser_registration_verifies_rp_origin_challenge_presence_and_capability() {
    let challenge = [3; 32];
    let key = key();
    let data = client("webauthn.create", &challenge, ORIGIN, false);
    let valid = attestation(0x45, SYNTHETIC_ID, &key);
    check_registration(SYNTHETIC_ID, &data, &valid, true, &challenge, ORIGIN).unwrap();
    for flags in [0x44, 0x41, 0x05, 0x55, 0x67] {
        assert!(check_registration(
            SYNTHETIC_ID,
            &data,
            &attestation(flags, SYNTHETIC_ID, &key),
            true,
            &challenge,
            ORIGIN
        )
        .is_err());
    }
    assert!(check_registration(b"other", &data, &valid, true, &challenge, ORIGIN).is_err());
    assert!(check_registration(SYNTHETIC_ID, &data, &valid, false, &challenge, ORIGIN).is_err());
    assert!(check_registration(SYNTHETIC_ID, &data, &valid, true, &[4; 32], ORIGIN).is_err());
    assert!(check_registration(
        SYNTHETIC_ID,
        &data,
        &valid,
        true,
        &challenge,
        "http://session-0123456789abcdef0123456789abcdef.revault.localhost:57778"
    )
    .is_err());
    assert!(check_registration(
        SYNTHETIC_ID,
        &client("webauthn.create", &challenge, ORIGIN, true),
        &valid,
        true,
        &challenge,
        ORIGIN
    )
    .is_err());
    assert!(check_registration(
        SYNTHETIC_ID,
        &client("webauthn.get", &challenge, ORIGIN, false),
        &valid,
        true,
        &challenge,
        ORIGIN
    )
    .is_err());
    let mut object: serde_json::Value = serde_json::from_slice(&data).unwrap();
    object["topOrigin"] = serde_json::Value::Null;
    assert!(check_registration(
        SYNTHETIC_ID,
        &serde_json::to_vec(&object).unwrap(),
        &valid,
        true,
        &challenge,
        ORIGIN,
    )
    .is_err());
    let mut trailing = valid;
    trailing.push(0);
    assert!(check_registration(SYNTHETIC_ID, &data, &trailing, true, &challenge, ORIGIN).is_err());
}

#[test]
fn browser_assertion_rejects_wrong_credential_signature_origin_flags_and_replay() {
    let challenge = [3; 32];
    let key = key();
    let allowed = allowed(&[credential()]).unwrap();
    let client_data = client("webauthn.get", &challenge, ORIGIN, false);
    let auth = auth(5);
    let sig = signature(&key, &auth, &client_data);
    let prf = URL64.encode([9; 32]);
    assert_eq!(
        &*check_assertion(
            &allowed,
            SYNTHETIC_ID,
            &client_data,
            &auth,
            &sig,
            &prf,
            &challenge,
            ORIGIN
        )
        .unwrap(),
        &[9; 32]
    );
    for (id, cd, mut ad, signature, prf, expected_challenge, origin) in [
        (
            b"other".as_slice(),
            client_data.clone(),
            auth.clone(),
            sig.clone(),
            prf.clone(),
            challenge,
            ORIGIN,
        ),
        (
            SYNTHETIC_ID,
            client_data.clone(),
            auth.clone(),
            vec![1, 2, 3],
            prf.clone(),
            challenge,
            ORIGIN,
        ),
        (
            SYNTHETIC_ID,
            client_data.clone(),
            auth.clone(),
            sig.clone(),
            prf.clone(),
            [4; 32],
            ORIGIN,
        ),
        (
            SYNTHETIC_ID,
            client_data.clone(),
            auth.clone(),
            sig.clone(),
            prf.clone(),
            challenge,
            "http://session-0123456789abcdef0123456789abcdef.revault.localhost:57778",
        ),
        (
            SYNTHETIC_ID,
            client_data.clone(),
            auth.clone(),
            sig.clone(),
            URL64.encode([1u8; 31]),
            challenge,
            ORIGIN,
        ),
    ] {
        assert!(check_assertion(
            &allowed,
            id,
            &cd,
            &ad,
            &signature,
            &prf,
            &expected_challenge,
            origin
        )
        .is_err());
        ad[0] ^= 1;
        assert!(check_assertion(
            &allowed,
            id,
            &cd,
            &ad,
            &signature,
            &prf,
            &expected_challenge,
            origin
        )
        .is_err());
    }
    for flags in [1, 4, 0x45, 0x15, 0x25, 0x85] {
        let ad = super::tests::auth(flags);
        let sig = signature(&key, &ad, &client_data);
        assert!(check_assertion(
            &allowed,
            SYNTHETIC_ID,
            &client_data,
            &ad,
            &sig,
            &prf,
            &challenge,
            ORIGIN
        )
        .is_err());
    }
    let cross = client("webauthn.get", &challenge, ORIGIN, true);
    assert!(check_assertion(
        &allowed,
        SYNTHETIC_ID,
        &cross,
        &auth,
        &signature(&key, &auth, &cross),
        &prf,
        &challenge,
        ORIGIN
    )
    .is_err());
}

fn request(
    origin: &str,
    method: &str,
    host: &str,
    token: &str,
    request_origin: &str,
    body: &str,
) -> String {
    let port = origin.rsplit_once(':').unwrap().1.parse::<u16>().unwrap();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let request = if method == "GET" {
        format!("GET / HTTP/1.1\r\nHost: {host}\r\nSec-Fetch-Site: none\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: document\r\n\r\n")
    } else if method == "PAIR" {
        format!("POST /pair HTTP/1.1\r\nHost: {host}\r\nOrigin: {request_origin}\r\nSec-Fetch-Site: same-origin\r\nSec-Fetch-Mode: same-origin\r\nSec-Fetch-Dest: empty\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len())
    } else {
        format!("POST /result HTTP/1.1\r\nHost: {host}\r\nOrigin: {request_origin}\r\nSec-Fetch-Site: same-origin\r\nSec-Fetch-Mode: same-origin\r\nSec-Fetch-Dest: empty\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-ReVault-Token: {token}\r\n\r\n{body}",body.len())
    };
    stream.write_all(request.as_bytes()).unwrap();
    let mut result = String::new();
    stream.read_to_string(&mut result).unwrap();
    result
}
fn body(response: &str) -> &str {
    response.split_once("\r\n\r\n").unwrap().1
}
fn pair(origin: &str, host: &str, request_origin: &str, code: &str) -> String {
    let body = Zeroizing::new(serde_json::json!({"code":code}).to_string());
    request(origin, "PAIR", host, "", request_origin, &body)
}
fn config(response: &str) -> serde_json::Value {
    assert!(response.starts_with("HTTP/1.1 200"));
    serde_json::from_str(body(response)).unwrap()
}
fn post_registration(challenge: &[u8; 32], origin: &str) -> String {
    serde_json::json!({"kind":"register","id":URL64.encode(SYNTHETIC_ID),
        "clientData":URL64.encode(client("webauthn.create",challenge,origin,false)),
        "attestation":URL64.encode(attestation(0x45,SYNTHETIC_ID,&key())),"prfEnabled":true})
    .to_string()
}
fn post_assertion(challenge: &[u8; 32], origin: &str) -> String {
    let cd = client("webauthn.get", challenge, origin, false);
    let ad = auth(5);
    let sig = signature(&key(), &ad, &cd);
    serde_json::json!({"kind":"assert","id":URL64.encode(SYNTHETIC_ID),
        "clientData":URL64.encode(cd),"authData":URL64.encode(ad),"signature":URL64.encode(sig),"prf":URL64.encode([42;32])}).to_string()
}
fn challenge(config: &serde_json::Value) -> [u8; 32] {
    URL64
        .decode(config["challenge"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap()
}
#[test]
fn browser_loopback_protocol_rotates_token_and_rejects_origin_host_and_replay() {
    let mut worker = None;
    let done = serve(
        Session::new(
            &[8; 32],
            &[],
            "synthetic </script>",
            "registration",
            None,
            true,
        )
        .unwrap(),
        |origin, code| {
            let origin = origin.to_string();
            let code = Zeroizing::new(code.to_string());
            worker = Some(thread::spawn(move || {
                let host = origin.strip_prefix("http://").unwrap();
                assert!(request(&origin, "POST", host, "unknown", &origin, "{}")
                    .starts_with("HTTP/1.1 403"));
                assert!(request(&origin, "GET", "localhost:1234", "", "", "")
                    .starts_with("HTTP/1.1 403"));
                let page = request(&origin, "GET", host, "", "", "");
                assert!(page.starts_with("HTTP/1.1 200"));
                assert!(!page.contains("synthetic </script>"));
                assert!(!page.contains(code.as_str()));
                assert!(!page.contains(&URL64.encode([8; 32])));
                assert!(page.contains("Content-Security-Policy: default-src 'none'"));
                // Hostile first GET cannot claim state; the legitimate
                // browser still gets the identical generic page.
                assert_eq!(page, request(&origin, "GET", host, "", "", ""));
                // A cross-origin attempt with the correct code is not enough.
                assert!(pair(&origin, host, "http://evil.localhost:12345", &code)
                    .starts_with("HTTP/1.1 403"));
                assert!(
                    pair(&origin, host, &origin, "AAAAAAAAAAAAAAAA").starts_with("HTTP/1.1 403")
                );
                let paired = pair(&origin, host, &origin, code.as_str());
                assert!(!paired.contains(code.as_str()));
                let cfg = config(&paired);
                assert_eq!(cfg["profile"], "synthetic </script>");
                assert_eq!(cfg["salt"], URL64.encode([8; 32]));
                assert!(pair(&origin, host, &origin, code.as_str()).starts_with("HTTP/1.1 403"));
                let t = cfg["token"].as_str().unwrap();
                let registration = post_registration(&challenge(&cfg), &origin);
                assert!(
                    request(&origin, "POST", "127.0.0.1:1234", t, &origin, &registration)
                        .starts_with("HTTP/1.1 403")
                );

                assert!(request(
                    &origin,
                    "POST",
                    host,
                    t,
                    "http://evil.localhost:57777",
                    &registration
                )
                .starts_with("HTTP/1.1 403"));
                assert!(
                    request(&origin, "POST", host, "invalid", &origin, &registration)
                        .starts_with("HTTP/1.1 403")
                );
                let reply = request(&origin, "POST", host, t, &origin, &registration);
                assert!(reply.starts_with("HTTP/1.1 200"));
                let step: serde_json::Value = serde_json::from_str(body(&reply)).unwrap();
                assert_ne!(step["token"], cfg["token"]);
                assert_ne!(step["challenge"], cfg["challenge"]);
                assert!(request(&origin, "POST", host, t, &origin, &registration)
                    .starts_with("HTTP/1.1 403"));
                let final_reply = request(
                    &origin,
                    "POST",
                    host,
                    step["token"].as_str().unwrap(),
                    &origin,
                    &post_assertion(&challenge(&step), &origin),
                );
                assert!(final_reply.starts_with("HTTP/1.1 200"));
                let final_data: serde_json::Value =
                    serde_json::from_str(body(&final_reply)).unwrap();
                final_data["confirmation"].as_str().unwrap().to_owned()
            }));
            Ok(())
        },
        Duration::from_secs(15),
    )
    .unwrap();
    assert_eq!(done.confirmation.unwrap(), worker.unwrap().join().unwrap());
    assert_eq!(&*done.output, &[42; 32]);
    assert_eq!(done.credential.unwrap().id, credential().id);
}
#[test]
fn browser_unauthenticated_bootstrap_hides_metadata_and_bounds_guesses() {
    let mut worker = None;
    let closed = serve(
        Session::new(
            &[29; 32],
            &[credential()],
            "private-profile-marker",
            "private-operation-marker",
            Some("/private/target-marker"),
            false,
        )
        .unwrap(),
        |origin, code| {
            let origin = origin.to_owned();
            let code = Zeroizing::new(code.to_owned());
            worker = Some(thread::spawn(move || {
                let host = origin.strip_prefix("http://").unwrap();
                let page = request(&origin, "GET", host, "", "", "");
                for marker in [
                    "private-profile-marker".to_string(),
                    "private-operation-marker".into(),
                    "/private/target-marker".into(),
                    URL64.encode(SYNTHETIC_ID),
                    URL64.encode([29; 32]),
                    code.to_string(),
                ] {
                    assert!(!page.contains(&marker), "anonymous page disclosed metadata");
                }
                // A raw loopback client can spoof fetch metadata, but cannot
                // obtain a usable challenge/token or inject enrollment.
                for _ in 0..MAX_PAIR_ATTEMPTS {
                    let rejected = pair(&origin, host, &origin, "wrong-code");
                    assert!(rejected.starts_with("HTTP/1.1 403"));
                    assert!(!rejected.contains(code.as_str()));
                }
            }));
            Ok(())
        },
        Duration::from_secs(10),
    );
    assert!(matches!(closed, Err(Error::Desktop(_))));
    worker.unwrap().join().unwrap();
}
#[test]
fn browser_pairing_code_is_consumed_once_under_concurrent_requests() {
    let mut worker = None;
    let cancelled = serve(
        Session::new(
            &[7; 32],
            &[credential()],
            "synthetic",
            "verify",
            None,
            false,
        )
        .unwrap(),
        |origin, code| {
            let origin = origin.to_owned();
            let code = Zeroizing::new(code.to_owned());
            worker = Some(thread::spawn(move || {
                let host = origin.strip_prefix("http://").unwrap();
                let barrier = std::sync::Barrier::new(2);
                let responses = thread::scope(|scope| {
                    let one = scope.spawn(|| {
                        barrier.wait();
                        pair(&origin, host, &origin, code.as_str())
                    });
                    let two = scope.spawn(|| {
                        barrier.wait();
                        pair(&origin, host, &origin, code.as_str())
                    });
                    [one.join().unwrap(), two.join().unwrap()]
                });
                assert_eq!(
                    responses
                        .iter()
                        .filter(|r| r.starts_with("HTTP/1.1 200"))
                        .count(),
                    1
                );
                assert_eq!(
                    responses
                        .iter()
                        .filter(|r| r.starts_with("HTTP/1.1 403"))
                        .count(),
                    1
                );
                let cfg = config(
                    responses
                        .iter()
                        .find(|r| r.starts_with("HTTP/1.1 200"))
                        .unwrap(),
                );
                assert!(request(
                    &origin,
                    "POST",
                    host,
                    cfg["token"].as_str().unwrap(),
                    &origin,
                    r#"{"kind":"cancel"}"#
                )
                .starts_with("HTTP/1.1 200"));
            }));
            Ok(())
        },
        Duration::from_secs(10),
    );
    assert!(matches!(cancelled, Err(Error::Desktop(_))));
    worker.unwrap().join().unwrap();
}

#[test]
fn browser_requests_reject_duplicate_headers_transfer_encoding_and_large_bodies() {
    for lines in [
        "Host: revault.localhost:123\r\nHost: revault.localhost:123",
        "Content-Length: 1\r\nContent-Length: 1",
        "Transfer-Encoding: chunked",
        "Content-Length: 99999999999999999",
        "Origin: http://evil\r\nOrigin: http://revault.localhost:123",
    ] {
        let req = format!("POST /result HTTP/1.1\r\n{lines}\r\n\r\n");
        assert!(Request::parse(req.as_bytes(), req.len()).is_err());
    }
}
#[test]
fn browser_cancellation_and_timeout_close_listener() {
    let (mut worker, mut address) = (None, None);
    let cancelled = serve(
        Session::new(
            &[8; 32],
            &[credential()],
            "synthetic",
            "verify",
            None,
            false,
        )
        .unwrap(),
        |origin, code| {
            let origin = origin.to_owned();
            let code = Zeroizing::new(code.to_owned());
            address = Some(origin.clone());
            worker = Some(thread::spawn(move || {
                let host = origin.strip_prefix("http://").unwrap();
                let page = request(&origin, "GET", host, "", "", "");
                assert!(page.starts_with("HTTP/1.1 200"));
                let cfg = config(&pair(&origin, host, &origin, code.as_str()));
                assert!(request(
                    &origin,
                    "POST",
                    host,
                    cfg["token"].as_str().unwrap(),
                    &origin,
                    r#"{"kind":"cancel"}"#
                )
                .starts_with("HTTP/1.1 200"));
            }));
            Ok(())
        },
        Duration::from_secs(10),
    );
    assert!(matches!(cancelled, Err(Error::Desktop(_))));
    worker.unwrap().join().unwrap();
    let port = address
        .unwrap()
        .rsplit_once(':')
        .unwrap()
        .1
        .parse::<u16>()
        .unwrap();
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    assert!(matches!(
        serve(
            Session::new(
                &[8; 32],
                &[credential()],
                "synthetic",
                "verify",
                None,
                false
            )
            .unwrap(),
            |_, _| Ok(()),
            Duration::from_millis(50)
        ),
        Err(Error::Desktop(_))
    ));
}

/// Opt-in, disposable CDP virtual authenticator, no human credential or
/// provider sync. Test only; real provider qualification remains separate.
#[test]
#[ignore = "requires isolated Chrome and Node with WebSocket support"]
fn browser_virtual_chrome_round_trip() {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser_virtual.mjs");
    let mut child = Command::new("node")
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    struct Guard(std::process::Child);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut input = child.stdin.take().unwrap();
    let mut output = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut child = Guard(child);
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "READY");
    let mut launch = |origin: &str, code: &str| -> Result<()> {
        let request = Zeroizing::new(
            serde_json::json!({"url":origin,"code":code,"confirm":false}).to_string(),
        );
        writeln!(input, "{}", request.as_str())?;
        input.flush()?;
        Ok(())
    };
    let salt = [11; 32];
    let registered = serve(
        Session::new(&salt, &[], "virtual test", "register", None, true).unwrap(),
        &mut launch,
        Duration::from_secs(60),
    )
    .unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "VERIFIED");
    let key = registered.credential.unwrap();
    let reopened = serve(
        Session::new(&salt, &[key], "virtual test", "reopen", None, false).unwrap(),
        &mut launch,
        Duration::from_secs(60),
    )
    .unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "VERIFIED");
    assert_eq!(*registered.output, *reopened.output);
    drop(input);
    assert!(child.0.wait().unwrap().success());
}

#[test]
fn browser_approval_rejects_ambiguous_display_metadata() {
    let id = credential();
    for unsafe_text in [
        "line\nfeed",
        "spoof\u{202e}path",
        "direction\u{2067}mark",
        "",
    ] {
        assert!(Session::new(
            &[1; 32],
            std::slice::from_ref(&id),
            "synthetic",
            "verify",
            Some(unsafe_text),
            false
        )
        .is_err());
    }
}

#[test]
fn native_cancellation_prevents_worker_from_accepting() {
    let session = Session::new(
        &[8; 32],
        &[credential()],
        "synthetic",
        "verify",
        None,
        false,
    )
    .unwrap();
    let local = Loopback::bind().unwrap();
    let address = local.listener.local_addr().unwrap();
    let stop = AtomicBool::new(true);
    assert!(matches!(
        serve_listener(
            session,
            local,
            Pairing::new(),
            Duration::from_secs(1),
            &stop
        ),
        Err(Error::Desktop(_))
    ));
    assert!(TcpStream::connect(address).is_err());
}
#[test]
fn pairing_code_has_unambiguous_alphabet_and_fixed_entropy_length() {
    for _ in 0..16 {
        let pairing = Pairing::new();
        assert_eq!(pairing.code.len(), 16);
        assert!(pairing.code.bytes().all(|b| PAIR_ALPHABET.contains(&b)));
    }
}

#[test]
fn final_native_denial_discards_even_a_verified_browser_worker_result() {
    let mut worker = None;
    let verified = serve(
        Session::new(
            &[8; 32],
            &[credential()],
            "synthetic",
            "verify",
            None,
            false,
        )
        .unwrap(),
        |origin, code| {
            let origin = origin.to_owned();
            let code = Zeroizing::new(code.to_owned());
            worker = Some(thread::spawn(move || {
                let host = origin.strip_prefix("http://").unwrap();
                let cfg = config(&pair(&origin, host, &origin, code.as_str()));
                assert!(request(
                    &origin,
                    "POST",
                    host,
                    cfg["token"].as_str().unwrap(),
                    &origin,
                    &post_assertion(&challenge(&cfg), &origin)
                )
                .starts_with("HTTP/1.1 200"));
            }));
            Ok(())
        },
        Duration::from_secs(10),
    )
    .unwrap();
    worker.unwrap().join().unwrap();
    assert_eq!(*verified.output, [42; 32]);
    // This is the same guard used when the actual native dialog is denied
    // after browser verification. The authenticator has no Vault mutation
    // capability; a caller cannot receive PRF/material into a write.
    let mut consumed = false;
    let denied = finish_native_decision(Err(cancelled()), Ok(verified)).map(|_| {
        consumed = true;
    });
    assert!(denied.is_err());
    assert!(!consumed);
    // Prove the explicit in-memory discard before the Zeroizing Drop too,
    // without inspecting freed memory or introducing a production hook.
    let mut discarded = Ok(Completion {
        credential: None,
        output: Zeroizing::new([19; 32]),
        confirmation: None,
    });
    discard_prf(&mut discarded);
    assert_eq!(*discarded.unwrap().output, [0; 32]);
}
