//! Human-operated security-key qualification. A successful CI simulation is
//! never accepted as a physical-device result.
use super::{main_contains_candidate, output, string, Candidate, GitHub, Scope};
use crate::Result;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(crate) mod operator;

const WORKFLOW: &str = "hardware-qualification.yml";
const ARTIFACT: &str = "hardware-qualification";
const REPORT: &str = "hardware-report.json";
const ENVIRONMENT: &str = "hardware-qualification";
// Repository owner, verified by stable GitHub account ID. Changing this is a
// reviewed policy change; the Actions bot or a free-form name cannot approve.
const MAINTAINER_ID: u64 = 900408;
const PLATFORMS: [&str; 3] = ["linux", "macos", "windows"];
const CHECKS: [&str; 14] = [
    "independent_primary_spare",
    "pin_and_touch",
    "named_device_selection",
    "fresh_read_and_signed_write",
    "denial_and_expiry",
    "unplug_and_reconnect",
    "unavailable_or_unsupported_provider",
    "no_automatic_pin_retry",
    "failure_preserves_enrolment_and_bytes",
    "concurrent_requests_do_not_cross",
    "desktop_lock_suspend_and_agent_restart",
    "clean_account_backup_restore_refuses_without_factor",
    "recovery_preserves_identity_and_signed_update",
    "old_recovery_code_and_backup_controls",
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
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
    os_build: String,
    provider: String,
    primary_model: String,
    primary_firmware: String,
    spare_model: String,
    spare_firmware: String,
    replacement_model: String,
    replacement_firmware: String,
    verification_policy: String,
    checks: BTreeMap<String, bool>,
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn hex_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit())
}

fn metadata(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 100 && !value.chars().any(char::is_control)
}

fn valid_target(platform: &str, target: &str, provider: &str) -> bool {
    match platform {
        "linux" => {
            provider == "USB CTAP2"
                && matches!(
                    target,
                    "x86_64-unknown-linux-gnu" | "aarch64-unknown-linux-gnu"
                )
        }
        "macos" => {
            provider == "USB CTAP2"
                && matches!(target, "x86_64-apple-darwin" | "aarch64-apple-darwin")
        }
        "windows" => provider == "Windows WebAuthn" && target == "x86_64-pc-windows-msvc",
        _ => false,
    }
}

fn validate_report(bytes: &[u8], candidate: &Candidate) -> Result<Report> {
    if bytes.len() > 16_384 {
        return Err("Hardware qualification report is too large".into());
    }
    let report: Report = serde_json::from_slice(bytes)?;
    let seal_sha256 = sha256(&serde_json::to_vec_pretty(candidate)?);
    if report.schema != 1
        || report.candidate_run != candidate.run_id
        || report.source_sha != candidate.source_sha
        || report.seal_sha256 != seal_sha256
        || candidate.scope == Scope::Bindings
    {
        return Err("Hardware report does not identify this exact sealed CLI candidate".into());
    }
    if !valid_target(&report.platform, &report.target, &report.provider)
        || report.verification_policy != "PIN and touch"
        || !hex_digest(&report.archive_sha256)
        || !hex_digest(&report.binary_sha256)
        || [
            &report.os_build,
            &report.primary_model,
            &report.primary_firmware,
            &report.spare_model,
            &report.spare_firmware,
            &report.replacement_model,
            &report.replacement_firmware,
        ]
        .iter()
        .any(|value| !metadata(value))
    {
        return Err("Hardware platform/provider/key details are incomplete or unsupported".into());
    }
    let artifact_name = format!("artifacts-build-local-{}", report.target);
    if !candidate.artifacts.iter().any(|artifact| {
        artifact.name == artifact_name
            && artifact.id == report.artifact_id
            && artifact.digest == report.artifact_digest
    }) {
        return Err("Hardware report does not match the sealed platform artifact".into());
    }
    let expected: BTreeSet<_> = CHECKS.iter().copied().collect();
    if report
        .checks
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != expected
        || report.checks.values().any(|result| !result)
    {
        return Err("Every required hardware check must explicitly pass; no skipped tests".into());
    }
    Ok(report)
}

