//! Exercise the public server with a cached test certificate, without a live CA.
use std::io;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use futures_rustls::rustls;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn native_https_validates_certificate_and_reuses_it_after_restart() {
    let directory = tempfile::tempdir().unwrap();
    let cache = directory.path().join("acme/staging");
    std::fs::create_dir_all(&cache).unwrap();
    revault_lockbox_api::check_crypto_support().unwrap();
    let signing_key = rind_rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(vec!["keyshare.test".into()]).unwrap();
    params.serial_number = Some(rcgen::SerialNumber::from(1));
    let cert = params.self_signed(&signing_key).unwrap();
    let cached = format!(
        "{}\n{}",
        pem::encode(&pem::Pem::new("PRIVATE KEY", signing_key.serialized_der())),
        cert.pem()
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // There is no public CLI for preloading an ACME certificate. Reproduce the
    // upstream cache filename using the independent SHA-256 implementation to
    // verify that the native port still reads previously cached certificates.
    let digest =
        Sha256::digest(b"keyshare.test\0https://acme-staging-v02.api.letsencrypt.org/directory");
    let name = base64::prelude::BASE64_URL_SAFE_NO_PAD.encode(digest);
    std::fs::write(cache.join(format!("cached_cert_{name}")), cached).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.der().clone()).unwrap();
    // A classical-only peer must fail even with a trusted certificate.
    let mut classical = rind_rustls::default_provider();
    classical.kx_groups = vec![rind_rustls::kx_group::X25519];
    let legacy = rustls::ClientConfig::builder_with_provider(Arc::new(classical))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots.clone())
        .with_no_client_auth();
    let legacy = tokio_rustls::TlsConnector::from(Arc::new(legacy));
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(
        revault_publish_protocol::transport_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
    for _ in 0..2 {
        // Reserve separate ports, then release them immediately before startup.
        let https = TcpListener::bind("[::1]:0").unwrap();
        let http = TcpListener::bind("[::1]:0").unwrap();
        let addr = https.local_addr().unwrap();
        let http_port = http.local_addr().unwrap().port();
        drop((https, http));
        let errors = directory.path().join("startup.stderr");
        let mut server = Server(
            Command::new(env!("CARGO_BIN_EXE_revault_key_server"))
                .args(["run", "--dev", "--bind", &addr.to_string(), "--state-dir"])
                .arg(directory.path().join("state"))
                .args([
                    "--acme-domain",
                    "keyshare.test",
                    "--acme-email",
                    "ops@example.com",
                    "--acme-cache-dir",
                ])
                .arg(directory.path().join("acme"))
                .args(["--acme-http-port", &http_port.to_string()])
                .env(
                    "REVAULT_KEY_SERVER_LOG",
                    directory.path().join("server.log"),
                )
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(&errors).unwrap())
                .spawn()
                .unwrap(),
        );
        let response = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    assert!(server.0.try_wait().unwrap().is_none(), "HTTPS server exited: {}", std::fs::read_to_string(&errors).unwrap());
                    if let Ok(socket) = tokio::net::TcpStream::connect(addr).await {
                        let name = rustls::pki_types::ServerName::try_from("keyshare.test").unwrap();
                        if let Ok(mut tls) = connector.connect(name, socket).await {
                            let connection = tls.get_ref().1;
                            assert_eq!(connection.peer_certificates().unwrap()[0], *cert.der());
                            assert_eq!(connection.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_3));
                            assert_eq!(connection.negotiated_key_exchange_group().unwrap().name(), rustls::NamedGroup::X25519MLKEM768);
                            assert!(matches!(connection.negotiated_cipher_suite().unwrap().suite(),
                                rustls::CipherSuite::TLS13_AES_256_GCM_SHA384 | rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256));
                            tls.write_all(b"GET /v1/status HTTP/1.1\r\nHost: keyshare.test\r\nConnection: close\r\n\r\n").await.unwrap();
                            let mut bytes = Vec::new();
                            match tls.read_to_end(&mut bytes).await {
                                Ok(_) => {},
                                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {},
                                Err(error) => panic!("HTTPS response failed: {error}"),
                            }
                            break bytes;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }).await.expect("HTTPS startup timed out")
        });
        assert!(response.starts_with(b"HTTP/1.1 200"));
        let body = response
            .windows(4)
            .position(|part| part == b"\r\n\r\n")
            .unwrap()
            + 4;
        assert!(
            response[body..].starts_with(b"LBSS"),
            "expected binary key-server status over TLS"
        );
        runtime.block_on(async {
            let socket = tokio::net::TcpStream::connect(addr).await.unwrap();
            let name = rustls::pki_types::ServerName::try_from("keyshare.test").unwrap();
            let result = tokio::time::timeout(Duration::from_secs(5), legacy.connect(name, socket))
                .await
                .expect("classical handshake stalled");
            assert!(result.is_err(), "classical-only key exchange was accepted");
        });
        drop(server);
    }
}
