use crate::command::{self, TaskResult};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::thread;

const COVERAGE_ENV: &str = "LOCKBOX_E2E_COVERAGE_FILE";
const EXPORTERS_ENV: &str = "REVAULT_TEST_INSTALLED_EXPORTERS";

#[path = "../../revault_cli/src/commands/migration_exporters.rs"]
#[allow(dead_code)]
mod migration_exporters;

#[derive(Default)]
struct Coverage {
    successful_options: BTreeMap<String, BTreeSet<String>>,
    rejected_commands: BTreeSet<String>,
}

pub fn cli() -> TaskResult {
    let workspace = command::workspace_root()?;
    let exporters = prepare_exporters()?;
    let coverage_path = workspace.join("target/cli-e2e-coverage.tsv");
    let coverage_dir = workspace.join("target/cli-e2e-coverage");
    fs::create_dir_all(&coverage_dir)
        .map_err(|error| format!("cannot create {}: {error}", coverage_dir.display()))?;

    // Bound per-shard load while running independent shards concurrently.
    let shards = cli_shards();
    let mut workers = Vec::new();
    for (name, args) in shards {
        let coverage = coverage_dir.join(format!("{name}.tsv"));
        fs::write(&coverage, [])
            .map_err(|error| format!("cannot reset {}: {error}", coverage.display()))?;
        let exporters = exporters.clone();
        workers.push(thread::spawn(move || {
            run_cli_shard(name, args, coverage, exporters)
        }));
    }
    let mut errors = Vec::new();
    for worker in workers {
        match worker
            .join()
            .map_err(|_| "CLI E2E shard panicked".to_owned())?
        {
            Ok(()) => {}
            Err(error) => errors.push(error),
        }
    }
    if !errors.is_empty() {
        return Err(format!(
            "CLI E2E shard failures:\n  {}",
            errors.join("\n  ")
        ));
    }
    merge_coverage(&coverage_dir, &coverage_path)?;

    let mut session_agent = command::command("cargo");
    session_agent.args([
        "test",
        "-p",
        "revault_cli",
        "--test",
        "agent_flow",
        "open_and_open_key_complete_real_session_flows",
        "--",
        "--ignored",
        "--exact",
    ]);
    session_agent.env(COVERAGE_ENV, &coverage_path);
    command::run(&mut session_agent)?;

    let mut network = command::command("cargo");
    network.args([
        "test",
        "-p",
        "revault_cli",
        "--test",
        "publish_integration",
        "--",
        "--ignored",
    ]);
    network.env(COVERAGE_ENV, &coverage_path);
    command::run(&mut network)?;

    let inventory = command::output_lossy(command::command("cargo").args([
        "test",
        "-p",
        "revault_cli",
        "print_complete_command_inventory",
        "--",
        "--ignored",
        "--nocapture",
    ]))?;
    let expected = parse_inventory(&inventory);
    let actual = parse_coverage(
        &fs::read_to_string(&coverage_path)
            .map_err(|error| format!("cannot read {}: {error}", coverage_path.display()))?,
    );
    enforce(expected, actual)
}

