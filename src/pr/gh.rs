//! Pull requests through the person's own `gh`: what GitHub says about
//! one as plain structs, and the few calls that change something there.

use serde::Serialize;
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use crate::chat::s;
use crate::usage::rfc3339_secs;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Open,
    Draft,
    Merged,
    Closed,
}

impl State {
    pub fn is_open(self) -> bool {
        matches!(self, State::Open | State::Draft)
    }

    pub fn label(self) -> &'static str {
        match self {
            State::Open => "Open",
            State::Draft => "Draft",
            State::Merged => "Merged",
            State::Closed => "Closed",
        }
    }
}

/// What the reviewers decided.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    /// Nobody has to approve it.
    #[default]
    None,
    Required,
    Approved,
    Changes,
}

/// Whether it can be merged now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Merge {
    /// GitHub hasn't worked it out yet.
    #[default]
    Unknown,
    Clean,
    Conflicts,
    /// The base branch has newer commits that must come in first.
    Behind,
    /// A rule of the repository isn't met: approvals, required checks.
    Blocked,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Run {
    Failed,
    #[default]
    Pending,
    Passed,
    Skipped,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Check {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub workflow: String,
    pub run: Run,
    pub url: String,
    /// Unix seconds; 0 = not yet.
    pub started: i64,
    pub ended: i64,
}

impl Check {
    /// The number after `/<part>/` in its page's address.
    fn id(&self, part: &str) -> Option<&str> {
        let (_, rest) = self.url.split_once(&format!("/{part}/"))?;
        let id = rest.split(['/', '?', '#']).next()?;
        (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
    }

    /// The GitHub Actions run it is part of.
    pub fn run_id(&self) -> Option<&str> {
        self.id("actions/runs")
    }

    fn job_id(&self) -> Option<&str> {
        self.run_id()?;
        self.id("job")
    }

    /// Tells it from the others through a reload.
    pub fn key(&self) -> String {
        format!("{}/{}/{}", self.workflow, self.name, self.url)
    }
}

/// Words of a person or a bot.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Said {
    pub author: String,
    pub text: String,
    pub at: i64,
    pub url: String,
    /// "approved", "requested changes": a review's verdict.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub verdict: String,
}

impl Said {
    /// Tells it from the others through a reload.
    pub fn id(&self) -> String {
        match self.url.is_empty() {
            true => format!("{}/{}", self.author, self.at),
            false => self.url.clone(),
        }
    }
}

/// A conversation about lines of the diff.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Thread {
    pub id: String,
    pub path: String,
    /// In the version of now; 0 = the line is gone.
    pub line: u32,
    pub start: u32,
    /// About a removed line: numbers count the base version.
    pub old: bool,
    pub outdated: bool,
    pub resolved: bool,
    pub comments: Vec<Said>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Pr {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: State,
    pub base: String,
    pub head: String,
    /// OWNER/REPO the branch is in: a fork's for an outsider's work.
    pub from: String,
    /// The commit the checks ran on.
    pub commit: String,
    pub author: String,
    pub body: String,
    pub added: u64,
    pub removed: u64,
    pub files: u64,
    pub updated: i64,
    pub decision: Decision,
    pub merge: Merge,
    /// It merges by itself when everything is green.
    pub auto_merge: bool,
    pub checks: Vec<Check>,
    pub said: Vec<Said>,
    pub threads: Vec<Thread>,
}

impl Pr {
    pub fn count(&self, run: Run) -> usize {
        self.checks.iter().filter(|c| c.run == run).count()
    }

    pub fn open_threads(&self) -> usize {
        self.threads.iter().filter(|t| !t.resolved).count()
    }

    /// The checks in a few words: "2 failed, 1 running, 5 passed".
    pub fn checks_line(&self) -> String {
        let words = [
            (Run::Failed, "failed"),
            (Run::Pending, "running"),
            (Run::Passed, "passed"),
        ];
        let parts: Vec<String> = words
            .iter()
            .map(|(r, w)| (self.count(*r), w))
            .filter(|(n, _)| *n > 0)
            .map(|(n, w)| format!("{n} {w}"))
            .collect();
        match parts.is_empty() {
            true => "no checks".into(),
            false => parts.join(", "),
        }
    }

    /// `[HOST/]OWNER/REPO`, from its address.
    fn repo(&self) -> Option<String> {
        let rest = self.url.strip_prefix("https://")?;
        let (repo, _) = rest.split_once("/pull/")?;
        Some(repo.to_string())
    }
}

/// What the repository allows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rules {
    /// OWNER/REPO.
    pub name: String,
    pub default_branch: String,
    /// "squash", "merge", "rebase": the usual one first.
    pub methods: Vec<String>,
}

/// What is needed to open a pull request.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct New {
    pub title: String,
    pub body: String,
    pub base: String,
    pub head: String,
    pub draft: bool,
}

