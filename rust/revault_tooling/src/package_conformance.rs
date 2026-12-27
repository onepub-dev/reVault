use crate::e2e::{self, Container, RustSourceConformance};
use crate::Result;
use clap::Args;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use walkdir::WalkDir;

#[derive(Args)]
pub struct PackageConformance {
    #[arg(long)]
    language: String,
    #[arg(long)]
    target: String,
    #[arg(long)]
    archive: Option<PathBuf>,
    #[arg(long)]
    packages: PathBuf,
    #[arg(long, default_value = ".")]
    repository: PathBuf,
    #[arg(long)]
    work: PathBuf,
}

struct Prepared {
    program: PathBuf,
    args: Vec<String>,
    native_root: PathBuf,
    native_file: String,
    native_kind: &'static str,
    environment: Vec<(String, String)>,
}

pub fn run(args: PackageConformance) -> Result {
    let repository = PathBuf::from(crate::release::msvc_path(&args.repository.canonicalize()?));
    let packages = PathBuf::from(crate::release::msvc_path(&args.packages.canonicalize()?));
    fs::create_dir_all(&args.work)?;
    let work = PathBuf::from(crate::release::msvc_path(&args.work.canonicalize()?));
    configure_isolated_caches(&work)?;
    if args.language == "rust" {
        let source_archive = prepare_rust_package(&repository, &packages, &work)?;
        return e2e::run(e2e::E2eCommand::RustSourceConformance(
            RustSourceConformance {
                repository,
                target: args.target,
                source_archive: Some(source_archive),
            },
        ));
    }
    let archive_input = args
        .archive
        .ok_or("--archive is required for foreign-language package conformance")?;
    let archive = PathBuf::from(crate::release::msvc_path(
        &resolve_archive(&archive_input, &args.target)?.canonicalize()?,
    ));
    let inspected = crate::release::install_archive(&archive, &work.join("archive-inspection"))?;
    if inspected.target != args.target {
        return Err(format!(
            "native archive target is {}, expected {}",
            inspected.target, args.target
        )
        .into());
    }
    fs::remove_dir_all(&inspected.prefix)?;
    let runtime_target = if args.language == "php" {
        php_runtime_target(&args.target)?
    } else {
        args.target.clone()
    };
    if runtime_target != args.target {
        println!(
            "PHP process on {} uses the {runtime_target} bundled carrier",
            args.target
        );
    }
    let started = Instant::now();
    eprintln!("Package setup start: language={}", args.language);
    let prepared = prepare(
        &args.language,
        &runtime_target,
        &inspected.version,
        &repository,
        &packages,
        &work,
        &archive,
    )?;
    eprintln!(
        "Package setup end: language={} elapsed={:?}",
        args.language,
        started.elapsed()
    );
    std::env::set_var("REVAULT_E2E_PROGRAM", &prepared.program);
    std::env::set_var(
        "REVAULT_E2E_ARGS_JSON",
        serde_json::to_string(&prepared.args)?,
    );
    std::env::set_var("REVAULT_E2E_NATIVE_ROOT", &prepared.native_root);
    std::env::set_var("REVAULT_E2E_NATIVE_FILE", &prepared.native_file);
    std::env::set_var("REVAULT_E2E_NATIVE_KIND", prepared.native_kind);
    std::env::set_var("REVAULT_E2E_TARGET", &runtime_target);
    std::env::set_var("REVAULT_E2E_ARTIFACT_DIR", work.join("artifacts"));
    for (name, value) in prepared.environment {
        std::env::set_var(name, value);
    }
    std::env::set_current_dir(&repository)?;
    e2e::container(Container {
        language: args.language,
    })
}

pub(crate) struct PreparedRustGraph {
    archive: PathBuf,
    pub(crate) consumer: PathBuf,
}

