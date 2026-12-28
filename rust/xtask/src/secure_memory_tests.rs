//! Run the published secure-memory unit tests without sharing a process's
//! locked-page quota or global weakened-allocation setting. No test is skipped.
use crate::command::{command, output_lossy, run, TaskResult};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::{Command, Output};

pub fn isolated() -> TaskResult {
    let package = output_lossy(command("cargo").args([
        "pkgid",
        "--manifest-path",
        "revault_secure_memory/Cargo.toml",
    ]))?;
    let build = output_lossy(command("cargo").args([
        "test",
        "--locked",
        "-p",
        &package,
        "--tests",
        "--no-run",
        "--message-format=json",
    ]))?;
    let executables = test_executables(&build, &package)?;
    let mut count = 0;
    #[cfg(target_os = "linux")]
    let mut verified_lock_refusal = false;
    for executable in executables {
        let listing = output_lossy(command(&executable).args(["--list", "--format", "terse"]))?;
        for name in test_names(&listing)? {
            let result = execute_test(command(&executable), &name)?;
            require_pass(&result, &name)?;
            println!("isolated test {name} ... ok");
            count += 1;
            // A genuinely unavailable locked allocation must still fail closed.
            // Only this child receives the zero hard/soft locked-page limit.
            #[cfg(target_os = "linux")]
            if name == "tests::secure_string_round_trips_utf8" {
                let mut restricted = command("prlimit");
                restricted.args(["--memlock=0:0", "--"]).arg(&executable);
                require_lock_refusal(&execute_test(restricted, &name)?, &name)?;
                verified_lock_refusal = true;
                println!("strict zero-lock-quota negative control ... ok");
            }
        }
    }
    #[cfg(target_os = "linux")]
    if !verified_lock_refusal {
        return Err("strict allocation negative-control test was not discovered".into());
    }
    println!("{count} native tests passed in independent processes");
    // Rustdoc still owns its own test discovery and execution.
    run(command("cargo").args(["test", "--locked", "-p", &package, "--doc"]))
}

fn test_executables(messages: &str, package: &str) -> TaskResult<BTreeSet<PathBuf>> {
    let mut result = BTreeSet::new();
    for line in messages.lines() {
        let message: Value = serde_json::from_str(line)
            .map_err(|error| format!("invalid Cargo JSON message: {error}"))?;
        if message["reason"] == "compiler-artifact"
            && message["package_id"] == package
            && message["profile"]["test"] == true
        {
            let executable = message["executable"]
                .as_str()
                .ok_or("missing native test executable")?;
            result.insert(PathBuf::from(executable));
        }
    }
    if result.is_empty() {
        return Err("Cargo did not build any selected native test executables".into());
    }
    Ok(result)
}

fn test_names(listing: &str) -> TaskResult<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for line in listing.lines() {
        let name = line
            .strip_suffix(": test")
            .filter(|name| !name.is_empty())
            .ok_or_else(|| format!("unrecognised libtest listing: {line:?}"))?;
        if !names.insert(name.to_owned()) {
            return Err(format!("duplicate libtest name: {name}"));
        }
    }
    if names.is_empty() {
        return Err("native executable listed no tests".into());
    }
    Ok(names)
}

fn execute_test(mut child: Command, name: &str) -> TaskResult<Output> {
    // Keep libtest's default output capture even when CI sets
    // RUST_TEST_NOCAPTURE=1: named results must remain distinct from a test
    // writing to stdout or stderr. Do not change the parent environment.
    child
        .env_remove("RUST_TEST_NOCAPTURE")
        .args([
            name,
            "--exact",
            "--test-threads=1",
            "--format",
            "pretty",
            "--color",
            "never",
        ])
        .output()
        .map_err(|error| format!("could not launch isolated test {name}: {error}"))
}

