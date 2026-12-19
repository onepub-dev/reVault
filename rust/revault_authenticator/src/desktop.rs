//! Local, one-request consent. Process metadata is advisory. A parent
//! may be a shell or broker and cannot identify the originating human.
use super::{Error, Result};
use zeroize::Zeroizing;
#[cfg(target_os = "linux")]
#[path = "desktop/linux.rs"]
mod ui;
#[cfg(target_os = "macos")]
#[path = "desktop/macos.rs"]
mod ui;
#[cfg(windows)]
#[path = "desktop/windows.rs"]
mod ui;

type Pin = Zeroizing<String>;
const APPROVAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
enum Decision {
    Approved(Pin),
    Denied,
}

fn label(value: &str) -> Result<String> {
    if value.is_empty()
        || value.len() > 480
        || value.chars().any(|c| {
            c.is_control()
                || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200e}'|'\u{200f}')
        })
    {
        return Err(Error::Desktop("cannot safely display FIDO2 request"));
    }
    Ok(value.to_owned())
}

/// Closest parent first. Never inspect command-line arguments or environment.
pub fn ancestry() -> Result<String> {
    let mut child = std::process::id();
    let mut names = vec![];
    let mut seen = vec![child];
    for _ in 0..6 {
        let Some((pid, path)) = ui::parent(child) else {
            break;
        };
        if pid == 0 || seen.contains(&pid) {
            break;
        }
        names.push(format!("{} (PID {pid})", label(&path)?));
        seen.push(pid);
        child = pid;
    }
    if names.is_empty() {
        return Err(Error::Desktop(
            "reVault could not identify the requesting process.",
        ));
    }
    Ok(names.join(" ← "))
}

/// Keep the clipboard record on one line so it can be pasted at a CLI prompt.
pub fn recovery_label(profile: &str) -> String {
    format!("reVault recovery code for {profile}: ")
}

/// Keep the GTK thread responsive while the device waits for a touch.
#[cfg(target_os = "linux")]
pub fn with_touch_prompt<T: Send>(
    profile: &str,
    operation: impl FnOnce() -> Result<T> + Send,
) -> Result<T> {
    let profile = label(profile)?;
    std::thread::scope(|scope| {
        let mut operation = Some(operation);
        let mut worker = None;
        ui::touch(&profile, &mut || {
            let job = worker
                .get_or_insert_with(|| scope.spawn(operation.take().expect("one device request")));
            job.is_finished()
        });
        let job = worker.ok_or(Error::Desktop("Could not display the security key prompt."))?;
        job.join()
            .map_err(|_| Error::Desktop("Security key operation interrupted."))?
    })
}

/// Present a new recovery code only in the local desktop session.
#[cfg(target_os = "linux")]
pub fn confirm_recovery(profile: &str, code: &str) -> Result<()> {
    if code.len() != 64 || !code.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::Desktop("invalid recovery code format"));
    }
    match ui::recovery(&label(profile)?, code) {
        Some(Decision::Approved(_)) => Ok(()),
        Some(Decision::Denied) => Err(Error::Desktop(
            "Recovery setup cancelled. No Profile changes were saved.",
        )),
        None => Err(Error::Desktop(
            "Could not open the recovery window. No Profile changes were saved.",
        )),
    }
}

pub fn notify(message: &str) {
    if message.len() <= 4096 && !message.contains('\0') {
        let _ = ui::dialog(message, false, true);
    }
}

pub fn confirm(profile: &str, operation: &str, target: &str) -> Result<()> {
    decide(profile, operation, Some(target), None).map(|_| ())
}

pub fn approve(
    profile: &str,
    operation: &str,
    target: Option<&str>,
    verified: bool,
) -> Result<Option<Pin>> {
    decide(profile, operation, target, Some(verified))
}
struct Prompt {
    title: &'static str,
    action: &'static str,
    consequence: &'static str,
}

