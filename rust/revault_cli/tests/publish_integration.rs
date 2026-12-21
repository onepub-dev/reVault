mod common;

use common::{unique_dir_path, TestTempDir};
use std::fs;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant};

use revault_key_server::{server::run_listener, store::PublishStore, store::ServerConfig};
use revault_publish_protocol::{
    decode_contact_publish, publish_code_locator, PublishClientPool, ServerStatus, TopologyRoute,
    TopologyServer,
};

const REPLICATION_TOKEN: &str = "integration-replication-token";

#[test]
#[ignore = "requires local TCP sockets"]
fn service_profile_relay_between_independent_vaults() {
    service_profile_relay(false);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local TCP sockets, user-scoped systemd credentials and a TPM"]
fn machine_service_profile_relay_between_independent_vaults() {
    service_profile_relay(true);
}

fn service_profile_relay(machine: bool) {
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let relay = RunningServer::start(
        listener,
        ServerConfig {
            state_dir: root.path().join("relay"),
            bind_addr: addr.to_string(),
            public_url: Some(publish_url(addr)),
            developer_mode: true,
            ..ServerConfig::default()
        },
    );
    let url = relay.publish_url();
    let service = root.path().join("service");
    let owner = root.path().join("owner");
    let _service_guard = common::TestAgentGuard::new(&root.path().join("sa"), Some(&service));
    let _owner_guard = common::TestAgentGuard::new(&root.path().join("oa"), Some(&owner));
    let run = |runner: bool, args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lbx"));
        cmd.current_dir(root.path())
            .args(args)
            .env_remove("LOCKBOX_KEY")
            .env_remove("LOCKBOX_PASSWORD")
            .env_remove("LOCKBOX_VAULT_PASSWORD")
            .env("LOCKBOX_AGENT_PREVENT_SLEEP", "false")
            .env("LOCKBOX_AGENT_TERMINATE_ON_SUSPEND", "false")
            .env("LOCKBOX_VAULT_DIR", if runner { &service } else { &owner })
            .env(
                "LOCKBOX_SESSION_AGENT_DIR",
                root.path().join(if runner { "sa" } else { "oa" }),
            );
        if !runner || !machine {
            cmd.env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled").env(
                "LOCKBOX_VAULT_PASSWORD",
                if runner {
                    "test service passphrase"
                } else {
                    "test owner passphrase"
                },
            );
        }
        let output = cmd.output().unwrap();
        assert_success(&output);
        output.stdout
    };
    run(false, &["vault", "create"]);
    if machine {
        run(true, &["vault", "create", "--machine"]);
    } else {
        run(true, &["vault", "create"]);
    }
    run(true, &["vault", "profiles", "runner", "create"]);
    run(
        true,
        &[
            "vault",
            "profiles",
            "runner",
            "email",
            "runner@example.test",
        ],
    );
    let output = run(
        true,
        &[
            "vault",
            "profiles",
            "runner",
            "keys",
            "publish",
            "--server",
            &url,
            "--ttl",
            "300",
            "--max-receives",
            "10",
            "--format",
            "key-value",
        ],
    );
    let published = parse_publish_output(&String::from_utf8(output).unwrap());
    // Only the development server can stand in for the email inbox. Follow
    // the link through the public HTTP endpoint just as the operator would.
    let link = relay
        .store
        .pending_verification_url_for_development(&published.publish_code)
        .unwrap();
    revault_publish_protocol::HttpTransport::get(&link, 65536).unwrap();
    run(
        false,
        &[
            "vault",
            "contacts",
            "receive",
            &published.publish_code,
            "runner",
            "--server",
            &url,
            "--fingerprint",
            &published.contact_fingerprint,
            "--fingerprint-channel",
            "in-person",
        ],
    );
    let probe = b"service relay probe\n";
    fs::write(root.path().join("probe.txt"), probe).unwrap();
    run(false, &["owner.lbox", "create", "--profile", "default"]);
    run(false, &["owner.lbox", "open"]);
    run(false, &["owner.lbox", "add", "probe.txt"]);
    run(false, &["owner.lbox", "access", "grant", "contact:runner"]);
    fs::copy(
        root.path().join("owner.lbox"),
        root.path().join("service.lbox"),
    )
    .unwrap();
    run(true, &["session", "stop"]);
    run(true, &["vault", "verify"]);
    run(true, &["vault", "lockboxes", "remember", "./service.lbox"]);
    run(true, &["service.lbox", "open"]);
    assert_eq!(run(true, &["service.lbox", "cat", "probe.txt"]), probe);
}