/// Build normalized candidate archives and resolve an independent registry graph
/// before expensive CI, then reuse this exact preparation path in conformance.
pub(crate) fn prepare_rust_graph(
    repository: &Path,
    packages: &Path,
    work: &Path,
) -> Result<PreparedRustGraph> {
    fs::create_dir_all(work)?;
    let publication = work.join("rust-publication");
    let package = publication.join("cargo/revault-api");
    copy_tree(&packages.join("cargo/revault-api"), &package)?;
    fs::copy(packages.join("LICENSE"), publication.join("LICENSE"))?;
    use crate::crate_identity::{self, Package};
    let mut foundations = Vec::new();
    for dependency in crate::release::RUST_BINDING_SOURCE_PACKAGES {
        // Qualify the *staged publication* rather than the original checkout.
        let destination = publication.join("rust").join(dependency);
        copy_tree(&packages.join("rust").join(dependency), &destination)?;
        let source = Package::from_manifest(destination.join("Cargo.toml"))?;
        let registry = crate_identity::lookup(&source)?;
        foundations.push((source, registry));
    }
    let candidate_sources = foundations
        .iter()
        .filter(|(_, registry)| registry.is_none())
        .map(|(package, _)| package.clone())
        .collect::<Vec<_>>();
    let target = work.join("rust-package-target");
    let unpacked = work.join("rust-unpacked");
    fs::create_dir_all(&unpacked)?;
    let mut new_packages = Vec::new();
    for (source, registry) in &foundations {
        if let Some(public) = registry {
            crate_identity::verify_reused(source, public)?;
            continue;
        }
        // Cargo's normalized manifest removes path dependencies. Using the
        // original checkout as a patch would transitively bypass crates.io
        // even if the reused dependency were not patched directly.
        let archive = crate_identity::package_archive(source, &target, &candidate_sources)?;
        new_packages.push(crate_identity::unpack_candidate(
            source, &archive, &unpacked,
        )?);
    }
    let facade = Package::from_manifest(package.join("Cargo.toml"))?;
    let facade_registry = crate_identity::lookup(&facade)?;
    let archive = crate_identity::package_archive(
        &facade,
        &target,
        if facade_registry.is_none() {
            &candidate_sources
        } else {
            &[]
        },
    )?;
    let facade_dependency = if let Some(public) = &facade_registry {
        crate_identity::verify_reused(&facade, public)?;
        format!("revault-api = {{ version = \"={}\" }}\n", facade.version)
    } else {
        let staged = crate_identity::unpack_candidate(&facade, &archive, &unpacked)?;
        format!(
            "revault-api = {{ path = {} }}\n",
            toml_edit::Value::from(
                staged
                    .manifest
                    .parent()
                    .ok_or("Missing extracted facade directory")?
                    .to_string_lossy()
                    .into_owned()
            )
        )
    };
    let consumer = work.join("rust-consumer");
    fs::create_dir_all(consumer.join("src"))?;
    let patches = new_packages
        .iter()
        .map(|dependency| {
            format!(
                "{} = {{ path = {} }}\n",
                dependency.name,
                toml_edit::Value::from(
                    dependency
                        .manifest
                        .parent()
                        .expect("normalized package parent")
                        .to_string_lossy()
                        .into_owned()
                )
            )
        })
        .collect::<String>();
    fs::write(consumer.join("Cargo.toml"), format!(
        "[package]\nname = \"revault-api-consumer\"\nversion = \"0.0.0\"\nedition = \"2021\"\nrust-version = \"1.95\"\n\n[dependencies]\n{facade_dependency}\n[patch.crates-io]\n{patches}"
    ))?;
    // Exercise the extracted facade itself; source-workspace suites below are
    // complementary and cannot substitute for installed-package persistence.
    fs::copy(
        repository.join("bindings/e2e/rust/src/main.rs"),
        consumer.join("src/main.rs"),
    )?;
    run_status(
        Command::new("cargo")
            .arg("generate-lockfile")
            .arg("--manifest-path")
            .arg(consumer.join("Cargo.toml")),
    )?;
    foundations.push((facade, facade_registry));
    crate_identity::verify_consumer_lock(&consumer.join("Cargo.lock"), &foundations)?;
    Ok(PreparedRustGraph { archive, consumer })
}

fn prepare_rust_package(repository: &Path, packages: &Path, work: &Path) -> Result<PathBuf> {
    let PreparedRustGraph { archive, consumer } = prepare_rust_graph(repository, packages, work)?;
    let artifacts = work.join("rust-installed-consumer-artifacts");
    fs::create_dir(&artifacts)?;
    let consumer_result = run_status(
        Command::new("cargo")
            .args(["run", "--locked", "--manifest-path"])
            .arg(consumer.join("Cargo.toml"))
            // Keep the consumer independent, but reuse Cargo's fingerprinted
            // build cache restored by the workflow for the source workspace.
            .arg("--target-dir")
            .arg(repository.join("rust/target"))
            .env("REVAULT_E2E_ARTIFACT_DIR", &artifacts)
            .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
            .env("LOCKBOX_AGENT_PREVENT_SLEEP", "false")
            .env("LOCKBOX_AGENT_TERMINATE_ON_SUSPEND", "false"),
    );
    let consumer_result = consumer_result.and_then(|_| {
        run_status(
            Command::new("cargo")
                .args(["run", "--locked", "--manifest-path"])
                .arg(consumer.join("Cargo.toml"))
                .arg("--target-dir")
                .arg(repository.join("rust/target"))
                .args(["--", "--interop", "rust"])
                .env("REVAULT_E2E_ARTIFACT_DIR", &artifacts)
                .env("LOCKBOX_PLATFORM_SECRET_STORE", "disabled")
                .env("LOCKBOX_AGENT_PREVENT_SLEEP", "false")
                .env("LOCKBOX_AGENT_TERMINATE_ON_SUSPEND", "false"),
        )
    });
    // Attempt cleanup even when the consumer fails; never retain its synthetic
    // Vault/private material as package evidence. The .crate remains available.
    let cleanup_result = fs::remove_dir_all(&artifacts);
    consumer_result?;
    cleanup_result?;
    Ok(archive)
}

