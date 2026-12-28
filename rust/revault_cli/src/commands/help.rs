use clap::{Arg, ArgAction, Command, ValueHint};
use clap_complete::engine::ArgValueCompleter;

use super::completion;

const ABOUT: &str =
    "Create encrypted file archives, store secrets safely, and grant access with public keys.";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const VERBOSE_HELP_TEMPLATE: &str = "\
{about-with-newline}
{before-help}
{usage-heading} {usage}

{all-args}{after-help}\
";

// Completion runs before target_first moves the Profile name behind the verb.
// Advertise the target here without changing the execution parser.
pub(super) fn completion_tree() -> Command {
    let tree = command(false).mut_subcommand("vault", |vault| {
        vault.mut_subcommand("profiles", |profiles| {
            let words = completion::completion_words();
            let targeted = words.windows(3).any(|w| {
                (w[0] == "vault" || w[0] == "vaults")
                    && (w[1] == "profile" || w[1] == "profiles")
                    && w[2].to_str().is_some_and(|name| {
                        !name.is_empty()
                            && !name.starts_with('-')
                            && profiles.find_subcommand(name).is_none()
                    })
            });
            profiles
                .mut_subcommands(|verb| {
                    // The target has already been consumed. Keep it out of the
                    // positional slot needed by e.g. "protect <METHOD>".
                    if targeted {
                        verb.mut_args(|arg| {
                            if matches!(arg.get_id().as_str(), "name" | "old")
                                && arg.is_positional()
                            {
                                arg.long("name").required(false).hide(true)
                            } else {
                                arg
                            }
                        })
                    } else {
                        verb
                    }
                })
                .arg(
                    Arg::new("profile-target")
                        .value_name("NAME")
                        .add(ArgValueCompleter::new(completion::profile_candidates)),
                )
        })
    });
    completion::with_completers(tree, &[])
}

pub(crate) fn command(verbose: bool) -> Command {
    let command = Command::new("lockbox")
        .about(ABOUT)
        .version(VERSION)
        .disable_help_subcommand(true)
        .arg_required_else_help(true)
        .subcommand_required(true)
        .subcommand_precedence_over_arg(true)
        .subcommand_help_heading("Available commands")
        .after_help(
            "Run \"lockbox [LOCKBOX] <command> --help\" for more information about a command.",
        )
        .next_help_heading("Global options")
        .arg(super::vault_selection::argument())
        .arg(
            Arg::new("command-lockbox")
                .value_name("LOCKBOX")
                .required(false)
                .add(ArgValueCompleter::new(completion::lockbox_path_candidates))
                .help("Lockbox filename, bare alias or a@alias. Bare names also check local files (including NAME.lbox); conflicts require a@NAME or an explicit filename. Defaults to the session lockbox. Only create creates a missing selected archive."),
        )
        .arg(
            Arg::new("verbose")
                .long("verbose")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Show detailed command forms and advanced options."),
        )
        .arg(
            Arg::new("profile-stdin").long("profile-stdin").global(true)
                .action(ArgAction::SetTrue)
                .help("Read protected Profile passphrases from a dedicated input pipe."),
        )
        .arg(
            Arg::new("fido-key").long("authorise-with").alias("fido-key").global(true).value_name("EXISTING_LABEL")
                .help("Require this enrolled security key or passkey to unlock the Profile. Required when eligible providers are mixed. Select a label when saved browsers differ. With one provider and matching browser preferences, any of its eligible credentials may approve."),
        )
        .arg(
            Arg::new("key")
                .long("key")
                .global(true)
                .value_name("RAW_CONTENT_KEY")
                .hide(!verbose)
                .help("Developer override: open with a raw content key supplied out of band."),
        )
        .subcommands([
            archive_command("create", "Create a new lockbox.")
                .arg(Arg::new("alias").long("alias").value_name("NAME").add(ArgValueCompleter::new(completion::alias_name_candidates)).help("Vault alias (default: sanitized filename stem). NFC Unicode letters/numbers, attached marks and ._-; start with a letter, number or underscore. Maximum 128 UTF-8 bytes; no invisible characters. Existing aliases are preserved with a warning."))
                .arg(Arg::new("encryption").long("encryption").value_parser(["none", "chacha20-poly1305"]).help("Page encryption (default: chacha20-poly1305)."))
                .arg(Arg::new("signing").long("signing").value_parser(["none", "owner"]).help("Commit signing (default: none for password-only creation; owner otherwise)."))
                .arg(Arg::new("compression").long("compression").value_parser(["none", "zstd"]).help("Content and metadata compression (default: zstd)."))
                .arg(Arg::new("compression-level").long("compression-level").value_parser(clap::value_parser!(u8).range(1..=22)).help("Zstd compression level, 1–22 (default: 3)."))
                .arg(Arg::new("no-size-padding").long("no-size-padding").action(clap::ArgAction::SetTrue).help("Omit optional size-hiding padding (creation only; reveals more about small content sizes)."))
                .override_usage("lockbox [LOCKBOX] create [OPTIONS]")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox vault create\n  lockbox secrets.lbox create\n  lockbox ./project-secrets.lbox create --alias project\n  lockbox a@project list\n  lockbox secrets.lbox create --password\n  lockbox secrets.lbox create --for alice",
                    "Context:\n  Use create when starting a new encrypted archive. Omit LOCKBOX to use the session default path, including a previously deleted file. Existing targets are always refused. With --profile, the selected Profile owns and opens the new archive. Otherwise, without --for, encrypted creation uses the profile literally named `default`, unless --password or a raw content key is supplied. `lockbox vault create` creates this profile; there is no configurable default-profile setting. --encryption none does not use a decryption profile. Use --password when you need a password-protected lockbox. An alias is registered in an available Vault after creation, using the filename without its final extension unless --alias is supplied. Standalone unsigned creation succeeds with a warning if no unlocked Vault is available; explicit --alias requires Vault access. For filenames containing dots or other invalid alias characters, supply a valid --alias. If the alias already exists, creation succeeds with a warning and preserves the existing mapping.",
                ))
                .arg(
                    Arg::new("password")
                        .long("password")
                        .conflicts_with("for")
                        .action(ArgAction::SetTrue)
                        .help("Create a password-protected lockbox. Use a unique password of at least 15 characters."),
                )
                .arg(
                    Arg::new("for")
                        .long("for")
                        .conflicts_with("password")
                        .value_name("PROFILE_OR_CONTACT")
                        .help("Create for a profile or saved contact. When omitted, use the profile named `default`, except in password, raw-key or unencrypted mode.")
                        .add(ArgValueCompleter::new(completion::named_candidates)),
                )
                .arg(
                    Arg::new("description")
                        .long("description")
                        .value_name("TEXT")
                        .help("Store a description using the selected encryption mode."),
                ),
            archive_command("open", "Open the lockbox for later commands.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox open\n  lockbox secrets.lbox open --duration 30m\n  LOCKBOX_PASSWORD=secret lockbox secrets.lbox open\n  printf '%s\\n' \"$LOCKBOX_PASSWORD\" | lockbox secrets.lbox open --password-stdin",
                    "Context:\n  Opens the Lockbox for later commands. Close the Lockbox when you have finished working with it. On supported platforms, the Session Agent will automatically close the Lockbox after 30 minutes.",
                ))
                .arg(
                    Arg::new("duration")
                        .short('d')
                        .long("duration")
                        .value_name("DURATION")
                        .help("Keep the lockbox open for this session duration, such as 30s, 30m, 2h, or 1d."),
                )
                .arg(
                    Arg::new("password-env")
                        .long("password-env")
                        .value_name("NAME")
                        .conflicts_with_all(["password-file", "password-stdin"])
                        .help("Read the Lockbox password from this variable."),
                )
                .arg(
                    Arg::new("password-file")
                        .long("password-file")
                        .value_name("FILE")
                        .value_hint(ValueHint::FilePath)
                        .conflicts_with_all(["password-env", "password-stdin"])
                        .help("Read the Lockbox password from a file."),
                )
                .arg(
                    Arg::new("password-stdin")
                        .long("password-stdin")
                        .action(ArgAction::SetTrue)
                        .conflicts_with_all(["password-env", "password-file"])
                        .help("Read the Lockbox password from stdin."),
                )
                .arg(Arg::new("password-slot-budget")
                    .long("password-slot-budget")
                    .value_name("ATTEMPTS")
                    .help("Maximum KDF attempts per password credential (default 32); raise explicitly only for a trusted archive. Stored profiles are separate credentials.")),
            archive_command("close", "Close the lockbox.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox close\n  lockbox close",
                    "Context:\n  Closes the given Lockbox or the default Lockbox if no argument is given. On supported platforms the Session Agent will automatically close the Lockbox after 30 minutes.",
                )),
            file_command("add", "Add a file or directory to a lockbox.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox add ./notes.txt\n  lockbox add --recursive .\n  lockbox secrets.lbox add ./*.key\n  lockbox secrets.lbox add ./*.key --to keys/\n  lockbox secrets.lbox add ./notes.txt --to docs/readme.txt\n  lockbox secrets.lbox add ./notes.txt --to docs/readme.txt --overwrite\n  lockbox secrets.lbox add --recursive ./src ./assets README.md",
                    "Context:\n  Add imports one or more host files into the selected lockbox. Put the lockbox before the command, or omit it to use the session default. Every positional argument is a source; use --to for the logical destination. Relative logical destinations are rooted at the lockbox root. Existing files are protected unless --overwrite is explicit. Pass --recursive for a directory source. Use --jobs in verbose mode to tune large imports.",
                ))
                .arg(
                    Arg::new("recursive")
                        .short('r')
                        .long("recursive")
                        .action(ArgAction::SetTrue)
                        .help("Recursively import a directory source."),
                )
                .arg(
                    Arg::new("jobs")
                        .long("jobs")
                        .value_name("auto|1|N")
                        .hide(!verbose)
                        .help("Set import worker count."),
                )
                .arg(
                    Arg::new("to")
                        .long("to")
                        .value_name("LOCKBOX_PATH")
                        .add(ArgValueCompleter::new(completion::archive_directory_candidates))
                        .help("Logical destination. End with / when adding multiple sources."),
                )
                .arg(
                    Arg::new("overwrite")
                        .long("overwrite")
                        .action(ArgAction::SetTrue)
                        .help("Replace mapped files that already exist in the lockbox."),
                )
                .arg(
                    Arg::new("quiet")
                        .short('q')
                        .long("quiet")
                        .action(ArgAction::SetTrue)
                        .help("Suppress progress messages; result output is unchanged."),
                )
                .arg(filter_arg("include"))
                .arg(filter_arg("exclude"))
                .arg(
                    Arg::new("sources")
                        .value_name("SOURCE")
                        .num_args(1..)
                        .action(ArgAction::Append)
                        .required(true)
                        .value_hint(ValueHint::AnyPath)
                        .help("One or more host files or directories; directories require --recursive."),
                ),
            mirror_command(verbose),
            file_command("extract", "Extract a file, directory, or complete lockbox.")
                .override_usage("lockbox [LOCKBOX] extract [OPTIONS] <PATH> <DESTINATION>\n       lockbox [LOCKBOX] extract [OPTIONS] [PATH] --to <DESTINATION>")
                .group(clap::ArgGroup::new("extract-destination").args(["destination", "to"]).required(true))
                .args(super::extraction_limits::args())
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox extract /notes.txt ./notes.txt\n  lockbox secrets.lbox extract /docs ./docs\n  lockbox secrets.lbox extract /docs --to ./docs\n  lockbox secrets.lbox extract --to ./restore\n  lockbox secrets.lbox extract --to ./restore --overwrite",
                    "Context:\n  Extract copies encrypted content back to the host filesystem. Supply a stored file or directory and its exact host destination to extract one selection. Omit the stored path and use --to to restore the whole lockbox.",
                ))
                .arg(
                    Arg::new("to")
                        .long("to")
                        .value_name("DESTINATION")
                        .value_hint(ValueHint::AnyPath)
                        .conflicts_with("destination")
                        .help("Exact host destination for PATH, or directory for the full lockbox when PATH is omitted."),
                )
                .arg(
                    Arg::new("overwrite")
                        .long("overwrite")
                        .action(ArgAction::SetTrue)
                        .help("Overwrite existing files."),
                )
                .arg(
                    Arg::new("restore-symlinks")
                        .long("restore-symlinks")
                        .action(ArgAction::SetTrue)
                        .help("Restore symlinks when extracting a directory."),
                )
                .arg(
                    Arg::new("restore-permissions")
                        .long("restore-permissions")
                        .action(ArgAction::SetTrue)
                        .help("Restore stored permissions (default)."),
                )
                .arg(
                    Arg::new("no-restore-permissions")
                        .long("no-restore-permissions")
                        .action(ArgAction::SetTrue)
                        .conflicts_with("restore-permissions")
                        .help("Use host-created permissions instead of stored permissions."),
                )
                .arg(
                    Arg::new("path")
                        .value_name("PATH")
                        .help("Stored file or directory to extract; omit only when restoring the full lockbox with --to.")
                        .add(ArgValueCompleter::new(completion::archive_value_candidates)),
                )
                .arg(
                    Arg::new("destination")
                        .value_name("DESTINATION")
                        .requires("path")
                        .help("Exact host filename or directory for PATH; a file needs a filename, not just '.'."),
                ),
            file_command("cat", "Write stored files to stdout.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox cat /notes.txt\n  lockbox secrets.lbox cat /notes.txt > notes.txt",
                    "Context:\n  Cat streams one or more stored files to stdout. Use it for inspection, piping, or shell redirection when you do not want reVault to create host files directly.",
                ))
                .arg(
                    Arg::new("args")
                        .value_name("PATH")
                        .num_args(1..)
                        .action(ArgAction::Append)
                        .required(true)
                        .help("One or more stored paths in the selected lockbox.")
                        .add(ArgValueCompleter::new(completion::archive_value_candidates)),
                ),
            file_command("list", "List stored entries.")
                .visible_alias("ls")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox list\n  lockbox secrets.lbox list /project\n  lockbox secrets.lbox list '/project/**/*.txt'\n  lockbox secrets.lbox list --recursive --format json",
                    "Context:\n  List shows files and inferred directories stored in a lockbox. The default view mirrors a normal directory listing; pass a glob pattern to match stored paths, or use --recursive when scripts or audits need full stored paths.",
                ))
                .arg(output_format_arg())
                .arg(
                    Arg::new("recursive")
                        .short('R')
                        .long("recursive")
                        .action(ArgAction::SetTrue)
                        .help("List entries below child directories."),
                )
                .arg(
                    Arg::new("args")
                        .value_name("PATH")
                        .num_args(0..=1)
                        .action(ArgAction::Append)
                        .help("Optional stored path or glob in the selected lockbox.")
                        .add(ArgValueCompleter::new(completion::archive_value_candidates)),
                ),
            file_command("remove", "Remove a stored entry.")
                .visible_aliases(["rm", "delete"])
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox remove notes.txt\n  lockbox secrets.lbox remove package.json package-lock.json\n  lockbox secrets.lbox rm '*.json'\n  lockbox secrets.lbox rm '**/*.json'\n  lockbox secrets.lbox remove --recursive old/\n  lockbox secrets.lbox remove --force old.txt",
                    "Context:\n  Remove accepts one or more stored paths or archive glob patterns and validates the complete batch before committing. A quoted * matches within one lockbox directory; use ** for recursive matching. Removing a directory requires --recursive. Without --force, reVault asks once for confirmation before changing the archive.",
                ))
                .arg(
                    Arg::new("force")
                        .long("force")
                        .action(ArgAction::SetTrue)
                        .help("Remove without an interactive confirmation."),
                )
                .arg(
                    Arg::new("recursive")
                        .short('r')
                        .visible_short_alias('R')
                        .long("recursive")
                        .action(ArgAction::SetTrue)
                        .help("Remove selected directories and their contents."),
                )
                .arg(
                    Arg::new("args")
                        .value_name("PATH_OR_GLOB...")
                        .num_args(1..)
                        .action(ArgAction::Append)
                        .required(true)
                        .help("One or more stored paths or archive globs in the selected lockbox.")
                        .add(ArgValueCompleter::new(completion::archive_value_candidates)),
                ),
            file_command("move", "Move or rename a stored entry.")
                .visible_aliases(["mv", "rename"])
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox move draft.txt final.txt\n  lockbox secrets.lbox mv old-dir archive/old-dir\n  lockbox secrets.lbox rename old.txt new.txt\n\nTo move the lockbox file itself:\n  lockbox vault lockboxes move SOURCE DESTINATION",
                    "Context:\n  Move changes the path stored inside the lockbox. It does not touch host filesystem paths; both arguments are lockbox paths. Use the short mv alias or the equally descriptive rename synonym.",
                ))
                .arg(
                    Arg::new("args")
                        .value_names(["FROM", "TO"])
                        .num_args(2)
                        .required(true)
                        .help("Stored source and destination paths in the selected lockbox.")
                        .add(ArgValueCompleter::new(completion::archive_value_candidates)),
                ),
            variables_command(verbose),
            description_command(verbose).visible_alias("desc"),
            form_command(verbose),
            session_command(verbose),
            setup_command(),
            access_command(verbose),
            archive_command("doctor", "Diagnose and maintain vaults and lockboxes.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox doctor\n  lockbox vault lockboxes doctor secrets.lbox\n  lockbox damaged.lbox doctor recover --dry-run\n  lockbox doctor migrate vault --replace\n  lockbox doctor migrate lockbox secrets.lbox --replace",
                    "Context:\n  Doctor is the maintenance namespace for Vault and Lockbox health. It uses the session default when no Lockbox path is supplied; with neither a path nor a default, it reports local configuration and runtime state. With a Lockbox selected, it inspects public metadata and performs deeper checks when the Lockbox can be opened. Recover repairs or salvages damaged Lockboxes; migrate upgrades valid Vaults and Lockboxes between native format versions.",
                ))
                .subcommands([
                    recovery_command(verbose), migration_command(verbose),
                    Command::new("compact")
                        .about("Reclaim unused space with a verified atomic rewrite.")
                        .after_help("Usage: lockbox [LOCKBOX] doctor compact\n\nUses the session default when LOCKBOX is omitted. Preserves live contents, owner and access settings; discards old commit history. Requires temporary disk space for the compacted archive. Interrupted writes leave the original intact."),
                ]),
            vault_command(verbose),
            developer_command("visualize", "Print internal lockbox structure.")
                .visible_alias("visualise"),
            developer_command("keygen", "Generate raw keypair files.")
                .arg(required("private-key", "Private key output path."))
                .arg(required("public-key", "Public key output path.")),
            developer_command("open-key", "Open a lockbox using a vault private key.")
                .arg(
                    Arg::new("args")
                        .value_name("VAULT_KEY")
                        .num_args(0..=1)
                        .action(ArgAction::Append)
                        .help("Optional vault private key name."),
                ),
        ]).mut_subcommands(|sub|{
            if super::protected::supports(sub.get_name()) {
                sub.arg(Arg::new("selected-profile").long("profile").global(true).value_name("NAME")
                    .help("Select a local Profile. Signed writes prefer the known owner."))
            }else{sub}
        });
    if verbose {
        apply_verbose_help_template(command)
    } else {
        command
    }
}

