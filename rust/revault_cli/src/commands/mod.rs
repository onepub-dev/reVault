mod activity;
mod aliases;
mod completion;
mod context;
mod doctor;
mod error_output;
mod exchange;
mod extraction_limits;
mod files;
mod filters;
mod form;
#[cfg(all(test, target_os = "linux"))]
mod hardware_fixture;
mod help;
mod helpers;
mod item_descriptions;
mod keys;
mod machine;
mod migrate;
mod migration_exporters;
mod mirror;
mod mirror_index;
mod output;
mod protected;
mod recovery;
mod recovery_directory;
mod recovery_telemetry;
mod session;
mod session_protection;
mod setup;
#[cfg(any(unix, windows))]
mod variable_editor;
mod variable_import;
mod variables;
mod vault;
mod vault_selection;
mod visualize;

use clap::ArgMatches;
use context::{cli_error, Access, CliResult};
use revault_lockbox_api::{Error, SecretVec, WorkerPolicy};
use revault_vault_api::SecretActivityKind;
use std::cell::RefCell;
use std::env as std_env;
#[cfg(debug_assertions)]
use std::fs::OpenOptions;
#[cfg(debug_assertions)]
use std::io::Write as _;
use std::path::Path;

pub(crate) use error_output::{exit_code, print_error};

thread_local! {
    // Alias resolution can open a Vault before the command receives its Access.
    // Never consume a piped Profile credential as the outer Vault passphrase.
    static PROFILE_INPUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static COMMAND_LOCKBOX: RefCell<Option<String>> = const { RefCell::new(None) };
    static COMMAND_LOCKBOX_ID: RefCell<Option<revault_lockbox_api::LockboxId>> = const { RefCell::new(None) };
    static COMMAND_LOCKBOX_REFERENCE: RefCell<bool> = const { RefCell::new(false) };
}

