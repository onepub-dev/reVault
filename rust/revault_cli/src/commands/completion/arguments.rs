//! Bind completion to canonical command paths. Aliases share the same tree.
use super::*;
use clap::{Arg, Command, ValueHint};
use clap_complete::engine::{ArgValueCompleter, PathCompleter, ValueCompleter};

pub(in crate::commands) fn with_completers(command: Command, path: &[&str]) -> Command {
    // clap_complete sorts before deduplicating by command ID. An earlier
    // alias such as "delete-project" would otherwise hide "destroy" on Tab.
    let command = if command
        .get_visible_aliases()
        .any(|a| a < command.get_name())
    {
        let aliases = command
            .get_all_aliases()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        command.alias(None::<&str>).aliases(aliases)
    } else {
        command
    };
    command
        .mut_args(|arg| configure(path, arg))
        .mut_subcommands(|child| {
            let mut path = path.to_vec();
            let name = child.get_name().to_owned();
            path.push(&name);
            with_completers(child, &path)
        })
}

type Source = fn(&OsStr) -> Vec<CompletionCandidate>;

// Positional pairs can have different domains, including a free-form secret
// value for which we must never suggest previous values.
struct Pair(Source, Option<Source>);

impl ValueCompleter for Pair {
    fn complete(&self, current: &OsStr) -> Vec<CompletionCandidate> {
        (self.0)(current)
    }

    fn complete_at(&self, index: usize, current: &OsStr) -> Vec<CompletionCandidate> {
        if index == 0 {
            self.complete(current)
        } else {
            self.1.map_or_else(Vec::new, |source| source(current))
        }
    }
}

fn host_path(current: &OsStr) -> Vec<CompletionCandidate> {
    PathCompleter::any().complete(current)
}

fn choices(arg: Arg, options: &'static [&'static str]) -> Arg {
    arg.add(ArgValueCompleter::new(move |current: &OsStr| {
        candidates(current, options.iter().map(|s| s.to_string()))
    }))
}

fn configure(path: &[&str], arg: Arg) -> Arg {
    let id = arg.get_id().as_str();
    let source: Source = match (path, id) {
        (_, "selected-profile")
        | (
            ["vault", "profiles", "password" | "protect" | "fido2" | "verify" | "passphrase" | "keys"],
            "name",
        )
        | (["access", "refresh"] | ["open-key"], "args") => profile_candidates,
        (_, "fido-key")
        | (
            ["vault", "profiles", "fido2" | "keys", "verify" | "remove" | "rename" | "browser"],
            "key-name",
        ) => device_labels,
        (["vault", "contacts", "restore" | "dismiss"], "name") => contact_candidates,
        (["access", "grant"], "recipient") => named_candidates,
        (["access", "grant"], "public-key") => host_path,
        (["access", "revoke"], "args") => revoke_targets,
        (["extract"], "path") => archive_entry_candidates,
        (["mirrors", "extract"], "path") => mirror_entry_candidates,
        (["extract"] | ["mirrors", "extract"], "destination") => host_path,
        (["variables", "import"], "file") => host_path,
        (["variables", "import"], "format") => return choices(arg, &["json", "toml", "yaml"]),
        (["variables", "set"], "args") => {
            return arg.add(ArgValueCompleter::new(Pair(variable_candidates, None)))
        }
        (["variables", "description", _], "target") => variable_candidates,
        (["forms", "set"], "args") => {
            return arg.add(ArgValueCompleter::new(Pair(form_field_candidates, None)))
        }
        (["forms", "capture"], "form") => definitions,
        (["forms", "add"], "type")
        | (["forms", "definition-description" | "field-description", _], "target") => definitions,
        (["forms", "description", _], "target") => lockbox_form_candidates,
        (["vault", "forms", _, _], "target") => form_candidates,
        (["vault", "forms", "field-description", _], "field-id") => vault_fields,
        (["forms", "field-description", _], "field-id") => archive_fields,
        (_, "provider") => {
            return choices(
                arg,
                if revault_authenticator::platform_passkey::available().is_ok() {
                    &["security-key", "browser", "platform"]
                } else {
                    &["security-key", "browser"]
                },
            )
        }
        (_, "jobs") => return choices(arg, &["auto", "1"]),
        (_, "shell") => return choices(arg, &["bash", "zsh", "fish", "powershell", "elvish"]),
        (_, "fingerprint-channel") => {
            return choices(arg, &["phone-call-to-owner", "sms-to-owner", "in-person"])
        }
        (_, "format") => {
            let hint = arg
                .get_value_names()
                .and_then(|names| names.first())
                .map(|v| v.as_str());
            return match hint {
                Some("table|tsv|json") => choices(arg, &["table", "tsv", "json"]),
                Some("posix|powershell|cmd|json") => {
                    choices(arg, &["posix", "powershell", "cmd", "json"])
                }
                Some("lockbox-pem|jwk|jwks|raw-hex") => {
                    choices(arg, &["lockbox-pem", "jwk", "jwks", "raw-hex"])
                }
                _ => arg,
            };
        }
        (_, "output") => return arg.value_hint(ValueHint::AnyPath),
        _ => return arg,
    };
    arg.add(ArgValueCompleter::new(source))
}

