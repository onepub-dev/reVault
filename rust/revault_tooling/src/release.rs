use crate::Result;
use clap::{Args, Subcommand};
use flate2::{Compression, GzBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;
use tar::{Builder as TarBuilder, Header};
use tempfile::TempDir;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;

// Use precisely the registry and handshake accepted by the shipped CLI.
#[path = "../../revault_cli/src/commands/migration_exporters.rs"]
mod migration_exporters;

pub(crate) const NATIVE_ABI_VERSION: u32 = 3;

#[derive(Subcommand)]
pub enum ReleaseCommand {
    /// Prepare versions and run the complete CI release preflight.
    Prepare(crate::release_candidate::Prepare),
    /// Promote a successful candidate without repeating CI validation.
    Publish(crate::release_candidate::PublishSelection),
    /// Show the remembered candidate or discover candidates from CI.
    Status(crate::release_candidate::StatusSelection),
    /// Retrieve failure logs from the existing candidate or publication run.
    Logs(crate::release_candidate::Selection),
    /// Cancel the remembered or explicitly selected CI run.
    Cancel(crate::release_candidate::Selection),
    /// Run human-operated qualification against exact retained candidate binaries.
    #[command(subcommand)]
    Hardware(crate::release_candidate::hardware_gate::operator::Operator),
}

#[derive(Subcommand)]
pub enum InternalCommand {
    /// Verify immutable reused Rust registry package identities before CI qualification.
    VerifyCrateIdentity(crate::crate_identity::Verify),
    /// Install exact historical exporter dependencies from crates.io and verify their protocols.
    VerifyMigrationExporters {
        #[arg(long)]
        report: Option<PathBuf>,
        /// Retain the verified binaries under this new directory for CLI lifecycle tests.
        #[arg(long)]
        install_root: Option<PathBuf>,
    },
    /// Internal CI candidate sealing and verification.
    #[command(hide = true)]
    Candidate(crate::release_candidate::Ci),
    /// Create a deterministic native SDK archive and SHA-256 sidecar.
    PackageNative(PackageNative),
    /// Verify and expand all native archives into supported ecosystem layouts.
    StageEcosystems(StageEcosystems),
    /// Assemble publishable language package trees from a staged layout.
    AssemblePackages(AssemblePackages),
    /// Build, validate, or publish one registry-native package set.
    PublishPackage(crate::publication::PublishPackages),
    /// Promote a package tree to a Git-native distribution repository.
    PromoteGit(crate::publication::PromoteGitPackage),
    /// Verify one canonical native archive without installing it.
    VerifyArchive(VerifyArchive),
    /// Verify and install one canonical native SDK under a clean prefix.
    InstallNative(InstallNative),
    /// Assemble the accepted macOS archives into a Swift XCFramework zip.
    PackageXcframework(PackageXcframework),
}

#[derive(Args)]
pub struct PackageNative {
    #[arg(long)]
    version: String,
    #[arg(long)]
    target: String,
    #[arg(long)]
    library: PathBuf,
    #[arg(long)]
    static_library: PathBuf,
    #[arg(long)]
    go_static_library: Option<PathBuf>,
    #[arg(long)]
    output: PathBuf,
    #[arg(long, default_value = ".")]
    repository: PathBuf,
}

#[derive(Args)]
pub struct StageEcosystems {
    #[arg(long)]
    version: String,
    #[arg(long)]
    output: PathBuf,
    #[arg(long, default_value = ".")]
    repository: PathBuf,
    #[arg(required = true)]
    archives: Vec<PathBuf>,
    #[arg(long)]
    allow_partial: bool,
}

#[derive(Args)]
pub struct AssemblePackages {
    #[arg(long)]
    version: String,
    #[arg(long)]
    layout: PathBuf,
    #[arg(long, default_value = ".")]
    source: PathBuf,
    #[arg(long)]
    output: PathBuf,
    #[arg(long)]
    allow_partial: bool,
}

#[derive(Args)]
pub struct VerifyArchive {
    #[arg(long)]
    archive: PathBuf,
    #[arg(long)]
    version: Option<String>,
    #[arg(long)]
    target: Option<String>,
}

#[derive(Args)]
pub struct InstallNative {
    #[arg(long)]
    archive: PathBuf,
    #[arg(long)]
    prefix: PathBuf,
}

#[derive(Args)]
pub struct PackageXcframework {
    #[arg(long)]
    x86_64_archive: PathBuf,
    #[arg(long)]
    aarch64_archive: PathBuf,
    #[arg(long)]
    output: PathBuf,
}

#[derive(Clone, Debug)]
struct TargetRow {
    target: String,
    os: String,
    arch: String,
    rust_target: String,
    library: String,
    static_library: String,
    import_library: Option<String>,
    archive: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct NativeMetadata {
    name: String,
    version: String,
    target: String,
    os: String,
    arch: String,
    rust_target: String,
    library: String,
    abi: u32,
    wire: String,
    library_sha256: String,
    static_library: String,
    static_library_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    go_static_library: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    go_static_library_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ruby_shim: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ruby_shim_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    import_library: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    import_library_sha256: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct NativeManifest {
    version: String,
    abi: u32,
    targets: Vec<ManifestTarget>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct ManifestTarget {
    target: String,
    library: String,
    sha256: String,
    static_library: String,
    static_sha256: String,
}

pub fn run(command: ReleaseCommand) -> Result {
    match command {
        ReleaseCommand::Prepare(args) => crate::release_candidate::prepare(args),
        ReleaseCommand::Publish(args) => crate::release_candidate::publish(args),
        ReleaseCommand::Status(args) => crate::release_candidate::status(args),
        ReleaseCommand::Logs(args) => crate::release_candidate::logs(args),
        ReleaseCommand::Cancel(args) => crate::release_candidate::cancel(args),
        ReleaseCommand::Hardware(args) => {
            crate::release_candidate::hardware_gate::operator::run(args)
        }
    }
}

pub fn run_internal(command: InternalCommand) -> Result {
    match command {
        InternalCommand::VerifyCrateIdentity(args) => crate::crate_identity::run(args),
        InternalCommand::VerifyMigrationExporters {
            report,
            install_root,
        } => {
            let verification = verify_migration_exporters(Path::new("."), install_root.as_deref())?;
            if let Some(path) = report {
                fs::write(path, serde_json::to_vec_pretty(&verification)?)?;
            }
            Ok(())
        }
        InternalCommand::PackageNative(args) => package_native(args),
        InternalCommand::StageEcosystems(args) => stage_ecosystems(args),
        InternalCommand::AssemblePackages(args) => assemble_packages(args),
        InternalCommand::PublishPackage(args) => crate::publication::publish(args),
        InternalCommand::Candidate(args) => crate::release_candidate::ci(args),
        InternalCommand::PromoteGit(args) => crate::publication::promote_git(args),
        InternalCommand::VerifyArchive(args) => {
            let temporary = TempDir::new()?;
            let (_, metadata) = extract_verified(&args.archive, temporary.path())?;
            if args
                .version
                .as_ref()
                .is_some_and(|value| value != &metadata.version)
            {
                return Err(format!(
                    "archive version is {}, expected {}",
                    metadata.version,
                    args.version.unwrap()
                )
                .into());
            }
            if args
                .target
                .as_ref()
                .is_some_and(|value| value != &metadata.target)
            {
                return Err(format!(
                    "archive target is {}, expected {}",
                    metadata.target,
                    args.target.unwrap()
                )
                .into());
            }
            println!("verified {} {}", metadata.target, metadata.version);
            Ok(())
        }
        InternalCommand::InstallNative(args) => install_native(args),
        InternalCommand::PackageXcframework(args) => package_xcframework(args),
    }
}

fn package_xcframework(args: PackageXcframework) -> Result {
    let temporary = TempDir::new()?;
    let x86 = install_archive(&args.x86_64_archive, &temporary.path().join("x86_64"))?;
    let arm = install_archive(&args.aarch64_archive, &temporary.path().join("aarch64"))?;
    if x86.target != "macos-x86_64" || arm.target != "macos-aarch64" {
        return Err("XCFramework inputs must be macos-x86_64 and macos-aarch64 archives".into());
    }
    fs::create_dir_all(&args.output)?;
    let universal_library = temporary.path().join("librevault_api.a");
    run_status(
        Command::new("lipo")
            .arg("-create")
            .arg(x86.prefix.join("lib/librevault_api.a"))
            .arg(arm.prefix.join("lib/librevault_api.a"))
            .arg("-output")
            .arg(&universal_library),
    )?;
    let framework = args.output.join("RevaultC.xcframework");
    run_status(
        Command::new("xcodebuild")
            .args(["-create-xcframework", "-library"])
            .arg(&universal_library)
            .arg("-headers")
            .arg(x86.prefix.join("include"))
            .arg("-output")
            .arg(&framework),
    )?;
    let archive = args.output.join("RevaultC.xcframework.zip");
    write_zip_tree(&archive, &framework, "RevaultC.xcframework")?;
    fs::write(
        args.output.join("RevaultC.xcframework.zip.sha256"),
        format!("{}\n", sha256(&archive)?),
    )?;
    println!("{}", archive.display());
    Ok(())
}

fn install_native(args: InstallNative) -> Result {
    install_archive(&args.archive, &args.prefix).map(|_| ())
}

pub(crate) fn msvc_path(path: &Path) -> String {
    let value = path.to_string_lossy();
    if let Some(tail) = value.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{tail}")
    } else {
        value.strip_prefix(r"\\?\").unwrap_or(&value).to_owned()
    }
}

fn build_ruby_shim(repository: &Path, row: &TargetRow, output: &Path) -> Result<PathBuf> {
    let source = repository.join("bindings/ruby/native/revault_ruby_shim.c");
    let include = repository.join("rust/revault_bindings");
    let name = match row.os.as_str() {
        "linux" => "librevault_ruby_shim.so",
        "macos" => "librevault_ruby_shim.dylib",
        "windows" => "revault_ruby_shim.dll",
        value => return Err(format!("unsupported Ruby shim operating system: {value}").into()),
    };
    let destination = output.join(name);
    let mut command = if row.os == "windows" {
        let mut command = Command::new("cl.exe");
        command
            .arg("/nologo")
            .arg("/LD")
            .arg(format!("/I{}", msvc_path(&include)))
            .arg(msvc_path(&source))
            .arg("/link")
            .arg(format!("/OUT:{}", msvc_path(&destination)));
        for symbol in ruby_shim_symbols(&source)? {
            command.arg(format!("/EXPORT:{symbol}"));
        }
        command
    } else {
        let mut command = Command::new("cc");
        if row.os == "macos" {
            command.arg("-dynamiclib");
        } else {
            command.args(["-shared", "-fPIC", "-Wl,-z,defs"]);
        }
        command
            .arg(format!("-I{}", include.display()))
            .arg(&source)
            .arg("-o")
            .arg(&destination);
        command
    };
    run_status(&mut command)?;
    if !destination.is_file() {
        return Err(format!(
            "Ruby shim compiler did not create {}",
            destination.display()
        )
        .into());
    }
    Ok(destination)
}

fn ruby_shim_symbols(source: &Path) -> Result<Vec<String>> {
    let source = fs::read_to_string(source)?;
    let symbols: Vec<_> = source
        .lines()
        .filter_map(|line| {
            line.trim_start()
                .strip_prefix("void ruby_")
                .and_then(|tail| tail.split_once('('))
                .map(|(name, _)| format!("ruby_{name}"))
        })
        .collect();
    if symbols.is_empty() {
        return Err("Ruby shim has no exported functions".into());
    }
    Ok(symbols)
}

pub(crate) fn install_archive(archive: &Path, prefix: &Path) -> Result<NativeInstall> {
    let temporary = TempDir::new()?;
    let (root, metadata) = extract_verified(archive, temporary.path())?;
    copy_tree(&root, prefix)?;
    println!(
        "installed {} {} under {}",
        metadata.target,
        metadata.version,
        prefix.display()
    );
    Ok(NativeInstall {
        version: metadata.version,
        target: metadata.target,
        library: metadata.library,
        prefix: prefix.to_path_buf(),
    })
}

pub(crate) struct NativeInstall {
    pub version: String,
    pub target: String,
    pub library: String,
    pub prefix: PathBuf,
}

fn package_native(args: PackageNative) -> Result {
    let repository = args.repository.canonicalize()?;
    let rows = target_rows(&repository)?;
    let row = rows
        .get(&args.target)
        .ok_or_else(|| format!("unsupported native target: {}", args.target))?;
    let library = repository_relative(&repository, &args.library);
    let static_library = repository_relative(&repository, &args.static_library);
    require_file_name(&library, &row.library, &args.target)?;
    require_file_name(&static_library, &row.static_library, &args.target)?;
    let library = library.canonicalize()?;
    let static_library = static_library.canonicalize()?;
    let go_static_library = args
        .go_static_library
        .as_ref()
        .map(|path| repository_relative(&repository, path).canonicalize())
        .transpose()?;
    if !uses_separate_go_static_carrier(&args.target) && go_static_library.is_some() {
        return Err("--go-static-library is only valid for Windows targets".into());
    }
    if uses_separate_go_static_carrier(&args.target) && go_static_library.is_none() {
        return Err(format!(
            "Windows target {} requires --go-static-library",
            args.target
        )
        .into());
    }
    let go_static_library_name = go_static_library
        .as_ref()
        .map(|_| "librevault_api_go.a".to_string());
    let import_library = row
        .import_library
        .as_ref()
        .map(|name| library.with_file_name(name))
        .map(|path| path.canonicalize())
        .transpose()?;
    let epoch = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(315_532_800);
    let prefix = format!("revault-api-native-{}-{}", args.version, args.target);
    let temporary = TempDir::new()?;
    let ruby_shim = if row.os == "android" {
        None
    } else {
        Some(build_ruby_shim(&repository, row, temporary.path())?)
    };
    let ruby_shim_name = ruby_shim
        .as_ref()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned());
    let metadata = NativeMetadata {
        name: "revault-api-native".into(),
        version: args.version.clone(),
        target: row.target.clone(),
        os: row.os.clone(),
        arch: row.arch.clone(),
        rust_target: row.rust_target.clone(),
        library: row.library.clone(),
        abi: NATIVE_ABI_VERSION,
        wire: "FlatBuffers/25.2.10".into(),
        library_sha256: sha256(&library)?,
        static_library: row.static_library.clone(),
        static_library_sha256: sha256(&static_library)?,
        go_static_library: go_static_library_name.clone(),
        go_static_library_sha256: go_static_library
            .as_ref()
            .map(|path| sha256(path))
            .transpose()?,
        ruby_shim: ruby_shim_name.clone(),
        ruby_shim_sha256: ruby_shim.as_ref().map(|path| sha256(path)).transpose()?,
        import_library: row.import_library.clone(),
        import_library_sha256: import_library
            .as_ref()
            .map(|path| sha256(path))
            .transpose()?,
    };
    let metadata_path = temporary.path().join("metadata.json");
    write_json(&metadata_path, &metadata)?;
    let sbom_path = temporary.path().join("sbom.spdx.json");
    write_json(
        &sbom_path,
        &serde_json::json!({
            "spdxVersion": "SPDX-2.3",
            "dataLicense": "CC0-1.0",
            "SPDXID": "SPDXRef-DOCUMENT",
            "name": prefix,
            "documentNamespace": format!("https://github.com/onepub-dev/reVault/releases/{prefix}"),
            "creationInfo": {"created": "1980-01-01T00:00:00Z", "creators": ["Tool: revault-tool"]},
            "packages": [{
                "name": "revault-api-native", "SPDXID": "SPDXRef-Package-revault-api-native",
                "versionInfo": args.version, "downloadLocation": "NOASSERTION", "filesAnalyzed": false,
                "licenseConcluded": "LicenseRef-reVault-Source-Available-1.0",
                "checksums": [{"algorithm": "SHA256", "checksumValue": metadata.library_sha256}]
            }]
        }),
    )?;
    let mut files = vec![
        (library, format!("{prefix}/lib/{}", row.library)),
        (
            static_library,
            format!("{prefix}/lib/{}", row.static_library),
        ),
        (
            repository.join("rust/revault_bindings/revault_api.h"),
            format!("{prefix}/include/revault_api.h"),
        ),
        (
            repository.join("bindings/flatbuffers/revault_bindings.fbs"),
            format!("{prefix}/flatbuffers/revault_bindings.fbs"),
        ),
        (
            repository.join("rust/revault_lockbox_api/LICENSE"),
            format!("{prefix}/LICENSE"),
        ),
        (metadata_path, format!("{prefix}/metadata.json")),
        (sbom_path, format!("{prefix}/sbom.spdx.json")),
    ];
    if let (Some(source), Some(name)) = (ruby_shim, ruby_shim_name) {
        files.push((source, format!("{prefix}/lib/{name}")));
    }
    if row.os == "android" {
        let config = temporary.path().join("revault-api-config.cmake");
        fs::write(&config, concat!(
            "get_filename_component(_revault_prefix \"${CMAKE_CURRENT_LIST_DIR}/../../..\" ABSOLUTE)\n",
            "if(NOT TARGET revault-api::revault-api)\n",
            "  add_library(revault-api::revault-api SHARED IMPORTED)\n",
            "  set_target_properties(revault-api::revault-api PROPERTIES\n",
            "    IMPORTED_LOCATION \"${_revault_prefix}/lib/librevault_api.so\"\n",
            "    INTERFACE_INCLUDE_DIRECTORIES \"${_revault_prefix}/include\")\n",
            "endif()\n",
        ))?;
        files.push((
            config,
            format!("{prefix}/lib/cmake/revault-api/revault-api-config.cmake"),
        ));
        // Ship the maintained C++ facade sources with the reusable Android SDK.
        for relative in [
            "CMakeLists.txt",
            "revault_api.cpp",
            "revault_api.hpp",
            "domain_models.hpp",
            "domain_codec.hpp",
            "LICENSE",
            "README.md",
            "generated/flatbuffers/revault_bindings_generated.h",
        ] {
            files.push((
                repository.join("bindings/cpp").join(relative),
                format!("{prefix}/cpp/{relative}"),
            ));
        }
    }
    if let (Some(source), Some(name)) = (import_library, &row.import_library) {
        files.push((source, format!("{prefix}/lib/{name}")));
    }
    if let (Some(source), Some(name)) = (go_static_library, go_static_library_name) {
        files.push((source, format!("{prefix}/lib/{name}")));
    }
    fs::create_dir_all(&args.output)?;
    let suffix = if row.archive == "zip" {
        ".zip"
    } else {
        ".tar.gz"
    };
    let destination = args.output.join(format!("{prefix}{suffix}"));
    if row.archive == "zip" {
        write_zip(&destination, &files)?;
    } else {
        write_tar_gz(&destination, &files, epoch)?;
    }
    let checksum = sha256(&destination)?;
    fs::write(
        destination.with_file_name(format!(
            "{}.sha256",
            destination.file_name().unwrap().to_string_lossy()
        )),
        format!(
            "{checksum}  {}\n",
            destination.file_name().unwrap().to_string_lossy()
        ),
    )?;
    println!("{}", destination.display());
    Ok(())
}

fn stage_ecosystems(args: StageEcosystems) -> Result {
    let rows = target_rows(&args.repository.canonicalize()?)?;
    fs::create_dir_all(&args.output)?;
    let temporary = TempDir::new()?;
    let mut seen = BTreeSet::new();
    let mut manifest = Vec::new();
    for (index, archive) in args.archives.iter().enumerate() {
        let destination = temporary.path().join(index.to_string());
        let (root, metadata) = extract_verified(archive, &destination)?;
        let row = rows
            .get(&metadata.target)
            .ok_or_else(|| format!("unknown target {}", metadata.target))?;
        if metadata.version != args.version || !seen.insert(metadata.target.clone()) {
            return Err(format!(
                "invalid, duplicate, or wrong-version target: {}",
                metadata.target
            )
            .into());
        }
        let library = root.join("lib").join(&row.library);
        let static_library = root.join("lib").join(&row.static_library);
        let target = &metadata.target;
        // Android carriers serve Dart and the standalone C ABI SDK. Desktop
        // language packages are not Android runtimes (notably Java uses FFM).
        if row.os == "android" {
            copy_file(
                &library,
                &args
                    .output
                    .join("dart/lib/src/native")
                    .join(target)
                    .join(&row.library),
            )?;
            manifest.push(ManifestTarget {
                target: target.clone(),
                library: row.library.clone(),
                sha256: metadata.library_sha256,
                static_library: row.static_library.clone(),
                static_sha256: metadata.static_library_sha256,
            });
            continue;
        }
        copy_file(
            &root.join("include/revault_api.h"),
            &args.output.join("swift/include/revault_api.h"),
        )?;
        let (npm_os, npm_cpu) = npm_platform(target)?;
        let npm_root = args
            .output
            .join("npm")
            .join(format!("revault-api-native-{target}"));
        copy_file(&library, &npm_root.join("lib").join(&row.library))?;
        copy_file(&root.join("LICENSE"), &npm_root.join("LICENSE"))?;
        write_json(
            &npm_root.join("package.json"),
            &serde_json::json!({
                "name": format!("@onepub-dev/revault-api-native-{target}"), "version": args.version,
                "description": format!("reVault native runtime for {target}"),
                "license": "SEE LICENSE IN LICENSE", "repository": "github:onepub-dev/reVault",
                "os": [npm_os], "cpu": [npm_cpu], "files": ["lib", "LICENSE"]
            }),
        )?;
        copy_file(
            &library,
            &args
                .output
                .join("nuget/runtimes")
                .join(rid(target)?)
                .join("native")
                .join(&row.library),
        )?;
        copy_file(
            &library,
            &args
                .output
                .join("maven/META-INF/native")
                .join(target)
                .join(&row.library),
        )?;
        for (ecosystem, tail) in [("python", "_native"), ("ruby", "native"), ("lua", "native")] {
            copy_file(
                &library,
                &args
                    .output
                    .join(ecosystem)
                    .join(target)
                    .join(tail)
                    .join(target)
                    .join(&row.library),
            )?;
        }
        copy_file(
            &root.join("lib").join(
                metadata
                    .ruby_shim
                    .as_ref()
                    .ok_or("desktop archive missing Ruby shim")?,
            ),
            &args
                .output
                .join("ruby")
                .join(target)
                .join("native")
                .join(target)
                .join(
                    metadata
                        .ruby_shim
                        .as_ref()
                        .ok_or("desktop archive missing Ruby shim")?,
                ),
        )?;
        copy_file(
            &library,
            &args
                .output
                .join("dart/lib/src/native")
                .join(target)
                .join(&row.library),
        )?;
        copy_file(
            &library,
            &args
                .output
                .join("php/native")
                .join(target)
                .join(&row.library),
        )?;
        let (go_static_library, go_static_sha256) = if let (Some(name), Some(expected)) = (
            &metadata.go_static_library,
            &metadata.go_static_library_sha256,
        ) {
            (root.join("lib").join(name), expected.clone())
        } else {
            (
                static_library.clone(),
                metadata.static_library_sha256.clone(),
            )
        };
        let go_static_name = go_static_library
            .file_name()
            .ok_or("Go static carrier has no file name")?
            .to_string_lossy()
            .into_owned();
        copy_file(
            &go_static_library,
            &args
                .output
                .join("go/native")
                .join(target)
                .join(&go_static_name),
        )?;
        manifest.push(ManifestTarget {
            target: target.clone(),
            library: row.library.clone(),
            sha256: metadata.library_sha256,
            static_library: go_static_name,
            static_sha256: go_static_sha256,
        });
    }
    let missing: Vec<_> = rows
        .keys()
        .filter(|target| !seen.contains(*target))
        .cloned()
        .collect();
    if !args.allow_partial && !missing.is_empty() {
        return Err(format!("missing native targets: {}", missing.join(", ")).into());
    }
    manifest.sort_by(|a, b| a.target.cmp(&b.target));
    let count = manifest.len();
    write_json(
        &args.output.join("native-manifest.json"),
        &NativeManifest {
            version: args.version,
            abi: NATIVE_ABI_VERSION,
            targets: manifest,
        },
    )?;
    println!("staged {count} native targets for ecosystem packages");
    Ok(())
}

pub(crate) const RUST_BINDING_SOURCE_PACKAGES: &[&str] = &[
    "revault_authenticator",
    "revault_secure_memory",
    "revault_lockbox_api",
    "revault_publish_protocol",
    "revault_vault_api",
];

fn assemble_packages(args: AssemblePackages) -> Result {
    let source = args.source.canonicalize()?;
    let layout = args.layout.canonicalize()?;
    let bindings = source.join("bindings");
    let manifest: NativeManifest =
        serde_json::from_slice(&fs::read(layout.join("native-manifest.json"))?)?;
    let manifest_targets: BTreeSet<_> = manifest
        .targets
        .iter()
        .map(|entry| entry.target.clone())
        .collect();
    if manifest.version != args.version
        || manifest.abi != NATIVE_ABI_VERSION
        || manifest_targets.len() != manifest.targets.len()
        || (!args.allow_partial && manifest_targets != target_rows(&source)?.into_keys().collect())
        || manifest.targets.is_empty()
    {
        return Err(
            "layout must contain the requested version, ABI, and required native targets".into(),
        );
    }
    let output = &args.output;
    if output.exists() {
        fs::remove_dir_all(output)?;
    }
    fs::create_dir_all(output)?;
    copy_file(&source.join("LICENSE"), &output.join("LICENSE"))?;
    copy_tree(
        &bindings.join("javascript"),
        &output.join("npm/revault-api"),
    )?;
    copy_tree(&bindings.join("wasm"), &output.join("npm/revault-api-wasm"))?;
    copy_tree(&layout.join("npm"), &output.join("npm"))?;
    replace_release_version(&output.join("npm/revault-api/package.json"), &args.version)?;
    replace_release_version(
        &output.join("npm/revault-api-wasm/package.json"),
        &args.version,
    )?;
    require_version(&output.join("npm/revault-api/package.json"), &args.version)?;
    require_version(
        &output.join("npm/revault-api-wasm/package.json"),
        &args.version,
    )?;
    for entry in &manifest.targets {
        let target = &entry.target;
        if target.starts_with("android-") {
            continue;
        }
        let python = output.join("python").join(target);
        copy_tree(&bindings.join("python"), &python)?;
        copy_tree(
            &layout.join("python").join(target).join("_native"),
            &python.join("revault_api/_native"),
        )?;
        replace_release_version(&python.join("pyproject.toml"), &args.version)?;
        require_version(&python.join("pyproject.toml"), &args.version)?;
        for ecosystem in ["ruby", "lua"] {
            let destination = output.join(ecosystem).join(target);
            copy_tree(&bindings.join(ecosystem), &destination)?;
            copy_tree(
                &layout.join(ecosystem).join(target).join("native"),
                &destination.join("native"),
            )?;
            if ecosystem == "lua" {
                let template = find_single_file(&destination, "revault_api-", "-1.rockspec")?;
                let rockspec = destination.join(format!("revault_api-{}-1.rockspec", args.version));
                let source = replace_version_text(
                    &fs::read_to_string(&template)?,
                    &format!("{}-1", args.version),
                )?
                .replace("@NATIVE_TARGET@", target)
                .replace("@NATIVE_LIBRARY@", &entry.library);
                fs::write(&rockspec, source)?;
                if template != rockspec {
                    fs::remove_file(template)?;
                }
            } else {
                let gemspec = destination.join("revault_api.gemspec");
                let source = replace_version_text(&fs::read_to_string(&gemspec)?, &args.version)?
                    .replace("@GEM_PLATFORM@", gem_platform(target)?);
                fs::write(gemspec, source)?;
            }
        }
    }
    let java = output.join("maven/java");
    copy_tree(&bindings.join("java"), &java)?;
    copy_tree(&layout.join("maven"), &java.join("resources"))?;
    replace_release_version(&java.join("build.gradle"), &args.version)?;
    require_version(&java.join("build.gradle"), &args.version)?;
    copy_tree(&bindings.join("kotlin"), &output.join("maven/kotlin"))?;
    replace_release_version(&output.join("maven/kotlin/build.gradle.kts"), &args.version)?;
    copy_tree(&bindings.join("csharp"), &output.join("nuget"))?;
    normalize_csharp_transport_qualifiers(
        &output.join("nuget/Generated/FlatBuffers/revault_bindings_generated.cs"),
    )?;
    copy_tree(
        &layout.join("nuget/runtimes"),
        &output.join("nuget/runtimes"),
    )?;
    replace_release_version(&output.join("nuget/RevaultBindings.csproj"), &args.version)?;
    require_version(&output.join("nuget/RevaultBindings.csproj"), &args.version)?;
    copy_tree(&bindings.join("dart"), &output.join("dart"))?;
    copy_tree(&layout.join("dart/lib"), &output.join("dart/lib"))?;
    replace_release_version(&output.join("dart/pubspec.yaml"), &args.version)?;
    require_version(&output.join("dart/pubspec.yaml"), &args.version)?;
    copy_tree(&bindings.join("php"), &output.join("composer"))?;
    copy_tree(&layout.join("php/native"), &output.join("composer/native"))?;
    assemble_go(&source, &layout, output, &manifest)?;
    for (name, destination) in [
        ("swift", "swift"),
        ("c", "native-sdk/c"),
        ("cpp", "native-sdk/cpp"),
    ] {
        copy_tree(&bindings.join(name), &output.join(destination))?;
    }
    stage_rust_publication(&source, output, &args.version)?;
    copy_file(
        &layout.join("swift/include/revault_api.h"),
        &output.join("swift/CModule/revault_api.h"),
    )?;
    copy_tree(
        &bindings.join("release/package-managers"),
        &output.join("native-sdk/package-managers"),
    )?;
    copy_file(
        &source.join("rust/revault_bindings/revault_api.h"),
        &output.join("native-sdk/include/revault_api.h"),
    )?;
    copy_file(
        &layout.join("native-manifest.json"),
        &output.join("native-manifest.json"),
    )?;
    replace_documented_versions(output, &args.version)?;
    println!("assembled complete revault-api publication trees for all sixteen language APIs");
    Ok(())
}

/// Stage the exact Rust trees sent to crates.io, independently of native SDK artifacts.
pub(crate) fn stage_rust_publication(source: &Path, output: &Path, version: &str) -> Result {
    // Two foundation manifests refer to ../../LICENSE, also retained by assembly.
    copy_file(&source.join("LICENSE"), &output.join("LICENSE"))?;
    let facade = output.join("cargo/revault-api");
    copy_tree(&source.join("bindings/rust"), &facade)?;
    let cargo_manifest = facade.join("Cargo.toml");
    replace_release_version(&cargo_manifest, version)?;
    require_version(&cargo_manifest, version)?;
    replace_cargo_lock_package_version(&facade.join("Cargo.lock"), "revault-api", version)?;
    for dependency in RUST_BINDING_SOURCE_PACKAGES {
        copy_tree(
            &source.join("rust").join(dependency),
            &output.join("rust").join(dependency),
        )?;
    }
    // Apply the identical documentation substitution to the Rust trees before
    // validating their Cargo archives; the final assemble pass is idempotent.
    replace_documented_versions(&output.join("cargo"), version)?;
    replace_documented_versions(&output.join("rust"), version)?;
    Ok(())
}

fn replace_documented_versions(root: &Path, version: &str) -> Result {
    for entry in WalkDir::new(root).sort_by_file_name() {
        let entry = entry?;
        if !entry.file_type().is_file() || entry.file_name() != OsStr::new("README.md") {
            continue;
        }
        let source = fs::read_to_string(entry.path())?;
        let rewritten = replace_documented_release_regions(&source, version)
            .map_err(|error| format!("{}: {error}", entry.path().display()))?;
        if rewritten != source {
            fs::write(entry.path(), rewritten)?;
        }
    }
    Ok(())
}

fn replace_documented_release_regions(source: &str, version: &str) -> Result<String> {
    const START: &str = "<!-- revault-release-version:start -->";
    const END: &str = "<!-- revault-release-version:end -->";
    let mut remaining = source;
    let mut output = String::with_capacity(source.len());
    while let Some(start) = remaining.find(START) {
        if remaining[..start].contains(END) {
            return Err("Release version end marker has no start marker".into());
        }
        output.push_str(&remaining[..start + START.len()]);
        remaining = &remaining[start + START.len()..];
        let end = remaining
            .find(END)
            .ok_or("Unclosed release version region")?;
        if remaining[..end].contains(START) {
            return Err("Nested release version regions are not supported".into());
        }
        output.push_str(&replace_semver_triplets(&remaining[..end], version));
        output.push_str(END);
        remaining = &remaining[end + END.len()..];
    }
    if remaining.contains(END) {
        return Err("Release version end marker has no start marker".into());
    }
    output.push_str(remaining);
    Ok(output)
}

fn replace_semver_triplets(source: &str, version: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = Vec::with_capacity(source.len());
    let mut cursor = 0;
    while cursor < bytes.len() {
        let start = cursor;
        if bytes[cursor].is_ascii_digit() && (cursor == 0 || !bytes[cursor - 1].is_ascii_digit()) {
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            for _ in 0..2 {
                if cursor >= bytes.len() || bytes[cursor] != b'.' {
                    cursor = start;
                    break;
                }
                cursor += 1;
                let digits = cursor;
                while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                    cursor += 1;
                }
                if cursor == digits {
                    cursor = start;
                    break;
                }
            }
            if cursor != start
                && (cursor == bytes.len()
                    || (!bytes[cursor].is_ascii_digit() && bytes[cursor] != b'.'))
            {
                output.extend_from_slice(version.as_bytes());
                continue;
            }
        }
        cursor = start + 1;
        output.push(bytes[start]);
    }
    String::from_utf8(output).expect("rewriting UTF-8 documentation preserves UTF-8")
}

fn replace_release_version(path: &Path, version: &str) -> Result {
    let source = fs::read_to_string(path)?;
    fs::write(path, replace_version_text(&source, version)?)?;
    Ok(())
}

/// Qualify generated transport references from within the public `Revault`
/// namespace so C# resolves the namespace rather than the public type.
fn normalize_csharp_transport_qualifiers(path: &Path) -> Result {
    let source = fs::read_to_string(path)?;
    let source = source.replace(
        "global::Revault.Internal.Transport",
        "Revault.Internal.Transport",
    );
    let normalized = source
        .lines()
        .map(|line| {
            if line
                .trim_start()
                .starts_with("namespace Revault.Internal.Transport")
            {
                line.to_string()
            } else {
                line.replace(
                    "Revault.Internal.Transport",
                    "global::Revault.Internal.Transport",
                )
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    if normalized != source {
        fs::write(path, normalized)?;
    }
    Ok(())
}

fn replace_version_text(source: &str, version: &str) -> Result<String> {
    const MARKERS: &[(&str, &str)] = &[
        ("\"version\": \"", "\""),
        ("version = \"", "\""),
        ("version = '", "'"),
        ("spec.version = \"", "\""),
        ("<Version>", "</Version>"),
        ("version: ", "\n"),
    ];
    let current = MARKERS.iter().find_map(|(prefix, suffix)| {
        let start = source.find(prefix)? + prefix.len();
        let end = source[start..].find(suffix)? + start;
        Some(&source[start..end])
    });
    let Some(current) = current else {
        return Err("release manifest does not contain a recognizable version".into());
    };
    Ok(source.replace(current, version))
}

fn replace_cargo_lock_package_version(path: &Path, package: &str, version: &str) -> Result {
    let source = fs::read_to_string(path)?;
    let name = format!("name = \"{package}\"");
    let start = source.find(&name).ok_or_else(|| {
        format!(
            "{} does not contain lock entry for {package}",
            path.display()
        )
    })?;
    let block_end = source[start..]
        .find("\n\n")
        .map_or(source.len(), |end| start + end);
    let block = &source[start..block_end];
    let prefix = "version = \"";
    let version_start = block
        .find(prefix)
        .ok_or_else(|| format!("lock entry for {package} has no version"))?
        + prefix.len();
    let version_end = block[version_start..]
        .find('"')
        .ok_or_else(|| format!("lock entry for {package} has an invalid version"))?
        + version_start;
    let marker = format!(
        "name = \"{package}\"\nversion = \"{}\"",
        &block[version_start..version_end]
    );
    let replacement = format!("name = \"{package}\"\nversion = \"{version}\"");
    if !source.contains(&marker) {
        return Err(format!(
            "{} does not contain lock entry for {package}",
            path.display()
        )
        .into());
    }
    fs::write(path, source.replacen(&marker, &replacement, 1))?;
    Ok(())
}

fn find_single_file(directory: &Path, prefix: &str, suffix: &str) -> Result<PathBuf> {
    let mut matches = fs::read_dir(directory)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(prefix) && name.ends_with(suffix))
        });
    let file = matches
        .next()
        .ok_or_else(|| format!("{} has no {prefix}*{suffix} file", directory.display()))?;
    if matches.next().is_some() {
        return Err(format!(
            "{} has multiple {prefix}*{suffix} files",
            directory.display()
        )
        .into());
    }
    Ok(file)
}

fn assemble_go(source: &Path, layout: &Path, output: &Path, manifest: &NativeManifest) -> Result {
    let go = output.join("go");
    copy_tree(&source.join("bindings/go"), &go)?;
    copy_tree(&layout.join("go/native"), &go.join("native"))?;
    for name in ["revault.go", "revault_native.go"] {
        let file = go.join(name);
        let text = fs::read_to_string(&file)?
            .replace("#cgo LDFLAGS: -lrevault_api\n", "")
            .replace(
                "#include \"../../rust/revault_bindings/revault_api.h\"",
                "#include \"revault_api.h\"",
            );
        fs::write(file, text)?;
    }
    for entry in &manifest.targets {
        if entry.target.starts_with("android-") {
            continue;
        }
        let (os, arch, system) = go_platform(&entry.target)?;
        let library_flags = go_library_flags(&entry.target, &entry.static_library);
        fs::write(
            go.join(format!("link_{os}_{arch}.go")),
            format!("//go:build {os} && {arch}\n\npackage revault\n\n/*\n#cgo LDFLAGS: {library_flags} {system}\n*/\nimport \"C\"\n"),
        )?;
    }
    copy_file(
        &source.join("rust/revault_bindings/revault_api.h"),
        &go.join("revault_api.h"),
    )
}

fn go_library_flags(target: &str, static_library: &str) -> String {
    format!("${{SRCDIR}}/native/{target}/{static_library}")
}

fn uses_separate_go_static_carrier(target: &str) -> bool {
    target.starts_with("windows-")
}

fn extract_verified(archive: &Path, destination: &Path) -> Result<(PathBuf, NativeMetadata)> {
    verify_sidecar_if_present(archive)?;
    fs::create_dir_all(destination)?;
    if archive.extension() == Some(OsStr::new("zip")) {
        let mut zip = zip::ZipArchive::new(File::open(archive)?)?;
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index)?;
            let enclosed = entry
                .enclosed_name()
                .ok_or("unsafe path in zip archive")?
                .to_path_buf();
            let output = destination.join(enclosed);
            if entry.is_dir() {
                fs::create_dir_all(&output)?;
            } else {
                if let Some(parent) = output.parent() {
                    fs::create_dir_all(parent)?;
                }
                std::io::copy(&mut entry, &mut File::create(output)?)?;
            }
        }
    } else {
        let decoder = flate2::read::GzDecoder::new(File::open(archive)?);
        let mut tar = tar::Archive::new(decoder);
        for item in tar.entries()? {
            let mut entry = item?;
            let path = entry.path()?.into_owned();
            require_safe_relative(&path)?;
            entry.unpack_in(destination)?;
        }
    }
    let roots: Vec<_> = fs::read_dir(destination)?
        .filter_map(|entry| entry.ok())
        .collect();
    if roots.len() != 1 || !roots[0].file_type()?.is_dir() {
        return Err(format!(
            "archive must contain exactly one root directory: {}",
            archive.display()
        )
        .into());
    }
    let root = roots[0].path();
    let metadata: NativeMetadata = serde_json::from_slice(&fs::read(root.join("metadata.json"))?)?;
    if metadata.abi != NATIVE_ABI_VERSION || metadata.wire != "FlatBuffers/25.2.10" {
        return Err("unsupported native archive ABI or wire protocol".into());
    }
    let library = root.join("lib").join(&metadata.library);
    let static_library = root.join("lib").join(&metadata.static_library);
    if sha256(&library)? != metadata.library_sha256
        || sha256(&static_library)? != metadata.static_library_sha256
    {
        return Err(format!("native library checksum mismatch: {}", metadata.target).into());
    }
    match (&metadata.ruby_shim, &metadata.ruby_shim_sha256) {
        (Some(name), Some(expected)) if metadata.os != "android" => {
            if sha256(&root.join("lib").join(name))? != *expected {
                return Err(format!("Ruby shim checksum mismatch: {}", metadata.target).into());
            }
        }
        (None, None) if metadata.os == "android" => {}
        _ => return Err("invalid Ruby shim metadata for native target".into()),
    }
    if let (Some(name), Some(expected)) =
        (&metadata.import_library, &metadata.import_library_sha256)
    {
        if sha256(&root.join("lib").join(name))? != *expected {
            return Err(format!(
                "native import library checksum mismatch: {}",
                metadata.target
            )
            .into());
        }
    }
    match (
        &metadata.go_static_library,
        &metadata.go_static_library_sha256,
    ) {
        (Some(name), Some(expected)) => {
            if sha256(&root.join("lib").join(name))? != *expected {
                return Err(format!(
                    "native Go static library checksum mismatch: {}",
                    metadata.target
                )
                .into());
            }
        }
        (None, None) => {}
        _ => return Err("incomplete native Go static library metadata".into()),
    }
    Ok((root, metadata))
}

