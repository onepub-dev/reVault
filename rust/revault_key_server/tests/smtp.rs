use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use revault_key_server::smtp;
use revault_key_server::store::{PublishStore, ServerConfig, SmtpTlsMode};
use revault_publish_protocol::{encode_contact_publish, protocol};

#[derive(Clone, Copy)]
enum Scenario {
    Probe,
    RejectLogin,
    RejectMessage,
    Timeout,
    Accept,
}

// The relay advertises AUTH and never leaves loopback. Use synthetic credentials
// and deliberately include private text in rejections to check redaction.
fn fixture(scenario: Scenario) -> (tempfile::TempDir, ServerConfig, thread::JoinHandle<()>) {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = ServerConfig {
        state_dir: dir.path().to_owned(),
        smtp_host: Some("127.0.0.1".into()),
        smtp_port: listener.local_addr().unwrap().port(),
        smtp_tls: SmtpTlsMode::None,
        smtp_username: Some("sender@example.test".into()),
        smtp_password: Some("fixture-only".into()),
        smtp_timeout: if matches!(scenario, Scenario::Timeout) {
            Duration::from_millis(300)
        } else {
            Duration::from_secs(3)
        },
        shard_count: 1,
        ..ServerConfig::default()
    };
    let worker = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        if matches!(scenario, Scenario::Timeout) {
            thread::sleep(Duration::from_millis(600));
            return;
        }
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
        let mut expect = |prefix: &str| {
            assert!(
                lines.next().unwrap().unwrap().starts_with(prefix),
                "expected {prefix}"
            );
        };
        socket.write_all(b"220 fixture ready\r\n").unwrap();
        expect("EHLO ");
        socket
            .write_all(b"250-fixture\r\n250 AUTH PLAIN\r\n")
            .unwrap();
        expect("AUTH PLAIN ");
        if matches!(scenario, Scenario::RejectLogin) {
            socket
                .write_all(b"535 fixture-only private reply\r\n")
                .unwrap();
            return;
        }
        socket.write_all(b"235 authenticated\r\n").unwrap();
        if matches!(scenario, Scenario::Probe) {
            expect("NOOP");
            socket.write_all(b"250 OK\r\n").unwrap();
            expect("QUIT");
            socket.write_all(b"221 bye\r\n").unwrap();
            return;
        }
        expect("MAIL FROM:");
        socket.write_all(b"250 OK\r\n").unwrap();
        expect("RCPT TO:");
        socket.write_all(b"250 OK\r\n").unwrap();
        expect("DATA");
        socket.write_all(b"354 continue\r\n").unwrap();
        assert!(lines.any(|line| line.unwrap() == "."));
        if matches!(scenario, Scenario::RejectMessage) {
            socket
                .write_all(b"550 fixture-only private reply\r\n")
                .unwrap();
        } else {
            socket.write_all(b"250 accepted\r\n").unwrap();
        }
    });
    (dir, config, worker)
}

#[test]
fn doctor_authenticates_without_sending_and_redacts_relay_replies() {
    let (_dir, config, worker) = fixture(Scenario::Probe);
    smtp::check(&config).unwrap();
    worker.join().unwrap();
    let (_dir, config, worker) = fixture(Scenario::RejectLogin);
    let error = smtp::check(&config).unwrap_err();
    worker.join().unwrap();
    assert!(error.contains("535") && error.contains("authentication"));
    assert!(!error.contains("fixture-only") && !error.contains("private reply"));
}

#[test]
fn publication_requires_acceptance_and_rolls_back_rejected_mail() {
    // Capture the real journal stream in a child so no other test's environment
    // or logging is affected by the systemd setting.
    if std::env::var_os("REVAULT_SMTP_CAPTURE").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "publication_requires_acceptance_and_rolls_back_rejected_mail",
                "--nocapture",
            ])
            .env("REVAULT_SMTP_CAPTURE", "1")
            .env("REVAULT_KEY_SERVER_JOURNAL", "1")
            .output()
            .unwrap();
        let log = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{log}");
        assert_eq!(
            log.matches("<3>ERROR Verification email failed:").count(),
            3,
            "{log}"
        );
        assert_eq!(log.matches("535").count(), 1);
        assert_eq!(log.matches("550").count(), 1);
        assert!(log.contains("timed out"));
        assert!(!log.contains("private reply") && !log.contains("fixture-only"));
        assert!(!log.contains("runner@example.test") && !log.contains("token="));
        assert!(!String::from_utf8_lossy(&output.stdout).contains("email failed"));
        return;
    }
    for scenario in [
        Scenario::RejectLogin,
        Scenario::RejectMessage,
        Scenario::Timeout,
        Scenario::Accept,
    ] {
        let (_dir, config, worker) = fixture(scenario);
        let store = PublishStore::open(config.clone()).unwrap();
        let payload =
            encode_contact_publish("runner", b"public", b"signing", &[1; 32], &[2; 24], 1, 2);
        let envelope = protocol::encode_publish_request_with_email(
            900,
            1,
            &payload,
            Some("runner@example.test"),
        );
        let request = protocol::decode_request(&envelope, 8192).unwrap();
        let bytes = store.handle(request.operation, &request.payload);
        worker.join().unwrap();
        let response = protocol::decode_response_with_tail(&bytes, 8192)
            .unwrap()
            .envelope;
        if matches!(scenario, Scenario::Accept) {
            assert_eq!(response.status, protocol::Status::Success);
            assert_eq!(store.status_document().live, 1);
        } else {
            assert_eq!(response.status, protocol::Status::StoreUnavailable);
            let (_, message) = protocol::decode_error_payload(&response.payload).unwrap();
            assert_eq!(message, "could not send verification email");
            assert_eq!(store.status_document().live, 0);
            drop(store);
            assert_eq!(
                PublishStore::open(config).unwrap().status_document().live,
                0
            );
        }
    }
}