fn configure_isolated_caches(work: &Path) -> Result {
    // Gradle manages concurrent cache access itself. Preserve GRADLE_USER_HOME
    // (or its default) so setup-gradle's restored cache and daemons are reused.
    for (name, directory) in [
        ("NPM_CONFIG_CACHE", "cache/npm"),
        ("PIP_CACHE_DIR", "cache/pip"),
        ("PUB_CACHE", "cache/dart"),
        ("COMPOSER_HOME", "cache/composer"),
        ("GOPATH", "cache/go"),
        ("GOMODCACHE", "cache/go/pkg/mod"),
        ("GEM_SPEC_CACHE", "cache/gem-specs"),
    ] {
        let path = work.join(directory);
        fs::create_dir_all(&path)?;
        std::env::set_var(name, path);
    }
    Ok(())
}

fn resolve_archive(input: &Path, target: &str) -> Result<PathBuf> {
    if input.is_file() {
        return Ok(input.to_path_buf());
    }
    let suffix = if target.starts_with("windows-") {
        format!("-{target}.zip")
    } else {
        format!("-{target}.tar.gz")
    };
    let matches: Vec<_> = WalkDir::new(input)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .filter(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.ends_with(&suffix))
        })
        .collect();
    if matches.len() != 1 {
        return Err(format!(
            "expected one native archive ending {suffix} under {}, found {}",
            input.display(),
            matches.len()
        )
        .into());
    }
    Ok(matches[0].clone())
}

fn prepare(
    language: &str,
    target: &str,
    version: &str,
    repository: &Path,
    packages: &Path,
    work: &Path,
    archive: &Path,
) -> Result<Prepared> {
    match language {
        "c" => prepare_c(false, repository, work, archive),
        "cpp" => prepare_c(true, repository, work, archive),
        "csharp" => prepare_csharp(target, version, repository, packages, work),
        "dart" => prepare_dart(target, repository, packages, work),
        "go" => prepare_go(target, repository, packages, work),
        "java" => prepare_gradle(false, target, version, repository, packages, work),
        "kotlin" => prepare_gradle(true, target, version, repository, packages, work),
        "javascript" | "typescript" | "wasm" => {
            prepare_npm(language, target, repository, packages, work)
        }
        "lua" => prepare_lua(target, repository, packages, work),
        "php" => prepare_php(target, repository, packages, work),
        "python" => prepare_python(target, repository, packages, work),
        "ruby" => prepare_ruby(target, repository, packages, work),
        "swift" => prepare_swift(target, packages, work, archive),
        _ => Err(format!("unsupported package conformance language {language}").into()),
    }
}

fn prepare_c(cpp: bool, repository: &Path, work: &Path, archive: &Path) -> Result<Prepared> {
    let install = crate::release::install_archive(archive, &work.join("installed-sdk"))?;
    let prefix = install.prefix;
    if cpp {
        let mut configure = Command::new("cmake");
        configure
            .args(["-S"])
            .arg(repository.join("bindings/cpp"))
            .args(["-B"])
            .arg(work.join("cpp-api"))
            .arg(format!("-DCMAKE_PREFIX_PATH={}", prefix.display()));
        if !cfg!(windows) {
            configure.arg("-DCMAKE_BUILD_TYPE=Release");
        }
        run_status(&mut configure)?;
        run_status(
            Command::new("cmake")
                .arg("--build")
                .arg(work.join("cpp-api"))
                .args(["--config", "Release"]),
        )?;
        run_status(
            Command::new("cmake")
                .arg("--install")
                .arg(work.join("cpp-api"))
                .args(["--config", "Release", "--prefix"])
                .arg(&prefix),
        )?;
    }
    let source = if cpp {
        "bindings/e2e/cpp"
    } else {
        "bindings/e2e/c"
    };
    let build = work.join(if cpp {
        "cpp-conformance"
    } else {
        "c-conformance"
    });
    let mut configure = Command::new("cmake");
    configure
        .args(["-S"])
        .arg(repository.join(source))
        .args(["-B"])
        .arg(&build)
        .arg(format!("-DCMAKE_PREFIX_PATH={}", prefix.display()));
    if !cfg!(windows) {
        configure.arg("-DCMAKE_BUILD_TYPE=Release");
    }
    run_status(&mut configure)?;
    run_status(
        Command::new("cmake")
            .arg("--build")
            .arg(&build)
            .args(["--config", "Release"]),
    )?;
    let executable = executable(
        &build,
        if cpp {
            "revault_cpp_conformance"
        } else {
            "revault_c_conformance"
        },
    );
    Ok(dynamic_prepared(
        executable,
        vec![],
        prefix.join("lib"),
        &install.library,
    ))
}

