mod lockbox_config;
use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::{error::ErrorKind, Arg, ArgAction, ArgMatches, Command};
use install::{
    install_systemd, print_status, service_can_write_path, start_systemd, stop_systemd,
    uninstall_systemd, CONFIG_PATH,
};
use revault_key_server::{install, server, server_log, store};
use revault_publish_protocol::{ServerStatus, TopologyRoute, TopologyServer};
use server::{bench_http, bench_http_flow, bench_http_receive, run_server};
use server_log::{log_server_event, log_timestamp};
use store::{PublishStore, ServerConfig, SmtpTlsMode};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if server_log::uses_service_journal() {
                // Journald adds the timestamp and reads the syslog priority prefix.
                eprintln!("<3>ERROR {err}");
            } else {
                eprintln!("{} ERROR {err}", log_timestamp());
                log_server_event(format!("ERROR command failed: {err}"));
            }
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    revault_lockbox_api::check_crypto_support()?;
    rind_rustls::default_provider()
        .install_default()
        .map_err(|_| "a TLS provider was already installed")?;
    let mut args: Vec<String> = env::args().skip(1).collect();
    let wants_help = args.iter().any(|arg| arg == "--help" || arg == "-h");
    let wants_version = args.iter().any(|arg| arg == "--version" || arg == "-V");
    let wants_verbose = args.iter().any(|arg| arg == "--verbose" || arg == "-v");
    let root_help = args.first().is_some_and(|arg| arg == "help")
        || (args.first().is_some_and(|arg| arg.starts_with('-')) && wants_help);
    if root_help {
        key_server_command(wants_verbose || args.iter().any(|arg| arg == "--dev")).print_help()?;
        println!();
        return Ok(());
    }
    // `--verbose` changes the help surface only. Remove it before passing
    // arguments to the selected command or the server configuration parser.
    args.retain(|arg| arg != "--verbose" && arg != "-v");
    if args.is_empty() || (!wants_version && args.first().is_some_and(|arg| arg.starts_with('-'))) {
        args.insert(0, "run".to_string());
    }
    let mut argv = vec!["revault_key_server".to_string()];
    argv.extend(args.iter().cloned());
    let matches = match key_server_command(wants_verbose || args.iter().any(|arg| arg == "--dev"))
        .try_get_matches_from(argv)
    {
        Ok(matches) => matches,
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            err.print()?;
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };
    match matches.subcommand() {
        Some(("encrypt-state", cmd)) => {
            let (config, _) = service_config(cmd, false)?;
            store::encrypt_state(config, Path::new(cmd.get_one::<String>("from").unwrap()))?;
            println!("Encrypted state verified. The original directory is unchanged.");
        }
        Some(("run", cmd)) => {
            let mut options = args[1..].to_vec();
            if !cmd.get_flag("dev") && !cmd.contains_id("config") {
                options.splice(0..0, ["--config".to_string(), CONFIG_PATH.to_string()]);
            }
            let config = config_from_args(options)?;
            if config
                .promoted_owner_ids
                .contains(&config.exchange_owner_id)
            {
                print_fencing_help();
            }
            let bind = config.bind_addr.clone();
            let acme = config.acme.clone();
            if !acme.domain.is_empty() {
                acme.validate(&bind)?;
            }
            println!("reVault key server starting");
            println!("  bind address: {bind}");
            println!("  state directory: {}", config.state_dir.display());
            println!(
                "  public URL: {}",
                config.public_url.as_deref().unwrap_or("not configured")
            );
            let state_dir = config.state_dir.clone();
            let store = Arc::new(PublishStore::open(config).map_err(|err| {
                format!(
                    "could not open server state at {}: {err}",
                    state_dir.display()
                )
            })?);
            store.start_topology_background();
            if acme.domain.is_empty() {
                run_server(&bind, store)?;
            } else {
                revault_key_server::tls::run_https(&bind, acme, store)?;
            }
        }
        Some(("install", command)) => {
            #[cfg(target_os = "linux")]
            elevate_install_if_needed(&args[1..])?;
            let (config, (path, profile, owner)) = service_config(command, true)?;
            PublishStore::check_storage_key(&config)?;
            install_systemd(&path, &profile, &owner)?;
        }
        Some(("uninstall", command)) => uninstall_systemd(command.get_flag("purge-data"))?,
        Some(("start", _)) => start_systemd()?,
        Some(("stop", _)) => stop_systemd()?,
        Some(("doctor", cmd)) => print_doctor(cmd)?,
        Some(("fencing-help", _)) => print_fencing_help(),
        Some(("resync-peer", cmd)) => {
            let (mut config_args, peer_url) = split_peer_url_args(args[1..].to_vec())?;
            if !cmd.get_flag("dev") && !cmd.contains_id("config") {
                let (path, profile, owner) = selection(cmd);
                config_args.splice(0..0, ["--config".to_string(), path]);
                if !cmd.contains_id("profile") {
                    config_args.extend(["--profile".into(), profile]);
                }
                if !cmd.contains_id("owner") && !owner.is_empty() {
                    config_args.extend(["--owner".into(), owner]);
                }
            }
            let config = config_from_args(config_args)?;
            let store = PublishStore::open(config)?;
            let sent = store.resync_peer(&peer_url)?;
            println!("resynced_live_publishes={sent}");
        }
        Some(("bench-store", _)) => {
            let config = config_from_args(args[1..].to_vec())?;
            require_dev_command(&config, "bench-store")?;
            store::bench_store(config)?;
        }
        Some(("bench-http", _)) => {
            let config = config_from_args(args[1..].to_vec())?;
            require_dev_command(&config, "bench-http")?;
            bench_http(config)?;
        }
        Some(("bench-http-receive", _)) => {
            let config = config_from_args(args[1..].to_vec())?;
            require_dev_command(&config, "bench-http-receive")?;
            bench_http_receive(config)?;
        }
        Some(("bench-http-flow", _)) => {
            let config = config_from_args(args[1..].to_vec())?;
            require_dev_command(&config, "bench-http-flow")?;
            bench_http_flow(config)?;
        }
        _ => {
            key_server_command(false).print_help()?;
            println!();
        }
    }
    Ok(())
}