#[test]
#[ignore = "requires local TCP sockets; run explicitly on a host with loopback networking"]
fn cli_publish_and_receive_with_two_servers() {
    if !has_loopback_sockets() {
        eprintln!("skipping local-socket e2e test in restricted environment");
        return;
    }
    let bin = env!("CARGO_BIN_EXE_lockbox");
    let cluster = TwoServerCluster::start("cli-integration", PeerMode::BothDirections);
    let (vault_root, agent_root) = temp_roots("cli-publish-receive");
    let _agent_guard = common::TestAgentGuard::new(&agent_root, Some(&vault_root));
    init_vault_with_email(bin, &vault_root, &agent_root, "alice@example.test");

    let publish = publish_contact(bin, &vault_root, &agent_root, &cluster, true);
    let owner = cluster.owner_store(&publish.publish_code);
    let verified = owner.verify_email(&publish.verified_query_code, &publish.verified_query_token);
    assert!(verified.success, "profile verification did not succeed");

    let receive = run_output_in(
        bin,
        &[
            "vault",
            "contact",
            "receive",
            &publish.publish_code,
            "received",
            "--topology-url",
            &cluster.topology_url(),
            "--fingerprint",
            &publish.contact_fingerprint,
            "--fingerprint-channel",
            "phone-call-to-owner",
        ],
        &vault_root,
        &agent_root,
    );
    assert_success(&receive);
    let receive_text = String::from_utf8_lossy(&receive.stdout);
    assert!(receive_text.contains(&format!("publish_code={}", publish.publish_code)));
    assert!(receive_text.contains("contact=received"));
    assert!(receive_text.contains("fingerprint_verified=yes"));

    let direct = publish_contact_to_server(
        bin,
        &vault_root,
        &agent_root,
        &cluster.primary_url(),
        &cluster.primary.store,
    );
    let verified = cluster
        .primary
        .store
        .verify_email(&direct.verified_query_code, &direct.verified_query_token);
    assert!(verified.success, "profile verification did not succeed");
    let overwritten = run_output_in(
        bin,
        &[
            "vault",
            "contact",
            "receive",
            &direct.publish_code,
            "received",
            "--server",
            &cluster.primary_url(),
            "--fingerprint",
            &direct.contact_fingerprint,
            "--fingerprint-channel",
            "phone-call-to-owner",
            "--overwrite",
        ],
        &vault_root,
        &agent_root,
    );
    assert_success(&overwritten);

    let json_output = run_output_in(
        bin,
        &[
            "vault",
            "profile",
            "publish",
            "--server",
            &cluster.primary_url(),
            "--format",
            "json",
        ],
        &vault_root,
        &agent_root,
    );
    assert_success(&json_output);
    let data: serde_json::Value = serde_json::from_slice(&json_output.stdout).unwrap();
    assert_eq!(data["published"], true);
    assert_eq!(data["email"], "alice@example.test");
    assert!(data["verification_expires_at_unix_ms"].is_u64());
    assert!(data.get("verification_url").is_none());
    let mut json_profile = PublishedProfile {
        publish_code: data["publish_code"].as_str().unwrap().to_owned(),
        contact_fingerprint: data["contact_fingerprint"].as_str().unwrap().to_owned(),
        verified_query_code: String::new(),
        verified_query_token: String::new(),
    };
    fill_development_verification(&mut json_profile, &cluster.primary.store);
    assert!(
        cluster
            .primary
            .store
            .verify_email(
                &json_profile.verified_query_code,
                &json_profile.verified_query_token,
            )
            .success
    );
    let received = run_output_in(
        bin,
        &[
            "vault",
            "contact",
            "receive",
            &json_profile.publish_code,
            "json-contact",
            "--server",
            &cluster.primary_url(),
            "--fingerprint",
            &json_profile.contact_fingerprint,
            "--fingerprint-channel",
            "phone-call-to-owner",
        ],
        &vault_root,
        &agent_root,
    );
    assert_success(&received);
    let listed = run_output_in(bin, &["vault", "contact", "list"], &vault_root, &agent_root);
    assert_success(&listed);
    assert!(String::from_utf8_lossy(&listed.stdout).contains("json-contact"));
}

