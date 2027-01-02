#![forbid(unsafe_code)]

//! `giw verify OWNER/REPO#N` — verify one open pull request now.
//!
//! The same path a webhook delivery takes, driven by hand: resolve the head
//! commit, submit it, wait, and let the worker report the verdict to GitHub.
//! Useful for pull requests that were opened before the webhook existed.

use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::error::CliError;
use crate::{http_client, proc, runtime, worker_env};

const POLL_INTERVAL: Duration = Duration::from_secs(5);
const MAX_WAIT: Duration = Duration::from_secs(45 * 60);

fn terminal(status: &str) -> bool {
    matches!(
        status,
        "succeeded" | "failed" | "error" | "cancelled" | "timeout"
    )
}

pub fn run(config: &Config) -> Result<(), CliError> {
    let json = config.json;
    let repo = config.require_repo()?;
    let pull_request = config.require_pull_request()?;
    let profile = config.profile.as_str();
    if !proc::available("gh") {
        return Err(CliError::Config(
            "gh is not installed. Install it with: brew install gh".into(),
        ));
    }
    let env = worker_env::load(&worker_env::default_path())?;
    let base = config.resolve_api_base(&env.api_base());
    let auth = env.require("BUILD_SERVER_AUTH_SECRET")?;

    let details = pull_request_details(repo, pull_request)?;
    let (head_sha, draft) = checked_head(repo, pull_request, &details)?;
    if draft {
        runtime::emit_note(&format!(
            "note: {repo}#{pull_request} is a draft; verifying it anyway"
        ));
    }
    let job_id = submit_build(&base, auth, repo, head_sha, profile)?;
    if !json {
        runtime::emit_human(&format!(
            "submitted {job_id} for {repo}#{pull_request} at {head_sha}"
        ))?;
    }
    let status = wait_for_build(&base, auth, &job_id, json)?;
    let succeeded = status == "succeeded";
    if json {
        let machine = serde_json::json!({
            "repo": repo,
            "pullRequest": pull_request,
            "headSha": head_sha,
            "jobId": job_id,
            "status": status,
            "succeeded": succeeded,
        })
        .to_string();
        runtime::emit_machine(&machine)?;
    } else {
        let summary = if succeeded {
            format!("{repo}#{pull_request} verified; the commit status is reported on GitHub")
        } else {
            format!("{repo}#{pull_request} did not pass ({status})\n  logs: giw status, or {base}/builds/{job_id}/logs")
        };
        runtime::emit_human(&summary)?;
    }
    if succeeded {
        Ok(())
    } else {
        Err(CliError::Command(format!("verification {status}")))
    }
}

fn pull_request_details(repo: &str, pull_request: u64) -> Result<String, CliError> {
    // One call for everything the decision needs, so the head SHA and the fork
    // check describe the same state of the pull request.
    proc::capture(
        "gh",
        &[
            "api",
            &format!("repos/{repo}/pulls/{pull_request}"),
            "--jq",
            "[.head.sha, (.head.repo.full_name // \"\"), .state, (.draft|tostring)] | @tsv",
        ],
    )
}

fn checked_head<'a>(
    repo: &str,
    pull_request: u64,
    details: &'a str,
) -> Result<(&'a str, bool), CliError> {
    let fields: Vec<&str> = details.split('\t').collect();
    let [head_sha, head_repo, state, draft] = fields.as_slice() else {
        return Err(CliError::Command(format!(
            "unexpected pull request response: {details}"
        )));
    };
    if *state != "open" {
        return Err(CliError::Usage(format!(
            "{repo}#{pull_request} is {state}, not open"
        )));
    }
    if !head_repo.eq_ignore_ascii_case(repo) {
        // Same rule the webhook path enforces: a fork's head is
        // attacker-controlled code and does not run on this machine.
        return Err(CliError::Usage(format!(
            "{repo}#{pull_request} comes from the fork {head_repo}, which this worker will not build"
        )));
    }
    Ok((head_sha, *draft == "true"))
}

fn submit_build(
    base: &str,
    auth: &str,
    repo: &str,
    head_sha: &str,
    profile: &str,
) -> Result<String, CliError> {
    let request = serde_json::json!({
        "jobKind": "run-profile",
        "repoUrl": format!("https://github.com/{repo}"),
        // The pin travels in its own field. A branch name would be re-resolved
        // when the job runs, so the pull request could be verified at a commit
        // other than the one inspected above.
        "commitSha": head_sha,
        "profile": profile,
    })
    .to_string();
    let submitted = http_client::request(
        base,
        "POST",
        "/builds",
        &[("x-server-auth", auth)],
        Some(&request),
    )?;
    if !submitted.is_success() {
        return Err(CliError::Command(format!(
            "worker refused the build ({}): {}",
            submitted.status, submitted.body
        )));
    }
    http_client::json_field(&submitted.body, "id")
        .ok_or_else(|| CliError::Command(format!("no job id in response: {}", submitted.body)))
}

fn wait_for_build(base: &str, auth: &str, job_id: &str, json: bool) -> Result<String, CliError> {
    let started = Instant::now();
    let mut status = "queued".to_string();
    while started.elapsed() < MAX_WAIT {
        sleep(POLL_INTERVAL);
        let response = http_client::request(
            base,
            "GET",
            &format!("/builds/{job_id}"),
            &[("x-server-auth", auth)],
            None,
        )?;
        if let Some(current) = http_client::json_field(&response.body, "status") {
            if current != status && !json {
                runtime::emit_human(&format!("  {current}"))?;
            }
            status = current;
            if terminal(&status) {
                break;
            }
        }
    }

    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_finished_states_stop_the_poll_loop() {
        for done in ["succeeded", "failed", "error", "cancelled", "timeout"] {
            assert!(terminal(done), "{done} should end the wait");
        }
        for busy in ["queued", "running", "starting"] {
            assert!(!terminal(busy), "{busy} should keep waiting");
        }
    }

    #[test]
    fn accepts_only_open_heads_from_the_same_repository() -> Result<(), CliError> {
        assert_eq!(
            checked_head("example/project", 2, "abcd\tEXAMPLE/project\topen\ttrue")?,
            ("abcd", true)
        );
        assert_eq!(
            checked_head("example/project", 2, "abcd\texample/project\topen\tfalse")?,
            ("abcd", false)
        );
        for record in [
            "abcd\texample/project\tclosed\tfalse",
            "abcd\tother/project\topen\tfalse",
            "abcd\texample/project\topen",
        ] {
            assert!(checked_head("example/project", 2, record).is_err());
        }
        Ok(())
    }
}
