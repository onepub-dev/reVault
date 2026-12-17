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
const DENIED: Error = Error::Parse("FIDO2 request denied or desktop approval unavailable");

fn label(value: &str) -> Result<String> {
    if value.is_empty()
        || value.len() > 480
        || value.chars().any(|c| {
            c.is_control()
                || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200e}'|'\u{200f}')
        })
    {
        return Err(Error::Parse("cannot safely display FIDO2 request"));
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
        return Err(DENIED);
    }
    Ok(names.join(" ← "))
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
fn decide(
    profile: &str,
    operation: &str,
    target: Option<&str>,
    policy: Option<bool>,
) -> Result<Option<Pin>> {
    let verified = policy.unwrap_or(false);
    let chain = ancestry()?;
    let mode = match policy {
        Some(true) => "Verified FIDO2",
        Some(false) => "Touch only (no user verification)",
        None => "Desktop approval",
    };
    let message = format!(
        "Calling processes (nearest first)\n{chain}\n\nProfile   {}\nOperation   {}\nPolicy   {mode}\nLockbox   {}\n\nAllow only if you initiated this request. The caller can receive the result.",
        label(profile)?,
        label(operation)?,
        label(target.unwrap_or("None (Profile management)"))?
    );
    let started = std::time::Instant::now();
    let pin = ui::dialog(&message, verified, false).ok_or(DENIED)?;
    if started.elapsed() >= std::time::Duration::from_secs(60) {
        return Err(DENIED);
    }
    if verified && !cfg!(windows) {
        if pin.is_empty() || pin.len() > 63 {
            return Err(DENIED);
        }
        Ok(Some(pin))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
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