fn target_rows(repository: &Path) -> Result<BTreeMap<String, TargetRow>> {
    let source = fs::read_to_string(repository.join("bindings/release/native-targets.tsv"))?;
    let mut lines = source.lines();
    let header: Vec<_> = lines
        .next()
        .ok_or("native target table is empty")?
        .split('\t')
        .collect();
    let required = [
        "target",
        "os",
        "arch",
        "rust_target",
        "runner",
        "library",
        "static_library",
        "import_library",
        "archive",
    ];
    if header != required {
        return Err("unexpected native-targets.tsv header".into());
    }
    let mut rows = BTreeMap::new();
    for line in lines.filter(|line| !line.trim().is_empty()) {
        let values: Vec<_> = line.split('\t').collect();
        if values.len() != required.len() {
            return Err(format!("invalid native target row: {line}").into());
        }
        let row = TargetRow {
            target: values[0].into(),
            os: values[1].into(),
            arch: values[2].into(),
            rust_target: values[3].into(),
            library: values[5].into(),
            static_library: values[6].into(),
            import_library: (!values[7].is_empty()).then(|| values[7].into()),
            archive: values[8].into(),
        };
        if rows.insert(row.target.clone(), row).is_some() {
            return Err("duplicate native target".into());
        }
    }
    Ok(rows)
}