pub(crate) fn usage(verbose: bool) {
    eprintln!(
        "{ABOUT}

Version: {VERSION}

Usage: lockbox [LOCKBOX] <command> [arguments]

Global options:
    --verbose        Show detailed command forms and advanced options.
    --vault NAME     Select a Vault by name or directory for one command.
    --profile NAME  Select a key-pair Profile for one command.
    --authorise-with LABEL  Require this enrolled security key or passkey to unlock the Profile. Required when eligible providers are mixed.
-h, --help           Print this usage information.
-V, --version        Print version information.

Available commands:

Archives
  create          Create a new encrypted lockbox.
  open            Open a lockbox for later commands.
  close           Close the lockbox.

Files
  add             Add a file or directory to a lockbox.
  mirrors         Manage persistent host-directory mirror projects.
  extract         Extract files from a lockbox.
  cat             Write a stored file to stdout.
  list            List stored entries.
  remove          Remove stored entries (aliases: rm, delete).
  move            Move or rename a stored entry (aliases: mv, rename).

Data
  description     Get, set, or clear the encrypted lockbox description (alias: desc).
  variables       Store, retrieve, edit, list, export, or remove variable values.
  forms           Manage typed multi-field form records.

Session
  session         Manage the default Lockbox and keys cached by the Session Agent.

Setup
  setup           Configure the local Vault, shell completion and AI agent skills.

Sharing
  access          Grant or revoke who can open a lockbox.

Diagnostics
  doctor          Diagnose and maintain vaults and lockboxes.

Vault
  vault           Manage profiles, contacts, and reusable forms."
    );

    if verbose {
        eprintln!(
            "
Advanced global options:
    --key <raw-content-key>    Developer override: open with a raw content key supplied out of band.

Advanced command options:
  lockbox [LOCKBOX] add --jobs auto|1|N <source>... [--to <lockbox-path>]

Developer and compatibility commands:
  keygen          Generate raw keypair files.
  open-key        Open a lockbox using a vault private key.
  visualize       Print internal lockbox structure.

Maintenance commands:
  doctor recover  Recover damaged Lockboxes.
  doctor migrate  Migrate Vaults and Lockboxes between native format versions.

Process variables:
  LOCKBOX_KEY=<raw-content-key> lockbox <command> ...
    LOCKBOX_PASSWORD=<password> lockbox <lockbox> open
  LOCKBOX_OPEN_DURATION=30m lockbox <lockbox> open
  LOCKBOX_VAULT_PASSWORD=<password> lockbox vault <command>
  LOCKBOX_PLATFORM_SECRET_STORE=auto|disabled lockbox vault <command>
  LOCKBOX_SESSION_AGENT_DIR=<dir> lockbox <command> ...
  LOCKBOX_VAULT_DIR=<dir> lockbox <command> ...

Raw content keys are for developer recovery and local testing. reVault does not
print or export them; normal commands should open through the vault session."
        );
    }

    eprintln!(
        "
Run \"lockbox <command> --help\" for more information about a command."
    );
}

fn archive_command(name: &'static str, about: &'static str) -> Command {
    base_command(name, about)
}

fn recovery_command(verbose: bool) -> Command {
    Command::new("recover")
        .about("Recover a lockbox and preserve incomplete file fragments separately.")
        .after_help(verbose_help(
            verbose,
            "Examples:\n  lockbox damaged.lbox doctor recover\n  lockbox damaged.lbox doctor recover --directory recovered-files\n  lockbox damaged.lbox doctor recover --output recovered.lbox\n  lockbox damaged.lbox doctor recover --dry-run --format table",
            "Context:\n  Recover supports format 2 and current-format Lockboxes. It creates <name>.recovered.lbox by default, preserving fully recovered files and recoverable archive metadata. Only incomplete files need a separate private directory, created automatically when needed and reported with a manifest of verified ranges and gaps. --output selects the recovered Lockbox; --directory selects the incomplete-file directory. --dry-run reports planned outputs without writing. The original is retained by default. Explicit in-place --output with --overwrite can complete pending transaction cleanup. Retain the original and verify recovered content.",
        ))
        .arg(
            Arg::new("directory")
                .long("directory")
                .value_name("RECOVERY_DIRECTORY")
                .value_hint(ValueHint::DirPath)
                .help("Choose the incomplete-file sidecar directory; created only when needed, otherwise a unique sibling is selected automatically."),
        )
        .arg(
            Arg::new("output")
                .long("output")
                .short('o')
                .value_name("RECOVERED_LOCKBOX")
                .value_hint(ValueHint::Other)
                .add(ArgValueCompleter::new(completion::lockbox_destination_candidates))
                .help("Output Lockbox path or a@alias; existing files require --overwrite."),
        )
        .arg(
            Arg::new("overwrite")
                .long("overwrite")
                .action(ArgAction::SetTrue)
                .help("Replace the salvage output file if it already exists."),
        )
        .arg(
            Arg::new("dry-run")
                .long("dry-run")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["output", "overwrite"])
                .help("Report the detected recovery operation without changing files."),
        )
        .arg(
            Arg::new("quiet")
                .short('q')
                .long("quiet")
                .action(ArgAction::SetTrue)
                .help("Suppress progress messages; recovery output is unchanged."),
        )
        .arg(Arg::new("diagnostics").long("diagnostics").value_name("NEW_REPORT_FILE").value_hint(ValueHint::FilePath)
            .help("Write a private diagnostic report containing stages, timings, versions, counts and opaque entry IDs; excludes paths, names, content, credentials and raw errors. Reveals archive structure counts."))
        .arg(output_format_arg())
}

fn file_command(name: &'static str, about: &'static str) -> Command {
    base_command(name, about)
}

fn mirror_command(verbose: bool) -> Command {
    file_command(
        "mirrors",
        "Manage named host-to-lockbox directory mirrors.",
    )
    .alias("mirror")
    .override_usage(
        "lockbox [LOCKBOX] mirrors <NAME> create --from <HOST_DIRECTORY> --to <LOCKBOX_DIRECTORY>\n       lockbox [LOCKBOX] mirrors [NAME] <COMMAND>",
    )
    .subcommand_required(true)
    .arg_required_else_help(true)
    .subcommand_precedence_over_arg(true)
    .arg(
        Arg::new("project")
            .value_name("NAME")
            .required(false)
            .add(ArgValueCompleter::new(completion::mirror_project_candidates))
            .help("Mirror project name. Required before 'create'; otherwise omit when exactly one project exists."),
    )
    .subcommands([
        Command::new("create")
            .about("Create a mirror project without importing files.")
            .override_usage(
                "lockbox [LOCKBOX] mirrors <NAME> create --from <HOST_DIRECTORY> --to <LOCKBOX_DIRECTORY>",
            )
            .arg(
                Arg::new("misplaced-project")
                    .value_name("MISPLACED_NAME")
                    .hide(true),
            )
            .arg(
                Arg::new("from")
                    .long("from")
                    .value_name("HOST_DIRECTORY")
                    .value_hint(ValueHint::DirPath),
            )
            .arg(
                Arg::new("to")
                    .long("to")
                    .value_name("LOCKBOX_DIRECTORY")
                    .add(ArgValueCompleter::new(completion::archive_directory_candidates)),
            )
            .arg(
                Arg::new("adopt")
                    .long("adopt")
                    .action(ArgAction::SetTrue)
                    .help("Allow the project to take ownership of an existing non-empty directory."),
            )
            .arg(
                Arg::new("strict")
                    .long("strict")
                    .action(ArgAction::SetTrue)
                    .help("Re-hash every selected source file before committing each update."),
            ),
        Command::new("projects")
            .about("List configured mirror projects.")
            .arg(output_format_arg()),
        Command::new("info")
            .about("Show one mirror project's configuration.")
            .arg(output_format_arg()),
        Command::new("status")
            .about("Calculate the complete update plan without changing the lockbox.")
            .arg(
                Arg::new("quiet")
                    .short('q')
                    .long("quiet")
                    .action(ArgAction::SetTrue)
                    .help("Suppress progress messages; status output is unchanged."),
            )
            .arg(output_format_arg()),
        Command::new("update")
            .about("Update the managed directory from its configured host source.")
            .arg(
                Arg::new("force")
                    .long("force")
                    .action(ArgAction::SetTrue)
                    .help("Apply without prompting after safety checks pass."),
            )
            .arg(
                Arg::new("allow-empty")
                    .long("allow-empty")
                    .action(ArgAction::SetTrue)
                    .help("Allow an empty selected source set to remove managed files."),
            )
            .arg(
                Arg::new("allow-large-delete")
                    .long("allow-large-delete")
                    .action(ArgAction::SetTrue)
                    .help("Allow removal of more than half the managed files."),
            )
            .arg(
                Arg::new("quiet")
                    .short('q')
                    .long("quiet")
                    .action(ArgAction::SetTrue)
                    .help("Suppress progress messages; result output is unchanged."),
            ),
        Command::new("configure")
            .about("Change persistent mirror behaviour.")
            .group(
                clap::ArgGroup::new("setting")
                    .required(true)
                    .multiple(true)
                    .args(["missing-files", "strict", "no-strict"]),
            )
            .arg(
                Arg::new("missing-files")
                    .long("missing-files")
                    .value_name("remove|retain")
                    .value_parser(["remove", "retain"])
                    .help(
                        "Choose whether updates remove or retain lockbox files absent from the selected host content.",
                    ),
            )
            .arg(
                Arg::new("strict")
                    .long("strict")
                    .action(ArgAction::SetTrue)
                    .conflicts_with("no-strict")
                    .help("Re-hash every selected source file before committing updates."),
            )
            .arg(
                Arg::new("no-strict")
                    .long("no-strict")
                    .action(ArgAction::SetTrue)
                    .help("Re-hash only source files whose metadata changes."),
            ),
        Command::new("rebind")
            .about("Bind the project to a moved or replaced host directory.")
            .arg(
                Arg::new("from")
                    .long("from")
                    .value_name("HOST_DIRECTORY")
                    .required(true)
                    .value_hint(ValueHint::DirPath),
            )
            .arg(
                Arg::new("force")
                    .long("force")
                    .action(ArgAction::SetTrue)
                    .help("Rebind without prompting."),
            ),
        Command::new("forget")
            .about("Remove project metadata while retaining its files.")
            .arg(
                Arg::new("force")
                    .long("force")
                    .action(ArgAction::SetTrue)
                    .help("Forget without prompting."),
            ),
        Command::new("destroy")
            .visible_alias("delete-project")
            .about("Delete the project and its complete managed directory.")
            .arg(
                Arg::new("force")
                    .long("force")
                    .action(ArgAction::SetTrue)
                    .help("Delete without prompting."),
            ),
        mirror_rule_command(),
        mirror_add_command(verbose),
        mirror_extract_command(),
        Command::new("cat")
            .about("Write a project file to stdout.")
            .arg(
                required("path", "Project-relative stored file path.")
                    .add(ArgValueCompleter::new(completion::mirror_entry_candidates)),
            ),
        Command::new("list")
            .visible_alias("ls")
            .about("List project entries.")
            .arg(output_format_arg())
            .arg(
                Arg::new("recursive")
                    .short('R')
                    .long("recursive")
                    .action(ArgAction::SetTrue),
            )
            .arg(
                optional("path", "Optional project-relative path or glob.")
                    .add(ArgValueCompleter::new(completion::mirror_entry_candidates)),
            ),
        Command::new("remove")
            .visible_aliases(["rm", "delete"])
            .about("Remove project entries.")
            .arg(
                Arg::new("force")
                    .long("force")
                    .action(ArgAction::SetTrue),
            )
            .arg(
                Arg::new("recursive")
                    .short('r')
                    .visible_short_alias('R')
                    .long("recursive")
                    .action(ArgAction::SetTrue),
            )
            .arg(
                Arg::new("paths")
                    .value_name("PATH_OR_GLOB")
                    .num_args(1..)
                    .action(ArgAction::Append)
                    .required(true)
                    .add(ArgValueCompleter::new(completion::mirror_entry_candidates)),
            ),
        Command::new("move")
            .visible_aliases(["mv", "rename"])
            .about("Move or rename a project entry.")
            .arg(
                required("from", "Project-relative source path.")
                    .add(ArgValueCompleter::new(completion::mirror_entry_candidates)),
            )
            .arg(
                required("to", "Project-relative destination path.")
                    .add(ArgValueCompleter::new(completion::mirror_directory_candidates)),
            ),
    ])
    .after_help(verbose_help(
        verbose,
        "Examples:\n  lockbox store.lbox mirrors project create --from ./project --to /projects/project\n  lockbox store.lbox mirrors project status\n  lockbox store.lbox mirrors project update\n  lockbox store.lbox mirrors project rules add exclude '*.tmp'",
        "Context:\n  A mirror project exclusively owns one lockbox directory. Status is the only preview operation; update applies the freshly calculated plan.",
    ))
}