pub(super) fn check_report(gh: &GitHub, candidate: &Candidate, path: &Path) -> Result<()> {
    let bytes = std::fs::read(path)?;
    let report = validate_report(&bytes, candidate)?;
    if std::env::var("GITHUB_SHA")? != candidate.source_sha {
        return Err("Qualification workflow must use the immutable candidate source".into());
    }
    let reference = gh.api(&format!("git/ref/heads/{}", candidate.source_ref))?;
    if reference["object"]["sha"] != candidate.source_sha {
        return Err("Candidate branch moved; qualification refused".into());
    }
    println!(
        "Candidate {} · {} · {}\nReview the actual test results. Required environment approval comment: QUALIFY {}",
        candidate.run_id,
        report.platform,
        candidate.source_sha,
        sha256(&bytes)
    );
    Ok(())
}

fn authorised_review(reviews: &Value, digest: &str) -> bool {
    let expected_comment = format!("QUALIFY {digest}");
    let Some(rows) = reviews.as_array() else {
        return false;
    };
    let relevant: Vec<_> = rows
        .iter()
        .filter(|review| {
            review["environments"]
                .as_array()
                .is_some_and(|envs| envs.iter().any(|env| env["name"] == ENVIRONMENT))
        })
        .collect();
    // Exactly one reviewed deployment, explicitly approved by the known
    // human account with a digest-bound comment. A bypass/no review, denial,
    // conflicting review, or an unrelated environment can never qualify.
    relevant.len() == 1
        && relevant[0]["state"] == "approved"
        && relevant[0]["comment"] == expected_comment
        && relevant[0]["user"]["id"].as_u64() == Some(MAINTAINER_ID)
        && relevant[0]["user"]["type"] == "User"
}

fn qualifying_run(run: &Value, candidate: &Candidate) -> bool {
    run["conclusion"] == "success"
        && run["event"] == "workflow_dispatch"
        && run["path"] == format!(".github/workflows/{WORKFLOW}")
        && run["head_sha"] == candidate.source_sha
        && run["head_branch"] == candidate.source_ref
        && run["actor"]["id"].as_u64() == Some(MAINTAINER_ID)
        && run["triggering_actor"]["id"].as_u64() == Some(MAINTAINER_ID)
        // Approval from a prior attempt must not authorise replaced artifacts.
        && run["run_attempt"].as_u64() == Some(1)
}

fn receipt(gh: &GitHub, run_id: u64, candidate: &Candidate) -> Result<Report> {
    let run = gh.api(&format!("actions/runs/{run_id}"))?;
    if !qualifying_run(&run, candidate) {
        return Err("Qualification run lacks immutable maintainer provenance".into());
    }
    let artifacts = gh.artifacts(run_id)?;
    let mut matching = artifacts
        .iter()
        .filter(|artifact| artifact.name == ARTIFACT);
    let artifact = matching.next().ok_or("No qualification receipt artifact")?;
    if matching.next().is_some() || !hex_digest(artifact.digest.trim_start_matches("sha256:")) {
        return Err("Qualification receipt artifact is ambiguous or invalid".into());
    }
    // Download the immutable artifact by numeric ID and verify its actual ZIP
    // bytes against GitHub's digest, not merely an extracted file with its name.
    let path = tempfile::tempdir()?;
    let archive = path.path().join("receipt.zip");
    operator::download(gh, artifact, &archive, 65_536)?;
    let bytes = std::fs::read(archive)?;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    if zip.len() != 1 {
        return Err("Qualification receipt must contain exactly one report".into());
    }
    let mut entry = zip.by_name(REPORT)?;
    if entry.size() > 16_384 {
        return Err("Qualification receipt report exceeds expected size".into());
    }
    let mut report_bytes = Vec::new();
    use std::io::Read;
    entry.read_to_end(&mut report_bytes)?;
    let report = validate_report(&report_bytes, candidate)?;
    let approvals = gh.api(&format!("actions/runs/{run_id}/approvals"))?;
    if !authorised_review(&approvals, &sha256(&report_bytes)) {
        return Err(
            "Qualification is missing the maintainer's digest-bound environment approval".into(),
        );
    }
    Ok(report)
}