fn write_tar_gz(destination: &Path, files: &[(PathBuf, String)], epoch: u64) -> Result {
    let gzip = GzBuilder::new()
        .mtime(epoch as u32)
        .write(File::create(destination)?, Compression::default());
    let mut tar = TarBuilder::new(gzip);
    for (source, name) in files {
        let mut header = Header::new_gnu();
        header.set_size(fs::metadata(source)?.len());
        header.set_mode(0o644);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(epoch);
        header.set_cksum();
        tar.append_data(&mut header, name, File::open(source)?)?;
    }
    tar.into_inner()?.finish()?;
    Ok(())
}

fn write_zip(destination: &Path, files: &[(PathBuf, String)]) -> Result {
    let mut zip = zip::ZipWriter::new(File::create(destination)?);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);
    for (source, name) in files {
        zip.start_file(name, options)?;
        std::io::copy(&mut File::open(source)?, &mut zip)?;
    }
    zip.finish()?;
    Ok(())
}

fn write_zip_tree(destination: &Path, source: &Path, prefix: &str) -> Result {
    let mut zip = zip::ZipWriter::new(File::create(destination)?);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);
    for entry in WalkDir::new(source).sort_by_file_name() {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(source)?
            .to_string_lossy()
            .replace('\\', "/");
        zip.start_file(format!("{prefix}/{relative}"), options)?;
        std::io::copy(&mut File::open(entry.path())?, &mut zip)?;
    }
    zip.finish()?;
    Ok(())
}

