//! Interactive operator helper. It never sends a qualification, approves a
//! deployment, operates hardware itself, or installs a production credential.
use super::{hex_digest, metadata, sha256, validate_report, CHECKS, WORKFLOW};
use crate::release_candidate::{Artifact, Candidate, GitHub, Scope};
use crate::Result;
use clap::{Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use walkdir::WalkDir;

const REPO: &str = "onepub-dev/reVault";
const LIMIT: u64 = 1024 * 1024 * 1024;
const MEMBERS: usize = 4096;
const PROOF: &[u8] = b"revault qualification proof\n";
const SECOND_PROOF: &[u8] = b"post-recovery signed proof\n";

#[derive(Clone, Copy, Debug, ValueEnum, PartialEq)]
pub enum Stage {
    Device,
    Recovery,
    HistoricalControl,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::Recovery => "recovery",
            Self::HistoricalControl => "historical-control",
        }
    }
}

#[derive(Subcommand)]
pub enum Operator {
    /// Download and verify an exact sealed candidate for this host, without executing it.
    Fetch { candidate: u64, directory: PathBuf },
    /// Execute the packaged CLI in a disposable, isolated test stage; human prompts remain interactive.
    Run {
        directory: PathBuf,
        #[arg(value_enum)]
        stage: Stage,
        #[arg(last = true, required = true)]
        args: Vec<String>,
    },
    /// Record a completed physical device or clean-host recovery checklist.
    Record {
        directory: PathBuf,
        #[arg(value_enum)]
        stage: Stage,
        output: PathBuf,
    },
    /// Combine exact-candidate checklists; print the manual workflow submission and approval commands.
    Combine {
        directory: PathBuf,
        device: PathBuf,
        recovery: PathBuf,
        output: PathBuf,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    schema: u32,
    candidate_run: u64,
    source_sha: String,
    seal_sha256: String,
    artifact_id: u64,
    artifact_digest: String,
    platform: String,
    target: String,
    archive_sha256: String,
    binary_sha256: String,
    archive_path: PathBuf,
    binary_path: PathBuf,
    source_ref: String,
    cli_version: String,
}

impl Identity {
    fn report_base(&self) -> Value {
        json!({
            "schema":self.schema, "candidate_run":self.candidate_run,
            "source_sha":self.source_sha, "seal_sha256":self.seal_sha256,
            "artifact_id":self.artifact_id, "artifact_digest":self.artifact_digest,
            "platform":self.platform, "target":self.target,
            "archive_sha256":self.archive_sha256, "binary_sha256":self.binary_sha256,
        })
    }
}

fn host() -> Result<(&'static str, &'static str)> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => ("linux", "x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => ("linux", "aarch64-unknown-linux-gnu"),
        ("macos", "x86_64") => ("macos", "x86_64-apple-darwin"),
        ("macos", "aarch64") => ("macos", "aarch64-apple-darwin"),
        ("windows", "x86_64") => ("windows", "x86_64-pc-windows-msvc"),
        _ => return Err("Host has no distributed hardware test target".into()),
    })
}

fn github() -> Result<GitHub> {
    // A disposable test account needs an installed reviewed tool and read
    // access to candidate artifacts, not the maintainer's Git checkout.
    Ok(GitHub {
        root: std::env::current_dir()?,
        repo: REPO.into(),
    })
}

