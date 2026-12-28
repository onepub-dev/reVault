//! A release is a successful CI run plus its immutable artifacts, never a local test result.
use crate::Result;
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(crate) mod hardware_gate;

const WORKFLOW: &str = "release-candidate.yml";
const MANIFEST: &str = "release-candidate";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, ValueEnum, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Cli,
    Bindings,
    All,
}
impl Scope {
    fn name(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Bindings => "bindings",
            Self::All => "all",
        }
    }
}
#[derive(Args)]
#[command(
    long_about = "Prepare a release candidate without publishing packages. Requires a clean main checkout, Git, Cargo and an authenticated GitHub CLI. Updates versions and release notes, commits and pushes main, creates an immutable candidate ref at that same commit, and waits for CI. Prints and remembers the candidate ID. Use release publish to promote it. See rust/revault_tooling/RELEASE.txt."
)]
pub struct Prepare {
    #[arg(value_enum, default_value = "all")]
    scope: Scope,
    /// CLI version: an exact version, patch, minor or major. Prompts when omitted.
    #[arg(long)]
    cli_version: Option<String>,
    /// Binding version: an exact version, patch, minor or major. Prompts when omitted.
    #[arg(long)]
    bindings_version: Option<String>,
    /// Version for a single-target release (cli or bindings).
    #[arg(long, conflicts_with_all = ["cli_version", "bindings_version"])]
    version: Option<String>,
    #[arg(long, default_value = ".")]
    repository: PathBuf,
}
#[derive(Args)]
pub struct Selection {
    /// Successful prepare run ID. Defaults to this checkout's remembered candidate.
    #[arg(long)]
    pub candidate: Option<u64>,
    /// Print complete job logs instead of the condensed failure excerpts.
    #[arg(long)]
    pub full: bool,
    #[arg(long, default_value = ".")]
    pub repository: PathBuf,
}
#[derive(Args)]
pub struct PublishSelection {
    #[command(flatten)]
    pub selection: Selection,
    /// List prepare candidates and their latest publication status without publishing.
    #[arg(long, conflicts_with_all = ["candidate", "full"])]
    pub list: bool,
}
#[derive(Args)]
pub struct StatusSelection {
    #[command(flatten)]
    pub selection: Selection,
    /// Reattach to live progress without starting another workflow.
    #[arg(long)]
    pub watch: bool,
}
#[derive(Args)]
pub struct Ci {
    #[arg(value_parser = ["seal", "verify", "tags", "promote-cli", "promote-bindings", "promote-crates-cli", "promote-crates-bindings", "verify-crates-cli", "verify-crates-bindings", "check-hardware-report", "verify-hardware"])]
    action: String,
    #[arg(long)]
    candidate: Option<u64>,
    #[arg(long, value_enum, default_value = "all")]
    scope: Scope,
    #[arg(long, default_value = "")]
    cli_version: String,
    #[arg(long, default_value = "")]
    bindings_version: String,
    #[arg(long, default_value = ".")]
    repository: PathBuf,
    #[arg(long)]
    report: Option<PathBuf>,
    #[arg(long, default_value = "candidate.json")]
    output: PathBuf,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Artifact {
    id: u64,
    name: String,
    digest: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Candidate {
    schema: u32,
    repository: String,
    run_id: u64,
    source_sha: String,
    source_ref: String,
    scope: Scope,
    cli_version: String,
    bindings_version: String,
    artifacts: Vec<Artifact>,
}
#[derive(Serialize, Deserialize)]
struct Remembered {
    repository: String,
    candidate: u64,
    promotion: Option<u64>,
}
struct GitHub {
    root: PathBuf,
    repo: String,
}
impl GitHub {
    fn new(root: &Path) -> Result<Self> {
        let root = root.canonicalize()?;
        let repo = output(
            &root,
            "gh",
            &[
                "repo",
                "view",
                "--json",
                "nameWithOwner",
                "--jq",
                ".nameWithOwner",
            ],
        )?;
        Ok(Self { root, repo })
    }
    fn api(&self, suffix: &str) -> Result<Value> {
        Ok(serde_json::from_str(&output(
            &self.root,
            "gh",
            &["api", &format!("repos/{}/{}", self.repo, suffix)],
        )?)?)
    }
    fn post(&self, suffix: &str, body: Value) -> Result<()> {
        let mut child = Command::new("gh")
            .current_dir(&self.root)
            .args([
                "api",
                "--method",
                "POST",
                &format!("repos/{}/{}", self.repo, suffix),
                "--input",
                "-",
            ])
            .stdin(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .ok_or("missing gh stdin")?
            .write_all(serde_json::to_string(&body)?.as_bytes())?;
        if !child.wait()?.success() {
            return Err("GitHub request failed".into());
        }
        Ok(())
    }
    fn artifacts(&self, run: u64) -> Result<Vec<Artifact>> {
        let mut found = Vec::new();
        for page in 1.. {
            let v = self.api(&format!(
                "actions/runs/{run}/artifacts?per_page=100&page={page}"
            ))?;
            let rows = v["artifacts"].as_array().ok_or("missing artifacts")?;
            for row in rows {
                if row["name"] == MANIFEST {
                    continue;
                }
                if row["expired"] != false {
                    return Err("Candidate artifacts expired; prepare a new candidate".into());
                }
                let digest = string(row, "digest")?;
                if !digest.starts_with("sha256:") || digest.len() != 71 {
                    return Err("Artifact lacks a SHA-256 digest".into());
                }
                found.push(Artifact {
                    id: row["id"].as_u64().ok_or("invalid artifact ID")?,
                    name: string(row, "name")?,
                    digest,
                });
            }
            if rows.len() < 100 {
                break;
            }
        }
        found.sort_by_key(|a| a.id);
        Ok(found)
    }
    fn load(&self, id: u64) -> Result<Candidate> {
        let run = self.api(&format!("actions/runs/{id}"))?;
        if run["conclusion"] != "success"
            || run["event"] != "workflow_dispatch"
            || run["path"] != format!(".github/workflows/{WORKFLOW}")
        {
            return Err("Candidate must be a successful release prepare workflow run".into());
        }
        let temp = tempfile::tempdir()?;
        run_command(
            &self.root,
            "gh",
            &[
                "run",
                "download",
                &id.to_string(),
                "--repo",
                &self.repo,
                "--name",
                MANIFEST,
                "--dir",
                &temp.path().to_string_lossy(),
            ],
        )?;
        let candidate: Candidate =
            serde_json::from_slice(&fs::read(temp.path().join("candidate.json"))?)?;
        validate(
            &candidate,
            &self.repo,
            id,
            &string(&run, "head_sha")?,
            &self.artifacts(id)?,
        )?;
        self.require_main_source(&candidate.source_sha)?;
        Ok(candidate)
    }
    fn require_main_source(&self, sha: &str) -> Result<()> {
        if !valid_sha(sha) {
            return Err("Invalid candidate source commit".into());
        }
        // Main may advance after preparation, but the immutable candidate must
        // remain in its history. A development-branch-only commit is refused.
        let comparison = self.api(&format!("compare/{sha}...main"))?;
        if !main_contains_candidate(&comparison, sha) {
            return Err("Release source must be a commit merged into remote main".into());
        }
        Ok(())
    }
    fn dispatch(&self, source_ref: &str, inputs: Value, title: &str) -> Result<u64> {
        // A unique immutable branch plus mode-specific run title disambiguates concurrent dispatches.
        self.post(
            &format!("actions/workflows/{WORKFLOW}/dispatches"),
            json!({"ref":source_ref,"inputs":inputs}),
        )?;
        for _ in 0..60 {
            let runs = self.api(&format!(
                "actions/workflows/{WORKFLOW}/runs?event=workflow_dispatch&per_page=100"
            ))?;
            if let Some(run) = runs["workflow_runs"]
                .as_array()
                .ok_or("missing runs")?
                .iter()
                .find(|r| r["head_branch"] == source_ref && r["display_title"] == title)
            {
                return run["id"].as_u64().ok_or_else(|| "invalid run ID".into());
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        Err("Dispatch accepted but run ID was not found. Use release status to recover it; do not dispatch again blindly.".into())
    }
    fn watch(&self, id: u64) -> Result<()> {
        let interrupted = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&interrupted);
        ctrlc::set_handler(move || {
            signal.store(true, Ordering::Relaxed);
        })?;
        let started = std::time::Instant::now();
        let terminal = std::io::stdout().is_terminal();
        let mut display = WatchDisplay::default();
        let mut failures = BTreeMap::new();
        let mut previous_workflow = String::new();
        if !terminal {
            println!(
                "CI {id}: https://github.com/{}/actions/runs/{id}",
                self.repo
            );
        }
        loop {
            let result = (|| -> Result<Value> {
                let run = self.watch_api(&format!("actions/runs/{id}"), &interrupted)?;
                let mut jobs = Vec::new();
                for page in 1.. {
                    let value = self.watch_api(
                        &format!("actions/runs/{id}/jobs?per_page=100&page={page}"),
                        &interrupted,
                    )?;
                    let rows = value["jobs"].as_array().ok_or("Missing jobs")?;
                    jobs.extend(rows.iter().cloned());
                    if rows.len() < 100 {
                        break;
                    }
                }
                let mut fetched = 0;
                for job in &jobs {
                    if is_failed_job(job) {
                        let job_id = job["id"].as_u64().ok_or("Missing job ID")?;
                        if let std::collections::btree_map::Entry::Vacant(entry) =
                            failures.entry(job_id)
                        {
                            // Bound log requests per refresh so a burst of failures cannot stall the page.
                            if fetched == 2 && run["status"] != "completed" {
                                continue;
                            }
                            fetched += 1;
                            let summary = match self
                                .watch_text(&format!("actions/jobs/{job_id}/logs"), &interrupted)
                            {
                                Ok(log) if !log.trim().is_empty() => self
                                    .watch_failure_summary(
                                        &log,
                                        &interrupted,
                                        &mut BTreeSet::from([id]),
                                    )
                                    .unwrap_or_else(|error| {
                                        format!(
                                            "{}\nNested logs unavailable: {error}",
                                            failure_excerpt(&log)
                                        )
                                    }),
                                _ => "Log not available yet; use release logs for details.".into(),
                            };
                            entry.insert(summary);
                        }
                    }
                }
                let page = display.render(&jobs, &failures, terminal);
                if terminal {
                    print!("\x1b[2J\x1b[H");
                    println!(
                        "CI {id} — watching {}m {:02}s",
                        started.elapsed().as_secs() / 60,
                        started.elapsed().as_secs() % 60
                    );
                    println!("https://github.com/{}/actions/runs/{id}", self.repo);
                    println!("Ctrl-C stops watching; CI continues. Full errors: revault-tool release logs --candidate {id}\n");
                }
                print!("{page}");
                let run_status = run["status"].as_str().unwrap_or("unknown");
                let mut workflow = format!("Workflow: {run_status}");
                if let Some(conclusion) = run["conclusion"].as_str() {
                    workflow.push_str(&format!(" — {conclusion}"));
                }
                if run_status != "completed" && jobs.iter().all(|job| job["status"] == "completed")
                {
                    workflow
                        .push_str("\nWaiting for GitHub to report the next stage or final result.");
                }
                if terminal || previous_workflow != workflow {
                    println!("{workflow}");
                }
                previous_workflow = workflow;
                std::io::stdout().flush()?;
                Ok(run)
            })();
            if interrupted.load(Ordering::Relaxed) {
                return Err(format!("Stopped watching. Remote CI has not been cancelled.\nCancel: revault-tool release cancel --candidate {id}\nResume: revault-tool release status --candidate {id} --watch").into());
            }
            let run = result.map_err(|error| format!("Cannot refresh CI: {error}. Remote CI has not been cancelled.\nCancel: revault-tool release cancel --candidate {id}"))?;
            if run["status"] == "completed" {
                if run["conclusion"] == "success" {
                    return Ok(());
                }
                return Err(format!("CI run {id} finished with {}. Read errors: revault-tool release logs --candidate {id}", run["conclusion"]).into());
            }
            for tick in 0..100 {
                if interrupted.load(Ordering::Relaxed) {
                    break;
                }
                if terminal && tick % 10 == 0 {
                    print!(
                        "\r\x1b[2KLast update {}s ago · next refresh in {}s · Ctrl-C stops watching",
                        tick / 10,
                        10 - tick / 10
                    );
                    std::io::stdout().flush()?;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if interrupted.load(Ordering::Relaxed) {
                return Err(format!("Stopped watching. Remote CI has not been cancelled.\nCancel: revault-tool release cancel --candidate {id}\nResume: revault-tool release status --candidate {id} --watch").into());
            }
        }
    }

    fn watch_api(&self, suffix: &str, interrupted: &AtomicBool) -> Result<Value> {
        Ok(serde_json::from_str(
            &self.watch_text(suffix, interrupted)?,
        )?)
    }

    fn watch_failure_summary(
        &self,
        log: &str,
        interrupted: &AtomicBool,
        visited: &mut BTreeSet<u64>,
    ) -> Result<String> {
        let mut summaries = Vec::new();
        for id in nested_failure_runs(log) {
            // Keep a dashboard refresh bounded; release logs follows the full chain.
            if visited.len() >= 4 || !visited.insert(id) {
                continue;
            }
            let value =
                self.watch_api(&format!("actions/runs/{id}/jobs?per_page=100"), interrupted)?;
            for job in value["jobs"]
                .as_array()
                .ok_or("Missing nested jobs")?
                .iter()
                .filter(|job| is_failed_job(job))
                .take(2)
            {
                let job_id = job["id"].as_u64().ok_or("Missing nested job ID")?;
                let child_log =
                    self.watch_text(&format!("actions/jobs/{job_id}/logs"), interrupted)?;
                let detail = self.watch_failure_summary(&child_log, interrupted, visited)?;
                summaries.push(format!("Nested run {id}, {}:\n{detail}\nhttps://github.com/{}/actions/runs/{id}/job/{job_id}", job["name"].as_str().unwrap_or("unknown job"), self.repo));
            }
        }
        if summaries.is_empty() {
            Ok(failure_excerpt(log))
        } else {
            Ok(summaries.join("\n\n"))
        }
    }

    fn watch_text(&self, suffix: &str, interrupted: &AtomicBool) -> Result<String> {
        let stdout = tempfile::tempfile()?;
        let stderr = tempfile::tempfile()?;
        let mut child = Command::new("gh")
            .current_dir(&self.root)
            .args(["api", &format!("repos/{}/{}", self.repo, suffix)])
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()?;
        let started = std::time::Instant::now();
        let mut displayed_second = None;
        loop {
            let second = started.elapsed().as_secs();
            if std::io::stdout().is_terminal() && displayed_second != Some(second) {
                let phase = if suffix.ends_with("/logs") {
                    "Fetching failure summary"
                } else {
                    "Refreshing CI status"
                };
                print!("\r\x1b[2K{phase} · {second}s · Ctrl-C stops watching");
                std::io::stdout().flush()?;
                displayed_second = Some(second);
            }
            if interrupted.load(Ordering::Relaxed) || started.elapsed() > Duration::from_secs(30) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("CI status request interrupted or timed out".into());
            }
            if let Some(status) = child.try_wait()? {
                use std::io::{Read, Seek, SeekFrom};
                let mut file = if status.success() { stdout } else { stderr };
                file.seek(SeekFrom::Start(0))?;
                let mut text = String::new();
                file.read_to_string(&mut text)?;
                if std::io::stdout().is_terminal() {
                    print!("\r\x1b[2K");
                    std::io::stdout().flush()?;
                }
                if !status.success() {
                    return Err(text.into());
                }
                return Ok(text);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn state_path(&self) -> Result<PathBuf> {
        Ok(PathBuf::from(output(
            &self.root,
            "git",
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "revault-release-candidate.json",
            ],
        )?))
    }
    fn remember(&self, id: u64, promotion: Option<u64>) -> Result<()> {
        let path = self.state_path()?;
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or("invalid state path")?)?;
        serde_json::to_writer_pretty(
            &mut temp,
            &Remembered {
                repository: self.repo.clone(),
                candidate: id,
                promotion,
            },
        )?;
        temp.persist(path)?;
        Ok(())
    }
    fn remembered(&self) -> Result<Option<Remembered>> {
        let path = self.state_path()?;
        if !path.exists() {
            return Ok(None);
        }
        let state: Remembered = serde_json::from_slice(&fs::read(path)?)?;
        if state.repository != self.repo {
            return Err(
                "Remembered candidate belongs to another repository; supply --candidate".into(),
            );
        }
        Ok(Some(state))
    }
}
// GitHub's job timestamps are UTC RFC3339 values, with whole seconds.
fn github_seconds(timestamp: &str) -> Option<u64> {
    let (date, clock) = timestamp.strip_suffix('Z')?.split_once('T')?;
    let date: Vec<u64> = date
        .split('-')
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()
        .ok()?;
    let clock: Vec<u64> = clock
        .split(':')
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()
        .ok()?;
    if date.len() != 3 || clock.len() != 3 {
        return None;
    }
    let (year, month, day) = (date[0], date[1], date[2]);
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || clock[0] > 23
        || clock[1] > 59
        || clock[2] > 59
    {
        return None;
    }
    let leap = |y| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let months = [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day == 0 || day > months[(month - 1) as usize] {
        return None;
    }
    let days: u64 = (1970..year)
        .map(|y| if leap(y) { 366 } else { 365 })
        .sum::<u64>()
        + months[..(month - 1) as usize].iter().sum::<u64>()
        + day
        - 1;
    Some(days * 86400 + clock[0] * 3600 + clock[1] * 60 + clock[2])
}

fn is_failed_job(job: &Value) -> bool {
    matches!(
        job["conclusion"].as_str(),
        Some("failure" | "timed_out" | "action_required" | "startup_failure")
    )
}

#[derive(Default)]
struct WatchDisplay {
    previous: BTreeMap<u64, String>,
    counts: String,
}

impl WatchDisplay {
    fn render(
        &mut self,
        jobs: &[Value],
        failures: &BTreeMap<u64, String>,
        terminal: bool,
    ) -> String {
        let running = jobs
            .iter()
            .filter(|job| job["status"] == "in_progress")
            .count();
        let completed = jobs
            .iter()
            .filter(|job| job["status"] == "completed")
            .count();
        let failed = jobs.iter().filter(|job| is_failed_job(job)).count();
        let passed = jobs
            .iter()
            .filter(|job| job["conclusion"] == "success")
            .count();
        let cancelled = jobs
            .iter()
            .filter(|job| job["conclusion"] == "cancelled")
            .count();
        let skipped = jobs
            .iter()
            .filter(|job| job["conclusion"] == "skipped")
            .count();
        let other = completed.saturating_sub(passed + failed + cancelled + skipped);
        let mut counts = format!("{running} running · {} waiting · {passed} passed · {failed} failed · {cancelled} cancelled · {skipped} skipped", jobs.len().saturating_sub(running + completed));
        if other > 0 {
            counts.push_str(&format!(" · {other} other completed"));
        }
        counts.push_str(&format!(" · {completed}/{} complete\n", jobs.len()));
        let mut page = String::new();
        if terminal || self.counts != counts {
            page.push_str(&counts);
        }
        self.counts = counts;
        let mut ordered: Vec<_> = jobs.iter().collect();
        ordered.sort_by_key(|job| {
            (
                // Put running tasks nearest the heartbeat on a small terminal.
                if terminal {
                    job["status"] == "in_progress"
                } else {
                    job["status"] != "in_progress"
                },
                job["status"] == "completed",
                job["name"].as_str().unwrap_or_default(),
            )
        });
        for job in ordered {
            let id = job["id"].as_u64().unwrap_or_default();
            let mut row = if terminal {
                job_progress_at(
                    job,
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .ok()
                        .map(|time| time.as_secs()),
                )
            } else {
                job_progress(job)
            };
            if let Some(summary) = failures.get(&id) {
                // Keep the dashboard compact; the complete excerpt is available via release logs.
                for line in summary.lines().take(8) {
                    row.push_str(&format!("\n    {line}"));
                }
                if summary.lines().count() > 8 {
                    row.push_str("\n    … more details in release logs");
                }
                if let Some(url) = job["html_url"].as_str() {
                    row.push_str(&format!("\n    {url}"));
                }
            }
            let changed = self.previous.get(&id) != Some(&row);
            self.previous.insert(id, row.clone());
            let visible = if terminal {
                job["status"] != "completed"
                    || is_failed_job(job)
                    || job["conclusion"] == "cancelled"
            } else {
                changed
            };
            if visible {
                page.push_str(&row);
                page.push('\n');
            }
        }
        page
    }
}

fn job_progress(job: &Value) -> String {
    job_progress_at(job, None)
}

fn job_progress_at(job: &Value, now: Option<u64>) -> String {
    let name = job["name"].as_str().unwrap_or("Unknown job");
    let status = job["status"].as_str().unwrap_or("unknown");
    let conclusion = job["conclusion"].as_str().unwrap_or(status);
    let marker = match conclusion {
        "success" => "✓",
        "failure" | "timed_out" => "✗",
        "skipped" | "cancelled" => "-",
        _ => "*",
    };
    let duration = job["started_at"]
        .as_str()
        .zip(job["completed_at"].as_str())
        .and_then(|(start, end)| github_seconds(end)?.checked_sub(github_seconds(start)?))
        .map(|seconds| format!(" in {}m{:02}s", seconds / 60, seconds % 60))
        .unwrap_or_default();
    let label = if conclusion == "success" {
        "complete"
    } else if status == "in_progress" {
        "running"
    } else if matches!(status, "queued" | "waiting" | "pending") {
        "waiting"
    } else {
        conclusion
    };
    let mut line = format!("{marker} {name} — {label}{duration}");
    if let Some(steps) = job["steps"].as_array() {
        for step in steps.iter().filter(|step| {
            step["conclusion"] == "failure"
                || (status != "completed" && step["status"] == "in_progress")
        }) {
            line.push_str(&format!(
                "\n    {}: {}",
                step["name"].as_str().unwrap_or("step"),
                step["conclusion"].as_str().unwrap_or("running")
            ));
            if step["status"] == "in_progress" {
                if let Some(elapsed) = now
                    .zip(step["started_at"].as_str().and_then(github_seconds))
                    .and_then(|(now, start)| now.checked_sub(start))
                {
                    line.push_str(&format!(" for {}m{:02}s", elapsed / 60, elapsed % 60));
                }
            }
        }
    }
    line
}

fn string(v: &Value, key: &str) -> Result<String> {
    Ok(v[key]
        .as_str()
        .ok_or_else(|| format!("missing {key}"))?
        .to_owned())
}
fn output(root: &Path, program: &str, args: &[&str]) -> Result<String> {
    let result = Command::new(program)
        .current_dir(root)
        .args(args)
        .output()?;
    if !result.status.success() {
        return Err(format!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&result.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}
fn run_command(root: &Path, program: &str, args: &[&str]) -> Result<()> {
    if !Command::new(program)
        .current_dir(root)
        .args(args)
        .status()?
        .success()
    {
        return Err(format!("{program} {} failed", args.join(" ")).into());
    }
    Ok(())
}
fn validate(c: &Candidate, repo: &str, id: u64, sha: &str, artifacts: &[Artifact]) -> Result<()> {
    if c.schema != 1
        || c.repository != repo
        || c.run_id != id
        || c.source_sha != sha
        || !valid_sha(sha)
    {
        return Err("Candidate identity does not match the CI run".into());
    }
    if c.artifacts.is_empty() || c.artifacts != artifacts {
        return Err("Candidate artifacts are missing or changed; prepare a new candidate".into());
    }
    if c.artifacts
        .iter()
        .filter(|artifact| artifact.name == "crate-identity-verification")
        .count()
        != 1
    {
        return Err("Candidate lacks a unique sealed crate identity verification report; prepare a fresh candidate".into());
    }
    if !c.source_ref.starts_with("release-candidates/") {
        return Err("Invalid candidate ref".into());
    }
    if c.scope != Scope::Bindings {
        version(&c.cli_version)?;
    }
    if c.scope != Scope::Cli {
        version(&c.bindings_version)?;
    }
    require_declared_release_line(&c.cli_version, &c.bindings_version)?;
    Ok(())
}
fn valid_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit())
}

fn main_contains_candidate(comparison: &Value, sha: &str) -> bool {
    matches!(comparison["status"].as_str(), Some("identical" | "ahead"))
        && comparison["merge_base_commit"]["sha"] == sha
}

fn frozen_migration_package(name: &str) -> bool {
    name == "revault_migration_format"
        || name.starts_with("revault_migrate_")
        || name.starts_with("revault_archive_v")
        || name.starts_with("revault_vault_v")
}

fn require_matching_compatibility_lines(cli: &str, bindings: &str) -> Result<()> {
    let line = |value: &str| -> Result<(u64, u64)> {
        let version = semver::Version::parse(value)?;
        Ok((
            version.major,
            if version.major == 0 { version.minor } else { 0 },
        ))
    };
    if line(cli)? != line(bindings)? {
        return Err(format!("CLI {cli} and bindings {bindings} must use the same compatibility line (0.minor before 1.0, major thereafter); prepare both components together for a new line").into());
    }
    Ok(())
}

fn require_declared_release_line(cli: &str, bindings: &str) -> Result<()> {
    let declaration: Value =
        serde_json::from_str(include_str!("../../release-compatibility.json"))?;
    let line = declaration["public_line"]
        .as_str()
        .ok_or("Missing public compatibility line")?;
    let baseline = declaration["baseline_cli_version"]
        .as_str()
        .ok_or("Missing published compatibility baseline")?;
    if declaration["baseline_role"].as_str() == Some("migration_source") {
        if require_matching_compatibility_lines(baseline, line).is_ok() {
            return Err("migration baseline must identify an older compatibility line".into());
        }
    } else {
        require_matching_compatibility_lines(baseline, line)?;
    }
    let constant = |source: &str, name: &str| -> Result<u64> {
        let declaration = source
            .lines()
            .find(|line| line.starts_with(&format!("pub const {name}:")))
            .ok_or_else(|| format!("Missing format constant {name}"))?;
        Ok(declaration
            .split_once('=')
            .ok_or("Invalid format constant")?
            .1
            .trim()
            .trim_end_matches(';')
            .parse()?)
    };
    let archive = constant(
        include_str!("../../revault_lockbox_api/src/file_format/current_header.rs"),
        "LOCKBOX_FORMAT_VERSION",
    )?;
    let vault = constant(
        include_str!("../../revault_vault_api/src/vault_directory.rs"),
        "CURRENT_VAULT_STRUCTURE_VERSION",
    )?;
    if declaration["lockbox_format"].as_u64() != Some(archive)
        || declaration["vault_structure"].as_u64() != Some(vault)
    {
        return Err("Runtime formats differ from release-compatibility.json; explicitly declare and validate the new compatibility line before release".into());
    }
    for selected in [cli, bindings]
        .into_iter()
        .filter(|version| !version.is_empty())
    {
        require_matching_compatibility_lines(selected, line)?;
    }
    Ok(())
}

/// Only sealed, successful candidate evidence from a source on main is reusable.
pub(crate) fn verified_exporter_report(repository: &Path, id: u64) -> Result<Vec<u8>> {
    let gh = GitHub::new(repository)?;
    let candidate = gh.load(id)?;
    if candidate.scope == Scope::Bindings
        || candidate.source_sha != output(&gh.root, "git", &["rev-parse", "HEAD"])?
    {
        return Err("Exporter evidence must belong to this exact CLI candidate source".into());
    }
    hardware_gate::require(&gh, &candidate)?;
    let name = "migration-exporter-verification";
    if candidate
        .artifacts
        .iter()
        .filter(|artifact| artifact.name == name)
        .count()
        != 1
    {
        return Err("Candidate has no unique sealed migration exporter verification report".into());
    }
    let temporary = tempfile::tempdir()?;
    run_command(
        &gh.root,
        "gh",
        &[
            "run",
            "download",
            &id.to_string(),
            "--repo",
            &gh.repo,
            "--name",
            name,
            "--dir",
            &temporary.path().to_string_lossy(),
        ],
    )?;
    // Artifact IDs and digests must still match the sealed manifest after fetch.
    validate(
        &candidate,
        &gh.repo,
        id,
        &candidate.source_sha,
        &gh.artifacts(id)?,
    )?;
    Ok(fs::read(temporary.path().join("migration-exporters.json"))?)
}

pub(crate) fn require_main_release_source(repository: &Path) -> Result<()> {
    let gh = GitHub::new(repository)?;
    if !output(&gh.root, "git", &["diff", "HEAD", "--name-only"])?.is_empty() {
        return Err("Commit tracked source changes to main before publishing packages".into());
    }
    let sha = output(&gh.root, "git", &["rev-parse", "HEAD"])?;
    gh.require_main_source(&sha)
}
fn version(s: &str) -> Result<()> {
    if s.split('.').count() != 3
        || !s.split('.').all(|p| {
            !p.is_empty()
                && p.bytes().all(|c| c.is_ascii_digit())
                && (p == "0" || !p.starts_with('0'))
        })
    {
        return Err("Release versions must be stable MAJOR.MINOR.PATCH versions".into());
    }
    Ok(())
}
fn patch(s: &str) -> Result<String> {
    version(s)?;
    let (base, n) = s.rsplit_once('.').ok_or("invalid version")?;
    Ok(format!(
        "{base}.{}",
        n.parse::<u64>()?.checked_add(1).ok_or("version overflow")?
    ))
}
fn display(c: &Candidate) {
    println!("Candidate: {}\nScope: {}\nCommit: {}\nCLI: {}\nBindings: {}\nCI: https://github.com/{}/actions/runs/{}\nPublish:\n  revault-tool release publish --candidate {}", c.run_id,c.scope.name(),c.source_sha,c.cli_version,c.bindings_version,c.repository,c.run_id,c.run_id);
}

pub fn prepare(mut args: Prepare) -> Result<()> {
    if let Some(version) = args.version.take() {
        match args.scope {
            Scope::Cli => args.cli_version = Some(version),
            Scope::Bindings => args.bindings_version = Some(version),
            Scope::All => {
                return Err(
                    "For prepare all, use --cli-version and --bindings-version separately".into(),
                )
            }
        }
    }
    if (args.scope == Scope::Cli && args.bindings_version.is_some())
        || (args.scope == Scope::Bindings && args.cli_version.is_some())
    {
        return Err("The version option must match the selected release target".into());
    }

    let gh = GitHub::new(&args.repository)?;
    if output(&gh.root, "git", &["branch", "--show-current"])? != "main" {
        return Err("Release preparation must run from main; merge development work first".into());
    }
    let workflow = gh.api(&format!("actions/workflows/{WORKFLOW}"))?;
    if workflow["state"] != "active" {
        return Err(
            "Release candidate workflow must be active on the default branch before preparation"
                .into(),
        );
    }
    if !output(&gh.root, "git", &["status", "--porcelain"])?.is_empty() {
        return Err("Commit or stash working tree changes before preparing a release".into());
    }
    run_command(&gh.root, "git", &["fetch", "origin", "--tags"])?;
    if args.scope != Scope::Bindings && args.cli_version.is_none() {
        let current = current_version(&gh.root, Scope::Cli)?;
        let released = latest_released_version(&gh.root, "revault_cli-v", &current)?;
        args.cli_version = Some(prompt_version("CLI", &current, &released)?);
    }
    if args.scope != Scope::Cli && args.bindings_version.is_none() {
        let current = current_version(&gh.root, Scope::Bindings)?;
        let released = latest_released_version(&gh.root, "revault-api-v", &current)?;
        args.bindings_version = Some(prompt_version("bindings", &current, &released)?);
    }
    let (cli, bindings) = prepare_versions(
        &gh.root,
        args.scope,
        args.cli_version,
        args.bindings_version,
    )?;
    let sha = output(&gh.root, "git", &["rev-parse", "HEAD"])?;
    // A normal fast-forward push refuses concurrent remote-main changes.
    run_command(&gh.root, "git", &["push", "origin", "HEAD:refs/heads/main"])?;
    gh.require_main_source(&sha)?;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let source_ref = format!("release-candidates/{}-{nonce}", &sha[..12]);
    // Deliberately not a release tag: prepare never triggers publication.
    run_command(
        &gh.root,
        "git",
        &["push", "origin", &format!("{sha}:refs/heads/{source_ref}")],
    )?;
    let title = format!("prepare {} {source_ref}", args.scope.name());
    let id=gh.dispatch(&source_ref,json!({"mode":"prepare","scope":args.scope.name(),"cli_version":cli,"bindings_version":bindings,"candidate":"","request":source_ref}),&title)?;
    gh.remember(id, None)?;
    println!("Remembered candidate {id}. Preparation publishes no packages or release tags.");
    gh.watch(id)?;
    let candidate = gh.load(id)?;
    display(&candidate);
    Ok(())
}

fn selected_run(gh: &GitHub, args: &Selection) -> Result<u64> {
    Ok(args
        .candidate
        .or(gh
            .remembered()?
            .and_then(|s| s.promotion.or(Some(s.candidate))))
        .ok_or("No remembered release. Supply --candidate <run-id>.")?)
}

pub fn cancel(args: Selection) -> Result<()> {
    let gh = GitHub::new(&args.repository)?;
    let id = selected_run(&gh, &args)?;
    let run = gh.api(&format!("actions/runs/{id}"))?;
    if run["status"] == "completed" {
        println!("CI run {id} has already completed ({})", run["conclusion"]);
        return Ok(());
    }
    run_command(
        &gh.root,
        "gh",
        &["run", "cancel", &id.to_string(), "--repo", &gh.repo],
    )?;
    println!("Cancellation requested for CI run {id}; runners may take a moment to stop.");
    Ok(())
}

pub fn logs(args: Selection) -> Result<()> {
    let gh = GitHub::new(&args.repository)?;
    let id = selected_run(&gh, &args)?;
    print_failure_logs(&gh, id, args.full, &mut BTreeSet::new())
}

fn print_failure_logs(gh: &GitHub, id: u64, full: bool, visited: &mut BTreeSet<u64>) -> Result<()> {
    if visited.contains(&id) {
        return Ok(());
    }
    if visited.len() >= 32 {
        return Err(
            "Stopped following nested failures after 32 runs; inspect the remaining run links"
                .into(),
        );
    }
    visited.insert(id);
    println!(
        "Failure logs for CI run {id}: https://github.com/{}/actions/runs/{id}",
        gh.repo
    );
    let mut found = false;
    let mut unavailable = false;
    let mut nested = BTreeSet::new();
    for page in 1.. {
        let value = gh.api(&format!("actions/runs/{id}/jobs?per_page=100&page={page}"))?;
        let jobs = value["jobs"].as_array().ok_or("Missing jobs")?;
        for job in jobs {
            if !matches!(
                job["conclusion"].as_str(),
                Some("failure" | "timed_out" | "cancelled")
            ) {
                continue;
            }
            found = true;
            let job_id = job["id"].as_u64().ok_or("Missing job ID")?;
            println!(
                "\n{} ({})\nhttps://github.com/{}/actions/runs/{id}/job/{job_id}",
                job["name"], job["conclusion"], gh.repo
            );
            // The per-job endpoint is available as soon as that job finishes,
            // unlike gh run view --log-failed, which waits for the entire run.
            match output(
                &gh.root,
                "gh",
                &[
                    "api",
                    &format!("repos/{}/actions/jobs/{job_id}/logs", gh.repo),
                ],
            ) {
                Ok(log) if !log.trim().is_empty() => {
                    nested.extend(nested_failure_runs(&log));
                    if full {
                        println!("{log}");
                    } else {
                        println!("{}", failure_excerpt(&log));
                        println!("Use --full to print the complete job log.");
                    }
                }
                result => {
                    let reason = result
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "GitHub returned an empty log".into());
                    eprintln!("Logs unavailable for job {job_id}: {reason}. Retry release logs or open the job link.");
                    unavailable = true;
                }
            }
        }
        if jobs.len() < 100 {
            break;
        }
    }
    if !found {
        println!("No completed failed jobs yet. GitHub's API does not stream unfinished job logs.\nLive runner logs: https://github.com/{}/actions/runs/{id}", gh.repo);
    }
    for child in nested {
        if visited.contains(&child) {
            continue;
        }
        println!("\nFollowing failed nested CI run {child} referenced by run {id}:");
        if let Err(error) = print_failure_logs(gh, child, full, visited) {
            eprintln!("Nested failure logs unavailable for run {child}: {error}");
            unavailable = true;
        }
    }
    if unavailable {
        return Err("Some job logs were unavailable; available logs are printed above".into());
    }
    Ok(())
}

fn nested_failure_runs(log: &str) -> BTreeSet<u64> {
    log.lines()
        .filter_map(|line| {
            let line = clean_log_line(line);
            let (run, rest) = line
                .strip_prefix("revault-tool: CI run ")?
                .split_once(' ')?;
            if !rest.starts_with("finished with ") {
                return None;
            }
            let (_, selected) =
                rest.split_once("Read errors: revault-tool release logs --candidate ")?;
            let id = run.parse::<u64>().ok()?;
            (id > 0 && selected.trim().parse::<u64>().ok()? == id).then_some(id)
        })
        .collect()
}

fn failure_excerpt(log: &str) -> String {
    let lines: Vec<String> = log.lines().map(clean_log_line).collect();
    let mut selected = Vec::new();
    let mut context = false;
    let mut detail_lines: usize = 0;
    for line in &lines {
        let lower = line.to_ascii_lowercase();
        let diagnostic = lower.contains("##[error]")
            || lower.starts_with("failure: build failed")
            || lower.starts_with("* what went wrong:")
            || lower.starts_with("insufficient permissions")
            || lower.starts_with("the calling github action is not allowed")
            || lower.starts_with("authentication failed!")
            || (lower.starts_with("changed ") && lower.ends_with(".dart"))
            || lower.starts_with("revault-tool:")
            || lower.contains("error:")
            || lower.contains("error[e")
            || lower.contains("panic:")
            || lower.contains("unhandled exception")
            || lower.contains("assertionerror")
            || lower.contains("revaultexception(")
            || lower.contains("panicked at")
            || lower.contains("assertion failed")
            || lower.contains("conformance failure:")
            || lower.contains("... failed")
            || lower.contains("test result: failed");
        // These occur in setup output, not diagnostics.
        let noise = lower.contains("echo ")
            || lower.contains("cache_on_failure")
            || lower.contains("continue-on-failure");
        let continuation = detail_lines > 0
            || context
                && (line.starts_with(char::is_whitespace)
                    || line.is_empty()
                    || matches!(
                        line.trim(),
                        "Details:" | "Next step:" | "Caused by:" | "stdout:" | "stderr:"
                    ));
        if !noise && (diagnostic || continuation) {
            selected.push(line.as_str());
            context = true;
        } else {
            context = false;
        }
        detail_lines = if lower.trim() == "error:" || lower == "* what went wrong:" {
            12
        } else {
            detail_lines.saturating_sub(1)
        };
    }
    if selected.is_empty() {
        return lines[lines.len().saturating_sub(20)..].join("\n");
    }
    let mut excerpt = selected
        .iter()
        .take(160)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if selected.len() > 160 {
        excerpt.push_str("\n… excerpt truncated; use --full for the complete log");
    }
    excerpt.trim_end().to_owned()
}

fn clean_log_line(line: &str) -> String {
    // Remove terminal colour sequences so captured compiler diagnostics match reliably.
    let mut clean = String::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for code in chars.by_ref() {
                if ('@'..='~').contains(&code) {
                    break;
                }
            }
        } else if !ch.is_control() || ch == '\t' {
            clean.push(ch);
        }
    }
    if let Some((timestamp, rest)) = clean.split_once(' ') {
        if timestamp.as_bytes().get(10) == Some(&b'T') && timestamp.ends_with('Z') {
            return strip_buildkit_prefix(rest).trim_end().to_owned();
        }
    }
    strip_buildkit_prefix(&clean).trim_end().to_owned()
}

fn strip_buildkit_prefix(line: &str) -> &str {
    let mut parts = line.splitn(3, ' ');
    let task = parts.next().unwrap_or_default();
    let elapsed = parts.next().unwrap_or_default();
    let text = parts.next();
    if task
        .strip_prefix('#')
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        && elapsed.parse::<f64>().is_ok()
    {
        return text.unwrap_or(line);
    }
    line
}

pub fn status(options: StatusSelection) -> Result<()> {
    let args = options.selection;
    if let Err(error) = crate::release_status::report(&args.repository) {
        println!("Registry status unavailable: {error}");
    }
    let gh = GitHub::new(&args.repository)?;
    let remembered = gh.remembered()?;
    let id = args.candidate.or(remembered.as_ref().map(|s| s.candidate));
    if options.watch {
        let active = remembered
            .as_ref()
            .filter(|s| Some(s.candidate) == id)
            .and_then(|s| s.promotion)
            .or(id)
            .ok_or("No remembered release to watch")?;
        gh.watch(active)?;
    }

    if let Some(id) = id {
        let run = gh.api(&format!("actions/runs/{id}"))?;
        println!("Candidate {id}: {} / {}", run["status"], run["conclusion"]);
        if run["conclusion"] == "success" {
            display(&gh.load(id)?);
        }
        if let Some(state) = gh.remembered()?.filter(|s| s.candidate == id) {
            if let Some(p) = state.promotion {
                let publication = gh.api(&format!("actions/runs/{p}"))?;
                for page in 1.. {
                    let jobs =
                        gh.api(&format!("actions/runs/{p}/jobs?per_page=100&page={page}"))?;
                    let rows = jobs["jobs"].as_array().ok_or("Missing publication jobs")?;
                    for job in rows {
                        println!(
                            "  {}: {} / {}",
                            job["name"], job["status"], job["conclusion"]
                        );
                    }
                    if rows.len() < 100 {
                        break;
                    }
                }

                println!(
                    "Candidate publication: {} / {}\nhttps://github.com/{}/actions/runs/{p}",
                    publication["status"], publication["conclusion"], gh.repo
                );
            }
        }
    } else {
        let runs = gh.api(&format!(
            "actions/workflows/{WORKFLOW}/runs?event=workflow_dispatch&per_page=100"
        ))?;
        for run in runs["workflow_runs"].as_array().ok_or("missing runs")? {
            if run["display_title"]
                .as_str()
                .is_some_and(|s| s.starts_with("prepare "))
            {
                println!(
                    "{}  {}  {}  {}",
                    run["id"], run["conclusion"], run["head_sha"], run["html_url"]
                );
            }
        }
        println!(
            "Select a candidate explicitly: revault-tool release publish --candidate <run-id>"
        );
    }
    Ok(())
}

fn list_candidates(gh: &GitHub) -> Result<()> {
    let mut runs = Vec::new();
    for page in 1.. {
        let response = gh.api(&format!(
            "actions/workflows/{WORKFLOW}/runs?event=workflow_dispatch&per_page=100&page={page}"
        ))?;
        let batch = response["workflow_runs"]
            .as_array()
            .ok_or("Missing workflow runs")?;
        runs.extend(batch.iter().cloned());
        if batch.len() < 100 {
            break;
        }
    }
    println!("{}", candidate_listing(&runs));
    println!("\nPublish or retry using the PREPARE ID:\n  revault-tool release publish --candidate <PREPARE_ID>\nSuccessful preparation is required; publication also verifies candidate artifacts.");
    Ok(())
}

fn candidate_listing(runs: &[Value]) -> String {
    let mut publications = BTreeMap::new();
    for run in runs {
        let title = run["display_title"].as_str().unwrap_or_default();
        let parts: Vec<_> = title.split_whitespace().collect();
        if let ["publish", _, candidate] = parts.as_slice() {
            if let Ok(id) = candidate.parse::<u64>() {
                // GitHub returns runs newest first. Keep the most recent attempt.
                publications.entry(id).or_insert(run);
            }
        }
    }
    let mut output = format!(
        "{:<14} {:<9} {:<12} {:<14} {:<14} {}",
        "PREPARE ID", "SCOPE", "PREPARE", "PUBLICATION", "PUBLISH RUN", "CREATED (UTC)"
    );
    let mut count = 0;
    for run in runs {
        let title = run["display_title"].as_str().unwrap_or_default();
        let Some(rest) = title.strip_prefix("prepare ") else {
            continue;
        };
        let Some(id) = run["id"].as_u64() else {
            continue;
        };
        let scope = rest.split_whitespace().next().unwrap_or("?");
        let publication = publications
            .get(&id)
            .filter(|p| p["head_sha"] == run["head_sha"]);
        let status = |r: &Value| {
            if r["status"] == "completed" {
                r["conclusion"].as_str().unwrap_or("unknown").to_owned()
            } else {
                r["status"].as_str().unwrap_or("unknown").to_owned()
            }
        };
        let published = publication
            .map(|p| status(p))
            .unwrap_or_else(|| "not started".into());
        let publish_id = publication
            .and_then(|p| p["id"].as_u64())
            .map(|id| id.to_string())
            .unwrap_or_else(|| "-".into());
        output.push_str(&format!(
            "\n{id:<14} {scope:<9} {:<12} {published:<14} {publish_id:<14} {}",
            status(run),
            run["created_at"].as_str().unwrap_or("?")
        ));
        count += 1;
    }
    if count == 0 {
        output.push_str("\nNo prepare candidates found.");
    }
    output
}

fn dart_tag_needs_creation(refs: &Value, tag: &str, source_sha: &str) -> Result<bool> {
    let name = format!("refs/tags/{tag}");
    let refs = refs
        .as_array()
        .ok_or("GitHub returned invalid tag references")?;
    let Some(existing) = refs.iter().find(|reference| reference["ref"] == name) else {
        return Ok(true);
    };
    if existing["object"]["type"] != "commit" || existing["object"]["sha"] != source_sha {
        return Err(format!(
            "Tag {tag} already refers to another object; release tags cannot be moved"
        )
        .into());
    }
    Ok(false)
}

fn require_tag_push_enabled(message: &str) -> Result<()> {
    let message = message.to_ascii_lowercase();
    if [
        "[skip ci]",
        "[ci skip]",
        "[no ci]",
        "[skip actions]",
        "[actions skip]",
    ]
    .iter()
    .any(|directive| message.contains(directive))
        || message.lines().any(|line| {
            line.trim().eq_ignore_ascii_case("skip-checks: true")
                || line.trim().eq_ignore_ascii_case("skip-checks:true")
        })
    {
        return Err("Candidate commit suppresses tag-push workflows with a CI skip directive; Dart OIDC publication cannot run. Prepare a new source commit without the directive before publishing; never move an existing release tag.".into());
    }
    Ok(())
}

fn ensure_dart_publication_tag(gh: &GitHub, candidate: &Candidate) -> Result<()> {
    if candidate.scope == Scope::Cli {
        return Ok(());
    }
    // The pub.dev trusted workflow is triggered by this lightweight tag.
    // Its tag event contains the source SHA, not our requested run ID.
    // Do not create a tag when multiple successful prepares could match it.
    let runs = gh.api(&format!(
        "actions/workflows/{WORKFLOW}/runs?event=workflow_dispatch&status=success&head_sha={}&per_page=100&page=1",
        candidate.source_sha
    ))?;
    let matches = runs["workflow_runs"]
        .as_array()
        .ok_or("Missing candidate runs")?;
    let ids: Vec<_> = matches
        .iter()
        .filter(|run| {
            run["head_sha"] == candidate.source_sha
                && run["display_title"].as_str().is_some_and(|title| {
                    title.starts_with("prepare bindings ") || title.starts_with("prepare all ")
                })
        })
        .filter_map(|run| run["id"].as_u64())
        .collect();
    // A full page may conceal additional candidates. Fail closed rather than
    // create a tag that would be ambiguous on the remote publication path.
    if matches.len() >= 100 || ids != [candidate.run_id] {
        return Err("Dart tag does not uniquely select the requested sealed candidate; prepare a new unique source/version before creating a tag".into());
    }
    let commit = gh.api(&format!("git/commits/{}", candidate.source_sha))?;
    require_tag_push_enabled(
        commit["message"]
            .as_str()
            .ok_or("Missing candidate commit message")?,
    )?;
    let tag = format!("revault-dart-v{}", candidate.bindings_version);
    let refs = gh.api(&format!("git/matching-refs/tags/{tag}"))?;
    if dart_tag_needs_creation(&refs, &tag, &candidate.source_sha)? {
        // pub.dev requires a tag-push event. This runs in the user's publish
        // command, using their gh credentials, never CI's GITHUB_TOKEN (whose
        // tag creation would suppress the required workflow).
        if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true") {
            return Err("Create the Dart release tag through release publish with user GitHub credentials, outside GitHub Actions".into());
        }
        gh.post(
            "git/refs",
            json!({"ref":format!("refs/tags/{tag}"),"sha":candidate.source_sha}),
        )?;
    }
    Ok(())
}

pub fn publish(options: PublishSelection) -> Result<()> {
    let args = options.selection;
    let gh = GitHub::new(&args.repository)?;
    if options.list {
        return list_candidates(&gh);
    }
    let remembered = gh.remembered()?;
    let id = args
        .candidate
        .or(remembered.as_ref().map(|s| s.candidate))
        .ok_or("No remembered candidate. Run release status and supply --candidate <run-id>.")?;
    let c = gh.load(id)?;
    if args.candidate.is_none()
        && (!output(&gh.root, "git", &["status", "--porcelain"])?.is_empty()
            || output(&gh.root, "git", &["rev-parse", "HEAD"])? != c.source_sha)
    {
        return Err("Checkout changed since preparation. Prepare again, or explicitly select the old candidate with --candidate.".into());
    }
    let remote = gh.api(&format!("git/ref/heads/{}", c.source_ref))?;
    if remote["object"]["sha"] != c.source_sha {
        return Err("Candidate branch moved; prepare a new candidate".into());
    }
    display(&c);
    // Recover the same publication run on any machine, including after an interrupted dispatch.
    let title = format!("publish {} {id}", c.scope.name());
    let runs = gh.api(&format!(
        "actions/workflows/{WORKFLOW}/runs?event=workflow_dispatch&per_page=100"
    ))?;
    let previous = runs["workflow_runs"]
        .as_array()
        .ok_or("missing runs")?
        .iter()
        .find(|r| r["display_title"] == title && r["head_sha"] == c.source_sha);
    // An already completed publication is idempotent; missing or expired
    // hardware evidence must block new/partial publication, not reporting an
    // already-published release. Check before the user-credential Dart tag.
    if previous.is_none_or(|run| run["conclusion"] != "success") {
        hardware_gate::require(&gh, &c)?;
        ensure_dart_publication_tag(&gh, &c)?;
    }
    let run_id = if let Some(run) = previous {
        let run_id = run["id"].as_u64().ok_or("invalid run ID")?;
        if run["conclusion"] == "success" {
            println!("Candidate {id} is already published.");
            gh.remember(id, Some(run_id))?;
            return Ok(());
        }
        if run["status"] == "completed" {
            run_command(
                &gh.root,
                "gh",
                &[
                    "run",
                    "rerun",
                    &run_id.to_string(),
                    "--repo",
                    &gh.repo,
                    "--failed",
                ],
            )?;
        }
        run_id
    } else {
        gh.dispatch(&c.source_ref,json!({"mode":"publish","scope":c.scope.name(),"cli_version":c.cli_version,"bindings_version":c.bindings_version,"candidate":id.to_string(),"request":id.to_string()}),&title)?
    };
    gh.remember(id, Some(run_id))?;
    gh.watch(run_id)?;
    println!("Published candidate {id}; retained CI artifacts were promoted without repeating the preflight.");
    Ok(())
}

pub fn ci(args: Ci) -> Result<()> {
    let gh = GitHub::new(&args.repository)?;
    if args.action == "seal" {
        let id = std::env::var("GITHUB_RUN_ID")?.parse()?;
        let source_sha = std::env::var("GITHUB_SHA")?;
        let c = Candidate {
            schema: 1,
            repository: gh.repo.clone(),
            run_id: id,
            source_sha: source_sha.clone(),
            source_ref: std::env::var("GITHUB_REF_NAME")?,
            scope: args.scope,
            cli_version: args.cli_version,
            bindings_version: args.bindings_version,
            artifacts: gh.artifacts(id)?,
        };
        validate(&c, &gh.repo, id, &source_sha, &c.artifacts)?;
        gh.require_main_source(&source_sha)?;
        fs::write(args.output, serde_json::to_vec_pretty(&c)?)?;
    } else {
        let crates_target = match args.action.as_str() {
            "promote-crates-cli" | "verify-crates-cli" => Some(Scope::Cli),
            "promote-crates-bindings" | "verify-crates-bindings" => Some(Scope::Bindings),
            _ => None,
        };
        let candidate_id = match (args.candidate, crates_target) {
            (Some(id), _) => id,
            (None, Some(target)) if args.action.starts_with("promote-") => {
                // Legacy tag/retry entry points can only select an unambiguous
                // sealed prepare of this exact source and target. Never walk
                // back to an older or differently qualified artifact run.
                let sha = std::env::var("GITHUB_SHA")?;
                let runs = gh.api(&format!("actions/workflows/{WORKFLOW}/runs?event=workflow_dispatch&status=success&head_sha={sha}&per_page=100"))?;
                let rows = runs["workflow_runs"].as_array().ok_or("missing runs")?;
                let prefix = format!("prepare {} ", target.name());
                let ids: Vec<_> = rows
                    .iter()
                    .filter(|run| {
                        run["head_sha"] == sha
                            && run["display_title"].as_str().is_some_and(|title| {
                                title.starts_with(&prefix) || title.starts_with("prepare all ")
                            })
                    })
                    .filter_map(|run| run["id"].as_u64())
                    .collect();
                if rows.len() >= 100 || ids.len() != 1 {
                    return Err("No unique sealed release candidate for this exact source; supply --candidate explicitly".into());
                }
                ids[0]
            }
            _ => return Err("--candidate is required".into()),
        };
        let c = gh.load(candidate_id)?;
        if args.action == "check-hardware-report" {
            return hardware_gate::check_report(
                &gh,
                &c,
                args.report.as_deref().ok_or("--report is required")?,
            );
        }
        if args.action == "verify-hardware" {
            if c.source_sha != std::env::var("REVAULT_EXPECTED_SOURCE_SHA")? {
                return Err("Publication SHA differs from the sealed candidate".into());
            }
            return hardware_gate::require(&gh, &c);
        }
        if c.source_sha != std::env::var("GITHUB_SHA")?
            || ((!args.action.starts_with("promote-crates-"))
                && (c.scope != args.scope
                    || c.cli_version != args.cli_version
                    || c.bindings_version != args.bindings_version))
        {
            return Err("Publication inputs differ from the validated candidate".into());
        }
        if let Some(target) = crates_target {
            if c.scope != Scope::All && c.scope != target {
                return Err(
                    "Crate publication target is outside the validated candidate scope".into(),
                );
            }
        }
        hardware_gate::require(&gh, &c)?;
        if crates_target.is_some() && args.action.starts_with("verify-") {
            return Ok(());
        }
        if crates_target.is_some()
            || matches!(args.action.as_str(), "promote-cli" | "promote-bindings")
        {
            let cli = args.action == "promote-cli";
            let workflow = if crates_target.is_some() {
                "revault-crates-release.yml"
            } else if cli {
                "revault_cli-v-release.yml"
            } else {
                "bindings-native-release.yml"
            };
            let title = if let Some(target) = crates_target {
                format!("publish {} crates candidate {}", target.name(), c.run_id)
            } else {
                format!("promote candidate {}", c.run_id)
            };
            let runs = gh.api(&format!(
                "actions/workflows/{workflow}/runs?event=workflow_dispatch&per_page=100"
            ))?;
            let existing = runs["workflow_runs"]
                .as_array()
                .ok_or("missing runs")?
                .iter()
                .find(|r| r["display_title"] == title && r["head_sha"] == c.source_sha);
            let id = if let Some(run) = existing {
                let id = run["id"].as_u64().ok_or("missing run ID")?;
                if run["conclusion"] == "success" {
                    return Ok(());
                }
                if run["status"] == "completed" {
                    run_command(
                        &gh.root,
                        "gh",
                        &[
                            "run",
                            "rerun",
                            &id.to_string(),
                            "--repo",
                            &gh.repo,
                            "--failed",
                        ],
                    )?;
                }
                id
            } else {
                let inputs = if let Some(target) = crates_target {
                    json!({"target":target.name(),"candidate":c.run_id.to_string(),"candidate_scope":c.scope.name(),"cli_version":c.cli_version,"bindings_version":c.bindings_version,"publish":true})
                } else if cli {
                    json!({"candidate":true,"version":c.cli_version,"promotion_run_id":c.run_id.to_string()})
                } else {
                    json!({"version":c.bindings_version,"publish":true,"targets":"npm,python,maven,nuget,dart,ruby,lua,rust,git,homebrew","promotion_run_id":c.run_id.to_string(),"promotion_source_sha":c.source_sha})
                };
                gh.post(
                    &format!("actions/workflows/{workflow}/dispatches"),
                    json!({"ref":c.source_ref,"inputs":inputs}),
                )?;
                let mut id = None;
                for _ in 0..60 {
                    let runs = gh.api(&format!(
                        "actions/workflows/{workflow}/runs?event=workflow_dispatch&per_page=100"
                    ))?;
                    if let Some(run) = runs["workflow_runs"]
                        .as_array()
                        .ok_or("missing runs")?
                        .iter()
                        .find(|r| r["display_title"] == title && r["head_sha"] == c.source_sha)
                    {
                        id = run["id"].as_u64();
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
                id.ok_or("Publication dispatch accepted, but run not found; retry to recover")?
            };
            return gh.watch(id);
        }
        if args.action == "tags" {
            for tag in [
                if c.scope != Scope::Bindings {
                    Some(format!("revault_cli-v{}", c.cli_version))
                } else {
                    None
                },
                if c.scope != Scope::Cli {
                    Some(format!("revault-api-v{}", c.bindings_version))
                } else {
                    None
                },
            ]
            .into_iter()
            .flatten()
            {
                // API creation with GITHUB_TOKEN does not trigger the tag-push release workflows.
                let existing = Command::new("gh")
                    .current_dir(&gh.root)
                    .args(["api", &format!("repos/{}/git/ref/tags/{tag}", gh.repo)])
                    .output()?;
                if existing.status.success() {
                    let value: Value = serde_json::from_slice(&existing.stdout)?;
                    if value["object"]["type"] != "commit" || value["object"]["sha"] != c.source_sha
                    {
                        return Err(format!("Tag {tag} already refers to another object").into());
                    }
                } else {
                    gh.post(
                        "git/refs",
                        json!({"ref":format!("refs/tags/{tag}"),"sha":c.source_sha}),
                    )?;
                }
            }
        }
    }
    Ok(())
}

// Version preparation is kept separate from publication. Existing migration-format
// dependencies without a local path must keep their pinned historical versions.
fn prepare_versions(
    root: &Path,
    scope: Scope,
    cli: Option<String>,
    bindings: Option<String>,
) -> Result<(String, String)> {
    let metadata: Value = serde_json::from_str(&output(
        root,
        "cargo",
        &[
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
            "rust/Cargo.toml",
        ],
    )?)?;
    let packages = metadata["packages"].as_array().ok_or("missing packages")?;
    let cli_package = packages
        .iter()
        .find(|p| p["name"] == "revault_cli")
        .ok_or("missing CLI package")?;
    let cli = if scope != Scope::Bindings {
        next_version(root, "revault_cli-v", &string(cli_package, "version")?, cli)?
    } else {
        String::new()
    };
    let dart = fs::read_to_string(root.join("bindings/dart/pubspec.yaml"))?;
    let current = dart
        .lines()
        .find_map(|l| l.strip_prefix("version: "))
        .ok_or("missing Dart version")?;
    let bindings = if scope != Scope::Cli {
        next_version(root, "revault-api-v", current, bindings)?
    } else {
        String::new()
    };
    if !cli.is_empty() {
        version(&cli)?;
    }
    if !bindings.is_empty() {
        version(&bindings)?;
    }
    let selected_cli = if cli.is_empty() {
        string(cli_package, "version")?
    } else {
        cli.clone()
    };
    let selected_bindings = if bindings.is_empty() {
        current.to_owned()
    } else {
        bindings.clone()
    };
    require_matching_compatibility_lines(&selected_cli, &selected_bindings)?;
    require_declared_release_line(&selected_cli, &selected_bindings)?;
    let mut versions = BTreeMap::new();
    for p in packages {
        if p["publish"].as_array().is_some_and(|v| v.is_empty()) {
            continue;
        }
        let name = string(p, "name")?;
        if frozen_migration_package(&name) || name == "revault_secure_memory" {
            continue;
        }
        if !crate::release::CLI_PUBLISH_PACKAGES.contains(&name.as_str())
            && !["revault_bindings", "revault_wasm_bindings"].contains(&name.as_str())
        {
            continue;
        }
        if scope == Scope::Cli && !crate::release::CLI_PUBLISH_PACKAGES.contains(&name.as_str()) {
            continue;
        }
        // CLI publishes its complete dependency chain; bindings publish their API dependencies.
        if scope == Scope::Bindings
            && !crate::release::RUST_BINDING_SOURCE_PACKAGES.contains(&name.as_str())
            && !["revault_bindings", "revault_wasm_bindings"].contains(&name.as_str())
        {
            continue;
        }
        versions.insert(
            name.clone(),
            if name == "revault_cli" {
                cli.clone()
            } else {
                patch(&string(p, "version")?)?
            },
        );
    }
    let tracked = output(root, "git", &["ls-files", "*Cargo.toml"])?;
    for path in tracked.lines() {
        let full = root.join(path);
        let mut doc = fs::read_to_string(&full)?.parse::<toml_edit::DocumentMut>()?;
        if let Some(name) = doc
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
        {
            // Historical code and its dependency requirements are frozen too;
            // changing them requires an explicit exporter release and new pin.
            if frozen_migration_package(name) {
                continue;
            }
            if let Some(v) = versions.get(name) {
                doc["package"]["version"] = toml_edit::value(v);
            }
        }
        update_dependencies(doc.as_table_mut(), &versions);
        fs::write(full, doc.to_string())?;
    }
    update_manual_versions(root, &versions)?;
    if !bindings.is_empty() {
        fs::write(
            root.join("bindings/dart/pubspec.yaml"),
            dart.replacen(
                &format!("version: {current}"),
                &format!("version: {bindings}"),
                1,
            ),
        )?;
    }
    if !bindings.is_empty() {
        let generated = root.join("bindings/dart/lib/src/version/version.g.dart");
        if generated.exists() {
            fs::write(generated,format!("/// GENERATED BY revault-tool release prepare. Do not modify.\n/// Package version.\nString packageVersion = '{bindings}';\n"))?;
        }
    }
    // These are separate Cargo workspaces, each with its own dependency lock.
    for manifest in [
        "rust/Cargo.toml",
        "bindings/rust/Cargo.toml",
        "bindings/e2e/rust/Cargo.toml",
        "rust/fuzz/Cargo.toml",
    ] {
        output(
            root,
            "cargo",
            &[
                "metadata",
                "--format-version",
                "1",
                "--manifest-path",
                manifest,
            ],
        )?;
    }
    let prefix = if scope == Scope::Bindings {
        "revault-api-v*"
    } else {
        "revault_cli-v*"
    };
    let tags = output(
        root,
        "git",
        &["tag", "--list", prefix, "--sort=-version:refname"],
    )?;
    let range = tags
        .lines()
        .next()
        .map(|t| format!("{t}..HEAD"))
        .unwrap_or_else(|| "HEAD".into());
    let reviewed = root.join(format!("release-notes/all-{cli}.txt"));
    let notes = if scope == Scope::All && cli == bindings && reviewed.try_exists()? {
        let text = fs::read_to_string(reviewed)?;
        if text.trim().is_empty() {
            return Err("The reviewed release notes are empty".into());
        }
        text.trim_end().to_owned()
    } else {
        output(root, "git", &["log", &range, "--format=- %s"])?
    };
    if !bindings.is_empty() {
        let changelog = root.join("bindings/dart/CHANGELOG.md");
        let previous = match fs::read_to_string(&changelog) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        let header = format!("## {bindings}");
        if !previous
            .lines()
            .any(|line| line.trim_start_matches('#').trim() == bindings)
        {
            fs::write(&changelog, format!("{header}\n\n{notes}\n\n{previous}"))?;
        }
        run_command(root, "git", &["add", "bindings/dart/CHANGELOG.md"])?;
    }
    fs::create_dir_all(root.join("release-notes"))?;
    fs::write(
        root.join("release-notes/candidate.txt"),
        format!(
            "Release {}\nCLI: {cli}\nBindings: {bindings}\n\n{notes}\n",
            scope.name()
        ),
    )?;
    run_command(root, "git", &["add", "--update"])?;
    run_command(
        root,
        "git",
        &[
            "add",
            "release-notes/candidate.txt",
            "rust/Cargo.lock",
            "bindings/rust/Cargo.lock",
            "bindings/e2e/rust/Cargo.lock",
            "rust/fuzz/Cargo.lock",
        ],
    )?;
    run_command(
        root,
        "git",
        &[
            "commit",
            "-m",
            &format!(
                // Skip directives also suppress Dart's required tag-push event.
                "[release candidate] Prepare {} release: CLI {cli}, bindings {bindings}",
                scope.name()
            ),
        ],
    )?;
    Ok((cli, bindings))
}
fn update_manual_versions(root: &Path, versions: &BTreeMap<String, String>) -> Result<()> {
    let path = root.join("manual/.gitbook/vars.yaml");
    if !path.exists() {
        return Ok(());
    }
    let mut source = fs::read_to_string(&path)?;
    for (package, variable) in [
        ("revault_cli", "cli_version"),
        ("revault_key_server", "key_server_version"),
    ] {
        let Some(version) = versions.get(package) else {
            continue;
        };
        let prefix = format!("{variable}:");
        let lines = source
            .lines()
            .filter(|line| line.starts_with(&prefix))
            .collect::<Vec<_>>();
        if lines.len() != 1 {
            return Err(
                format!("Expected one {variable} declaration in {}", path.display()).into(),
            );
        }
        source = source.replacen(lines[0], &format!("{variable}: {version}"), 1);
    }
    fs::write(path, source)?;
    Ok(())
}

fn current_version(root: &Path, scope: Scope) -> Result<String> {
    match scope {
        Scope::Cli => {
            let metadata: Value = serde_json::from_str(&output(
                root,
                "cargo",
                &[
                    "metadata",
                    "--no-deps",
                    "--format-version",
                    "1",
                    "--manifest-path",
                    "rust/Cargo.toml",
                ],
            )?)?;
            metadata["packages"]
                .as_array()
                .and_then(|packages| {
                    packages
                        .iter()
                        .find(|package| package["name"] == "revault_cli")
                })
                .map(|package| string(package, "version"))
                .ok_or_else(|| "missing CLI package".to_owned())?
        }
        Scope::Bindings => {
            let dart = fs::read_to_string(root.join("bindings/dart/pubspec.yaml"))?;
            dart.lines()
                .find_map(|line| line.strip_prefix("version: "))
                .map(str::to_owned)
                .ok_or_else(|| "missing Dart version".into())
        }
        Scope::All => Err("a release target is required".into()),
    }
}

fn prompt_version(target: &str, current: &str, released: &str) -> Result<String> {
    if !std::io::stdin().is_terminal() {
        return Err(format!(
            "Choose the {target} version explicitly: --{}-version patch|minor|major|MAJOR.MINOR.PATCH",
            if target == "CLI" { "cli" } else { "bindings" }
        )
        .into());
    }
    let next_patch = patch(released)?;
    let (major, minor, _) = version_tuple(released)?;
    let next_minor = format!(
        "{major}.{}.0",
        minor.checked_add(1).ok_or("Version overflow")?
    );
    let next_major = format!("{}.0.0", major.checked_add(1).ok_or("Version overflow")?);
    println!("{target} versions:\n  Current: {current}\n  Latest released: {released}");
    loop {
        println!("  1) Patch  -> {next_patch}");
        println!("  2) Minor  -> {next_minor}");
        println!("  3) Major  -> {next_major}");
        println!("  4) Retain current version -> {current}");
        println!("  5) Enter an exact MAJOR.MINOR.PATCH version");
        print!("Select {target} version [1]: ");
        std::io::stdout().flush()?;
        let mut input = String::new();
        if std::io::stdin().read_line(&mut input)? == 0 {
            return Err("Version selection cancelled".into());
        }
        let input = input.trim();
        let input = if input.is_empty() { "1" } else { input };
        match input {
            "1" => return Ok("patch".into()),
            "2" => return Ok("minor".into()),
            "3" => return Ok("major".into()),
            "4" => return Ok(current.to_owned()),
            "5" => {
                print!("Enter exact {target} version: ");
                std::io::stdout().flush()?;
                let mut exact = String::new();
                if std::io::stdin().read_line(&mut exact)? == 0 {
                    return Err("Version selection cancelled".into());
                }
                let exact = exact.trim();
                if version(exact).is_ok() {
                    return Ok(exact.to_owned());
                }
            }
            _ => {}
        }
        eprintln!("Select 1, 2, 3, 4, or 5; exact versions must look like 1.2.3.");
    }
}

fn next_version(
    root: &Path,
    prefix: &str,
    current: &str,
    requested: Option<String>,
) -> Result<String> {
    let highest = latest_released_version(root, prefix, current)?;
    let (major, minor, _) = version_tuple(&highest)?;
    let next = match requested.as_deref().unwrap_or("patch") {
        "patch" => patch(&highest)?,
        "minor" => format!(
            "{major}.{}.0",
            minor.checked_add(1).ok_or("Version overflow")?
        ),
        "major" => format!("{}.0.0", major.checked_add(1).ok_or("Version overflow")?),
        exact => exact.to_owned(),
    };
    if version_tuple(&next)? <= version_tuple(&highest)? {
        return Err(format!("Version {next} must exceed {highest}").into());
    }
    Ok(next)
}

fn latest_released_version(root: &Path, prefix: &str, current: &str) -> Result<String> {
    // Development manifests may carry a prerelease suffix. Only published tags
    // and requested release versions must use the stable X.Y.Z spelling.
    let source = semver::Version::parse(current)?;
    let tags = output(root, "git", &["tag", "--list", &format!("{prefix}*")])?;
    let mut highest: Option<String> = None;
    for tag in tags.lines() {
        if let Some(released) = tag.strip_prefix(prefix) {
            let Ok(released_tuple) = version_tuple(released) else {
                continue;
            };
            let is_newer = highest
                .as_deref()
                .map(|known| released_tuple > version_tuple(known).expect("validated version"))
                .unwrap_or(true);
            if is_newer {
                highest = Some(released.to_owned());
            }
        }
    }
    Ok(highest.unwrap_or_else(|| format!("{}.{}.{}", source.major, source.minor, source.patch)))
}

fn version_tuple(s: &str) -> Result<(u64, u64, u64)> {
    version(s)?;
    let n = s
        .split('.')
        .map(str::parse::<u64>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok((n[0], n[1], n[2]))
}
fn update_dependencies(table: &mut toml_edit::Table, versions: &BTreeMap<String, String>) {
    for (key, item) in table.iter_mut() {
        if matches!(
            key.get(),
            "dependencies" | "dev-dependencies" | "build-dependencies"
        ) {
            if let Some(deps) = item.as_table_mut() {
                for (name, dep) in deps.iter_mut() {
                    if let Some(t) = dep.as_inline_table_mut() {
                        if t.contains_key("path") {
                            let package = t
                                .get("package")
                                .and_then(|v| v.as_str())
                                .unwrap_or(name.get());
                            if let Some(v) = versions.get(package) {
                                t.insert("version", v.as_str().into());
                            }
                        }
                    } else if let Some(t) = dep.as_table_mut() {
                        if t.contains_key("path") {
                            let package = t
                                .get("package")
                                .and_then(|v| v.as_str())
                                .unwrap_or(name.get());
                            if let Some(v) = versions.get(package) {
                                t["version"] = toml_edit::value(v);
                            }
                        }
                    }
                }
            }
        } else if let Some(t) = item.as_table_mut() {
            update_dependencies(t, versions);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dart_publication_refuses_source_commit_skip_directives() {
        for directive in [
            "[skip ci]",
            "[ci skip]",
            "[no ci]",
            "[skip actions]",
            "[actions skip]",
            "skip-checks: true",
            "skip-checks:true",
        ] {
            assert!(require_tag_push_enabled(&format!("Release\n\n{directive}")).is_err());
        }
        assert!(require_tag_push_enabled("Prepare all release: CLI 0.5.2, bindings 0.5.2").is_ok());
    }

    #[test]
    fn dart_publication_tag_is_created_once_and_never_moved() {
        let tag = "revault-dart-v0.5.1";
        let sha = "validated-source";
        assert!(dart_tag_needs_creation(&json!([]), tag, sha).unwrap());
        let existing =
            json!([{"ref":format!("refs/tags/{tag}"),"object":{"type":"commit","sha":sha}}]);
        assert!(!dart_tag_needs_creation(&existing, tag, sha).unwrap());
        assert!(dart_tag_needs_creation(&existing, tag, "other-source").is_err());
        let annotated =
            json!([{"ref":format!("refs/tags/{tag}"),"object":{"type":"tag","sha":sha}}]);
        assert!(dart_tag_needs_creation(&annotated, tag, sha).is_err());
        let prefix = json!([{"ref":format!("refs/tags/{tag}0"),"object":{"type":"commit","sha":"other-source"}}]);
        assert!(dart_tag_needs_creation(&prefix, tag, sha).unwrap());
        assert!(dart_tag_needs_creation(&json!({"error":"unavailable"}), tag, sha).is_err());
    }

    #[test]
    fn public_versions_share_the_declared_compatibility_line() {
        for (cli, bindings) in [
            ("0.5.1", "0.5.0"),
            ("0.5.0-dev.1", "0.5.2"),
            ("1.2.0", "1.9.3"),
        ] {
            assert!(require_matching_compatibility_lines(cli, bindings).is_ok());
        }
        for (cli, bindings) in [("0.4.1", "0.5.0"), ("1.2.0", "2.0.0")] {
            assert!(require_matching_compatibility_lines(cli, bindings).is_err());
        }
        assert!(require_declared_release_line("0.8.0-dev.1", "0.8.0").is_ok());
        assert!(require_declared_release_line("0.7.0", "0.7.0").is_err());
        assert!(require_declared_release_line("0.4.1", "0.4.2").is_err());
        assert!(require_declared_release_line("0.5.0", "0.5.0").is_err());
    }

    #[test]
    fn frozen_exporters_are_not_bumped_with_cli_releases() {
        for name in [
            "revault_migrate_v1",
            "revault_migrate_v2",
            "revault_migrate_v3",
            "revault_migration_format",
            "revault_archive_v3_reader",
            "revault_vault_v1_reader",
        ] {
            assert!(frozen_migration_package(name));
        }
        for name in [
            "revault_cli",
            "revault_vault_api",
            "revault_migration",
            "revault_secure_memory",
        ] {
            assert!(!frozen_migration_package(name));
        }
    }

    #[test]
    fn release_source_must_remain_in_remote_main_history() {
        let sha = "a".repeat(40);
        for status in ["identical", "ahead"] {
            assert!(main_contains_candidate(
                &json!({"status":status,"merge_base_commit":{"sha":sha}}),
                &sha
            ));
        }
        for status in ["behind", "diverged"] {
            assert!(!main_contains_candidate(
                &json!({"status":status,"merge_base_commit":{"sha":sha}}),
                &sha
            ));
        }
        assert!(!main_contains_candidate(
            &json!({"status":"ahead","merge_base_commit":{"sha":"other"}}),
            &sha
        ));
    }
    #[test]
    fn publication_excerpt_keeps_gradle_and_pub_rejections() {
        let gradle = "FAILURE: Build failed with an exception.\n\n* What went wrong:\nFailed to stop service 'maven-central-build-service'.\n> Deployment validation timed out after 900s. Last known state: PUBLISHING";
        assert!(failure_excerpt(gradle).contains("Last known state: PUBLISHING"));
        let dart = "Uploading...\nInsufficient permissions to the resource at the https://pub.dev package repository.\nThe calling GitHub Action is not allowed to publish, because: publishing is not allowed from 'workflow_dispath' events.\nAuthentication failed!";
        assert!(failure_excerpt(dart).contains("workflow_dispath"));
    }
    #[test]
    fn candidate_list_distinguishes_preparation_and_publication() {
        let runs = vec![
            json!({"id":30,"display_title":"publish all 10","head_sha":"a","status":"completed","conclusion":"failure"}),
            json!({"id":20,"display_title":"publish all 10","head_sha":"a","status":"completed","conclusion":"success"}),
            json!({"id":11,"display_title":"prepare cli ref","head_sha":"b","status":"in_progress","conclusion":null}),
            json!({"id":10,"display_title":"prepare all ref","head_sha":"a","status":"completed","conclusion":"success"}),
        ];
        let listing = candidate_listing(&runs);
        let rows: Vec<Vec<_>> = listing
            .lines()
            .skip(1)
            .map(|l| l.split_whitespace().collect())
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(&rows[0][..3], &["11", "cli", "in_progress"]);
        assert_eq!(&rows[1][..5], &["10", "all", "success", "failure", "30"]);
        assert!(candidate_listing(&[]).contains("No prepare candidates found"));
    }

    #[test]
    fn nested_failures_follow_run_diagnostics_once() {
        let diagnostic = "2026-09-09T10:34:47.7121687Z revault-tool: CI run 34340721302 finished with \"failure\". Read errors: revault-tool release logs --candidate 34340721302";
        assert_eq!(
            nested_failure_runs(&format!("{diagnostic}\n{diagnostic}")),
            BTreeSet::from([34340721302])
        );
        assert!(nested_failure_runs(
            "echo revault-tool: CI run 12 finished with failure. Read errors: revault-tool release logs --candidate 12\nrevault-tool: CI run 12 finished with failure. Read errors: revault-tool release logs --candidate 13"
        ).is_empty());
    }

    #[test]
    fn publishing_failure_excerpt_keeps_registry_rejection() {
        let log = "2026-09-09T10:34:47.7099187Z error: failed to publish to registry at https://crates.io\n2026-09-09T10:34:47.7099782Z \n2026-09-09T10:34:47.7099916Z Caused by:\n2026-09-09T10:34:47.7100885Z   the remote server responded with an error (status 403 Forbidden): The provided access token is not valid for crate `revault_migrate_vault_v2`";
        let excerpt = failure_excerpt(log);
        assert!(excerpt.contains("403 Forbidden"));
        assert!(excerpt.contains("revault_migrate_vault_v2"));
    }

    fn candidate() -> Candidate {
        Candidate {
            schema: 1,
            repository: "org/repo".into(),
            run_id: 42,
            source_sha: "a".repeat(40),
            source_ref: "release-candidates/a-1".into(),
            scope: Scope::All,
            cli_version: "0.8.0".into(),
            bindings_version: "0.8.0".into(),
            artifacts: vec![
                Artifact {
                    id: 1,
                    name: "native-linux".into(),
                    digest: format!("sha256:{}", "b".repeat(64)),
                },
                Artifact {
                    id: 2,
                    name: "crate-identity-verification".into(),
                    digest: format!("sha256:{}", "c".repeat(64)),
                },
            ],
        }
    }
    #[test]
    fn candidate_requires_unique_crate_identity_report() {
        let mut c = candidate();
        let report = c.artifacts.pop().unwrap();
        assert!(validate(&c, &c.repository, 42, &c.source_sha, &c.artifacts).is_err());
        c.artifacts.extend([report.clone(), report]);
        assert!(validate(&c, &c.repository, 42, &c.source_sha, &c.artifacts).is_err());
    }
    #[test]
    fn completed_jobs_collapse_with_elapsed_time_across_midnight() {
        let job = json!({"id":7,"name":"CLI build","status":"completed","conclusion":"success",
            "started_at":"2026-09-08T23:58:00Z","completed_at":"2026-09-09T00:03:43Z",
            "steps":[{"name":"Build artifacts","status":"completed","conclusion":"success"}]});
        assert_eq!(job_progress(&job), "✓ CLI build — complete in 5m43s");
        assert_eq!(
            github_seconds("2024-03-01T00:00:00Z").unwrap()
                - github_seconds("2024-02-28T00:00:00Z").unwrap(),
            172800
        );
        assert!(github_seconds("invalid").is_none());
    }

    #[test]
    fn failure_excerpt_hides_unrelated_job_output() {
        let log =
            "compile lots of crates\nnormal output\nerror: password profile test failed\nfinished";
        assert_eq!(failure_excerpt(log), "error: password profile test failed");
    }

    #[test]
    fn watcher_reports_phase_changes_once_in_redirected_output() {
        let mut display = WatchDisplay::default();
        let mut job = json!({"id":1,"name":"Linux CLI","status":"in_progress",
            "steps":[{"name":"Build","status":"in_progress"}]});
        let failures = BTreeMap::new();
        let first = display.render(&[job.clone()], &failures, false);
        assert!(first.contains("Linux CLI"));
        assert!(first.contains("Build: running"));
        assert!(display.render(&[job.clone()], &failures, false).is_empty());
        job["steps"][0]["name"] = json!("CLI tests");
        let changed = display.render(&[job], &failures, false);
        assert!(changed.contains("CLI tests: running"));
        assert!(!changed.contains("Build: running"));
    }

    #[test]
    fn dashboard_distinguishes_skipped_cancelled_and_neutral_jobs() {
        let jobs = vec![
            json!({"id":1,"name":"Publish","status":"completed","conclusion":"skipped"}),
            json!({"id":2,"name":"Interrupted tests","status":"completed","conclusion":"cancelled"}),
            json!({"id":3,"name":"Neutral check","status":"completed","conclusion":"neutral"}),
        ];
        let page = WatchDisplay::default().render(&jobs, &BTreeMap::new(), true);
        assert!(page.contains("1 cancelled · 1 skipped · 1 other completed"));
        assert!(page.contains("Interrupted tests — cancelled"));
        assert!(!page.contains("Publish"));
        let page = WatchDisplay::default().render(&jobs[..1], &BTreeMap::new(), true);
        assert!(page.contains("0 cancelled · 1 skipped"));
    }

    #[test]
    fn dashboard_collapses_successes_and_retains_failure_details() {
        let jobs = vec![
            json!({"id":1,"name":"Passed job","status":"completed","conclusion":"success"}),
            json!({"id":2,"name":"Failed job","status":"completed","conclusion":"failure",
                "steps":[{"name":"Compile","conclusion":"failure"}]}),
            json!({"id":3,"name":"Still testing","status":"in_progress"}),
        ];
        let failures = BTreeMap::from([(2, "error: missing symbol".into())]);
        let mut display = WatchDisplay::default();
        for _ in 0..2 {
            let page = display.render(&jobs, &failures, true);
            assert!(page.contains("1 passed · 1 failed"));
            assert!(!page.contains("Passed job"));
            assert!(page.contains("Still testing"));
            assert!(page.contains("Compile: failure"));
            assert!(page.contains("error: missing symbol"));
        }
    }

    #[test]
    fn failure_excerpt_falls_back_to_log_tail() {
        let log = "first\nsecond\nlast";
        assert_eq!(failure_excerpt(log), log);
    }

    #[test]
    fn failure_excerpt_preserves_wasm_schema_mismatch() {
        let log = "#63 611.8 error:\n#63 611.8 \n#63 611.8 it looks like the Rust project used a different bindgen format:\n#63 611.8   rust Wasm file schema version: 0.2.128\n#63 611.8      this binary schema version: 0.2.121";
        let excerpt = failure_excerpt(log);
        assert!(excerpt.contains("different bindgen format"));
        assert!(excerpt.contains("schema version: 0.2.128"));
        assert!(excerpt.contains("schema version: 0.2.121"));
        assert!(!excerpt.contains("#63"));
    }

    #[test]
    fn failure_excerpt_reports_dart_formatting_files() {
        let log = "Changed 53 dependencies!\nChanged ../e2e/dart/conformance.dart\nFormatted 30 files (1 changed) in 0.38 seconds.\n##[error]Process completed with exit code 1.";
        let excerpt = failure_excerpt(log);
        assert!(excerpt.contains("Changed ../e2e/dart/conformance.dart"));
        assert!(!excerpt.contains("dependencies"));
    }

    #[test]
    fn failure_excerpt_keeps_diagnostics_without_setup_noise() {
        let log = "2026-09-09T01:00:00.000Z CACHE_ON_FAILURE: false\n\
            dependency-graph-continue-on-failure: true\n\
            test result: ok. 6 passed; 0 failed\n\
            \"test\": \"echo \\\"Error: no test specified\\\" && exit 1\"\n\
            2026-09-09T01:00:01.000Z \x1b[31merror[E0308]\x1b[0m: mismatched types\n\
            2026-09-09T01:00:01.000Z   --> src/main.rs:3:5\n\
            2026-09-09T01:00:01.000Z     expected String, found integer\n\
            2026-09-09T01:00:02.000Z Error:\n\
            2026-09-09T01:00:02.000Z   Vault is unavailable\n\
            2026-09-09T01:00:02.000Z Details:\n\
            2026-09-09T01:00:02.000Z   signing key is unavailable";
        let excerpt = failure_excerpt(log);
        assert!(excerpt.starts_with("error[E0308]: mismatched types"));
        assert!(excerpt.contains("expected String, found integer"));
        assert!(excerpt.contains("signing key is unavailable"));
        assert!(!excerpt.contains("CACHE"));
        assert!(!excerpt.contains("echo"));
        assert!(!excerpt.contains("test result: ok"));
        assert!(!excerpt.contains("2026-09-09"));
    }

    #[test]
    fn running_phase_shows_elapsed_time() {
        let job = json!({"name":"CLI", "status":"in_progress",
            "steps":[{"name":"Tests","status":"in_progress","started_at":"2026-09-09T01:00:00Z"}]});
        assert!(
            job_progress_at(&job, github_seconds("2026-09-09T01:02:03Z"))
                .contains("Tests: running for 2m03s")
        );
    }

    #[test]
    fn promotion_refuses_missing_replaced_or_foreign_artifacts() {
        let c = candidate();
        assert!(validate(&c, &c.repository, 42, &c.source_sha, &c.artifacts).is_ok());
        assert!(validate(&c, "other/repo", 42, &c.source_sha, &c.artifacts).is_err());
        assert!(validate(&c, &c.repository, 43, &c.source_sha, &c.artifacts).is_err());
        assert!(validate(&c, &c.repository, 42, &"b".repeat(40), &c.artifacts).is_err());
        assert!(validate(&c, &c.repository, 42, &c.source_sha, &[]).is_err());
        let mut a = c.artifacts.clone();
        a[0].digest.push('a');
        assert!(validate(&c, &c.repository, 42, &c.source_sha, &a).is_err());
    }
    #[test]
    fn dependency_bumps_preserve_historical_migrations() {
        let mut doc = r#"[dependencies]
current = { package = "api", path = "../api", version = "1.0.0" }
legacy = { package = "api", version = "=0.1.0" }
[target.'cfg(windows)'.dependencies.api]
path = "../api"
version = "1.0.0"
"#
        .parse::<toml_edit::DocumentMut>()
        .unwrap();
        update_dependencies(
            doc.as_table_mut(),
            &BTreeMap::from([("api".into(), "1.0.1".into())]),
        );
        assert_eq!(
            doc["dependencies"]["current"]["version"].as_str(),
            Some("1.0.1")
        );
        assert_eq!(
            doc["dependencies"]["legacy"]["version"].as_str(),
            Some("=0.1.0")
        );
        assert!(doc.to_string().contains("version = \"1.0.1\""));
    }
    #[test]
    fn version_preparation_updates_path_dependencies_and_commits_reviewable_notes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in [
            "rust/revault_cli/src",
            "rust/revault_lockbox_api/src",
            "bindings/rust/src",
            "bindings/e2e/rust/src",
            "bindings/dart",
            "rust/fuzz/src",
        ] {
            fs::create_dir_all(root.join(path)).unwrap();
        }
        fs::write(
            root.join("rust/Cargo.toml"),
            "[workspace]\nmembers = [\"revault_cli\",\"revault_lockbox_api\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(root.join("rust/revault_cli/Cargo.toml"),"[package]\nname = \"revault_cli\"\nversion = \"0.5.0\"\nedition = \"2021\"\n[dependencies]\nrevault_lockbox_api = { path = \"../revault_lockbox_api\", version = \"1.0.0\" }\n").unwrap();
        fs::write(
            root.join("rust/revault_lockbox_api/Cargo.toml"),
            "[package]\nname = \"revault_lockbox_api\"\nversion = \"1.0.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(root.join("bindings/rust/Cargo.toml"),"[package]\nname = \"revault-api\"\nversion = \"1.0.0\"\nedition = \"2021\"\n[dependencies]\nrevault_lockbox_api = { path = \"../../rust/revault_lockbox_api\", version = \"1.0.0\" }\n").unwrap();
        fs::write(root.join("bindings/e2e/rust/Cargo.toml"), "[package]\nname = \"conformance\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[dependencies]\nrevault-api = { path = \"../../rust\" }\n").unwrap();
        for p in [
            "rust/revault_lockbox_api/src/lib.rs",
            "bindings/rust/src/lib.rs",
            "bindings/e2e/rust/src/lib.rs",
        ] {
            fs::write(root.join(p), "").unwrap();
        }
        fs::write(root.join("rust/revault_cli/src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(
            root.join("bindings/dart/pubspec.yaml"),
            "name: revault_api\nversion: 0.5.0\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("release-notes")).unwrap();
        fs::write(
            root.join("release-notes/all-0.8.0.txt"),
            "Reviewed migration instructions\n",
        )
        .unwrap();
        for args in [
            vec!["init"],
            vec!["config", "user.email", "release@example.invalid"],
            vec!["config", "user.name", "Release Test"],
            vec!["add", "."],
            vec!["commit", "-m", "Implement feature"],
            vec!["tag", "revault-api-v0.5.5"],
        ] {
            output(root, "git", &args).unwrap();
        }
        fs::write(root.join("rust/fuzz/Cargo.toml"), "[workspace]\n[package]\nname = \"fuzz-fixture\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[dependencies]\nrevault_lockbox_api = { path = \"../revault_lockbox_api\", version = \"1.0.0\" }\n").unwrap();
        fs::write(root.join("rust/fuzz/src/lib.rs"), "").unwrap();
        output(
            root,
            "cargo",
            &[
                "metadata",
                "--format-version",
                "1",
                "--manifest-path",
                "rust/fuzz/Cargo.toml",
            ],
        )
        .unwrap();
        output(root, "git", &["add", "rust/fuzz"]).unwrap();
        output(
            root,
            "git",
            &["commit", "-m", "Add independent fuzz workspace"],
        )
        .unwrap();
        let (cli, bindings) =
            prepare_versions(root, Scope::All, Some("0.8.0".into()), Some("0.8.0".into())).unwrap();
        let message = output(root, "git", &["log", "-1", "--format=%B"]).unwrap();
        assert!(require_tag_push_enabled(&message).is_ok());
        assert!(message.starts_with("[release candidate] Prepare "));
        let workflow = include_str!("../../../.github/workflows/release-candidate.yml");
        assert!(workflow.contains("workflow_dispatch:"));
        assert!(workflow.contains("needs.source-checks.result == 'success'"));
        assert!(workflow.contains("needs.rust-checks.result == 'success'"));
        output(
            root,
            "cargo",
            &[
                "check",
                "--locked",
                "--offline",
                "--target-dir",
                &tempfile::tempdir().unwrap().path().to_string_lossy(),
                "--manifest-path",
                "rust/fuzz/Cargo.toml",
            ],
        )
        .unwrap();

        assert_eq!((cli.as_str(), bindings.as_str()), ("0.8.0", "0.8.0"));
        assert!(fs::read_to_string(root.join("bindings/dart/CHANGELOG.md"))
            .unwrap()
            .starts_with("## 0.8.0\n"));
        let manifest = fs::read_to_string(root.join("rust/revault_cli/Cargo.toml"))
            .unwrap()
            .parse::<toml_edit::DocumentMut>()
            .unwrap();
        assert_eq!(
            manifest["dependencies"]["revault_lockbox_api"]["version"].as_str(),
            Some("1.0.1")
        );
        assert!(fs::read_to_string(root.join("release-notes/candidate.txt"))
            .unwrap()
            .contains("Reviewed migration instructions"));
        assert!(fs::read_to_string(root.join("bindings/dart/CHANGELOG.md"))
            .unwrap()
            .contains("Reviewed migration instructions"));
        assert!(output(root, "git", &["status", "--porcelain"])
            .unwrap()
            .is_empty());
        assert!(next_version(root, "revault-api-v", "0.5.0", Some("0.5.4".into())).is_err());
        assert_eq!(
            next_version(root, "revault-api-v", "0.5.0", Some("minor".into())).unwrap(),
            "0.6.0"
        );
        assert_eq!(
            next_version(root, "revault-api-v", "0.5.6", Some("patch".into())).unwrap(),
            "0.5.6"
        );
        assert_eq!(
            next_version(root, "revault-api-v", "0.5.0", Some("major".into())).unwrap(),
            "1.0.0"
        );
        assert_eq!(
            next_version(root, "revault-api-v", "0.5.0", Some("4.5.6".into())).unwrap(),
            "4.5.6"
        );
    }
    #[test]
    fn stable_version_validation() {
        assert_eq!(patch("1.2.3").unwrap(), "1.2.4");
        for s in ["1.2", "1.2.3-beta", "1.2.03", "../1.2.3", "1.2.3\n"] {
            assert!(version(s).is_err(), "{s}");
        }
    }

    #[test]
    fn release_versions_keep_manual_variables_current() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("manual/.gitbook/vars.yaml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let before =
            "manual_status: pre-release\ncli_version: 0.4.1-dev.1\nkey_server_version: 0.0.37\n";
        fs::write(&path, before).unwrap();
        update_manual_versions(temp.path(), &BTreeMap::new()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        update_manual_versions(
            temp.path(),
            &BTreeMap::from([
                ("revault_cli".into(), "0.4.1".into()),
                ("revault_key_server".into(), "0.0.38".into()),
            ]),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "manual_status: pre-release\ncli_version: 0.4.1\nkey_server_version: 0.0.38\n"
        );
    }

    #[test]
    fn prerelease_source_can_prepare_next_stable_release() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        run_command(root, "git", &["init"]).unwrap();
        run_command(root, "git", &["config", "user.name", "Release Test"]).unwrap();
        run_command(
            root,
            "git",
            &["config", "user.email", "release@example.invalid"],
        )
        .unwrap();
        run_command(root, "git", &["commit", "--allow-empty", "-m", "Baseline"]).unwrap();
        run_command(root, "git", &["tag", "revault_cli-v0.4.0"]).unwrap();
        assert_eq!(
            next_version(root, "revault_cli-v", "0.4.1-dev.1", Some("0.4.1".into())).unwrap(),
            "0.4.1"
        );
        assert_eq!(
            next_version(root, "revault_cli-v", "0.4.1-dev.1", Some("patch".into())).unwrap(),
            "0.4.1"
        );
        assert!(next_version(root, "revault_cli-v", "0.4.1-dev.1", Some("0.4.0".into())).is_err());
        assert!(next_version(
            root,
            "revault_cli-v",
            "0.4.1-dev.1",
            Some("0.4.1-dev.2".into())
        )
        .is_err());
        assert!(latest_released_version(root, "revault_cli-v", "0.4.1-invalid!").is_err());
    }
}