fn prepare_npm(
    language: &str,
    target: &str,
    repository: &Path,
    packages: &Path,
    work: &Path,
) -> Result<Prepared> {
    let tarballs = work.join("npm-tarballs");
    let consumer = work.join("npm-consumer");
    fs::create_dir_all(&tarballs)?;
    fs::create_dir_all(&consumer)?;
    let mut package_dirs = vec![
        packages.join("npm/revault-api"),
        packages.join(format!("npm/revault-api-native-{target}")),
    ];
    if language == "wasm" {
        package_dirs.push(packages.join("npm/revault-api-wasm"));
    }
    for package in &package_dirs {
        run_status(
            Command::new(npm())
                .arg("pack")
                .arg(package)
                .arg("--pack-destination")
                .arg(&tarballs),
        )?;
    }
    run_status(
        Command::new(npm())
            .arg("init")
            .arg("-y")
            .current_dir(&consumer),
    )?;
    run_status(
        Command::new(npm())
            .args(["pkg", "set", "type=module"])
            .current_dir(&consumer),
    )?;
    let mut install = Command::new(npm());
    install
        .args(["install", "--omit=optional"])
        .current_dir(&consumer);
    for tarball in files_with_extension(&tarballs, "tgz")? {
        install.arg(tarball);
    }
    if language == "typescript" {
        install.args(["typescript@5.8.3", "tsx@4.20.0", "@types/node@22"]);
    }
    run_status(&mut install)?;
    if language == "typescript" {
        // The initial install omits optional dependencies so it does not try
        // to resolve every platform's native reVault package. Install only
        // esbuild's host binary, at the version selected by tsx.
        let esbuild: serde_json::Value = serde_json::from_slice(&fs::read(
            consumer.join("node_modules/esbuild/package.json"),
        )?)?;
        let version = esbuild
            .get("version")
            .and_then(serde_json::Value::as_str)
            .ok_or("installed esbuild package has no version")?;
        let platform_package = format!("{}@{version}", esbuild_platform_package()?);
        run_status(
            Command::new(npm())
                .args([
                    "install",
                    "--no-save",
                    "--include=optional",
                    &platform_package,
                ])
                .current_dir(&consumer),
        )?;
    }
    let module = if language == "wasm" {
        "@onepub-dev/revault-api-wasm"
    } else {
        "@onepub-dev/revault-api"
    };
    let mut environment = vec![(
        "REVAULT_E2E_MODULE".into(),
        consumer
            .join("node_modules")
            .join(module)
            .join("index.js")
            .display()
            .to_string(),
    )];
    // Hosted WASM has two carriers: its WASM evidence artifact and the native
    // library accepted by Revault.load. Loader overrides must use the latter.
    environment.push((
        "REVAULT_E2E_LOADER_LIBRARY".into(),
        consumer
            .join("node_modules")
            .join(format!("@onepub-dev/revault-api-native-{target}/lib"))
            .join(dynamic_library(target))
            .display()
            .to_string(),
    ));
    let (program, program_args) = if language == "typescript" {
        environment.push((
            "NODE_PATH".into(),
            consumer.join("node_modules").display().to_string(),
        ));
        let conformance = consumer.join("conformance.ts");
        fs::copy(
            repository.join("bindings/e2e/typescript/conformance.ts"),
            &conformance,
        )?;
        (
            consumer.join(if cfg!(windows) {
                "node_modules/.bin/tsx.cmd"
            } else {
                "node_modules/.bin/tsx"
            }),
            vec![conformance.display().to_string()],
        )
    } else {
        (
            PathBuf::from(if cfg!(windows) { "node.exe" } else { "node" }),
            vec![repository
                .join("bindings/e2e/javascript/conformance.js")
                .display()
                .to_string()],
        )
    };
    let (native_root, native_file, kind) = if language == "wasm" {
        (
            consumer.join("node_modules/@onepub-dev/revault-api-wasm/generated"),
            "revault_wasm_bindings_bg.wasm".into(),
            "wasm",
        )
    } else {
        (
            consumer
                .join("node_modules")
                .join(format!("@onepub-dev/revault-api-native-{target}/lib")),
            dynamic_library(target),
            "dynamic",
        )
    };
    Ok(Prepared {
        program,
        args: program_args,
        native_root,
        native_file,
        native_kind: kind,
        environment,
    })
}

fn prepare_python(
    target: &str,
    repository: &Path,
    packages: &Path,
    work: &Path,
) -> Result<Prepared> {
    let site = work.join("python-site");
    run_status(
        Command::new(python())
            .args(["-m", "pip", "install", "--target"])
            .arg(&site)
            .arg(packages.join("python").join(target)),
    )?;
    let native_root = site.join("revault_api/_native").join(target);
    Ok(Prepared {
        program: PathBuf::from(python()),
        args: vec![repository
            .join("bindings/e2e/python/conformance.py")
            .display()
            .to_string()],
        native_root,
        native_file: dynamic_library(target),
        native_kind: "dynamic",
        environment: vec![
            ("PYTHONPATH".into(), site.display().to_string()),
            ("REVAULT_E2E_INSTALLED".into(), "1".into()),
        ],
    })
}

