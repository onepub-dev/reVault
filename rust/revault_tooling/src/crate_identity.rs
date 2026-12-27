//! Fail closed when a release would reuse an immutable crates.io version with
//! different packaged source. Do not compare git revisions or working-tree
//! file lists: Cargo's actual .crate archive is the publication input.
use crate::{release_candidate::Scope, Result};
use clap::Args;
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Cursor, Read},
    path::{Component, Path, PathBuf},
    process::Command,
};

#[derive(Args)]
pub struct Verify {
    #[arg(long, value_enum)]
    scope: Scope,
    #[arg(long, default_value = "")]
    bindings_version: String,
    #[arg(long, default_value = ".")]
    repository: PathBuf,
    #[arg(long)]
    report: PathBuf,
}

#[derive(Clone, Debug)]
pub(crate) struct Package {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) manifest: PathBuf,
}
impl Package {
    pub(crate) fn from_manifest(manifest: PathBuf) -> Result<Self> {
        let manifest = manifest.canonicalize()?;
        let doc = fs::read_to_string(&manifest)?.parse::<toml_edit::DocumentMut>()?;
        let name = doc["package"]["name"]
            .as_str()
            .ok_or("Missing package name")?
            .to_owned();
        let version = doc["package"]["version"]
            .as_str()
            .ok_or("Missing package version")?
            .to_owned();
        validate_identity(&name, &version)?;
        Ok(Self {
            name,
            version,
            manifest,
        })
    }
    fn label(&self) -> String {
        format!("{}@{}", self.name, self.version)
    }
    fn directory_name(&self) -> String {
        format!("{}-{}", self.name, self.version)
    }
}