fn mirror_rule_command() -> Command {
    Command::new("rules")
        .alias("rule")
        .about("List or change persistent mirror selection rules.")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommands([
            Command::new("list")
                .visible_alias("ls")
                .arg(
                    Arg::new("kind")
                        .value_name("include|exclude")
                        .value_parser(["include", "exclude"]),
                )
                .arg(output_format_arg()),
            Command::new("add")
                .arg(required_rule_kind())
                .arg(rule_patterns()),
            Command::new("remove")
                .visible_aliases(["rm", "delete"])
                .arg(required_rule_kind())
                .arg(
                    rule_patterns().add(ArgValueCompleter::new(completion::mirror_rule_candidates)),
                ),
            Command::new("clear").arg(
                Arg::new("kind")
                    .value_name("include|exclude|all")
                    .required(true)
                    .value_parser(["include", "exclude", "all"]),
            ),
        ])
}

fn required_rule_kind() -> Arg {
    Arg::new("kind")
        .value_name("include|exclude")
        .required(true)
        .value_parser(["include", "exclude"])
}

fn rule_patterns() -> Arg {
    Arg::new("patterns")
        .value_name("PATTERN")
        .num_args(1..)
        .action(ArgAction::Append)
        .required(true)
}

fn mirror_add_command(verbose: bool) -> Command {
    Command::new("add")
        .about("Add host files within the managed project directory.")
        .arg(
            Arg::new("recursive")
                .short('r')
                .long("recursive")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("jobs")
                .long("jobs")
                .value_name("auto|1|N")
                .hide(!verbose),
        )
        .arg(
            Arg::new("to")
                .long("to")
                .value_name("PROJECT_PATH")
                .add(ArgValueCompleter::new(
                    completion::mirror_directory_candidates,
                )),
        )
        .arg(
            Arg::new("overwrite")
                .long("overwrite")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("quiet")
                .short('q')
                .long("quiet")
                .action(ArgAction::SetTrue),
        )
        .arg(filter_arg("include"))
        .arg(filter_arg("exclude"))
        .arg(
            Arg::new("sources")
                .value_name("SOURCE")
                .num_args(1..)
                .action(ArgAction::Append)
                .required(true)
                .value_hint(ValueHint::AnyPath),
        )
}

fn mirror_extract_command() -> Command {
    Command::new("extract")
        .override_usage("lockbox [LOCKBOX] mirrors [NAME] extract [OPTIONS] <PATH> <DESTINATION>\n       lockbox [LOCKBOX] mirrors [NAME] extract [OPTIONS] [PATH] --to <DESTINATION>")
        .group(clap::ArgGroup::new("extract-destination").args(["destination", "to"]).required(true))
        .args(super::extraction_limits::args())
        .about("Extract a project file, directory, or the complete project.")
        .after_help(
            "Examples:\n  lbx house.lbox mirrors home extract notes.txt ./notes.txt\n  lbx house.lbox mirrors home extract docs ./docs\n  lbx house.lbox mirrors home extract docs --to ./docs\n  lbx house.lbox mirrors home extract --to ./restore",
        )
        .arg(
            Arg::new("to")
                .long("to")
                .value_name("DESTINATION")
                .value_hint(ValueHint::AnyPath)
                .conflicts_with("destination")
                .help("Exact host destination for PATH, or directory for the complete project when PATH is omitted."),
        )
        .arg(
            Arg::new("overwrite")
                .long("overwrite")
                .action(ArgAction::SetTrue)
                .help("Overwrite existing files at the host destination."),
        )
        .arg(
            Arg::new("restore-symlinks")
                .long("restore-symlinks")
                .action(ArgAction::SetTrue)
                .help("Restore symlinks when extracting a directory."),
        )
        .arg(
            Arg::new("restore-permissions")
                .long("restore-permissions")
                .action(ArgAction::SetTrue)
                .help("Restore stored permissions (default)."),
        )
        .arg(
            Arg::new("no-restore-permissions")
                .long("no-restore-permissions")
                .action(ArgAction::SetTrue)
                .conflicts_with("restore-permissions")
                .help("Use host-created permissions instead of stored permissions."),
        )
        .arg(
            Arg::new("path")
                .value_name("PATH")
                .help("Project-relative file or directory to extract; omit only when restoring the complete project with --to."),
        )
        .arg(
            Arg::new("destination")
                .value_name("DESTINATION")
                .requires("path")
                .help("Exact host filename or directory for PATH; a file needs a filename, not just '.'."),
        )
}

fn filter_arg(name: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name("PATTERN")
        .action(ArgAction::Append)
        .help(if name == "include" {
            "Include matching source-relative paths or globs. Repeat as needed."
        } else {
            "Exclude matching source-relative paths or globs. Repeat as needed."
        })
}

fn sharing_command(name: &'static str, about: &'static str) -> Command {
    base_command(name, about)
}

fn developer_command(name: &'static str, about: &'static str) -> Command {
    base_command(name, about).hide(true)
}

fn base_command(name: &'static str, about: &'static str) -> Command {
    Command::new(name)
        .about(about)
        .disable_help_subcommand(true)
}

fn variables_command(verbose: bool) -> Command {
    base_command(
        "variables",
        "Store, retrieve, edit, list, export, or remove variable values.",
    )
    .aliases(["var", "variable"])
    .subcommand(item_description_command(verbose, "description", false))
    .after_help(verbose_help(
        verbose,
        "Examples:\n  lockbox secrets.lbox variables set APP_MODE production\n  lockbox secrets.lbox variables set APP_MODE=production\n  lockbox secrets.lbox variables get APP_MODE\n  lockbox secrets.lbox variables export",
        "Context:\n  Variables let you store name/value pairs securely in your lockbox. Names and matching are case-sensitive on every platform. For secrets, such as an API key, set the variable using the --secret flag to ensure an additional level of security is applied to those values.",
    ))
    .subcommand_required(true)
    .arg_required_else_help(true)
    .subcommand(super::variable_import::command())
    .subcommand(Command::new("edit")
        .about("Edit multiline variables. Selected secrets are visible while editing.")
        .long_about("Edit variables in an interactive terminal. Press I in the list to import a configuration from a bracketed paste. Pasting while editing a single value inserts literal text. The list masks secrets. Opening a secret for editing reveals it to the terminal. Avoid shared or recorded sessions. Ctrl+S stages a value. Ctrl+S from the list saves changes together. Quit without saving discards staged edits."))
    .subcommand(Command::new("generate")
        .about("Generate a new secret variable as lowercase hexadecimal. Never replaces an existing variable.")
        .arg(Arg::new("args").value_name("NAME").required(true).action(ArgAction::Append).num_args(1))
        .arg(Arg::new("secret").long("secret").action(ArgAction::SetTrue).help("Generated values are always secret"))
        .arg(Arg::new("bits").long("bits").default_value("256").value_parser(["128","192","256","384","512"]).help("Random bits before hexadecimal encoding")))
    .subcommand(
        Command::new("set")
            .about("Store a variable value.")
            .after_help(verbose_help(
                verbose,
                "Examples:\n  lockbox secrets.lbox variables set APP_MODE production\n  lockbox secrets.lbox variables set APP_MODE=production\n  lockbox secrets.lbox variables set --secret API_TOKEN --interactive\n  printf '%s' \"$TOKEN\" | lockbox secrets.lbox variables set --secret --stdin API_TOKEN",
                "Context:\n  Variables set writes one named value into a lockbox. Use --secret for values that should not be exported in bulk, such as tokens and passwords. Applying --secret to an existing normal variable upgrades it; making a secret variable normal still requires delete and recreate. Choose one value source: argument, prompt, stdin, file, or process environment. Secret values cannot use --value; use --stdin, --file, --interactive, or --from-env.",
            ))
            .arg(
                Arg::new("secret")
                    .short('s')
                    .long("secret")
                    .action(ArgAction::SetTrue)
                    .help("Store the value as secret."),
            )
            .arg(
                Arg::new("args")
                    .value_name("NAME[=VALUE] [VALUE]")
                    .num_args(1..=2)
                    .action(ArgAction::Append)
                    .required(true)
                    .add(ArgValueCompleter::new(completion::archive_value_candidates))
                    .help("Variable name and optional value in the selected lockbox."),
            )
            .arg(
                Arg::new("interactive")
                    .short('i')
                    .long("interactive")
                    .action(ArgAction::SetTrue)
                    .help("Prompt for the value."),
            )
            .arg(
                Arg::new("stdin")
                    .short('t')
                    .long("stdin")
                    .action(ArgAction::SetTrue)
                    .help("Read the value from stdin."),
            )
            .arg(
                Arg::new("value")
                    .short('v')
                    .long("value")
                    .value_name("VALUE")
                    .help("Read a normal value from this argument; not accepted with --secret."),
            )
            .arg(
                Arg::new("file")
                    .short('f')
                    .long("file")
                    .value_name("FILE")
                    .value_hint(ValueHint::FilePath)
                    .help("Read the value from a file."),
            )
            .arg(
                Arg::new("from-env")
                    .short('e')
                    .long("from-env")
                    .value_name("NAME")
                    .help("Read the value from a process variable."),
            ),
    )
    .subcommand(
        Command::new("get")
            .about("Print one stored variable value by name.")
            .after_help(verbose_help(
                verbose,
                "Examples:\n  lockbox secrets.lbox variables get APP_MODE\n  lockbox secrets.lbox variables get --secret API_TOKEN\n  lockbox secrets.lbox variables get --secret --output api-token.txt API_TOKEN",
                "Context:\n  Variables get reads one named value from a lockbox. Names are case-sensitive, independently of host environment-variable behavior. Secret values require --secret so accidental terminal output is an explicit user choice. Use --output when the exact bytes should go to a file.",
            ))
            .arg(
                Arg::new("secret")
                    .short('s')
                    .long("secret")
                    .action(ArgAction::SetTrue)
                    .help("Print a secret value."),
            )
            .arg(
                Arg::new("output")
                    .long("output")
                    .value_name("FILE")
                    .value_hint(ValueHint::AnyPath)
                    .help("Write the exact value bytes to a file instead of stdout."),
            )
            .arg(
                Arg::new("overwrite")
                    .long("overwrite")
                    .requires("output")
                    .action(ArgAction::SetTrue)
                    .help("Replace the output file if it already exists."),
            )
            .arg(
                Arg::new("args")
                    .value_name("NAME")
                    .num_args(1)
                    .required(true)
                    .add(ArgValueCompleter::new(completion::archive_value_candidates))
                    .help("Variable name in the selected lockbox."),
            ),
    )
    .subcommand(
        Command::new("list")
            .about("List variable values.")
            .visible_alias("ls")
            .after_help(verbose_help(
                verbose,
                "Examples:\n  lockbox secrets.lbox variables list\n  lockbox secrets.lbox variables list /production\n  lockbox secrets.lbox variables list '**/API_KEY'\n  lockbox secrets.lbox variables list --format json",
                "Context:\n  Variables list shows value names and whether each value is normal or secret. It does not print stored values. Paths and glob patterns are case-sensitive. Dot-prefixed variables are hidden unless --all is supplied. Pass a path such as /production to list that group, or a glob such as **/API_KEY to match names across groups.",
            ))
            .arg(output_format_arg())
            .arg(
                Arg::new("all")
                    .short('a')
                    .long("all")
                    .action(ArgAction::SetTrue)
                    .help("Include dot-prefixed hidden variables."),
            )
            .arg(
                Arg::new("args")
                    .value_name("PATTERN")
                    .num_args(0..=1)
                    .action(ArgAction::Append)
                    .add(ArgValueCompleter::new(completion::archive_value_candidates))
                    .help("Optional variable path or glob pattern."),
            ),
    )
    .subcommand(
        Command::new("export")
            .about("Print all non-secret variable values in an importable format.")
            .after_help(verbose_help(
                verbose,
                "Examples:\n  eval \"$(lockbox secrets.lbox variables export)\"\n  lockbox secrets.lbox variables export /production\n  lockbox secrets.lbox variables export '**/API_KEY'\n  lockbox secrets.lbox variables export --format posix > variables.sh\n  lockbox secrets.lbox variables export --format powershell | Invoke-Expression\n\nFormats:\n  posix       NAME='value' lines for sh, bash, and zsh. Default.\n  powershell  $env:NAME = 'value' lines for PowerShell.\n  cmd         set \"NAME=value\" lines for cmd.exe.\n  json        One JSON object per line with name and value fields.\n\n`variables export` writes to stdout. Use shell redirection to write it to a file.",
                "Context:\n  Variables export is intended for shell startup, CI setup, or scripting. It excludes secret and dot-prefixed hidden values. Use explicit variables get for hidden values or variables get --secret for secrets. The optional filter follows the same path or glob pattern rules as variables list. Grouped names are flattened with underscores for shell-safe output.",
            ))
            .arg(
                Arg::new("format")
                    .long("format")
                    .value_name("posix|powershell|cmd|json")
                    .default_value("posix")
                    .help("Output format."),
            )
            .arg(
                Arg::new("args")
                    .value_name("PATTERN")
                    .num_args(0..=1)
                    .action(ArgAction::Append)
                    .add(ArgValueCompleter::new(completion::archive_value_candidates))
                    .help("Optional variable path or glob pattern."),
            ),
    )
    .subcommand(
        Command::new("move")
            .visible_aliases(["mv", "rename"])
            .about("Move matching variables into another path.")
            .override_usage("lockbox [LOCKBOX] variables move [OPTIONS] <SOURCE> <DESTINATION>")
            .after_help(verbose_help(
                verbose,
                "Examples:\n  lockbox secrets.lbox variables rename XERO_CLIENTID XERO_CLIENT_ID\n  lockbox secrets.lbox variables move '/*' /dev\n  lockbox secrets.lbox variables mv '/production/*' /archive",
                "Context:\n  An exact source matching one variable renames it to the destination name or absolute path. A destination ending in /, a source group, or a glob treats the destination as a variable group; every match keeps its path relative to the non-glob source prefix. Existing destination variables are never overwritten. Quote glob patterns so the shell does not expand them.",
            ))
            .arg(
                Arg::new("args")
                    .value_names(["SOURCE", "DESTINATION"])
                    .num_args(2)
                    .required(true)
                    .action(ArgAction::Append)
                    .add(ArgValueCompleter::new(completion::archive_value_candidates))
                    .help("Source name, group, or glob and destination name or group in the selected lockbox."),
            ),
    )
    .subcommand(
        Command::new("remove")
            .visible_aliases(["rm", "delete"])
            .about("Remove variable values.")
            .after_help(verbose_help(
                verbose,
                "Examples:\n  lockbox secrets.lbox variables remove APP_MODE\n  lockbox secrets.lbox variables remove API_TOKEN",
                "Context:\n  Variables remove deletes one or more named values from a lockbox. It affects only lockbox records, not the current process environment.",
            ))
            .arg(
                Arg::new("args")
                    .value_name("NAME")
                    .num_args(1..)
                    .action(ArgAction::Append)
                    .required(true)
                    .add(ArgValueCompleter::new(completion::archive_value_candidates))
                    .help("One or more variable names in the selected lockbox."),
            ),
    )
}