fn prepare_go(target: &str, repository: &Path, packages: &Path, work: &Path) -> Result<Prepared> {
    let package = work.join("go-package");
    copy_tree(&packages.join("go"), &package)?;
    let output = work.join(if cfg!(windows) {
        "revault-go-conformance.exe"
    } else {
        "revault-go-conformance"
    });
    let mut build = Command::new("go");
    build
        .arg("build")
        .arg("-o")
        .arg(&output)
        .arg(repository.join("bindings/e2e/go/conformance.go"))
        .current_dir(&package);
    if cfg!(windows) {
        let compiler = std::env::var("REVAULT_GO_CC")
            .map_err(|_| "REVAULT_GO_CC must name the Windows cgo compiler")?;
        build.env("CC", compiler);
    }
    run_status(&mut build)?;
    if cfg!(windows) {
        verify_windows_go_dependencies(&output)?;
    }
    let native_root = package.join("native").join(target);
    Ok(Prepared {
        program: output,
        args: vec![],
        native_root,
        native_file: static_library(target),
        native_kind: "static",
        environment: vec![],
    })
}

fn verify_windows_go_dependencies(executable: &Path) -> Result {
    let output = Command::new("dumpbin.exe")
        .arg("/DEPENDENTS")
        .arg(executable)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "dumpbin failed for {}: {}",
            executable.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    let dependencies = String::from_utf8_lossy(&output.stdout);
    if let Some(dependency) = forbidden_windows_go_runtime_dependency(&dependencies) {
        return Err(format!(
            "Windows Go package imports non-system runtime {dependency}; link it statically"
        )
        .into());
    }
    Ok(())
}

fn forbidden_windows_go_runtime_dependency(dependencies: &str) -> Option<&'static str> {
    [
        "libunwind.dll",
        "libc++.dll",
        "libwinpthread-1.dll",
        "libgcc_s_seh-1.dll",
        "libgcc_s_sjlj-1.dll",
        "libgcc_s_dw2-1.dll",
    ]
    .into_iter()
    .find(|dependency| {
        dependencies
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case(dependency))
    })
}

fn prepare_csharp(
    target: &str,
    version: &str,
    repository: &Path,
    packages: &Path,
    work: &Path,
) -> Result<Prepared> {
    let feed = work.join("nuget-feed");
    let output = work.join("csharp-conformance");
    fs::create_dir_all(&feed)?;
    let nuget_config = work.join("NuGet.Config");
    fs::write(
        &nuget_config,
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<configuration>\n  <packageSources>\n    <clear />\n    <add key=\"revault-local\" value=\"{}\" />\n    <add key=\"nuget.org\" value=\"https://api.nuget.org/v3/index.json\" protocolVersion=\"3\" />\n  </packageSources>\n</configuration>\n",
            feed.display()
        ),
    )?;
    run_status(
        Command::new("dotnet")
            .arg("pack")
            .arg(packages.join("nuget/RevaultBindings.csproj"))
            .args(["-c", "Release", "-o"])
            .arg(&feed)
            .arg("--nologo"),
    )?;
    run_status(
        Command::new("dotnet")
            .arg("publish")
            .arg(repository.join("bindings/e2e/csharp/Conformance.csproj"))
            .args(["-c", "Release", "-o"])
            .arg(&output)
            .arg(format!("-p:RevaultVersion={version}"))
            .arg("--configfile")
            .arg(&nuget_config)
            .arg("--nologo"),
    )?;
    Ok(Prepared {
        program: PathBuf::from("dotnet"),
        args: vec![output.join("Conformance.dll").display().to_string()],
        native_root: output
            .join("runtimes")
            .join(dotnet_rid(target))
            .join("native"),
        native_file: dynamic_library(target),
        native_kind: "dynamic",
        environment: vec![],
    })
}

fn prepare_dart(target: &str, repository: &Path, packages: &Path, work: &Path) -> Result<Prepared> {
    let root = work.join("dart-tree");
    copy_tree(&packages.join("dart"), &root.join("bindings/dart"))?;
    copy_tree(
        &repository.join("bindings/e2e/dart"),
        &root.join("bindings/e2e/dart"),
    )?;
    let project = root.join("bindings/e2e/dart");
    run_status(
        Command::new("dart")
            .args(["pub", "get"])
            .current_dir(&project),
    )?;
    let install = work.join("dart-install");
    let program = install.join("bundle/bin").join(if cfg!(windows) {
        "conformance.exe"
    } else {
        "conformance"
    });
    run_status(
        Command::new("dart")
            .args(["build", "cli", "--target", "conformance.dart", "-o"])
            .arg(&install)
            .current_dir(&project),
    )?;
    let native_root = install.join("bundle/lib");
    Ok(Prepared {
        program,
        args: vec![],
        native_root,
        native_file: dynamic_library(target),
        native_kind: "dynamic",
        environment: vec![],
    })
}