fn validate_identity(name: &str, version: &str) -> Result {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
    {
        return Err(format!("Invalid public crate name: {name}").into());
    }
    semver::Version::parse(version)?;
    Ok(())
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub(crate) struct RegistryVersion {
    pub(crate) checksum: String,
}

#[derive(Deserialize)]
struct IndexEntry {
    name: String,
    vers: String,
    cksum: String,
    yanked: bool,
}

/// Absence is a successful index response with no matching version, or an
/// explicit 404 for the crate. Network/auth/proxy/malformed-index errors are
/// not absence. Crates.io is the authority, not `cargo info` or a local cache.
pub(crate) fn lookup(package: &Package) -> Result<Option<RegistryVersion>> {
    let name = &package.name;
    let path = match name.len() {
        1 => format!("1/{name}"),
        2 => format!("2/{name}"),
        3 => format!("3/{}/{name}", &name[..1]),
        _ => format!("{}/{}/{name}", &name[..2], &name[2..4]),
    };
    let url = format!("https://index.crates.io/{path}");
    let response = match ureq::get(&url).call() {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Cannot verify crates.io identity for {}: {error}",
                package.label()
            )
            .into())
        }
    };
    parse_index(
        &response.into_body().read_to_string()?,
        name,
        &package.version,
    )
}
fn parse_index(index: &str, name: &str, version: &str) -> Result<Option<RegistryVersion>> {
    let mut found = None;
    for line in index.lines() {
        let row: IndexEntry = serde_json::from_str(line)?;
        if row.name != name
            || row.cksum.len() != 64
            || !row.cksum.bytes().all(|x| x.is_ascii_hexdigit())
        {
            return Err(format!("Invalid registry index entry for {name}").into());
        }
        if row.vers != version {
            continue;
        }
        if row.yanked {
            return Err(format!("Cannot reuse yanked crate {name}@{version}").into());
        }
        if found
            .replace(RegistryVersion {
                checksum: row.cksum,
            })
            .is_some()
        {
            return Err(format!("Duplicate registry version {name}@{version}").into());
        }
    }
    if index.trim().is_empty() {
        return Err(format!("Empty registry response for {name}").into());
    }
    Ok(found)
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn verified_public_archive(package: &Package, version: &RegistryVersion) -> Result<Vec<u8>> {
    let url = format!(
        "https://static.crates.io/crates/{}/{}.crate",
        package.name,
        package.directory_name()
    );
    let mut response = ureq::get(&url).call()?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(128 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 128 * 1024 * 1024 || digest(&bytes) != version.checksum {
        return Err(format!(
            "Public archive checksum mismatch or oversized archive for {}",
            package.label()
        )
        .into());
    }
    Ok(bytes)
}

/// The generated VCS revision is provenance, not source. Cargo.lock generated
/// for library dependencies is not a consumer lock; resolve their registry
/// graph independently. The frozen exporters are *installed from their exact
/// published lock* by verify-migration-exporters, never rebuilt from the local
/// regenerated lock. Other executable packages must retain the packaged lock.
fn generated_metadata(package: &Package, path: &str) -> bool {
    path == ".cargo_vcs_info.json"
        || (path == "Cargo.lock"
            && (matches!(
                package.name.as_str(),
                "revault_secure_memory"
                    | "revault_authenticator"
                    | "revault_lockbox_api"
                    | "revault_publish_protocol"
                    | "revault_vault_api"
                    | "revault_migration"
                    | "revault_migration_format"
                    | "revault_bindings"
                    | "revault_wasm_bindings"
                    | "revault-api"
            ) || package.name.starts_with("revault_migrate_")))
}

#[derive(Debug, Eq, PartialEq)]
struct Entry {
    digest: String,
    executable: bool,
}

fn visit_archive(
    bytes: &[u8],
    package: &Package,
    mut visit: impl FnMut(&str, u32, &[u8]) -> Result,
) -> Result {
    let mut tar = tar::Archive::new(GzDecoder::new(Cursor::new(bytes)));
    let mut seen = BTreeSet::new();
    let mut total = 0u64;
    let prefix = package.directory_name();
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Some(relative) = path.strip_prefix(&prefix).ok() else {
            return Err("Crate archive root differs from package identity".into());
        };
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err("Unsafe path in crate archive".into());
        }
        if entry.header().entry_type().is_dir() {
            continue;
        }
        if !entry.header().entry_type().is_file() {
            return Err("Unexpected link or special entry in crate archive".into());
        }
        let path = relative.to_str().ok_or("Non-UTF-8 crate path")?;
        if path.is_empty() || !seen.insert(path.to_owned()) {
            return Err("Duplicate or empty crate file path".into());
        }
        total = total
            .checked_add(entry.size())
            .ok_or("Crate size overflow")?;
        if total > 512 * 1024 * 1024 {
            return Err("Crate archive exceeds verification limit".into());
        }
        let mut body = Vec::new();
        entry.read_to_end(&mut body)?;
        visit(path, entry.header().mode()?, &body)?;
    }
    if !seen.contains("Cargo.toml") || !seen.contains("Cargo.toml.orig") {
        return Err("Cargo package manifests missing from archive".into());
    }
    Ok(())
}
fn manifest(bytes: &[u8], package: &Package) -> Result<BTreeMap<String, Entry>> {
    let mut entries = BTreeMap::new();
    visit_archive(bytes, package, |path, mode, data| {
        if !generated_metadata(package, path) {
            entries.insert(
                path.to_owned(),
                Entry {
                    digest: digest(data),
                    executable: cfg!(unix) && mode & 0o111 != 0,
                },
            );
        }
        Ok(())
    })?;
    Ok(entries)
}
fn compare_archives(package: &Package, candidate: &[u8], public: &[u8]) -> Result {
    let a = manifest(candidate, package)?;
    let b = manifest(public, package)?;
    let changed: BTreeSet<_> = a
        .keys()
        .chain(b.keys())
        .filter(|key| a.get(*key) != b.get(*key))
        .collect();
    if !changed.is_empty() {
        let paths = changed
            .iter()
            .take(15)
            .map(|path| path.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("Cannot reuse {}: {} packaged file(s) differ from crates.io ({paths}). Bump its version and dependent requirements, or restore the exact public source; never publish changed bytes under an existing version.", package.label(), changed.len()).into());
    }
    Ok(())
}