#[test]
#[ignore = "requires local TCP sockets; run explicitly on a host with loopback networking"]
fn cli_publish_can_be_received_from_failover_path() {
    if !has_loopback_sockets() {
        eprintln!("skipping local-socket e2e test in restricted environment");
        return;
    }
    let bin = env!("CARGO_BIN_EXE_lockbox");
    let cluster = TwoServerCluster::start("cli-failover", PeerMode::BothDirections);
    let (vault_root, agent_root) = temp_roots("cli-failover");
    let _agent_guard = common::TestAgentGuard::new(&agent_root, Some(&vault_root));
    init_vault_with_email(bin, &vault_root, &agent_root, "alice@example.test");

    let publish = publish_contact(bin, &vault_root, &agent_root, &cluster, false);
    let owner_store = cluster.owner_store(&publish.publish_code);
    let (owner_id, _secondary_id) = cluster
        .publish_locator(&publish.publish_code)
        .expect("publish code has valid locator");
    let failover_pool = cluster.pool_with_dead_server(owner_id);
    let non_owner = cluster.non_owner_store(&publish.publish_code);
    let verify =
        owner_store.verify_email(&publish.verified_query_code, &publish.verified_query_token);
    assert!(verify.success, "profile verification did not succeed");

    wait_until(
        "publish replicated to standby",
        Duration::from_secs(60),
        || cluster.standby.store.receive(&publish.publish_code).is_ok(),
    );

    let received = failover_pool
        .receive(&publish.publish_code)
        .expect("failover receive");
    let decoded = decode_contact_publish(&received.payload).expect("decode failover payload");
    assert_eq!(decoded.profile, "default");

    let non_owner_verify =
        non_owner.verify_email(&publish.verified_query_code, &publish.verified_query_token);
    assert!(
        !non_owner_verify.success,
        "non-owner should not verify publish code without owner responsibility"
    );
}

impl TwoServerCluster {
    fn publish_locator(&self, publish_code: &str) -> Option<(u8, u8)> {
        publish_code_locator(publish_code)
    }

    fn owner_store(&self, publish_code: &str) -> &PublishStore {
        let (owner_id, _) = self
            .publish_locator(publish_code)
            .expect("invalid publish locator");
        match owner_id {
            0 => self.primary.store.as_ref(),
            1 => self.standby.store.as_ref(),
            other => panic!("unexpected owner server id {other}"),
        }
    }

    fn non_owner_store(&self, publish_code: &str) -> &PublishStore {
        let (owner_id, _) = self
            .publish_locator(publish_code)
            .expect("invalid publish locator");
        match owner_id {
            0 => self.standby.store.as_ref(),
            1 => self.primary.store.as_ref(),
            other => panic!("unexpected owner server id {other}"),
        }
    }
}

struct PublishedProfile {
    publish_code: String,
    contact_fingerprint: String,
    verified_query_code: String,
    verified_query_token: String,
}