fn description_command(verbose: bool) -> Command {
    base_command(
        "description",
        "Get, set, or clear the encrypted lockbox description.",
    )
    .after_help(verbose_help(
        verbose,
        "Examples:\n  lockbox secrets.lbox description get\n  lockbox secrets.lbox description set 'Deployment credentials for Project Atlas'\n  lockbox secrets.lbox description set --file purpose.txt\n  lockbox secrets.lbox description clear",
        "Context:\n  The description is encrypted inside the lockbox and cannot be read until the lockbox is opened. It accepts the same UTF-8 content and one-mebibyte limit as a normal variable value.",
    ))
    .subcommand_required(true)
    .arg_required_else_help(true)
    .subcommand(Command::new("get").about("Print the encrypted lockbox description."))
    .subcommand(
        Command::new("set")
            .about("Store or replace the encrypted lockbox description.")
            .arg(
                Arg::new("description")
                    .value_name("TEXT")
                    .num_args(0..=1)
                    .help("Description text."),
            )
            .arg(
                Arg::new("interactive")
                    .short('i')
                    .long("interactive")
                    .action(ArgAction::SetTrue)
                    .help("Prompt for the description."),
            )
            .arg(
                Arg::new("stdin")
                    .short('t')
                    .long("stdin")
                    .action(ArgAction::SetTrue)
                    .help("Read the description from stdin."),
            )
            .arg(
                Arg::new("file")
                    .short('f')
                    .long("file")
                    .value_name("FILE")
                    .value_hint(ValueHint::FilePath)
                    .help("Read the description from a UTF-8 file."),
            )
            .arg(
                Arg::new("from-env")
                    .short('e')
                    .long("from-env")
                    .value_name("NAME")
                    .help("Read the description from a process variable."),
            ),
    )
    .subcommand(Command::new("clear").about("Remove the encrypted lockbox description."))
}

fn item_description_command(verbose: bool, name: &'static str, field: bool) -> Command {
    let command = description_command(verbose)
        .name(name)
        .about("Get, set, or clear an item's encrypted description.")
        .after_help("Multiline UTF-8 text is supported. Use set TARGET [FIELD] TEXT or set TARGET [FIELD] --file FILE (also --stdin, --from-env, --interactive). Field targets identify a reusable definition; guidance edits create a definition revision.");
    ["get", "set", "clear"]
        .into_iter()
        .fold(command, |command, action| {
            command.mut_subcommand(action, |sub| {
                let mut sub = sub.arg(
                    Arg::new("target")
                        .value_name("TARGET")
                        .index(1)
                        .required(true),
                );
                if field {
                    sub = sub.arg(
                        Arg::new("field-id")
                            .value_name("FIELD")
                            .index(2)
                            .required(true),
                    );
                }
                if action == "set" {
                    sub = sub.mut_arg("description", |arg| arg.index(if field { 3 } else { 2 }));
                }
                sub
            })
        })
}

fn form_command(verbose: bool) -> Command {
    base_command("forms", "Manage typed multi-field form records.")
        .subcommand(item_description_command(verbose, "description", false))
        .subcommand(item_description_command(verbose, "definition-description", false))
        .subcommand(item_description_command(verbose, "field-description", true))
        .alias("form")
        .after_help(verbose_help(
            verbose,
            "Examples:\n  lockbox vault forms define login --field username:text --field password:secret\n  lockbox secrets.lbox forms use login\n  lockbox secrets.lbox forms add /work/github --type login --name GitHub --set username=bsutton\n  lockbox secrets.lbox forms show /work/github",
            "Context:\n  Forms store structured records inside a lockbox. Reusable definitions normally live in the vault and can be copied into a lockbox with forms use. Definitions remain embedded in each lockbox so published lockboxes are self-describing.",
        ))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("define")
                .about("Create or revise a form definition.")
                .override_usage(
                    "lockbox [LOCKBOX] forms define [alias] --field <NAME[:KIND[:required[:LABEL]]]>...\n\nExample:\n  lockbox secrets.lbox forms define login --field username:text --field password:secret",
                )
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox forms define login --field username:text --field password:secret\n  lockbox secrets.lbox forms define --name Login --description \"Website sign-in\" --field username:text:required:User --field password:secret:required:Password\n  lockbox secrets.lbox forms define login --name Login --description \"Website sign-in\" --field username:text:required:User --field password:secret:required:Password\n\nField form:\n  NAME[:KIND[:required[:LABEL]]]\n\nKinds:\n  text, secret, password, url, email, date, month, notes, number\n\nFormats:\n  date uses YYYY-MM-DD; month uses YYYY-MM",
                    "Context:\n  Define creates or revises a form definition. The alias is optional; when omitted, --name is required and an alias slug is derived from the display name. If the alias already resolves to exactly one definition, define appends a new revision. If an imported published lockbox has conflicting aliases, pass --definition-id to revise the intended definition explicitly.",
                ))
                .arg(
                    Arg::new("args")
                        .value_name("ALIAS")
                        .num_args(0..=1)
                        .action(ArgAction::Append)
                        .help("Optional form alias in the selected lockbox."),
                )
                .arg(
                    Arg::new("name")
                        .long("name")
                        .value_name("DISPLAY_NAME")
                        .help("Human display name for this form definition."),
                )
                .arg(
                    Arg::new("description")
                        .long("description")
                        .value_name("TEXT")
                        .help("Human description for this form definition."),
                )
                .arg(
                    Arg::new("definition-id")
                        .long("definition-id")
                        .alias("type-id")
                        .value_name("DEFINITION_ID")
                        .help("Revise or create this stable form definition id."),
                )
                .arg(
                    Arg::new("field")
                        .long("field")
                        .value_name("NAME[:KIND[:required[:LABEL]]]")
                        .action(ArgAction::Append)
                        .required(true)
                        .help("Add one field to the definition."),
                ),
        )
        .subcommand(
            Command::new("definitions")
                .about("List form definitions.")
                .arg(output_format_arg()),
        )
        .subcommand(
            Command::new("use")
                .about("Copy a vault form definition into a lockbox.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox forms use login\n  lockbox forms use login",
                    "Context:\n  Use copies a reusable definition from the vault into the lockbox. With a session default lockbox, the lockbox path can be omitted.",
                ))
                .arg(required("form", "Vault form alias or definition id.")),
        )
        .subcommand(
            Command::new("capture")
                .about("Copy a lockbox form definition into the vault.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox forms capture login\n  lockbox secrets.lbox forms capture login published-login\n  lockbox forms capture login",
                    "Context:\n  Capture stores a lockbox definition in the vault so it can be reused. Pass a new form name when the vault already uses the same alias for a different definition.",
                ))
                .arg(
                    Arg::new("form")
                        .value_name("FORM")
                        .required(true)
                        .help("Lockbox form name or definition ID to copy."),
                )
                .arg(
                    Arg::new("new-name")
                        .value_name("NEW_NAME")
                        .help("Optional new name for the Vault copy."),
                ),
        )
        .subcommand(
            Command::new("add")
                .about("Add a form record.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox forms add /work/github --type login --name GitHub\n  lockbox secrets.lbox forms add /work/github --type login --set username=bsutton --set site=https://github.com\n  lockbox secrets.lbox forms add /work/github --type login --interactive",
                    "Context:\n  Add creates one form record in the lockbox. Use --set for non-secret values known up front. Use --interactive to prompt for remaining fields, including secret fields without echoing them.",
                ))
                .arg(
                    Arg::new("args")
                        .value_name("PATH")
                        .num_args(1)
                        .required(true)
                        .add(ArgValueCompleter::new(completion::archive_value_candidates))
                        .help("Form record path in the selected lockbox."),
                )
                .arg(
                    Arg::new("type")
                        .long("type")
                        .value_name("ALIAS_OR_DEFINITION_ID")
                        .required(true)
                        .add(ArgValueCompleter::new(completion::archive_value_candidates))
                        .help("Form definition alias or stable definition id."),
                )
                .arg(
                    Arg::new("name")
                        .long("name")
                        .value_name("RECORD_NAME")
                        .help("Display name for this record. Defaults to the last path component."),
                )
                .arg(
                    Arg::new("set")
                        .long("set")
                        .value_name("FIELD=VALUE")
                        .action(ArgAction::Append)
                        .help("Set one non-secret field while adding the form record."),
                )
                .arg(
                    Arg::new("interactive")
                        .long("interactive")
                        .short('i')
                        .action(ArgAction::SetTrue)
                        .help("Prompt for fields that were not supplied with --set."),
                ),
        )
        .subcommand(
            Command::new("edit")
                .about("Edit a form record.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox forms edit /work/github --set username=bsutton\n  lockbox secrets.lbox forms edit /work/github --interactive",
                    "Context:\n  Edit updates an existing form record. Use --interactive after a form definition revision to fill fields that exist in the latest definition but are missing from the stored record.",
                ))
                .arg(
                    Arg::new("args")
                        .value_name("PATH")
                        .num_args(1)
                        .required(true)
                        .add(ArgValueCompleter::new(completion::archive_value_candidates))
                        .help("Form record path in the selected lockbox."),
                )
                .arg(
                    Arg::new("set")
                        .long("set")
                        .value_name("FIELD=VALUE")
                        .action(ArgAction::Append)
                        .help("Set one non-secret field while editing the form record."),
                )
                .arg(
                    Arg::new("interactive")
                        .long("interactive")
                        .short('i')
                        .action(ArgAction::SetTrue)
                        .help("Prompt for fields missing from the current record."),
                ),
        )
        .subcommand(
            Command::new("set")
                .about("Set one form field value.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox forms set /work/github@username alice\n  printf '%s' \"$TOKEN\" | lockbox secrets.lbox forms set --secret --stdin /work/github@token",
                    "Context:\n  Forms set updates one field. Applying --secret to a field currently defined as non-secret creates a new secret definition revision and upgrades existing values for that field across records of the same form type. Secret fields cannot be downgraded in place.",
                ))
                .arg(
                    Arg::new("args")
                        .value_names(["PATH@FIELD", "VALUE"])
                        .num_args(1..=2)
                        .required(true)
                        .add(ArgValueCompleter::new(completion::form_field_candidates))
                        .help("Form selector /path@field and optional value."),
                )
                .arg(
                    Arg::new("secret")
                        .long("secret")
                        .short('s')
                        .action(ArgAction::SetTrue)
                        .help("Set a secret field value."),
                )
                .arg(
                    Arg::new("explicit-value")
                        .long("value")
                        .short('v')
                        .value_name("VALUE")
                        .conflicts_with_all(["stdin", "file", "from-env", "interactive"])
                        .help("Set a literal non-secret field value."),
                )
                .arg(
                    Arg::new("stdin")
                        .long("stdin")
                        .short('t')
                        .action(ArgAction::SetTrue)
                        .conflicts_with_all(["explicit-value", "file", "from-env", "interactive"])
                        .help("Read the field value from stdin."),
                )
                .arg(
                    Arg::new("file")
                        .long("file")
                        .short('f')
                        .value_name("FILE")
                        .value_hint(ValueHint::FilePath)
                        .conflicts_with_all(["explicit-value", "stdin", "from-env", "interactive"])
                        .help("Read the field value from a file."),
                )
                .arg(
                    Arg::new("from-env")
                        .long("from-env")
                        .short('e')
                        .value_name("NAME")
                        .conflicts_with_all(["explicit-value", "stdin", "file", "interactive"])
                        .help("Read the field value from a variable."),
                )
                .arg(
                    Arg::new("interactive")
                        .long("interactive")
                        .short('i')
                        .action(ArgAction::SetTrue)
                        .conflicts_with_all(["explicit-value", "stdin", "file", "from-env"])
                        .help("Prompt for the field value."),
                ),
        )
        .subcommand(
            Command::new("get")
                .about("Print one form field value.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox forms get /work/github@username\n  lockbox secrets.lbox forms get --secret /work/github@password\n  lockbox secrets.lbox forms get --secret --output password.txt /work/github@password",
                    "Context:\n  Forms get reads one field from a form record. Secret fields require --secret so accidental terminal output is an explicit user choice. Use --output when the exact bytes should go to a file.",
                ))
                .arg(
                    Arg::new("args")
                        .value_name("PATH@FIELD")
                        .num_args(1)
                        .required(true)
                        .add(ArgValueCompleter::new(completion::form_field_candidates))
                        .help("Form selector /path@field."),
                )
                .arg(
                    Arg::new("secret")
                        .long("secret")
                        .short('s')
                        .action(ArgAction::SetTrue)
                        .help("Print a secret field value."),
                )
                .arg(
                    Arg::new("output")
                        .long("output")
                        .value_name("FILE")
                        .value_hint(ValueHint::AnyPath)
                        .help("Write the field value to this file."),
                )
                .arg(
                    Arg::new("overwrite")
                        .long("overwrite")
                        .requires("output")
                        .action(ArgAction::SetTrue)
                        .help("Replace the output file if it already exists."),
                ),
        )
        .subcommand(
            Command::new("show")
                .about("Show one form record.")
                .arg(
                    Arg::new("args")
                        .value_name("PATH")
                        .num_args(1)
                        .required(true)
                        .add(ArgValueCompleter::new(completion::archive_value_candidates))
                        .help("Form record path in the selected lockbox."),
                ),
        )
        .subcommand(
            Command::new("list")
                .visible_alias("ls")
                .about("List form records.")
                .arg(output_format_arg())
                .arg(
                    Arg::new("args")
                        .value_name("PATTERN")
                        .num_args(0..=1)
                        .action(ArgAction::Append)
                        .add(ArgValueCompleter::new(completion::archive_value_candidates))
                        .help("Optional form-record path or glob pattern."),
                ),
        )
        .subcommand(
            Command::new("move")
                .visible_aliases(["mv", "rename"])
                .about("Move matching form records into another path.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox forms move '/work/*' /archive\n  lockbox secrets.lbox forms mv '/dev/*' /production",
                    "Context:\n  Move treats the destination as a form-record directory. Every match keeps its path relative to the non-glob source prefix. Existing destination records are never overwritten. Quote glob patterns so the shell does not expand them.",
                ))
                .arg(
                    Arg::new("args")
                        .value_names(["SOURCE", "DESTINATION"])
                        .num_args(2)
                        .required(true)
                        .action(ArgAction::Append)
                        .add(ArgValueCompleter::new(completion::archive_value_candidates))
                        .help("Source pattern and destination directory."),
                ),
        )
        .subcommand(
            Command::new("remove")
                .visible_aliases(["rm", "delete"])
                .about("Remove form records.")
                .arg(
                    Arg::new("args")
                        .value_name("PATH")
                        .num_args(1..)
                        .action(ArgAction::Append)
                        .required(true)
                        .add(ArgValueCompleter::new(completion::archive_value_candidates))
                        .help("One or more form record paths in the selected lockbox."),
                ),
        )
}

