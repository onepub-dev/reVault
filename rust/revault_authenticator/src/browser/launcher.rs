//! Local launch hints only. Never interpret a preference as a path or command.
use super::{Error, Result};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Browser {
    #[default]
    Default,
    Manual,
    Chrome,
    Edge,
    Firefox,
    Chromium,
    Brave,
    Safari,
}

impl Browser {
    /// Local launch preference shared by the CLI and desktop bindings.
    pub fn preference_path(id: &str) -> Option<PathBuf> {
        use sha2::{Digest, Sha256};
        #[cfg(windows)]
        let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        #[cfg(target_os = "macos")]
        let root = PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support");
        #[cfg(target_os = "linux")]
        let root = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")))?;
        use std::fmt::Write as _;
        let mut hash = String::with_capacity(64);
        for byte in Sha256::digest(id.as_bytes()) {
            write!(&mut hash, "{byte:02x}").ok()?;
        }
        root.is_absolute()
            .then(|| root.join("revault/browser").join(hash))
    }

    pub fn saved(id: &str) -> Result<Self> {
        use std::{fs, io};
        let Some(file) = Self::preference_path(id) else {
            return Ok(Self::Default);
        };
        let invalid = || {
            Error::Desktop("Unreadable browser preference. Reset with fido2 browser LABEL default.")
        };
        match fs::symlink_metadata(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::Default),
            Ok(meta) if meta.is_file() && meta.len() <= 32 => {
                let value = fs::read_to_string(file).map_err(|_| invalid())?;
                Self::ALL
                    .into_iter()
                    .find(|b| b.name() == value)
                    .ok_or_else(invalid)
            }
            _ => Err(invalid()),
        }
    }

    pub const ALL: [Self; 8] = [
        Self::Default,
        Self::Manual,
        Self::Chrome,
        Self::Edge,
        Self::Firefox,
        Self::Chromium,
        Self::Brave,
        Self::Safari,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Manual => "manual",
            Self::Chrome => "chrome",
            Self::Edge => "edge",
            Self::Firefox => "firefox",
            Self::Chromium => "chromium",
            Self::Brave => "brave",
            Self::Safari => "safari",
        }
    }

    pub fn available(self) -> bool {
        matches!(self, Self::Default | Self::Manual) || self.installed().is_some()
    }

    #[cfg(target_os = "linux")]
    fn installed(self) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        let names: &[&str] = match self {
            Self::Chrome => &["google-chrome", "google-chrome-stable"],
            Self::Edge => &["microsoft-edge", "microsoft-edge-stable"],
            Self::Firefox => &["firefox"],
            Self::Chromium => &["chromium", "chromium-browser"],
            Self::Brave => &["brave-browser", "brave"],
            _ => return None,
        };
        std::env::split_paths(&std::env::var_os("PATH")?)
            .filter(|dir| dir.is_absolute())
            .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
            .find(|file| {
                file.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
    }

    #[cfg(target_os = "macos")]
    fn installed(self) -> Option<PathBuf> {
        let app = match self {
            Self::Chrome => "Google Chrome.app",
            Self::Edge => "Microsoft Edge.app",
            Self::Firefox => "Firefox.app",
            Self::Chromium => "Chromium.app",
            Self::Brave => "Brave Browser.app",
            Self::Safari => "Safari.app",
            _ => return None,
        };
        let file = PathBuf::from("/Applications").join(app);
        file.is_dir().then_some(file)
    }

    #[cfg(windows)]
    fn installed(self) -> Option<PathBuf> {
        let exe = match self {
            Self::Chrome => r"Google\Chrome\Application\chrome.exe",
            Self::Edge => r"Microsoft\Edge\Application\msedge.exe",
            Self::Firefox => r"Mozilla Firefox\firefox.exe",
            Self::Brave => r"BraveSoftware\Brave-Browser\Application\brave.exe",
            Self::Chromium => r"Chromium\Application\chrome.exe",
            _ => return None,
        };
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
            .map(|root| root.join(exe))
            .find(|path| path.is_file())
    }

    pub(super) fn launch(self, origin: &str) -> Result<()> {
        if self == Self::Manual {
            return Ok(());
        }
        let failure = Error::Desktop("Could not open the selected browser.");
        #[cfg(windows)]
        if self == Self::Default {
            use windows_sys::Win32::UI::{
                Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL,
            };
            let url: Vec<u16> = origin.encode_utf16().chain([0]).collect();
            // SAFETY: the verb and loopback URL are NUL-terminated and live through this call.
            let result = unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    windows_sys::core::w!("open"),
                    url.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    SW_SHOWNORMAL,
                )
            };
            return if result as isize > 32 {
                Ok(())
            } else {
                Err(failure)
            };
        }
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut cmd = Command::new("/usr/bin/open");
            if self != Self::Default {
                cmd.arg("-a").arg(
                    self.installed()
                        .ok_or(Error::Desktop("Browser unavailable."))?,
                );
            }
            cmd
        };
        #[cfg(not(target_os = "macos"))]
        let mut command = if self == Self::Default {
            Command::new("xdg-open")
        } else {
            Command::new(
                self.installed()
                    .ok_or(Error::Desktop("Browser unavailable."))?,
            )
        };
        let mut child = command
            .arg(origin)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| failure)?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}