fn copy_tree(source: &Path, destination: &Path) -> Result {
    if !source.is_dir() {
        return Err(format!("source directory does not exist: {}", source.display()).into());
    }
    for entry in WalkDir::new(source).into_iter().filter_entry(|entry| {
        entry.path() == source
            || entry
                .path()
                .strip_prefix(source)
                .is_ok_and(|relative| !ignored(relative))
    }) {
        let entry = entry?;
        let relative = entry.path().strip_prefix(source)?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        let output = destination.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(output)?;
        } else if entry.file_type().is_file() {
            copy_file(entry.path(), &output)?;
        }
    }
    Ok(())
}

fn ignored(path: &Path) -> bool {
    path.components().any(|component| {
        component.as_os_str().to_str().is_some_and(|value| {
            matches!(
                value,
                "node_modules"
                    | "build"
                    | "dist"
                    | "target"
                    | ".dart_tool"
                    | ".gradle"
                    | ".build"
                    | "vendor"
                    | "__pycache__"
            ) || value.ends_with(".egg-info")
        })
    }) || path.extension().is_some_and(|extension| extension == "pyc")
}

fn copy_file(source: &Path, destination: &Path) -> Result {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(source, destination)?;
    Ok(())
}

fn repository_relative(repository: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        repository.join(path)
    }
}