const FIELDS: &str = "number,title,url,state,isDraft,baseRefName,headRefName,headRefOid,\
    headRepository,headRepositoryOwner,author,body,additions,deletions,changedFiles,updatedAt,mergeable,mergeStateStatus,reviewDecision,\
    autoMergeRequest,statusCheckRollup,comments,latestReviews";

/// What `gh pr view` says when a branch has none.
pub const NONE: &str = "no pull requests found";

/// Enough for a few words about it.
const BRIEF: &str = "number,title,url,state,isDraft,additions,deletions,mergeable,\
    mergeStateStatus,reviewDecision,statusCheckRollup";

const THREADS: &str = "query($owner:String!,$repo:String!,$n:Int!){\
    repository(owner:$owner,name:$repo){pullRequest(number:$n){reviewThreads(first:100){nodes{\
    id isResolved isOutdated path line startLine originalLine diffSide \
    comments(first:50){nodes{author{login} body createdAt url}}}}}}}";

/// A pull request or an issue in a list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listed {
    pub number: u64,
    pub title: String,
    pub author: String,
    /// A pull request's branch; an issue has none.
    pub head: String,
    /// The branch is in a fork.
    pub fork: bool,
    pub updated: i64,
}

/// What became of a branch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Past {
    pub number: u64,
    pub state: State,
    pub head: String,
    /// Its last commit there.
    pub commit: String,
    pub fork: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub body: String,
    pub comments: usize,
}

const PULL: &str = "number,title,author,updatedAt,headRefName,isCrossRepository";
const ISSUE: &str = "number,title,author,updatedAt";

/// Runs `gh` in a checkout.
#[derive(Clone)]
pub struct Gh {
    program: PathBuf,
    root: PathBuf,
}

/// PATH of the person's shell: an app started from the Dock has a short
/// one without `gh`.
fn login_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
        crate::agenttask::login_path(Path::new(&shell))
    })
    .as_deref()
}

impl Gh {
    pub fn new(root: &Path) -> Gh {
        Gh {
            program: "gh".into(),
            root: root.into(),
        }
    }

    fn start(&self, args: &[&str], path: Option<&str>) -> std::io::Result<std::process::Child> {
        let mut c = Command::new(&self.program);
        c.args(args)
            .current_dir(&self.root)
            // No questions, no colors, no advice about updates.
            .env("GH_PROMPT_DISABLED", "1")
            .env("NO_COLOR", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_SPINNER_DISABLED", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(p) = path {
            c.env("PATH", p);
        }
        c.spawn()
    }