pub(crate) fn run() -> CliResult<()> {
    // Helpers may be the executable that starts the shared Session Agent.
    match std::env::args().nth(1).as_deref() {
        Some("__access_notice") => return activity::notice(),
        Some("__agent") => return Ok(revault_vault_api::serve_agent()?),
        Some("__agent_security_check") => {
            return Ok(revault_vault_api::verify_agent_transport_security()?)
        }
        _ => {}
    }
    let binary_name = std::env::args_os()
        .next()
        .and_then(|value| {
            Path::new(&value)
                .file_stem()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "lockbox".to_string());
    if std_env::var_os("COMPLETE").is_some() {
        let words = completion::completion_words();
        let selector = words
            .windows(2)
            .find(|pair| pair[0] == "--vault")
            .and_then(|pair| pair[1].to_str());
        if vault_selection::select(selector, false, false).is_err() {
            return Ok(());
        }
    }
    if binary_name == "lbxv" || binary_name == "lbxx" {
        return helpers::run(&binary_name);
    }
    completion::capture_completion_shell();
    clap_complete::CompleteEnv::with_factory(help::completion_tree)
        .bin(binary_name)
        .complete();
    run_args(std::env::args().skip(1).collect())
}

fn run_args(args: Vec<String>) -> CliResult<()> {
    let mut args = normalize_form_define_separator(args);
    protected::target_first(&mut args);
    reject_variables_set_single_dash_secret(&args)?;

    let verbose_help = args.iter().any(|arg| arg == "--verbose");
    if args.is_empty() || is_top_level_help(&args) {
        help::usage(verbose_help);
        return Ok(());
    }
    let command = help::command(verbose_help);
    reject_unknown_top_level_token(&args, &command)?;
    let matches =
        match command.try_get_matches_from(std::iter::once("lockbox".to_string()).chain(args)) {
            Ok(matches) => matches,
            Err(err) if err.kind() == clap::error::ErrorKind::DisplayHelp => {
                err.print()?;
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        };

    let (command, command_matches) = matches
        .subcommand()
        .ok_or_else(|| Error::InvalidInput("missing command".to_string()))?;
    let command_lockbox = matches.get_one::<String>("command-lockbox").cloned();
    if command_lockbox.is_some() && !command_accepts_lockbox(command) {
        return Err(cli_error(format!(
            "{command} is not a lockbox-scoped command; place the command immediately after `lockbox`"
        )));
    }
    if vault_selection::dispatch(&matches, command, command_matches)? {
        record_e2e_invocation(command, command_matches, true);
        return Ok(());
    }
    if command == "vault" {
        // Discovery needs neither a Vault credential nor a session agent.
        if let Some(devices) = command_matches
            .subcommand_matches("profiles")
            .and_then(|profiles| profiles.subcommand_matches("fido2"))
            .filter(|devices| !devices.contains_id("name"))
        {
            if devices.subcommand_name() != Some("list") {
                return Err(cli_error("Specify the Profile before fido2. For example, run `lbx vault profiles production fido2 add backup`. Find Profile names with `lbx vault profiles list`."));
            }
            let result = protected::list_connected_devices();
            record_e2e_invocation(command, command_matches, result.is_ok());
            return result;
        }
    }
    let explicit = command_matches
        .try_get_one::<String>("selected-profile")
        .ok()
        .flatten()
        .cloned();
    PROFILE_INPUT.set(matches.get_flag("profile-stdin") || explicit.is_some());
    if command == "doctor"
        && command_matches.subcommand_name().is_none()
        && command_lockbox.is_some()
    {
        return Err(cli_error(
            "to inspect a lockbox, use `lbx vault lockboxes doctor LOCKBOX`",
        ));
    }
    // Resolve the trailing operand through the same identity and access checks
    // as a leading lockbox, including aliases and the session default.
    let inspection = match (command, command_matches.subcommand()) {
        ("vault", Some(("lockboxes", group))) => group.subcommand_matches("doctor"),
        _ => None,
    };
    let (command, command_matches, command_lockbox) = match inspection {
        Some(sub) => ("doctor", sub, sub.get_one::<String>("lockbox").cloned()),
        None => (command, command_matches, command_lockbox),
    };
    COMMAND_LOCKBOX_REFERENCE.with(|reference| {
        *reference.borrow_mut() = command_lockbox
            .as_ref()
            .is_some_and(|path| path.starts_with("a@") || path.starts_with('@'))
    });
    let policy = if command == "create" {
        aliases::TargetPolicy::MustBeMissing
    } else {
        aliases::TargetPolicy::Existing
    };
    let resolved = command_lockbox
        .as_deref()
        .map(|path| aliases::resolve_with_policy(path, policy))
        .transpose()?;
    COMMAND_LOCKBOX_ID.with(|id| *id.borrow_mut() = resolved.as_ref().and_then(|(_, id)| *id));
    if resolved.as_ref().is_some_and(|(_, id)| id.is_some()) {
        COMMAND_LOCKBOX_REFERENCE.with(|reference| *reference.borrow_mut() = true);
    }
    set_command_lockbox(resolved.map(|(path, _)| path));
    // Closing a session and inspecting its capability must remain available
    // when the configured protection service cannot start. These operations
    // neither obtain content keys nor need the generic access material.
    let control_only = matches!(command, "close" | "setup")
        || command == "session"
            && matches!(
                command_matches.subcommand_name(),
                None | Some("stop" | "close-all" | "default" | "protection")
            )
        || command == "doctor"
            && inspection.is_none()
            && command_matches.subcommand_name().is_none()
            && self::command_lockbox().is_none();
    let secret_activity = if control_only {
        None
    } else if command == "doctor"
        && matches!(
            command_matches.subcommand_name(),
            Some("recover" | "migrate" | "compact")
        )
    {
        Some(SecretActivityKind::Recovery)
    } else {
        command_secret_activity(command)
    };
    let _secret_activity = secret_activity
        .map(|kind| {
            session_protection::begin(
                kind,
                command == "vault" && command_matches.subcommand_name() == Some("create"),
            )
        })
        .transpose()?;
    let managing = command == "vault"
        && command_matches
            .subcommand_matches("profiles")
            .is_some_and(|m| match m.subcommand() {
                Some(("create", sub)) => protected::method(sub) != "vault",
                Some(("password", _)) => true,
                Some(("keys", sub)) => !sub
                    .subcommand_name()
                    .is_some_and(|action| protected::PROFILE_KEY_ACTIONS.contains(&action)),
                Some(("fido2" | "verify" | "protect" | "passphrase" | "rename" | "remove", _)) => {
                    true
                }
                _ => false,
            });
    let supported = protected::supports(command)
        && !(command == "access" && command_matches.subcommand_name() == Some("refresh"));
    let raw = matches.contains_id("key") || std_env::var_os("LOCKBOX_KEY").is_some();
    let selected = if explicit.is_none() && supported && !raw && command != "create" {
        if self::command_lockbox().is_none() && session::default_lockbox_or_none()?.is_some() {
            selected_lockbox(policy)?;
        }
        self::command_lockbox()
            .map(|p| protected::discover(&p, protected::writes_lockbox(command, command_matches)))
            .transpose()?
            .flatten()
    } else {
        explicit
    };
    let recipient_operation = (command == "create" && command_matches.contains_id("for"))
        || (command == "access"
            && matches!(command_matches.subcommand_name(), Some("grant" | "revoke")));
    let migrating_archive = command == "doctor"
        && command_matches.subcommand().is_some_and(|(name, migrate)| {
            name == "migrate"
                && match migrate.subcommand() {
                    Some(("all", _)) => true,
                    Some(("lockbox", target)) => target.subcommand().is_none(),
                    _ => false,
                }
        });
    let removing_device = command == "vault"
        && command_matches
            .subcommand_matches("fido2")
            .is_some_and(|args| args.subcommand_name() == Some("remove"))
        && !matches.get_flag("profile-stdin");
    if !managing
        && !removing_device
        && !migrating_archive
        && !recipient_operation
        && selected.is_none()
        && (matches.get_flag("profile-stdin") || matches.contains_id("fido-key"))
    {
        return Err(cli_error("select a protected Profile with --profile NAME"));
    }
    let operation = activity::operation(command, command_matches);
    let request;
    let access = if let Some(name) = selected.as_deref() {
        if !supported || raw {
            return Err(cli_error(
                "unsupported command or raw key override with --profile",
            ));
        }
        // Resolve session defaults (including Vault aliases) before holding
        // the Profile Vault open. Approval and dispatch use this same path.
        if self::command_lockbox().is_none() {
            selected_lockbox(policy)?;
        }
        let vault = context::profile_vault()?;
        let independent = vault.protected_profile_exists(name)?;
        let prompts_for_approval = independent && {
            let info = vault.protected_unlock_info(name)?;
            info.policy.is_some() || info.desktop_pin
        };
        request = activity::Request::begin(command, &operation, Some(name), prompts_for_approval)?;
        let profile = if independent {
            protected::unlock(&vault, name, &matches, &operation, true)
        } else if matches.get_flag("profile-stdin") || matches.contains_id("fido-key") {
            Err(cli_error("this Profile has no independent unlock"))
        } else {
            vault.select_key_pair(name).map_err(Into::into)
        };
        match profile {
            Ok(profile) => Access::Protected(Box::new(profile)),
            Err(e) => {
                if let Some(event) = request {
                    event.complete(false);
                }
                return Err(e);
            }
        }
    } else {
        request = activity::Request::begin(command, &operation, None, false)?;
        if control_only {
            Access::CacheOnly
        } else {
            read_access(&matches, command)?
        }
    };

    let result = match command {
        "create" => keys::create_matches(command_matches, &access),
        "doctor" if inspection.is_some() => doctor::inspect(command_matches, &access),
        "doctor" => doctor::run_matches(command_matches, &access),
        "open" => keys::open_matches(command_matches, command_lockbox.as_deref()),
        "close" => keys::close_matches(command_matches),
        "keygen" => keys::keygen_matches(command_matches),
        "open-key" => keys::open_key_matches(command_matches),
        "session" => session::run_matches(command_matches),
        "setup" => setup::run_matches(command_matches),
        "access" => keys::access_matches(command_matches, &access),
        "vault" => vault::run_matches(command_matches, &access),
        "add" => files::add_matches(
            command_matches,
            &access,
            read_worker_policy(command_matches)?,
        ),
        "mirrors" => mirror::run_matches(command_matches, &access),
        "extract" => files::extract_matches(command_matches, &access),
        "cat" => files::cat_matches(command_matches, &access),
        "list" => files::list_matches(command_matches, &access),
        "remove" => files::remove_matches(command_matches, &access),
        "move" => files::rename_matches(command_matches, &access),
        "variables" => variables::run_matches(command_matches, &access),
        "description" => variables::description_matches(command_matches, &access),
        "forms" => form::run_matches(command_matches, &access),
        "visualize" => visualize::run_matches(command_matches, &access),
        _ => Err(Error::InvalidInput(format!("unknown command: {command}")).into()),
    };
    if let Some(event) = request {
        event.complete(result.is_ok());
    }
    // Count the parsed command before dispatch aliases Lockbox inspection to doctor.
    if let Some((name, args)) = matches.subcommand() {
        record_e2e_invocation(name, args, result.is_ok());
    }
    result
}

#[cfg(debug_assertions)]
fn record_e2e_invocation(command: &str, matches: &ArgMatches, succeeded: bool) {
    let Some(path) = std_env::var_os("LOCKBOX_E2E_COVERAGE_FILE") else {
        return;
    };
    let mut command_path = command.to_string();
    let mut selected = matches;
    while let Some((name, child)) = selected.subcommand() {
        command_path.push('/');
        command_path.push_str(name);
        selected = child;
    }
    let mut options = selected
        .ids()
        .filter(|id| {
            selected.value_source(id.as_str()) == Some(clap::parser::ValueSource::CommandLine)
        })
        .map(|id| id.as_str().to_string())
        .collect::<Vec<_>>();
    options.sort_unstable();
    options.dedup();
    with_e2e_coverage_lock(&path, || {
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(
                file,
                "{}\t{}\t{}",
                if succeeded { "ok" } else { "error" },
                command_path,
                options.join(",")
            );
        }
    });
}

#[cfg(all(debug_assertions, unix))]
fn with_e2e_coverage_lock(path: &std::ffi::OsStr, action: impl FnOnce()) {
    use std::os::fd::AsRawFd;

    // E2E tests may launch several CLI processes that append to one coverage
    // file. Lock the record write so the TSV remains parseable.
    let lock_path = Path::new(path).with_extension("lock");
    let Ok(lock_file) = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
    else {
        action();
        return;
    };
    // SAFETY: lock_file owns a valid descriptor and remains open for this call;
    // LOCK_EX is a valid flock operation.
    if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) } == 0 {
        action();
        // SAFETY: lock_file still owns the open descriptor locked above;
        // LOCK_UN is a valid flock operation.
        let _ = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_UN) };
    } else {
        action();
    }
}