fn file_hash(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65_536];
    loop {
        let size = file.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        hash.update(&buffer[..size]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn new_file(path: &Path) -> Result<File> {
    Ok(OpenOptions::new().write(true).create_new(true).open(path)?)
}

/// Download only the exact GitHub artifact ID, with a byte budget and an
/// independently checked ZIP digest. The read-only operator never submits
/// a report or modifies a workflow/branch.
pub(super) fn download(gh: &GitHub, artifact: &Artifact, path: &Path, limit: u64) -> Result<()> {
    let mut file = new_file(path)?;
    let mut child = Command::new("gh")
        .current_dir(&gh.root)
        .args([
            "api",
            &format!("repos/{}/actions/artifacts/{}/zip", gh.repo, artifact.id),
        ])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child
        .stdout
        .take()
        .ok_or("Missing artifact output")?
        .take(limit + 1);
    let copied = io::copy(&mut input, &mut file);
    drop(input);
    if copied.as_ref().is_err() || copied.as_ref().is_ok_and(|size| *size > limit) {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Artifact download exceeded bounds or failed".into());
    }
    if !child.wait()?.success() {
        return Err("Artifact download failed".into());
    }
    drop(file);
    if format!("sha256:{}", file_hash(path)?) != artifact.digest {
        return Err("Artifact ZIP bytes differ from the sealed digest".into());
    }
    Ok(())
}

fn sealed_candidate(gh: &GitHub, id: u64) -> Result<Candidate> {
    let candidate = gh.load(id)?;
    if candidate.scope == Scope::Bindings {
        return Err("A physical test requires a CLI or all-scope candidate".into());
    }
    if gh.api(&format!("git/ref/heads/{}", candidate.source_ref))?["object"]["sha"]
        != candidate.source_sha
    {
        return Err("Candidate branch moved".into());
    }
    // Verify the actual seal ZIP, not just the extracted JSON returned by
    // gh run download. All other artifacts are checked by GitHub::load.
    let mut manifests = Vec::new();
    for page in 1..=100 {
        let value = gh.api(&format!(
            "actions/runs/{id}/artifacts?per_page=100&page={page}"
        ))?;
        let rows = value["artifacts"].as_array().ok_or("Missing artifacts")?;
        for row in rows {
            if row["name"] != "release-candidate" {
                continue;
            }
            if row["expired"] != false {
                return Err("Candidate seal expired".into());
            }
            let digest = row["digest"]
                .as_str()
                .ok_or("Candidate seal has no digest")?;
            if !digest.strip_prefix("sha256:").is_some_and(hex_digest) {
                return Err("Invalid candidate seal digest".into());
            }
            manifests.push(Artifact {
                id: row["id"].as_u64().ok_or("Invalid candidate seal ID")?,
                name: "release-candidate".into(),
                digest: digest.into(),
            });
        }
        if rows.len() < 100 {
            break;
        }
        if page == 100 {
            return Err("Candidate artifact inventory exceeded bound".into());
        }
    }
    if manifests.len() != 1 {
        return Err("Candidate seal is missing or ambiguous".into());
    }
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("manifest.zip");
    download(gh, &manifests[0], &path, 262_144)?;
    let mut zip = zip::ZipArchive::new(File::open(path)?)?;
    if zip.len() != 1 {
        return Err("Candidate seal archive must contain exactly one manifest".into());
    }
    let entry = zip.by_name("candidate.json")?;
    if entry.size() > 131_072 {
        return Err("Candidate seal exceeds expected size".into());
    }
    let mut bytes = Vec::new();
    entry.take(131_073).read_to_end(&mut bytes)?;
    if bytes != serde_json::to_vec_pretty(&candidate)? {
        return Err("Sealed candidate bytes changed".into());
    }
    Ok(candidate)
}

fn destination(root: &Path, name: &Path) -> Result<PathBuf> {
    let text = name.to_str().ok_or("Archive member is not UTF-8")?;
    if text.contains(['\\', ':'])
        || name.components().next().is_none()
        || name
            .components()
            .any(|item| !matches!(item, Component::Normal(_)))
    {
        return Err("Unsafe archive member path".into());
    }
    // Windows device names can refer to system devices instead of files.
    for item in name.components() {
        if let Component::Normal(part) = item {
            let part = part.to_string_lossy();
            let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || base
                    .strip_prefix("COM")
                    .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
                || base
                    .strip_prefix("LPT")
                    .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
                || part.ends_with([' ', '.'])
            {
                return Err("Unsafe platform archive member name".into());
            }
        }
    }
    Ok(root.join(name))
}

fn extracted_file(path: &Path, source: impl Read, size: u64, _mode: u32) -> Result<()> {
    fs::create_dir_all(path.parent().ok_or("Missing output parent")?)?;
    let mut file = new_file(path)?;
    let written = io::copy(&mut source.take(size + 1), &mut file)?;
    if written != size {
        return Err("Archive member length differs from metadata".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(_mode & 0o777))?;
    }
    Ok(())
}

fn extract_zip(path: &Path, root: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(File::open(path)?)?;
    if archive.len() > MEMBERS {
        return Err("Archive contains too many entries".into());
    }
    let mut total = 0_u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let name = entry.name()?;
        let output = destination(root, Path::new(name.as_ref()))?;
        total = total
            .checked_add(entry.size())
            .ok_or("Archive size overflow")?;
        if total > LIMIT || entry.is_symlink() {
            return Err("Archive exceeds limits or contains a symlink".into());
        }
        if entry.is_dir() {
            fs::create_dir_all(output)?;
        } else {
            let mode = entry.unix_mode().unwrap_or(0o600);
            let size = entry.size();
            extracted_file(&output, entry, size, mode)?;
        }
    }
    Ok(())
}

fn extract_tar(path: &Path, root: &Path) -> Result<()> {
    let reader = flate2::read::GzDecoder::new(File::open(path)?);
    let mut archive = tar::Archive::new(reader);
    let mut total = 0_u64;
    for (index, entry) in archive.entries()?.enumerate() {
        let entry = entry?;
        let output = destination(root, &entry.path()?)?;
        let size = entry.size();
        total = total.checked_add(size).ok_or("Archive size overflow")?;
        if index >= MEMBERS || total > LIMIT {
            return Err("Archive exceeds limits".into());
        }
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(output)?;
        } else if kind.is_file() {
            let mode = entry.header().mode()?;
            extracted_file(&output, entry, size, mode)?;
        } else {
            return Err(
                "Only ordinary files and directories are permitted in a qualification archive"
                    .into(),
            );
        }
    }
    Ok(())
}