fn publish_contact(
    bin: &str,
    vault_root: &PathBuf,
    agent_root: &PathBuf,
    cluster: &TwoServerCluster,
    nested: bool,
) -> PublishedProfile {
    let topology_url = cluster.topology_url();
    let mut args = vec!["vault", "profiles"];
    if nested {
        args.extend(["default", "keys"]);
    }
    args.extend([
        "publish",
        "--topology-url",
        &topology_url,
        "--ttl",
        "300",
        "--max-receives",
        "10",
    ]);
    let publish = run_output_in(bin, &args, vault_root, agent_root);
    assert_success(&publish);
    let text = String::from_utf8_lossy(&publish.stdout);
    assert!(text.contains("Check your inbox and click the verification link"));
    assert!(text.contains("Do not send it alongside the publish code"));
    assert!(!text.contains("published=yes"));
    assert!(!text.contains("verification_url="));
    let mut published = PublishedProfile {
        publish_code: text
            .lines()
            .find_map(|line| line.strip_prefix("Share this publish code with the recipient: "))
            .unwrap()
            .to_owned(),
        contact_fingerprint: text
            .lines()
            .find_map(|line| line.strip_prefix("Fingerprint: "))
            .unwrap()
            .to_owned(),
        verified_query_code: String::new(),
        verified_query_token: String::new(),
    };
    let owner = cluster.owner_store(&published.publish_code);
    fill_development_verification(&mut published, owner);
    published
}

fn publish_contact_to_server(
    bin: &str,
    vault_root: &PathBuf,
    agent_root: &PathBuf,
    server: &str,
    store: &PublishStore,
) -> PublishedProfile {
    let publish = run_output_in(
        bin,
        &[
            "vault",
            "profile",
            "publish",
            "--format",
            "key-value",
            "--server",
            server,
            "--ttl",
            "300",
            "--max-receives",
            "10",
        ],
        vault_root,
        agent_root,
    );
    assert_success(&publish);
    let mut published = parse_publish_output(&String::from_utf8_lossy(&publish.stdout));
    fill_development_verification(&mut published, store);
    published
}

fn init_vault_with_email(bin: &str, vault_root: &PathBuf, agent_root: &PathBuf, email: &str) {
    run_success(bin, vault_root, agent_root, &["vault", "create"]);
    run_success(
        bin,
        vault_root,
        agent_root,
        &["vault", "profile", "email", "default", email],
    );
}

fn parse_publish_output(text: &str) -> PublishedProfile {
    let mut publish_code = None;
    let mut contact_fingerprint = None;
    assert!(!text.contains("verification_url="));

    for line in text.lines() {
        if let Some(value) = line.strip_prefix("publish_code=") {
            publish_code = Some(value.to_string());
            continue;
        }
        if let Some(value) = line.strip_prefix("contact_fingerprint=") {
            contact_fingerprint = Some(value.to_string());
            continue;
        }
    }

    let publish_code = publish_code.expect("publish output did not include publish_code");
    let contact_fingerprint =
        contact_fingerprint.expect("publish output did not include contact_fingerprint");
    PublishedProfile {
        publish_code,
        contact_fingerprint,
        verified_query_code: String::new(),
        verified_query_token: String::new(),
    }
}

fn fill_development_verification(published: &mut PublishedProfile, store: &PublishStore) {
    let url = store
        .pending_verification_url_for_development(&published.publish_code)
        .expect("development server retained verification URL locally");
    (
        published.verified_query_code,
        published.verified_query_token,
    ) = verification_query_parts(&url);
}

fn verification_query_parts(url: &str) -> (String, String) {
    let query = url
        .split_once('?')
        .expect("verification url missing query")
        .1;
    let mut code = None;
    let mut token = None;
    for part in query.split('&') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        match key {
            "code" => code = Some(value.to_string()),
            "token" => token = Some(value.to_string()),
            _ => {}
        }
    }

    (
        code.expect("verification url missing code"),
        token.expect("verification url missing token"),
    )
}

