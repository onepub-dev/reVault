use super::context::{cli_error, CliResult};
use super::{completion, machine, session_protection, vault};
use clap::ArgMatches;
use revault_vault_api::{default_vault_path, SecretActivityKind};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, IsTerminal, Write},
    path::Path,
};

const SKILL: &[u8] = include_bytes!("../../skills/revault/SKILL.md");

fn confirm(question: &str) -> CliResult<bool> {
    eprint!("{question} [y/N] ");
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

pub(super) fn run_matches(args: &ArgMatches) -> CliResult<()> {
    let status = args.get_flag("status");
    let remove = args.get_flag("remove");
    let all = !["vault", "completion", "skills"]
        .iter()
        .any(|id| args.get_flag(id));
    if all && remove {
        return Err(cli_error("Select --completion or --skills to remove."));
    }
    let interactive = all && !status;
    if interactive && !io::stdin().is_terminal() {
        return Err(cli_error(
            "Select --vault, --completion or --skills for non-interactive setup.",
        ));
    }
    if all || args.get_flag("vault") {
        let path = default_vault_path()?;
        let exists = path.try_exists()?;
        if exists || status {
            println!(
                "Vault: {} ({})",
                path.display(),
                if exists { "present" } else { "missing" }
            );
        } else if !interactive || confirm("Create your local Vault?")? {
            if machine::configured()? {
                return Err(cli_error(
                    "Machine credential already exists. Check the Vault directory.",
                ));
            }
            let _guard = session_protection::begin(SecretActivityKind::Vault, true)?;
            vault::create_vault(false)?;
        }
    }
    if all || args.get_flag("completion") {
        if !interactive {
            completion::run_matches(args)?;
        } else if let Some(shell) = completion::detect_shell() {
            if confirm(&format!("Install {shell:?} shell completion?"))? {
                completion::run_matches(args)?;
            }
        } else {
            eprintln!("Shell not detected. Use lbx setup --completion --shell SHELL.");
        }
    }
    if all || args.get_flag("skills") {
        let home = env::var_os("HOME")
            .or_else(|| env::var_os("USERPROFILE"))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| cli_error("Home directory unavailable"))?;
        let selected = args.get_one::<String>("agent");
        let mut found = false;
        for (agent, dir) in [("codex", ".codex"), ("claude-code", ".claude")] {
            let root = Path::new(&home).join(dir);
            let path = root.join("skills/revault");
            if let Some(name) = selected {
                if name != agent {
                    continue;
                }
            } else if !root.is_dir() {
                continue;
            }
            found = true;
            if !interactive
                || confirm(&format!("Install or update the reVault skill for {agent}?"))?
            {
                skill(&path, agent, status, remove)?;
            }
        }
        if !found {
            println!("No supported agent detected. Select --skills --agent codex or --skills --agent claude-code.");
        }
    }
    Ok(())
}

fn skill(dir: &Path, agent: &str, status: bool, remove: bool) -> CliResult<()> {
    let file = dir.join("SKILL.md");
    let stamp = dir.join(".revault-sha256");
    if dir.is_symlink() || file.is_symlink() || stamp.is_symlink() {
        return Err(cli_error(format!(
            "Refusing to modify a linked skill at {}",
            dir.display()
        )));
    }
    let exists = file.try_exists()?;
    let current = if exists { fs::read(&file)? } else { Vec::new() };
    let digest = |data: &[u8]| revault_vault_api::encode_hex(&Sha256::digest(data));
    let managed = exists && fs::read_to_string(&stamp).is_ok_and(|saved| saved == digest(&current));
    let state = if !exists {
        "missing"
    } else if !managed {
        "customised or unmanaged"
    } else if current == SKILL {
        "current"
    } else {
        "update available"
    };
    if status || (exists && !managed) || (remove && !exists) || (!remove && current == SKILL) {
        println!("{agent} skill: {state} ({})", file.display());
        return Ok(());
    }
    if remove {
        fs::remove_file(&file)?;
        fs::remove_file(&stamp)?;
        println!("Removed reVault skill for {agent}.");
    } else {
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(SKILL)?;
        if exists {
            temp.persist(&file)?;
        } else {
            temp.persist_noclobber(&file)?;
        }
        let mut marker = tempfile::NamedTempFile::new_in(dir)?;
        marker.write_all(digest(SKILL).as_bytes())?;
        marker.persist(&stamp)?;
        println!("Installed reVault skill for {agent} at {}.", file.display());
    }
    Ok(())
}