fn key_server_command(show_developer_help: bool) -> Command {
    Command::new("revault_key_server")
        .version(env!("CARGO_PKG_VERSION"))
        .about("High-throughput reVault key rendezvous server")
        .after_help(format!("Version: {}", env!("CARGO_PKG_VERSION")))
        .arg(
            Arg::new("verbose")
                .long("verbose")
                .short('v')
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Show developer and benchmark commands in help output"),
        )
        .subcommand(
            selection_args(
                Command::new("encrypt-state")
                    .about("Copy stopped plaintext state to a new protected state_dir"),
            )
            .arg(Arg::new("from").long("from").required(true)),
        )
        .subcommand(add_config_args(
            Command::new("run").about("Run the key server"),
            show_developer_help,
        ))
        .subcommand(selection_args(
            Command::new("install")
                .about("Install or upgrade using a signed configuration Lockbox"),
        ))
        .subcommand(
            Command::new("uninstall")
                .about("Uninstall the system service")
                .arg(
                    Arg::new("purge-data")
                        .long("purge-data")
                        .action(ArgAction::SetTrue)
                        .help("Remove persisted service data"),
                ),
        )
        .subcommand(Command::new("start").about("Start the system service"))
        .subcommand(Command::new("stop").about("Stop the system service"))
        .subcommand(selection_args(
            Command::new("doctor").about("Check the installed service and configuration"),
        ))
        .subcommand(
            Command::new("fencing-help")
                .about("Show the required steps to fence an old relay before promotion"),
        )
        .subcommand(add_config_args(
            Command::new("resync-peer")
                .about("Resync live publishes to a peer")
                .arg(
                    Arg::new("peer-url")
                        .long("peer-url")
                        .value_name("URL")
                        .num_args(1)
                        .required(true)
                        .help("Peer /v1/replicate URL"),
                ),
            show_developer_help,
        ))
        .subcommand(add_config_args(
            Command::new("bench-store")
                .about("Benchmark the store")
                .hide(!show_developer_help),
            show_developer_help,
        ))
        .subcommand(add_config_args(
            Command::new("bench-http")
                .about("Benchmark publish over HTTP")
                .hide(!show_developer_help),
            show_developer_help,
        ))
        .subcommand(add_config_args(
            Command::new("bench-http-receive")
                .about("Benchmark receive over HTTP")
                .hide(!show_developer_help),
            show_developer_help,
        ))
        .subcommand(add_config_args(
            Command::new("bench-http-flow")
                .about("Benchmark publish/receive flow over HTTP")
                .hide(!show_developer_help),
            show_developer_help,
        ))
}

#[cfg(target_os = "linux")]
fn elevate_install_if_needed(options: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::process::CommandExt;

    // SAFETY: geteuid takes no arguments and has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return Ok(());
    }
    // Resolve before sudo changes PATH. Replace this process so prompts,
    // signals and the installer's exit status pass through unchanged.
    let executable = env::current_exe()?;
    let err = install_command(&executable, options).exec();
    Err(format!(
        "could not start sudo to install {}: {err}. Run this executable as root.",
        executable.display()
    )
    .into())
}

#[cfg(target_os = "linux")]
fn install_command(executable: &Path, options: &[String]) -> std::process::Command {
    let mut sudo = std::process::Command::new("sudo");
    sudo.args(["-u", "root", "--"])
        .arg(executable)
        .arg("install");
    sudo.args(options);
    sudo
}

fn selection_args(command: Command) -> Command {
    command
        .arg(
            Arg::new("config")
                .long("config")
                .help("Configuration Lockbox (default /etc/revault/key-server.lbox)"),
        )
        .arg(
            Arg::new("profile")
                .long("profile")
                .help("Machine Vault Profile (default default)"),
        )
        .arg(
            Arg::new("owner")
                .long("owner")
                .help("Expected Lockbox owner signing fingerprint"),
        )
}

type Selection = (String, String, String);
fn selection(cmd: &ArgMatches) -> Selection {
    let (mut path, mut profile, mut owner) = install::installed_options()
        .unwrap_or_else(|| (CONFIG_PATH.into(), "default".into(), String::new()));
    for (key, target) in [
        ("config", &mut path),
        ("profile", &mut profile),
        ("owner", &mut owner),
    ] {
        if let Some(arg) = cmd.get_one::<String>(key) {
            target.clone_from(arg);
        }
    }
    (path, profile, owner)
}

fn service_config(
    cmd: &ArgMatches,
    installing: bool,
) -> Result<(ServerConfig, Selection), Box<dyn std::error::Error>> {
    let (path, profile, pin) = selection(cmd);
    if installing
        && env::var_os("LOCKBOX_VAULT_DIR")
            .is_some_and(|dir| Path::new(&dir) != Path::new(install::VAULT_DIR))
    {
        return Err(
            "the installed service requires its dedicated Vault in /etc/revault/vault".into(),
        );
    }
    let mut config = ServerConfig::default();
    let owner = lockbox_config::load(
        &mut config,
        &path,
        &profile,
        (!pin.is_empty()).then_some(pin.as_str()),
    )?;
    println!("Configuration Lockbox: {path}\nMachine Profile: {profile}\nOwner: {owner}");
    Ok((config, (path, profile, owner)))
}

