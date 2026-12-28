//! Per-user launch hints keyed by the enrolled ID, independent of mutable labels.
use super::*;
use revault_authenticator::browser::Browser;
use std::fs;

fn parse(value: &str) -> CliResult<Browser> {
    Browser::ALL
        .into_iter()
        .find(|b| b.name() == value)
        .ok_or_else(|| {
            cli_error("Unknown browser. Use default, manual, or an installed browser name.")
        })
}

pub(super) fn save(id: &str, choice: Browser) -> CliResult<()> {
    let file = Browser::preference_path(id)
        .ok_or_else(|| cli_error("No local browser preference directory."))?;
    if choice == Browser::Default {
        return match fs::remove_file(file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        };
    }
    let dir = file.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(choice.name().as_bytes())?;
    temp.persist(file)?;
    Ok(())
}

fn choose(input: impl io::BufRead, choices: &[Browser]) -> CliResult<Browser> {
    use std::io::BufRead;
    let mut line = String::new();
    if input.take(64).read_line(&mut line)? == 0 || !line.ends_with('\n') {
        return Err(cli_error("Browser selection cancelled."));
    }
    let value = line.trim();
    if value.is_empty() {
        return Ok(Browser::Default);
    }
    if matches!(value, "q" | "cancel") {
        return Err(cli_error("Browser selection cancelled."));
    }
    if let Ok(index) = value.parse::<usize>() {
        return index
            .checked_sub(1)
            .and_then(|i| choices.get(i))
            .copied()
            .ok_or_else(|| cli_error("Invalid browser choice."));
    }
    let browser = parse(value)?;
    if !choices.contains(&browser) {
        return Err(cli_error(
            "Browser unavailable. Select manual to open the local URL yourself.",
        ));
    }
    Ok(browser)
}

pub(super) fn prompt() -> CliResult<Browser> {
    require_enrolment_terminal()?;
    let choices = Browser::ALL
        .into_iter()
        .filter(|b| b.available())
        .collect::<Vec<_>>();
    eprintln!("Choose a browser for this passkey. Installed browsers may lack PRF support.");
    for (i, b) in choices.iter().enumerate() {
        eprintln!("  {}. {}", i + 1, b.name());
    }
    eprint!("Browser [Enter for system default, manual for URL only, q to cancel]: ");
    io::stderr().flush()?;
    choose(io::stdin().lock(), &choices)
}

pub(super) fn change(id: &str, requested: Option<&str>) -> CliResult<()> {
    let choice = match requested {
        Some(name) => parse(name)?,
        None => prompt()?,
    };
    if !choice.available() {
        return Err(cli_error("Browser unavailable. Choose manual or default."));
    }
    save(id, choice)?;
    println!(
        "Local browser preference: {}. The enrolled passkey is unchanged.",
        choice.name()
    );
    Ok(())
}

pub(super) fn for_unlock(keys: &[revault_authenticator::Credential]) -> CliResult<Browser> {
    let mut selected = None;
    for key in keys {
        let choice = Browser::saved(&key.id)?;
        if selected.is_some_and(|last| last != choice) {
            return Err(cli_error(
                "Browser choices differ. Select a credential with --authorise-with LABEL.",
            ));
        }
        selected = Some(choice);
    }
    let choice = selected.ok_or_else(|| cli_error("No browser credential selected."))?;
    if choice.available() {
        return Ok(choice);
    }
    eprintln!("Saved browser {} is unavailable. Choose a browser for this request or open the URL manually.",choice.name());
    prompt()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chooser_only_accepts_listed_browsers() {
        let choices = [Browser::Default, Browser::Manual, Browser::Chrome];
        for (value, expected) in [
            ("\n", Browser::Default),
            ("manual\n", Browser::Manual),
            ("3\n", Browser::Chrome),
            ("chrome\n", Browser::Chrome),
        ] {
            assert_eq!(choose(value.as_bytes(), &choices).unwrap(), expected);
        }
        for bad in [
            "",
            "q\n",
            "cancel\n",
            "0\n",
            "4\n",
            "edge\n",
            "/bin/sh\n",
            "chrome --flag\n",
        ] {
            assert!(choose(bad.as_bytes(), &choices).is_err());
        }
    }
}