fn operation_details<'a>(operation: &'a str, profile: &str, mode: &str) -> (&'a str, String) {
    if let Some((new, eligible)) = operation
        .strip_prefix("Authorise adding device ")
        .and_then(|s| s.split_once(" using "))
    {
        let caption = if eligible.contains(", ") {
            "Use one of"
        } else {
            "Use"
        };
        return (
            "Approve with a registered device",
            format!("Profile: {profile}\n{caption}: {eligible}\nNew label: {new}\n{mode}"),
        );
    }
    if let Some(new) = operation.strip_prefix("Register new device ") {
        return (
            "Register the new device",
            format!("Profile: {profile}\nNew label: {new}\n{mode}"),
        );
    }
    match operation.strip_prefix("Register and test key ") {
        Some(name) => (
            "Register your security device",
            format!("Profile: {profile}\nLabel: {name}\n{mode}"),
        ),
        None if operation.starts_with("Verify Profile only (label: ") => (
            "Verify device enrolment",
            format!(
                "Profile: {profile}\nLabel: {}\n{mode}",
                operation
                    .trim_start_matches("Verify Profile only (label: ")
                    .trim_end_matches(')')
            ),
        ),
        None => (operation, format!("Profile: {profile}\n{mode}")),
    }
}

#[cfg(test)]
#[test]
fn device_add_separates_authorisers_from_new_device() {
    let op = "Authorise adding device backup using primary, travel";
    let (heading, details) = operation_details(op, "work", "Unlock method: PIN and touch");
    assert_eq!(heading, "Approve with a registered device");
    assert!(details.contains("Use one of: primary, travel\nNew label: backup"));
    assert_eq!(prompt(op).action, "Authorise");
    let op = "Authorise adding device backup using travel";
    assert!(operation_details(op, "work", "Touch only")
        .1
        .contains("Use: travel\n"));
    let op = "Register new device backup";
    let (heading, details) = operation_details(op, "work", "Touch only");
    assert_eq!(heading, "Register the new device");
    assert!(!details.contains("travel"));
    assert_eq!(prompt(op).action, "Register device");
}

#[cfg(test)]
#[test]
fn registration_heading_keeps_key_names_in_details() {
    for name in ["primary", "spare"] {
        let operation = format!("Register and test key {name}");
        let (heading, details) =
            operation_details(&operation, "owner", "Unlock method: PIN and touch");
        assert_eq!(heading, "Register your security device");
        assert_eq!(
            details,
            format!("Profile: owner\nLabel: {name}\nUnlock method: PIN and touch")
        );
    }
    assert_eq!(
        operation_details("cat file", "owner", "Desktop approval").0,
        "cat file"
    );
}

fn prompt(operation: &str) -> Prompt {
    let (title, action, consequence) = {
        let mut words = operation.split_whitespace();
        match (words.next().unwrap_or(""), words.next().unwrap_or("")) {
            ("Choose",_) if operation=="Choose a new Profile PIN"=>("Set Profile PIN","Continue","Choose 6 to 12 digits. You’ll need this PIN and your desktop keyring each time you use this Profile."),
            ("Confirm",_) if operation=="Confirm your new Profile PIN"=>("Confirm Profile PIN","Confirm PIN","Enter the same PIN again. Next, save your offline recovery code."),
            ("Authorise", "adding") if operation.starts_with("Authorise adding device ") => (
                "Add a device",
                "Authorise",
                "Use a device that already unlocks this Profile. You’ll connect the new device next.",
            ),
            ("Register", "new") if operation.starts_with("Register new device ") => (
                "Add a device",
                "Register device",
                "Use the device you’re adding. It will be able to unlock this Profile.",
            ),
            ("Register", _) if operation.starts_with("Register and test key ") => (
                "Register security device",
                "Register device",
                "Use this key to unlock the Profile below.",
            ),
            ("Reveal", _) if operation == "Reveal Profile password" => (
                "Reveal Profile password",
                "Reveal password",
                "The requesting program can read, save or forward this password.",
            ),
            ("Verify", _) if operation.starts_with("Verify Profile only") => (
                "Verify Profile",
                "Verify",
                "The program will learn whether the Profile unlocks. No Lockbox will open.",
            ),
            ("cat", _) | ("variables", "get") | ("forms", "get" | "show") => (
                "Read Lockbox data",
                "Allow read",
                "The program can save or forward the data it reads, including any secrets shown.",
            ),
            ("extract", _) => (
                "Extract files",
                "Extract",
                "Decrypted files can be saved outside the Lockbox.",
            ),
            ("access", "grant") => (
                "Grant access",
                "Grant access",
                "The recipient will be able to open this Lockbox.",
            ),
            ("add" | "remove" | "move", _)
            | ("access", "revoke")
            | ("variables" | "forms", "set" | "generate" | "add" | "edit" | "remove" | "move") => (
                "Change Lockbox",
                "Allow change",
                "The program can change this Lockbox and keep any output from the command.",
            ),
            ("Change", _) if operation.starts_with("Change desktop approval") => (
                "Change desktop approval",
                "Change policy",
                "Future commands may run without a desktop approval prompt.",
            ),
            ("Authorise" | "Replace" | "Remove", _) => (
                "Change Profile protection",
                "Allow change",
                "This changes how the Profile can be unlocked. Deny if you did not request it.",
            ),
            _ => (
                "Approve command",
                "Allow once",
                "The program can keep or forward anything this command prints, including secrets.",
            ),
        }
    };
    Prompt {
        title,
        action,
        consequence,
    }
}