fn prepare_php(target: &str, repository: &Path, packages: &Path, work: &Path) -> Result<Prepared> {
    let root = work.join("php-tree");
    copy_tree(&packages.join("composer"), &root.join("bindings/php"))?;
    copy_tree(
        &repository.join("bindings/e2e/php"),
        &root.join("bindings/e2e/php"),
    )?;
    let project = root.join("bindings/e2e/php");
    let mut composer = Command::new(if cfg!(windows) {
        "composer.bat"
    } else {
        "composer"
    });
    composer.args([
        "install",
        "--no-interaction",
        "--no-progress",
        "--optimize-autoloader",
    ]);
    composer.arg(if cfg!(windows) {
        "--prefer-source"
    } else {
        "--prefer-dist"
    });
    composer.current_dir(&project);
    run_status(&mut composer)?;
    Ok(Prepared {
        program: PathBuf::from(if cfg!(windows) { "php.exe" } else { "php" }),
        args: vec![
            "-d".into(),
            "ffi.enable=true".into(),
            project.join("conformance.php").display().to_string(),
        ],
        native_root: project
            .join("vendor/onepub/revault-api/native")
            .join(target),
        native_file: dynamic_library(target),
        native_kind: "dynamic",
        environment: vec![],
    })
}

fn prepare_ruby(target: &str, repository: &Path, packages: &Path, work: &Path) -> Result<Prepared> {
    let package = packages.join("ruby").join(target);
    let gem_home = work.join("ruby-gems");
    run_status(
        Command::new(if cfg!(windows) { "gem.cmd" } else { "gem" })
            .args(["build", "revault_api.gemspec"])
            .current_dir(&package),
    )?;
    let gem = one_file(&package, "gem")?;
    run_status(
        Command::new(if cfg!(windows) { "gem.cmd" } else { "gem" })
            .arg("install")
            .arg(gem)
            .args(["--no-document", "--install-dir"])
            .arg(&gem_home),
    )?;
    let native_root = find_parent(&gem_home, &dynamic_library(target))?;
    Ok(Prepared {
        program: PathBuf::from(if cfg!(windows) { "ruby.exe" } else { "ruby" }),
        args: vec![repository
            .join("bindings/e2e/ruby/conformance.rb")
            .display()
            .to_string()],
        native_root,
        native_file: dynamic_library(target),
        native_kind: "dynamic",
        environment: vec![
            ("GEM_HOME".into(), gem_home.display().to_string()),
            ("GEM_PATH".into(), gem_home.display().to_string()),
        ],
    })
}

fn prepare_lua(target: &str, repository: &Path, packages: &Path, work: &Path) -> Result<Prepared> {
    let package = packages.join("lua").join(target);
    let tree = work.join("lua-tree");
    let rockspec = find_named_package(&package, "revault_api-", "-1.rockspec")?;
    run_status(
        Command::new("luarocks")
            .args(["--lua-version", "5.1", "make"])
            .arg("--tree")
            .arg(&tree)
            .arg(rockspec)
            .current_dir(&package),
    )?;
    let native_root = find_parent(&tree, &dynamic_library(target))?;
    let lua_path = format!(
        "{}{}?.lua;{}{}?{}init.lua;;",
        tree.join("share/lua/5.1").display(),
        std::path::MAIN_SEPARATOR,
        tree.join("share/lua/5.1").display(),
        std::path::MAIN_SEPARATOR,
        std::path::MAIN_SEPARATOR
    );
    let lua_cpath = format!(
        "{}{}?.{};;",
        native_root.display(),
        std::path::MAIN_SEPARATOR,
        if cfg!(windows) { "dll" } else { "so" }
    );
    Ok(Prepared {
        program: PathBuf::from(if cfg!(windows) { "lua.exe" } else { "luajit" }),
        args: vec![repository
            .join("bindings/e2e/lua/conformance.lua")
            .display()
            .to_string()],
        native_root,
        native_file: dynamic_library(target),
        native_kind: "dynamic",
        environment: vec![
            ("LUA_PATH".into(), lua_path),
            ("LUA_CPATH".into(), lua_cpath),
        ],
    })
}

fn find_named_package(directory: &Path, prefix: &str, suffix: &str) -> Result<PathBuf> {
    let mut matches = fs::read_dir(directory)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(prefix) && name.ends_with(suffix))
        });
    let path = matches
        .next()
        .ok_or_else(|| format!("{} has no {prefix}*{suffix} package", directory.display()))?;
    if matches.next().is_some() {
        return Err(format!(
            "{} has multiple {prefix}*{suffix} packages",
            directory.display()
        )
        .into());
    }
    Ok(path)
}