fn run_output_in(bin: &str, args: &[&str], vault_root: &PathBuf, agent_root: &PathBuf) -> Output {
    // Arguments and captured output can contain ephemeral private backup keys
    // and verification tokens. Keep diagnostics to fixed operation labels.
    let operation = match args {
        ["vault", "create", ..] => "vault initialization",
        ["profile", "publish", ..] => "profile publication",
        ["contact", "receive", ..] => "contact receipt",
        ["session", "stop", ..] => "session stop",
        _ => "fixture CLI operation",
    };
    println!("CLI operation: {operation}");
    let started = Instant::now();
    let output = Command::new(bin)
        .args(args)
        .env("LOCKBOX_KEY", "test-key")
        .env("LOCKBOX_VAULT_PASSWORD", "test-vault-password")
        .env("LOCKBOX_SESSION_AGENT_DIR", agent_root)
        .env("LOCKBOX_SESSION_AGENT_LOG", agent_log_path(agent_root))
        .env("LOCKBOX_VAULT_DIR", vault_root)
        // This owned loopback fixture tests publication and persisted receive,
        // not host suspend capability. Do not inherit the developer's policy.
        .env("LOCKBOX_AGENT_PREVENT_SLEEP", "false")
        .env("LOCKBOX_AGENT_TERMINATE_ON_SUSPEND", "false")
        .output()
        .unwrap();
    println!("CLI status: {}", output.status);
    println!("CLI duration: {:?}", started.elapsed());
    println!(
        "CLI output bytes: stdout={}, stderr={}",
        output.stdout.len(),
        output.stderr.len()
    );
    output
}

fn run_success(bin: &str, vault_root: &PathBuf, agent_root: &PathBuf, args: &[&str]) {
    let output = run_output_in(bin, args, vault_root, agent_root);
    assert_success(&output);
}

fn agent_log_path(agent_root: &Path) -> PathBuf {
    agent_root.join("agent.log")
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "command failed: status={}, stdout_bytes={}, stderr_bytes={}",
        output.status,
        output.stdout.len(),
        output.stderr.len(),
    );
}

enum PeerMode {
    BothDirections,
}

struct TwoServerCluster {
    _guard: TestTempDir,
    primary: RunningServer,
    standby: RunningServer,
    topology_servers: Vec<TopologyServer>,
    topology_routes: Vec<TopologyRoute>,
}

impl TwoServerCluster {
    fn start(name: &str, peer_mode: PeerMode) -> Self {
        let guard = TestTempDir::new(&format!("lockbox-publish-e2e-{name}"));
        let primary_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let standby_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let primary_addr = primary_listener.local_addr().unwrap();
        let standby_addr = standby_listener.local_addr().unwrap();

        let primary_url = publish_url(primary_addr);
        let standby_url = publish_url(standby_addr);
        let primary_replicate_url = replicate_url(primary_addr);
        let standby_replicate_url = replicate_url(standby_addr);

        let topology_servers = vec![
            TopologyServer {
                id: 0,
                url: primary_url.clone(),
                status: ServerStatus::Active,
                last_seen_ms: None,
            },
            TopologyServer {
                id: 1,
                url: standby_url.clone(),
                status: ServerStatus::Promoted,
                last_seen_ms: None,
            },
        ];
        let topology_routes = vec![
            TopologyRoute {
                owner_id: 0,
                primary_id: 0,
                failover_ids: vec![1],
            },
            TopologyRoute {
                owner_id: 1,
                primary_id: 1,
                failover_ids: vec![0],
            },
        ];

        let mut primary_config = config(
            0,
            primary_addr,
            guard.path().join("primary"),
            topology_servers.clone(),
            topology_routes.clone(),
            Vec::new(),
            Vec::new(),
        );
        let mut standby_config = config(
            1,
            standby_addr,
            guard.path().join("standby"),
            topology_servers.clone(),
            topology_routes.clone(),
            vec![0],
            Vec::new(),
        );

        match peer_mode {
            PeerMode::BothDirections => {
                primary_config.replication_peer_urls = vec![standby_replicate_url.clone()];
                standby_config.replication_peer_urls = vec![primary_replicate_url.clone()];
            }
        }

        let primary = RunningServer::start(primary_listener, primary_config);
        let standby = RunningServer::start(standby_listener, standby_config);

        Self {
            _guard: guard,
            primary,
            standby,
            topology_servers,
            topology_routes,
        }
    }

    fn pool_with_dead_server(&self, dead_server_id: u8) -> PublishClientPool {
        let mut servers = self.topology_servers.clone();
        if let Some(server) = servers
            .iter_mut()
            .find(|server| server.id == dead_server_id)
        {
            server.url = unused_publish_url();
        }
        let topology = revault_publish_protocol::ClusterTopology {
            cluster_id: "cli-integration".to_string(),
            version: 1,
            servers,
            routes: self.topology_routes.clone(),
        };
        PublishClientPool::from_topology(&topology)
            .unwrap()
            .with_timeout(Duration::from_millis(150))
            .with_retry_policy(100, Duration::from_millis(5), Duration::from_millis(250))
    }