fn find_one(root: &Path, predicate: impl Fn(&Path) -> bool) -> Result<PathBuf> {
    let mut found = None;
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry?;
        if entry.file_type().is_file()
            && predicate(entry.path())
            && found.replace(entry.into_path()).is_some()
        {
            return Err("Multiple matching distribution entries".into());
        }
    }
    found.ok_or_else(|| "Matching distribution entry missing".into())
}

fn package_archive(root: &Path, target: &str) -> Result<PathBuf> {
    find_one(root, |path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.contains(target) && (name.ends_with(".tar.gz") || name.ends_with(".zip"))
            })
    })
}

fn executable(root: &Path, platform: &str) -> Result<PathBuf> {
    find_one(root, |path| {
        path.file_name().is_some_and(|name| {
            name == if platform == "windows" {
                "lbx.exe"
            } else {
                "lbx"
            }
        })
    })
}

fn expand_package(
    outer: &Path,
    directory: &Path,
    target: &str,
    platform: &str,
) -> Result<(PathBuf, PathBuf)> {
    let distribution = directory.join("distribution");
    private_dir(&distribution)?;
    extract_zip(outer, &distribution)?;
    let package = package_archive(&distribution, target)?;
    let extracted = directory.join("extracted");
    private_dir(&extracted)?;
    if package
        .extension()
        .is_some_and(|extension| extension == "zip")
    {
        extract_zip(&package, &extracted)?;
    } else {
        extract_tar(&package, &extracted)?;
    }
    let binary = executable(&extracted, platform)?;
    // Artifact ZIP can omit Unix mode on some CI runners; only the verified
    // packaged binary is given the user executable bit.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&binary)?.permissions().mode();
        fs::set_permissions(&binary, fs::Permissions::from_mode((mode & 0o777) | 0o100))?;
    }
    Ok((package, binary))
}

fn tree_identity(root: &Path) -> Result<BTreeMap<PathBuf, String>> {
    let mut files = BTreeMap::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        if !entry.file_type().is_file() || files.len() >= MEMBERS {
            return Err("Extracted distribution contains symlink or extra non-file data".into());
        }
        files.insert(
            entry.path().strip_prefix(root)?.into(),
            file_hash(entry.path())?,
        );
    }
    Ok(files)
}

fn selected_artifact<'a>(candidate: &'a Candidate, target: &str) -> Result<&'a Artifact> {
    let name = format!("artifacts-build-local-{target}");
    let mut matching = candidate
        .artifacts
        .iter()
        .filter(|artifact| artifact.name == name);
    let found = matching
        .next()
        .ok_or("Candidate has no artifact for this host")?;
    if matching.next().is_some() {
        return Err("Candidate platform artifact is ambiguous".into());
    }
    Ok(found)
}

fn prepare_local(
    candidate: &Candidate,
    directory: &Path,
    artifact: &Artifact,
    platform: &str,
    target: &str,
) -> Result<Identity> {
    let outer = directory.join("artifact.zip");
    if format!("sha256:{}", file_hash(&outer)?) != artifact.digest {
        return Err("Candidate distribution ZIP changed".into());
    }
    let (package, binary) = expand_package(&outer, directory, target, platform)?;
    Ok(Identity {
        schema: 1,
        candidate_run: candidate.run_id,
        source_sha: candidate.source_sha.clone(),
        seal_sha256: sha256(&serde_json::to_vec_pretty(candidate)?),
        artifact_id: artifact.id,
        artifact_digest: artifact.digest.clone(),
        platform: platform.into(),
        target: target.into(),
        archive_sha256: file_hash(&package)?,
        binary_sha256: file_hash(&binary)?,
        archive_path: package.strip_prefix(directory)?.into(),
        binary_path: binary.strip_prefix(directory)?.into(),
        source_ref: candidate.source_ref.clone(),
        cli_version: candidate.cli_version.clone(),
    })
}