fn print_doctor(cmd: &ArgMatches) -> Result<(), Box<dyn std::error::Error>> {
    print_status(&selection(cmd).0)?;
    let (config, _) = service_config(cmd, false)?;

    println!();
    println!("Application configuration on disk");
    println!("  Configuration is valid: YES");
    println!("  Configuration protection: signed Lockbox unlocked");
    println!("  Database encryption configured: XChaCha20-Poly1305");
    if PublishStore::check_storage_key(&config)? {
        println!("  Database key matches existing state: YES");
    } else {
        println!("  Database key check: no existing state");
    }
    println!("  Bind address: {}", config.bind_addr);
    if !config.acme.domain.is_empty() {
        config.acme.validate(&config.bind_addr)?;
        println!("  Native HTTPS: {}", config.acme.domain);
        println!(
            "  Let's Encrypt production: {}",
            doctor_yes_no(config.acme.production)
        );
        println!("  ACME HTTP-01 port: {}", config.acme.http_port);
    }
    println!(
        "  Public URL: {}",
        config.public_url.as_deref().unwrap_or("not configured")
    );
    println!("  State directory: {}", config.state_dir.display());
    println!(
        "  State directory present: {}",
        doctor_yes_no(config.state_dir.exists())
    );
    println!(
        "  Service account can write it: {}",
        service_can_write_path(&config.state_dir.display().to_string())
    );
    let topology = PublishStore::build_initial_topology(&config);
    println!("  Topology servers: {}", topology.servers.len());
    println!("  Topology routes: {}", topology.routes.len());
    println!("  Exchange owner: {}", config.exchange_owner_id);
    if !config.promoted_owner_ids.is_empty() {
        print_fencing_help();
    }

    if config.public_url.is_none() {
        println!(
            "  Warning: public URL is not configured; external clients cannot route reliably."
        );
    }
    if !config.state_dir.exists() {
        println!("  Warning: the state directory will be created when the service starts.");
    }
    if !config.state_dir.starts_with("/var/lib/revault-key-server") {
        println!("  Warning: this is a legacy state directory. The current default is /var/lib/revault-key-server.");
        println!("  Migrate its data and update state_dir before starting the renamed service.");
    }
    println!("\nVerification email (using settings on disk)");
    if config.smtp_host.is_none() || (config.smtp_from.is_none() && config.smtp_username.is_none())
    {
        println!(
            "  SMTP check skipped. Configure smtp_host and a sender to enable verification email."
        );
        return Ok(());
    }
    println!(
        "  Checking SMTP connection ({:?}, port {}) without sending mail.",
        config.smtp_tls, config.smtp_port
    );
    revault_key_server::smtp::check(&config)
        .map_err(|reason| format!("SMTP check failed: {reason}"))?;
    println!("  SMTP connection: OK");
    if config.smtp_username.is_some() {
        println!("  SMTP authentication: OK");
    } else {
        println!("  SMTP authentication: not configured (unauthenticated relay)");
    }
    Ok(())
}

fn doctor_yes_no(value: bool) -> &'static str {
    if value {
        "YES"
    } else {
        "NO"
    }
}

fn print_fencing_help() {
    println!(
        r#"
Relay promotion requires fencing the OLD active host first.
Changing promoted_owner on this host does not stop or fence the old relay.

1. Remove the old host from the load balancer and block inbound traffic to ALL
   its relay listeners at the firewall or cloud security group. Include direct
   client access and replication traffic; changing DNS alone is insufficient.
2. On the OLD host, stop and disable the installed service:
     sudo systemctl disable --now revault_key_server.service
     systemctl is-active revault_key_server.service
   Confirm it is inactive. Disable any container/orchestrator/watchdog restart
   policy too. If the host is unreachable, fence it from the hypervisor/cloud
   control plane: power it off and disable automatic recovery/replacement.
3. Verify the OLD host cannot serve requests through either the public route or
   its direct address, and that the control plane confirms the fence. A timeout
   alone does not prove fencing: it may only indicate a network partition.
4. Verify the standby has the acknowledged exchange state. Configure
   promoted_owner for the failed exchange_owner_id, start the standby and move
   the existing HTTPS origin to it. Keep the old host fenced.
5. Before returning the old host, keep public access blocked, resynchronize it
   from the active relay and verify the result. Stop/fence the replacement before
   restoring the original owner and removing promotion.

This command only prints guidance. It has not changed or verified any remote
firewall, service or power state. Do not promote without a confirmed fence.
"#
    );
}

fn config_command(dev_help: bool) -> Command {
    add_config_args(Command::new("config"), dev_help)
}

