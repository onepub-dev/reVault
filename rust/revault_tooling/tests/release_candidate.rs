//! Exercise the public release CLI with real local Git state and a Rust GitHub
//! subprocess fixture. Remote CI cannot be created by a local regression test.
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};
use tempfile::{tempdir, TempDir};

// Model a candidate on the current public line, even when the migration
// source is a published CLI from an older line.
fn candidate_version() -> &'static str {
    static DECLARATION: OnceLock<Value> = OnceLock::new();
    DECLARATION.get_or_init(|| {
        serde_json::from_str(include_str!("../../release-compatibility.json")).unwrap()
    })["public_line"]
        .as_str()
        .unwrap()
}

fn mock() -> &'static Path {
    static MOCK: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    &MOCK
        .get_or_init(|| {
            let dir = tempdir().unwrap();
            let exe = dir
                .path()
                .join(format!("gh{}", std::env::consts::EXE_SUFFIX));
            assert!(Command::new("rustc")
                .args([
                    "--edition",
                    "2021",
                    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/mock_gh.rs"),
                    "-o"
                ])
                .arg(&exe)
                .status()
                .unwrap()
                .success());
            (dir, exe)
        })
        .1
}
struct Fixture {
    dir: TempDir,
    sha: String,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let root = dir.path();
        git(root, &["init"]);
        git(root, &["config", "user.name", "Release Test"]);
        git(root, &["config", "user.email", "release@example.invalid"]);
        fs::write(root.join("source"), "reviewed source").unwrap();
        git(root, &["add", "source"]);
        git(root, &["commit", "-m", "Reviewed source"]);
        let sha = git(root, &["rev-parse", "HEAD"]);
        // Seal the same struct field ordering that the real candidate driver
        // uses. Report digests are bound to these exact manifest bytes.
        #[derive(Serialize)]
        struct Artifact {
            id: u64,
            name: String,
            digest: String,
        }
        #[derive(Serialize)]
        struct Candidate<'a> {
            schema: u32,
            repository: &'a str,
            run_id: u64,
            source_sha: &'a str,
            source_ref: &'a str,
            scope: &'a str,
            cli_version: &'a str,
            bindings_version: &'a str,
            artifacts: Vec<Artifact>,
        }
        let platforms = [
            ("linux", "x86_64-unknown-linux-gnu", "USB CTAP2"),
            ("macos", "aarch64-apple-darwin", "USB CTAP2"),
            ("windows", "x86_64-pc-windows-msvc", "Windows WebAuthn"),
        ];
        let mut artifacts = Vec::new();
        for (index, (_, target, _)) in platforms.iter().enumerate() {
            artifacts.push(Artifact {
                id: index as u64 + 1,
                name: format!("artifacts-build-local-{target}"),
                digest: format!("sha256:{}", "b".repeat(64)),
            });
        }
        artifacts.push(Artifact {
            id: 4,
            name: "crate-identity-verification".into(),
            digest: format!("sha256:{}", "c".repeat(64)),
        });
        let candidate = Candidate {
            schema: 1,
            repository: "org/repo",
            run_id: 42,
            source_sha: &sha,
            source_ref: "release-candidates/test",
            scope: "all",
            cli_version: candidate_version(),
            bindings_version: candidate_version(),
            artifacts,
        };
        let raw = serde_json::to_vec_pretty(&candidate).unwrap();
        fs::write(root.join("candidate.json"), &raw).unwrap();
        write(
            root,
            "artifacts.json",
            json!({"artifacts": candidate.artifacts.iter()
            .map(|artifact| json!({"id":artifact.id,"name":artifact.name,"digest":artifact.digest,"expired":false}))
            .collect::<Vec<_>>() }),
        );
        let mut hardware_runs = Vec::new();
        for (index, (platform, target, provider)) in platforms.iter().enumerate() {
            let report = json!({
                "schema":1, "candidate_run":42,"source_sha":sha,"seal_sha256":sha256(&raw),
                "artifact_id":candidate.artifacts[index].id, "artifact_digest":candidate.artifacts[index].digest,
                "platform":platform,"target":target,"archive_sha256":"c".repeat(64),"binary_sha256":"d".repeat(64),
                "os_build":"Fixture", "provider":provider, "primary_model":"Fixture A", "primary_firmware":"1",
                "spare_model":"Fixture B", "spare_firmware":"2", "replacement_model":"Fixture C",
                "replacement_firmware":"3", "verification_policy":"PIN and touch",
                "checks": {
                    "independent_primary_spare":true,"pin_and_touch":true,"named_device_selection":true,
                    "fresh_read_and_signed_write":true,"denial_and_expiry":true,"unplug_and_reconnect":true,
                    "unavailable_or_unsupported_provider":true,"no_automatic_pin_retry":true,
                    "failure_preserves_enrolment_and_bytes":true,"concurrent_requests_do_not_cross":true,
                    "desktop_lock_suspend_and_agent_restart":true,"clean_account_backup_restore_refuses_without_factor":true,
                    "recovery_preserves_identity_and_signed_update":true,"old_recovery_code_and_backup_controls":true
                }
            });
            let report_bytes = serde_json::to_vec(&report).unwrap();
            let run_id = 101 + index as u64;
            let receipt_id = 201 + index as u64;
            let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            archive
                .start_file(
                    "hardware-report.json",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            archive.write_all(&report_bytes).unwrap();
            let receipt_bytes = archive.finish().unwrap().into_inner();
            fs::write(
                root.join(format!("receipt-{receipt_id}.zip")),
                &receipt_bytes,
            )
            .unwrap();
            write(
                root,
                &format!("artifacts-{run_id}.json"),
                json!({"artifacts":[{
                    "id":receipt_id, "name":"hardware-qualification",
                    "digest":format!("sha256:{}",sha256(&receipt_bytes)), "expired":false
                }]}),
            );
            let run = json!({"id":run_id,"display_title":format!("qualify hardware candidate 42 {platform}"),
                "head_sha":sha,"head_branch":"release-candidates/test","event":"workflow_dispatch",
                "path":".github/workflows/hardware-qualification.yml","conclusion":"success","run_attempt":1,
                "actor":{"id":900408},"triggering_actor":{"id":900408}});
            write(root, &format!("run-{run_id}.json"), run.clone());
            write(
                root,
                &format!("approvals-{run_id}.json"),
                json!([{"state":"approved","comment":format!("QUALIFY {}",sha256(&report_bytes)),
                "user":{"id":900408,"type":"User"},"environments":[{"name":"hardware-qualification"}]}]),
            );
            hardware_runs.push(run);
        }
        write(
            root,
            "hardware-runs.json",
            json!({"workflow_runs":hardware_runs}),
        );
        write(
            root,
            "run.json",
            json!({"conclusion":"success","status":"completed","event":"workflow_dispatch","path":".github/workflows/release-candidate.yml","head_sha":sha}),
        );
        write(root, "runs.json", json!({"workflow_runs":[]}));
        write(
            root,
            "dart-candidates.json",
            json!({"workflow_runs":[{
                "id":42,"head_sha":sha,"display_title":"prepare all release-candidates/test"
            }]}),
        );
        write(root, "ref.json", json!({"object":{"sha":sha}}));
        write(root, "commit.json", json!({"message":"Reviewed source"}));
        write(
            root,
            "tag-refs.json",
            json!([{"ref":format!("refs/tags/revault-dart-v{}", candidate_version()),"object":{"type":"commit","sha":sha}}]),
        );
        write(
            root,
            "main-comparison.json",
            json!({"status":"identical","merge_base_commit":{"sha":sha}}),
        );
        // Fixture transport state is deliberately outside Git's tracked source state.
        fs::write(root.join(".git/info/exclude"), "*\n").unwrap();
        write(
            root,
            ".git/revault-release-candidate.json",
            json!({"repository":"org/repo","candidate":42,"promotion":null}),
        );
        Self { dir, sha }
    }
    fn run(&self, args: &[&str]) -> std::process::Output {
        let mut paths = vec![mock().parent().unwrap().to_path_buf()];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        Command::new(env!("CARGO_BIN_EXE_revault-tool"))
            .args([if args.first() == Some(&"candidate") {
                "internal"
            } else {
                "release"
            }])
            .args(args)
            .current_dir(self.dir.path())
            .env("PATH", std::env::join_paths(paths).unwrap())
            .env("RELEASE_FIXTURE", self.dir.path())
            .env("GITHUB_SHA", &self.sha)
            .env("REVAULT_EXPECTED_SOURCE_SHA", &self.sha)
            .output()
            .unwrap()
    }
    fn calls(&self) -> String {
        fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default()
    }
    fn runs(&self, conclusion: Value, status: &str) {
        write(
            self.dir.path(),
            "runs.json",
            json!({"workflow_runs":[{"id":99,"display_title":"publish all 42","head_sha":self.sha,"head_branch":"release-candidates/test","conclusion":conclusion,"status":status}]}),
        );
    }
}
fn git(root: &Path, args: &[&str]) -> String {
    let r = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    String::from_utf8(r.stdout).unwrap().trim().into()
}
fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn write(root: &Path, name: &str, v: Value) {
    fs::write(root.join(name), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
}
fn succeeds(result: std::process::Output) {
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
#[test]
fn candidate_with_ci_skip_cannot_publish() {
    let f = Fixture::new();
    write(
        f.dir.path(),
        "commit.json",
        json!({"message":"Release [skip ci]"}),
    );
    let result = f.run(&["publish"]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("CI skip directive"));
    assert!(!f.calls().contains("POST"));
}

#[test]
fn remembered_candidate_resumes_failed_publication_without_preparing() {
    let f = Fixture::new();
    f.runs(json!("failure"), "completed");
    succeeds(f.run(&["publish"]));
    let calls = f.calls();
    assert!(calls.contains("run rerun 99 --repo org/repo --failed"));
    assert!(calls.contains("actions/runs/99/jobs?"));
    assert!(!calls.contains("POST"));
    assert!(!calls.contains("prepare"));
    let state: Value = serde_json::from_slice(
        &fs::read(f.dir.path().join(".git/revault-release-candidate.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(state["promotion"], 99);
}
#[test]
fn published_candidate_is_idempotent() {
    let f = Fixture::new();
    f.runs(json!("success"), "completed");
    succeeds(f.run(&["publish"]));
    assert!(!f.calls().contains("rerun"));
    assert!(!f.calls().contains("watch"));
    assert!(!f.calls().contains("POST"));
}
#[test]
fn failed_or_expired_candidates_never_publish() {
    for expired in [false, true] {
        let f = Fixture::new();
        if expired {
            write(
                f.dir.path(),
                "artifacts.json",
                json!({"artifacts":[{"name":"native-linux","expired":true}]}),
            );
        } else {
            let mut r: Value =
                serde_json::from_slice(&fs::read(f.dir.path().join("run.json")).unwrap()).unwrap();
            r["conclusion"] = json!("failure");
            write(f.dir.path(), "run.json", r);
        }
        assert!(!f.run(&["publish"]).status.success());
        assert!(!f.calls().contains("POST"));
        assert!(!f.calls().contains("watch"));
    }
}
#[test]
fn changed_checkout_requires_explicit_old_candidate() {
    let f = Fixture::new();
    f.runs(json!("success"), "completed");
    fs::write(f.dir.path().join("source"), "new source").unwrap();
    assert!(!f.run(&["publish"]).status.success());
    succeeds(f.run(&["publish", "--candidate", "42"]));
}
#[test]
fn changed_artifact_or_branch_refuses_publication() {
    for field in ["artifact", "branch"] {
        let f = Fixture::new();
        if field == "artifact" {
            write(f.dir.path(), "artifacts.json", json!({"artifacts":[]}));
        } else {
            write(
                f.dir.path(),
                "ref.json",
                json!({"object":{"sha":"b".repeat(40)}}),
            );
        }
        assert!(!f.run(&["publish"]).status.success());
        assert!(!f.calls().contains("POST"));
    }
}

#[test]
fn development_branch_only_candidate_cannot_be_published() {
    let f = Fixture::new();
    write(
        f.dir.path(),
        "main-comparison.json",
        json!({"status":"diverged","merge_base_commit":{"sha":"b".repeat(40)}}),
    );
    let result = f.run(&["publish"]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("merged into remote main"));
    assert!(!f.calls().contains("POST"));
}
#[test]
fn status_prints_recoverable_candidate_and_publish_command() {
    let f = Fixture::new();
    let r = f.run(&["status"]);
    assert!(r.status.success());
    let text = String::from_utf8(r.stdout).unwrap();
    assert!(text.contains("Candidate: 42"));
    assert!(text.contains("release publish --candidate 42"));
}

#[test]
fn new_publication_dispatches_only_the_frozen_candidate() {
    let f = Fixture::new();
    write(
        f.dir.path(),
        "dispatch-response.json",
        json!({"workflow_runs":[{"id":99,"display_title":"publish all 42","head_sha":f.sha,"head_branch":"release-candidates/test","status":"queued","conclusion":null}]}),
    );
    succeeds(f.run(&["publish"]));
    let body: Value =
        serde_json::from_slice(&fs::read(f.dir.path().join("dispatch.json")).unwrap()).unwrap();
    assert_eq!(body["ref"], "release-candidates/test");
    assert_eq!(body["inputs"]["candidate"], "42");
    assert_eq!(body["inputs"]["mode"], "publish");
    assert_eq!(f.calls().matches("--method POST").count(), 1);
    assert!(f.calls().contains("actions/runs/99/jobs?"));
}

#[test]
fn coordinator_preserves_independent_cli_and_binding_release_entry_points() {
    for (action, workflow) in [
        ("promote-cli", "revault_cli-v-release.yml"),
        ("promote-bindings", "bindings-native-release.yml"),
    ] {
        let f = Fixture::new();
        write(
            f.dir.path(),
            "dispatch-response.json",
            json!({"workflow_runs":[{"id":99,"display_title":"promote candidate 42","head_sha":f.sha,"status":"queued","conclusion":null}]}),
        );
        succeeds(f.run(&[
            "candidate",
            action,
            "--candidate",
            "42",
            "--scope",
            "all",
            "--cli-version",
            candidate_version(),
            "--bindings-version",
            candidate_version(),
        ]));
        assert!(f
            .calls()
            .contains(&format!("actions/workflows/{workflow}/dispatches")));
        let body: Value =
            serde_json::from_slice(&fs::read(f.dir.path().join("dispatch.json")).unwrap()).unwrap();
        assert_eq!(body["inputs"]["promotion_run_id"], "42");
        assert_eq!(body["ref"], "release-candidates/test");
        assert!(f.calls().contains("actions/runs/99/jobs?"));
    }
}

#[test]
fn both_crate_targets_dispatch_one_publisher_with_frozen_inputs() {
    for target in ["cli", "bindings"] {
        let f = Fixture::new();
        write(
            f.dir.path(),
            "dispatch-response.json",
            json!({"workflow_runs":[{
                "id":99,"display_title":format!("publish {target} crates candidate 42"),
                "head_sha":f.sha,"status":"queued","conclusion":null
            }]}),
        );
        succeeds(f.run(&[
            "candidate",
            &format!("promote-crates-{target}"),
            "--candidate",
            "42",
        ]));
        let body: Value =
            serde_json::from_slice(&fs::read(f.dir.path().join("dispatch.json")).unwrap()).unwrap();
        assert_eq!(
            body,
            json!({"ref":"release-candidates/test","inputs":{
                "target":target,"candidate":"42","candidate_scope":"all",
                "cli_version":candidate_version(),"bindings_version":candidate_version(),"publish":true
            }})
        );
        assert!(f
            .calls()
            .contains("actions/workflows/revault-crates-release.yml/dispatches"));
        assert!(f.calls().contains("actions/runs/99/jobs?"));
    }
}

#[test]
fn crate_publication_reuses_success_and_retries_failures_without_duplicate_dispatch() {
    for (status, conclusion, rerun, watch) in [
        ("completed", json!("success"), false, false),
        ("completed", json!("failure"), true, true),
        ("in_progress", Value::Null, false, true),
    ] {
        let f = Fixture::new();
        write(
            f.dir.path(),
            "runs.json",
            json!({"workflow_runs":[{
                "id":99,"display_title":"publish bindings crates candidate 42",
                "head_sha":f.sha,"status":status,"conclusion":conclusion
            }]}),
        );
        succeeds(f.run(&["candidate", "promote-crates-bindings", "--candidate", "42"]));
        assert!(!f.calls().contains("--method POST"));
        assert_eq!(
            f.calls().contains("run rerun 99 --repo org/repo --failed"),
            rerun
        );
        assert_eq!(f.calls().contains("actions/runs/99/jobs?"), watch);
    }
}

#[test]
fn crate_publication_refuses_wrong_scope_and_unsealed_or_changed_candidate() {
    for corruption in ["scope", "failed", "artifact", "main", "source"] {
        let f = Fixture::new();
        match corruption {
            "scope" => {
                let mut c: Value =
                    serde_json::from_slice(&fs::read(f.dir.path().join("candidate.json")).unwrap())
                        .unwrap();
                c["scope"] = json!("cli");
                write(f.dir.path(), "candidate.json", c);
            }
            "failed" => write(f.dir.path(), "run.json", json!({"conclusion":"failure"})),
            "artifact" => write(f.dir.path(), "artifacts.json", json!({"artifacts":[]})),
            "main" => write(
                f.dir.path(),
                "main-comparison.json",
                json!({"status":"diverged","merge_base_commit":{"sha":"b".repeat(40)}}),
            ),
            "source" => write(
                f.dir.path(),
                "run.json",
                json!({"conclusion":"success","event":"workflow_dispatch","path":".github/workflows/release-candidate.yml","head_sha":"b".repeat(40)}),
            ),
            _ => unreachable!(),
        }
        assert!(
            !f.run(&["candidate", "promote-crates-bindings", "--candidate", "42"])
                .status
                .success(),
            "{corruption}"
        );
        assert!(!f.calls().contains("--method POST"));
    }
}

#[test]
fn publication_refuses_pre_identity_gate_candidate_even_when_artifacts_match() {
    let f = Fixture::new();
    let mut c: Value =
        serde_json::from_slice(&fs::read(f.dir.path().join("candidate.json")).unwrap()).unwrap();
    c["artifacts"]
        .as_array_mut()
        .unwrap()
        .retain(|a| a["name"] != "crate-identity-verification");
    write(f.dir.path(), "candidate.json", c.clone());
    write(
        f.dir.path(),
        "artifacts.json",
        json!({"artifacts": c["artifacts"].as_array().unwrap().iter().map(|a| {
            let mut a=a.clone(); a["expired"]=json!(false); a
        }).collect::<Vec<_>>() }),
    );
    let r = f.run(&["publish"]);
    assert!(!r.status.success());
    assert!(String::from_utf8_lossy(&r.stderr).contains("crate identity verification report"));
    assert!(!f.calls().contains("POST"));
}

#[test]
fn central_publisher_verifies_versions_without_dispatching_or_publishing() {
    let mut other = semver::Version::parse(candidate_version()).unwrap();
    other.patch += 1;
    let other = other.to_string();
    for version in [candidate_version(), other.as_str()] {
        let f = Fixture::new();
        let result = f.run(&[
            "candidate",
            "verify-crates-cli",
            "--candidate",
            "42",
            "--scope",
            "all",
            "--cli-version",
            version,
            "--bindings-version",
            candidate_version(),
        ]);
        assert_eq!(
            result.status.success(),
            version == candidate_version(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!f.calls().contains("--method POST"));
        assert!(!f.calls().contains("run rerun"));
    }
}

#[test]
fn verification_only_run_cannot_satisfy_a_crate_publication() {
    let f = Fixture::new();
    write(
        f.dir.path(),
        "runs.json",
        json!({"workflow_runs":[{
            "id":98,"display_title":"verify cli crates candidate 42",
            "head_sha":f.sha,"status":"completed","conclusion":"success"
        }]}),
    );
    write(
        f.dir.path(),
        "dispatch-response.json",
        json!({"workflow_runs":[{
            "id":99,"display_title":"publish cli crates candidate 42",
            "head_sha":f.sha,"status":"queued","conclusion":null
        }]}),
    );
    succeeds(f.run(&["candidate", "promote-crates-cli", "--candidate", "42"]));
    assert!(f.calls().contains("--method POST"));
    assert!(f.calls().contains("actions/runs/99/jobs?"));
}

#[test]
fn tag_crate_publication_requires_a_successful_candidate_for_its_exact_source() {
    let f = Fixture::new();
    assert!(!f.run(&["candidate", "promote-crates-cli"]).status.success());
    assert!(!f.calls().contains("--method POST"));
    write(
        f.dir.path(),
        "runs.json",
        json!({"workflow_runs":[{
            "id":42,"head_sha":f.sha,"display_title":"prepare cli release-candidates/test","status":"completed","conclusion":"success"
        }]}),
    );
    write(
        f.dir.path(),
        "dispatch-response.json",
        json!({"workflow_runs":[{
            "id":99,"display_title":"publish cli crates candidate 42",
            "head_sha":f.sha,"status":"queued","conclusion":null
        }]}),
    );
    succeeds(f.run(&["candidate", "promote-crates-cli"]));
    let body: Value =
        serde_json::from_slice(&fs::read(f.dir.path().join("dispatch.json")).unwrap()).unwrap();
    assert_eq!(body["inputs"]["candidate"], "42");
}

#[test]
fn status_watch_reattaches_without_dispatching() {
    let f = Fixture::new();
    succeeds(f.run(&["status", "--watch"]));
    let calls = f.calls();
    assert!(calls.contains("actions/runs/42/jobs?"));
    assert!(!calls.contains("POST"));
    assert!(!calls.contains("rerun"));
}

#[test]
fn failed_job_logs_are_available_while_run_continues() {
    let f = Fixture::new();
    write(
        f.dir.path(),
        "run.json",
        json!({"status":"in_progress","conclusion":null}),
    );
    write(
        f.dir.path(),
        "jobs.json",
        json!({"jobs":[
            {"id":71,"name":"compile fuzz","status":"completed","conclusion":"failure"},
            {"id":72,"name":"Windows tests","status":"in_progress","conclusion":null}
        ]}),
    );
    let output = f.run(&["logs"]);
    assert!(String::from_utf8_lossy(&output.stdout).contains("lock file needs to be updated"));
    succeeds(output);
    assert!(f.calls().contains("actions/jobs/71/logs"));
    assert!(!f.calls().contains("actions/jobs/72/logs"));
    assert!(!f.calls().contains("--log-failed"));
}

#[test]
fn cancel_active_run_but_leave_completed_run_alone() {
    let f = Fixture::new();
    succeeds(f.run(&["cancel"]));
    assert!(!f.calls().contains("run cancel"));
    write(
        f.dir.path(),
        "run.json",
        json!({"status":"in_progress","conclusion":null}),
    );
    succeeds(f.run(&["cancel"]));
    assert!(f.calls().contains("run cancel 42 --repo org/repo"));
}

#[cfg(unix)]
#[test]
fn ctrl_c_stops_local_watch_and_explains_remote_cancellation() {
    use std::process::Stdio;
    let f = Fixture::new();
    write(
        f.dir.path(),
        "run.json",
        json!({"status":"in_progress","conclusion":null}),
    );
    let mut paths = vec![mock().parent().unwrap().to_path_buf()];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let mut child = Command::new(env!("CARGO_BIN_EXE_revault-tool"))
        .args(["release", "status", "--watch"])
        .current_dir(f.dir.path())
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env("RELEASE_FIXTURE", f.dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !f.calls().contains("actions/runs/42/jobs?") {
        if start.elapsed().as_secs() > 5 {
            let _ = child.kill();
            panic!("Watcher did not start");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    while child.try_wait().unwrap().is_none() {
        if start.elapsed().as_secs() > 8 {
            let _ = child.kill();
            panic!("Watcher did not exit on Ctrl-C");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(text.contains("Remote CI has not been cancelled"), "{text}");
    assert!(text.contains("release cancel --candidate 42"), "{text}");
    assert!(!f.calls().contains("run cancel"));
}

#[test]
fn empty_job_logs_never_succeed_silently() {
    let f = Fixture::new();
    write(
        f.dir.path(),
        "jobs.json",
        json!({"jobs":[{"id":71,"name":"compile fuzz","status":"completed","conclusion":"failure"}]}),
    );
    fs::write(f.dir.path().join("empty-logs"), "").unwrap();
    let output = f.run(&["logs"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("GitHub returned an empty log"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("CI run 42"));
}

#[test]
fn missing_or_tampered_hardware_receipt_prevents_every_publication_entry_point() {
    for bad in [
        "missing",
        "partial",
        "wrong-reviewer",
        "no-review",
        "wrong-digest",
        "rerun",
        "newer-denial",
        "tampered",
    ] {
        let f = Fixture::new();
        let root = f.dir.path();
        let read = |name: &str| -> Value {
            serde_json::from_slice(&fs::read(root.join(name)).unwrap()).unwrap()
        };
        match bad {
            "missing" => write(root, "hardware-runs.json", json!({"workflow_runs":[]})),
            "partial" => {
                let mut runs = read("hardware-runs.json");
                runs["workflow_runs"].as_array_mut().unwrap().pop();
                write(root, "hardware-runs.json", runs);
            }
            "wrong-reviewer" => {
                let mut approval = read("approvals-101.json");
                approval[0]["user"]["id"] = json!(41898282);
                write(root, "approvals-101.json", approval);
            }
            "no-review" => write(root, "approvals-101.json", json!([])),
            "wrong-digest" => {
                let mut approval = read("approvals-101.json");
                approval[0]["comment"] = json!(format!("QUALIFY {}", "0".repeat(64)));
                write(root, "approvals-101.json", approval);
            }
            "rerun" => {
                let mut run = read("run-101.json");
                run["run_attempt"] = json!(2);
                write(root, "run-101.json", run);
            }
            "newer-denial" => {
                let mut runs = read("hardware-runs.json");
                let mut newer = read("run-101.json");
                newer["id"] = json!(104);
                newer["conclusion"] = json!("failure");
                write(root, "run-104.json", newer.clone());
                runs["workflow_runs"]
                    .as_array_mut()
                    .unwrap()
                    .insert(0, newer);
                write(root, "hardware-runs.json", runs);
            }
            "tampered" => fs::write(root.join("receipt-201.zip"), "modified receipt").unwrap(),
            _ => unreachable!(),
        }
        for args in [
            vec!["publish"],
            vec![
                "candidate",
                "tags",
                "--candidate",
                "42",
                "--scope",
                "all",
                "--cli-version",
                candidate_version(),
                "--bindings-version",
                candidate_version(),
            ],
            vec!["candidate", "promote-crates-cli", "--candidate", "42"],
            vec!["candidate", "verify-hardware", "--candidate", "42"],
            vec![
                "candidate",
                "verify-crates-bindings",
                "--candidate",
                "42",
                "--scope",
                "all",
                "--cli-version",
                candidate_version(),
                "--bindings-version",
                candidate_version(),
            ],
        ] {
            let result = f.run(&args);
            assert!(!result.status.success(), "{bad} {args:?}");
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("Hardware qualification"),
                "{bad} {args:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        assert!(
            !f.calls().contains("--method POST"),
            "{bad}: attempted remote mutation"
        );
    }
}

#[test]
fn dart_tag_does_not_fall_back_to_another_same_sha_candidate() {
    for ids in [vec![43], vec![42, 43], vec![]] {
        let f = Fixture::new();
        write(
            f.dir.path(),
            "dart-candidates.json",
            json!({"workflow_runs":ids.iter().map(|id|json!({
            "id":id,"head_sha":f.sha,"display_title":"prepare all release-candidates/test"
        })).collect::<Vec<_>>() }),
        );
        let result = f.run(&["publish", "--candidate", "42"]);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("uniquely select"));
        assert!(!f.calls().contains("--method POST"));
    }
}

#[test]
fn crate_retry_without_id_rejects_ambiguous_same_sha_prepares() {
    let f = Fixture::new();
    write(
        f.dir.path(),
        "runs.json",
        json!({"workflow_runs":[
            {"id":43,"head_sha":f.sha,"display_title":"prepare cli release-candidates/test-two"},
            {"id":42,"head_sha":f.sha,"display_title":"prepare cli release-candidates/test"}
        ]}),
    );
    let result = f.run(&["candidate", "promote-crates-cli"]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("No unique sealed"));
    assert!(!f.calls().contains("--method POST"));
}

#[test]
fn explicit_requested_run_rejects_a_manifest_from_another_candidate() {
    let f = Fixture::new();
    // The transport returns candidate 42's manifest for a request for 43,
    // simulating misplaced/replayed retained evidence.
    fs::copy(
        f.dir.path().join("artifacts.json"),
        f.dir.path().join("artifacts-43.json"),
    )
    .unwrap();
    for args in [
        vec!["publish", "--candidate", "43"],
        vec!["candidate", "promote-crates-cli", "--candidate", "43"],
        vec!["candidate", "verify-hardware", "--candidate", "43"],
    ] {
        let result = f.run(&args);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("Candidate identity"));
    }
    assert!(!f.calls().contains("--method POST"));
}

#[test]
fn started_current_hardware_qualification_never_tries_older_evidence() {
    let f = Fixture::new();
    let root = f.dir.path();
    let mut runs: Value =
        serde_json::from_slice(&fs::read(root.join("hardware-runs.json")).unwrap()).unwrap();
    let rows = runs["workflow_runs"].as_array_mut().unwrap();
    rows.pop(); // current candidate is partial
    for (index, platform) in ["linux", "macos", "windows"].iter().enumerate() {
        rows.push(json!({"id":111+index,"display_title":format!("qualify hardware candidate 41 {platform}")}));
    }
    write(root, "hardware-runs.json", runs);
    assert!(!f.run(&["publish", "--candidate", "42"]).status.success());
    assert!(!f.calls().contains("actions/runs/41"));
    assert!(!f.calls().contains("--method POST"));
}