fn fetch(gh: &GitHub, id: u64, directory: &Path) -> Result<()> {
    let candidate = sealed_candidate(gh, id)?;
    let (platform, target) = host()?;
    let artifact = selected_artifact(&candidate, target)?;
    private_dir(directory)?;
    download(gh, artifact, &directory.join("artifact.zip"), LIMIT)?;
    let identity = prepare_local(&candidate, directory, artifact, platform, target)?;
    serde_json::to_writer_pretty(new_file(&directory.join("identity.json"))?, &identity)?;
    println!("Verified candidate {id}, {}, {target}.\nBinary SHA-256: {}\nNo executable or physical device accessed. Follow docs/profile-qualification.md in a disposable account.",
        identity.source_sha, identity.binary_sha256);
    Ok(())
}

fn verify_local(
    candidate: &Candidate,
    directory: &Path,
    identity: &Identity,
    platform: &str,
    target: &str,
) -> Result<PathBuf> {
    let artifact = selected_artifact(candidate, target)?;
    if identity.schema != 1
        || identity.candidate_run != candidate.run_id
        || identity.source_sha != candidate.source_sha
        || identity.source_ref != candidate.source_ref
        || identity.seal_sha256 != sha256(&serde_json::to_vec_pretty(candidate)?)
        || identity.cli_version != candidate.cli_version
        || identity.platform != platform
        || identity.target != target
        || identity.artifact_id != artifact.id
        || identity.artifact_digest != artifact.digest
        || format!("sha256:{}", file_hash(&directory.join("artifact.zip"))?) != artifact.digest
    {
        return Err("Local qualification identity differs from the immutable candidate".into());
    }
    // These saved relative paths use the host's path separator. Unlike raw
    // ZIP entry names, Windows backslashes here are legitimate separators.
    for path in [&identity.binary_path, &identity.archive_path] {
        if path.components().next().is_none()
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err("Invalid local artifact path".into());
        }
    }
    let binary = directory.join(&identity.binary_path);
    let package = directory.join(&identity.archive_path);
    let temp = tempfile::tempdir()?;
    let (expected_package, expected_binary) = expand_package(
        &directory.join("artifact.zip"),
        temp.path(),
        target,
        platform,
    )?;
    if identity.archive_path != expected_package.strip_prefix(temp.path())?
        || identity.binary_path != expected_binary.strip_prefix(temp.path())?
        || identity.archive_sha256 != file_hash(&package)?
        || identity.archive_sha256 != file_hash(&expected_package)?
        || identity.binary_sha256 != file_hash(&binary)?
        || identity.binary_sha256 != file_hash(&expected_binary)?
        || tree_identity(&directory.join("extracted"))?
            != tree_identity(&temp.path().join("extracted"))?
    {
        return Err("Extracted executable/package tree differs from sealed artifact".into());
    }
    Ok(binary)
}

fn verified(gh: &GitHub, directory: &Path) -> Result<(Candidate, Identity, PathBuf)> {
    let identity: Identity = serde_json::from_reader(File::open(directory.join("identity.json"))?)?;
    let candidate = sealed_candidate(gh, identity.candidate_run)?;
    let (platform, target) = host()?;
    let binary = verify_local(&candidate, directory, &identity, platform, target)?;
    Ok((candidate, identity, binary))
}

fn confirmation(message: &str, expected: &str) -> Result<()> {
    if !io::stdin().is_terminal() {
        return Err("A human-operated terminal is required".into());
    }
    eprint!("{message}\nType {expected:?}: ");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    if line.trim() != expected {
        return Err("Physical testing not confirmed".into());
    }
    Ok(())
}

fn require_test_arguments(args: &[String]) -> Result<()> {
    if !matches!(
        args.first().map(String::as_str),
        Some("vault" | "session" | "proof.lbox")
    ) {
        return Err(
            "Qualification wrapper accepts only disposable vault/session/proof.lbox commands"
                .into(),
        );
    }
    let denied = [
        "--system",
        "--machine",
        "--vault-dir",
        "--vault",
        "--password-file",
        "--profile-stdin",
        "--password",
        "--key-file",
    ];
    for arg in args {
        if denied.contains(&arg.split('=').next().unwrap_or(""))
            || arg.contains([':', '\\'])
            || Path::new(arg).is_absolute()
            || Path::new(arg)
                .components()
                .any(|part| part == Component::ParentDir)
        {
            return Err(
                "External credential, machine override, or nonrelative path refused".into(),
            );
        }
    }
    Ok(())
}

fn ensure_stage_dir(path: &Path) -> Result<()> {
    if path.is_symlink() {
        return Err("Isolated test state must not be a symlink".into());
    }
    if !path.exists() {
        private_dir(path)?;
    } else if !path.is_dir() {
        return Err("Isolated test state is not a directory".into());
    }
    Ok(())
}