fn prepare_gradle(
    kotlin: bool,
    target: &str,
    version: &str,
    repository: &Path,
    packages: &Path,
    work: &Path,
) -> Result<Prepared> {
    let java_toolchain = if target == "windows-aarch64-msvc" {
        "23"
    } else {
        "22"
    };
    run_status(
        Command::new(gradle())
            .arg("-p")
            .arg(packages.join("maven/java"))
            .arg(format!("-PjavaToolchain={java_toolchain}"))
            .args(["--daemon", "publishToMavenLocal"]),
    )?;
    if kotlin {
        run_status(
            Command::new(gradle())
                .arg("-p")
                .arg(packages.join("maven/kotlin"))
                .arg(format!("-PjavaToolchain={java_toolchain}"))
                .args(["--daemon", "publishToMavenLocal"]),
        )?;
    }
    let project = repository.join(if kotlin {
        "bindings/e2e/kotlin"
    } else {
        "bindings/e2e/java"
    });
    run_status(
        Command::new(gradle())
            .arg("-p")
            .arg(&project)
            .arg(format!("-PrevaultVersion={version}"))
            .arg(format!("-PjavaToolchain={java_toolchain}"))
            .args(["--daemon", "installDist"]),
    )?;
    let name = if kotlin {
        "revault-api-kotlin-conformance"
    } else {
        "revault-api-java-conformance"
    };
    let program = project
        .join("build/install")
        .join(name)
        .join("bin")
        .join(if cfg!(windows) {
            format!("{name}.bat")
        } else {
            name.into()
        });
    let native_root = work
        .join(if kotlin {
            "kotlin-native"
        } else {
            "java-native"
        })
        .join("revault-native");
    let extraction_root = native_root
        .parent()
        .ok_or("native extraction root has no parent")?;
    let java_options = format!(
        "-Djava.io.tmpdir={} -Drevault.keepExtracted=true",
        extraction_root.display()
    );
    Ok(Prepared {
        program,
        args: vec![],
        native_root,
        native_file: dynamic_library(target),
        native_kind: "dynamic",
        environment: vec![("JAVA_TOOL_OPTIONS".into(), java_options)],
    })
}

fn prepare_swift(target: &str, packages: &Path, work: &Path, archive: &Path) -> Result<Prepared> {
    let install = crate::release::install_archive(archive, &work.join("swift-native"))?;
    let package = work.join("swift-package");
    copy_tree(&packages.join("swift"), &package)?;
    run_status(
        Command::new("swift")
            .args(["build", "-c", "release", "--package-path"])
            .arg(&package)
            .arg("-Xlinker")
            .arg(format!("-L{}", install.prefix.join("lib").display()))
            .env("LIBRARY_PATH", install.prefix.join("lib")),
    )?;
    let output = Command::new("swift")
        .args([
            "build",
            "-c",
            "release",
            "--show-bin-path",
            "--package-path",
        ])
        .arg(&package)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "failed to locate Swift build products: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let program =
        PathBuf::from(String::from_utf8(output.stdout)?.trim()).join("revault-swift-conformance");
    Ok(dynamic_prepared(
        program,
        vec![],
        install.prefix.join("lib"),
        &dynamic_library(target),
    ))
}

fn dynamic_prepared(
    program: PathBuf,
    args: Vec<String>,
    native_root: PathBuf,
    native_file: &str,
) -> Prepared {
    let variable = if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let separator = if cfg!(windows) { ";" } else { ":" };
    let existing = std::env::var(variable).unwrap_or_default();
    Prepared {
        program,
        args,
        native_root: native_root.clone(),
        native_file: native_file.into(),
        native_kind: "dynamic",
        environment: vec![(
            variable.into(),
            format!("{}{separator}{existing}", native_root.display()),
        )],
    }
}

fn dynamic_library(target: &str) -> String {
    if target.starts_with("windows-") {
        "revault_api.dll"
    } else if target.starts_with("macos-") {
        "librevault_api.dylib"
    } else {
        "librevault_api.so"
    }
    .into()
}

fn static_library(target: &str) -> String {
    if target.starts_with("windows-") {
        "librevault_api_go.a"
    } else {
        "librevault_api.a"
    }
    .into()
}

fn php_runtime_target(requested_target: &str) -> Result<String> {
    if !cfg!(windows) {
        return Ok(requested_target.to_string());
    }
    let output = Command::new("php.exe")
        .args(["-r", "echo strtolower(php_uname('m')); "])
        .output()?;
    if !output.status.success() {
        return Err("failed to determine the PHP process architecture".into());
    }
    let architecture = String::from_utf8(output.stdout)?.trim().to_string();
    windows_target_for_architecture(&architecture)
}

fn windows_target_for_architecture(architecture: &str) -> Result<String> {
    match architecture {
        "amd64" | "x86_64" => Ok("windows-x86_64-msvc".into()),
        "arm64" | "aarch64" => Ok("windows-aarch64-msvc".into()),
        _ => Err(format!("unsupported Windows PHP process architecture: {architecture}").into()),
    }
}