fn cli_shards() -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        (
            "item-descriptions",
            vec!["test", "-p", "revault_cli", "--test", "item_descriptions"],
        ),
        (
            "flow-vault",
            vec!["test", "-p", "revault_cli", "--test", "cli_flow", "vault_"],
        ),
        (
            "flow-open",
            vec![
                "test",
                "-p",
                "revault_cli",
                "--test",
                "cli_flow",
                "open",
                "--",
                "--skip",
                "vault_",
            ],
        ),
        (
            "flow-session",
            vec![
                "test",
                "-p",
                "revault_cli",
                "--test",
                "cli_flow",
                "session",
                "--",
                "--skip",
                "vault_",
                "--skip",
                "open",
            ],
        ),
        (
            "flow-form",
            vec![
                "test",
                "-p",
                "revault_cli",
                "--test",
                "cli_flow",
                "form",
                "--",
                "--skip",
                "vault_",
                "--skip",
                "open",
                "--skip",
                "session",
            ],
        ),
        (
            "flow-create",
            vec![
                "test",
                "-p",
                "revault_cli",
                "--test",
                "cli_flow",
                "create",
                "--",
                "--skip",
                "vault_",
                "--skip",
                "open",
                "--skip",
                "session",
                "--skip",
                "form",
            ],
        ),
        (
            "flow-remove",
            vec![
                "test",
                "-p",
                "revault_cli",
                "--test",
                "cli_flow",
                "remove",
                "--",
                "--skip",
                "vault_",
                "--skip",
                "open",
                "--skip",
                "session",
                "--skip",
                "form",
                "--skip",
                "create",
            ],
        ),
        (
            "flow-remaining",
            vec![
                "test",
                "-p",
                "revault_cli",
                "--test",
                "cli_flow",
                "--",
                "--skip",
                "vault_",
                "--skip",
                "open",
                "--skip",
                "session",
                "--skip",
                "form",
                "--skip",
                "create",
                "--skip",
                "remove",
            ],
        ),
        (
            "creation-options",
            vec!["test", "-p", "revault_cli", "--test", "creation_options"],
        ),
        (
            "aliases",
            vec!["test", "-p", "revault_cli", "--test", "aliases"],
        ),
        (
            "support",
            vec![
                "test",
                "-p",
                "revault_cli",
                "--bin",
                "lockbox",
                "--test",
                "agent_flow",
                "--test",
                "terminal_vaults",
                "--test",
                "completion",
                "--test",
                "contact_receive_alias",
                "--test",
                "contact_restoration",
                "--test",
                "exchange_cli",
                "--test",
                "help_open_key",
                "--test",
                "headless_init",
                "--test",
                "extraction_limits",
                "--test",
                "publish_integration",
                "--test",
                "security_release",
            ],
        ),
        (
            "migration-mirror-password",
            vec![
                "test",
                "-p",
                "revault_cli",
                "--test",
                "migration_cli",
                "--test",
                "mirror_cli",
                "--test",
                "password_profiles",
                "--test",
                "variable_editor_cli",
            ],
        ),
    ]
}

// A test's nested Cargo build can wait for a cache lock held by another
// shard whose build is waiting for the running test. Build exporters before
// starting any shards, and pass Cargo's actual artifact directory to fixtures.
fn prepare_exporters() -> TaskResult<PathBuf> {
    if let Some(root) = std::env::var_os(EXPORTERS_ENV) {
        // Registry qualification supplies independently installed exporters.
        return Ok(PathBuf::from(root));
    }
    let mut build = command::command("cargo");
    build.args(["build", "--locked", "--bins", "--message-format=json"]);
    let packages: BTreeSet<_> = migration_exporters::EXPORTERS
        .iter()
        .map(|release| release.package)
        .collect();
    for package in packages {
        build.args(["-p", package]);
    }
    let output = command::output_lossy(&mut build)?;
    let artifacts: BTreeMap<_, _> = output
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|value| value["reason"] == "compiler-artifact")
        .filter_map(|value| {
            Some((
                value["target"]["name"].as_str()?.to_owned(),
                PathBuf::from(value["executable"].as_str()?),
            ))
        })
        .collect();
    let mut directory = None;
    for release in migration_exporters::EXPORTERS {
        let path = artifacts
            .get(release.binary)
            .ok_or_else(|| format!("Cargo did not build exporter {}", release.binary))?;
        command::require_file(path)?;
        let parent = path
            .parent()
            .ok_or_else(|| format!("exporter has no parent: {}", path.display()))?;
        if directory
            .as_deref()
            .is_some_and(|previous| previous != parent)
        {
            return Err("Cargo built exporters in different directories".to_owned());
        }
        directory = Some(parent.to_path_buf());
    }
    directory.ok_or_else(|| "no migration exporters configured".to_owned())
}

fn run_cli_shard(
    name: &str,
    args: Vec<&'static str>,
    coverage: PathBuf,
    exporters: PathBuf,
) -> TaskResult {
    let mut tests = command::command("cargo");
    tests.args(shard_arguments(args));
    tests.env(COVERAGE_ENV, coverage);
    tests.env(EXPORTERS_ENV, exporters);
    eprintln!("running CLI E2E shard {name}");
    command::run(&mut tests)
}