#[cfg(all(debug_assertions, not(unix)))]
fn with_e2e_coverage_lock(_path: &std::ffi::OsStr, action: impl FnOnce()) {
    action();
}

#[cfg(not(debug_assertions))]
fn record_e2e_invocation(_command: &str, _matches: &ArgMatches, _succeeded: bool) {}

fn command_accepts_lockbox(command: &str) -> bool {
    matches!(
        command,
        "create"
            | "open"
            | "close"
            | "add"
            | "mirror"
            | "mirrors"
            | "extract"
            | "cat"
            | "list"
            | "ls"
            | "remove"
            | "rm"
            | "delete"
            | "move"
            | "rename"
            | "mv"
            | "variable"
            | "var"
            | "variables"
            | "description"
            | "desc"
            | "form"
            | "forms"
            | "access"
            | "doctor"
            | "visualize"
            | "visualise"
            | "open-key"
    )
}

fn set_command_lockbox(lockbox: Option<String>) {
    COMMAND_LOCKBOX.with(|selected| {
        *selected.borrow_mut() = lockbox;
    });
}

pub(crate) fn command_lockbox() -> Option<String> {
    COMMAND_LOCKBOX.with(|selected| selected.borrow().clone())
}

pub(crate) fn command_lockbox_is_reference() -> bool {
    COMMAND_LOCKBOX_REFERENCE.with(|reference| *reference.borrow())
}