fn session_command(verbose: bool) -> Command {
    base_command("session", "Manage the default Lockbox and keys cached by the Session Agent.")
        .disable_help_subcommand(true)
        .arg_required_else_help(false)
        .after_help(verbose_help(
            verbose,
            "Examples:\n  lockbox session\n  lockbox session default secrets.lbox\n  lockbox session default --clear\n  lockbox session auto-open lockboxes",
            "Context:\n  Session shows the default Lockbox and Lockboxes with keys cached by the Session Agent. The default Lockbox is the path used by commands that can safely omit a Lockbox argument. An open Lockbox can be read or changed without opening it again.",
        ))
        .arg(output_format_arg())
        .subcommand(Command::new("access").about("Show or set desktop access policy or read local request history.")
            .arg(Arg::new("mode").value_parser(["silent","notify","approve","history"])))
        .subcommand(Command::new("protection")
            .about("Configure the two independent Session Agent suspend protections.")
            .subcommand_required(true)
            .subcommand(Command::new("status").about("Show configured settings, environment overrides, and agent state."))
            .subcommand(Command::new("prevent-sleep")
                .about("Prevent sleep during secret operations. Auto (Linux default) tolerates a request for interactive authorization. On requires inhibition.")
                .arg(Arg::new("value").required(true).value_parser(["auto", "on", "off"]))
                .arg(Arg::new("yes").long("yes").action(ArgAction::SetTrue)
                    .help("Confirm disabling only sleep inhibition without a prompt.")))
            .subcommand(Command::new("terminate-on-suspend")
                .about("Terminate secret operations when a suspend notification arrives.")
                .arg(Arg::new("value").required(true).value_parser(["on", "off"]))
                .arg(Arg::new("yes").long("yes").action(ArgAction::SetTrue)
                    .help("Confirm disabling only termination-on-suspend without a prompt."))))
        .subcommand(
            Command::new("default")
                .about("Set this terminal's Vault or the selected Vault's default Lockbox.")
                .arg(Arg::new("default-vault").long("vault").value_name("NAME|PATH")
                    .conflicts_with_all(["clear", "clear-vault", "lockbox"])
                    .help("Switch Vaults and close this terminal's previous Vault session."))
                .arg(Arg::new("clear-vault").long("clear-vault").action(ArgAction::SetTrue)
                    .conflicts_with_all(["clear", "lockbox"]).help("Return to the original default Vault."))
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx session default --vault work\n  lbx session default @config\n  lbx --vault personal @config open\n  lbx session default --clear\n  lbx session default --clear-vault",
                    "Context:\n  Each terminal remembers one default Lockbox per Vault. Switching Vaults closes the previous Vault's cached keys in this terminal. Switching back restores the path. Use --clear to forget a Lockbox path or --clear-vault to return to the original Vault. A leading --vault overrides the selection for just one command.",
                ))
                .arg(
                    Arg::new("clear")
                        .long("clear")
                        .action(ArgAction::SetTrue)
                        .conflicts_with("lockbox")
                        .help("Clear the default lockbox."),
                )
                .arg(optional("lockbox", "Lockbox filename, bare alias or a@alias.").required_unless_present_any(["clear", "default-vault", "clear-vault"])),
        )
        .subcommand(
            Command::new("close-all")
                .about("Close all lockboxes.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox session close-all",
                    "Context:\n  Close-all clears every cached Lockbox content key from the Session Agent and clears the default Lockbox.",
                )),
        )
        .subcommand(
            Command::new("stop")
                .about("Close all open Lockboxes and stop the Session Agent.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox session stop",
                    "Context:\n  Stop clears cached Lockbox keys, clears the default Lockbox, and shuts down the Session Agent process. Later commands can start it again when needed.",
                )),
        )
        .subcommand(
            Command::new("auto-open")
                .about("Allow reVault to use your OS login to automatically open the vault and lockboxes as required.")
                .disable_help_subcommand(true)
                .arg_required_else_help(false)
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox session auto-open status\n  lockbox session auto-open disable\n  lockbox session auto-open disable --yes\n  lockbox session auto-open vault\n  lockbox session auto-open lockboxes",
                    "Context:\n  Auto-open controls whether reVault may use your OS login to automatically open only the vault, or both the vault and lockboxes as required.",
                ))
                .subcommand(
                    Command::new("status")
                        .about("Show the current Auto Open scope.")
                        .arg(output_format_arg()),
                )
                .subcommand(
                    Command::new("disable")
                        .about("Disable Auto Open and close all open Lockboxes.")
                        .after_help(verbose_help(
                            verbose,
                            "Examples:\n  lockbox session auto-open disable\n  lockbox session auto-open disable --yes",
                            "Context:\n  Disabling Auto Open removes the stored Vault passphrase from the platform credential store and closes all open Lockboxes.",
                        ))
                        .arg(
                            Arg::new("yes")
                                .long("yes")
                                .action(ArgAction::SetTrue)
                                .help("Disable Auto Open without prompting."),
                        ),
                )
                .subcommand(Command::new("vault").about(
                    "Allow reVault to automatically open the vault only.",
                ))
                .subcommand(Command::new("lockboxes").about(
                    "Allow reVault to automatically open the vault and lockboxes.",
                )),
        )
}

fn access_command(verbose: bool) -> Command {
    sharing_command("access", "Grant or revoke who can open a lockbox.")
        .after_help(verbose_help(
            verbose,
            "Examples:\n  lockbox secrets.lbox access list\n  lockbox secrets.lbox access grant alice\n  lockbox secrets.lbox access revoke alice\n  lockbox secrets.lbox access revoke 2",
            "Context:\n  Access entries are stored on a lockbox and describe which profiles or contacts may open it. Use this command when sharing a lockbox or rotating/revoking access.",
        ))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("grant")
                .about("Allow a key-pair profile, password profile or contact to open a lockbox.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox access grant alice\n  lockbox secrets.lbox access grant profile:alice\n  lockbox secrets.lbox access grant contact:alice\n  lockbox secrets.lbox access grant alice ./alice.pub",
                    "Context:\n  Access grant allows a profile or contact to open the lockbox. Password profiles add password access slots using their vault-managed secrets. A bare name can refer to one of your saved profiles or saved contacts. If both use the same name, use profile:name or contact:name. For a public key file, provide the contact name first so the lockbox can record who the access entry belongs to.",
                ))
                .arg(
                    Arg::new("recipient")
                        .value_name("RECIPIENT")
                        .required(true)
                        .help("Profile name, contact name, profile:name, or contact:name."),
                )
                .arg(
                    Arg::new("public-key")
                        .value_name("PUBLIC_KEY")
                        .help("Public key path when granting access to a new contact name."),
                ),
        )
        .subcommand(
            Command::new("list")
                .about("List who can open a lockbox.")
                .visible_alias("ls")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox access list\n  lockbox secrets.lbox access list --format json",
                    "Context:\n  Owner shows the local Profile matching the verified signature. Use --verbose to see its fingerprint. Name is a separate local label for each recipient. Contact names are not stored in lockbox metadata, so this output cannot identify or correlate the same contact across lockboxes. Use slot ids from this output when revoking access.",
                ))
                .arg(output_format_arg()),
        )
        .subcommand(
            Command::new("revoke")
                .about("Revoke access from a lockbox.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox secrets.lbox access revoke alice\n  lockbox secrets.lbox access revoke 2\n  lockbox secrets.lbox access revoke alice bob 7",
                    "Context:\n  Access revoke removes one or more open slots and rewrites the archive with a fresh content key. Pass local profile/contact names when this vault remembers which slots were granted for those names, or pass the slot id from access list. reVault fails safely if retained access cannot be reconstructed.",
                ))
                .arg(
                    Arg::new("args")
                        .value_name("NAME_OR_SLOT_ID...")
                        .num_args(1..)
                        .action(ArgAction::Append)
                        .required(true)
                        .help("Local access names or slot ids in the selected lockbox."),
                ),
        )
        .subcommand(
            Command::new("refresh")
                .about("Refresh stale lockbox access entries.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox project.lbox access refresh alice\n  lockbox access refresh --all alice\n  lockbox access refresh --all --dry-run",
                    "Context:\n  Access refresh checks named contact access entries and rewrites matching entries to the current vault Profile key. Use --dry-run first to see the planned changes and missing known lockboxes.",
                ))
                .arg(
                    Arg::new("all")
                        .long("all")
                        .action(ArgAction::SetTrue)
                        .help("Check every lockbox known to the vault."),
                )
                .arg(
                    Arg::new("args")
                        .value_name("PROFILE")
                        .num_args(0..=1)
                        .action(ArgAction::Append)
                        .help("Profile for the selected lockbox, or an optional profile with --all."),
                )
                .arg(
                    Arg::new("dry-run")
                        .long("dry-run")
                        .action(ArgAction::SetTrue)
                        .help("Print the refresh plan without changing lockboxes."),
                )
                .arg(
                    Arg::new("yes")
                        .long("yes")
                        .action(ArgAction::SetTrue)
                        .help("Apply without interactive confirmation."),
                ),
        )
}