fn shard_arguments(mut args: Vec<&'static str>) -> Vec<&'static str> {
    if !args.contains(&"--") {
        args.push("--");
    }
    args.push("--test-threads=1");
    args.push("--nocapture");
    args
}

fn merge_coverage(dir: &std::path::Path, output: &std::path::Path) -> TaskResult {
    let mut merged = String::new();
    // Only consume this run's shards, never files left by an older shard layout.
    for (name, _) in cli_shards() {
        let path = dir.join(format!("{name}.tsv"));
        merged.push_str(
            &fs::read_to_string(&path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?,
        );
    }
    fs::write(output, merged).map_err(|error| format!("cannot write {}: {error}", output.display()))
}

fn parse_inventory(output: &str) -> BTreeMap<String, BTreeSet<String>> {
    output
        .lines()
        .filter_map(|line| {
            let (path, options) = line.split_once('\t')?;
            if path.is_empty()
                || !path.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-/".contains(&byte)
                })
            {
                return None;
            }
            Some((path.to_string(), split_options(options)))
        })
        .collect()
}

fn parse_coverage(output: &str) -> Coverage {
    let mut coverage = Coverage::default();
    for line in output.lines() {
        let mut fields = line.splitn(3, '\t');
        let (Some(outcome), Some(path), Some(options)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if outcome == "ok" {
            coverage
                .successful_options
                .entry(path.to_string())
                .or_default()
                .extend(split_options(options));
        } else if outcome == "error" {
            coverage.rejected_commands.insert(path.to_string());
        }
    }
    coverage
}

fn split_options(options: &str) -> BTreeSet<String> {
    options
        .split(',')
        .filter(|option| !option.is_empty())
        .map(str::to_string)
        .collect()
}

fn enforce(expected: BTreeMap<String, BTreeSet<String>>, actual: Coverage) -> TaskResult {
    let mut missing = Vec::new();
    for (path, options) in expected {
        let Some(covered) = actual.successful_options.get(&path) else {
            missing.push(format!("no successful E2E invocation: {path}"));
            continue;
        };
        let missing_options = options.difference(covered).cloned().collect::<Vec<_>>();
        if !missing_options.is_empty() {
            missing.push(format!(
                "successful E2E options missing for {path}: {}",
                missing_options.join(", ")
            ));
        }
    }
    if missing.is_empty() {
        println!(
            "CLI E2E contract complete: {} commands have successful realistic coverage; {} commands also exercised handler rejection paths.",
            actual.successful_options.len(),
            actual.rejected_commands.len()
        );
        Ok(())
    } else {
        Err(format!(
            "CLI E2E contract gaps:\n  {}",
            missing.join("\n  ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shards_select_every_cli_flow_once() {
        let source = include_str!("../../revault_cli/tests/cli_flow.rs");
        for test in source.split("#[test]").skip(1) {
            let name = test.split("fn ").nth(1).unwrap().split('(').next().unwrap();
            let selected = cli_shards()
                .into_iter()
                .filter(|(_, args)| args.contains(&"cli_flow"))
                .filter(|(_, args)| {
                    let args = shard_arguments(args.clone());
                    assert_eq!(args.iter().filter(|arg| **arg == "--").count(), 1);
                    let index = args.iter().position(|arg| *arg == "cli_flow").unwrap();
                    let filter = args[index + 1];
                    (filter == "--" || name.contains(filter))
                        && !args
                            .windows(2)
                            .any(|pair| pair[0] == "--skip" && name.contains(pair[1]))
                })
                .count();
            assert_eq!(selected, 1, "shard selection for {name}");
        }
    }

    #[test]
    fn coverage_parser_merges_real_invocations() {
        let coverage = parse_coverage(
            "ok\tadd\trecursive,sources\nerror\tadd\tsources\nok\tadd\tinclude,sources\n",
        );
        assert_eq!(
            coverage.successful_options["add"],
            BTreeSet::from([
                "include".to_string(),
                "recursive".to_string(),
                "sources".to_string(),
            ])
        );
        assert!(coverage.rejected_commands.contains("add"));
    }
}