fn device_labels(current: &OsStr) -> Vec<CompletionCandidate> {
    let words = completion_words();
    let words: Vec<_> = words.iter().filter_map(|s| s.to_str()).collect();
    let name = words
        .windows(3)
        .find_map(|w| match w {
            ["vault" | "vaults", "profile" | "profiles", name] => Some(*name),
            _ => None,
        })
        .or_else(|| {
            words
                .windows(2)
                .find_map(|w| (w[0] == "--profile").then_some(w[1]))
        })
        .or_else(|| words.iter().find_map(|w| w.strip_prefix("--profile=")));
    let Some(name) = name else { return Vec::new() };
    candidates(
        current,
        read_only_vault()
            .and_then(|v| v.profile_device_labels(name).ok())
            .unwrap_or_default(),
    )
}

fn revoke_targets(current: &OsStr) -> Vec<CompletionCandidate> {
    let mut values = std::collections::BTreeSet::new();
    let vault = read_only_vault();
    for path in completion_lockbox_paths() {
        let Ok(lb) = local_vault().open_lockbox_read_only(&path) else {
            continue;
        };
        let slots = lb.list_key_slots();
        values.extend(slots.iter().map(|slot| slot.id.to_string()));
        if let Some(labels) = vault
            .as_ref()
            .and_then(|v| v.list_access_slot_labels(lb.lockbox_id()).ok())
        {
            values.extend(
                labels
                    .into_iter()
                    .filter(|label| slots.iter().any(|s| s.id == label.slot_id))
                    .map(|l| l.name),
            );
        }
    }
    candidates(current, values)
}

fn field_names(current: &OsStr, vault: bool) -> Vec<CompletionCandidate> {
    let words = completion_words();
    let Some(reference) = words
        .windows(3)
        .find(|w| w[0] == "field-description")
        .and_then(|w| w[2].to_str())
    else {
        return Vec::new();
    };
    let form = if vault {
        read_only_vault().and_then(|v| v.resolve_form_definition(reference).ok())
    } else {
        completion_lockbox_paths().into_iter().find_map(|path| {
            local_vault()
                .open_lockbox_read_only(&path)
                .ok()?
                .resolve_form_definition(reference)
                .ok()
        })
    };
    candidates(
        current,
        form.into_iter()
            .flat_map(|f| f.fields)
            .map(|field| field.id),
    )
}

fn vault_fields(current: &OsStr) -> Vec<CompletionCandidate> {
    field_names(current, true)
}
fn archive_fields(current: &OsStr) -> Vec<CompletionCandidate> {
    field_names(current, false)
}

fn definitions(current: &OsStr) -> Vec<CompletionCandidate> {
    let mut values = std::collections::BTreeSet::new();
    for path in completion_lockbox_paths() {
        if let Ok(lb) = local_vault().open_lockbox_read_only(&path) {
            if let Ok(forms) = lb.list_form_definitions() {
                values.extend(
                    forms
                        .into_iter()
                        .flat_map(|f| [f.alias, f.type_id.to_string()]),
                );
            }
        }
    }
    candidates(current, values)
}

#[test]
fn visible_command_tree_completes_without_a_vault() {
    use std::process::Command as Process;
    const CHILD: &str = "REVAULT_COMPLETION_TREE_TEST";
    if env::var_os(CHILD).is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let output = Process::new(env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::visible_command_tree_completes_without_a_vault"
                )
                .split_once("::")
                .unwrap()
                .1,
                "--nocapture",
            ])
            .current_dir(tmp.path())
            .env(CHILD, "1")
            .env_remove("LOCKBOX_VAULT_PASSWORD")
            .env_remove("LOCKBOX_KEY")
            .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
            .env("LOCKBOX_VAULT_DIR", tmp.path().join("vault"))
            .env("LOCKBOX_SESSION_AGENT_DIR", tmp.path().join("agent"))
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return;
    }
    fn walk(tree: &mut Command, node: &Command, path: &mut Vec<std::ffi::OsString>) -> usize {
        let mut words = path.clone();
        words.push("".into());
        let options = clap_complete::engine::complete(tree, words, path.len(), None).unwrap();
        let mut count = 1;
        for sub in node.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            let name = sub.get_name();
            assert!(
                options.iter().any(|v| v.get_value() == name),
                "{path:?} missing {name}"
            );
            path.push(name.into());
            count += walk(tree, sub, path);
            path.pop();
        }
        count
    }
    let mut tree = crate::commands::help::completion_tree();
    let reference = crate::commands::help::command(false);
    let count = walk(&mut tree, &reference, &mut vec!["lbx".into()]);
    assert!(count > 80);
    println!("Checked {count} command paths");
}
