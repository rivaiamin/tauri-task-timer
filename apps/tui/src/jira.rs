use anyhow::{bail, Context, Result};
use reqwest::blocking::Client;
use serde::Deserialize;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::db::tasks::Task;

#[derive(Debug)]
struct Credentials {
    email: String,
    token: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Transition {
    pub id: String,
    pub name: String,
    pub to: Option<TransitionTarget>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TransitionTarget {
    #[serde(default)]
    pub id: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TransitionsResponse {
    transitions: Vec<Transition>,
}

fn load_credentials() -> Option<Credentials> {
    let mut email = env::var("JIRA_EMAIL").ok();
    let mut token = env::var("JIRA_TOKEN").ok();

    if email.is_none() || token.is_none() {
        let path = env::var("JIRA_ENV_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(|_| dirs_home().join(".aimsis").join("jira.env"));
        if let Ok(contents) = fs::read_to_string(path) {
            for line in contents.lines() {
                let Some((key, value)) = line
                    .trim()
                    .strip_prefix("export ")
                    .unwrap_or_else(|| line.trim())
                    .split_once('=')
                else {
                    continue;
                };
                let value = value.trim().trim_matches(['"', '\\']);
                match key.trim() {
                    "JIRA_EMAIL" if email.is_none() => email = Some(value.to_string()),
                    "JIRA_TOKEN" if token.is_none() => token = Some(value.to_string()),
                    _ => {}
                }
            }
        }
    }

    match (email, token) {
        (Some(email), Some(token)) if !email.is_empty() && !token.is_empty() => {
            Some(Credentials { email, token })
        }
        _ => None,
    }
}

fn dirs_home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn jira_site() -> String {
    env::var("JIRA_SITE")
        .unwrap_or_else(|_| "https://aimsis.atlassian.net".to_string())
        .trim_end_matches('/')
        .to_string()
}

fn jira_client() -> Result<Client> {
    Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .context("build JIRA client")
}

/// Shared JIRA REST API fetcher. Returns the parsed JSON response.
pub fn jira_fetch(
    path: &str,
    method: &str,
    body: Option<serde_json::Value>,
) -> Result<serde_json::Value> {
    let creds = load_credentials().context("JIRA not configured (set JIRA_EMAIL + JIRA_TOKEN)")?;
    let client = jira_client()?;
    let url = format!("{}/rest/api/3{}", jira_site(), path);
    let mut req = client
        .request(method.parse().unwrap_or(reqwest::Method::GET), &url)
        .basic_auth(&creds.email, Some(&creds.token))
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some(b) = body {
        req = req
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .json(&b);
    }
    let resp = req.send().context("JIRA request failed")?;
    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().unwrap_or_default();
        bail!("JIRA {method} {path} -> {status}: {text}");
    }
    let ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if ct.contains("application/json") {
        resp.json().context("parse JIRA JSON response")
    } else {
        Ok(serde_json::Value::Null)
    }
}

/// Extract a JIRA issue key (e.g. "US-1459") from a task's label or description.
pub fn issue_key_from_task(label: &str, description: &str) -> Option<String> {
    issue_key(label, description)
}

/// The browsable URL for an issue key on the configured site.
///
/// Pure and network-free, so the one place the URL shape is decided can be
/// asserted directly rather than by reading the source that builds it.
pub fn issue_url(key: &str) -> String {
    format!("{}/browse/{}", jira_site(), key)
}

/// Hand a URL to the platform's browser.
///
/// The TUI owns the alternate screen, so the opener is spawned and never waited
/// on: blocking here would freeze the frame until the browser exits. `open` and
/// `start` are the macOS and Windows spellings of the same handoff.
pub fn open_in_browser(url: &str) -> Result<()> {
    let (program, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("open", &[])
    } else if cfg!(target_os = "windows") {
        ("cmd", &["/C", "start", ""])
    } else {
        ("xdg-open", &[])
    };
    Command::new(program)
        .args(args)
        .arg(url)
        .spawn()
        .with_context(|| format!("could not launch the browser ({program})"))?;
    Ok(())
}

fn issue_key(label: &str, description: &str) -> Option<String> {
    label
        .split_whitespace()
        .chain(description.split_whitespace())
        .find_map(|word| {
            let key = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
            let (project, number) = key.split_once('-')?;
            if !project.is_empty()
                && project
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                && !number.is_empty()
                && number.chars().all(|c| c.is_ascii_digit())
            {
                Some(key.to_string())
            } else {
                None
            }
        })
}

fn merge_description(summary: &str, description: &str) -> String {
    if description.trim().is_empty() {
        summary.to_string()
    } else if description.contains(summary) {
        description.to_string()
    } else {
        format!("{summary}\n\n{description}")
    }
}

/// Fetch the JIRA summary for a key in the label/description and merge it into
/// the task description, matching the web task creation behavior.
pub fn description_for_task(label: &str, description: &str) -> Result<Option<String>> {
    let Some(key) = issue_key(label, description) else {
        return Ok(None);
    };
    if load_credentials().is_none() {
        return Ok(None);
    }
    let data = jira_fetch(&format!("/issue/{key}?fields=summary"), "GET", None)?;
    Ok(data
        .get("fields")
        .and_then(|f| f.get("summary"))
        .and_then(|s| s.as_str())
        .map(|summary| merge_description(summary, description)))
}

/// Post a plain-text comment to a JIRA issue.
pub fn post_comment(issue_key: &str, text: &str) -> Result<()> {
    let body = serde_json::json!({
        "body": {
            "type": "doc",
            "version": 1,
            "content": [{
                "type": "paragraph",
                "content": [{
                    "type": "text",
                    "text": text
                }]
            }]
        }
    });
    jira_fetch(&format!("/issue/{issue_key}/comment"), "POST", Some(body))?;
    Ok(())
}

/// Log work on a JIRA issue. `started_ms` is the epoch-millis when the run began;
/// when None, JIRA defaults to "now". Matches the web's logWork behavior.
pub fn log_work(issue_key: &str, seconds: i64, started_ms: Option<i64>) -> Result<()> {
    if seconds <= 0 {
        return Ok(());
    }
    let started = match started_ms {
        Some(ms) => {
            let dt = chrono::DateTime::from_timestamp_millis(ms)
                .context("invalid worklog start timestamp")?;
            dt.format("%Y-%m-%dT%H:%M:%S%.3f+0000").to_string()
        }
        None => {
            let dt = chrono::Utc::now();
            dt.format("%Y-%m-%dT%H:%M:%S%.3f+0000").to_string()
        }
    };
    let body = serde_json::json!({
        "timeSpentSeconds": seconds,
        "started": started,
    });
    jira_fetch(
        &format!("/issue/{issue_key}/worklog"),
        "POST",
        Some(body),
    )?;
    Ok(())
}

/// Get available transitions for a JIRA issue.
pub fn get_transitions(issue_key: &str) -> Result<Vec<Transition>> {
    let data = jira_fetch(&format!("/issue/{issue_key}/transitions"), "GET", None)?;
    let resp: TransitionsResponse =
        serde_json::from_value(data).context("parse transitions response")?;
    Ok(resp.transitions)
}

/// Apply a transition to a JIRA issue by transition ID.
pub fn transition_issue(issue_key: &str, transition_id: &str) -> Result<()> {
    let body = serde_json::json!({
        "transition": { "id": transition_id }
    });
    jira_fetch(
        &format!("/issue/{issue_key}/transitions"),
        "POST",
        Some(body),
    )?;
    Ok(())
}

/// Pick the transition whose target status matches (case-insensitive).
pub fn pick_transition_id(transitions: &[Transition], status_name: &str) -> Option<String> {
    let want = status_name.to_lowercase();
    transitions
        .iter()
        .find(|t| {
            t.to.as_ref()
                .and_then(|to| to.name.as_deref())
                .map(|n| n.to_lowercase() == want)
                .unwrap_or(false)
        })
        .map(|t| t.id.clone())
}

// ---------------------------------------------------------------------------
// Status name readers (match web's JIRA_STATUS_* env vars)
// ---------------------------------------------------------------------------

pub fn status_todo() -> String {
    std::env::var("JIRA_STATUS_TODO").unwrap_or_else(|_| "To Do".into())
}

pub fn status_in_progress() -> String {
    std::env::var("JIRA_STATUS_INPROGRESS").unwrap_or_else(|_| "In Progress".into())
}

pub fn status_done() -> String {
    std::env::var("JIRA_STATUS_DONE").unwrap_or_else(|_| "Cek di Local".into())
}

/// The status a task's issue moves to when its run ends.
///
/// A run ending on an unfinished task returns the issue to To Do; a run ending
/// because the task was checked done goes to the done status. Every stop and
/// done hook resolves its target here, so the choice is one testable decision
/// rather than a status name spelled out at each call site.
pub fn status_when_run_ends(task_is_done: bool) -> String {
    if task_is_done {
        status_done()
    } else {
        status_todo()
    }
}

/// The status a task's own state implies, as a catalog id:
/// running → In Progress, done → Cek di Local (same target as the JIRA done hook),
/// stopped and unfinished → To Do.
///
/// Mirror image of [`status_when_run_ends`], which resolves the JIRA status
/// *name* a run's end should transition an issue to; this one resolves the local
/// catalog id the same run write should store, so the list shows what the timer
/// is doing without the operator editing the row.
///
/// Total on purpose: every combination of the two flags names a status, so a
/// stop cannot leave the row reading `In Progress` with no timer behind it.
pub fn status_for_run_state(is_running: bool, is_done: bool) -> &'static str {
    if is_running {
        "21"
    } else if is_done {
        "51"
    } else {
        "11"
    }
}

/// Workflow statuses that mean the day's work is checked off / waiting on pipeline.
pub fn jira_status_implies_done(jira_status: &str) -> bool {
    let Some(id) = resolve_status_id(jira_status) else {
        return false;
    };
    matches!(id, "31" | "41" | "51" | "61" | "71")
}

/// Overwrite a day row's stored status with the one its own state now implies.
///
/// A layout change — start, stop, done — owns the stored status; leaving it
/// untouched is what made a running task read `To Do` in the list and a stopped
/// one read `In Progress`. The state is read back from the row rather than taken
/// from the caller, so a caller holding a snapshot from before the write cannot
/// apply a stale flag. No-op only when the row is already correct, so every
/// caller can apply it unconditionally after mutating the timer.
///
/// Status is per day, like the timer it describes: `day_id` is a
/// `task_days.id`. The `user_id` check goes through the task so a caller cannot
/// reach another user's day by guessing an id.
pub fn auto_status(conn: &rusqlite::Connection, user_id: &str, day_id: i64) {
    let row: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT td.is_running, td.done, td.status
             FROM task_days td JOIN tasks t ON t.id = td.task_id
             WHERE td.id = ?1 AND t.user_id = ?2",
            rusqlite::params![day_id, user_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let Some((is_running, done, current)) = row else {
        return;
    };
    let status = status_for_run_state(is_running != 0, done != 0);
    if current == status {
        return;
    }
    let _ = conn.execute(
        "UPDATE task_days SET status = ?1 WHERE id = ?2",
        rusqlite::params![status, day_id],
    );
}

#[derive(Debug, Clone, Copy)]
pub struct JiraStatus {
    pub id: &'static str,
    pub label: &'static str,
}

pub const JIRA_STATUSES: &[JiraStatus] = &[
    JiraStatus { id: "11", label: "To Do" },
    JiraStatus { id: "21", label: "In Progress" },
    JiraStatus { id: "31", label: "Done" },
    JiraStatus { id: "41", label: "Local OK" },
    JiraStatus { id: "51", label: "Cek di Local" },
    JiraStatus { id: "61", label: "Cek di Prod" },
    JiraStatus { id: "71", label: "KABARI SEKOLAH" },
    JiraStatus { id: "81", label: "BLOCKED" },
];

/// Label for a stored status id. Unknown / empty → return `id` unchanged (empty stays empty).
pub fn status_label(id: &str) -> &str {
    JIRA_STATUSES
        .iter()
        .find(|s| s.id == id)
        .map(|s| s.label)
        .unwrap_or(id)
}

/// Resolve typed or JIRA name/id to a catalog id.
/// Match id exactly, then label case-insensitive. Unknown → None.
pub fn resolve_status_id(value: &str) -> Option<&'static str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    JIRA_STATUSES
        .iter()
        .find(|s| s.id == trimmed)
        .or_else(|| {
            JIRA_STATUSES
                .iter()
                .find(|s| s.label.eq_ignore_ascii_case(trimmed))
        })
        .map(|s| s.id)
}

/// Transition an issue to `status_name`.
///
/// Errors when the workflow offers no transition into that status: silently
/// doing nothing is indistinguishable from a status that actually moved.
pub fn transition_to(issue_key: &str, status_name: &str) -> Result<()> {
    let transitions = get_transitions(issue_key)?;
    let id = resolve_transition_id(&transitions, status_name)?;
    transition_issue(issue_key, &id)
}

/// The transition id for `status_name`, or an error naming what the workflow
/// does offer — an unmatched status must not read as a successful move.
fn resolve_transition_id(transitions: &[Transition], status_name: &str) -> Result<String> {
    pick_transition_id(transitions, status_name).ok_or_else(|| {
        let available = transitions
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        anyhow::anyhow!("no transition to '{status_name}' (available: {available})")
    })
}

// ---------------------------------------------------------------------------
// Fire-and-forget wrappers — mirror web's run() + onStart/onStop/onSwitchStop/onDone
// ---------------------------------------------------------------------------

/// What to report to JIRA for a task that was running and has just stopped.
///
/// Capture it *before* the timer stops: the live seconds only exist while the
/// task runs, and a stopped task has nothing left to report.
///
/// The label and description are what JIRA needs (the issue key is parsed out of
/// them), so no task or day id is carried: the caller already holds the row it
/// captured from, and uses its `day_id` for the local status write.
#[derive(Debug)]
pub struct Worklog {
    pub label: String,
    pub description: String,
    pub seconds: i64,
    pub started_ms: Option<i64>,
}

impl Worklog {
    /// `None` when the task is not running, so a caller cannot log work or
    /// reopen an issue for a task that has nothing to report.
    pub fn capture(task: &Task, now: i64) -> Option<Self> {
        task.is_running.then(|| Self {
            label: task.label.clone(),
            description: task.description_text().to_string(),
            seconds: task.running_delta(now),
            started_ms: task.start_time,
        })
    }

    /// A run that ended while the task is not done: worklog, then To Do.
    ///
    /// This is the stop oracle. Every stop path routes through it — explicit
    /// stop, hook pause, session end, and focus-switch displacement alike — so
    /// an issue cannot be left in In Progress with no timer running.
    pub fn record_and_reopen(&self) -> Warnings {
        fire_run_end(
            &self.label,
            &self.description,
            self.seconds,
            self.started_ms,
            false,
        )
    }

    /// Worklog only — no Jira workflow transition (timer stopped locally).
    pub fn record_worklog_only(&self) -> Warnings {
        let Some(key) = jira_key(&self.label, &self.description) else {
            return Warnings::new();
        };
        warn(&key, "worklog", log_work(&key, self.seconds, self.started_ms))
            .into_iter()
            .collect()
    }
}

/// Failures from a JIRA side effect, one entry per failed call.
///
/// Empty when there was nothing to do — JIRA not configured, or the task is not
/// a ticket — and empty when every call succeeded. The caller decides where to
/// show it: the CLI on stderr, the TUI in its status line.
pub type Warnings = Vec<String>;

/// The issue key to report for a task, or `None` when JIRA is not configured or
/// the task is not a ticket. Both are legitimate no-ops, not failures.
fn jira_key(label: &str, description: &str) -> Option<String> {
    load_credentials()?;
    issue_key_from_task(label, description)
}

fn warn(key: &str, action: &str, result: Result<()>) -> Option<String> {
    result
        .err()
        .map(|e| format!("{key} {action} failed: {e:#}"))
}

/// Timer started → transition issue to In Progress.
pub fn fire_on_start(label: &str, description: &str) -> Warnings {
    let Some(key) = jira_key(label, description) else {
        return Warnings::new();
    };
    warn(&key, "start", transition_to(&key, &status_in_progress()))
        .into_iter()
        .collect()
}

/// A run ended → log the worklog, then move the issue to the status that run now
/// implies.
///
/// Both calls are attempted even when the worklog fails, so a JIRA hiccup on one
/// cannot strand the issue in In Progress.
pub fn fire_run_end(
    label: &str,
    description: &str,
    seconds: i64,
    started_ms: Option<i64>,
    task_is_done: bool,
) -> Warnings {
    let Some(key) = jira_key(label, description) else {
        return Warnings::new();
    };
    let status = status_when_run_ends(task_is_done);
    let action = if task_is_done { "done" } else { "stop" };
    let mut warnings = Warnings::new();
    warnings.extend(warn(&key, "worklog", log_work(&key, seconds, started_ms)));
    warnings.extend(warn(&key, action, transition_to(&key, &status)));
    warnings
}

/// Mark done → worklog, then to the done status.
pub fn fire_on_done(label: &str, description: &str, seconds: i64, started_ms: Option<i64>) -> Warnings {
    fire_run_end(label, description, seconds, started_ms, true)
}

/// Which unfinished slice of a sprint to pull. Each mode maps to one JQL
/// string; the sprint is the scope, the predicate is the mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SprintQuery {
    Unassigned,
    ReporterUndone,
    AssigneeUndone,
}

/// The JQL for a query mode. A numeric sprint id is interpolated bare; anything
/// else is quoted, because a JQL identifier that is not a number must be.
pub fn jql_for(query: SprintQuery, sprint_id: &str) -> String {
    let sprint = if !sprint_id.is_empty() && sprint_id.chars().all(|c| c.is_ascii_digit()) {
        sprint_id.to_string()
    } else {
        format!("\"{}\"", sprint_id.replace('"', "\\\""))
    };
    let predicate = match query {
        SprintQuery::Unassigned => "assignee is EMPTY AND statusCategory != Done",
        SprintQuery::ReporterUndone => "reporter = currentUser() AND statusCategory != Done",
        SprintQuery::AssigneeUndone => "assignee = currentUser() AND statusCategory != Done",
    };
    format!("sprint = {sprint} AND {predicate}")
}


fn jql_project_in(projects: &[String]) -> String {
    if projects.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = projects
        .iter()
        .map(|p| {
            let p = p.trim();
            if p.chars().all(|c| c.is_ascii_alphanumeric()) {
                p.to_string()
            } else {
                format!("\"{}\"", p.replace('"', "\\\""))
            }
        })
        .collect();
    format!("project in ({})", parts.join(", "))
}

/// Open sprint, current user assignee, not Done — Kanban pull scope.
pub fn jql_open_sprint_assignee_undone(projects: &[String]) -> String {
    let scope = jql_project_in(projects);
    if scope.is_empty() {
        return "sprint in openSprints() AND assignee = currentUser() AND statusCategory != Done".to_string();
    }
    format!(
        "{scope} AND sprint in openSprints() AND assignee = currentUser() AND statusCategory != Done"
    )
}

/// Search issues by JQL. Returns (issue_key, summary, status_name) tuples.
///
/// The v3 search endpoint moved to `/search/jql`; when the old path answers 410
/// (or names the new one), the same body is retried once against it.
pub fn search_issues(jql: &str) -> Result<Vec<(String, String, String)>> {
    let body = serde_json::json!({
        "jql": jql,
        "fields": ["summary", "status"],
        "maxResults": 50,
    });
    let data = match jira_fetch("/search", "POST", Some(body.clone())) {
        Ok(data) => data,
        Err(e) => {
            let msg = format!("{e:#}");
            if msg.contains("410") || msg.contains("/search/jql") {
                jira_fetch("/search/jql", "POST", Some(body))?
            } else {
                return Err(e);
            }
        }
    };
    Ok(parse_issues(&data))
}

/// Fetch one issue by key. The key is validated as a JIRA key before any
/// network call, so a typo cannot become a request.
pub fn fetch_issue(key: &str) -> Result<(String, String, String)> {
    let Some(key) = issue_key(key, "") else {
        bail!("not a JIRA key");
    };
    let data = jira_fetch(&format!("/issue/{key}?fields=summary,status"), "GET", None)?;
    Ok((
        key,
        data.get("fields")
            .and_then(|f| f.get("summary"))
            .and_then(|s| s.as_str())
            .unwrap_or_default()
            .to_string(),
        data.get("fields")
            .and_then(|f| f.get("status"))
            .and_then(|s| s.get("name"))
            .and_then(|s| s.as_str())
            .unwrap_or_default()
            .to_string(),
    ))
}

fn parse_issues(data: &serde_json::Value) -> Vec<(String, String, String)> {
    data.get("issues")
        .and_then(|i| i.as_array())
        .map(|issues| {
            issues
                .iter()
                .filter_map(|i| {
                    let key = i.get("key").and_then(|k| k.as_str())?;
                    let fields = i.get("fields");
                    let summary = fields
                        .and_then(|f| f.get("summary"))
                        .and_then(|s| s.as_str())
                        .unwrap_or_default();
                    let status_name = fields
                        .and_then(|f| f.get("status"))
                        .and_then(|s| s.get("name"))
                        .and_then(|s| s.as_str())
                        .unwrap_or_default();
                    Some((key.to_string(), summary.to_string(), status_name.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_ending_on_an_unfinished_task_returns_the_issue_to_todo() {
        // The decision every stop and done path resolves through.
        let stop_status = status_when_run_ends(false);
        let done_status = status_when_run_ends(true);

        assert_eq!(stop_status, status_todo());
        assert_eq!(done_status, status_done());
        assert_ne!(
            stop_status, done_status,
            "a plain stop must not land on the done status"
        );

        // Resolve both against a workflow where every status is reachable — this
        // is the transition id that actually gets POSTed.
        let workflow = ["To Do", "In Progress", "Cek di Local"]
            .iter()
            .enumerate()
            .map(|(i, name)| Transition {
                id: (i * 10 + 11).to_string(),
                name: (*name).into(),
                to: Some(TransitionTarget {
                    id: Some((i * 10 + 11).to_string()),
                    name: Some((*name).into()),
                }),
            })
            .collect::<Vec<_>>();

        let stop_target = resolve_transition_id(&workflow, &stop_status).unwrap();
        let done_target = resolve_transition_id(&workflow, &done_status).unwrap();
        assert_eq!(
            pick_transition_id(&workflow, &status_todo()).as_deref(),
            Some(stop_target.as_str()),
            "the unfinished path must resolve to the To Do transition"
        );
        assert_ne!(stop_target, done_target, "a stop and a done must POST different transitions");
    }

    #[test]
    fn finds_issue_key_in_label_or_description() {
        assert_eq!(issue_key("US-1459 fix", ""), Some("US-1459".into()));
        assert_eq!(issue_key("fix", "see AIM-22"), Some("AIM-22".into()));
        assert_eq!(issue_key("ordinary task", "no ticket"), None);
    }

    /// The browser handoff is only as good as the URL it builds, and the site
    /// is configurable, so the shape is asserted against a pinned host rather
    /// than whatever the environment happens to hold.
    #[test]
    fn issue_url_points_at_the_browse_path_on_the_configured_site() {
        let previous = env::var("JIRA_SITE").ok();
        env::set_var("JIRA_SITE", "https://example.atlassian.net/");
        assert_eq!(
            issue_url("US-1459"),
            "https://example.atlassian.net/browse/US-1459",
            "a trailing slash on the site must not become a double slash"
        );
        match previous {
            Some(value) => env::set_var("JIRA_SITE", value),
            None => env::remove_var("JIRA_SITE"),
        }
    }

    #[test]
    fn merges_summary_without_duplicating_existing_text() {
        assert_eq!(merge_description("Fix login", ""), "Fix login");
        assert_eq!(
            merge_description("Fix login", "repro steps"),
            "Fix login\n\nrepro steps"
        );
        assert_eq!(
            merge_description("Fix login", "Fix login\n\nrepro steps"),
            "Fix login\n\nrepro steps"
        );
    }

    #[test]
    fn resolve_transition_errors_when_status_unreachable() {
        let transitions = vec![Transition {
            id: "11".into(),
            name: "To Do".into(),
            to: Some(TransitionTarget {
                id: Some("11".into()),
                name: Some("To Do".into()),
            }),
        }];
        // A status the workflow cannot reach must not look like a successful move.
        let err = resolve_transition_id(&transitions, "In Progress").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("In Progress"), "{msg}");
        assert!(msg.contains("To Do"), "{msg}");
        assert_eq!(
            resolve_transition_id(&transitions, "to do").unwrap(),
            "11".to_string()
        );
    }

    #[test]
    fn warn_reports_failures_and_stays_quiet_on_success() {
        assert!(warn("US-1", "start", Ok(())).is_none());
        let msg = warn("US-1", "start", Err(anyhow::anyhow!("connection refused"))).unwrap();
        assert!(msg.contains("US-1"), "{msg}");
        assert!(msg.contains("connection refused"), "{msg}");
    }

    #[test]
    fn pick_transition_matches_case_insensitive() {
        let transitions = vec![
            Transition {
                id: "11".into(),
                name: "To Do".into(),
                to: Some(TransitionTarget {
                    id: Some("11".into()),
                    name: Some("To Do".into()),
                }),
            },
            Transition {
                id: "21".into(),
                name: "Start Progress".into(),
                to: Some(TransitionTarget {
                    id: Some("21".into()),
                    name: Some("In Progress".into()),
                }),
            },
        ];
        assert_eq!(
            pick_transition_id(&transitions, "in progress"),
            Some("21".into())
        );
        assert_eq!(
            pick_transition_id(&transitions, "To Do"),
            Some("11".into())
        );
        assert_eq!(pick_transition_id(&transitions, "Cek lokal"), None);
    }

    #[test]
    fn pick_transition_handles_none_target() {
        let transitions = vec![Transition {
            id: "31".into(),
            name: "Do it".into(),
            to: None,
        }];
        assert_eq!(pick_transition_id(&transitions, "anything"), None);
    }

    #[test]
    fn status_defaults_are_nonempty() {
        // If env vars happen to be set in the test runner, we just assert non-empty.
        assert!(!status_todo().is_empty());
        assert!(!status_in_progress().is_empty());
        assert!(!status_done().is_empty());
    }

    #[test]
    fn status_label_maps_catalog_ids() {
        assert_eq!(status_label("41"), "Local OK");
        assert_eq!(status_label("11"), "To Do");
        assert_eq!(status_label("99"), "99");
        assert_eq!(status_label(""), "");
    }

    #[test]
    fn resolve_status_id_matches_id_then_label() {
        assert_eq!(resolve_status_id("51"), Some("51"));
        assert_eq!(resolve_status_id("cek di local"), Some("51"));
        assert_eq!(resolve_status_id("nope"), None);
    }

    #[test]
    #[test]
    fn open_sprint_assignee_includes_projects() {
        let jql = jql_open_sprint_assignee_undone(&["US".into(), "AIMSIS".into()]);
        assert!(jql.contains("project in (US, AIMSIS)"));
        assert!(jql.contains("openSprints()"));
    }

    fn jql_scopes_the_sprint_and_the_mode_predicate() {
        assert_eq!(
            jql_for(SprintQuery::Unassigned, "123"),
            "sprint = 123 AND assignee is EMPTY AND statusCategory != Done"
        );
        assert_eq!(
            jql_for(SprintQuery::ReporterUndone, "123"),
            "sprint = 123 AND reporter = currentUser() AND statusCategory != Done"
        );
        assert_eq!(
            jql_for(SprintQuery::AssigneeUndone, "123"),
            "sprint = 123 AND assignee = currentUser() AND statusCategory != Done"
        );
    }

    #[test]
    fn jql_quotes_a_non_numeric_sprint_id() {
        assert_eq!(
            jql_for(SprintQuery::Unassigned, "Sprint 42"),
            "sprint = \"Sprint 42\" AND assignee is EMPTY AND statusCategory != Done"
        );
    }

    /// The key is checked before any request, so a typo cannot become one.
    #[test]
    fn fetch_issue_rejects_a_non_key_without_network() {
        let err = fetch_issue("not-a-key").unwrap_err();
        assert!(format!("{err:#}").contains("not a JIRA key"), "{err:#}");
    }

    #[test]
    fn run_state_implies_the_in_progress_done_and_todo_ids() {
        assert_eq!(status_for_run_state(true, false), "21");
        assert_eq!(status_for_run_state(false, true), "51");
        // A stop on an unfinished task reads To Do again, not nothing — the row
        // must not keep claiming In Progress with no timer behind it.
        assert_eq!(status_for_run_state(false, false), "11");
        // The implied ids must resolve through the catalog the picker shows.
        assert_eq!(status_label(status_for_run_state(true, false)), "In Progress");
        assert_eq!(status_label(status_for_run_state(false, true)), "Cek di Local");
        assert_eq!(status_label(status_for_run_state(false, false)), "To Do");
    }

    #[test]
    fn auto_status_follows_the_rows_own_state() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tasks (id INTEGER PRIMARY KEY, user_id TEXT NOT NULL);
             CREATE TABLE task_days (id INTEGER PRIMARY KEY, task_id INTEGER NOT NULL,
                                     status TEXT NOT NULL DEFAULT 'todo',
                                     is_running INTEGER NOT NULL DEFAULT 0,
                                     done INTEGER NOT NULL DEFAULT 0);
             INSERT INTO tasks (id, user_id) VALUES (1, 'u1'), (2, 'u1');
             INSERT INTO task_days (id, task_id, status) VALUES (1, 1, '51'), (2, 2, 'todo');",
        )
        .unwrap();

        // Start: the layout change wins over whatever the row said.
        conn.execute("UPDATE task_days SET is_running = 1 WHERE id = 1", []).unwrap();
        auto_status(&conn, "u1", 1);
        assert_eq!(status_label(&status_of(&conn, 1)), "In Progress");

        // Stop: back to To Do, so a finished run does not leave In Progress behind.
        conn.execute("UPDATE task_days SET is_running = 0 WHERE id = 1", []).unwrap();
        auto_status(&conn, "u1", 1);
        assert_eq!(status_label(&status_of(&conn, 1)), "To Do");

        // Done: Cek di Local, even straight from a legacy value.
        conn.execute("UPDATE task_days SET done = 1 WHERE id = 2", []).unwrap();
        auto_status(&conn, "u1", 2);
        assert_eq!(status_label(&status_of(&conn, 2)), "Cek di Local");

        // Un-done: back to To Do rather than staying on Cek di Local.
        conn.execute("UPDATE task_days SET done = 0 WHERE id = 2", []).unwrap();
        auto_status(&conn, "u1", 2);
        assert_eq!(status_label(&status_of(&conn, 2)), "To Do");

        // Idempotent: a second call leaves the same value.
        auto_status(&conn, "u1", 2);
        assert_eq!(status_label(&status_of(&conn, 2)), "To Do");

        // Another user's day is unreachable by id.
        auto_status(&conn, "u2", 1);
        assert_eq!(status_label(&status_of(&conn, 1)), "To Do");
    }

    fn status_of(conn: &rusqlite::Connection, day_id: i64) -> String {
        conn.query_row("SELECT status FROM task_days WHERE id = ?1", [day_id], |r| r.get(0))
            .unwrap()
    }

    fn task(id: i64, is_running: bool, elapsed_time: i64, start_time: Option<i64>) -> Task {
        Task {
            id,
            day_id: id,
            label: "US-2092".into(),
            description: Some("fix login".into()),
            code: None,
            link: None,
            status: "todo".into(),
            notes: None,
            tags: None,
            elapsed_time,
            total_time: 0,
            position: 0,
            is_running,
            done: false,
            is_completed: false,
            is_cancelled: false,
            is_deleted: false,
            is_archived: false,
            is_pinned: false,
            is_important: false,
            start_time,
            end_time: None,
            work_date: "2026-09-13".into(),
            days: Vec::new(),
        }
    }

    #[test]
    fn worklog_capture_keeps_live_seconds_before_stop() {
        let now = crate::timer::now_ms();
        // 60s committed, started 5s ago: only the live 5s are reportable.
        let running = task(7, true, 60, Some(now - 5_000));
        let worklog = Worklog::capture(&running, now).expect("running task has a worklog");
        assert_eq!(worklog.seconds, 5);
        assert_eq!(worklog.label, "US-2092");
        assert_eq!(worklog.description, "fix login");
        assert_eq!(worklog.started_ms, Some(now - 5_000));

        // A stopped task has nothing to report, so no worklog and no reopen.
        let stopped = task(7, false, 65, None);
        assert!(Worklog::capture(&stopped, now).is_none());
    }
}