    fn primary_url(&self) -> String {
        self.primary.publish_url()
    }

    fn topology_url(&self) -> String {
        format!(
            "{}/v1/topology",
            self.primary_url().trim_end_matches("/v1/publish")
        )
    }
}

struct RunningServer {
    addr: SocketAddr,
    store: std::sync::Arc<PublishStore>,
}

impl RunningServer {
    fn start(listener: TcpListener, config: ServerConfig) -> Self {
        let addr = listener.local_addr().unwrap();
        let store = std::sync::Arc::new(PublishStore::open(config).unwrap());
        let server_store = std::sync::Arc::clone(&store);
        thread::spawn(move || {
            let _ = run_listener(listener, server_store);
        });
        wait_for_http(addr);
        Self { addr, store }
    }

    fn publish_url(&self) -> String {
        publish_url(self.addr)
    }
}

fn config(
    server_id: u8,
    addr: SocketAddr,
    state_dir: PathBuf,
    topology_servers: Vec<TopologyServer>,
    topology_routes: Vec<TopologyRoute>,
    promoted_owner_ids: Vec<u8>,
    replication_peer_urls: Vec<String>,
) -> ServerConfig {
    ServerConfig {
        bind_addr: addr.to_string(),
        state_dir,
        server_id,
        cluster_id: "e2e".to_string(),
        public_url: Some(publish_url(addr)),
        topology_version: 1,
        topology_servers,
        topology_routes,
        replication_token: Some(REPLICATION_TOKEN.to_string()),
        replication_peer_urls,
        promoted_owner_ids,
        max_payload_bytes: 8 * 1024,
        verification_ttl: Duration::from_secs(1800),
        default_receive_ttl: Duration::from_secs(600),
        max_receive_ttl: Duration::from_secs(600),
        shard_count: 4,
        developer_mode: true,
        benchmark_requests: 0,
        benchmark_payload_bytes: 0,
        benchmark_concurrency: 0,
        benchmark_preload_published_payloads: 0,
        max_receives_per_publish: 64,
        compact_min_bytes: 1024 * 1024,
        index_cache_entries: 100_000,
        rate_limit_per_minute: 0,
        rate_limit_burst: 1_000,
        verification_email_rate_limit_per_hour: 0,
        verification_email_ip_rate_limit_per_hour: 0,
        ..ServerConfig::default()
    }
}

fn publish_url(addr: SocketAddr) -> String {
    format!("http://{addr}/v1/publish")
}

fn replicate_url(addr: SocketAddr) -> String {
    format!("http://{addr}/v1/replicate")
}

fn unused_publish_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    publish_url(addr)
}

fn wait_for_http(addr: SocketAddr) {
    wait_until("server listener", Duration::from_secs(5), || {
        std::net::TcpStream::connect(addr).is_ok()
    });
}

fn wait_until(label: &str, timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if predicate() {
            return;
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for {label}");
}

fn temp_roots(label: &str) -> (PathBuf, PathBuf) {
    let vault_root = temp_dir(&format!("{label}-vault"));
    // The shared helper owns a private, bounded-length socket directory.
    let agent_root = common::agent_socket_dir(&temp_dir(&format!("{label}-agent")));
    // Let the CLI create its private Vault directory, even under umask 0002.
    assert!(!vault_root.exists());
    (vault_root, agent_root)
}

fn has_loopback_sockets() -> bool {
    match TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => {
            drop(listener);
            true
        }
        Err(error) if error.kind() == ErrorKind::PermissionDenied => false,
        Err(error) => panic!("unable to bind 127.0.0.1:0 for local e2e server: {error}"),
    }
}

fn temp_dir(label: &str) -> PathBuf {
    unique_dir_path("lockbox-cli-publish", label)
}