    /// What it printed; Err = its complaint in a line.
    fn run(&self, args: &[&str], input: &str) -> Result<String, String> {
        let mut child = match self.start(args, None) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.start(args, login_path()),
            r => r,
        }
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                "gh, GitHub's command line tool, isn't installed: https://cli.github.com".into()
            }
            _ => format!("gh: {e}"),
        })?;
        if let Some(mut pipe) = child.stdin.take() {
            let _ = pipe.write_all(input.as_bytes());
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        Err(complaint(&String::from_utf8_lossy(&out.stderr)))
    }

    fn json(&self, args: &[&str]) -> Result<Value, String> {
        let text = self.run(args, "")?;
        serde_json::from_str(&text).map_err(|e| format!("gh: {e}"))
    }

    /// The same in another checkout.
    pub fn within(&self, root: &Path) -> Gh {
        Gh {
            root: root.into(),
            ..self.clone()
        }
    }

    /// Open ones.
    fn listed(&self, kind: &str, fields: &str) -> Result<Vec<Listed>, String> {
        let v = self.json(&[kind, "list", "--limit", "100", "--json", fields])?;
        Ok(list(&v).iter().map(listed).collect())
    }

    pub fn pulls(&self) -> Result<Vec<Listed>, String> {
        self.listed("pr", PULL)
    }

    pub fn issues(&self) -> Result<Vec<Listed>, String> {
        self.listed("issue", ISSUE)
    }

    /// The last pull requests, the finished ones too: what became of a
    /// branch.
    pub fn past(&self) -> Result<Vec<Past>, String> {
        const FIELDS: &str = "number,state,isDraft,headRefName,headRefOid,isCrossRepository";
        let args = [
            "pr", "list", "--state", "all", "--limit", "200", "--json", FIELDS,
        ];
        let v = self.json(&args)?;
        Ok(list(&v)
            .iter()
            .map(|v| Past {
                number: v["number"].as_u64().unwrap_or(0),
                state: state(v),
                head: s(v, "headRefName").into(),
                commit: s(v, "headRefOid").into(),
                fork: v["isCrossRepository"] == true,
            })
            .collect())
    }

    /// The issue or the pull request with this number.
    pub fn numbered(&self, n: u64) -> Result<Listed, String> {
        let n = n.to_string();
        // It answers about pull requests too, but not about their branches.
        let v = self.json(&["issue", "view", &n, "--json", &format!("{ISSUE},url")])?;
        if !s(&v, "url").contains("/pull/") {
            return Ok(listed(&v));
        }
        self.json(&["pr", "view", &n, "--json", PULL])
            .map(|v| listed(&v))
    }

    pub fn issue(&self, n: u64) -> Result<Issue, String> {
        let fields = "number,title,url,body,comments";
        let v = self.json(&["issue", "view", &n.to_string(), "--json", fields])?;
        Ok(Issue {
            number: n,
            title: s(&v, "title").into(),
            url: s(&v, "url").into(),
            body: s(&v, "body").into(),
            comments: list(&v["comments"]).len(),
        })
    }

    /// Checks a pull request out as `branch`: pulling and pushing go to
    /// where it came from.
    pub fn checkout(&self, n: u64, branch: &str) -> Result<(), String> {
        self.run(&["pr", "checkout", &n.to_string(), "--branch", branch], "")
            .map(|_| ())
    }

    /// The pull request `which` (a number, its address, a branch), or the
    /// one of the branch that is checked out. None: there is none.
    pub fn view(&self, which: Option<&str>) -> Result<Option<Pr>, String> {
        let Some(mut pr) = self.fields(which, FIELDS)? else {
            return Ok(None);
        };
        // Everything else is worth showing without them.
        pr.threads = self.threads(&pr).unwrap_or_default();
        Ok(Some(pr))
    }

    /// The same without its texts: how it stands.
    pub fn brief(&self, which: Option<&str>) -> Result<Option<Pr>, String> {
        self.fields(which, BRIEF)
    }

    fn fields(&self, which: Option<&str>, fields: &str) -> Result<Option<Pr>, String> {
        let mut args = vec!["pr", "view"];
        args.extend(which);
        args.extend(["--json", fields]);
        match self.json(&args) {
            Ok(v) => Ok(Some(parse(&v))),
            Err(e) if which.is_none() && e.starts_with(NONE) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn threads(&self, pr: &Pr) -> Result<Vec<Thread>, String> {
        let repo = pr.repo().ok_or("no address")?;
        let mut parts = repo.split('/');
        let (Some(host), Some(owner), Some(name)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err("no address".into());
        };
        let v = self.json(&[
            "api",
            "graphql",
            "--hostname",
            host,
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("repo={name}"),
            "-F",
            &format!("n={}", pr.number),
            "-f",
            &format!("query={THREADS}"),
        ])?;
        Ok(parse_threads(&v))
    }

    /// The end of a failed check's log, without the marks GitHub puts in
    /// front of every line.
    pub fn log(&self, pr: &Pr, c: &Check) -> Result<String, String> {
        let job = c
            .job_id()
            .ok_or("Its log isn't on GitHub Actions: o opens its page")?;
        let repo = pr.repo().ok_or("no address")?;
        let args = |log| ["run", "view", "--job", job, "-R", &repo, log];
        let text = self.run(&args("--log-failed"), "")?;
        let text = match text.trim().is_empty() {
            // Cancelled or timed out: no step failed.
            true => self.run(&args("--log"), "")?,
            false => text,
        };
        Ok(clean_log(&text))
    }

    pub fn rules(&self) -> Result<Rules, String> {
        let v = self.json(&[
            "repo",
            "view",
            "--json",
            "nameWithOwner,defaultBranchRef,squashMergeAllowed,mergeCommitAllowed,\
             rebaseMergeAllowed,viewerDefaultMergeMethod",
        ])?;
        Ok(rules(&v))
    }

    // ── What changes something on GitHub ────────────────────────────────

    /// Runs the failed checks again.
    pub fn rerun(&self, pr: &Pr) -> Result<(), String> {
        let repo = pr.repo().ok_or("no address")?;
        let mut runs: Vec<&str> = Vec::new();
        for c in pr.checks.iter().filter(|c| c.run == Run::Failed) {
            if let Some(r) = c.run_id().filter(|r| !runs.contains(r)) {
                runs.push(r);
            }
        }
        if runs.is_empty() {
            return Err("None of them runs on GitHub Actions".into());
        }
        for r in runs {
            self.run(&["run", "rerun", r, "--failed", "-R", &repo], "")?;
        }
        Ok(())
    }

    /// Out of the draft state, or back into it.
    pub fn ready(&self, pr: &Pr, ready: bool) -> Result<(), String> {
        let mut args = vec!["pr", "ready", &pr.url];
        if !ready {
            args.push("--undo");
        }
        self.run(&args, "").map(drop)
    }

    /// Brings the base branch into the pull request's.
    pub fn update(&self, pr: &Pr) -> Result<(), String> {
        self.run(&["pr", "update-branch", &pr.url], "").map(drop)
    }

    /// Merges the commit that was looked at, not a newer one.
    pub fn merge(&self, pr: &Pr, method: &str, when_green: bool) -> Result<(), String> {
        let method = format!("--{method}");
        let mut args = vec![
            "pr",
            "merge",
            &pr.url,
            &method,
            "--match-head-commit",
            &pr.commit,
        ];
        if when_green {
            args.push("--auto");
        }
        self.run(&args, "").map(drop)
    }

    pub fn resolve(&self, pr: &Pr, thread: &str, done: bool) -> Result<(), String> {
        let repo = pr.repo().ok_or("no address")?;
        let host = repo.split('/').next().unwrap_or("github.com");
        let what = if done {
            "resolveReviewThread"
        } else {
            "unresolveReviewThread"
        };
        let query =
            format!("query=mutation($id:ID!){{{what}(input:{{threadId:$id}}){{thread{{id}}}}}}");
        self.run(
            &[
                "api",
                "graphql",
                "--hostname",
                host,
                "-f",
                &format!("id={thread}"),
                "-f",
                &query,
            ],
            "",
        )
        .map(drop)
    }

    /// Opens a pull request for a branch that is on GitHub already; its
    /// address.
    pub fn create(&self, n: &New) -> Result<String, String> {
        let mut args = vec![
            "pr",
            "create",
            "--title",
            &n.title,
            "--base",
            &n.base,
            "--head",
            &n.head,
            "--body-file",
            "-",
        ];
        if n.draft {
            args.push("--draft");
        }
        let out = self.run(&args, &n.body)?;
        let url = out.lines().rev().find(|l| l.starts_with("https://"));
        Ok(url.unwrap_or_default().to_string())
    }
}

/// Part of the complaint about a repository that is somewhere else.
pub const ELSEWHERE: &str = "isn't on GitHub";

/// `gh`'s complaint as one line, with what to do where that is known.
fn complaint(err: &str) -> String {
    let lines: Vec<&str> = err.lines().map(str::trim).collect();
    if err.contains("gh auth login") {
        return "Sign in to GitHub first: run gh auth login in a terminal".into();
    }
    if err.contains("none of the git remotes") || err.contains("no git remotes found") {
        return format!("This repository {ELSEWHERE} (it has no GitHub remote)");
    }
    lines
        .iter()
        .find(|l| !l.is_empty() && !l.starts_with("Usage"))
        .map_or("gh failed".into(), |l| l.to_string())
}

fn listed(v: &Value) -> Listed {
    Listed {
        number: v["number"].as_u64().unwrap_or(0),
        title: s(v, "title").into(),
        author: s(&v["author"], "login").trim_start_matches("app/").into(),
        head: s(v, "headRefName").into(),
        fork: v["isCrossRepository"] == true,
        updated: time(v, "updatedAt"),
    }
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn time(v: &Value, key: &str) -> i64 {
    // "0001-01-01T00:00:00Z" = not yet.
    rfc3339_secs(s(v, key)).unwrap_or(0).max(0)
}

fn state(v: &Value) -> State {
    match (s(v, "state"), v["isDraft"] == true) {
        ("MERGED", _) => State::Merged,
        ("CLOSED", _) => State::Closed,
        (_, true) => State::Draft,
        _ => State::Open,
    }
}

pub fn parse(v: &Value) -> Pr {
    let state = state(v);
    let mut said: Vec<Said> = list(&v["comments"])
        .iter()
        .map(|c| Said {
            author: s(&c["author"], "login").into(),
            text: s(c, "body").into(),
            at: time(c, "createdAt"),
            url: s(c, "url").into(),
            verdict: String::new(),
        })
        .chain(list(&v["latestReviews"]).iter().map(|r| Said {
            author: s(&r["author"], "login").into(),
            text: s(r, "body").into(),
            at: time(r, "submittedAt"),
            url: String::new(),
            verdict: match s(r, "state") {
                "APPROVED" => "approved".into(),
                "CHANGES_REQUESTED" => "requested changes".into(),
                "DISMISSED" => "review dismissed".into(),
                _ => String::new(),
            },
        }))
        // A review that only has comments on lines says nothing itself.
        .filter(|s| !s.text.trim().is_empty() || !s.verdict.is_empty())
        .collect();
    said.sort_by_key(|s| s.at);
    Pr {
        number: v["number"].as_u64().unwrap_or(0),
        title: s(v, "title").into(),
        url: s(v, "url").into(),
        state,
        base: s(v, "baseRefName").into(),
        head: s(v, "headRefName").into(),
        from: match (
            s(&v["headRepositoryOwner"], "login"),
            s(&v["headRepository"], "name"),
        ) {
            // The fork is gone.
            ("", _) | (_, "") => String::new(),
            (owner, name) => format!("{owner}/{name}"),
        },
        commit: s(v, "headRefOid").into(),
        author: s(&v["author"], "login").into(),
        body: s(v, "body").into(),
        added: v["additions"].as_u64().unwrap_or(0),
        removed: v["deletions"].as_u64().unwrap_or(0),
        files: v["changedFiles"].as_u64().unwrap_or(0),
        updated: time(v, "updatedAt"),
        decision: match s(v, "reviewDecision") {
            "REVIEW_REQUIRED" => Decision::Required,
            "APPROVED" => Decision::Approved,
            "CHANGES_REQUESTED" => Decision::Changes,
            _ => Decision::None,
        },
        merge: match (s(v, "mergeable"), s(v, "mergeStateStatus")) {
            ("CONFLICTING", _) | (_, "DIRTY") => Merge::Conflicts,
            (_, "BEHIND") => Merge::Behind,
            (_, "BLOCKED") => Merge::Blocked,
            // UNSTABLE: a check that isn't required failed.
            (_, "CLEAN" | "HAS_HOOKS" | "UNSTABLE") => Merge::Clean,
            _ => Merge::Unknown,
        },
        auto_merge: v["autoMergeRequest"].is_object(),
        checks: checks(&v["statusCheckRollup"]),
        said,
        threads: Vec::new(),
    }
}

fn checks(v: &Value) -> Vec<Check> {
    let mut out: Vec<Check> = Vec::new();
    for c in list(v) {
        // A commit status of an older service, or a check run.
        let status = s(c, "__typename") == "StatusContext";
        let run = match (status, s(c, "state"), s(c, "status"), s(c, "conclusion")) {
            (true, "SUCCESS", ..) => Run::Passed,
            (true, "FAILURE" | "ERROR", ..) => Run::Failed,
            (true, ..) => Run::Pending,
            (_, _, "COMPLETED", "SUCCESS") => Run::Passed,
            (_, _, "COMPLETED", "NEUTRAL" | "SKIPPED") => Run::Skipped,
            // Stale, cancelled, timed out, waiting for a person...
            (_, _, "COMPLETED", _) => Run::Failed,
            _ => Run::Pending,
        };
        let new = Check {
            name: s(c, if status { "context" } else { "name" }).into(),
            workflow: s(c, "workflowName").into(),
            run,
            url: s(c, if status { "targetUrl" } else { "detailsUrl" }).into(),
            started: time(c, "startedAt"),
            ended: time(c, "completedAt"),
        };
        // An earlier try of the same job in the same run doesn't count.
        let twin = out.iter_mut().find(|o| {
            o.name == new.name && o.workflow == new.workflow && o.run_id() == new.run_id()
        });
        match twin {
            Some(o) if new.run_id().is_some() || status => {
                if new.started >= o.started {
                    *o = new;
                }
            }
            _ => out.push(new),
        }
    }
    out.sort_by(|a, b| (a.run, &a.workflow, &a.name).cmp(&(b.run, &b.workflow, &b.name)));
    out
}

pub fn parse_threads(v: &Value) -> Vec<Thread> {
    let at = &v["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"];
    list(at).iter().map(thread).collect()
}

fn thread(t: &Value) -> Thread {
    let n = |key: &str| t[key].as_u64().unwrap_or(0) as u32;
    let line = n("line");
    Thread {
        id: s(t, "id").into(),
        path: s(t, "path").into(),
        line: if line > 0 { line } else { n("originalLine") },
        start: n("startLine"),
        old: s(t, "diffSide") == "LEFT",
        outdated: t["isOutdated"] == true,
        resolved: t["isResolved"] == true,
        comments: list(&t["comments"]["nodes"])
            .iter()
            .map(|c| Said {
                author: s(&c["author"], "login").into(),
                text: s(c, "body").into(),
                at: time(c, "createdAt"),
                url: s(c, "url").into(),
                verdict: String::new(),
            })
            .collect(),
    }
}

fn rules(v: &Value) -> Rules {
    let usual = s(v, "viewerDefaultMergeMethod").to_lowercase();
    let mut methods: Vec<String> = [
        ("squash", "squashMergeAllowed"),
        ("merge", "mergeCommitAllowed"),
        ("rebase", "rebaseMergeAllowed"),
    ]
    .iter()
    .filter(|(_, key)| v[*key] == true)
    .map(|(m, _)| m.to_string())
    .collect();
    methods.sort_by_key(|m| *m != usual);
    Rules {
        name: s(v, "nameWithOwner").into(),
        default_branch: s(&v["defaultBranchRef"], "name").into(),
        methods,
    }
}

/// `job <tab> step <tab> time text` → text, without colors; steps are
/// named where they begin. It ends with the last error: the clean-up of
/// the machine after it tells nothing.
pub fn clean_log(text: &str) -> String {
    let mut out = String::new();
    let mut step = "";
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (at, body) = match (parts.next(), parts.next(), parts.next()) {
            (Some(_), Some(at), Some(body)) => (at, body),
            _ => ("", line),
        };
        if at != step && !at.is_empty() && at != "UNKNOWN STEP" {
            out.push_str(&format!("== {at}\n"));
            step = at;
        }
        let body = body.trim_start_matches('\u{feff}');
        // 2026-12-21T04:21:42.9778688Z
        let body = match body.split_once(' ') {
            Some((t, rest)) if t.ends_with('Z') && rfc3339_secs(t).is_some() => rest,
            _ if body.ends_with('Z') && rfc3339_secs(body).is_some() => "",
            _ => body,
        };
        let body = without_colors(body);
        // Marks for GitHub's own page.
        if ["##[endgroup]", "##[start-action", "##[end-action"]
            .iter()
            .any(|m| body.starts_with(m))
        {
            continue;
        }
        out.push_str(body.trim_end());
        out.push('\n');
    }
    let error = out.rmatch_indices("##[error]").map(|(i, _)| i);
    if let Some(i) = error
        .into_iter()
        .find(|i| *i == 0 || out.as_bytes()[i - 1] == b'\n')
    {
        let end = out[i..].find('\n').map_or(out.len(), |e| i + e + 1);
        out.truncate(end);
    }
    out
}

fn without_colors(s: &str) -> String {
    // gh writes the escape character as two others.
    let s = s.replace("^[[", "\x1b[");
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x1b' if it.peek() == Some(&'[') => {
                it.next();
                for c in it.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            c if c.is_control() && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// GitHub Markdown without HTML: no comments, no tags, none of the
/// pictures bots decorate with. Code stays as it is.
pub fn plain(text: &str) -> String {
    const ENTITIES: [(&str, &str); 6] = [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ];
    let text = text.replace('\r', "");
    let mut out = String::new();
    let mut rest = &text[..];
    while let Some(i) = rest.find(['<', '`', '&']) {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with('`') {
            let n = rest.bytes().take_while(|b| *b == b'`').count();
            // Code in a line ends in its paragraph.
            let end = rest[n..]
                .find(&rest[..n])
                .filter(|e| n > 2 || !rest[n..n + e].contains("\n\n"))
                .map_or(n, |e| n + e + n);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        if rest.starts_with('&') {
            let (from, to) = ENTITIES
                .iter()
                .find(|(from, _)| rest.starts_with(from))
                .unwrap_or(&("&", "&"));
            out.push_str(to);
            rest = &rest[from.len()..];
            continue;
        }
        let end = if rest.starts_with("<!--") {
            rest.find("-->").map(|e| e + 3)
        } else if rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/') {
            rest.find('>').map(|e| e + 1)
        } else {
            None
        };
        match end {
            Some(e) => {
                // A block's end is a line's end.
                if ["</p>", "</summary>", "<br", "</li>", "</div>", "</tr>"]
                    .iter()
                    .any(|t| rest.starts_with(t))
                {
                    out.push('\n');
                }
                rest = &rest[e..];
            }
            None => {
                out.push('<');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    let mut lines: Vec<&str> = Vec::new();
    for l in out.lines().map(str::trim_end) {
        let blank = l.trim().is_empty();
        if blank && lines.last().is_none_or(|p| p.is_empty()) {
            continue;
        }
        lines.push(if blank { "" } else { l });
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    /// A `gh` that answers from files: the first argument words name one
    /// (`pr-view`), what it was called with goes to `calls`.
    pub fn fake(dir: &Path) -> Gh {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("gh");
        let script = "#!/bin/sh\n\
            d=$(dirname \"$0\")\n\
            for a in \"$@\"; do printf '%s ' \"$a\" | tr '\\n' ' ' >> \"$d/calls\"; done\n\
            echo >> \"$d/calls\"\n\
            cat > \"$d/input\"\n\
            f=\"$d/$1-$2\"\n\
            if [ -f \"$f.err\" ]; then cat \"$f.err\" >&2; exit 1; fi\n\
            if [ -f \"$f\" ]; then cat \"$f\"; fi\n";
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Gh {
            program,
            root: dir.into(),
        }
    }

    pub fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ring-pr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn job(name: &str, status: &str, conclusion: &str, run: u32, started: &str) -> Value {
        json!({"__typename": "CheckRun", "name": name, "workflowName": "CI", "status": status,
            "conclusion": conclusion, "startedAt": started, "completedAt": "0001-01-01T00:00:00Z",
            "detailsUrl": format!("https://github.com/o/r/actions/runs/{run}/job/{run}1")})
    }

    pub fn sample() -> Value {
        json!({
            "number": 12, "title": "Fold it", "url": "https://github.com/o/r/pull/12",
            "state": "OPEN", "isDraft": false, "baseRefName": "main", "headRefName": "feat/fold",
            "headRepository": {"name": "r"}, "headRepositoryOwner": {"login": "o"},
            "headRefOid": "abc", "author": {"login": "me"}, "body": "Why and how",
            "additions": 30, "deletions": 4, "changedFiles": 2,
            "updatedAt": "2026-12-22T20:00:00Z", "mergeable": "MERGEABLE",
            "mergeStateStatus": "BLOCKED", "reviewDecision": "CHANGES_REQUESTED",
            "autoMergeRequest": null,
            "statusCheckRollup": [
                job("test", "COMPLETED", "SUCCESS", 5, "2026-12-22T19:00:00Z"),
                job("lint", "COMPLETED", "FAILURE", 5, "2026-12-22T19:00:00Z"),
                job("build", "IN_PROGRESS", "", 6, "2026-12-22T19:00:00Z"),
                {"__typename": "StatusContext", "context": "deploy", "state": "PENDING",
                    "targetUrl": "https://example.com/d/1", "startedAt": "2026-12-22T19:00:00Z"},
            ],
            "comments": [{"author": {"login": "bob"}, "body": "Nice", "url": "u1",
                "createdAt": "2026-12-22T19:30:00Z"}],
            "latestReviews": [
                {"author": {"login": "ana"}, "body": "", "state": "CHANGES_REQUESTED",
                    "submittedAt": "2026-12-22T19:10:00Z"},
                {"author": {"login": "bot"}, "body": "", "state": "COMMENTED",
                    "submittedAt": "2026-12-22T19:20:00Z"}],
        })
    }

    pub fn threads_sample() -> Value {
        json!({"data": {"repository": {"pullRequest": {"reviewThreads": {"nodes": [
            {"id": "T1", "isResolved": false, "isOutdated": false, "path": "src/a.rs",
                "line": 12, "startLine": 10, "originalLine": 12, "diffSide": "RIGHT",
                "comments": {"nodes": [
                    {"author": {"login": "ana"}, "body": "This can overflow", "url": "u2",
                        "createdAt": "2026-12-22T19:10:00Z"},
                    {"author": {"login": "bob"}, "body": "Right", "url": "u3",
                        "createdAt": "2026-12-22T19:11:00Z"}]}},
            {"id": "T2", "isResolved": true, "isOutdated": true, "path": "b.rs", "line": null,
                "startLine": null, "originalLine": 3, "diffSide": "LEFT",
                "comments": {"nodes": [{"author": null, "body": "Old", "url": "u4",
                    "createdAt": "2026-12-22T19:12:00Z"}]}},
        ]}}}}})
    }

    #[test]
    fn reads_a_pull_request() {
        let d = temp("read");
        let gh = fake(&d);
        std::fs::write(d.join("pr-view"), sample().to_string()).unwrap();
        std::fs::write(d.join("api-graphql"), threads_sample().to_string()).unwrap();
        let pr = gh.view(None).unwrap().unwrap();
        assert_eq!((pr.number, pr.state), (12, State::Open));
        assert_eq!((pr.decision, pr.merge), (Decision::Changes, Merge::Blocked));
        // What failed comes first.
        let runs: Vec<_> = pr.checks.iter().map(|c| (&*c.name, c.run)).collect();
        assert_eq!(
            runs,
            [
                ("lint", Run::Failed),
                ("deploy", Run::Pending),
                ("build", Run::Pending),
                ("test", Run::Passed),
            ]
        );
        assert_eq!(pr.checks_line(), "1 failed, 2 running, 1 passed");
        assert_eq!(pr.checks[0].ended, 0, "year 1 is no time");
        // A review without words counts only for its verdict.
        let said: Vec<_> = pr.said.iter().map(|s| (&*s.author, &*s.verdict)).collect();
        assert_eq!(said, [("ana", "requested changes"), ("bob", "")]);
        assert_eq!(pr.open_threads(), 1);
        let t = &pr.threads[1];
        assert_eq!((t.line, t.old, t.outdated), (3, true, true));
        let calls = std::fs::read_to_string(d.join("calls")).unwrap();
        assert!(calls.contains("--hostname github.com -f owner=o -f repo=r -F n=12"));
        // Without the conversations the rest still shows.
        std::fs::write(d.join("api-graphql.err"), "HTTP 502").unwrap();
        assert!(gh.view(None).unwrap().unwrap().threads.is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn says_why_there_is_nothing() {
        let d = temp("none");
        let gh = fake(&d);
        let says = |text: &str| {
            std::fs::write(d.join("pr-view.err"), text).unwrap();
            gh.view(None)
        };
        let none = "no pull requests found for branch \"x\"\n";
        assert_eq!(says(none), Ok(None));
        // A number that doesn't exist is an error.
        assert!(gh.view(Some("9")).is_err());
        assert!(
            says("To get started with GitHub CLI, please run:  gh auth login")
                .unwrap_err()
                .starts_with("Sign in to GitHub")
        );
        assert!(
            says(
                "none of the git remotes configured for this repository point to a known \
                      GitHub host."
            )
            .unwrap_err()
            .contains("isn't on GitHub")
        );
        let missing = Gh {
            program: d.join("nothing"),
            root: d.clone(),
        };
        assert!(missing.view(None).unwrap_err().contains("isn't installed"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_second_try_replaces_the_first() {
        let v = json!([
            job("test", "COMPLETED", "FAILURE", 5, "2026-12-22T19:00:00Z"),
            job("test", "COMPLETED", "SUCCESS", 5, "2026-12-22T20:00:00Z"),
            // Another run of the same workflow (push and pull request).
            job("test", "COMPLETED", "CANCELLED", 6, "2026-12-22T18:00:00Z"),
        ]);
        let runs: Vec<Run> = checks(&v).iter().map(|c| c.run).collect();
        assert_eq!(runs, [Run::Failed, Run::Passed]);
    }

    #[test]
    fn logs_lose_their_marks() {
        let d = temp("log");
        let gh = fake(&d);
        let log = "lint\tRun clippy\t2026-12-21T04:21:42.9778688Z \x1b[31merror\x1b[0m: no\n\
                   lint\tRun clippy\t2026-12-21T04:21:42.9778688Z\n\
                   lint\tPost\t2026-12-21T04:21:43.0Z done \n";
        std::fs::write(d.join("run-view"), log).unwrap();
        let pr = parse(&sample());
        assert_eq!(
            gh.log(&pr, &pr.checks[0]).unwrap(),
            "== Run clippy\nerror: no\n\n== Post\ndone\n"
        );
        let calls = std::fs::read_to_string(d.join("calls")).unwrap();
        assert!(
            calls.starts_with("run view --job 51 -R github.com/o/r --log-failed"),
            "{calls}"
        );
        // A service of its own has its log elsewhere.
        assert!(gh.log(&pr, &pr.checks[1]).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_log_ends_with_its_error() {
        // As gh prints it when it can't tell the steps apart: the whole job,
        // colors in caret notation, and the clean-up after the failure.
        let line = |t: &str| format!("test\tUNKNOWN STEP\t2026-12-10T15:48:47.7Z {t}\n");
        let log: String = [
            "##[group]Run make",
            "^[[36;1mmake^[[0m",
            "##[endgroup]",
            "##[start-action display=Install Go;id=__self]",
            "a^b [x]",
            "##[error]Process completed with exit code 1.",
            "Post job cleanup.",
            "##[end-action id=__self;outcome=skipped]",
            "Cleaning up orphan processes",
        ]
        .map(line)
        .concat();
        assert_eq!(
            clean_log(&log),
            "##[group]Run make\nmake\na^b [x]\n##[error]Process completed with exit code 1.\n"
        );
    }

    #[test]
    fn changes_name_exactly_what_they_change() {
        let d = temp("change");
        let gh = fake(&d);
        let pr = parse(&sample());
        gh.rerun(&pr).unwrap();
        gh.ready(&pr, false).unwrap();
        gh.update(&pr).unwrap();
        gh.merge(&pr, "squash", true).unwrap();
        gh.resolve(&pr, "T1", true).unwrap();
        std::fs::write(d.join("pr-create"), "\nhttps://github.com/o/r/pull/13\n").unwrap();
        let new = New {
            title: "-t $(x)".into(),
            body: "Two\nlines".into(),
            base: "main".into(),
            head: "feat/x".into(),
            draft: true,
        };
        assert_eq!(gh.create(&new).unwrap(), "https://github.com/o/r/pull/13");
        assert_eq!(
            std::fs::read_to_string(d.join("input")).unwrap(),
            "Two\nlines"
        );
        let calls = std::fs::read_to_string(d.join("calls")).unwrap();
        let calls: Vec<&str> = calls.lines().map(str::trim).collect();
        assert_eq!(
            calls,
            [
                "run rerun 5 --failed -R github.com/o/r",
                "pr ready https://github.com/o/r/pull/12 --undo",
                "pr update-branch https://github.com/o/r/pull/12",
                "pr merge https://github.com/o/r/pull/12 --squash --match-head-commit abc --auto",
                "api graphql --hostname github.com -f id=T1 -f query=mutation($id:ID!)\
                 {resolveReviewThread(input:{threadId:$id}){thread{id}}}",
                "pr create --title -t $(x) --base main --head feat/x --body-file - --draft",
            ]
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_usual_way_to_merge_is_first() {
        let r = rules(
            &json!({"nameWithOwner": "o/r", "defaultBranchRef": {"name": "trunk"},
            "squashMergeAllowed": true, "mergeCommitAllowed": true, "rebaseMergeAllowed": false,
            "viewerDefaultMergeMethod": "MERGE"}),
        );
        assert_eq!(r.default_branch, "trunk");
        assert_eq!(r.methods, ["merge", "squash"]);
    }

    #[test]
    fn bots_lose_their_decoration() {
        let text = "<!-- x -->\r\n\n<details open>\n<summary><b>2 issues</b></summary>\n\n\n\
                    - a < b and `Vec<u8>`\n- <img src=\"x\"> c &amp;&lt;\n</details>\n\n";
        assert_eq!(plain(text), "2 issues\n\n- a < b and `Vec<u8>`\n-  c &<");
        assert_eq!(
            plain("```html\n<p>x</p>\n```\n<p>y</p>"),
            "```html\n<p>x</p>\n```\ny"
        );
        // A mark that is never closed ends nothing.
        assert_eq!(plain("a ` b\n\n<i>c</i> ` d <"), "a ` b\n\nc ` d <");
    }
}