pub(crate) fn selected_lockbox(policy: aliases::TargetPolicy) -> CliResult<String> {
    if let Some(path) = command_lockbox() {
        let identity = COMMAND_LOCKBOX_ID.with(|id| *id.borrow());
        aliases::validate_target(&path, identity, policy)?;
        return Ok(path);
    }
    let default = session::default_lockbox_or_none()?.ok_or_else(|| {
        cli_error("missing lockbox; pass a path or a@alias, or run `lbx session default LOCKBOX`")
    })?;
    if policy == aliases::TargetPolicy::Existing && !default.starts_with("a@") {
        context::ensure_lockbox_path_accessible(&default).map_err(|error| {
            if error
                .downcast_ref::<context::CliMessage>()
                .is_some_and(|message| message.exit_code() == error_output::ExitCode::NotFound)
            {
                aliases::missing_default(&default)
            } else {
                error
            }
        })?;
    }
    let (path, identity) = aliases::resolve_with_policy(&default, policy)?;
    aliases::validate_target(&path, identity, policy)?;
    COMMAND_LOCKBOX_ID.with(|id| *id.borrow_mut() = identity);
    COMMAND_LOCKBOX_REFERENCE.with(|reference| *reference.borrow_mut() = true);
    set_command_lockbox(Some(path.clone()));
    Ok(path)
}