fn allowed_test_environment(key: &std::ffi::OsStr) -> bool {
    let key = key.to_string_lossy().to_ascii_uppercase();
    // The verified executable needs only OS/desktop/locale variables in the
    // clean account. In particular do not forward the GitHub reader's token,
    // cloud credentials, SSH agent socket, LD/DYLD overrides or fixture hooks.
    key.starts_with("LC_")
        || matches!(
            key.as_str(),
            "PATH"
                | "HOME"
                | "USER"
                | "LOGNAME"
                | "SHELL"
                | "TERM"
                | "COLORTERM"
                | "LANG"
                | "LANGUAGE"
                | "TZ"
                | "TMPDIR"
                | "TMP"
                | "TEMP"
                | "XDG_RUNTIME_DIR"
                | "XDG_SESSION_TYPE"
                | "XDG_CURRENT_DESKTOP"
                | "XDG_DATA_HOME"
                | "XDG_DATA_DIRS"
                | "XDG_CONFIG_HOME"
                | "XDG_CONFIG_DIRS"
                | "XDG_CACHE_HOME"
                | "DBUS_SESSION_BUS_ADDRESS"
                | "DISPLAY"
                | "WAYLAND_DISPLAY"
                | "XAUTHORITY"
                | "SYSTEMROOT"
                | "WINDIR"
                | "USERPROFILE"
                | "LOCALAPPDATA"
                | "APPDATA"
                | "PROGRAMDATA"
                | "COMSPEC"
                | "PATHEXT"
                | "USERNAME"
                | "HOMEDRIVE"
                | "HOMEPATH"
                | "OS"
                | "SESSIONNAME"
                | "NUMBER_OF_PROCESSORS"
                | "__CF_USER_TEXT_ENCODING"
        )
}