fn vault_command(verbose: bool) -> Command {
    base_command("vault", "Manage profiles, contacts, and reusable forms.")
        .alias("vaults")
        .after_help("Examples:\n  lbx vault ls\n  lbx vault create work\n  lbx session default --vault work\n  lbx --vault personal vault profiles ls\n  sudo lbx vault create handyman --machine --system\n  sudo lbx --vault system:handyman vault profiles ls\n\nUse user:NAME or system:NAME for identical names. Existing unnamed Vaults are available as user:default and system:default.")
        .subcommand(Command::new("list").visible_alias("ls").about("List Vaults and file access without unlocking them. * marks this terminal's default."))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("create")
                .about("Create the local Vault and its default Profile.")
                .arg(Arg::new("vault-name").value_name("NAME").help("Create a named Vault without changing the terminal default."))
                .arg(Arg::new("system").long("system").requires("machine").action(ArgAction::SetTrue)
                    .help("Provision a Linux host + TPM2 service Vault as root in /etc/revault/vault (override with LOCKBOX_VAULT_DIR)."))
                .arg(Arg::new("machine").long("machine").action(ArgAction::SetTrue)
                    .conflicts_with("overwrite")
                    .help("Bind a new Vault to this OS account and machine. No portable recovery password."))
                .arg(Arg::new("overwrite").long("overwrite").action(ArgAction::SetTrue)
                    .help("Replace an existing passphrase Vault and discard its local records."))
                .after_help(verbose_help(verbose,
                    "Use lbx vault verify to check an existing Vault. Keep an independent recovery recipient for machine-bound Lockboxes.",
                    "Context:\n  The Vault stores Profiles, Contacts, and access-directory backups. A new Vault also gets a default Profile. Choose a passphrase of at least 15 characters or use --machine under the service account.")),
        )
        .subcommand(Command::new("verify").about("Check access to the existing Vault with its passphrase or machine credential."))
        .subcommand(
            Command::new("backup")
                .about("Create an encrypted backup archive of the local vault.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox vault backup ./vault-backup.lockbox-backup\n  lockbox vault backup --overwrite ./vault-backup.lockbox-backup",
                    "Context:\n  Backup takes a locked snapshot of the encrypted local-vault.lbox file and stores it with a manifest and checksum. It does not decrypt or export vault records.",
                ))
                .arg(
                    Arg::new("overwrite")
                        .long("overwrite")
                        .action(ArgAction::SetTrue)
                        .help("Replace an existing backup file."),
                )
                .arg(
                    required("output", "Path to the encrypted backup file to create.\nExample: ./vault-backup.lockbox-backup")
                        .value_name("backup-file"),
                ),
        )
        .subcommand(
            Command::new("passphrase")
                .about("Change the Vault passphrase.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox Vault passphrase",
                    "Context:\n  The command verifies the current Vault passphrase, creates an encrypted backup of the Vault file, then replaces the Vault passphrase. Store the new passphrase safely; reVault cannot recover the Vault without it.",
                )),
        )
        .subcommand(
            Command::new("restore")
                .about("Restore the local vault from an encrypted backup archive.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox vault restore ./vault-backup.lockbox-backup\n  lockbox vault restore --overwrite ./vault-backup.lockbox-backup",
                    "Context:\n  Restore verifies the backup checksum before replacing the local vault. Existing vaults are not overwritten unless --overwrite is passed.",
                ))
                .arg(
                    Arg::new("overwrite")
                        .long("overwrite")
                        .action(ArgAction::SetTrue)
                        .help("Replace the existing local vault."),
                )
                .arg(
                    required("backup", "Path to the encrypted backup file to restore from.\nExample: ./vault-backup.lockbox-backup")
                        .value_name("backup-file"),
                ),
        )
        .subcommand(super::protected::devices::command())
        .subcommand(vault_profile_command(verbose))
        .subcommand(
            Command::new("forms")
                .subcommand(item_description_command(verbose, "description", false))
                .subcommand(item_description_command(verbose, "field-description", true))
                .alias("form")
                .about("Manage reusable form definitions.")
                .disable_help_subcommand(true)
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox vault forms define login --field username:text --field password:secret\n  lockbox vault forms list\n  lockbox secrets.lbox forms use login",
                    "Context:\n  Vault form definitions are reusable templates stored in the local vault. Use forms use to copy one into a lockbox before creating records that use it.",
                ))
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommand(
                    Command::new("define")
                        .about("Create or revise a reusable form definition.")
                .override_usage(
                    "lockbox vault forms define [alias] --field <NAME[:KIND[:required[:LABEL]]]>...",
                )
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox vault forms define login --field username:text --field password:secret\n  lockbox vault forms define --name Login --description \"Website sign-in\" --field username:text:required:User --field password:secret:required:Password\n  lockbox vault forms define login --name Login --description \"Website sign-in\" --field username:text:required:User --field password:secret:required:Password\n\nField form:\n  NAME[:KIND[:required[:LABEL]]]\n\nKinds:\n  text, secret, password, url, email, date, month, notes, number\n\nFormats:\n  date uses YYYY-MM-DD; month uses YYYY-MM",
                    "Context:\n  Define stores the reusable form definition in the vault. The alias is optional; when omitted, --name is required and an alias slug is derived from the display name. If the alias already resolves to one definition, define appends a new revision.",
                ))
                        .arg(optional("alias", "Form alias."))
                        .arg(
                            Arg::new("name")
                                .long("name")
                                .value_name("DISPLAY_NAME")
                                .help("Human display name for this form definition."),
                        )
                        .arg(
                            Arg::new("description")
                                .long("description")
                                .value_name("TEXT")
                                .help("Human description for this form definition."),
                        )
                        .arg(
                            Arg::new("definition-id")
                                .long("definition-id")
                                .alias("type-id")
                                .value_name("DEFINITION_ID")
                                .help("Revise or create this stable form definition id."),
                        )
                        .arg(
                            Arg::new("field")
                                .long("field")
                                .value_name("NAME[:KIND[:required[:LABEL]]]")
                                .action(ArgAction::Append)
                                .required(true)
                                .help("Add one field to the definition."),
                        ),
                )
                .subcommand(
                    Command::new("list")
                        .visible_alias("ls")
                        .about("List reusable form definitions.")
                        .arg(output_format_arg()),
                ),
        )
        .subcommand(
            Command::new("contacts")
                .subcommand(Command::new("pending").about("List Contact access removed during migration.").arg(output_format_arg()))
                .subcommand(Command::new("restore").about("Restore access using a verified replacement Contact key.")
                    .arg(required("name", "Contact name."))
                    .arg(optional("lockbox", "Lockbox alias or path.").long("lockbox").value_name("ALIAS-OR-PATH"))
                    .arg(Arg::new("yes").long("yes").action(ArgAction::SetTrue).help("Apply the displayed grants without prompting.")))
                .subcommand(Command::new("dismiss").about("Remove reminders for former recipients.")
                    .arg(Arg::new("name").required_unless_present_any(["unidentified", "passwords"]).conflicts_with_all(["unidentified", "passwords"]))
                    .arg(Arg::new("passwords").long("passwords").requires("lockbox").conflicts_with("unidentified").action(ArgAction::SetTrue).help("Dismiss reviewed password access for one Lockbox."))
                    .arg(Arg::new("unidentified").long("unidentified").requires("lockbox").action(ArgAction::SetTrue))
                    .arg(optional("lockbox", "Lockbox alias or path.").long("lockbox").value_name("ALIAS-OR-PATH"))
                    .arg(Arg::new("yes").long("yes").action(ArgAction::SetTrue).help("Dismiss the displayed reminders without prompting.")))
                .subcommands(super::exchange::commands())
                .alias("contact")
                .about("Manage contacts that can be given access to a lockbox.")
                .disable_help_subcommand(true)
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox vault contacts list\n  lockbox vault contacts receive <publish-code> alice\n  lockbox vault contacts import alice ./alice.pub --fingerprint <fingerprint-code> --fingerprint-channel phone-call-to-owner\n  lockbox vault contacts remove alice",
                    "Context:\n  Contacts are saved public keys for other people or systems. A contact can be added to a lockbox access list, but cannot open a lockbox by itself; opening requires the matching private profile.",
                ))
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommand(
                    Command::new("list")
                        .about("List saved contacts.")
                        .visible_alias("ls")
                        .after_help(verbose_help(
                            verbose,
                            "Examples:\n  lockbox vault contacts list\n  lockbox vault contacts list --format json",
                            "Context:\n  Contacts list shows public keys you have saved for other profiles. Saved contacts have already passed fingerprint verification during import or receive; there is no separate trust-state that changes over time. Use these names with access grant when granting lockbox access.",
                        ))
                        .arg(output_format_arg()),
                )
                .subcommand(
                    Command::new("import")
                        .about("Import a contact public key after fingerprint verification.")
                        .after_help(verbose_help(
                            verbose,
                            "Examples:\n  lockbox vault contacts import alice ./alice.pub --fingerprint <fingerprint-code> --fingerprint-channel phone-call-to-owner\n  lockbox vault contacts import --overwrite alice ./alice-new.pub --fingerprint <fingerprint-code> --fingerprint-channel sms-to-owner",
                            "Context:\n  Contacts import saves someone else's public key only after the 96-bit Crockford public-key fingerprint code matches. Ask the key owner for the code over a receiver-initiated second channel before importing the key. Email and owner-initiated messages are rejected.",
                        ))
                        .arg(
                            Arg::new("overwrite")
                                .long("overwrite")
                                .hide(!verbose)
                                .action(ArgAction::SetTrue)
                                .help("Replace an existing contact."),
                        )
                        .arg(
                            Arg::new("fingerprint")
                                .long("fingerprint")
                                .value_name("FINGERPRINT-CODE")
                                .help("96-bit Crockford public-key fingerprint code from the key owner. Prompts when omitted."),
                        )
                        .arg(
                            Arg::new("fingerprint-channel")
                                .long("fingerprint-channel")
                                .value_name("CHANNEL")
                                .help("How the fingerprint was received: phone-call-to-owner, sms-to-owner, or in-person. Prompts when omitted."),
                        )
                        .arg(required("name", "Contact name."))
                        .arg(required("public-key", "Public key path.")),
                )
                .subcommand(
                    Command::new("receive")
                        .about("Receive a published profile and save it as a contact.")
                        .after_help(verbose_help(
                            verbose,
                            "Examples:\n  lockbox vault contacts receive <publish-code>\n  lockbox vault contacts receive <publish-code> alice",
                            concat!(
                                "Context:\n  Receive saves the published public key and signing key as a local contact. ",
                                "The key server must have verified the publisher email first. Enter the ",
                                "96-bit Crockford fingerprint code by asking the publisher over a communications channel that you ",
                                "already trust. You must initiate the communication. If the publisher sends you ",
                                "the fingerprint before you ask, do not accept it. Short PINs are only ",
                                "accidental-error checks and are too small to authenticate a public key against ",
                                "substitution. Email, newly supplied channels, and owner-initiated messages are rejected.",
                            ),
                        ))
                        .arg(key_server_arg())
                        .arg(publish_topology_arg())
                        .arg(
                            Arg::new("fingerprint")
                                .long("fingerprint")
                                .value_name("FINGERPRINT-CODE")
                                .help("96-bit Crockford contact fingerprint code from a trusted second channel. Prompts when omitted."),
                        )
                        .arg(
                            Arg::new("fingerprint-channel")
                                .long("fingerprint-channel")
                                .value_name("CHANNEL")
                                .help("How the fingerprint was received: phone-call-to-owner, sms-to-owner, or in-person. Prompts when omitted."),
                        )
                        .arg(
                            Arg::new("overwrite")
                                .long("overwrite")
                                .action(ArgAction::SetTrue)
                                .help("Replace an existing contact."),
                        )
                        .arg(required("publish-code", "Publish code."))
                        .arg(optional("contact-name", "Contact name to save.")),
                )
                .subcommand(
                    Command::new("remove")
                        .visible_aliases(["rm", "delete"])
                        .about("Remove a contact.")
                        .after_help(verbose_help(
                            verbose,
                            "Examples:\n  lockbox vault contacts remove alice",
                            "Context:\n  Contacts remove deletes the saved public key from your vault. It does not remove access already written into any lockbox; use access revoke for that.",
                        ))
                        .arg(
                            required("name", "Contact name.")
                                .add(ArgValueCompleter::new(completion::contact_candidates)),
                        ),
                ),
        )
        .subcommand(
            Command::new("lockboxes")
                .alias("lockbox")
                .about("Manage lockboxes remembered by the vault.")
                .subcommand(Command::new("doctor")
                    .about("Inspect lockbox metadata and check the health of an open lockbox.")
                    .arg(required("lockbox", "Lockbox path or alias. Defaults to the session lockbox.")
                        .required(false))
                    .arg(Arg::new("deep").long("deep").action(ArgAction::SetTrue)
                        .help("Verify physical allocation ownership and zeroed free space without modifying the lockbox."))
                    .after_help("Examples:\n  lockbox vault lockboxes doctor\n  lockbox vault lockboxes doctor secrets.lbox --deep"))
                .subcommand(Command::new("aliases")
                    .alias("alias")
                    .about("Manage stable lockbox aliases selected with NAME or a@NAME.")
                    .subcommand_required(true)
                    .subcommand(Command::new("set")
                        .about("Set or replace an alias and remember its target path.")
                        .arg(required("name", "NFC alias: start with a Unicode letter, number or underscore; then letters, numbers, attached marks or ._-. Maximum 128 UTF-8 bytes; no invisible characters.").add(ArgValueCompleter::new(completion::alias_name_candidates)))
                        .arg(required("lockbox", "Existing lockbox path or a@alias; defaults to the session lockbox.").required(false).add(ArgValueCompleter::new(completion::lockbox_path_candidates))))
                    .subcommand(Command::new("list").alias("ls").about("List aliases and stable target identities.").arg(output_format_arg()))
                    .subcommand(Command::new("remove").about("Remove an alias without deleting its lockbox.")
                        .arg(required("name", "Alias name.").add(ArgValueCompleter::new(completion::alias_name_candidates)))))
                .disable_help_subcommand(true)
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lockbox vault lockboxes list\n  lockbox vault lockboxes doctor secrets.lbox\n  lockbox vault lockboxes remember ./existing.lbox\n  lockbox vault lockboxes move ./old.lbox ./archive/new.lbox\n  lockbox vault lockboxes forget ./old-project.lbox\n\nRelated commands:\n  lbx [LOCKBOX] description get         Show the encrypted Lockbox description.\n  lbx [LOCKBOX] description set TEXT    Set or replace the description.\n  lbx [LOCKBOX] description clear       Remove the description.\n  Use desc as a shortcut for description.",
                    "Context:\n  The vault remembers lockboxes it has created, opened, or modified so bulk maintenance commands can find them later. Move coordinates the file, session cache, default path, lock sidecar, and vault record. Forget removes only the vault reference; it does not delete the lockbox file.",
                ))
                .subcommand_required(true)
                .arg_required_else_help(true)
                .subcommand(
                    Command::new("list")
                        .about("List remembered lockboxes in alias order.")
                        .visible_alias("ls")
                        .after_help(verbose_help(
                            verbose,
                            "Examples:\n  lockbox vault lockboxes list\n  lockbox vault lockboxes list --with-description\n  lockbox vault lockboxes list --format json",
                            "Context:\n  If a lockbox has several aliases, the first in case-sensitive alphabetical order determines its position. Lockboxes without an alias follow in path order. Owner uses the verified signer remembered by the Vault. Use --verbose for fingerprints or access list to verify the current file. --with-description attempts to open each lockbox and includes its encrypted description when available.",
                        ))
                        .arg(output_format_arg())
                        .arg(
                            Arg::new("with-description")
                                .long("with-description")
                                .action(ArgAction::SetTrue)
                                .help("Open each available lockbox and include its encrypted description."),
                        ),
                )
                .subcommand(
                    Command::new("remember")
                        .about("Remember an existing lockbox by its absolute path.")
                        .after_help(verbose_help(
                            verbose,
                            "Examples:\n  lockbox vault lockboxes remember ./secrets.lbox",
                            "Context:\n  Remember validates the lockbox header, stores its canonical absolute path, and replaces a stale remembered path for the same lockbox id. It does not open or modify the lockbox.",
                        ))
                        .arg(required("lockbox", "Existing lockbox path or a@alias to remember; defaults to the session lockbox.").required(false)),
                )
                .subcommand(
                    Command::new("move")
                        .allow_missing_positional(true)
                        .visible_aliases(["mv", "rename"])
                        .about("Move a lockbox and update its session and vault paths.")
                        .after_help(verbose_help(
                            verbose,
                            "Examples:\n  lockbox vault lockboxes move ./secrets.lbox ./archive/\n  lockbox vault lockboxes move ./secrets.lbox ./archive/renamed.lbox",
                            "Context:\n  Move closes the old cached path, moves the lockbox and manages its hidden lock sidecar, updates the remembered vault path, and updates the session default when it points at the source. Across filesystems, it copies and syncs the destination before removing the source, preserving file permissions.",
                        ))
                        .arg(required("source", "Current lockbox path or a@alias; defaults to the session lockbox.").required(false).value_hint(ValueHint::Other).add(ArgValueCompleter::new(completion::lockbox_path_candidates)))
                        .arg(required(
                            "destination",
                            "New lockbox path, a@alias, or an existing destination directory; existing files are never overwritten.",
                        ).value_hint(ValueHint::Other).add(ArgValueCompleter::new(completion::lockbox_destination_candidates))),
                )
                .subcommand(
                    Command::new("forget")
                        .about("Forget one remembered lockbox path.")
                        .after_help(verbose_help(
                            verbose,
                            "Examples:\n  lockbox vault lockboxes forget ./old-project.lbox",
                            "Context:\n  Forget removes a stale known-lockbox record from the vault. It does not delete the lockbox file.",
                        ))
                        .arg(required("lockbox", "Remembered path, unique filename, lockbox ID or a@alias; missing files are allowed. Defaults to the session lockbox.").required(false)),
                ),
        )
}

fn key_server_arg() -> Arg {
    Arg::new("server")
        .long("server")
        .value_name("URL")
        .help("Key server /v1/publish URL or host.")
}

fn publish_topology_arg() -> Arg {
    Arg::new("topology-url")
        .long("topology-url")
        .value_name("URL")
        .help("Key server /v1/topology URL.")
}

// Verbose help uses the generated command list with descriptions.
const PROFILE_OVERVIEW: &str = "\
{about-with-newline}
{usage-heading} {usage}

Commands by task
  Manage Profiles          list   create   rename   remove   email
  Unlock methods           protect   verify   passphrase
  FIDO2 enrolments         fido2
  Cryptographic keys       keys
  Recovery                 backup   restore
  Read a password          password

Examples
  lbx vault profiles list
  lbx vault profiles fido2 ls
  lbx vault profiles laptop create --protect fido2
  lbx vault profiles laptop fido2 verify primary
  lbx vault profiles laptop keys --help

For help with one command, run lbx vault profiles laptop create --help
For all commands and options, run lbx vault profiles --verbose --help
";

