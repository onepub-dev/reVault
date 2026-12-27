//! Exercise the public release CLI with real local Git state and a Rust GitHub
//! subprocess fixture. Remote CI cannot be created by a local regression test.
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};
use tempfile::{tempdir, TempDir};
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
        let artifacts = json!([
            {"id":1,"name":"native-linux","digest":format!("sha256:{}","b".repeat(64))},
            {"id":2,"name":"crate-identity-verification","digest":format!("sha256:{}","c".repeat(64))}
        ]);
        write(
            root,
            "candidate.json",
            json!({"schema":1,"repository":"org/repo","run_id":42,"source_sha":sha,"source_ref":"release-candidates/test","scope":"all","cli_version":"0.7.0","bindings_version":"0.7.0","artifacts":artifacts}),
        );
        write(
            root,
            "artifacts.json",
            json!({"artifacts":[
                {"id":1,"name":"native-linux","digest":format!("sha256:{}","b".repeat(64)),"expired":false},
                {"id":2,"name":"crate-identity-verification","digest":format!("sha256:{}","c".repeat(64)),"expired":false}
            ]}),
        );
        write(
            root,
            "run.json",
            json!({"conclusion":"success","status":"completed","event":"workflow_dispatch","path":".github/workflows/release-candidate.yml","head_sha":sha}),
        );
        write(root, "runs.json", json!({"workflow_runs":[]}));
        write(root, "ref.json", json!({"object":{"sha":sha}}));
        write(root, "commit.json", json!({"message":"Reviewed source"}));
        write(
            root,
            "tag-refs.json",
            json!([{"ref":"refs/tags/revault-dart-v0.7.0","object":{"type":"commit","sha":sha}}]),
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
            "0.7.0",
            "--bindings-version",
            "0.7.0",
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
                "cli_version":"0.7.0","bindings_version":"0.7.0","publish":true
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
    write(f.dir.path(), "candidate.json", c);
    write(
        f.dir.path(),
        "artifacts.json",
        json!({"artifacts":[{"id":1,"name":"native-linux","digest":format!("sha256:{}","b".repeat(64)),"expired":false}]}),
    );
    let r = f.run(&["publish"]);
    assert!(!r.status.success());
    assert!(String::from_utf8_lossy(&r.stderr).contains("crate identity verification report"));
    assert!(!f.calls().contains("POST"));
}

#[test]
fn central_publisher_verifies_versions_without_dispatching_or_publishing() {
    for version in ["0.7.0", "0.7.99"] {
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
            "0.7.0",
        ]);
        assert_eq!(
            result.status.success(),
            version == "0.7.0",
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
            "id":42,"head_sha":f.sha,"status":"completed","conclusion":"success"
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