fn require_version(path: &Path, version: &str) -> Result {
    if !fs::read_to_string(path)?.contains(version) {
        return Err(format!(
            "{} does not declare release version {version}",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn require_file_name(path: &Path, expected: &str, target: &str) -> Result {
    if path.file_name() != Some(OsStr::new(expected)) {
        return Err(format!("{target} requires {expected}, got {}", path.display()).into());
    }
    if !path.is_file() {
        return Err(format!("native library does not exist: {}", path.display()).into());
    }
    Ok(())
}

fn require_safe_relative(path: &Path) -> Result {
    if path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("unsafe archive path: {}", path.display()).into());
    }
    Ok(())
}

fn verify_sidecar_if_present(archive: &Path) -> Result {
    let sidecar = archive.with_file_name(format!(
        "{}.sha256",
        archive.file_name().unwrap().to_string_lossy()
    ));
    if sidecar.is_file() {
        let expected = fs::read_to_string(sidecar)?
            .split_whitespace()
            .next()
            .ok_or("empty checksum sidecar")?
            .to_owned();
        if sha256(archive)? != expected {
            return Err(format!("archive checksum mismatch: {}", archive.display()).into());
        }
    }
    Ok(())
}

fn sha256(path: &Path) -> Result<String> {
    let mut source = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn run_status(command: &mut Command) -> Result {
    let display = format!("{command:?}");
    let status = command.status()?;
    if !status.success() {
        return Err(format!("command failed ({status}): {display}").into());
    }
    Ok(())
}

fn write_json(path: &Path, value: &impl Serialize) -> Result {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    fs::write(path, bytes)?;
    Ok(())
}

fn npm_platform(target: &str) -> Result<(&'static str, &'static str)> {
    Ok(match target {
        "linux-x86_64-gnu" => ("linux", "x64"),
        "linux-aarch64-gnu" => ("linux", "arm64"),
        "macos-x86_64" => ("darwin", "x64"),
        "macos-aarch64" => ("darwin", "arm64"),
        "windows-x86_64-msvc" => ("win32", "x64"),
        "windows-aarch64-msvc" => ("win32", "arm64"),
        _ => return Err(format!("unsupported npm target {target}").into()),
    })
}

fn rid(target: &str) -> Result<&'static str> {
    Ok(match target {
        "linux-x86_64-gnu" => "linux-x64",
        "linux-aarch64-gnu" => "linux-arm64",
        "macos-x86_64" => "osx-x64",
        "macos-aarch64" => "osx-arm64",
        "windows-x86_64-msvc" => "win-x64",
        "windows-aarch64-msvc" => "win-arm64",
        _ => return Err(format!("unsupported NuGet target {target}").into()),
    })
}

fn gem_platform(target: &str) -> Result<&'static str> {
    match target {
        "linux-x86_64-gnu" => Ok("x86_64-linux"),
        "linux-aarch64-gnu" => Ok("aarch64-linux"),
        "macos-x86_64" => Ok("x86_64-darwin"),
        "macos-aarch64" => Ok("arm64-darwin"),
        "windows-x86_64-msvc" => Ok("x64-mingw-ucrt"),
        "windows-aarch64-msvc" => Ok("arm64-mingw-ucrt"),
        _ => Err(format!("unsupported Ruby target {target}").into()),
    }
}

fn go_platform(target: &str) -> Result<(&'static str, &'static str, &'static str)> {
    Ok(match target {
        "linux-x86_64-gnu" => ("linux", "amd64", "-ldbus-1 -lpthread -ldl -lm"),
        "linux-aarch64-gnu" => ("linux", "arm64", "-ldbus-1 -lpthread -ldl -lm"),
        "macos-x86_64" => (
            "darwin",
            "amd64",
            "-framework Security -framework CoreFoundation -framework Foundation -framework IOKit",
        ),
        "macos-aarch64" => (
            "darwin",
            "arm64",
            "-framework Security -framework CoreFoundation -framework Foundation -framework IOKit",
        ),
        "windows-x86_64-msvc" => (
            "windows",
            "amd64",
            "-lbcrypt -lcrypt32 -lncrypt -luserenv -lws2_32 -ladvapi32 -lntdll -static-libgcc",
        ),
        "windows-aarch64-msvc" => (
            "windows",
            "arm64",
            "-lbcrypt -lcrypt32 -lncrypt -luserenv -lws2_32 -ladvapi32 -lntdll -Wl,-Bstatic -lunwind -Wl,-Bdynamic",
        ),
        _ => return Err(format!("unsupported Go target {target}").into()),
    })
}

pub(crate) const CLI_PUBLISH_PACKAGES: &[&str] = &[
    "revault_authenticator",
    "revault_secure_memory",
    "revault_lockbox_api",
    "revault_migration_format",
    "revault_publish_protocol",
    "revault_vault_api",
    "revault_migrate_v1",
    "revault_migrate_v2",
    "revault_migrate_v3",
    "revault_migrate_v4",
    "revault_migrate_v5",
    "revault_migration",
    "revault_key_server",
    "revault_cli",
];

pub(crate) const BINDING_IMPLEMENTATION_PACKAGES: &[&str] =
    &["revault_bindings", "revault_wasm_bindings"];

pub fn publish_cli(repository: &Path, publish: bool, candidate: Option<u64>) -> Result {
    let verified = if publish {
        candidate
            .map(|id| crate::release_candidate::verified_exporter_report(repository, id))
            .transpose()?
            .map(|bytes| serde_json::from_slice::<ExporterVerification>(&bytes))
            .transpose()?
    } else {
        None
    };
    publish_workspace_packages(repository, publish, CLI_PUBLISH_PACKAGES, verified.as_ref())
}

pub fn publish_bindings(repository: &Path, publish: bool) -> Result {
    publish_workspace_packages(repository, publish, BINDING_IMPLEMENTATION_PACKAGES, None)
}

fn publish_workspace_packages(
    repository: &Path,
    publish: bool,
    packages: &[&str],
    verified: Option<&ExporterVerification>,
) -> Result {
    if publish {
        crate::release_candidate::require_main_release_source(repository)?;
    }
    let rust = repository.canonicalize()?.join("rust");
    for package in packages {
        // Run even when the CLI version is already published: retries must not
        // promote downloadable installers with unavailable runtime dependencies.
        if publish && *package == "revault_cli" {
            if let Some(report) = verified {
                recheck_migration_exporters(repository, report)?;
            } else {
                verify_migration_exporters(repository, None)?;
            }
        }
        let manifest = find_package_manifest(&rust, package)?;
        let version = manifest_value(&manifest, "version")?;
        let release = format!("{package}@{version}");
        let identity = crate::crate_identity::Package::from_manifest(manifest)?;
        if let Some(registry) = crate::crate_identity::lookup(&identity)? {
            crate::crate_identity::verify_reused(&identity, &registry)?;
            println!("skipping {release}: verified same package already published on crates.io");
            continue;
        }
        let mut command = Command::new("cargo");
        command
            .current_dir(&rust)
            .args(["publish", "-p", &release, "--allow-dirty"]);
        if !publish {
            command.arg("--dry-run");
        }
        run_process(&mut command).map_err(|error| {
            let operation = if publish {
                "publish"
            } else {
                "publish dry run"
            };
            format!("crates.io {operation} failed for {release}: {error}")
        })?;
        if publish {
            let mut visible = false;
            for _ in 0..30 {
                if let Some(registry) = crate::crate_identity::lookup(&identity)? {
                    crate::crate_identity::verify_reused(&identity, &registry)?;
                    visible = true;
                    break;
                }
                thread::sleep(Duration::from_secs(2));
            }
            if !visible {
                return Err(format!(
                    "{release} was uploaded but did not become visible on crates.io"
                )
                .into());
            }
        }
    }
    Ok(())
}

fn exporter_install_command(root: &Path, release: migration_exporters::ExporterRelease) -> Command {
    let mut command = Command::new("cargo");
    // A fresh Cargo home alone does not override registry/source environment
    // configuration inherited from a developer or CI runner. Preserve network
    // proxy configuration, but never allow an alternate registry for this gate.
    for (name, _) in std::env::vars_os() {
        let key = name.to_string_lossy();
        if key.starts_with("CARGO_REGISTRIES_") || key.starts_with("CARGO_SOURCE_") {
            command.env_remove(name);
        }
    }
    command
        .current_dir(root)
        .env("CARGO_HOME", root.join("cargo-home"))
        .env("CARGO_TARGET_DIR", root.join("build"))
        .env_remove("CARGO_NET_OFFLINE")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_REGISTRY_INDEX")
        .env_remove("CARGO_REGISTRIES_CRATES_IO_INDEX")
        .env_remove("CARGO_REGISTRIES_CRATES_IO_PROTOCOL")
        .args([
            "--config",
            "source.crates-io.registry=\"sparse+https://index.crates.io/\"",
            "--config",
            "registries.crates-io.index=\"sparse+https://index.crates.io/\"",
            "--config",
            "registries.crates-io.protocol=\"sparse\"",
            "install",
            "--registry",
            "crates-io",
            release.package,
            "--version",
            &format!("={}", release.version),
            "--bins",
            "--locked",
            "--root",
        ])
        .arg(root.join("installed"));
    command
}

#[derive(Debug, Serialize, Deserialize)]
struct ExporterVerification {
    schema: u32,
    source_sha: String,
    exporters: Vec<VerifiedExporter>,
}

#[derive(Debug, Serialize, Deserialize)]
struct VerifiedExporter {
    package: String,
    version: String,
    binary: String,
    checksum: String,
    capabilities: serde_json::Value,
}

fn source_sha(repository: &Path) -> Result<String> {
    let output = Command::new("git")
        .current_dir(repository)
        .args(["rev-parse", "HEAD"])
        .output()?;
    if !output.status.success() {
        return Err("Cannot identify migration verification source".into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

fn registry_checksum(release: migration_exporters::ExporterRelease) -> Result<String> {
    let package = release.package;
    // All exporter names have at least four characters, as required by this index path.
    let url = format!(
        "https://index.crates.io/{}/{}/{package}",
        &package[..2],
        &package[2..4]
    );
    let body = ureq::get(&url).call()?.body_mut().read_to_string()?;
    for line in body.lines() {
        let value: serde_json::Value = serde_json::from_str(line)?;
        if value["vers"] != release.version {
            continue;
        }
        if value["name"] != package || value["yanked"] != false {
            return Err(format!(
                "Migration dependency {package}@{} is unavailable or yanked",
                release.version
            )
            .into());
        }
        let checksum = value["cksum"].as_str().ok_or("Missing registry checksum")?;
        if checksum.len() != 64 || !checksum.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Invalid registry checksum".into());
        }
        return Ok(checksum.to_string());
    }
    Err(format!(
        "Migration dependency {package}@{} is absent from crates.io",
        release.version
    )
    .into())
}

fn validate_exporter_report(report: &ExporterVerification, sha: &str) -> Result {
    if report.schema != 1
        || report.source_sha != sha
        || report.exporters.len() != migration_exporters::EXPORTERS.len()
    {
        return Err(
            "Migration verification source, schema or exporter set differs from candidate".into(),
        );
    }
    for (entry, release) in report.exporters.iter().zip(migration_exporters::EXPORTERS) {
        if entry.package != release.package
            || entry.version != release.version
            || entry.binary != release.binary
            || !migration_exporters::capabilities_match(
                &serde_json::to_vec(&entry.capabilities)?,
                *release,
            )
        {
            return Err("Migration verification does not match the exact exporter contract".into());
        }
    }
    Ok(())
}

fn recheck_migration_exporters(repository: &Path, report: &ExporterVerification) -> Result {
    validate_exporter_report(report, &source_sha(repository)?)?;
    let mut checksums = BTreeMap::new();
    for (entry, release) in report.exporters.iter().zip(migration_exporters::EXPORTERS) {
        let key = (release.package, release.version);
        if let std::collections::btree_map::Entry::Vacant(entry) = checksums.entry(key) {
            entry.insert(registry_checksum(*release)?);
        }
        if checksums[&key] != entry.checksum {
            return Err(
                "Migration dependency registry checksum differs from verified candidate".into(),
            );
        }
    }
    println!("Reused sealed candidate migration verification; public registry identities remain available and unchanged");
    Ok(())
}

fn verify_migration_exporters(
    repository: &Path,
    install_root: Option<&Path>,
) -> Result<ExporterVerification> {
    // No workspace patches, developer Cargo configuration, installed exporter,
    // or cached package can substitute for the public registry dependency.
    let temporary = TempDir::new()?;
    if let Some(root) = install_root {
        // Refuse reuse so no pre-existing executable can stand in for a registry install.
        fs::create_dir(root)?;
        fs::create_dir(root.join("bin"))?;
    }
    let mut report = ExporterVerification {
        schema: 1,
        source_sha: source_sha(repository)?,
        exporters: Vec::new(),
    };
    let mut installed = BTreeMap::new();
    for release in migration_exporters::EXPORTERS {
        println!(
            "Verifying migration dependency {}@{} ({}) from crates.io",
            release.package, release.version, release.binary
        );
        let key = (release.package, release.version);
        if let std::collections::btree_map::Entry::Vacant(entry) = installed.entry(key) {
            let checksum = registry_checksum(*release)?;
            run_process(&mut exporter_install_command(temporary.path(), *release))
            .map_err(|error| format!("CLI release blocked: historical exporter {}@{} could not be installed from crates.io: {error}", release.package, release.version))?;
            entry.insert(checksum);
        }
        let binary = temporary.path().join("installed/bin").join(format!(
            "{}{}",
            release.binary,
            std::env::consts::EXE_SUFFIX
        ));
        let output = Command::new(&binary).arg("capabilities").output()?;
        if !output.status.success()
            || !migration_exporters::capabilities_match(&output.stdout, *release)
        {
            return Err(format!("CLI release blocked: historical exporter {}@{} ({}) failed its capability contract", release.package, release.version, release.binary).into());
        }
        report.exporters.push(VerifiedExporter {
            package: release.package.into(),
            version: release.version.into(),
            binary: release.binary.into(),
            checksum: installed[&key].clone(),
            capabilities: serde_json::from_slice(&output.stdout)?,
        });
        if let Some(root) = install_root {
            fs::copy(
                &binary,
                root.join("bin")
                    .join(binary.file_name().ok_or("Missing exporter binary name")?),
            )?;
        }
    }
    Ok(report)
}

fn find_package_manifest(rust: &Path, package: &str) -> Result<PathBuf> {
    if package == "revault_vault_v3_reader" {
        return Ok(rust.join("revault_migrate_archive_v3/legacy_vault/Cargo.toml"));
    }
    if package == "revault_archive_v3_reader" {
        return Ok(rust.join("revault_migrate_archive_v3/legacy/Cargo.toml"));
    }
    let direct = rust.join(package).join("Cargo.toml");
    if direct.is_file() {
        Ok(direct)
    } else {
        Err(format!("package manifest not found for {package}").into())
    }
}

fn manifest_value(path: &Path, key: &str) -> Result<String> {
    let source = fs::read_to_string(path)?;
    let mut in_package = false;
    for line in source.lines() {
        if line.trim() == "[package]" {
            in_package = true;
            continue;
        }
        if in_package && line.starts_with('[') {
            break;
        }
        if in_package {
            if let Some(value) = line.trim().strip_prefix(&format!("{key} = \"")) {
                return Ok(value.trim_end_matches('"').to_owned());
            }
        }
    }
    Err(format!("{} has no package {key}", path.display()).into())
}

fn run_process(command: &mut Command) -> Result {
    let display = format!("{command:?}");
    let status = command.status()?;
    if !status.success() {
        return Err(format!("command failed ({status}): {display}").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_sdk_round_trip_stages_only_supported_ecosystems() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        for arch in ["aarch64", "x86_64"] {
            let temporary = TempDir::new().unwrap();
            let library = temporary.path().join("librevault_api.so");
            let static_library = temporary.path().join("librevault_api.a");
            fs::write(&library, b"fixture shared carrier").unwrap();
            fs::write(&static_library, b"fixture static carrier").unwrap();
            let target = format!("android-{arch}");
            package_native(PackageNative {
                version: "0.5.99".into(),
                target: target.clone(),
                library,
                static_library,
                go_static_library: None,
                output: temporary.path().join("dist"),
                repository: repository.clone(),
            })
            .unwrap();
            let archive = temporary
                .path()
                .join(format!("dist/revault-api-native-0.5.99-{target}.tar.gz"));
            let (root, metadata) =
                extract_verified(&archive, &temporary.path().join("unpack")).unwrap();
            assert_eq!(metadata.os, "android");
            assert_eq!(metadata.rust_target, format!("{arch}-linux-android"));
            assert!(metadata.ruby_shim.is_none());
            assert!(root.join("cpp/revault_api.hpp").is_file());
            assert!(root
                .join("lib/cmake/revault-api/revault-api-config.cmake")
                .is_file());
            let layout = temporary.path().join("layout");
            stage_ecosystems(StageEcosystems {
                version: "0.5.99".into(),
                output: layout.clone(),
                repository: repository.clone(),
                archives: vec![archive],
                allow_partial: true,
            })
            .unwrap();
            assert_eq!(
                fs::read(layout.join(format!("dart/lib/src/native/{target}/librevault_api.so")))
                    .unwrap(),
                b"fixture shared carrier"
            );
            for unsupported in [
                "npm", "nuget", "maven", "python", "ruby", "lua", "php", "go",
            ] {
                assert!(
                    !layout.join(unsupported).exists(),
                    "unexpected Android {unsupported} package"
                );
            }
        }
    }

    #[test]
    fn rust_binding_sources_include_transitive_path_dependencies() {
        let rust = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let manifests = RUST_BINDING_SOURCE_PACKAGES
            .iter()
            .map(|name| (*name, find_package_manifest(rust, name).unwrap()))
            .chain(std::iter::once((
                "revault-api",
                rust.parent().unwrap().join("bindings/rust/Cargo.toml"),
            )));
        for (position, (package, manifest)) in manifests.enumerate() {
            let document = fs::read_to_string(manifest)
                .unwrap()
                .parse::<toml_edit::DocumentMut>()
                .unwrap();
            let mut scopes = vec![document.as_table()];
            if let Some(targets) = document.get("target").and_then(toml_edit::Item::as_table) {
                scopes.extend(targets.iter().filter_map(|(_, target)| target.as_table()));
            }
            for scope in scopes {
                for kind in ["dependencies", "build-dependencies"] {
                    let Some(dependencies) = scope.get(kind).and_then(toml_edit::Item::as_table)
                    else {
                        continue;
                    };
                    for (alias, dependency) in dependencies {
                        let Some(path) = dependency.get("path").and_then(toml_edit::Item::as_str)
                        else {
                            continue;
                        };
                        let name = dependency
                            .get("package")
                            .and_then(toml_edit::Item::as_str)
                            .unwrap_or(alias);
                        let required = RUST_BINDING_SOURCE_PACKAGES
                            .iter()
                            .position(|package| *package == name)
                            .unwrap_or_else(|| {
                                panic!("staged {package} is missing dependency {name}")
                            });
                        assert!(
                            required < position,
                            "binding dependency {name} must publish before {package}"
                        );
                        let expected = if package == "revault-api" {
                            Path::new("../../rust").join(name)
                        } else {
                            Path::new("..").join(name)
                        };
                        assert_eq!(
                            Path::new(path),
                            expected,
                            "staging must preserve {package}'s dependency path"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cli_publication_orders_runtime_dependencies_before_consumers() {
        let rust = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for (position, package) in CLI_PUBLISH_PACKAGES.iter().enumerate() {
            let manifest = find_package_manifest(rust, package).unwrap();
            let document = fs::read_to_string(manifest)
                .unwrap()
                .parse::<toml_edit::DocumentMut>()
                .unwrap();
            let mut scopes = vec![document.as_table()];
            if let Some(targets) = document.get("target").and_then(toml_edit::Item::as_table) {
                scopes.extend(targets.iter().filter_map(|(_, target)| target.as_table()));
            }
            for scope in scopes {
                for kind in ["dependencies", "build-dependencies"] {
                    let Some(dependencies) = scope.get(kind).and_then(toml_edit::Item::as_table)
                    else {
                        continue;
                    };
                    for (alias, dependency) in dependencies {
                        let name = dependency
                            .get("package")
                            .and_then(toml_edit::Item::as_str)
                            .unwrap_or(alias);
                        if let Some(required) = CLI_PUBLISH_PACKAGES
                            .iter()
                            .position(|package| *package == name)
                        {
                            assert!(required < position, "{name} must publish before {package}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn migration_dependency_gate_uses_exact_public_registry_versions() {
        let bootstrap = include_str!("../../../.github/scripts/publish_support_crates.dart");
        let bootstrap_packages = bootstrap
            .split_once("const bootstrap = [")
            .expect("support publication has a bootstrap allowlist")
            .1
            .split_once("];")
            .expect("bootstrap allowlist terminator")
            .0;
        for release in migration_exporters::EXPORTERS {
            assert!(
                bootstrap_packages.contains(&format!("'{}'", release.package)),
                "CLI exporter {} is missing from dependency publication",
                release.package
            );
            let root = Path::new("/isolated-migration-gate");
            let command = exporter_install_command(root, *release);
            let args: Vec<_> = command
                .get_args()
                .map(|arg| arg.to_string_lossy())
                .collect();
            assert!(args
                .windows(2)
                .any(|args| args == ["--registry", "crates-io"]));
            assert!(args
                .windows(2)
                .any(|args| args[0] == "--version" && args[1] == format!("={}", release.version)));
            assert!(args.iter().any(|arg| arg == "--bins"));
            assert!(args.windows(2).any(|args| args
                == [
                    "--config",
                    "source.crates-io.registry=\"sparse+https://index.crates.io/\""
                ]));
            assert!(args.windows(2).any(|args| args
                == [
                    "--config",
                    "registries.crates-io.index=\"sparse+https://index.crates.io/\""
                ]));
            for name in [
                "CARGO_REGISTRY_INDEX",
                "CARGO_REGISTRIES_CRATES_IO_INDEX",
                "CARGO_REGISTRIES_CRATES_IO_PROTOCOL",
            ] {
                assert!(command
                    .get_envs()
                    .any(|(key, value)| key == name && value.is_none()));
            }
            assert!(!args.iter().any(|arg| arg == "--path"));
            assert_eq!(command.get_current_dir(), Some(root));
            assert!(command.get_envs().any(|(key, value)| key == "CARGO_HOME"
                && value == Some(root.join("cargo-home").as_os_str())));
            assert!(command
                .get_envs()
                .any(|(key, value)| key == "CARGO_TARGET_DIR"
                    && value == Some(root.join("build").as_os_str())));
            assert!(!migration_exporters::capabilities_match(b"{}", *release));
        }
    }

    #[test]
    fn migration_report_rejects_wrong_source_schema_and_exporter_identity() {
        let entries = migration_exporters::EXPORTERS.iter().map(|release| VerifiedExporter {
            package: release.package.into(), version: release.version.into(), binary: release.binary.into(),
            checksum: "a".repeat(64), capabilities: serde_json::json!({
                "protocol": release.protocol, "artifact": release.artifact,
                "native_version": release.native_version, "migration_schema": release.migration_schema,
                "container_version": release.native_version,
                "raw_container_export": true,
                "classify_access": true,
                "verified_container_owner": true,
                "probe_structure_version": true,
                "recovery": true,
                "recovery_directory_protocol": 1,
                "structure_versions": match release.native_version { 1 => vec![1, 2], 2 => vec![2, 3], _ => vec![3] },
                "migration_schemas": match release.native_version { 1 => vec![1, 2], 2 => vec![2, 3], _ => vec![release.migration_schema] },
            }),
        }).collect();
        let mut report = ExporterVerification {
            schema: 1,
            source_sha: "a".repeat(40),
            exporters: entries,
        };
        assert!(validate_exporter_report(&report, &report.source_sha).is_ok());
        let archive_v2 = migration_exporters::EXPORTERS
            .iter()
            .position(|release| release.artifact == "archive" && release.native_version == 2)
            .unwrap();
        report.exporters[archive_v2].capabilities["recovery"] = serde_json::json!(false);
        assert!(validate_exporter_report(&report, &report.source_sha).is_err());
        report.exporters[archive_v2]
            .capabilities
            .as_object_mut()
            .unwrap()
            .remove("recovery");
        assert!(validate_exporter_report(&report, &report.source_sha).is_err());
        report.exporters[archive_v2].capabilities["recovery"] = serde_json::json!(true);
        report.exporters[archive_v2].capabilities["recovery_directory_protocol"] =
            serde_json::json!(0);
        assert!(validate_exporter_report(&report, &report.source_sha).is_err());
        report.exporters[archive_v2]
            .capabilities
            .as_object_mut()
            .unwrap()
            .remove("recovery_directory_protocol");
        assert!(validate_exporter_report(&report, &report.source_sha).is_err());
        report.exporters[archive_v2].capabilities["recovery_directory_protocol"] =
            serde_json::json!(1);
        assert!(validate_exporter_report(&report, &report.source_sha).is_ok());
        assert!(validate_exporter_report(&report, &"b".repeat(40)).is_err());
        report.schema = 2;
        assert!(validate_exporter_report(&report, &report.source_sha).is_err());
        report.schema = 1;
        report.exporters[0].version = "999.0.0".into();
        assert!(validate_exporter_report(&report, &report.source_sha).is_err());
    }

    #[test]
    fn cli_assets_are_promoted_only_after_dependency_publication() {
        let workflow = include_str!("../../../.github/workflows/revault_cli-v-release.yml");
        let promotion = workflow
            .split("name: Recheck candidate artifacts before registry publication")
            .nth(1)
            .unwrap();
        assert!(
            promotion
                .find("name: Publish the validated CLI crate dependency chain")
                .unwrap()
                < promotion
                    .find("name: Publish the tested CLI archives and installers")
                    .unwrap()
        );
        let host = workflow
            .split("\n  host:\n")
            .nth(1)
            .unwrap()
            .split("\n  custom-revault-cli-crates:")
            .next()
            .unwrap();
        assert!(host.contains("      - custom-revault-cli-crates\n"));
        assert!(host.contains("needs.custom-revault-cli-crates.result == 'success'"));
        let dependencies = workflow
            .split("\n  custom-revault-cli-crates:\n")
            .nth(1)
            .unwrap()
            .split("\n  announce:")
            .next()
            .unwrap();
        assert!(!dependencies.contains("      - host\n"));
        assert!(dependencies.contains("      - build-local-artifacts\n"));
        let prepare = include_str!("../../../.github/workflows/release-candidate.yml");
        let install = prepare
            .find("rust/target/release/revault-tool internal verify-migration-exporters")
            .unwrap();
        let lifecycle = prepare
            .find("name: Verify public CLI migrations with the exact installed registry exporters")
            .unwrap();
        let evidence = prepare
            .find("name: migration-exporter-verification")
            .unwrap();
        assert!(install < lifecycle && lifecycle < evidence);
        assert!(prepare[install..lifecycle]
            .contains("--install-root \"${{ runner.temp }}/migration-exporters\""));
        assert!(prepare[lifecycle..evidence].contains(
            "REVAULT_TEST_INSTALLED_EXPORTERS: ${{ runner.temp }}/migration-exporters/bin"
        ));
        assert!(prepare[lifecycle..evidence]
            .contains("cargo test --locked -p revault_cli --test migration_cli -- --exact"));
        // Cargo succeeds when an exact filter matches zero tests. Catch stale
        // names before an exporter can be qualified without its lifecycle.
        let checks = &prepare[lifecycle..evidence];
        let selected = checks
            .split_once("--test migration_cli -- --exact")
            .unwrap()
            .1
            .split_once("\n      - ")
            .unwrap()
            .0;
        let tests = include_str!("../../revault_cli/tests/migration_cli.rs");
        for name in selected.split_whitespace() {
            assert!(
                tests.contains(&format!("fn {name}()")),
                "missing migration test {name}"
            );
        }
        assert!(checks.contains("compatibility_baseline.dart --format4"));
        assert!(checks.contains("compatibility_baseline.dart --migration"));
        assert!(checks.contains("--test vault_container_migration_cli"));
        assert!(checks.contains("--test line_compatibility -- --ignored --exact published_previous_line_migrates_without_losing_persisted_content"));
        // Evidence must not upload after a failed lifecycle step.
        assert!(!prepare[lifecycle..evidence].contains("always()"));
        assert!(!prepare[lifecycle..evidence].contains("continue-on-error"));
    }

    #[test]
    fn rejects_parent_archive_paths() {
        assert!(require_safe_relative(Path::new("../escape")).is_err());
        assert!(require_safe_relative(Path::new("safe/file")).is_ok());
    }

    #[test]
    fn maps_every_native_target() {
        for target in [
            "linux-x86_64-gnu",
            "linux-aarch64-gnu",
            "macos-x86_64",
            "macos-aarch64",
            "windows-x86_64-msvc",
            "windows-aarch64-msvc",
        ] {
            assert!(npm_platform(target).is_ok());
            assert!(rid(target).is_ok());
            assert!(go_platform(target).is_ok());
        }
    }

    #[test]
    fn go_platforms_include_required_system_libraries() {
        for target in ["macos-x86_64", "macos-aarch64"] {
            let (_, _, flags) = go_platform(target).unwrap();
            assert!(flags.contains("-framework IOKit"));
        }
        for target in ["windows-x86_64-msvc", "windows-aarch64-msvc"] {
            let (_, _, flags) = go_platform(target).unwrap();
            assert!(flags.contains("-lbcrypt"));
            assert!(flags.contains("-lws2_32"));
            assert!(flags.contains("-lntdll"));
        }
        let (_, _, arm64_flags) = go_platform("windows-aarch64-msvc").unwrap();
        assert!(arm64_flags.ends_with("-Wl,-Bstatic -lunwind -Wl,-Bdynamic"));
        let (_, _, x64_flags) = go_platform("windows-x86_64-msvc").unwrap();
        assert!(!x64_flags.contains("-lunwind"));
        assert!(x64_flags.ends_with("-static-libgcc"));
    }

    #[test]
    fn go_link_flags_name_the_exact_packaged_carrier() {
        assert_eq!(
            go_library_flags("windows-x86_64-msvc", "librevault_api_go.a"),
            "${SRCDIR}/native/windows-x86_64-msvc/librevault_api_go.a"
        );
        assert_eq!(
            go_library_flags("windows-aarch64-msvc", "librevault_api_go.a"),
            "${SRCDIR}/native/windows-aarch64-msvc/librevault_api_go.a"
        );
        assert_eq!(
            go_library_flags("linux-x86_64-gnu", "librevault_api.a"),
            "${SRCDIR}/native/linux-x86_64-gnu/librevault_api.a"
        );
    }

    #[test]
    fn windows_targets_need_a_separate_go_carrier() {
        assert!(uses_separate_go_static_carrier("windows-x86_64-msvc"));
        assert!(uses_separate_go_static_carrier("windows-aarch64-msvc"));
        assert!(!uses_separate_go_static_carrier("linux-x86_64-gnu"));
    }

    #[test]
    fn converts_verbatim_paths_for_msvc() {
        assert_eq!(
            msvc_path(Path::new(r"\\?\C:\work\revault_api.dll")),
            r"C:\work\revault_api.dll"
        );
        assert_eq!(
            msvc_path(Path::new(r"\\?\UNC\server\share\revault_api.dll")),
            r"\\server\share\revault_api.dll"
        );
    }

    #[test]
    fn copies_sources_below_a_target_directory() {
        let temporary = TempDir::new().unwrap();
        let source = temporary.path().join("target/source");
        let destination = temporary.path().join("installed");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("artifact"), b"accepted").unwrap();
        copy_tree(&source, &destination).unwrap();
        assert_eq!(fs::read(destination.join("artifact")).unwrap(), b"accepted");
    }

    #[test]
    fn replaces_detected_manifest_versions_without_a_baseline_constant() {
        for source in [
            "{\"version\": \"1.2.3\", \"dependency\": \"1.2.3\"}",
            "version = \"1.2.3\"\n",
            "version = '1.2.3'\n",
            "spec.version = \"1.2.3\"\n",
            "<Version>1.2.3</Version>",
            "version: 1.2.3\n",
        ] {
            let replaced = replace_version_text(source, "9.8.7").unwrap();
            assert!(replaced.contains("9.8.7"));
            assert!(!replaced.contains("1.2.3"));
        }
    }

    #[test]
    fn release_documentation_versions_follow_the_automated_release_version() {
        let source =
            "install package@0.2.0\nrequire ^0.3.5\nLua 0.2.0-1\nUTF-8: Profile → Lockbox\n";
        assert_eq!(
            replace_semver_triplets(source, "9.8.7"),
            "install package@9.8.7\nrequire ^9.8.7\nLua 9.8.7-1\nUTF-8: Profile → Lockbox\n"
        );
    }

    #[test]
    fn readme_stamping_preserves_dependency_versions_and_release_history() {
        let root = tempfile::tempdir().unwrap();
        let source = "FlatBuffers 25.2.10; Ruby 0.6.1 requires glibc 2.39.\n<!-- revault-release-version:start -->\nrevault-api = \"0.6.1\"\n<!-- revault-release-version:end -->\nUTF-8: Profile → Lockbox\n";
        fs::write(root.path().join("README.md"), source).unwrap();
        replace_documented_versions(root.path(), "0.6.2").unwrap();
        assert_eq!(
            fs::read_to_string(root.path().join("README.md")).unwrap(),
            source.replace("revault-api = \"0.6.1\"", "revault-api = \"0.6.2\"")
        );
        for source in ["<!-- revault-release-version:start -->", "<!-- revault-release-version:end -->", "<!-- revault-release-version:start --><!-- revault-release-version:start --><!-- revault-release-version:end -->"] {
            assert!(replace_documented_release_regions(source, "0.6.2").is_err());
        }
    }

    #[test]
    fn shipped_readmes_stamp_installations_and_preserve_unmarked_content() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bindings");
        for language in ["rust", "go", "swift", "java", "kotlin", "csharp", "cpp"] {
            let readme = fs::read_to_string(source.join(language).join("README.md")).unwrap();
            let stamped = replace_documented_release_regions(&readme, "9.8.7").unwrap();
            assert!(
                stamped.contains("9.8.7"),
                "{language} installation lacks a release region"
            );
            if language == "cpp" {
                assert!(stamped.contains("FlatBuffers 25.2.10"));
                assert!(stamped.contains("revault-api-native-9.8.7-linux-x86_64-gnu"));
            }
        }
        let ruby = fs::read_to_string(source.join("ruby/README.md")).unwrap();
        assert_eq!(
            replace_documented_release_regions(&ruby, "9.8.7").unwrap(),
            ruby
        );
    }

    #[test]
    fn cli_publication_excludes_binding_implementation_crates() {
        assert!(!CLI_PUBLISH_PACKAGES.contains(&"revault_archive_v1_legacy_reader"));
        assert!(CLI_PUBLISH_PACKAGES.contains(&"revault_cli"));
        assert!(CLI_PUBLISH_PACKAGES.contains(&"revault_authenticator"));
        assert!(!CLI_PUBLISH_PACKAGES.contains(&"revault_bindings"));
        assert!(!CLI_PUBLISH_PACKAGES.contains(&"revault_wasm_bindings"));
        assert_eq!(
            BINDING_IMPLEMENTATION_PACKAGES,
            &["revault_bindings", "revault_wasm_bindings"]
        );
    }
}