fn vault_profile_command(verbose: bool) -> Command {
    let profiles = Command::new("profiles")
        .help_template(PROFILE_OVERVIEW)
        .alias("profile")
        .about("Manage Profiles. Place the Profile name before the action.")
        .override_usage("lbx vault profiles [NAME] <COMMAND> [OPTIONS]")
        .subcommands(super::protected::commands())
        .disable_help_subcommand(true)
        .after_help(verbose_help(
            verbose,
            "Examples:\n  lbx vault profiles list\n  lbx vault profiles laptop create\n  lbx vault profiles laptop keys publish\n  lbx vault profiles laptop keys fingerprint\n  lbx vault profiles backup --to ./profiles.json",
            "Context:\n  A key-pair profile has a public key, private open key and owner signing keys. A password profile stores a generated secret; create one with --password and retrieve it with `lbx vault profiles <NAME> password`. Publish or export the public key so someone else can grant you access to a lockbox. Profiles backup and restore cover ordinary Profiles. For an independently protected Profile, back up the entire Vault and keep its unlock credentials separately.",
        ))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("list")
                .override_usage("lbx vault profiles list [OPTIONS]")
                .about("List local profiles.")
                .arg(Arg::new("system").long("system").action(ArgAction::SetTrue)
                    .help("List Profiles in the Linux system machine Vault at /etc/revault/vault."))
                .visible_alias("ls")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles list\n  lbx vault profiles list --format json",
                    "Context:\n  Profiles list shows key-pair and password profiles and their types, without revealing secrets. These are the profiles reVault can use when opening lockboxes granted to you.",
                ))
                .arg(output_format_arg()),
        )
        .subcommand(
            Command::new("create")
                .override_usage("lbx vault profiles [NAME] create [OPTIONS]")
                .about("Create an ordinary Profile or a generated password Profile. Choose how to unlock it.")
                .arg(Arg::new("type").long("type").value_parser(["key-pair","password"]).default_value("key-pair").help("Create a key pair or a generated 256-bit password."))
                .arg(Arg::new("protection").long("protect").value_parser(["vault","passphrase","fido2","pin"]).help("Use Vault protection alone (default), an additional passphrase, FIDO2 or a desktop Profile PIN."))
                .group(clap::ArgGroup::new("method").args(["protection","passphrase"]))
                .args(super::protected::factor_args())
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles create\n  lbx vault profiles laptop create\n  lbx vault profiles laptop keys export ./laptop.pub\n  lbx vault profiles production create --protect fido2\n  lbx vault profiles laptop create --protect fido2 --provider browser\n  lbx vault profiles deployment create --type password --protect passphrase\n  lbx vault profiles production fido2 add backup\n  lbx vault profiles production fido2 list",
                    "Context:\n  Profiles create generates a new profile in your vault. Use --type password with an explicit name to store a generated 256-bit password. With no name, reVault creates the `default` profile. For a named Profile, use `lbx vault profiles laptop keys publish` or `lbx vault profiles laptop keys export ./laptop.pub`.",
                ))
                .arg(
                    Arg::new("overwrite")
                        .long("overwrite")
                        .hide(!verbose)
                        .action(ArgAction::SetTrue)
                        .conflicts_with_all(["passphrase","protection","type"])
                        .help("Replace an existing profile."),
                )
                .arg(optional("name", "Profile name."))
                .arg(Arg::new("password").long("password").action(ArgAction::SetTrue).hide(true)
                    .conflicts_with_all(["overwrite", "passphrase","type"])
                    .help("Create a password profile with a generated secret stored in the Vault."))
        )
        .subcommand(Command::new("rename")
                .override_usage("lbx vault profiles <OLD> rename <NEW> [OPTIONS]")
            .about("Rename a local profile, preserving its credentials, history and access labels.")
            .arg(required("old", "Existing profile name.").add(ArgValueCompleter::new(completion::profile_candidates)))
            .arg(required("new", "New unused profile name.")))
        .subcommand(Command::new("password")
                .override_usage("lbx vault profiles <NAME> password [OPTIONS]")
            .about("Retrieve a password profile's secret.")
            .arg(required("name", "Password profile name."))
            .arg(Arg::new("output").long("output").value_name("FILE")
                .help("Write the exact password bytes to a private file instead of stdout."))
            .arg(Arg::new("overwrite").long("overwrite").requires("output")
                .action(ArgAction::SetTrue).help("Replace the output file.")))
        .subcommand(
            Command::new("history")
                .override_usage("lbx vault profiles [NAME] history [OPTIONS]")
                .about("Show Profile key generations.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles history\n  lbx vault profiles laptop history --format json",
                    "Context:\n  Profiles history shows the active and retired key generations for one vault profile. Retired generations are retained so older lockboxes can still be opened until their access entries are refreshed.",
                ))
                .arg(output_format_arg())
                .arg(
                    optional("name", "Profile name.")
                        .add(ArgValueCompleter::new(completion::profile_candidates)),
                ),
        )
        .subcommand(
            Command::new("email")
                .override_usage("lbx vault profiles [NAME] email <EMAIL> [OPTIONS]")
                .about("Set the email address associated with a profile.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles email alice@example.com\n  lbx vault profiles laptop email alice@example.com",
                    "Context:\n  Publish requires a profile email address. The key server sends a verification link to this address before receivers can receive the public key by email.",
                ))
                .arg(
                    Arg::new("args")
                        .value_names(["profile", "email"])
                        .num_args(1..=2)
                        .required(true)
                        .help("Set the email address for the named Profile or the default Profile."),
                ),
        )
        .subcommand(
            Command::new("fingerprint")
                .override_usage("lbx vault profiles [NAME] fingerprint [OPTIONS]")
                .about("Show the publish fingerprint for one profile.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles fingerprint\n  lbx vault profiles laptop fingerprint",
                    "Context:\n  Fingerprint prints the same 96-bit Crockford contact fingerprint code shown by publish. The receiver must ask you for this code through a trusted second channel before saving the contact.",
                ))
                .arg(
                    optional("name", "Profile name. Defaults to default.")
                        .add(ArgValueCompleter::new(completion::profile_candidates)),
                ),
        )
        .subcommand(
            Command::new("publish")
                .override_usage("lbx vault profiles [NAME] publish [OPTIONS]")
                .about("Publish one profile public key by verified email.")
                .arg(Arg::new("format")
                    .long("format")
                    .value_parser(["text", "json", "key-value"])
                    .default_value("text")
                    .help("Output format: readable text, JSON, or legacy key=value lines."))
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles publish\n  lbx vault profiles laptop publish",
                    "Context:\n  Publish sends one profile public key to the key server and prints a 96-bit Crockford fingerprint code. The receiver must ask you for that code through a trusted second channel before saving the contact.",
                ))
                .arg(key_server_arg())
                .arg(publish_topology_arg())
                .arg(
                    Arg::new("ttl")
                        .long("ttl")
                        .value_name("SECONDS")
                        .help("Publish lifetime in seconds."),
                )
                .arg(
                    Arg::new("max-receives")
                        .long("max-receives")
                        .value_name("N")
                        .help("Maximum successful receives."),
                )
                .arg(
                    optional("name", "Profile name. Defaults to default.")
                        .add(ArgValueCompleter::new(completion::profile_candidates)),
                ),
        )
        .subcommand(
            Command::new("backup")
                .override_usage("lbx vault profiles backup --to <PATH> [PROFILE] [OPTIONS]")
                .about("Back up all ordinary Profiles or one named Profile, including private keys and passwords. Keep this unencrypted file private.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles backup --to ./profiles.json\n  lbx vault profiles backup --to ./laptop.json laptop",
                    "Context:\n  The backup contains key generations, signing keys and password Profiles in plaintext. Keep it offline. Machine Vaults and independently protected Profiles require a whole-Vault backup. Use export to share only a public key.",
                ))
                .arg(
                    Arg::new("overwrite")
                        .long("overwrite")
                        .action(ArgAction::SetTrue)
                        .help("Replace an existing backup file."),
                )
                .arg(
                    Arg::new("name")
                        .value_name("PROFILE")
                        .help("Back up only this profile. Omit to include all profiles.")
                        .add(ArgValueCompleter::new(completion::profile_candidates)),
                )
                .arg(required("output", "Destination file for the unencrypted profile backup.").long("to").value_name("PATH").value_hint(ValueHint::FilePath)),
        )
        .subcommand(
            Command::new("restore")
                .override_usage("lbx vault profiles restore <INPUT> [--map OLD=NEW]... [OPTIONS]")
                .about("Restore profiles from a backup or legacy recovery file. Rename existing profiles first or use --map OLD=NEW.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles restore ./default.profile-backup\n  lbx vault profiles restore ./profiles.json --map laptop=old-laptop",
                    "Context:\n  Repeat --map for multiple names. Existing Profiles are preserved. Legacy single-profile recovery files also accept --name and --overwrite; reVault backs up the existing Vault before replacement.",
                ))
                .arg(
                    Arg::new("overwrite")
                        .long("overwrite")
                        .action(ArgAction::SetTrue)
                        .help("Replace an existing profile from a legacy recovery file only, after backing up the vault."),
                )
                .arg(
                    Arg::new("name")
                        .long("name")
                        .value_name("PROFILE")
                        .help("Restore to this profile name instead of the name in the backup."),
                )
                .arg(Arg::new("map").long("map").value_name("OLD=NEW").action(ArgAction::Append)
                    .conflicts_with_all(["name", "overwrite"])
                    .help("Restore a profile under an unused name. Repeat for each mapping."))
                .arg(required("input", "Profile backup input path.").value_hint(ValueHint::FilePath)),
        )
        .subcommand(
            Command::new("export")
                .override_usage("lbx vault profiles [NAME] export <OUTPUT> [OPTIONS]")
                .about("Export only the Profile’s public key and print its fingerprint and file SHA-256.")
                .arg(Arg::new("system").long("system").action(ArgAction::SetTrue)
                    .help("Read the Linux system machine Vault in /etc/revault/vault (override with LOCKBOX_VAULT_DIR)"))
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles export ./default.pub\n  lbx vault profiles laptop export ./laptop.pub",
                    "Context:\n  Profiles export writes the public key for sharing with someone who needs to grant you access to a lockbox. The exported file contains no private recovery material.",
                ))
                .arg(format_arg(verbose))
                .arg(
                    Arg::new("name")
                        .long("name")
                        .value_name("PROFILE")
                        .help("Profile name. Defaults to default.")
                        .add(ArgValueCompleter::new(completion::profile_candidates)),
                )
                .arg(required("output", "Public key output path.").value_hint(ValueHint::FilePath)),
        )
        .subcommand(
            Command::new("remove")
                .override_usage("lbx vault profiles [NAME] remove [OPTIONS]")
                .visible_aliases(["rm", "delete"])
                .about("Remove a profile.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles laptop remove\n  lbx vault profiles laptop remove --force",
                    "Context:\n  Profiles remove deletes a profile from your vault. Lockboxes that only grant access to that profile may become inaccessible from this vault.",
                ))
                .arg(
                    Arg::new("force")
                        .long("force")
                        .action(ArgAction::SetTrue)
                        .help("Skip confirmation. Protected Profiles still require their unlock credential."),
                )
                .arg(
                    optional("name", "Profile name.")
                        .add(ArgValueCompleter::new(completion::profile_candidates)),
                ),
        )
        .subcommand(
            Command::new("rotate")
                .override_usage("lbx vault profiles [NAME] rotate [OPTIONS]")
                .about("Rotate a Vault-protected key pair to a new generation.")
                .after_help(verbose_help(
                    verbose,
                    "Examples:\n  lbx vault profiles rotate\n  lbx vault profiles laptop rotate",
                    "Context:\n  Profiles rotate creates a new active private key generation and retires the previous active generation. Refresh remembered lockboxes afterward so they grant access to the new key.",
                ))
                .arg(
                    optional("name", "Profile name.")
                        .add(ArgValueCompleter::new(completion::profile_candidates)),
                ),
        );

    // Reuse the original option definitions. The enclosing keys command
    // supplies the Profile name, so nested commands cannot override it.
    let nested = super::protected::PROFILE_KEY_ACTIONS
        .iter()
        .map(|&action| {
            let cmd = profiles
                .find_subcommand(action)
                .expect("Profile key command");
            let operand = if action == "export" { " <OUTPUT>" } else { "" };
            let example = match action {
                "history" => " --format json",
                "export" => " ./laptop.pub",
                _ => "",
            };
            Command::new(action)
                .about(cmd.get_about().cloned().unwrap_or_default())
                .override_usage(format!(
                    "lbx vault profiles <NAME> keys {action}{operand} [OPTIONS]"
                ))
                .args(
                    cmd.get_arguments()
                        .filter(|a| a.get_id() != "name")
                        .cloned(),
                )
                .after_help(format!(
                    "Examples:\n  lbx vault profiles laptop keys {action}{example}"
                ))
        })
        .collect::<Vec<_>>();
    profiles
        .mut_subcommands(|cmd| {
            if super::protected::PROFILE_KEY_ACTIONS.contains(&cmd.get_name()) {
                cmd.hide(true)
            } else {
                cmd
            }
        })
        .mut_subcommand("keys", |cmd| cmd.subcommands(nested))
}

fn format_arg(verbose: bool) -> Arg {
    Arg::new("format")
        .long("format")
        .hide(!verbose)
        .value_name("lockbox-pem|jwk|jwks|raw-hex")
        .help("Select the key file format.")
}

fn output_format_arg() -> Arg {
    Arg::new("format")
        .long("format")
        .value_name("table|tsv|json")
        .default_value("table")
        .help("Output format.")
}

fn required(name: &'static str, help: &'static str) -> Arg {
    dynamic_completion_arg(Arg::new(name), name)
        .value_name(name)
        .required(true)
        .help(help)
}

fn optional(name: &'static str, help: &'static str) -> Arg {
    dynamic_completion_arg(Arg::new(name), name)
        .value_name(name)
        .required(false)
        .help(help)
}

fn dynamic_completion_arg(arg: Arg, name: &str) -> Arg {
    match name {
        "form" => arg.add(ArgValueCompleter::new(completion::form_candidates)),
        "lockbox" => arg.add(ArgValueCompleter::new(completion::lockbox_path_candidates)),
        "private-key" | "public-key" | "output" | "input" | "backup" | "artifact" | "source"
        | "destination" => arg.value_hint(ValueHint::AnyPath),
        _ => arg,
    }
}

fn setup_command() -> Command {
    Command::new("setup")
        .about("Set up the local Vault, shell completion and AI agent skills.")
        .after_help("Run without options for interactive setup. Select components explicitly for scripts. Existing Vaults and customised skills are preserved.")
        .arg(Arg::new("vault").long("vault").action(ArgAction::SetTrue).help("Create the local Vault if missing."))
        .arg(Arg::new("completion").long("completion").action(ArgAction::SetTrue).help("Install completion for lockbox, lbx, lbxv and lbxx."))
        .arg(completion_shell_arg().requires("completion"))
        .arg(Arg::new("path").long("path").requires("completion").value_hint(ValueHint::AnyPath).help("Use one combined completion file."))
        .arg(Arg::new("generate").long("generate").requires("completion").conflicts_with_all(["vault","skills","path","status","remove"]).action(ArgAction::SetTrue).help("Print completion or write it to --output."))
        .arg(Arg::new("output").long("output").short('o').requires("generate").value_name("FILE").value_hint(ValueHint::AnyPath).help("Write generated completion to this file."))
        .arg(Arg::new("skills").long("skills").action(ArgAction::SetTrue).help("Install the bundled reVault skill for detected agents."))
        .arg(Arg::new("agent").long("agent").requires("skills").value_parser(["codex","claude-code"]).help("Select one agent."))
        .arg(Arg::new("remove").long("remove").conflicts_with_all(["vault","status"]).action(ArgAction::SetTrue).help("Remove the selected completion or skills."))
        .arg(Arg::new("status").long("status").action(ArgAction::SetTrue).help("Inspect setup without making changes."))
}

fn migration_command(verbose: bool) -> Command {
    Command::new("migrate")
        .about("Migrate vaults and lockboxes between native format versions.")
        .disable_help_subcommand(true)
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommands([
            migration_vault_command(verbose),
            migration_lockbox_command(verbose),
            Command::new("all")
                .about("Migrate the local Vault, then all known Lockboxes, retaining backups.")
                .long_about("Migrate the local Vault first, then each known Lockbox in place. Requires --replace and retains versioned backups. Current formats are left unchanged. Reports missing paths and other failures, continues with remaining Lockboxes, and exits unsuccessfully if any failed.")
                .arg(Arg::new("replace").long("replace").action(ArgAction::SetTrue).required(true).help("Replace migrated files and retain versioned backups.")),
        ])
}