fn add_config_args(command: Command, dev_help: bool) -> Command {
    selection_args(command)
        .arg(config_arg("bind", "bind", "ADDR", false, dev_help))
        .arg(
            Arg::new("dev")
                .long("dev")
                .action(ArgAction::SetTrue)
                .help("Enable developer/test command-line overrides"),
        )
        .arg(config_arg(
            "acme-domain",
            "acme-domain",
            "VALUE",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "acme-email",
            "acme-email",
            "VALUE",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "acme-cache-dir",
            "acme-cache-dir",
            "VALUE",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "acme-http-port",
            "acme-http-port",
            "VALUE",
            true,
            dev_help,
        ))
        .arg(config_arg("state-dir", "state-dir", "PATH", true, dev_help))
        .arg(config_arg("server-id", "server-id", "N", true, dev_help))
        .arg(config_arg("cluster-id", "cluster-id", "ID", true, dev_help))
        .arg(config_arg(
            "public-url",
            "public-url",
            "URL",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "topology-version",
            "topology-version",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "topology-token",
            "topology-token",
            "TOKEN",
            true,
            dev_help,
        ))
        .arg(repeated_config_arg(
            "topology-server",
            "topology-server",
            "ID=URL[,STATUS]",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "topology-stale-after-ms",
            "topology-stale-after-ms",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "topology-heartbeat-interval-ms",
            "topology-heartbeat-interval-ms",
            "N",
            true,
            dev_help,
        ))
        .arg(repeated_config_arg(
            "route",
            "route",
            "OWNER=PRIMARY[,FAILOVER...]",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "replication-token",
            "replication-token",
            "TOKEN",
            true,
            dev_help,
        ))
        .arg(repeated_config_arg(
            "replication-peer-url",
            "replication-peer-url",
            "URL",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "origin-epoch",
            "origin-epoch",
            "N",
            true,
            dev_help,
        ))
        .arg(repeated_config_arg(
            "promoted-owner",
            "promoted-owner",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg("requests", "requests", "N", true, dev_help))
        .arg(config_arg(
            "payload-bytes",
            "payload-bytes",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "concurrency",
            "concurrency",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "preload-published-payloads",
            "preload-published-payloads",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "compact-min-bytes",
            "compact-min-bytes",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "rate-limit-per-minute",
            "rate-limit-per-minute",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "rate-limit-burst",
            "rate-limit-burst",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "verification-ttl-seconds",
            "verification-ttl-seconds",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "default-receive-ttl-seconds",
            "default-receive-ttl-seconds",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "max-receive-ttl-seconds",
            "max-receive-ttl-seconds",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg("smtp-host", "smtp-host", "HOST", true, dev_help))
        .arg(config_arg("smtp-port", "smtp-port", "N", true, dev_help))
        .arg(config_arg(
            "smtp-username",
            "smtp-username",
            "USER",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "smtp-password",
            "smtp-password",
            "PASS",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "smtp-from",
            "smtp-from",
            "EMAIL",
            true,
            dev_help,
        ))
        .arg(config_arg("smtp-tls", "smtp-tls", "MODE", true, dev_help))
        .arg(config_arg(
            "smtp-timeout-seconds",
            "smtp-timeout-seconds",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "verification-email-subject",
            "verification-email-subject",
            "TEXT",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "verification-email-template",
            "verification-email-template",
            "TEXT",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "verification-email-rate-limit-per-hour",
            "verification-email-rate-limit-per-hour",
            "N",
            true,
            dev_help,
        ))
        .arg(config_arg(
            "verification-email-ip-rate-limit-per-hour",
            "verification-email-ip-rate-limit-per-hour",
            "N",
            true,
            dev_help,
        ))
}

fn config_arg(
    id: &'static str,
    long: &'static str,
    value_name: &'static str,
    dev_only: bool,
    dev_help: bool,
) -> Arg {
    let mut arg = Arg::new(id).long(long).value_name(value_name).num_args(1);
    if dev_only && !dev_help {
        arg = arg.hide(true);
    }
    arg
}

fn repeated_config_arg(
    id: &'static str,
    long: &'static str,
    value_name: &'static str,
    dev_only: bool,
    dev_help: bool,
) -> Arg {
    config_arg(id, long, value_name, dev_only, dev_help).action(ArgAction::Append)
}

fn validate_config_args_with_clap(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let mut argv = vec!["config".to_string()];
    argv.extend(args.iter().cloned());
    let matches =
        config_command(args.iter().any(|arg| arg == "--dev")).try_get_matches_from(argv)?;
    validate_config_matches(&matches)
}

fn validate_config_matches(matches: &ArgMatches) -> Result<(), Box<dyn std::error::Error>> {
    if matches.get_flag("dev") {
        return Ok(());
    }
    for id in DEV_OPTION_IDS {
        if matches.contains_id(id) {
            return Err(format!(
                "option `--{id}` requires --dev; put server configuration in --config PATH"
            )
            .into());
        }
    }
    Ok(())
}

const DEV_OPTION_IDS: &[&str] = &[
    "acme-domain",
    "acme-email",
    "acme-cache-dir",
    "acme-http-port",
    "state-dir",
    "server-id",
    "cluster-id",
    "public-url",
    "topology-version",
    "topology-token",
    "topology-server",
    "topology-stale-after-ms",
    "topology-heartbeat-interval-ms",
    "route",
    "replication-token",
    "replication-peer-url",
    "origin-epoch",
    "promoted-owner",
    "requests",
    "payload-bytes",
    "concurrency",
    "preload-published-payloads",
    "compact-min-bytes",
    "rate-limit-per-minute",
    "rate-limit-burst",
    "verification-ttl-seconds",
    "default-receive-ttl-seconds",
    "max-receive-ttl-seconds",
    "smtp-host",
    "smtp-port",
    "smtp-username",
    "smtp-password",
    "smtp-from",
    "smtp-tls",
    "smtp-timeout-seconds",
    "verification-email-subject",
    "verification-email-template",
    "verification-email-rate-limit-per-hour",
    "verification-email-ip-rate-limit-per-hour",
];

fn require_dev_command(
    config: &ServerConfig,
    command: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if !config.developer_mode {
        return Err(format!("command `{command}` requires --dev").into());
    }
    Ok(())
}

fn print_help(dev: bool) {
    println!("Usage:");
    println!("  revault_key_server run [--config PATH] [--bind ADDR] [--dev]");
    println!("  revault_key_server install [--config PATH] [--profile NAME] [--owner FINGERPRINT]");
    println!("  revault_key_server uninstall [--purge-data]");
    println!("  revault_key_server start");
    println!("  revault_key_server stop");
    println!("  revault_key_server doctor");
    println!("  revault_key_server resync-peer [--config PATH] --peer-url URL");
    if dev {
        println!("  revault_key_server bench-store [--dev options]");
        println!("  revault_key_server bench-http [--dev options]");
        println!("  revault_key_server bench-http-receive [--dev options]");
        println!("  revault_key_server bench-http-flow [--dev options]");
    }
    println!();
    println!("Options:");
    println!("  --config PATH         Configuration Lockbox (default {CONFIG_PATH})");
    println!("  --profile NAME        Machine Vault Profile (default default)");
    println!("  --owner FINGERPRINT   Expected signing fingerprint");
    println!("  --bind ADDR          Bind address for the HTTP server");
    println!("  --dev                Enable developer/test command-line overrides");
    println!("  --peer-url URL        Peer /v1/replicate URL for resync-peer");
    if !dev {
        println!("  --help --dev          Show developer/test overrides");
        return;
    }
    println!();
    println!("Developer/test options:");
    println!("  --state-dir PATH      Directory used for persisted publish store state");
    println!("  --server-id N          Server routing id, 0..35 (0..9, a..z), default 0");
    println!("  --cluster-id ID        Public topology cluster id");
    println!("  --public-url URL       External URL for this server's publish API");
    println!("  --topology-version N   Public topology version");
    println!("  --topology-token TOKEN  Shared token for topology heartbeat");
    println!(
        "  --topology-stale-after-ms N  Ignore peers that have not checked in within this age"
    );
    println!("  --topology-heartbeat-interval-ms N  Interval between topology heartbeat posts");
    println!("  --topology-server ID=URL[,STATUS]  Add server to public topology");
    println!("  --route OWNER=PRIMARY[,FAILOVER...]  Add owner routing rule");
    println!("  --replication-token TOKEN  Shared peer replication token");
    println!("  --replication-peer-url URL  Peer /v1/replicate URL");
    println!("  --origin-epoch N      Local replication epoch");
    println!("  --promoted-owner N    Serve replicated published payloads for owner id N");
    println!("  --requests N           Benchmark request count");
    println!("  --payload-bytes N      Benchmark payload size");
    println!("  --concurrency N        Benchmark concurrency");
    println!(
        "  --preload-published-payloads N     Benchmark published payloads to create before timing"
    );
    println!("  --compact-min-bytes N  Segment size before background compaction");
    println!("  --rate-limit-per-minute N  Compatibility option; use TLS proxy limits");
    println!("  --rate-limit-burst N       Compatibility option; use TLS proxy limits");
    println!("  --verification-ttl-seconds N       Email verification link lifetime");
    println!("  --default-receive-ttl-seconds N    Receive lifetime after email verification");
    println!("  --max-receive-ttl-seconds N        Maximum requested receive lifetime");
    println!("  --smtp-host HOST      SMTP server hostname");
    println!("  --smtp-port N         SMTP server port, default 587");
    println!("  --smtp-username USER  SMTP username");
    println!("  --smtp-password PASS  SMTP password or app password");
    println!("  --smtp-from EMAIL     Sender address");
    println!("  --smtp-tls MODE       starttls, tls, or none");
    println!("  --smtp-timeout-seconds N");
    println!("  --verification-email-subject TEXT");
    println!("  --verification-email-template TEXT");
    println!("  --verification-email-rate-limit-per-hour N");
    println!("  --verification-email-ip-rate-limit-per-hour N  Direct-store callers only");
}

fn split_peer_url_args(
    args: Vec<String>,
) -> Result<(Vec<String>, String), Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    let mut peer_url = None;
    let mut index = 0usize;
    while index < args.len() {
        if args[index] == "--peer-url" {
            index += 1;
            peer_url = Some(
                args.get(index)
                    .ok_or("missing value for --peer-url")?
                    .to_string(),
            );
        } else {
            out.push(args[index].clone());
        }
        index += 1;
    }
    Ok((out, peer_url.ok_or("missing --peer-url")?))
}

fn config_from_args(args: Vec<String>) -> Result<ServerConfig, Box<dyn std::error::Error>> {
    validate_config_args_with_clap(&args)?;
    let option_value = |key: &str| args.windows(2).find(|a| a[0] == key).map(|a| a[1].as_str());
    let profile = option_value("--profile");
    let pin = option_value("--owner");
    let mut config = ServerConfig::default();
    let dev_options = args.iter().any(|arg| arg == "--dev");
    let mut index = 0;
    while index < args.len() {
        let option = args[index].as_str();
        if dev_only_option(option) && !dev_options {
            return Err(format!(
                "option `{option}` requires --dev; put server configuration in --config PATH"
            )
            .into());
        }
        match option {
            "--bind" => {
                index += 1;
                config.bind_addr = args
                    .get(index)
                    .ok_or("missing value for --bind")?
                    .to_string();
            }
            "--acme-domain" | "--acme-email" | "--acme-cache-dir" | "--acme-http-port" => {
                index += 1;
                let field = option[2..].replace('-', "_").to_ascii_uppercase();
                apply_config_value(
                    &mut config,
                    &field,
                    args.get(index).ok_or("missing value")?.clone(),
                )?;
            }
            "--state-dir" => {
                index += 1;
                config.state_dir = PathBuf::from(args.get(index).ok_or("missing value")?);
            }
            "--config" => {
                index += 1;
                let path = args.get(index).ok_or("missing value")?;
                lockbox_config::load(&mut config, path, profile.unwrap_or("default"), pin)?;
            }
            "--profile" | "--owner" => {
                index += 1;
            }
            "--dev" => config.developer_mode = true,
            "--server-id" => {
                index += 1;
                config.server_id =
                    parse_server_id(args.get(index).ok_or("missing value for --server-id")?)?;
            }
            "--cluster-id" => {
                index += 1;
                config.cluster_id = args
                    .get(index)
                    .ok_or("missing value for --cluster-id")?
                    .to_string();
            }
            "--public-url" => {
                index += 1;
                config.public_url = Some(
                    args.get(index)
                        .ok_or("missing value for --public-url")?
                        .to_string(),
                );
            }
            "--topology-version" => {
                index += 1;
                config.topology_version = args
                    .get(index)
                    .ok_or("missing value for --topology-version")?
                    .parse()?;
            }
            "--topology-token" => {
                index += 1;
                config.topology_token = Some(
                    args.get(index)
                        .ok_or("missing value for --topology-token")?
                        .to_string(),
                );
            }
            "--topology-server" => {
                index += 1;
                config.topology_servers.push(parse_topology_server(
                    args.get(index).ok_or("missing value")?,
                )?);
            }
            "--topology-stale-after-ms" => {
                index += 1;
                config.topology_stale_after_ms = args
                    .get(index)
                    .ok_or("missing value for --topology-stale-after-ms")?
                    .parse()?;
            }
            "--topology-heartbeat-interval-ms" => {
                index += 1;
                config.topology_heartbeat_interval_ms = args
                    .get(index)
                    .ok_or("missing value for --topology-heartbeat-interval-ms")?
                    .parse()?;
            }
            "--route" => {
                index += 1;
                config.topology_routes.push(parse_topology_route(
                    args.get(index).ok_or("missing value")?,
                )?);
            }
            "--replication-token" => {
                index += 1;
                config.replication_token = Some(
                    args.get(index)
                        .ok_or("missing value for --replication-token")?
                        .to_string(),
                );
            }
            "--replication-peer-url" => {
                index += 1;
                config.replication_peer_urls.push(
                    args.get(index)
                        .ok_or("missing value for --replication-peer-url")?
                        .to_string(),
                );
            }
            "--origin-epoch" => {
                index += 1;
                config.origin_epoch = args
                    .get(index)
                    .ok_or("missing value for --origin-epoch")?
                    .parse()?;
            }
            "--promoted-owner" => {
                index += 1;
                config
                    .promoted_owner_ids
                    .push(args.get(index).ok_or("missing value")?.parse()?);
            }
            "--requests" => {
                index += 1;
                config.benchmark_requests = args
                    .get(index)
                    .ok_or("missing value for --requests")?
                    .parse()?;
            }
            "--payload-bytes" => {
                index += 1;
                config.benchmark_payload_bytes = args
                    .get(index)
                    .ok_or("missing value for --payload-bytes")?
                    .parse()?;
            }
            "--concurrency" => {
                index += 1;
                config.benchmark_concurrency = args
                    .get(index)
                    .ok_or("missing value for --concurrency")?
                    .parse()?;
            }
            "--preload-published-payloads" => {
                index += 1;
                config.benchmark_preload_published_payloads = args
                    .get(index)
                    .ok_or("missing value for --preload-published-payloads")?
                    .parse()?;
            }
            "--compact-min-bytes" => {
                index += 1;
                config.compact_min_bytes = args
                    .get(index)
                    .ok_or("missing value for --compact-min-bytes")?
                    .parse()?;
            }
            "--rate-limit-per-minute" => {
                index += 1;
                config.rate_limit_per_minute = args
                    .get(index)
                    .ok_or("missing value for --rate-limit-per-minute")?
                    .parse()?;
            }
            "--rate-limit-burst" => {
                index += 1;
                config.rate_limit_burst = args
                    .get(index)
                    .ok_or("missing value for --rate-limit-burst")?
                    .parse()?;
            }
            "--verification-ttl-seconds" => {
                index += 1;
                config.verification_ttl = Duration::from_secs(
                    args.get(index)
                        .ok_or("missing value for --verification-ttl-seconds")?
                        .parse()?,
                );
            }
            "--default-receive-ttl-seconds" => {
                index += 1;
                config.default_receive_ttl = Duration::from_secs(
                    args.get(index)
                        .ok_or("missing value for --default-receive-ttl-seconds")?
                        .parse()?,
                );
            }
            "--max-receive-ttl-seconds" => {
                index += 1;
                config.max_receive_ttl = Duration::from_secs(
                    args.get(index)
                        .ok_or("missing value for --max-receive-ttl-seconds")?
                        .parse()?,
                );
            }
            "--smtp-host" => {
                index += 1;
                config.smtp_host = Some(
                    args.get(index)
                        .ok_or("missing value for --smtp-host")?
                        .to_string(),
                );
            }
            "--smtp-port" => {
                index += 1;
                config.smtp_port = args
                    .get(index)
                    .ok_or("missing value for --smtp-port")?
                    .parse()?;
            }
            "--smtp-username" => {
                index += 1;
                config.smtp_username = Some(
                    args.get(index)
                        .ok_or("missing value for --smtp-username")?
                        .to_string(),
                );
            }
            "--smtp-password" => {
                index += 1;
                config.smtp_password = Some(
                    args.get(index)
                        .ok_or("missing value for --smtp-password")?
                        .to_string(),
                );
            }
            "--smtp-from" => {
                index += 1;
                config.smtp_from = Some(
                    args.get(index)
                        .ok_or("missing value for --smtp-from")?
                        .to_string(),
                );
            }
            "--smtp-tls" => {
                index += 1;
                config.smtp_tls =
                    parse_smtp_tls_mode(args.get(index).ok_or("missing value for --smtp-tls")?)?;
            }
            "--smtp-timeout-seconds" => {
                index += 1;
                config.smtp_timeout = Duration::from_secs(
                    args.get(index)
                        .ok_or("missing value for --smtp-timeout-seconds")?
                        .parse()?,
                );
            }
            "--verification-email-subject" => {
                index += 1;
                config.verification_email_subject = args
                    .get(index)
                    .ok_or("missing value for --verification-email-subject")?
                    .to_string();
            }
            "--verification-email-template" => {
                index += 1;
                config.verification_email_template = args
                    .get(index)
                    .ok_or("missing value for --verification-email-template")?
                    .to_string();
            }
            "--verification-email-rate-limit-per-hour" => {
                index += 1;
                config.verification_email_rate_limit_per_hour = args
                    .get(index)
                    .ok_or("missing value for --verification-email-rate-limit-per-hour")?
                    .parse()?;
            }
            "--verification-email-ip-rate-limit-per-hour" => {
                index += 1;
                config.verification_email_ip_rate_limit_per_hour = args
                    .get(index)
                    .ok_or("missing value for --verification-email-ip-rate-limit-per-hour")?
                    .parse()?;
            }
            "--help" | "-h" => {
                print_help(dev_options);
                std::process::exit(0);
            }
            other => return Err(format!("unknown option `{other}`").into()),
        }
        index += 1;
    }
    if !config.acme.domain.is_empty() {
        config.acme.validate(&config.bind_addr)?;
    }
    Ok(config)
}

fn dev_only_option(option: &str) -> bool {
    DEV_OPTION_IDS.contains(&option.trim_start_matches("--"))
}

fn apply_config_value(
    config: &mut ServerConfig,
    key: &str,
    value: String,
) -> Result<bool, Box<dyn std::error::Error>> {
    match key {
        "BIND_ADDR" => config.bind_addr = value,
        "ACME_DOMAIN" => config.acme.domain = value,
        "ACME_EMAIL" => config.acme.email = value,
        "ACME_CACHE_DIR" => config.acme.cache_dir = PathBuf::from(value),
        "ACME_PRODUCTION" => config.acme.production = value.parse()?,
        "ACME_HTTP_PORT" => config.acme.http_port = value.parse()?,
        "STATE_DIR" => config.state_dir = PathBuf::from(value),
        "SERVER_ID" => config.server_id = parse_server_id(&value)?,
        "CLUSTER_ID" => config.cluster_id = value,
        "PUBLIC_URL" => {
            config.public_url = if value.is_empty() { None } else { Some(value) };
        }
        "TOPOLOGY_VERSION" => config.topology_version = value.parse()?,
        "TOPOLOGY_TOKEN" => {
            config.topology_token = if value.is_empty() { None } else { Some(value) };
        }
        "TOPOLOGY_STALE_AFTER_MS" => config.topology_stale_after_ms = value.parse()?,
        "TOPOLOGY_HEARTBEAT_INTERVAL_MS" => {
            config.topology_heartbeat_interval_ms = value.parse()?;
        }
        "REPLICATION_TOKEN" => {
            config.replication_token = if value.is_empty() { None } else { Some(value) };
        }
        "REPLICATION_PEER_URL" => config.replication_peer_urls.push(value),
        "ORIGIN_EPOCH" => config.origin_epoch = value.parse()?,
        "PROMOTED_OWNER" => config.promoted_owner_ids.push(parse_server_id(&value)?),
        "COMPACT_MIN_BYTES" => config.compact_min_bytes = value.parse()?,
        "RATE_LIMIT_PER_MINUTE" => config.rate_limit_per_minute = value.parse()?,
        "RATE_LIMIT_BURST" => config.rate_limit_burst = value.parse()?,
        "VERIFICATION_TTL_SECONDS" => {
            config.verification_ttl = Duration::from_secs(value.parse()?);
        }
        "DEFAULT_RECEIVE_TTL_SECONDS" => {
            config.default_receive_ttl = Duration::from_secs(value.parse()?);
        }
        "MAX_RECEIVE_TTL_SECONDS" => {
            config.max_receive_ttl = Duration::from_secs(value.parse()?);
        }
        "SMTP_HOST" => {
            config.smtp_host = if value.is_empty() { None } else { Some(value) };
        }
        "SMTP_PORT" => config.smtp_port = value.parse()?,
        "SMTP_USERNAME" => {
            config.smtp_username = if value.is_empty() { None } else { Some(value) };
        }
        "SMTP_PASSWORD" => {
            config.smtp_password = if value.is_empty() { None } else { Some(value) };
        }
        "SMTP_FROM" => {
            config.smtp_from = if value.is_empty() { None } else { Some(value) };
        }
        "SMTP_TLS" => config.smtp_tls = parse_smtp_tls_mode(&value)?,
        "SMTP_TIMEOUT_SECONDS" => {
            config.smtp_timeout = Duration::from_secs(value.parse()?);
        }
        "VERIFICATION_EMAIL_SUBJECT" => config.verification_email_subject = value,
        "VERIFICATION_EMAIL_TEMPLATE" => config.verification_email_template = value,
        "VERIFICATION_EMAIL_RATE_LIMIT_PER_HOUR" => {
            config.verification_email_rate_limit_per_hour = value.parse()?;
        }
        "VERIFICATION_EMAIL_IP_RATE_LIMIT_PER_HOUR" => {
            config.verification_email_ip_rate_limit_per_hour = value.parse()?;
        }
        "MAX_PAYLOAD_BYTES" => config.max_payload_bytes = value.parse()?,
        "SHARD_COUNT" => config.shard_count = value.parse()?,
        "MAX_RECEIVES_PER_PUBLISH" => config.max_receives_per_publish = value.parse()?,
        "INDEX_CACHE_ENTRIES" => config.index_cache_entries = value.parse()?,
        "EXCHANGE_OWNER_ID" => config.exchange_owner_id = parse_server_id(&value)?,
        "EXCHANGE_MAX_INVITATIONS" => config.exchange_max_invitations = value.parse()?,
        "EXCHANGE_MAX_BYTES" => config.exchange_max_bytes = value.parse()?,
        "EXCHANGE_PER_IDENTITY" => config.exchange_per_identity = value.parse()?,
        "DEVELOPER_MODE" => config.developer_mode = value.parse()?,
        _ => return Ok(false),
    }
    Ok(true)
}

fn parse_topology_server(value: &str) -> Result<TopologyServer, Box<dyn std::error::Error>> {
    let (id, rest) = value
        .split_once('=')
        .ok_or("topology server must be ID=URL[,STATUS]")?;
    let id = parse_server_id(id)?;
    let mut parts = rest.splitn(2, ',');
    let url = parts.next().unwrap_or_default().to_string();
    let status = parse_server_status(parts.next().unwrap_or("active"))?;
    Ok(TopologyServer {
        id,
        url,
        status,
        last_seen_ms: None,
    })
}

fn parse_server_status(value: &str) -> Result<ServerStatus, Box<dyn std::error::Error>> {
    Ok(match value {
        "active" => ServerStatus::Active,
        "standby" => ServerStatus::Standby,
        "promoted" => ServerStatus::Promoted,
        "disabled" => ServerStatus::Disabled,
        other => return Err(format!("unknown server status `{other}`").into()),
    })
}

fn parse_smtp_tls_mode(value: &str) -> Result<SmtpTlsMode, Box<dyn std::error::Error>> {
    Ok(match value {
        "starttls" => SmtpTlsMode::StartTls,
        "tls" | "ssl" => SmtpTlsMode::Tls,
        "none" => SmtpTlsMode::None,
        other => return Err(format!("unknown smtp_tls mode `{other}`").into()),
    })
}

fn parse_topology_route(value: &str) -> Result<TopologyRoute, Box<dyn std::error::Error>> {
    let (owner_id, rest) = value
        .split_once('=')
        .ok_or("route must be OWNER=PRIMARY[,FAILOVER...]")?;
    let mut ids = Vec::new();
    for part in rest.split(',') {
        ids.push(parse_server_id(part)?);
    }
    if ids.is_empty() {
        return Err("route must include a primary server id".into());
    }
    let Some((primary_id, failover_ids)) = ids.split_first() else {
        return Err("route must include a primary server id".into());
    };
    Ok(TopologyRoute {
        owner_id: parse_server_id(owner_id)?,
        primary_id: *primary_id,
        failover_ids: failover_ids.to_vec(),
    })
}

fn parse_server_id(value: &str) -> Result<u8, Box<dyn std::error::Error>> {
    if value.len() == 1 {
        let id = match value.as_bytes().first().copied() {
            Some(byte @ b'0'..=b'9') => byte - b'0',
            Some(byte @ b'a'..=b'z') => byte - b'a' + 10,
            _ => {
                let id = value.parse::<u8>()?;
                if id >= 36 {
                    return Err(format!("server id must be 0..35: {id}").into());
                }
                return Ok(id);
            }
        };
        if id >= 36 {
            return Err(format!("server id must be 0..35: {id}").into());
        }
        return Ok(id);
    }
    let id = value.parse()?;
    if id >= 36 {
        return Err(format!("server id must be 0..35: {id}").into());
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::{config_from_args, key_server_command, require_dev_command};
    use std::path::PathBuf;

    #[cfg(target_os = "linux")]
    #[test]
    fn install_elevates_the_exact_path_and_only_requested_options() {
        let path = "/home/alice/cargo bin/revault_key_server";
        let command = super::install_command(
            std::path::Path::new(path),
            &["--profile".into(), "worker".into()],
        );
        assert_eq!(command.get_program(), "sudo");
        assert!(command.get_args().eq([
            "-u",
            "root",
            "--",
            path,
            "install",
            "--profile",
            "worker"
        ]));
    }

    #[test]
    fn ordinary_help_hides_benchmarks_and_shows_version() {
        let mut command = key_server_command(false);
        let help = command.render_help().to_string();
        assert!(help.contains(&format!("Version: {}", env!("CARGO_PKG_VERSION"))));
        assert!(help.contains("--verbose"));
        assert!(!help.contains("bench-store"));
    }

    #[test]
    fn verbose_help_includes_benchmarks() {
        let mut command = key_server_command(true);
        let help = command.render_help().to_string();
        for benchmark in [
            "bench-store",
            "bench-http",
            "bench-http-receive",
            "bench-http-flow",
        ] {
            assert!(
                help.contains(benchmark),
                "missing {benchmark} from verbose help"
            );
        }
    }

    #[test]
    fn config_cli_rejects_hidden_server_options_without_dev() {
        let err = config_from_args(vec![
            "--state-dir".to_string(),
            "/tmp/revault-key-server-test".to_string(),
        ])
        .unwrap_err()
        .to_string();
        assert!(err.contains("requires --dev"));
        assert!(err.contains("--config PATH"));
    }

    #[test]
    fn config_cli_allows_hidden_server_options_with_dev() {
        let config = config_from_args(vec![
            "--dev".to_string(),
            "--state-dir".to_string(),
            "/tmp/revault-key-server-test".to_string(),
            "--server-id".to_string(),
            "a".to_string(),
        ])
        .unwrap();
        assert!(config.developer_mode);
        assert_eq!(
            config.state_dir,
            PathBuf::from("/tmp/revault-key-server-test")
        );
        assert_eq!(config.server_id, 10);
    }

    #[test]
    fn benchmark_commands_require_dev_mode() {
        let config = config_from_args(Vec::new()).unwrap();
        let err = require_dev_command(&config, "bench-store")
            .unwrap_err()
            .to_string();
        assert_eq!(err, "command `bench-store` requires --dev");

        let config = config_from_args(vec!["--dev".to_string()]).unwrap();
        require_dev_command(&config, "bench-store").unwrap();
    }
}