#[cfg(test)]
#[test]
fn approval_copy_distinguishes_setup_from_disclosure() {
    assert_eq!(
        prompt("Register and test key primary").action,
        "Register device"
    );
    assert!(prompt("Verify Profile only (key primary)")
        .consequence
        .contains("No Lockbox"));
    for op in ["cat \"file\"", "variables get \"token\"", "forms get"] {
        assert!(prompt(op).consequence.contains("forward"));
    }
    assert_eq!(
        prompt("variables set \"token\" [REDACTED]").action,
        "Allow change"
    );
    assert_eq!(prompt("unknown").action, "Allow once");
}

#[cfg(target_os = "linux")]
pub(super) enum ApprovalMode {
    Existing(Option<bool>),
    ProfilePin,
}

/// Request a software Profile PIN in a masked desktop window only.
pub fn profile_pin(
    profile: &str,
    operation: &str,
    target: Option<&str>,
) -> Result<Zeroizing<String>> {
    let deadline = std::time::Instant::now() + APPROVAL_TIMEOUT;
    #[cfg(target_os = "linux")]
    let response = ui::approval(
        &label(operation)?,
        &label(profile)?,
        target.map(label).transpose()?.as_deref(),
        "Unlock method: Profile PIN",
        &ancestry()?,
        ApprovalMode::ProfilePin,
        deadline,
    );
    #[cfg(not(target_os = "linux"))]
    let response = {
        let operation = label(operation)?;
        let profile = label(profile)?;
        let Prompt {
            title,
            action,
            consequence,
        } = prompt(&operation);
        let target = target.map(label).transpose()?;
        let mut message = format!("{operation}\nProfile: {profile}");
        if let Some(target) = target {
            message.push_str(&format!("\nLockbox: {target}"));
        }
        message.push_str(&format!(
            "\n\n{consequence}\nDeny unexpected requests.\n\nCalling processes (nearest first)\n{}",
            ancestry()?
        ));
        ui::profile_dialog(title, action, &message)
    };
    if std::time::Instant::now() >= deadline {
        return Err(Error::Desktop("Profile PIN request timed out."));
    }
    match response {
        Some(Decision::Approved(pin))
            if (6..=12).contains(&pin.len()) && pin.bytes().all(|v| v.is_ascii_digit()) =>
        {
            Ok(pin)
        }
        Some(Decision::Approved(_)) => {
            Err(Error::Desktop("Use 6 to 12 digits for your Profile PIN."))
        }
        Some(Decision::Denied) => Err(Error::Desktop("Profile PIN request denied.")),
        None => Err(Error::Desktop(
            "Profile PIN requires a graphical desktop. No terminal fallback is allowed.",
        )),
    }
}