fn require_pass(result: &Output, name: &str) -> TaskResult {
    let stdout = String::from_utf8_lossy(&result.stdout);
    let expected = format!("test {name} ... ok");
    if result.status.success()
        && stdout.lines().any(|line| line == "running 1 test")
        && stdout.lines().filter(|line| *line == expected).count() == 1
        && stdout
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
    {
        Ok(())
    } else {
        Err(format!(
            "isolated test {name} did not pass exactly once ({}):\n{stdout}\n{}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        ))
    }
}

#[cfg(target_os = "linux")]
fn require_lock_refusal(result: &Output, name: &str) -> TaskResult {
    let stdout = String::from_utf8_lossy(&result.stdout);
    let stderr = String::from_utf8_lossy(&result.stderr);
    if is_lock_refusal(result.status.code(), &stdout, &stderr, name) {
        Ok(())
    } else {
        Err(format!(
            "zero-lock-quota child did not demonstrate strict allocation refusal ({}):\n{stdout}\n{stderr}",
            result.status,
        ))
    }
}

#[cfg(target_os = "linux")]
fn is_lock_refusal(code: Option<i32>, stdout: &str, stderr: &str, name: &str) -> bool {
    let expected = format!("test {name} ... FAILED");
    // libtest puts the named result and summary on stdout. The exact panic
    // diagnostic may be on stdout (captured) or stderr (nocapture).
    let refusal = "called `Result::unwrap()` on an `Err` value: WeakAllocationDisabled";
    code == Some(101)
        && stdout.lines().any(|line| line == "running 1 test")
        && stdout.lines().filter(|line| *line == expected).count() == 1
        && stdout
            .lines()
            .any(|line| line.starts_with("test result: FAILED. 0 passed; 1 failed; 0 ignored;"))
        && [stdout, stderr]
            .iter()
            .any(|stream| stream.lines().any(|line| line == refusal))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_rejects_empty_duplicate_or_unsupported_tests() {
        assert_eq!(
            test_names("module::one: test\nmodule::two: test").unwrap(),
            BTreeSet::from(["module::one".into(), "module::two".into()])
        );
        assert!(test_names("").is_err());
        assert!(test_names("x: test\nx: test").is_err());
        assert!(test_names("x: benchmark").is_err());
    }

    #[test]
    fn cargo_discovery_requires_exact_selected_package_and_test_executable() {
        let messages = r#"{"reason":"compiler-artifact","package_id":"other","profile":{"test":true},"executable":"other"}
{"reason":"compiler-artifact","package_id":"local","profile":{"test":false},"executable":"not-a-test"}
{"reason":"compiler-artifact","package_id":"local","profile":{"test":true},"executable":"test-bin"}"#;
        assert_eq!(
            test_executables(messages, "local").unwrap(),
            BTreeSet::from([PathBuf::from("test-bin")])
        );
        assert!(test_executables(messages, "missing").is_err());
        assert!(test_executables("not JSON", "local").is_err());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn strict_refusal_requires_named_failure_and_exact_panic_in_either_stream() {
        const NAME: &str = "tests::secure_string_round_trips_utf8";
        const SUMMARY: &str = "running 1 test\ntest tests::secure_string_round_trips_utf8 ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 22 filtered out";
        const PANIC: &str = "called `Result::unwrap()` on an `Err` value: WeakAllocationDisabled";
        let captured = format!("{SUMMARY}\n{PANIC}");
        assert!(is_lock_refusal(Some(101), &captured, "", NAME));
        assert!(is_lock_refusal(Some(101), SUMMARY, PANIC, NAME));
        assert!(!is_lock_refusal(
            Some(101),
            SUMMARY,
            "unrelated panic",
            NAME
        ));
        assert!(!is_lock_refusal(
            Some(101),
            SUMMARY,
            &format!("{PANIC}Extra"),
            NAME
        ));
        assert!(!is_lock_refusal(Some(0), SUMMARY, PANIC, NAME));
        assert!(!is_lock_refusal(None, SUMMARY, PANIC, NAME));
        assert!(!is_lock_refusal(Some(1), SUMMARY, PANIC, NAME));
        assert!(!is_lock_refusal(Some(101), SUMMARY, PANIC, "wrong::test"));
        assert!(!is_lock_refusal(
            Some(101),
            &SUMMARY.replace("running 1 test", "running 0 tests"),
            PANIC,
            NAME
        ));
        assert!(!is_lock_refusal(
            Some(101),
            &SUMMARY.replace("0 ignored", "1 ignored"),
            PANIC,
            NAME
        ));
    }
}