fn migration_vault_command(verbose: bool) -> Command {
    Command::new("vault")
        .about("Migrate the configured vault to the latest format.")
        .args_conflicts_with_subcommands(true)
        .arg(migration_output_arg())
        .arg(migration_replace_arg())
        .arg(migration_exporter_arg())
        .subcommands([
            Command::new("export")
                .about("Export the configured vault to a migration artifact.")
                .hide(!verbose)
                .arg(migration_output_arg().required(true))
                .arg(hidden_secret_stdin_arg("vault-password-stdin"))
                .arg(hidden_secret_stdin_arg("migration-password-stdin")),
            Command::new("upgrade")
                .about("Upgrade a vault migration artifact to the latest schema.")
                .hide(!verbose)
                .arg(required("artifact", "Input migration artifact."))
                .arg(migration_output_arg().required(true)),
            Command::new("import")
                .about("Import a vault migration artifact into a new vault.")
                .hide(!verbose)
                .arg(required("artifact", "Input migration artifact."))
                .arg(migration_output_arg().required(true)),
            Command::new("verify")
                .about("Verify a vault migration artifact.")
                .hide(!verbose)
                .arg(required("artifact", "Migration artifact to verify.")),
        ])
}

fn migration_lockbox_command(verbose: bool) -> Command {
    Command::new("lockbox")
        .about("Migrate a lockbox to the latest format. Current formats are skipped on --replace without verifying contents.")
        .arg(Arg::new("migration-profile").long("profile").value_name("NAME")
            .help("Select the local Profile for a built-in migration when recipient labels are missing or ambiguous."))
        .args_conflicts_with_subcommands(true)
        .arg(optional(
            "lockbox",
            "Lockbox path or a@alias to migrate; may precede doctor instead. Defaults to the session lockbox.",
        ))
        .arg(migration_lockbox_output_arg())
        .arg(migration_replace_arg())
        .arg(migration_exporter_arg())
        .subcommands([
            Command::new("export")
                .about("Export a lockbox to a migration artifact.")
                .hide(!verbose)
                .arg(optional(
                    "lockbox",
                    "Lockbox path or a@alias to export; may precede doctor instead. Defaults to the session lockbox.",
                ))
                .arg(migration_output_arg().required(true))
                .arg(hidden_secret_stdin_arg("migration-password-stdin")),
            Command::new("upgrade")
                .about("Upgrade a lockbox migration artifact to the latest schema.")
                .hide(!verbose)
                .arg(required("artifact", "Input migration artifact."))
                .arg(migration_output_arg().required(true)),
            Command::new("import")
                .about("Import a lockbox migration artifact.")
                .hide(!verbose)
                .arg(required("artifact", "Input migration artifact."))
                .arg(migration_lockbox_output_arg().required(true)),
            Command::new("verify")
                .about("Verify a lockbox migration artifact.")
                .hide(!verbose)
                .arg(required("artifact", "Migration artifact to verify.")),
        ])
}

fn migration_lockbox_output_arg() -> Arg {
    migration_output_arg()
        .value_hint(ValueHint::Other)
        .add(ArgValueCompleter::new(
            completion::lockbox_destination_candidates,
        ))
        .help("Output Lockbox path or a@alias; existing destination safeguards still apply.")
}

fn migration_output_arg() -> Arg {
    Arg::new("output")
        .long("output")
        .short('o')
        .value_name("PATH")
        .value_hint(ValueHint::AnyPath)
        .help("Write the migrated artifact to this path.")
}

fn migration_replace_arg() -> Arg {
    Arg::new("replace")
        .long("replace")
        .action(ArgAction::SetTrue)
        .conflicts_with("output")
        .help("Replace the source after retaining a versioned backup.")
}

fn migration_exporter_arg() -> Arg {
    Arg::new("exporter")
        .long("exporter")
        .value_name("PATH")
        .value_hint(ValueHint::FilePath)
        .hide(true)
        .help("Use this historical reVault exporter executable.")
}

fn hidden_secret_stdin_arg(name: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .hide(true)
        .action(ArgAction::SetTrue)
}

fn completion_shell_arg() -> Arg {
    Arg::new("shell")
        .long("shell")
        .value_name("bash|zsh|fish|powershell|elvish")
        .help("Shell override; otherwise detect SHELL or PowerShell.")
}

fn verbose_help(verbose: bool, normal: &'static str, context: &'static str) -> String {
    if verbose {
        format!("{context}\n\n{normal}")
    } else {
        normal.to_string()
    }
}

fn apply_verbose_help_template(mut command: Command) -> Command {
    if let Some(after_help) = command.get_after_help().map(|help| help.to_string()) {
        if let Some((context, examples)) = after_help.split_once("\n\nExamples:") {
            if context.starts_with("Context:") {
                command = command
                    .before_help(context.to_string())
                    .after_help(format!("Examples:{examples}"));
            }
        }
    }
    command
        .help_template(VERBOSE_HELP_TEMPLATE)
        .mut_subcommands(apply_verbose_help_template)
}

#[cfg(test)]
mod migration_inventory_tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn migration_command_and_option_inventory_is_explicit() {
        let command = command(true);
        let migration = command_at(&command, "doctor/migrate");
        let mut actual = BTreeMap::new();
        collect(migration, "doctor/migrate", &mut actual);
        let expected = BTreeMap::from([
            ("doctor/migrate/all".to_string(), strings(&["replace"])),
            (
                "doctor/migrate/lockbox".to_string(),
                strings(&[
                    "exporter",
                    "lockbox",
                    "migration-profile",
                    "output",
                    "replace",
                ]),
            ),
            (
                "doctor/migrate/lockbox/export".to_string(),
                strings(&["lockbox", "migration-password-stdin", "output"]),
            ),
            (
                "doctor/migrate/lockbox/import".to_string(),
                strings(&["artifact", "output"]),
            ),
            (
                "doctor/migrate/lockbox/upgrade".to_string(),
                strings(&["artifact", "output"]),
            ),
            (
                "doctor/migrate/lockbox/verify".to_string(),
                strings(&["artifact"]),
            ),
            (
                "doctor/migrate/vault".to_string(),
                strings(&["exporter", "output", "replace"]),
            ),
            (
                "doctor/migrate/vault/export".to_string(),
                strings(&["migration-password-stdin", "output", "vault-password-stdin"]),
            ),
            (
                "doctor/migrate/vault/import".to_string(),
                strings(&["artifact", "output"]),
            ),
            (
                "doctor/migrate/vault/upgrade".to_string(),
                strings(&["artifact", "output"]),
            ),
            (
                "doctor/migrate/vault/verify".to_string(),
                strings(&["artifact"]),
            ),
        ]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn every_list_command_accepts_ls_and_keeps_list_canonical() {
        fn collect(command: &Command, path: &mut Vec<String>, lists: &mut Vec<Vec<String>>) {
            for child in command.get_subcommands() {
                path.push(child.get_name().to_string());
                if child.get_name() == "list" {
                    assert!(
                        child.get_all_aliases().any(|alias| alias == "ls"),
                        "{}",
                        path.join("/")
                    );
                    lists.push(path.clone());
                }
                collect(child, path, lists);
                path.pop();
            }
        }
        let mut paths = Vec::new();
        collect(&command(false), &mut Vec::new(), &mut paths);
        assert!(paths
            .iter()
            .any(|path| path.join("/") == "vault/lockboxes/aliases/list"));
        for path in paths {
            let mut args = vec!["lockbox".to_string()];
            args.extend(path[..path.len() - 1].iter().cloned());
            // The legacy spelling requires a Profile name.
            if path == ["vault", "profiles", "keys", "list"] {
                args.push("production".to_string());
            }
            args.push("ls".to_string());
            let matches = command(false).try_get_matches_from(&args).unwrap();
            let mut matches = &matches;
            for canonical in &path {
                let (name, child) = matches.subcommand().unwrap();
                assert_eq!(name, canonical, "{args:?}");
                matches = child;
            }
        }
    }

    #[test]
    fn conventional_command_aliases_are_consistent() {
        let command = command(false);
        let expected = [
            ("list", &["ls"][..]),
            ("remove", &["delete", "rm"][..]),
            ("move", &["mv", "rename"][..]),
            ("mirrors/list", &["ls"][..]),
            ("mirrors/remove", &["delete", "rm"][..]),
            ("mirrors/move", &["mv", "rename"][..]),
            ("mirrors/destroy", &["delete-project"][..]),
            ("mirrors/rules/list", &["ls"][..]),
            ("mirrors/rules/remove", &["delete", "rm"][..]),
            ("variables/list", &["ls"][..]),
            ("variables/remove", &["delete", "rm"][..]),
            ("variables/move", &["mv", "rename"][..]),
            ("forms/list", &["ls"][..]),
            ("forms/remove", &["delete", "rm"][..]),
            ("forms/move", &["mv", "rename"][..]),
            ("access/list", &["ls"][..]),
            ("vault/forms/list", &["ls"][..]),
            ("vault/profiles/list", &["ls"][..]),
            ("vault/profiles/remove", &["delete", "rm"][..]),
            ("vault/contacts/list", &["ls"][..]),
            ("vault/contacts/remove", &["delete", "rm"][..]),
            ("vault/lockboxes/list", &["ls"][..]),
            ("vault/lockboxes/move", &["mv", "rename"][..]),
        ];
        for (path, aliases) in expected {
            let command = command_at(&command, path);
            let mut actual = command.get_visible_aliases().collect::<Vec<_>>();
            actual.sort_unstable();
            assert_eq!(actual, aliases, "aliases for {path}");
        }
    }

    #[test]
    fn required_positionals_are_enforced_by_clap() {
        let cases = [
            vec!["lockbox", "cat"],
            vec!["lockbox", "remove"],
            vec!["lockbox", "move"],
            vec!["lockbox", "variable", "set"],
            vec!["lockbox", "variable", "get"],
            vec!["lockbox", "variable", "remove"],
            vec!["lockbox", "form", "capture"],
            vec!["lockbox", "form", "add", "--type", "login"],
            vec!["lockbox", "form", "edit"],
            vec!["lockbox", "form", "set"],
            vec!["lockbox", "form", "get"],
            vec!["lockbox", "form", "show"],
            vec!["lockbox", "form", "remove"],
            vec!["lockbox", "access", "grant"],
            vec!["lockbox", "access", "revoke"],
        ];
        for args in cases {
            let error = command(false)
                .try_get_matches_from(&args)
                .expect_err(&format!("{args:?} should require a positional argument"));
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::MissingRequiredArgument,
                "wrong error for {args:?}: {error}"
            );
        }
    }

    #[test]
    fn batch_commands_accept_multiple_values_and_singletons_reject_them() {
        for (args, path, expected) in [
            (
                vec!["lockbox", "secrets.lbox", "cat", "one", "two"],
                "cat",
                vec!["one", "two"],
            ),
            (
                vec![
                    "lockbox",
                    "secrets.lbox",
                    "variable",
                    "remove",
                    "one",
                    "two",
                ],
                "variables/remove",
                vec!["one", "two"],
            ),
            (
                vec!["lockbox", "secrets.lbox", "form", "remove", "/one", "/two"],
                "forms/remove",
                vec!["/one", "/two"],
            ),
        ] {
            let matches = command(false).try_get_matches_from(args).unwrap();
            let values = matches_at(&matches, path)
                .get_many::<String>("args")
                .unwrap()
                .map(String::as_str)
                .collect::<Vec<_>>();
            assert_eq!(values, expected, "batch values for {path}");
        }

        for args in [
            vec!["lockbox", "variable", "get", "one", "two"],
            vec!["lockbox", "form", "add", "--type", "login", "/one", "/two"],
            vec!["lockbox", "form", "show", "/one", "/two"],
        ] {
            assert!(
                command(false).try_get_matches_from(&args).is_err(),
                "{args:?} should reject surplus operands"
            );
        }
    }

    #[test]
    fn create_usage_allows_the_session_default() {
        let command = command(false);
        let mut create = command_at(&command, "create").clone();
        let help = create.render_help().to_string();
        assert!(help.contains("Usage: lockbox [LOCKBOX] create [OPTIONS]"));
    }

    #[test]
    fn secret_options_consistently_support_short_s() {
        let command = command(false);
        for path in ["variables/set", "variables/get", "forms/set", "forms/get"] {
            let secret = command_at(&command, path)
                .get_arguments()
                .find(|argument| argument.get_id() == "secret")
                .unwrap_or_else(|| panic!("missing --secret on {path}"));
            assert_eq!(
                secret.get_short(),
                Some('s'),
                "short secret option for {path}"
            );
        }
    }

    #[test]
    fn direct_migration_options_conflict_with_nested_commands() {
        for args in [
            vec![
                "lockbox",
                "--verbose",
                "doctor",
                "migrate",
                "vault",
                "--replace",
                "verify",
                "artifact",
            ],
            vec![
                "lockbox",
                "--verbose",
                "doctor",
                "migrate",
                "lockbox",
                "source.lbox",
                "verify",
                "artifact",
            ],
        ] {
            let error = command(true).try_get_matches_from(&args).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
        }
    }

    fn command_at<'a>(root: &'a Command, path: &str) -> &'a Command {
        path.split('/').fold(root, |command, name| {
            command
                .get_subcommands()
                .find(|child| child.get_name() == name)
                .unwrap_or_else(|| panic!("missing command {path}"))
        })
    }

    fn matches_at<'a>(root: &'a clap::ArgMatches, path: &str) -> &'a clap::ArgMatches {
        path.split('/').fold(root, |matches, name| {
            matches
                .subcommand_matches(name)
                .unwrap_or_else(|| panic!("missing command matches for {path}"))
        })
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    fn collect(command: &Command, path: &str, output: &mut BTreeMap<String, Vec<String>>) {
        if path != "doctor/migrate" {
            let mut arguments = command
                .get_arguments()
                .map(|argument| argument.get_id().as_str().to_string())
                .filter(|id| id != "help")
                .collect::<Vec<_>>();
            arguments.sort_unstable();
            output.insert(path.to_string(), arguments);
        }
        for child in command.get_subcommands() {
            collect(child, &format!("{path}/{}", child.get_name()), output);
        }
    }

    #[test]
    #[ignore = "developer inventory aid; coverage is enforced by the E2E contract suite"]
    fn print_complete_command_inventory() {
        fn print_leaves(command: &Command, path: &str) {
            if command.get_subcommands().next().is_none() {
                let mut arguments = command
                    .get_arguments()
                    .filter(|argument| {
                        argument.get_id() != "help"
                            && (argument.get_long().is_some() || argument.get_short().is_some())
                    })
                    .map(|argument| argument.get_id().as_str().to_string())
                    .collect::<Vec<_>>();
                arguments.sort_unstable();
                println!("{path}\t{}", arguments.join(","));
            }
            for child in command.get_subcommands() {
                let child_path = if path.is_empty() {
                    child.get_name().to_string()
                } else {
                    format!("{path}/{}", child.get_name())
                };
                print_leaves(child, &child_path);
            }
        }

        print_leaves(&command(true), "");
    }
}