fn normalize_form_define_separator(mut args: Vec<String>) -> Vec<String> {
    let command_index = usize::from(
        args.first()
            .is_some_and(|arg| command_accepts_lockbox_at_position(arg, &args)),
    );
    if !matches!(
        args.get(command_index).map(String::as_str),
        Some("form" | "forms")
    ) || args.get(command_index + 1).map(String::as_str) != Some("define")
    {
        return args;
    }
    args.retain(|arg| arg != "--");
    args
}

fn reject_variables_set_single_dash_secret(args: &[String]) -> CliResult<()> {
    let command_index = usize::from(
        args.first()
            .is_some_and(|arg| command_accepts_lockbox_at_position(arg, args)),
    );
    if matches!(
        args.get(command_index).map(String::as_str),
        Some("variable" | "variables" | "var")
    ) && args.get(command_index + 1).map(String::as_str) == Some("set")
        && args
            .iter()
            .skip(command_index + 2)
            .any(|arg| arg == "-secret")
    {
        return Err(cli_error("unknown option: -secret. Use --secret."));
    }
    Ok(())
}

fn command_accepts_lockbox_at_position(first: &str, args: &[String]) -> bool {
    looks_like_lockbox_path(first)
        && args
            .get(1)
            .is_some_and(|command| command_accepts_lockbox(command))
}

fn reject_unknown_top_level_token(
    args: &[String],
    command: &clap::Command,
) -> Result<(), clap::Error> {
    let Some((index, first)) = top_level_candidate(args) else {
        return Ok(());
    };
    if looks_like_lockbox_path(first) || is_top_level_command(command, first) {
        return Ok(());
    }
    let Some(next) = args.get(index + 1) else {
        return Ok(());
    };
    let unambiguously_command = looks_like_lockbox_path(next)
        || (is_top_level_command(command, next) && !command_accepts_lockbox(next));
    if !unambiguously_command {
        return Ok(());
    }
    Err(command.clone().error(
        clap::error::ErrorKind::InvalidSubcommand,
        format!("unrecognized subcommand '{first}'"),
    ))
}

fn top_level_candidate(args: &[String]) -> Option<(usize, &str)> {
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        match arg.as_str() {
            "--verbose" => index += 1,
            "--key" | "--vault" => index += 2,
            value if value.starts_with("--vault=") => index += 1,
            value if value.starts_with("--key=") => index += 1,
            value if value.starts_with('-') => return None,
            value => return Some((index, value)),
        }
    }
    None
}

fn is_top_level_command(command: &clap::Command, value: &str) -> bool {
    command.get_subcommands().any(|subcommand| {
        subcommand.get_name() == value || subcommand.get_all_aliases().any(|alias| alias == value)
    })
}