// Reuse only for narrowly classified changes to documentation and test files,
// or version-only release metadata. Never reuse for release workflow, build
// settings, source/dependency changes, unknown paths, or a truncated compare.
fn safe_path(path: &str) -> bool {
    path.starts_with("docs/")
        || path.starts_with("manual/")
        || path.starts_with("release-notes/")
        || path == "bindings/dart/CHANGELOG.md"
        || (path.starts_with("rust/") && path.split('/').nth(2) == Some("tests"))
}

fn normalize_manifest(content: &str) -> Result<String> {
    let mut document = content.parse::<toml_edit::DocumentMut>()?;
    if let Some(package) = document.get_mut("package").and_then(|x| x.as_table_mut()) {
        package.remove("version");
    }
    // Remove only version requirements from explicitly local path
    // dependencies. Registry-only versions, features, paths and all other
    // manifest data must remain unchanged.
    fn walk(table: &mut toml_edit::Table) {
        for (name, item) in table.iter_mut() {
            if matches!(
                name.get(),
                "dependencies" | "dev-dependencies" | "build-dependencies"
            ) {
                if let Some(deps) = item.as_table_mut() {
                    for (_, dep) in deps.iter_mut() {
                        if let Some(inline) = dep.as_inline_table_mut() {
                            if inline.contains_key("path") {
                                inline.remove("version");
                            }
                        } else if let Some(dep) = dep.as_table_mut() {
                            if dep.contains_key("path") {
                                dep.remove("version");
                            }
                        }
                    }
                }
            }
            if let Some(child) = item.as_table_mut() {
                walk(child);
            }
        }
    }
    walk(document.as_table_mut());
    Ok(document.to_string())
}

fn normalize_lock(content: &str) -> Result<String> {
    let mut document = content.parse::<toml_edit::DocumentMut>()?;
    if let Some(packages) = document
        .get_mut("package")
        .and_then(|x| x.as_array_of_tables_mut())
    {
        let local = packages
            .iter()
            .filter_map(|package| {
                (!package.contains_key("source") && !package.contains_key("checksum"))
                    .then(|| {
                        let name = package.get("name")?.as_str()?;
                        let version = package.get("version")?.as_str()?;
                        Some((format!("{name} {version}"), name.to_owned()))
                    })
                    .flatten()
            })
            .collect::<BTreeMap<_, _>>();
        for package in packages.iter_mut() {
            if !package.contains_key("source") && !package.contains_key("checksum") {
                package.remove("version");
            }
            if let Some(dependencies) = package
                .get_mut("dependencies")
                .and_then(|x| x.as_array_mut())
            {
                for value in dependencies.iter_mut() {
                    // Cargo adds a version suffix to disambiguate local
                    // and registry packages. Never remove a registry-source
                    // suffix or an unknown package version.
                    if let Some(name) = value.as_str().and_then(|dep| local.get(dep)) {
                        *value = toml_edit::Value::from(name.as_str());
                    }
                }
            }
        }
    }
    Ok(document.to_string())
}

fn normalize_dart_pubspec(content: &str) -> Result<String> {
    let mut lines = Vec::new();
    let mut version = None;
    for line in content.lines() {
        if let Some(value) = line.strip_prefix("version: ") {
            semver::Version::parse(value)?;
            if version.replace(value).is_some() {
                return Err("Duplicate Dart package version".into());
            }
            lines.push("version: <release>");
        } else {
            lines.push(line);
        }
    }
    version.ok_or("Missing Dart package version")?;
    Ok(lines.join("\n"))
}