pub(crate) fn append_patches(command: &mut Command, packages: &[Package]) -> Result {
    for dependency in packages {
        let path = dependency
            .manifest
            .parent()
            .ok_or("Missing manifest parent")?;
        command.arg("--config").arg(format!(
            "patch.crates-io.{}.path={}",
            dependency.name,
            toml_edit::Value::from(path.to_string_lossy().into_owned())
        ));
    }
    Ok(())
}

pub(crate) fn package_archive(
    package: &Package,
    work: &Path,
    patches: &[Package],
) -> Result<PathBuf> {
    fs::create_dir_all(work)?;
    let work = work.canonicalize()?;
    let archive = work
        .join("package")
        .join(format!("{}.crate", package.directory_name()));
    if archive.exists() {
        fs::remove_file(&archive)?;
    }
    let mut command = Command::new("cargo");
    append_patches(&mut command, patches)?;
    let result = command
        .args(["package", "--allow-dirty", "--no-verify", "--manifest-path"])
        .arg(&package.manifest)
        .arg("--target-dir")
        .arg(&work)
        .current_dir(
            package
                .manifest
                .parent()
                .ok_or("Missing package directory")?,
        )
        .status()?;
    if !result.success() {
        return Err(format!("Could not package {} for actual archive identity verification; check its version and dependency requirements", package.label()).into());
    }
    if !archive.is_file() {
        return Err(format!("Cargo did not produce {}", archive.display()).into());
    }
    Ok(archive)
}

/// Verify an already-existing registry package, from its actual candidate
/// archive and index-verified public archive. Fresh target directory prevents a
/// stale package result even after an interrupted earlier check.
pub(crate) fn verify_reused(package: &Package, registry: &RegistryVersion) -> Result<String> {
    let target = tempfile::tempdir()?;
    let candidate = fs::read(package_archive(package, target.path(), &[])?)?;
    let public = verified_public_archive(package, registry)?;
    compare_archives(package, &candidate, &public)?;
    println!(
        "Verified reusable {} ({})",
        package.label(),
        registry.checksum
    );
    Ok(digest(&candidate))
}

/// Unpack a Cargo-produced archive, so path dependencies are the *normalized*
/// registry manifest, not workspace paths that accidentally bypass the registry.
pub(crate) fn unpack_candidate(
    package: &Package,
    archive: &Path,
    destination: &Path,
) -> Result<Package> {
    let directory = destination.join(package.directory_name());
    fs::create_dir(&directory)?;
    visit_archive(&fs::read(archive)?, package, |path, mode, data| {
        let output = directory.join(path);
        fs::create_dir_all(output.parent().ok_or("Missing archive entry parent")?)?;
        fs::write(&output, data)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&output, fs::Permissions::from_mode(mode & 0o777))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    })?;
    let normalized = Package::from_manifest(directory.join("Cargo.toml"))?;
    let document = fs::read_to_string(&normalized.manifest)?.parse::<toml_edit::DocumentMut>()?;
    let mut tables = vec![document.as_table()];
    if let Some(targets) = document.get("target").and_then(toml_edit::Item::as_table) {
        tables.extend(targets.iter().filter_map(|(_, target)| target.as_table()));
    }
    for table in tables {
        for kind in ["dependencies", "build-dependencies", "dev-dependencies"] {
            if let Some(deps) = table.get(kind).and_then(toml_edit::Item::as_table) {
                for (name, dependency) in deps {
                    if dependency.get("path").is_some() {
                        return Err(format!(
                            "Normalized package {} retained a path dependency {name}",
                            normalized.label()
                        )
                        .into());
                    }
                }
            }
        }
    }
    Ok(normalized)
}