fn run_cli(gh: &GitHub, directory: &Path, stage: Stage, args: &[String]) -> Result<()> {
    require_test_arguments(args)?;
    confirmation(
        "Use only a disposable OS account, disposable security keys and synthetic data. Do not proceed with a production key, Vault or recovery material.",
        "DISPOSABLE",
    )?;
    // Confirm intent before checking actual executable bytes; re-verification
    // is as close as possible to invocation in the trusted disposable account.
    let (_, _, binary) = verified(gh, directory)?;
    let stage_dir = directory.join(stage.name());
    ensure_stage_dir(&stage_dir)?;
    ensure_stage_dir(&stage_dir.join("vault"))?;
    ensure_stage_dir(&stage_dir.join("agent"))?;
    let mut command = Command::new(binary);
    command.current_dir(&stage_dir).args(args).env_clear();
    // No inherited Vault password, machine credentials, or simulation
    // overrides. Physical PIN and recovery prompts remain entirely with lbx.
    command.envs(std::env::vars_os().filter(|(key, _)| allowed_test_environment(key)));
    command
        .env("LOCKBOX_VAULT_DIR", stage_dir.join("vault"))
        .env("LOCKBOX_SESSION_AGENT_DIR", stage_dir.join("agent"))
        .env("LOCKBOX_SESSION_AGENT_LOG", stage_dir.join("agent.log"))
        .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled");
    let mut child = command.spawn()?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(format!(
                    "Test CLI returned {status}; inspect the expected outcome before continuing"
                )
                .into());
            }
            return Ok(());
        }
        if started.elapsed() > Duration::from_secs(300) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(
                "Physical command exceeded five minutes; test failed. Do not retry blindly.".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

const CHECK_TEXT: [&str; 14] = [
    "Primary and spare each verified with the other physically disconnected",
    "PIN verification and device touch observed independently; no PIN or raw transcript retained",
    "Both plugged in: explicitly named authenticator selected; no credential mix-up",
    "Intended sole signing owner/recipient verified; fresh reads and signed writes require approval; synthetic bytes match",
    "Desktop denial and expiry fail within a bound, with no successful operation",
    "Unplug before touch / leave wrong key connected, then reconnect and verify",
    "No desktop/unavailable or explicitly unsupported provider refuses without changing Profile",
    "No automatic PIN submission to another key; never deliberately block a physical key",
    "Device list and synthetic archive bytes unchanged after failed enrollment/read/write",
    "Two simultaneous requests, one cancellation, no crossover",
    "Screen lock, suspend and test agent restart do not grant or replay approval",
    "Separate clean test host/account, original devices absent: backup/passphrase alone cannot unlock; wrong code refused unchanged",
    "Valid offline code enrolls replacement; public identity and file bytes preserved; new signed update works in fresh process",
    "Old code fails on recovered Vault; separate original backup control still accepts old code",
];

fn capture_metadata(prompt: &str) -> Result<String> {
    eprint!("{prompt}: ");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let value = line.trim().to_owned();
    if !metadata(&value) {
        return Err("Missing or overlong non-secret device metadata".into());
    }
    Ok(value)
}

fn expect_file(path: &Path) -> Result<()> {
    if path.is_symlink() || !path.is_file() {
        return Err(format!("Required disposable test file missing: {}", path.display()).into());
    }
    Ok(())
}

fn equal_test_data(
    directory: &Path,
    expected: &str,
    observed: &str,
    proof: Option<&[u8]>,
) -> Result<()> {
    let expected = directory.join(expected);
    let observed = directory.join(observed);
    expect_file(&expected)?;
    expect_file(&observed)?;
    if fs::metadata(&expected)?.len() == 0
        || file_hash(&expected)? != file_hash(&observed)?
        || proof.is_some_and(|proof| {
            fs::metadata(&expected).map_or(true, |m| m.len() != proof.len() as u64)
                || fs::read(&expected).map_or(true, |data| data != proof)
        })
    {
        return Err("Synthetic evidence or public identity differs".into());
    }
    Ok(())
}

fn record(gh: &GitHub, directory: &Path, stage: Stage, output: &Path) -> Result<()> {
    let (_, identity, _) = verified(gh, directory)?;
    let stage_dir = directory.join(stage.name());
    if stage_dir.is_symlink() || !stage_dir.is_dir() {
        return Err("Missing private test stage or stage is a symlink".into());
    }
    equal_test_data(&stage_dir, "proof", "readback", Some(PROOF))?;
    expect_file(&stage_dir.join("portable.backup"))?;
    expect_file(&stage_dir.join("proof.lbox"))?;
    let indices = match stage {
        Stage::Device => {
            expect_file(&stage_dir.join("before.pub"))?;
            0..11
        }
        Stage::Recovery => {
            equal_test_data(&stage_dir, "before.pub", "after.pub", None)?;
            equal_test_data(
                &stage_dir,
                "second-proof",
                "second-readback",
                Some(SECOND_PROOF),
            )?;
            expect_file(&directory.join("historical-control/vault/local-vault.lbox"))?;
            11..CHECKS.len()
        }
        Stage::HistoricalControl => {
            return Err("Record the control as part of the recovery checklist".into())
        }
    };
    confirmation("Record only actually observed physical results. No PINs, recovery codes, serial numbers, usernames or transcripts.", "PHYSICAL")?;
    let mut checks = BTreeMap::new();
    for index in indices {
        confirmation(CHECK_TEXT[index], "PASS")?;
        checks.insert(CHECKS[index], true);
    }
    let mut result = identity.report_base();
    result["checks"] = json!(checks);
    result["stage"] = json!(stage.name());
    result["os_build"] = json!(capture_metadata("OS build/revision (no hostname)")?);
    match stage {
        Stage::Device => {
            result["provider"] = json!(if identity.platform == "windows" {
                "Windows WebAuthn"
            } else {
                "USB CTAP2"
            });
            result["primary_model"] = json!(capture_metadata("Primary disposable device model")?);
            result["primary_firmware"] = json!(capture_metadata("Primary device firmware")?);
            result["spare_model"] = json!(capture_metadata("Spare disposable device model")?);
            result["spare_firmware"] = json!(capture_metadata("Spare device firmware")?);
            result["verification_policy"] = json!("PIN and touch");
        }
        Stage::Recovery => {
            result["replacement_model"] =
                json!(capture_metadata("Replacement disposable device model")?);
            result["replacement_firmware"] =
                json!(capture_metadata("Replacement device firmware")?);
        }
        Stage::HistoricalControl => unreachable!(),
    }
    serde_json::to_writer(new_file(output)?, &result)?;
    println!(
        "Retained non-secret {} checklist: {}",
        stage.name(),
        output.display()
    );
    Ok(())
}

fn combine_reports(
    identity: &Identity,
    candidate: &Candidate,
    device: &Value,
    recovery: &Value,
) -> Result<Vec<u8>> {
    let base = identity.report_base();
    for (report, stage, checks) in [
        (device, "device", &CHECKS[..11]),
        (recovery, "recovery", &CHECKS[11..]),
    ] {
        if report["stage"] != stage
            || base
                .as_object()
                .ok_or("Missing identity fields")?
                .iter()
                .any(|(key, value)| &report[key] != value)
            || report["checks"]
                != json!(checks
                    .iter()
                    .map(|key| (*key, true))
                    .collect::<BTreeMap<_, _>>())
        {
            return Err(
                "Stage evidence mismatches exact candidate or contains incomplete checks".into(),
            );
        }
    }
    let mut report = base;
    report["checks"] = json!(CHECKS
        .iter()
        .map(|key| (*key, true))
        .collect::<BTreeMap<_, _>>());
    report["os_build"] = json!(format!(
        "{}; recovery: {}",
        device["os_build"].as_str().ok_or("Missing device OS")?,
        recovery["os_build"].as_str().ok_or("Missing recovery OS")?
    ));
    for key in [
        "provider",
        "primary_model",
        "primary_firmware",
        "spare_model",
        "spare_firmware",
        "verification_policy",
    ] {
        report[key] = device[key].clone();
    }
    for key in ["replacement_model", "replacement_firmware"] {
        report[key] = recovery[key].clone();
    }
    let bytes = serde_json::to_vec(&report)?;
    validate_report(&bytes, candidate)?;
    Ok(bytes)
}

fn combine(
    gh: &GitHub,
    directory: &Path,
    device: &Path,
    recovery: &Path,
    output: &Path,
) -> Result<()> {
    let (candidate, identity, _) = verified(gh, directory)?;
    let bytes = combine_reports(
        &identity,
        &candidate,
        &serde_json::from_reader(File::open(device)?)?,
        &serde_json::from_reader(File::open(recovery)?)?,
    )?;
    let name = output
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Report needs a file name")?;
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        || !identity
            .source_ref
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/_.-".contains(&byte))
    {
        return Err("Report filename or candidate ref is not safe for the copyable command".into());
    }
    new_file(output)?.write_all(&bytes)?;
    println!("Report: {}\nSHA-256: {}\nSubmit with your own authenticated GitHub account from the report's directory:", output.display(),sha256(&bytes));
    println!("  gh workflow run {WORKFLOW} --repo {REPO} --ref {} -f candidate={} -f platform={} -F \"report=@{}\"", identity.source_ref, identity.candidate_run, identity.platform, name);
    println!(
        "Required manual approval comment: QUALIFY {}\nNo report submitted and no approval made.",
        sha256(&bytes)
    );
    Ok(())
}

pub(crate) fn run(command: Operator) -> Result<()> {
    let gh = github()?;
    match command {
        Operator::Fetch {
            candidate,
            directory,
        } => fetch(&gh, candidate, &directory),
        Operator::Run {
            directory,
            stage,
            args,
        } => run_cli(&gh, &directory.canonicalize()?, stage, &args),
        Operator::Record {
            directory,
            stage,
            output,
        } => record(&gh, &directory.canonicalize()?, stage, &output),
        Operator::Combine {
            directory,
            device,
            recovery,
            output,
        } => combine(&gh, &directory.canonicalize()?, &device, &recovery, &output),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_artifact_reader_credentials_are_not_forwarded_to_test_cli() {
        for key in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "SSH_AUTH_SOCK",
            "LD_PRELOAD",
            "DYLD_LIBRARY_PATH",
            "LOCKBOX_PASSWORD",
            "REVAULT_TEST_HARDWARE_ARGS",
            "LOCKBOX_VAULT_DIR",
            "CREDENTIALS_DIRECTORY",
        ] {
            assert!(
                !allowed_test_environment(std::ffi::OsStr::new(key)),
                "{key}"
            );
        }
        for key in [
            "PATH",
            "DISPLAY",
            "DBUS_SESSION_BUS_ADDRESS",
            "SYSTEMROOT",
            "LOCALAPPDATA",
            "LC_ALL",
        ] {
            assert!(allowed_test_environment(std::ffi::OsStr::new(key)), "{key}");
        }
    }

    #[test]
    fn unsafe_paths_and_production_overrides_are_refused() {
        let dir = Path::new("test");
        for path in [
            "../escape",
            "C:/host",
            "one\\two",
            "/abs",
            "test/NUL.txt",
            "test/end.",
        ] {
            assert!(destination(dir, Path::new(path)).is_err(), "{path}");
        }
        for args in [
            vec!["vault", "create", "--system"],
            vec!["proof.lbox", "add", "../secret"],
            vec!["vault", "profiles", "demo", "verify", "--profile-stdin"],
            vec!["proof.lbox", "open", "--password-file=secret"],
        ] {
            assert!(require_test_arguments(
                &args.into_iter().map(String::from).collect::<Vec<_>>()
            )
            .is_err());
        }
        assert!(require_test_arguments(&[
            "proof.lbox".into(),
            "add".into(),
            "proof".into(),
            "--profile".into(),
            "demo".into()
        ])
        .is_ok());
    }

    #[test]
    fn sealed_distribution_detects_tampering_even_if_local_identity_edited() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let target = "x86_64-unknown-linux-gnu";
        let mut inner = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        inner
            .start_file("package/lbx", zip::write::SimpleFileOptions::default())
            .unwrap();
        inner.write_all(b"not a real executable").unwrap();
        let mut outer = zip::ZipWriter::new(new_file(&root.join("artifact.zip")).unwrap());
        outer
            .start_file(
                format!("revault_cli-{target}.zip"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        outer
            .write_all(&inner.finish().unwrap().into_inner())
            .unwrap();
        outer.finish().unwrap();
        let artifact = Artifact {
            id: 1,
            name: format!("artifacts-build-local-{target}"),
            digest: format!("sha256:{}", file_hash(&root.join("artifact.zip")).unwrap()),
        };
        let candidate = Candidate {
            schema: 1,
            repository: REPO.into(),
            run_id: 42,
            source_sha: "a".repeat(40),
            source_ref: "release-candidates/test".into(),
            scope: Scope::Cli,
            cli_version: "0.7.0".into(),
            bindings_version: String::new(),
            artifacts: vec![artifact],
        };
        let mut identity =
            prepare_local(&candidate, root, &candidate.artifacts[0], "linux", target).unwrap();
        let binary = verify_local(&candidate, root, &identity, "linux", target).unwrap();
        let extra = binary.parent().unwrap().join("injected-library");
        fs::write(&extra, b"tampered sibling").unwrap();
        assert!(verify_local(&candidate, root, &identity, "linux", target).is_err());
        fs::remove_file(extra).unwrap();
        fs::write(&binary, b"tampered").unwrap();
        identity.binary_sha256 = file_hash(&binary).unwrap();
        assert!(verify_local(&candidate, root, &identity, "linux", target).is_err());
    }

    #[test]
    fn combining_requires_both_stages_for_exact_candidate_and_every_check() {
        let candidate = Candidate {
            schema: 1,
            repository: REPO.into(),
            run_id: 42,
            source_sha: "a".repeat(40),
            source_ref: "release-candidates/test".into(),
            scope: Scope::Cli,
            cli_version: "0.7.0".into(),
            bindings_version: String::new(),
            artifacts: vec![Artifact {
                id: 7,
                name: "artifacts-build-local-x86_64-unknown-linux-gnu".into(),
                digest: format!("sha256:{}", "b".repeat(64)),
            }],
        };
        let identity = Identity {
            schema: 1,
            candidate_run: 42,
            source_sha: candidate.source_sha.clone(),
            seal_sha256: sha256(&serde_json::to_vec_pretty(&candidate).unwrap()),
            artifact_id: 7,
            artifact_digest: candidate.artifacts[0].digest.clone(),
            platform: "linux".into(),
            target: "x86_64-unknown-linux-gnu".into(),
            archive_sha256: "c".repeat(64),
            binary_sha256: "d".repeat(64),
            archive_path: "archive".into(),
            binary_path: "lbx".into(),
            source_ref: candidate.source_ref.clone(),
            cli_version: candidate.cli_version.clone(),
        };
        let mut device = identity.report_base();
        device["stage"] = json!("device");
        device["checks"] = json!(CHECKS[..11]
            .iter()
            .map(|key| (*key, true))
            .collect::<BTreeMap<_, _>>());
        for (key, value) in [
            ("os_build", "Linux test"),
            ("provider", "USB CTAP2"),
            ("primary_model", "A"),
            ("primary_firmware", "1"),
            ("spare_model", "B"),
            ("spare_firmware", "2"),
            ("verification_policy", "PIN and touch"),
        ] {
            device[key] = json!(value);
        }
        let mut recovery = identity.report_base();
        recovery["stage"] = json!("recovery");
        recovery["os_build"] = json!("Linux clean account");
        recovery["replacement_model"] = json!("C");
        recovery["replacement_firmware"] = json!("3");
        recovery["checks"] = json!(CHECKS[11..]
            .iter()
            .map(|key| (*key, true))
            .collect::<BTreeMap<_, _>>());
        assert!(combine_reports(&identity, &candidate, &device, &recovery).is_ok());
        let mut wrong = recovery.clone();
        wrong["candidate_run"] = json!(43);
        assert!(combine_reports(&identity, &candidate, &device, &wrong).is_err());
        let mut failed = recovery.clone();
        failed["checks"][CHECKS[11]] = json!(false);
        assert!(combine_reports(&identity, &candidate, &device, &failed).is_err());
        recovery["checks"]
            .as_object_mut()
            .unwrap()
            .remove(CHECKS[11]);
        assert!(combine_reports(&identity, &candidate, &device, &recovery).is_err());
    }

    #[test]
    fn zip_traversal_refused_before_writing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut zip = zip::ZipWriter::new(new_file(&root.join("unsafe.zip")).unwrap());
        zip.start_file("../escape", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"no").unwrap();
        zip.finish().unwrap();
        private_dir(&root.join("out")).unwrap();
        assert!(extract_zip(&root.join("unsafe.zip"), &root.join("out")).is_err());
        assert!(!root.join("escape").exists());
    }
}