fn normalize_dart_generated_version(content: &str) -> Result<String> {
    const PREFIX: &str = "/// GENERATED BY revault-tool release prepare. Do not modify.\n/// Package version.\nString packageVersion = '";
    let version = content
        .strip_prefix(PREFIX)
        .and_then(|text| text.trim_end().strip_suffix("';"))
        .ok_or("Unexpected Dart generated version file")?;
    semver::Version::parse(version)?;
    Ok(PREFIX.into())
}

fn raw_file(gh: &GitHub, path: &str, sha: &str) -> Result<String> {
    output(
        &gh.root,
        "gh",
        &[
            "api",
            "-H",
            "Accept: application/vnd.github.raw+json",
            &format!("repos/{}/contents/{path}?ref={sha}", gh.repo),
        ],
    )
}

fn reusable(gh: &GitHub, old: &Candidate, current: &Candidate) -> Result<bool> {
    let compare = gh.api(&format!(
        "compare/{}...{}",
        old.source_sha, current.source_sha
    ))?;
    if !main_contains_candidate(&compare, &old.source_sha) {
        return Ok(false);
    }
    let Some(files) = compare["files"].as_array() else {
        return Ok(false);
    };
    if files.len() >= 300 {
        return Ok(false);
    }
    for file in files {
        let name = string(file, "filename")?;
        let safe = safe_path(&name) && file["previous_filename"].as_str().is_none_or(safe_path);
        if safe {
            continue;
        }
        let normalise: fn(&str) -> Result<String> =
            if name == "Cargo.lock" || name.ends_with("/Cargo.lock") {
                normalize_lock
            } else if name == "Cargo.toml" || name.ends_with("/Cargo.toml") {
                normalize_manifest
            } else if name == "bindings/dart/pubspec.yaml" {
                normalize_dart_pubspec
            } else if name == "bindings/dart/lib/src/version/version.g.dart" {
                normalize_dart_generated_version
            } else {
                return Ok(false);
            };
        if file["status"] != "modified"
            || normalise(&raw_file(gh, &name, &old.source_sha)?)?
                != normalise(&raw_file(gh, &name, &current.source_sha)?)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn require(gh: &GitHub, candidate: &Candidate) -> Result<()> {
    // Discover recent qualification attempts, including pending and denied
    // ones. A newer failed/denied attempt must supersede an older receipt for
    // that platform. Never fall back to another candidate after qualification
    // of this exact candidate has been started but is incomplete.
    let runs = gh
        .api(&format!(
            "actions/workflows/{WORKFLOW}/runs?event=workflow_dispatch&per_page=100"
        ))
        .map_err(|error| format!("Hardware qualification workflow is unavailable: {error}"))?;
    let rows = runs["workflow_runs"]
        .as_array()
        .ok_or("Missing qualification runs")?;
    let mut by_candidate: BTreeMap<u64, BTreeMap<&str, u64>> = BTreeMap::new();
    // GitHub returns newest runs first.
    for run in rows {
        let Some(title) = run["display_title"].as_str() else {
            continue;
        };
        let Some(qualified) = title.strip_prefix("qualify hardware candidate ") else {
            continue;
        };
        let Some((id, platform)) = qualified.split_once(' ') else {
            continue;
        };
        if PLATFORMS.contains(&platform) {
            if let (Ok(id), Some(run_id)) = (id.parse::<u64>(), run["id"].as_u64()) {
                by_candidate
                    .entry(id)
                    .or_default()
                    .entry(platform)
                    .or_insert(run_id);
            }
        }
    }
    let mut errors = Vec::new();
    let ids = if by_candidate.contains_key(&candidate.run_id) {
        vec![candidate.run_id]
    } else {
        by_candidate.keys().rev().copied().collect::<Vec<_>>()
    };
    for id in ids {
        let Some(run_ids) = by_candidate.get(&id) else {
            continue;
        };
        if run_ids.len() < PLATFORMS.len() {
            if id == candidate.run_id {
                errors.push(format!(
                    "reports submitted for: {}",
                    run_ids.keys().copied().collect::<Vec<_>>().join(", ")
                ));
            }
            continue;
        }
        let older;
        let checked = if id == candidate.run_id {
            candidate
        } else {
            older = match gh.load(id) {
                Ok(value) => value,
                Err(_) => continue,
            };
            if !reusable(gh, &older, candidate).unwrap_or(false) {
                continue;
            }
            &older
        };
        let mut passed = BTreeSet::new();
        for (platform, run_id) in run_ids {
            match receipt(gh, *run_id, checked) {
                Ok(report) if report.platform == *platform => {
                    passed.insert(report.platform);
                }
                result if id == candidate.run_id => {
                    let reason = match result {
                        Ok(_) => "platform differs from the workflow's qualification input".into(),
                        Err(error) => error.to_string(),
                    };
                    errors.push(format!("{platform} run {run_id}: {reason}"));
                }
                _ => {}
            }
        }
        if PLATFORMS.iter().all(|platform| passed.contains(*platform)) {
            if id == candidate.run_id {
                println!("Verified human hardware qualification for exact candidate {id}");
            } else {
                println!("Reused qualified candidate {id}: only documentation/test/version metadata changed");
            }
            return Ok(());
        }
    }
    Err(format!("Hardware qualification is incomplete for candidate {}: Linux, macOS and Windows require verified reports and maintainer approvals. See docs/profile-qualification.md. For a changed bindings-only candidate prepare a CLI/all candidate first.{}",
        candidate.run_id, if errors.is_empty() { String::new() } else { format!("\n{}", errors.join("\n")) }).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_requires_exact_candidate_platform_artifact_and_all_checks() {
        let candidate = Candidate {
            schema: 1,
            repository: "org/repo".into(),
            run_id: 42,
            source_sha: "a".repeat(40),
            source_ref: "release-candidates/test".into(),
            scope: Scope::Cli,
            cli_version: "0.7.0".into(),
            bindings_version: "".into(),
            artifacts: vec![super::super::Artifact {
                id: 7,
                name: "artifacts-build-local-x86_64-unknown-linux-gnu".into(),
                digest: format!("sha256:{}", "a".repeat(64)),
            }],
        };
        let report = serde_json::json!({
            "schema":1, "candidate_run":candidate.run_id,
            "source_sha":candidate.source_sha,
            "seal_sha256":sha256(&serde_json::to_vec_pretty(&candidate).unwrap()),
            "artifact_id":candidate.artifacts[0].id,
            "artifact_digest":candidate.artifacts[0].digest,
            "platform":"linux", "target":"x86_64-unknown-linux-gnu",
            "archive_sha256":"a".repeat(64), "binary_sha256":"b".repeat(64),
            "os_build":"Ubuntu disposable test", "provider":"USB CTAP2",
            "primary_model":"Test A", "primary_firmware":"1",
            "spare_model":"Test B", "spare_firmware":"2",
            "replacement_model":"Test C", "replacement_firmware":"3",
            "verification_policy":"PIN and touch",
            "checks":CHECKS.iter().map(|name| (*name, true)).collect::<BTreeMap<_,_>>()
        });
        let check = |value: &Value| {
            validate_report(&serde_json::to_vec(value).unwrap(), &candidate).is_ok()
        };
        assert!(check(&report));
        for (key, bad) in [
            ("source_sha", serde_json::json!("0".repeat(40))),
            ("seal_sha256", serde_json::json!("0".repeat(64))),
            ("artifact_id", serde_json::json!(99999)),
            (
                "artifact_digest",
                serde_json::json!(format!("sha256:{}", "0".repeat(64))),
            ),
            ("provider", serde_json::json!("fake")),
            ("platform", serde_json::json!("windows")),
            ("verification_policy", serde_json::json!("Touch only")),
        ] {
            let mut wrong = report.clone();
            wrong[key] = bad;
            assert!(!check(&wrong), "{key} replacement must fail");
        }
        let mut failed = report.clone();
        failed["checks"][CHECKS[0]] = serde_json::json!(false);
        assert!(!check(&failed));
        let mut missing = report;
        missing["checks"].as_object_mut().unwrap().remove(CHECKS[0]);
        assert!(!check(&missing));
    }
    #[test]
    fn rejects_missing_or_wrong_review() {
        let comment = format!("QUALIFY {}", "a".repeat(64));
        let review = serde_json::json!([{
            "state":"approved", "comment":comment,
            "user":{"id":MAINTAINER_ID,"type":"User"},
            "environments":[{"name":ENVIRONMENT}]
        }]);
        assert!(authorised_review(&review, &"a".repeat(64)));
        assert!(!authorised_review(&review, &"b".repeat(64)));
        assert!(!authorised_review(&serde_json::json!([]), &"a".repeat(64)));
        let mut denied = review.clone();
        denied[0]["state"] = serde_json::json!("rejected");
        assert!(!authorised_review(&denied, &"a".repeat(64)));
        let mut bot = review;
        bot[0]["user"]["id"] = serde_json::json!(41898282);
        assert!(!authorised_review(&bot, &"a".repeat(64)));
    }
    #[test]
    fn generated_versions_do_not_require_repeating_hardware_checks() {
        let before = "version = 4\n[[package]]\nname = 'local'\nversion = '1.0.0'\n[[package]]\nname = 'registry'\nversion = '1.0.0'\nsource = 'registry+https://example.invalid'\nchecksum = 'fixed'\ndependencies = ['local 1.0.0']\n";
        let after = before
            .replacen("1.0.0", "1.0.1", 1)
            .replace("local 1.0.0", "local 1.0.1");
        assert_eq!(
            normalize_lock(before).unwrap(),
            normalize_lock(&after).unwrap()
        );
        assert_ne!(
            normalize_lock(before).unwrap(),
            normalize_lock(&after.replace("checksum = 'fixed'", "checksum = 'changed'")).unwrap()
        );
        let pubspec = "name: revault_api\nversion: 0.7.0\ndependencies:\n  external: 1.0.0\n";
        assert_eq!(
            normalize_dart_pubspec(pubspec).unwrap(),
            normalize_dart_pubspec(&pubspec.replace("0.7.0", "0.7.1")).unwrap()
        );
        assert_ne!(
            normalize_dart_pubspec(pubspec).unwrap(),
            normalize_dart_pubspec(&pubspec.replace("1.0.0", "1.0.1")).unwrap()
        );
        let generated = "/// GENERATED BY revault-tool release prepare. Do not modify.\n/// Package version.\nString packageVersion = '0.7.0';\n";
        assert_eq!(
            normalize_dart_generated_version(generated).unwrap(),
            normalize_dart_generated_version(&generated.replace("0.7.0", "0.7.1")).unwrap()
        );
        assert!(normalize_dart_generated_version(&format!("{generated}int bypass = 1;")).is_err());
    }
    #[test]
    fn version_only_changes_are_classified_narrowly() {
        let before = "[package]\nname='thing'\nversion='1.0'\n[dependencies]\nlocal={path='../local',version='2'}\nregistry='3'\n";
        let after = before.replace("'1.0'", "'1.1'").replace("'2'", "'2.1'");
        assert_eq!(
            normalize_manifest(before).unwrap(),
            normalize_manifest(&after).unwrap()
        );
        assert_ne!(
            normalize_manifest(before).unwrap(),
            normalize_manifest(&after.replace("'3'", "'4'")).unwrap()
        );
        assert!(!safe_path(".github/workflows/release-candidate.yml"));
        assert!(!safe_path("rust/revault_cli/src/protected.rs"));
        assert!(safe_path("rust/revault_cli/tests/physical.rs"));
    }
}