/// Verify that a resolved lock's reused versions come from crates.io with the
/// published checksums, never a candidate path patch; require every expected
/// dependency to be present. New, not-yet-published versions are path patches.
pub(crate) fn verify_consumer_lock(
    lock: &Path,
    expected: &[(Package, Option<RegistryVersion>)],
) -> Result {
    let doc = fs::read_to_string(lock)?.parse::<toml_edit::DocumentMut>()?;
    let rows = doc["package"]
        .as_array_of_tables()
        .ok_or("Consumer has no resolved packages")?;
    for (package, registry) in expected {
        let matches = rows
            .iter()
            .filter(|row| {
                row.get("name").and_then(toml_edit::Item::as_str) == Some(package.name.as_str())
                    && row.get("version").and_then(toml_edit::Item::as_str)
                        == Some(package.version.as_str())
            })
            .collect::<Vec<_>>();
        // The Rust facade does not enable Vault's optional hardware-authenticator
        // feature. Its package is still checked by the early identity gate. If
        // any version of it is selected, do not excuse a different resolution.
        if matches.is_empty()
            && package.name == "revault_authenticator"
            && !rows.iter().any(|row| {
                row.get("name").and_then(toml_edit::Item::as_str) == Some(package.name.as_str())
            })
        {
            println!(
                "{} is not enabled in the default Rust facade graph",
                package.label()
            );
            continue;
        }
        let same_name = rows
            .iter()
            .filter(|row| {
                row.get("name").and_then(toml_edit::Item::as_str) == Some(package.name.as_str())
            })
            .count();
        if matches.len() != 1 || same_name != 1 {
            return Err(format!("Consumer did not resolve exactly one {}", package.label()).into());
        }
        let row = matches[0];
        let source = row.get("source").and_then(toml_edit::Item::as_str);
        let checksum = row.get("checksum").and_then(toml_edit::Item::as_str);
        if let Some(public) = registry {
            if source != Some("registry+https://github.com/rust-lang/crates.io-index")
                || checksum != Some(public.checksum.as_str())
            {
                return Err(format!(
                    "Consumer substituted or changed reused registry package {}",
                    package.label()
                )
                .into());
            }
        } else if source.is_some() || checksum.is_some() {
            return Err(format!(
                "Consumer resolved unexpected registry source for new candidate {}",
                package.label()
            )
            .into());
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct Record {
    package: String,
    version: String,
    role: String,
    registry_checksum: Option<String>,
    candidate_archive_sha256: Option<String>,
}
#[derive(Serialize)]
struct Report {
    schema: u32,
    source_sha: String,
    scope: Scope,
    records: Vec<Record>,
    #[serde(skip_serializing_if = "Option::is_none")]
    consumer_lock: Option<String>,
}

pub(crate) fn run(args: Verify) -> Result {
    let repository = args.repository.canonicalize()?;
    let output = Command::new("git")
        .current_dir(&repository)
        .args(["rev-parse", "HEAD"])
        .output()?;
    if !output.status.success() {
        return Err("Cannot identify release verification source".into());
    }
    let source_sha = String::from_utf8(output.stdout)?.trim().to_owned();
    if !Command::new("git")
        .current_dir(&repository)
        .args(["diff", "--quiet", "HEAD", "--"])
        .status()?
        .success()
    {
        return Err(
            "Crate identity verification requires a clean tracked candidate checkout".into(),
        );
    }
    let mut records = Vec::new();
    let mut consumer_lock = None;
    let mut verify = |names: &[&str], root: &Path, role: &str| -> Result {
        for name in names {
            let package = Package::from_manifest(root.join(name).join("Cargo.toml"))?;
            let registry = lookup(&package)?;
            let candidate_archive_sha256 = registry
                .as_ref()
                .map(|v| verify_reused(&package, v))
                .transpose()?;
            records.push(Record {
                package: package.name,
                version: package.version,
                role: role.into(),
                registry_checksum: registry.map(|v| v.checksum),
                candidate_archive_sha256,
            });
        }
        Ok(())
    };
    if args.scope != Scope::Bindings {
        verify(
            crate::release::CLI_PUBLISH_PACKAGES,
            &repository.join("rust"),
            "cli",
        )?;
    }
    if args.scope != Scope::Cli {
        // Produce the same Rust publication tree as assemble-packages, including
        // documentation version substitution, without native SDK artifacts.
        let stage = tempfile::tempdir()?;
        crate::release::stage_rust_publication(&repository, stage.path(), &args.bindings_version)?;
        verify(
            crate::release::RUST_BINDING_SOURCE_PACKAGES,
            &stage.path().join("rust"),
            "bindings foundation",
        )?;
        verify(
            crate::release::BINDING_IMPLEMENTATION_PACKAGES,
            &repository.join("rust"),
            "bindings implementation",
        )?;
        verify(&["revault-api"], &stage.path().join("cargo"), "Rust facade")?;
        let graph = crate::package_conformance::prepare_rust_graph(
            &repository,
            stage.path(),
            &stage.path().join("consumer-check"),
        )?;
        consumer_lock = Some(fs::read_to_string(graph.consumer.join("Cargo.lock"))?);
    }
    fs::write(
        args.report,
        serde_json::to_vec_pretty(&Report {
            schema: 1,
            source_sha,
            scope: args.scope,
            records,
            consumer_lock,
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use tar::{Builder, Header};

    fn package(name: &str) -> Package {
        Package {
            name: name.into(),
            version: "1.0.0".into(),
            manifest: "Cargo.toml".into(),
        }
    }
    fn archive(p: &Package, extra: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut b = Builder::new(encoder);
        let mut files = BTreeMap::from([
            (
                "Cargo.toml",
                b"[package]\nname='fixture'\nversion='1.0.0'".as_slice(),
            ),
            ("Cargo.toml.orig", b"same original manifest".as_slice()),
        ]);
        files.extend(extra.iter().copied());
        for (name, data) in files {
            let mut header = Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(data.len() as u64);
            header.set_cksum();
            b.append_data(&mut header, format!("{}/{name}", p.directory_name()), data)
                .unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }
    #[test]
    fn only_packaging_metadata_can_change() {
        let p = package("revault_secure_memory");
        let published = archive(
            &p,
            &[
                ("src/lib.rs", b"pub const X: u8 = 1;"),
                ("Cargo.lock", b"generated A"),
                (".cargo_vcs_info.json", b"commit A"),
                ("build.rs", b"build script"),
            ],
        );
        let same = archive(
            &p,
            &[
                ("src/lib.rs", b"pub const X: u8 = 1;"),
                ("Cargo.lock", b"generated B"),
                (".cargo_vcs_info.json", b"commit B"),
                ("build.rs", b"build script"),
            ],
        );
        assert!(compare_archives(&p, &same, &published).is_ok());
        for (name, contents) in [
            ("src/lib.rs", b"pub const X: u8 = 2;".as_slice()),
            ("build.rs", b"different build input".as_slice()),
            ("Cargo.toml", b"[dependencies]\nextra = '1'".as_slice()),
            ("Cargo.toml.orig", b"original dependency = 2".as_slice()),
            ("new-file", b"new data".as_slice()),
        ] {
            // Construct candidate with exactly one changed or added file.
            let mut files = vec![
                ("src/lib.rs", b"pub const X: u8 = 1;".as_slice()),
                ("build.rs", b"build script".as_slice()),
                ("Cargo.lock", b"generated B".as_slice()),
            ];
            if let Some(value) = files.iter_mut().find(|(path, _)| *path == name) {
                value.1 = contents;
            } else {
                files.push((name, contents));
            }
            assert!(
                compare_archives(&p, &archive(&p, &files), &published).is_err(),
                "{name}"
            );
        }
        let binary = package("revault_cli");
        assert!(compare_archives(
            &binary,
            &archive(&binary, &[("Cargo.lock", b"A")]),
            &archive(&binary, &[("Cargo.lock", b"B")])
        )
        .is_err());
        let frozen = package("revault_migrate_v1");
        assert!(compare_archives(
            &frozen,
            &archive(&frozen, &[("Cargo.lock", b"A")]),
            &archive(&frozen, &[("Cargo.lock", b"B")])
        )
        .is_ok());
    }
    #[test]
    fn sparse_index_requires_exact_non_yanked_checksum() {
        let checksum = "a".repeat(64);
        let entry = |name: &str, ver: &str, cksum: &str, yanked: bool| {
            serde_json::json!({"name":name,"vers":ver,"cksum":cksum,"yanked":yanked}).to_string()
        };
        let index = entry("revault_secure_memory", "1.0.0", &checksum, false);
        assert_eq!(
            parse_index(&index, "revault_secure_memory", "1.0.0")
                .unwrap()
                .unwrap()
                .checksum,
            checksum
        );
        assert!(parse_index(&index, "revault_secure_memory", "2.0.0")
            .unwrap()
            .is_none());
        for bad in [
            "".into(),
            "invalid".into(),
            entry("different", "1.0.0", &checksum, false),
            entry("revault_secure_memory", "1.0.0", "bad", false),
            entry("revault_secure_memory", "1.0.0", &checksum, true),
            format!("{index}\n{index}"),
        ] {
            assert!(parse_index(&bad, "revault_secure_memory", "1.0.0").is_err());
        }
    }
    #[test]
    fn reused_dependency_must_be_registry_resolved_with_exact_checksum() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("Cargo.lock");
        let checksum = "b".repeat(64);
        let expected = [
            (
                package("revault_secure_memory"),
                Some(RegistryVersion {
                    checksum: checksum.clone(),
                }),
            ),
            (package("revault_lockbox_api"), None),
        ];
        let entry = |name: &str, ver: &str, source: Option<&str>, sum: Option<&str>| {
            format!(
                "[[package]]\nname = \"{name}\"\nversion = \"{ver}\"\n{}{}",
                source
                    .map(|v| format!("source = \"{v}\"\n"))
                    .unwrap_or_default(),
                sum.map(|v| format!("checksum = \"{v}\"\n"))
                    .unwrap_or_default()
            )
        };
        let public_source = "registry+https://github.com/rust-lang/crates.io-index";
        let new = entry("revault_lockbox_api", "1.0.0", None, None);
        let right = entry(
            "revault_secure_memory",
            "1.0.0",
            Some(public_source),
            Some(&checksum),
        );
        fs::write(&lock, format!("{right}{new}")).unwrap();
        assert!(verify_consumer_lock(&lock, &expected).is_ok());
        for wrong in [
            entry("revault_secure_memory", "1.0.0", None, None),
            entry(
                "revault_secure_memory",
                "1.0.0",
                Some(public_source),
                Some("wrong"),
            ),
            entry(
                "revault_secure_memory",
                "1.0.1",
                Some(public_source),
                Some(&checksum),
            ),
            entry(
                "revault_secure_memory",
                "1.0.0",
                Some("registry+https://other.invalid"),
                Some(&checksum),
            ),
            format!("{right}{right}"),
        ] {
            fs::write(&lock, format!("{wrong}{new}")).unwrap();
            assert!(verify_consumer_lock(&lock, &expected).is_err());
        }
        fs::write(
            &lock,
            format!(
                "{right}{}",
                entry(
                    "revault_lockbox_api",
                    "1.0.0",
                    Some(public_source),
                    Some(&checksum)
                )
            ),
        )
        .unwrap();
        assert!(verify_consumer_lock(&lock, &expected).is_err());
    }
}