fn command_secret_activity(command: &str) -> Option<SecretActivityKind> {
    match command {
        "open" => Some(SecretActivityKind::Open),
        "close" => Some(SecretActivityKind::Close),
        "add" | "mirrors" | "extract" | "cat" | "list" | "remove" | "delete" | "move"
        | "visualize" => Some(SecretActivityKind::Open),
        "variables" | "description" => Some(SecretActivityKind::Variables),
        "forms" => Some(SecretActivityKind::Form),
        "access" | "open-key" | "session" | "vault" | "keygen" | "create" => {
            Some(SecretActivityKind::Vault)
        }
        _ => None,
    }
}

fn read_access(matches: &ArgMatches, command: &str) -> CliResult<Access> {
    if let Some(key) = matches.get_one::<String>("key") {
        return Ok(Access::ContentKey(SecretVec::try_from_vec(
            key.clone().into_bytes(),
        )?));
    }
    if let Ok(key) = std_env::var("LOCKBOX_KEY") {
        return Ok(Access::ContentKey(SecretVec::try_from_vec(
            key.into_bytes(),
        )?));
    }
    if command == "create" {
        Ok(Access::PromptPassword)
    } else {
        Ok(Access::CacheOnly)
    }
}

fn is_top_level_help(args: &[String]) -> bool {
    args.iter()
        .filter(|arg| arg.as_str() != "--verbose")
        .all(|arg| matches!(arg.as_str(), "--help" | "-h"))
}

fn read_worker_policy(matches: &ArgMatches) -> CliResult<WorkerPolicy> {
    let Some(value) = matches.get_one::<String>("jobs") else {
        return Ok(WorkerPolicy::Auto);
    };
    match value.as_str() {
        "auto" => Ok(WorkerPolicy::Auto),
        "1" => Ok(WorkerPolicy::Single),
        _ => {
            let jobs = value.parse::<usize>().map_err(|_| {
                Error::InvalidInput("--jobs must be auto, 1, or a positive integer".to_string())
            })?;
            if jobs == 0 {
                return Err(Error::InvalidInput(
                    "--jobs must be auto, 1, or a positive integer".to_string(),
                )
                .into());
            }
            Ok(WorkerPolicy::Threads(jobs))
        }
    }
}

pub(crate) fn default_lockbox_for_add() -> CliResult<String> {
    default_lockbox_for_command()
}

pub(crate) fn optional_lockbox_value(_matches: &ArgMatches, _name: &str) -> CliResult<String> {
    default_lockbox_for_command()
}

pub(crate) fn optional_lockbox_positionals(
    mut values: Vec<String>,
    required_after_lockbox: usize,
) -> CliResult<Vec<String>> {
    if let Some(lockbox) = command_lockbox() {
        if values.len() < required_after_lockbox {
            return Err(cli_error("missing required argument"));
        }
        values.insert(0, lockbox);
        return Ok(values);
    }
    if values
        .first()
        .is_some_and(|value| looks_like_lockbox_path(value))
    {
        return Err(cli_error(
            "lockbox paths must precede lockbox-scoped commands; use `lockbox LOCKBOX COMMAND ...`",
        ));
    }
    if values.len() < required_after_lockbox {
        return Err(cli_error("missing required argument"));
    }
    values.insert(0, default_lockbox_for_command()?);
    Ok(values)
}

pub(crate) fn default_lockbox_for_command() -> CliResult<String> {
    if let Some(lockbox) = command_lockbox() {
        return Ok(lockbox);
    }
    selected_lockbox(aliases::TargetPolicy::Existing)
}

pub(crate) fn looks_like_lockbox_path(value: &str) -> bool {
    value.starts_with("a@")
        || value.starts_with('@')
        || value.ends_with(".lbox")
        || Path::new(value)
            .extension()
            .is_some_and(|ext| ext == "lbox")
}

pub(crate) fn positional_values(matches: &ArgMatches, name: &str) -> Vec<String> {
    matches
        .get_many::<String>(name)
        .map(|values| values.cloned().collect())
        .unwrap_or_default()
}