fn dotnet_rid(target: &str) -> &'static str {
    match target {
        "linux-x86_64-gnu" => "linux-x64",
        "linux-aarch64-gnu" => "linux-arm64",
        "macos-x86_64" => "osx-x64",
        "macos-aarch64" => "osx-arm64",
        "windows-x86_64-msvc" => "win-x64",
        "windows-aarch64-msvc" => "win-arm64",
        _ => unreachable!(),
    }
}

fn executable(build: &Path, name: &str) -> PathBuf {
    if cfg!(windows) {
        build.join("Release").join(format!("{name}.exe"))
    } else {
        build.join(name)
    }
}

fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}
fn gradle() -> &'static str {
    if cfg!(windows) {
        "gradle.bat"
    } else {
        "gradle"
    }
}

fn npm() -> &'static str {
    if cfg!(windows) {
        "npm.cmd"
    } else {
        "npm"
    }
}

fn esbuild_platform_package() -> Result<&'static str> {
    if cfg!(target_os = "linux") && cfg!(target_arch = "x86_64") {
        Ok("@esbuild/linux-x64")
    } else if cfg!(target_os = "linux") && cfg!(target_arch = "aarch64") {
        Ok("@esbuild/linux-arm64")
    } else if cfg!(target_os = "macos") && cfg!(target_arch = "x86_64") {
        Ok("@esbuild/darwin-x64")
    } else if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
        Ok("@esbuild/darwin-arm64")
    } else if cfg!(target_os = "windows") && cfg!(target_arch = "x86_64") {
        Ok("@esbuild/win32-x64")
    } else if cfg!(target_os = "windows") && cfg!(target_arch = "aarch64") {
        Ok("@esbuild/win32-arm64")
    } else {
        Err("unsupported host platform for esbuild package".into())
    }
}

fn run_status(command: &mut Command) -> Result {
    let display = format!("{command:?}");
    let mut child = command.spawn()?;
    let timeout = Duration::from_secs(900);
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Err(format!(
                "package preparation timed out after {} seconds: {display}",
                timeout.as_secs()
            )
            .into());
        }
        thread::sleep(Duration::from_millis(100));
    };
    if status.success() {
        Ok(())
    } else {
        Err(format!("command failed ({status}): {display}").into())
    }
}

fn files_with_extension(root: &Path, extension: &str) -> Result<Vec<PathBuf>> {
    let mut files: Vec<_> = fs::read_dir(root)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension() == Some(OsStr::new(extension)))
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("no .{extension} files under {}", root.display()).into());
    }
    Ok(files)
}

fn one_file(root: &Path, extension: &str) -> Result<PathBuf> {
    let files = files_with_extension(root, extension)?;
    if files.len() != 1 {
        return Err(format!("expected one .{extension} file under {}", root.display()).into());
    }
    Ok(files[0].clone())
}

fn find_parent(root: &Path, name: &str) -> Result<PathBuf> {
    let matches: Vec<_> = WalkDir::new(root)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file() && entry.file_name() == OsStr::new(name))
        .map(|entry| entry.path().parent().unwrap().to_path_buf())
        .collect();
    if matches.len() != 1 {
        return Err(format!(
            "expected one {name} under {}, found {}",
            root.display(),
            matches.len()
        )
        .into());
    }
    Ok(matches[0].clone())
}

fn copy_tree(source: &Path, destination: &Path) -> Result {
    for entry in WalkDir::new(source) {
        let entry = entry?;
        let relative = entry.path().strip_prefix(source)?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        let output = destination.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(output)?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), output)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_php_carrier_matches_the_process_architecture() {
        assert_eq!(
            windows_target_for_architecture("amd64").unwrap(),
            "windows-x86_64-msvc"
        );
        assert_eq!(
            windows_target_for_architecture("arm64").unwrap(),
            "windows-aarch64-msvc"
        );
        assert!(windows_target_for_architecture("ia64").is_err());
    }

    #[test]
    fn windows_go_rejects_dynamic_toolchain_runtimes() {
        let system_only = "KERNEL32.dll\napi-ms-win-crt-runtime-l1-1-0.dll\nntdll.dll\n";
        assert_eq!(forbidden_windows_go_runtime_dependency(system_only), None);

        for dependency in [
            "libunwind.dll",
            "libc++.dll",
            "libwinpthread-1.dll",
            "libgcc_s_seh-1.dll",
            "libgcc_s_sjlj-1.dll",
            "libgcc_s_dw2-1.dll",
        ] {
            let dumpbin = format!("Image has the following dependencies:\n  {dependency}\n");
            assert_eq!(
                forbidden_windows_go_runtime_dependency(&dumpbin),
                Some(dependency)
            );
        }
        assert_eq!(
            forbidden_windows_go_runtime_dependency("  LIBUNWIND.DLL\n"),
            Some("libunwind.dll")
        );
    }
}