fn decide(
    profile: &str,
    operation: &str,
    target: Option<&str>,
    policy: Option<bool>,
) -> Result<Option<Pin>> {
    let verified = policy.unwrap_or(false);
    let chain = ancestry()?;
    let mode = match policy {
        Some(true) if cfg!(windows) => "Requires Windows user verification",
        Some(true) => "Unlock method: PIN and touch",
        Some(false) => "Unlock method: Touch only",
        None => "Desktop approval",
    };
    let profile = label(profile)?;
    let operation = label(operation)?;
    let target = target.map(label).transpose()?;
    #[cfg(not(target_os = "linux"))]
    let Prompt {
        title,
        action,
        consequence,
    } = prompt(&operation);
    #[cfg(not(target_os = "linux"))]
    let (heading, details) = operation_details(&operation, &profile, mode);
    #[cfg(not(target_os="linux"))]
    let message = format!(
        "{title} — {action}?\n\nCalling processes (nearest first)\n{chain}\n\n{heading}\n{details}\nLockbox   {}\n\n{consequence} Deny unexpected requests.",
        target.as_deref().unwrap_or("None (Profile management)")
    );
    let deadline = std::time::Instant::now() + APPROVAL_TIMEOUT;
    #[cfg(target_os = "linux")]
    let pin = ui::approval(
        &operation,
        &profile,
        target.as_deref(),
        mode,
        &chain,
        ApprovalMode::Existing(policy),
        deadline,
    );
    #[cfg(not(target_os = "linux"))]
    let pin = ui::dialog(&message, verified, false);
    resolve(
        pin,
        verified && !cfg!(windows),
        std::time::Instant::now() >= deadline,
    )
}

fn resolve(response: Option<Decision>, needs_pin: bool, expired: bool) -> Result<Option<Pin>> {
    if expired {
        return Err(Error::Desktop(
            "Approval expired after two minutes. Run the command again.",
        ));
    }
    let pin = match response {
        Some(Decision::Approved(pin)) => pin,
        Some(Decision::Denied) => return Err(Error::Desktop("Request denied.")),
        None => {
            return Err(Error::Desktop(
                "Desktop approval unavailable. Run the command from your desktop session.",
            ))
        }
    };
    if needs_pin {
        if pin.is_empty() {
            return Err(Error::Desktop(
                "Enter your security key PIN to approve this request.",
            ));
        }
        if pin.len() > 63 {
            return Err(Error::Desktop("The security key PIN is too long."));
        }
        Ok(Some(pin))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn approval_errors_explain_the_outcome() {
        use super::{resolve, Decision, Pin};
        let denied = resolve(Some(Decision::Denied), false, false).unwrap_err();
        assert_eq!(denied.to_string(), "Request denied.");
        let late = resolve(Some(Decision::Approved(Pin::default())), false, true).unwrap_err();
        assert!(late.to_string().starts_with("Approval expired"));
        let empty = resolve(Some(Decision::Approved(Pin::default())), true, false).unwrap_err();
        assert!(empty.to_string().starts_with("Enter your security key PIN"));
        assert!(resolve(None, false, false)
            .unwrap_err()
            .to_string()
            .starts_with("Desktop approval unavailable"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires an isolated GTK Broadway display"]
    fn simulated_touch_closes_on_success_and_failure() {
        assert_eq!(std::env::var("GDK_BACKEND").as_deref(), Ok("broadway"));
        let main = std::thread::current().id();
        let value = super::with_touch_prompt("example", || {
            assert_ne!(std::thread::current().id(), main);
            std::thread::sleep(std::time::Duration::from_millis(250));
            Ok(42)
        })
        .unwrap();
        assert_eq!(value, 42);
        let error = super::with_touch_prompt::<()>("example", || {
            Err(super::Error::Desktop("device disconnected"))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "device disconnected");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn headless_cannot_authorise_even_touch_only() {
        const CHILD: &str = "REVAULT_TEST_HEADLESS_CHILD";
        if std::env::var_os(CHILD).is_some() {
            for verified in [true, false] {
                assert!(super::approve("prod", "cat", Some("/data.lbox"), verified).is_err());
            }
            return;
        }
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "desktop::tests::headless_cannot_authorise_even_touch_only"
            ])
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env(CHILD, "1")
            .status()
            .unwrap()
            .success());
    }
    #[test]
    fn untrusted_labels_cannot_insert_lines_or_reverse_text() {
        for s in ["", "x\nAllow", "x\0", "x\u{202e}xx", &"a".repeat(481)] {
            assert!(super::label(s).is_err());
        }
        assert_eq!(super::label("/a b/a.lbox").unwrap(), "/a b/a.lbox");
    }
}
