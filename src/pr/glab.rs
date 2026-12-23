//! Merge requests through the person's own `glab`: what GitLab says about
//! one in the same structs as `gh.rs`, and the few calls that change
//! something there. No token of ours: `glab api` signs every request.
//!
//! The formats are from the documentation, nothing here is guessed from a
//! running program:
//! - glab: <https://gitlab.com/gitlab-org/cli/-/tree/main/docs/source>
//!   (`api`, `auth/status`, `mr/checkout`, `mr/update`)
//! - GitLab: <https://docs.gitlab.com/api/>: `merge_requests`,
//!   `merge_request_approvals`, `discussions`, `jobs`, `pipelines`,
//!   `projects`, `issues`

use super::gh::{
    Check, Decision, Issue, Listed, Merge, New, Past, Pr, Rules, Run, Said, State, Thread, list,
    time, without_colors,
};
use super::hub::{self, Hub, Kind, Service};
use crate::chat::s;
use crate::review::repo::line;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The most a page of a list has (docs.gitlab.com/api/rest/#pagination).
const PAGE: usize = 100;

/// The repository, and the one its merge requests go to: for a fork the
/// one it was made from.
#[derive(Clone, Debug, PartialEq)]
struct Project {
    id: u64,
    path: String,
    home: Value,
}

impl Project {
    fn home_id(&self) -> u64 {
        number(&self.home, "id")
    }
}

/// Runs `glab` in a checkout.
#[derive(Clone)]
pub struct Glab {
    program: PathBuf,
    root: PathBuf,
    host: String,
    /// GROUP/…/REPO, as the remote names it.
    path: String,
    /// Nobody told Ringmaster or `glab` about the host: it isn't asked.
    pub stranger: bool,
    project: OnceLock<Project>,
}

fn number(v: &Value, key: &str) -> u64 {
    v[key].as_u64().unwrap_or(0)
}

/// `tools/web` → `tools%2Fweb`: a path that stands for an id, a branch in a
/// query.
fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Host, project and number in the address of a merge request.
pub fn address(url: &str) -> Option<(String, String, u64)> {
    let rest = url.trim();
    let rest = rest
        .strip_prefix("https://")
        .or(rest.strip_prefix("http://"))?;
    let (project, request) = rest.split_once("/-/merge_requests/")?;
    let (host, path) = project.split_once('/')?;
    let n = request.split(['/', '?', '#']).next()?.parse().ok()?;
    (!host.is_empty() && !path.is_empty()).then(|| (host.into(), path.into(), n))
}

impl Glab {
    pub fn new(root: &Path, host: &str, path: &str) -> Glab {
        Glab {
            program: "glab".into(),
            root: root.into(),
            host: host.into(),
            path: path.into(),
            stranger: false,
            project: OnceLock::new(),
        }
    }

    /// What it printed; Err = its complaint in a line.
    fn run(&self, args: &[&str], input: &str) -> Result<String, String> {
        if self.stranger {
            let host = &self.host;
            return Err(format!(
                "Nobody is signed in to {host}: run glab auth login --hostname {host} in a \
                 terminal, or add it to gitlab_hosts in Ringmaster's config.toml"
            ));
        }
        // No questions, no colors, no advice about updates. The names with
        // GLAB_ are the newer ones.
        let env = [
            ("NO_PROMPT", "1"),
            ("GLAB_NO_PROMPT", "1"),
            ("NO_COLOR", "1"),
            ("CHECK_UPDATE", "false"),
            ("GLAB_CHECK_UPDATE", "false"),
        ];
        let out =
            hub::run(&self.program, &self.root, &env, args, input).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    "glab, GitLab's command line tool, isn't installed: brew install glab, or \
                     https://gitlab.com/gitlab-org/cli"
                        .into()
                }
                _ => format!("glab: {e}"),
            })?;
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        if out.status.success() {
            return Ok(text(&out.stdout));
        }
        let e = complaint(&text(&out.stdout), &text(&out.stderr));
        // A project nobody may see is "not found", too.
        if e.starts_with("401") || e.contains(UNKNOWN) || e.starts_with("404 Project") {
            let status = ["auth", "status", "--hostname", &self.host];
            let known = hub::run(&self.program, &self.root, &env, &status, "")
                .is_ok_and(|o| o.status.success());
            if !known {
                return Err(format!(
                    "Sign in to GitLab first: run glab auth login --hostname {} in a terminal",
                    self.host
                ));
            }
        }
        // Merging without the right to is a 401, too.
        Err(match e.starts_with("401") {
            true => "GitLab doesn't let you do this".into(),
            false => e,
        })
    }

    /// `glab api`: what the server says to a GET.
    fn text(&self, at: &str) -> Result<String, String> {
        self.run(&["api", at, "--hostname", &self.host], "")
    }

    fn get(&self, at: &str) -> Result<Value, String> {
        serde_json::from_str(&self.text(at)?).map_err(|e| format!("glab: {e}"))
    }

    /// A list, page by page. `--paginate` isn't used: older versions print
    /// one array after another.
    fn all(&self, at: &str, pages: usize) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        let and = if at.contains('?') { '&' } else { '?' };
        for page in 1..=pages {
            let v = self.get(&format!("{at}{and}per_page={PAGE}&page={page}"))?;
            let n = list(&v).len();
            out.extend(list(&v).iter().cloned());
            if n < PAGE {
                break;
            }
        }
        Ok(out)
    }

    /// Changes something: `body` goes there as JSON.
    fn send(&self, method: &str, at: &str, body: &Value) -> Result<Value, String> {
        let args = [
            "api",
            at,
            "--hostname",
            &self.host,
            "--method",
            method,
            // Older versions don't say so by themselves.
            "--header",
            "Content-Type: application/json",
            "--input",
            "-",
        ];
        let text = self.run(&args, &body.to_string())?;
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    fn project(&self) -> Result<&Project, String> {
        if let Some(p) = self.project.get() {
            return Ok(p);
        }
        let own = self.get(&format!("projects/{}", encode(&self.path)))?;
        let (id, path) = (number(&own, "id"), s(&own, "path_with_namespace").into());
        // Where `glab mr create` goes, too, unless the fork says otherwise.
        let from = number(&own["forked_from_project"], "id");
        let home = match from > 0 && own["mr_default_target_self"] != true {
            // Not everybody may see what a fork was made from.
            true => self.get(&format!("projects/{from}")).unwrap_or(own),
            false => own,
        };
        Ok(self.project.get_or_init(|| Project { id, path, home }))
    }

    /// The request of a branch: an open one, else the last.
    fn of_branch(&self, branch: &str) -> Result<Option<(String, u64)>, String> {
        let p = self.project()?;
        let mut last = None;
        let mut homes = vec![p.home_id()];
        if !homes.contains(&p.id) {
            homes.push(p.id);
        }
        for home in homes {
            let found = self.get(&format!(
                "projects/{home}/merge_requests?state=all&source_branch={}\
                 &order_by=created_at&sort=desc&per_page=50",
                encode(branch)
            ))?;
            // Every fork has a `main`.
            let ours = |v: &&Value| number(v, "source_project_id") == p.id;
            let ours: Vec<&Value> = list(&found).iter().filter(ours).collect();
            let at = |v: &Value| (home.to_string(), number(v, "iid"));
            if let Some(v) = ours.iter().find(|v| s(v, "state") == "opened") {
                return Ok(Some(at(v)));
            }
            last = last.or(ours.first().map(|v| at(v)));
        }
        Ok(last)
    }

    /// Project and number of the request `which` names.
    fn find(&self, which: Option<&str>) -> Result<Option<(String, u64)>, String> {
        let here = || line(&self.root, &["symbolic-ref", "--short", "-q", "HEAD"]);
        match which {
            Some(w) if w.contains("://") => {
                let (_, path, n) = address(w).ok_or_else(|| format!("{w}: no merge request"))?;
                Ok(Some((encode(&path), n)))
            }
            Some(w) => match w.parse() {
                Ok(n) => Ok(Some((self.project()?.home_id().to_string(), n))),
                Err(_) => self.of_branch(w),
            },
            None => here().map_or(Ok(None), |b| self.of_branch(&b)),
        }
    }

    /// `texts`: with what people wrote and where the branch is.
    fn read(&self, which: Option<&str>, texts: bool) -> Result<Option<Pr>, String> {
        let Some((project, n)) = self.find(which)? else {
            return Ok(None);
        };
        let at = format!("projects/{project}/merge_requests/{n}");
        let v = self.get(&at)?;
        let mut pr = parse(&v);
        if !pr.state.is_open() && !texts {
            let size = self.size(&pr).unwrap_or_default();
            (pr.added, pr.removed) = (number(&size, "additions"), number(&size, "deletions"));
            return Ok(Some(pr));
        }
        // The request itself is worth showing without any of these.
        let (checks, from, size, approvals, reviewers, talk) = std::thread::scope(|t| {
            let checks = t.spawn(|| self.checks(&v));
            let approvals = t.spawn(|| self.get(&format!("{at}/approvals")));
            let reviewers = t.spawn(|| self.get(&format!("{at}/reviewers")));
            let size = t.spawn(|| self.size(&pr));
            let talk = t.spawn(|| match texts {
                true => self.all(&format!("{at}/discussions"), 5),
                false => Ok(Vec::new()),
            });
            let from = t.spawn(|| match texts {
                true => self.source(&v),
                false => String::new(),
            });
            let ask = |r: std::thread::ScopedJoinHandle<Result<Value, String>>| {
                r.join().ok().and_then(Result::ok).unwrap_or_default()
            };
            let (approvals, reviewers) = (ask(approvals), ask(reviewers));
            let talk = talk.join().ok().and_then(Result::ok).unwrap_or_default();
            let checks = checks.join().unwrap_or_default();
            let from = from.join().unwrap_or_default();
            (checks, from, ask(size), approvals, reviewers, talk)
        });
        (pr.checks, pr.from) = (checks, from);
        (pr.added, pr.removed) = (number(&size, "additions"), number(&size, "deletions"));
        review(&mut pr, &v, &approvals, &reviewers);
        conversations(&mut pr, &talk, s(&v["diff_refs"], "head_sha"));
        Ok(Some(pr))
    }

    /// The jobs of its last pipeline.
    fn checks(&self, v: &Value) -> Vec<Check> {
        let line = &v["head_pipeline"];
        let id = number(line, "id");
        if id == 0 {
            return Vec::new();
        }
        let at = format!(
            "projects/{}/pipelines/{id}/jobs",
            number(line, "project_id")
        );
        checks(line, &self.all(&at, 5).unwrap_or_default())
    }

    /// Added and removed lines: only GraphQL counts them
    /// (`MergeRequest.diffStatsSummary`).
    fn size(&self, pr: &Pr) -> Result<Value, String> {
        const ASK: &str = "query=query($path:ID!,$iid:String!){project(fullPath:$path){\
            mergeRequest(iid:$iid){diffStatsSummary{additions deletions}}}}";
        let (_, path, n) = address(&pr.url).ok_or("no address")?;
        let (path, n) = (format!("path={path}"), format!("iid={n}"));
        let args = [
            "api",
            "graphql",
            "--hostname",
            &self.host,
            "--raw-field",
            &path,
            "--raw-field",
            &n,
            "--raw-field",
            ASK,
        ];
        let v: Value = serde_json::from_str(&self.run(&args, "")?).map_err(|e| e.to_string())?;
        Ok(v["data"]["project"]["mergeRequest"]["diffStatsSummary"].clone())
    }

    /// GROUP/REPO the branch is in; empty when it can't be seen.
    fn source(&self, v: &Value) -> String {
        let from = number(v, "source_project_id");
        if from == number(v, "target_project_id") {
            return address(s(v, "web_url")).map_or(String::new(), |(_, path, _)| path);
        }
        match self.project.get() {
            _ if from == 0 => String::new(),
            Some(p) if p.id == from => p.path.clone(),
            _ => self
                .get(&format!("projects/{from}"))
                .map_or(String::new(), |p| s(&p, "path_with_namespace").into()),
        }
    }

    fn listed(&self, kind: &str) -> Result<Vec<Value>, String> {
        let home = self.project()?.home_id();
        let v = self.get(&format!(
            "projects/{home}/{kind}?state=opened&order_by=updated_at&sort=desc&per_page={PAGE}"
        ))?;
        Ok(list(&v).to_vec())
    }

    fn one(&self, kind: &str, n: u64) -> Result<Value, String> {
        let home = self.project()?.home_id();
        self.get(&format!("projects/{home}/{kind}/{n}"))
    }
}

/// Where the server knows a request: `projects/tools%2Fshop/merge_requests/3`.
fn place(pr: &Pr) -> Result<String, String> {
    let (_, path, n) = address(&pr.url).ok_or("no address")?;
    Ok(format!("projects/{}/merge_requests/{n}", encode(&path)))
}

impl Hub for Glab {
    fn service(&self) -> Service {
        Service::GitLab
    }

    fn at(&self, root: &Path) -> Box<dyn Hub> {
        Box::new(Glab {
            root: root.into(),
            ..self.clone()
        })
    }

    fn view(&self, which: Option<&str>) -> Result<Option<Pr>, String> {
        self.read(which, true)
    }

    fn brief(&self, which: Option<&str>) -> Result<Option<Pr>, String> {
        self.read(which, false)
    }

    fn pulls(&self) -> Result<Vec<Listed>, String> {
        Ok(self.listed("merge_requests")?.iter().map(listed).collect())
    }

    fn issues(&self) -> Result<Vec<Listed>, String> {
        Ok(self.listed("issues")?.iter().map(listed).collect())
    }

    fn past(&self) -> Result<Vec<Past>, String> {
        let home = self.project()?.home_id();
        let at = format!("projects/{home}/merge_requests?state=all&order_by=updated_at&sort=desc");
        let past = |v: &Value| Past {
            service: Service::GitLab,
            number: number(v, "iid"),
            state: state(v),
            head: s(v, "source_branch").into(),
            commit: s(v, "sha").into(),
            fork: is_fork(v),
        };
        Ok(self.all(&at, 2)?.iter().map(past).collect())
    }

    fn numbered(&self, n: u64, kind: Option<Kind>) -> Result<Listed, String> {
        // GitLab counts issues and merge requests apart: #3 and !3.
        let request = || self.one("merge_requests", n);
        match kind {
            Some(Kind::Request) => request(),
            Some(Kind::Issue) => self.one("issues", n),
            None => self
                .one("issues", n)
                .or_else(|e| match e.starts_with("404") {
                    true => request().map_err(|_| format!("There is no #{n} and no !{n}")),
                    false => Err(e),
                }),
        }
        .map(|v| listed(&v))
    }

    fn issue(&self, n: u64) -> Result<Issue, String> {
        let v = self.one("issues", n)?;
        Ok(Issue {
            number: n,
            title: s(&v, "title").into(),
            url: s(&v, "web_url").into(),
            body: s(&v, "description").into(),
            comments: number(&v, "user_notes_count") as usize,
        })
    }

    /// `glab` writes down where the branch came from, as `gh` does.
    fn checkout(&self, n: u64, branch: &str) -> Result<(), String> {
        let url = format!(
            "{}/-/merge_requests/{n}",
            s(&self.project()?.home, "web_url")
        );
        self.run(&["mr", "checkout", &url, "--branch", branch], "")
            .map(drop)
    }

    /// The whole log: GitLab has none of the failed step alone.
    fn log(&self, _: &Pr, c: &Check) -> Result<String, String> {
        let job = c.id("-/jobs").ok_or("It has no log: o opens its page")?;
        let path = address_of_project(&c.url).ok_or("no address")?;
        self.text(&format!("projects/{}/jobs/{job}/trace", encode(&path)))
            .map(|t| clean_log(&t))
    }

    fn rules(&self) -> Result<Rules, String> {
        Ok(rules(&self.project()?.home))
    }

    fn rerun(&self, pr: &Pr) -> Result<(), String> {
        // The pipeline of now: a newer commit has another one.
        let v = self.get(&place(pr)?)?;
        if s(&v, "sha") != pr.commit {
            return Err("Its branch has a newer commit: look again".into());
        }
        let line = &v["head_pipeline"];
        let (project, id) = (number(line, "project_id"), number(line, "id"));
        if id == 0 {
            return Err("It has no pipeline".into());
        }
        let at = format!("projects/{project}/pipelines/{id}/retry");
        self.send("POST", &at, &json!({})).map(drop)
    }

    /// `glab` knows the words in the title that make a draft.
    fn ready(&self, pr: &Pr, ready: bool) -> Result<(), String> {
        let (page, _) = pr.url.split_once("/-/").ok_or("no address")?;
        let to = if ready { "--ready" } else { "--draft" };
        self.run(
            &["mr", "update", &pr.number.to_string(), to, "-R", page],
            "",
        )
        .map(drop)
    }

    /// GitLab can only rebase the branch, not merge the target into it.
    fn update(&self, pr: &Pr) -> Result<(), String> {
        self.send("PUT", &format!("{}/rebase", place(pr)?), &json!({}))
            .map(drop)
    }

    /// Merges the commit that was looked at, not a newer one.
    fn merge(&self, pr: &Pr, method: &str, when_green: bool) -> Result<(), String> {
        let mut body = json!({"sha": pr.commit, "squash": method == "squash"});
        if when_green {
            body["auto_merge"] = true.into();
            // Its name before GitLab 17.11.
            body["merge_when_pipeline_succeeds"] = true.into();
        }
        let v = self
            .send("PUT", &format!("{}/merge", place(pr)?), &body)
            .map_err(|e| match e.starts_with("405") {
                true => "GitLab can't merge it now: something it asks for is missing".into(),
                false => e,
            })?;
        match when_green || s(&v, "state") == "merged" {
            true => Ok(()),
            false => Err("GitLab hasn't merged it yet: look again in a moment".into()),
        }
    }

    fn resolve(&self, pr: &Pr, thread: &str, done: bool) -> Result<(), String> {
        let at = format!("{}/discussions/{}", place(pr)?, encode(thread));
        self.send("PUT", &at, &json!({"resolved": done})).map(drop)
    }

    fn create(&self, n: &New) -> Result<String, String> {
        let p = self.project()?;
        let title = match n.draft && !n.title.to_lowercase().starts_with("draft:") {
            true => format!("Draft: {}", n.title),
            false => n.title.clone(),
        };
        // `owner:branch` is how GitHub names a fork's; here it's the
        // project that is asked.
        let head = n.head.rsplit(':').next().unwrap_or_default();
        let body = json!({
            "source_branch": head,
            "target_branch": n.base,
            "target_project_id": p.home_id(),
            "title": title,
            "description": n.body,
        });
        let v = self.send("POST", &format!("projects/{}/merge_requests", p.id), &body)?;
        Ok(s(&v, "web_url").into())
    }
}

// ── Reading its answers ─────────────────────────────────────────────────

/// Part of glab's complaint about a host it doesn't know.
const UNKNOWN: &str = "authenticated with glab";

/// Its complaint as one line. `glab api` prints the server's answer; the
/// reason is there (docs.gitlab.com/api/rest/troubleshooting/: `message` is
/// a text, a list, or an object with lists).
fn complaint(out: &str, err: &str) -> String {
    fn words(v: &Value) -> Option<String> {
        match v {
            Value::String(t) => Some(t.clone()),
            Value::Array(l) => Some(l.iter().filter_map(words).collect::<Vec<_>>().join(", ")),
            Value::Object(o) => {
                let each = o
                    .iter()
                    .filter_map(|(k, v)| Some(format!("{k} {}", words(v)?)));
                Some(each.collect::<Vec<_>>().join(", "))
            }
            _ => None,
        }
        .filter(|t| !t.is_empty())
    }
    let said = serde_json::from_str::<Value>(out).ok();
    if let Some(t) = said.and_then(|v| words(&v["message"]).or_else(|| words(&v["error"]))) {
        return t.lines().next().unwrap_or_default().to_string();
    }
    err.lines()
        .map(|l| {
            without_colors(l)
                .trim()
                .trim_start_matches("glab: ")
                .to_string()
        })
        .find(|l| !l.is_empty() && l != "ERROR" && !l.starts_with("Usage"))
        .unwrap_or_else(|| "glab failed".into())
}

fn address_of_project(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let (_, path) = rest.split_once("/-/")?.0.split_once('/')?;
    Some(path.into())
}

fn is_fork(v: &Value) -> bool {
    number(v, "source_project_id") != number(v, "target_project_id")
}

fn listed(v: &Value) -> Listed {
    Listed {
        number: number(v, "iid"),
        title: s(v, "title").into(),
        author: s(&v["author"], "username").into(),
        head: s(v, "source_branch").into(),
        fork: is_fork(v),
        updated: time(v, "updated_at"),
    }
}

fn state(v: &Value) -> State {
    match (s(v, "state"), v["draft"] == true) {
        ("merged", _) => State::Merged,
        ("closed", _) => State::Closed,
        (_, true) => State::Draft,
        _ => State::Open,
    }
}

fn parse(v: &Value) -> Pr {
    // "1000+" for a big one.
    let files = s(v, "changes_count").trim_end_matches('+').parse();
    Pr {
        service: Service::GitLab,
        number: number(v, "iid"),
        title: s(v, "title").into(),
        url: s(v, "web_url").into(),
        state: state(v),
        base: s(v, "target_branch").into(),
        head: s(v, "source_branch").into(),
        commit: s(v, "sha").into(),
        author: s(&v["author"], "username").into(),
        body: s(v, "description").into(),
        files: files.unwrap_or(0),
        updated: time(v, "updated_at"),
        merge: can_merge(v),
        auto_merge: v["merge_when_pipeline_succeeds"] == true,
        ..Pr::default()
    }
}

/// docs.gitlab.com/api/merge_requests/#merge-status; `merge_status` is what
/// GitLab before 15.6 has.
fn can_merge(v: &Value) -> Merge {
    if v["has_conflicts"] == true {
        return Merge::Conflicts;
    }
    match (s(v, "detailed_merge_status"), s(v, "merge_status")) {
        ("mergeable", _) | ("", "can_be_merged") => Merge::Clean,
        ("conflict", _) => Merge::Conflicts,
        ("need_rebase", _) => Merge::Behind,
        ("unchecked" | "checking" | "preparing" | "approvals_syncing" | "", _) => Merge::Unknown,
        _ => Merge::Blocked,
    }
}

/// Jobs as checks (docs.gitlab.com/api/jobs/#job-status-values), those that
/// went wrong first.
fn checks(pipeline: &Value, jobs: &[Value]) -> Vec<Check> {
    let mut out: Vec<Check> = jobs
        .iter()
        .map(|j| {
            let may_fail = j["allow_failure"] == true;
            let run = match s(j, "status") {
                "success" => Run::Passed,
                "failed" | "canceled" if may_fail => Run::Skipped,
                "failed" | "canceled" => Run::Failed,
                "skipped" | "manual" => Run::Skipped,
                _ => Run::Pending,
            };
            let failed = may_fail && s(j, "status") == "failed";
            Check {
                name: s(j, "name").into(),
                workflow: match failed {
                    true => format!("{}, failed but may", s(j, "stage")),
                    false => s(j, "stage").into(),
                },
                run,
                url: s(j, "web_url").into(),
                started: time(j, "started_at"),
                ended: time(j, "finished_at"),
            }
        })
        .collect();
    // It can fail before it has a job, or in a pipeline it started.
    let whole = match s(pipeline, "status") {
        "failed" => Some(Run::Failed),
        "created" | "waiting_for_resource" | "preparing" | "pending" | "running" => {
            Some(Run::Pending)
        }
        _ => None,
    };
    if let Some(run) = whole.filter(|r| !out.iter().any(|c| c.run == *r)) {
        out.push(Check {
            name: "pipeline".into(),
            run,
            url: s(pipeline, "web_url").into(),
            started: time(pipeline, "started_at"),
            ended: time(pipeline, "finished_at"),
            ..Check::default()
        });
    }
    out.sort_by(|a, b| (a.run, &a.workflow, &a.name).cmp(&(b.run, &b.workflow, &b.name)));
    out
}

/// Who approved it, who wants changes, what that makes together.
fn review(pr: &mut Pr, v: &Value, approvals: &Value, reviewers: &Value) {
    let verdict = |who: &Value, at: i64, verdict: &str| Said {
        author: s(who, "username").into(),
        at,
        verdict: verdict.into(),
        ..Said::default()
    };
    for a in list(&approvals["approved_by"]) {
        let said = verdict(&a["user"], time(a, "approved_at"), "approved");
        pr.said.push(said);
    }
    let wants = |r: &&Value| s(r, "state") == "requested_changes";
    for r in list(reviewers).iter().filter(wants) {
        // `created_at` is when they were asked, not when they answered.
        pr.said.push(verdict(&r["user"], 0, "requested changes"));
    }
    let asks = |w: &str| s(v, "detailed_merge_status") == w;
    let has = |w: &str| pr.said.iter().any(|s| s.verdict == w);
    pr.decision = if has("requested changes") || asks("requested_changes") {
        Decision::Changes
    } else if number(approvals, "approvals_left") > 0 || asks("not_approved") {
        Decision::Required
    } else if has("approved") {
        Decision::Approved
    } else {
        Decision::None
    };
}

/// Discussions: what can be resolved is a conversation, the rest was only
/// said. `now` is the commit the diff ends with.
fn conversations(pr: &mut Pr, discussions: &[Value], now: &str) {
    for d in discussions {
        let system = |n: &&Value| n["system"] != true;
        let notes: Vec<&Value> = list(&d["notes"]).iter().filter(system).collect();
        let said = |n: &&Value| Said {
            author: s(&n["author"], "username").into(),
            text: s(n, "body").into(),
            at: time(n, "created_at"),
            url: format!("{}#note_{}", pr.url, number(n, "id")),
            verdict: String::new(),
        };
        let comments: Vec<Said> = notes.iter().map(said).collect();
        let open = |n: &&&Value| n["resolvable"] == true;
        if !notes.iter().any(|n| open(&n)) {
            pr.said.extend(comments);
            continue;
        }
        let at = &notes[0]["position"];
        let end = |v: &Value, key: &str| number(v, key) as u32;
        // A line that is still there has a number in the new version.
        let old = at["new_line"].is_null() && !at["old_line"].is_null();
        let side = if old { "old_line" } else { "new_line" };
        let line = end(at, side);
        let start = end(&at["line_range"]["start"], side);
        pr.threads.push(Thread {
            id: s(d, "id").into(),
            path: s(at, if old { "old_path" } else { "new_path" }).into(),
            line,
            // One line is a range, too.
            start: if start == line { 0 } else { start },
            old,
            // GitLab moves a position along while its lines are there.
            outdated: at.is_object() && s(at, "head_sha") != now,
            resolved: notes.iter().filter(open).all(|n| n["resolved"] == true),
            comments,
        });
    }
    pr.said.sort_by_key(|s| s.at);
}

/// `merge_method` and `squash_option`
/// (docs.gitlab.com/api/projects/#project-merge-method).
fn rules(v: &Value) -> Rules {
    let whole = match s(v, "merge_method") {
        "ff" => "ff",
        "rebase_merge" => "linear",
        _ => "merge",
    };
    let methods: &[&str] = match s(v, "squash_option") {
        "always" => &["squash"],
        "never" => &[whole],
        "default_on" => &["squash", whole],
        _ => &[whole, "squash"],
    };
    Rules {
        name: s(v, "path_with_namespace").into(),
        default_branch: s(v, "default_branch").into(),
        methods: methods.iter().map(|m| m.to_string()).collect(),
    }
}

/// A job's log without colors and marks. Sections begin with
/// `section_start:TIME:NAME[options]` and end with `section_end:TIME:NAME`
/// (docs.gitlab.com/ci/jobs/job_logs/).
fn clean_log(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.lines() {
        let (goes_on, body) = without_time(raw);
        let mut section = None;
        let mut marks = false;
        let mut shown = String::new();
        // What a progress bar wrote over is gone.
        for part in body.split('\r') {
            let part = without_colors(part);
            if let Some(name) = part.strip_prefix("section_start:") {
                marks = true;
                let name = name.split_once(':').map_or("", |(_, n)| n);
                section = Some(name.split('[').next().unwrap_or_default().to_string());
            } else if part.starts_with("section_end:") {
                marks = true;
            } else if !part.trim().is_empty() {
                shown = part.trim_end().to_string();
            }
        }
        match (section, lines.last_mut()) {
            (Some(name), _) => {
                let title = if shown.is_empty() { name } else { shown };
                lines.push(format!("== {title}"));
            }
            (None, Some(last)) if goes_on => last.push_str(&shown),
            _ if marks && shown.is_empty() => {}
            _ => lines.push(shown),
        }
    }
    lines.iter().map(|l| format!("{l}\n")).collect()
}

/// Without the 32 bytes newer runners put before a line, as
/// `2024-05-22T12:43:46.962646Z 00O `: the time, the stream, `O` or `E`,
/// and `+` for a line that goes on with the last one (GitLab's
/// lib/gitlab/ci/trace/stream.rb, `TIMESTAMP_HEADER_REGEX`).
fn without_time(line: &str) -> (bool, &str) {
    let b = line.as_bytes();
    let marked = b.len() >= 32
        && b[..32].is_ascii()
        && b[26] == b'Z'
        && b[27] == b' '
        && b[28..30].iter().all(u8::is_ascii_hexdigit)
        && matches!(b[30], b'O' | b'E')
        && matches!(b[31], b' ' | b'+')
        && crate::usage::rfc3339_secs(&line[..27]).is_some();
    match marked {
        true => (b[31] == b'+', &line[32..]),
        false => (false, line),
    }
}

#[cfg(test)]
pub mod tests {
    use super::super::gh::tests::temp;
    use super::*;
    use crate::review::repo::git;

    /// A `glab` that answers from files. `glab api PATH` reads the file
    /// `file(PATH)`, without one it's a 404; the others are called like
    /// `mr-checkout`. What it was called with goes to `calls`, a body to
    /// `input`.
    pub fn fake(dir: &Path) -> Glab {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("glab");
        let script = "#!/bin/sh\n\
            d=$(dirname \"$0\")\n\
            printf '%s\\n' \"$*\" >> \"$d/calls\"\n\
            case \"$*\" in *--input*) cat > \"$d/input\";; esac\n\
            f=\"$d/$1-$2\"\n\
            if [ \"$1\" = api ]; then\n\
              f=\"$d/$(printf %s \"$2\" | sed 's/?.*//; s/[^A-Za-z0-9.]/_/g')\"\n\
              [ -f \"$f\" ] || [ -f \"$f.err\" ] || {\n\
                echo '{\"message\":\"404 Not found\"}'\n\
                echo 'glab: 404 Not found (HTTP 404)' >&2; exit 1; }\n\
            fi\n\
            if [ -f \"$f.err\" ]; then cat \"$f.err\" >&2; exit 1; fi\n\
            if [ -f \"$f\" ]; then cat \"$f\"; fi\n";
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Glab {
            program,
            ..Glab::new(dir, "gitlab.com", "tools/web/shop")
        }
    }

    pub fn answer(dir: &Path, at: &str, v: &Value) {
        let name = at.replace(|c: char| !c.is_ascii_alphanumeric() && c != '.', "_");
        std::fs::write(dir.join(name), v.to_string()).unwrap();
    }

    fn calls(dir: &Path) -> Vec<String> {
        let all = std::fs::read_to_string(dir.join("calls")).unwrap_or_default();
        let _ = std::fs::remove_file(dir.join("calls"));
        all.lines().map(String::from).collect()
    }

    fn input(dir: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join("input")).unwrap()).unwrap()
    }

    const URL: &str = "https://gitlab.com/tools/web/shop/-/merge_requests/12";

    /// Written after the examples in GitLab's API documentation.
    pub fn sample() -> Value {
        json!({
            "id": 900, "iid": 12, "project_id": 7, "title": "Fold it",
            "description": "Why and how", "state": "opened", "draft": false,
            "web_url": URL, "source_branch": "feat/fold", "target_branch": "main",
            "source_project_id": 7, "target_project_id": 7, "sha": "abc",
            "author": {"id": 1, "username": "ana"}, "updated_at": "2026-12-22T20:00:00.000Z",
            "changes_count": "2", "has_conflicts": false, "merge_status": "can_be_merged",
            "detailed_merge_status": "ci_must_pass", "merge_when_pipeline_succeeds": false,
            "diff_refs": {"base_sha": "0", "head_sha": "abc", "start_sha": "0"},
            "head_pipeline": {"id": 50, "project_id": 7, "status": "failed",
                "web_url": "https://gitlab.com/tools/web/shop/-/pipelines/50"},
        })
    }

    fn job(id: u32, name: &str, status: &str, may_fail: bool) -> Value {
        json!({"id": id, "name": name, "stage": "test", "status": status,
            "allow_failure": may_fail, "started_at": "2026-12-22T19:00:00.000Z",
            "finished_at": null,
            "web_url": format!("https://gitlab.com/tools/web/shop/-/jobs/{id}")})
    }

    fn note(id: u32, who: &str, body: &str) -> Value {
        json!({"id": id, "type": null, "body": body, "author": {"username": who},
            "created_at": format!("2026-12-22T19:{id}:00.000Z"), "system": false,
            "resolvable": false})
    }

    fn on_line(mut n: Value, resolved: bool, position: Value) -> Value {
        n["type"] = "DiffNote".into();
        n["resolvable"] = true.into();
        n["resolved"] = resolved.into();
        n["position"] = position;
        n
    }

    /// Everything `fake` needs to show `sample`.
    pub fn project(d: &Path) {
        let shop = json!({"id": 7, "path_with_namespace": "tools/web/shop",
            "default_branch": "main", "web_url": "https://gitlab.com/tools/web/shop",
            "merge_method": "merge", "squash_option": "default_on"});
        answer(d, "projects/tools%2Fweb%2Fshop", &shop);
        let mr = "projects/7/merge_requests/12";
        answer(d, mr, &sample());
        answer(
            d,
            "projects/tools%2Fweb%2Fshop/merge_requests/12",
            &sample(),
        );
        answer(d, "projects/7/merge_requests", &json!([sample()]));
        let jobs = json!([
            job(51, "unit", "success", false),
            job(52, "lint", "failed", false),
            job(53, "build", "waiting_for_resource", false),
            job(54, "audit", "failed", true),
            job(55, "deploy", "manual", true),
        ]);
        answer(d, "projects/7/pipelines/50/jobs", &jobs);
        let approvals = json!({"approved": true, "approvals_left": 0,
            "approved_by": [{"user": {"username": "eve"},
                "approved_at": "2026-12-22T19:30:00.000Z"}]});
        answer(d, &format!("{mr}/approvals"), &approvals);
        let reviewers = json!([
            {"user": {"username": "bob"}, "state": "requested_changes"},
            {"user": {"username": "eve"}, "state": "approved"}]);
        answer(d, &format!("{mr}/reviewers"), &reviewers);
        let mut system = note(9, "ana", "added 1 commit");
        system["system"] = true.into();
        let position = json!({"head_sha": "abc", "position_type": "text",
            "old_path": "src/a.rs", "new_path": "src/a.rs", "old_line": null, "new_line": 12,
            "line_range": {"start": {"old_line": null, "new_line": 10},
                "end": {"old_line": null, "new_line": 12}}});
        let before = json!({"head_sha": "old", "position_type": "text",
            "old_path": "b.rs", "new_path": "c.rs", "old_line": 3, "new_line": null});
        let mut loose = note(24, "bob", "Is there a plan?");
        loose["type"] = "DiscussionNote".into();
        loose["resolvable"] = true.into();
        loose["resolved"] = false.into();
        let talk = json!([
            {"id": "s0", "individual_note": true, "notes": [system]},
            {"id": "d1", "individual_note": true, "notes": [note(20, "eve", "Nice")]},
            {"id": "d2", "individual_note": false, "notes": [
                on_line(note(21, "bob", "This can overflow"), false, position.clone()),
                on_line(note(22, "ana", "Right"), false, position)]},
            {"id": "d3", "individual_note": false, "notes": [
                on_line(note(23, "bob", "Old"), true, before)]},
            {"id": "d4", "individual_note": false, "notes": [loose]},
        ]);
        answer(d, &format!("{mr}/discussions"), &talk);
        let size = json!({"data": {"project": {"mergeRequest": {
            "diffStatsSummary": {"additions": 30, "deletions": 4}}}}});
        answer(d, "graphql", &size);
    }

    #[test]
    fn reads_a_merge_request() {
        let d = temp("lab-read");
        let lab = fake(&d);
        project(&d);
        let pr = lab.view(Some("12")).unwrap().unwrap();
        assert_eq!((pr.service, pr.number), (Service::GitLab, 12));
        assert_eq!((pr.state, pr.merge), (State::Open, Merge::Blocked));
        assert_eq!((pr.added, pr.removed, pr.files), (30, 4, 2));
        assert_eq!((&*pr.from, &*pr.commit), ("tools/web/shop", "abc"));
        let runs: Vec<_> = pr.checks.iter().map(|c| (&*c.name, c.run)).collect();
        assert_eq!(
            runs,
            [
                ("lint", Run::Failed),
                ("build", Run::Pending),
                ("unit", Run::Passed),
                ("deploy", Run::Skipped),
                ("audit", Run::Skipped),
            ]
        );
        assert_eq!(pr.checks[4].workflow, "test, failed but may");
        assert_eq!(pr.decision, Decision::Changes);
        let said: Vec<_> = pr
            .said
            .iter()
            .map(|s| (&*s.author, &*s.verdict, &*s.text))
            .collect();
        assert_eq!(
            said,
            [
                ("bob", "requested changes", ""),
                ("eve", "", "Nice"),
                ("eve", "approved", "")
            ]
        );
        let threads: Vec<_> = pr
            .threads
            .iter()
            .map(|t| {
                (
                    &*t.id, &*t.path, t.line, t.start, t.old, t.outdated, t.resolved,
                )
            })
            .collect();
        assert_eq!(
            threads,
            [
                ("d2", "src/a.rs", 12, 10, false, false, false),
                ("d3", "b.rs", 3, 0, true, true, true),
                ("d4", "", 0, 0, false, false, false),
            ]
        );
        let url = &pr.threads[0].comments[1].url;
        assert_eq!(*url, format!("{URL}#note_22"));
        // Its address says where it is.
        assert_eq!(lab.view(Some(URL)).unwrap().unwrap().number, 12);
        let calls = calls(&d);
        assert!(calls.iter().all(|c| c.contains("--hostname gitlab.com")));
        assert!(
            calls.contains(&"api projects/7/merge_requests/12 --hostname gitlab.com".to_string())
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_brief_one_has_no_texts() {
        let d = temp("lab-brief");
        let lab = fake(&d);
        project(&d);
        let pr = lab.brief(Some("12")).unwrap().unwrap();
        assert_eq!((pr.threads.len(), pr.added), (0, 30));
        assert_eq!((pr.count(Run::Failed), pr.decision), (1, Decision::Changes));
        assert!(!calls(&d).iter().any(|c| c.contains("discussions")));
        // Without the parts it's still there: an old or a small GitLab.
        for f in std::fs::read_dir(&d).unwrap().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if name.ends_with("s") && name != "projects_7_merge_requests" || name == "graphql" {
                std::fs::remove_file(f.path()).unwrap();
            }
        }
        let pr = lab.view(Some("12")).unwrap().unwrap();
        // The pipeline failed, whatever its jobs say.
        assert_eq!(pr.checks.len(), 1);
        assert_eq!(
            (&*pr.checks[0].name, pr.checks[0].run),
            ("pipeline", Run::Failed)
        );
        assert!(lab.log(&pr, &pr.checks[0]).is_err());
        assert_eq!((pr.added, pr.decision), (0, Decision::None));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_branch_has_the_open_one() {
        let d = temp("lab-branch");
        git(&d, &["init", "-q", "-b", "feat/fold"], None).unwrap();
        let lab = fake(&d);
        project(&d);
        let one = |n: u64, state: &str, from: u64| {
            let mut v = sample();
            v["iid"] = n.into();
            v["state"] = state.into();
            v["source_project_id"] = from.into();
            v
        };
        let list = |l: Value| answer(&d, "projects/7/merge_requests", &l);
        // The newest is a fork's with the same name.
        list(json!([
            one(30, "opened", 8),
            one(20, "closed", 7),
            one(12, "opened", 7)
        ]));
        assert_eq!(lab.find(None).unwrap(), Some(("7".into(), 12)));
        let asked = calls(&d);
        assert!(
            asked[1]
                .starts_with("api projects/7/merge_requests?state=all&source_branch=feat%2Ffold&"),
            "{asked:?}"
        );
        list(json!([
            one(30, "opened", 8),
            one(20, "closed", 7),
            one(12, "merged", 7)
        ]));
        assert_eq!(lab.find(None).unwrap(), Some(("7".into(), 20)));
        list(json!([one(30, "opened", 8)]));
        assert_eq!(lab.view(None).unwrap(), None);
        assert_eq!(lab.brief(Some("other")).unwrap(), None);
        assert!(lab.view(Some("99")).unwrap_err().starts_with("404"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_fork_asks_where_it_came_from() {
        let d = temp("lab-fork");
        let lab = fake(&d);
        project(&d);
        let shop = lab.get("projects/tools%2Fweb%2Fshop").unwrap();
        let mut fork = json!({"id": 8, "path_with_namespace": "ana/shop",
            "forked_from_project": {"id": 7}, "mr_default_target_self": false});
        answer(&d, "projects/7", &shop);
        answer(&d, "projects/ana%2Fshop", &fork);
        let own = |lab: &Glab| Glab {
            path: "ana/shop".into(),
            project: OnceLock::new(),
            ..lab.clone()
        };
        let mine = own(&lab);
        assert_eq!(mine.rules().unwrap().name, "tools/web/shop");
        assert_eq!(mine.rules().unwrap().methods, ["squash", "merge"]);
        let mut made = sample();
        made["web_url"] = format!("{URL}3").into();
        answer(&d, "projects/8/merge_requests", &made);
        calls(&d);
        let new = New {
            title: "-t $(x)".into(),
            body: "Two\nlines".into(),
            base: "main".into(),
            head: "ana:feat/x".into(),
            draft: true,
        };
        assert_eq!(mine.create(&new).unwrap(), format!("{URL}3"));
        assert_eq!(
            calls(&d),
            [
                "api projects/8/merge_requests --hostname gitlab.com --method POST \
              --header Content-Type: application/json --input -"
            ]
        );
        assert_eq!(
            input(&d),
            json!({"source_branch": "feat/x", "target_branch": "main", "target_project_id": 7,
                "title": "Draft: -t $(x)", "description": "Two\nlines"})
        );
        // A fork that lives its own life.
        fork["mr_default_target_self"] = true.into();
        answer(&d, "projects/ana%2Fshop", &fork);
        assert_eq!(own(&lab).rules().unwrap().name, "ana/shop");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn changes_name_exactly_what_they_change() {
        let d = temp("lab-change");
        let lab = fake(&d);
        project(&d);
        let pr = parse(&sample());
        let mr = "projects/tools%2Fweb%2Fshop/merge_requests/12";
        let sent = |method: &str, at: &str| {
            format!(
                "api {at} --hostname gitlab.com --method {method} \
                 --header Content-Type: application/json --input -"
            )
        };
        answer(&d, "projects/7/pipelines/50/retry", &json!({}));
        lab.rerun(&pr).unwrap();
        assert_eq!(calls(&d)[1], sent("POST", "projects/7/pipelines/50/retry"));
        let older = Pr {
            commit: "older".into(),
            ..pr.clone()
        };
        assert!(lab.rerun(&older).is_err());
        calls(&d);
        lab.ready(&pr, true).unwrap();
        lab.ready(&pr, false).unwrap();
        answer(
            &d,
            &format!("{mr}/rebase"),
            &json!({"rebase_in_progress": true}),
        );
        lab.update(&pr).unwrap();
        answer(&d, &format!("{mr}/discussions/d2"), &json!({}));
        lab.resolve(&pr, "d2", true).unwrap();
        let shop = "https://gitlab.com/tools/web/shop";
        assert_eq!(
            calls(&d),
            [
                format!("mr update 12 --ready -R {shop}"),
                format!("mr update 12 --draft -R {shop}"),
                sent("PUT", &format!("{mr}/rebase")),
                sent("PUT", &format!("{mr}/discussions/d2")),
            ]
        );
        assert_eq!(input(&d), json!({"resolved": true}));
        answer(&d, &format!("{mr}/merge"), &json!({"state": "merged"}));
        lab.merge(&pr, "squash", false).unwrap();
        assert_eq!(input(&d), json!({"sha": "abc", "squash": true}));
        answer(&d, &format!("{mr}/merge"), &json!({"state": "opened"}));
        assert!(lab.merge(&pr, "merge", false).is_err());
        lab.merge(&pr, "merge", true).unwrap();
        assert_eq!(
            input(&d),
            json!({"sha": "abc", "squash": false, "auto_merge": true,
                "merge_when_pipeline_succeeds": true})
        );
        lab.checkout(12, "mr-12").unwrap();
        let last = calls(&d).pop().unwrap();
        assert_eq!(last, format!("mr checkout {URL} --branch mr-12"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn lists_and_numbers() {
        let d = temp("lab-lists");
        let lab = fake(&d);
        project(&d);
        let issue = json!({"iid": 12, "title": "It folds", "description": "Please",
            "web_url": "https://gitlab.com/tools/web/shop/-/issues/12",
            "author": {"username": "eve"}, "updated_at": "2026-12-22T20:00:00.000Z",
            "user_notes_count": 2});
        answer(&d, "projects/7/issues", &json!([issue]));
        answer(&d, "projects/7/issues/12", &issue);
        let mut fork = sample();
        fork["source_project_id"] = 8.into();
        answer(&d, "projects/7/merge_requests", &json!([sample(), fork]));
        assert_eq!(
            (&*lab.issues().unwrap()[0].head, lab.issues().unwrap().len()),
            ("", 1)
        );
        let heads: Vec<_> = lab.pulls().unwrap().into_iter().map(|p| p.fork).collect();
        assert_eq!(heads, [false, true]);
        let past = lab.past().unwrap();
        assert_eq!(
            (&*past[0].commit, past[0].fork, past[1].fork),
            ("abc", false, true)
        );
        // #12 and !12 are two things here.
        let title = |kind| lab.numbered(12, kind).unwrap().title;
        assert_eq!(title(None), "It folds");
        assert_eq!(title(Some(Kind::Request)), "Fold it");
        std::fs::remove_file(d.join("projects_7_issues_12")).unwrap();
        assert_eq!(title(None), "Fold it");
        assert_eq!(
            lab.numbered(5, None).unwrap_err(),
            "There is no #5 and no !5"
        );
        answer(&d, "projects/7/issues/12", &issue);
        let i = lab.issue(12).unwrap();
        assert_eq!((&*i.body, i.comments), ("Please", 2));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn says_why_there_is_nothing() {
        let d = temp("lab-none");
        let lab = fake(&d);
        // Nobody is signed in: a private project is "not found".
        let not = "x gitlab.com has not been authenticated with glab; run `glab auth login`\n";
        std::fs::write(d.join("auth-status.err"), not).unwrap();
        let project = d.join("projects_tools_2Fweb_2Fshop.err");
        std::fs::write(&project, "glab: 404 Project Not Found (HTTP 404)\n").unwrap();
        let sign_in = "Sign in to GitLab first: run glab auth login --hostname gitlab.com";
        assert!(lab.view(Some("1")).unwrap_err().starts_with(sign_in));
        std::fs::remove_file(d.join("auth-status.err")).unwrap();
        let e = lab.view(Some("1")).unwrap_err();
        assert_eq!(e, "404 Project Not Found (HTTP 404)");
        std::fs::write(&project, "glab: 401 Unauthorized (HTTP 401)\n").unwrap();
        assert_eq!(lab.rules().unwrap_err(), "GitLab doesn't let you do this");
        let _ = std::fs::remove_file(d.join("calls"));
        let stranger = Glab {
            stranger: true,
            ..lab.clone()
        };
        assert!(
            stranger
                .view(Some(URL))
                .unwrap_err()
                .contains("gitlab_hosts")
        );
        assert!(!d.join("calls").exists());
        let missing = Glab {
            program: d.join("nothing"),
            ..lab
        };
        assert!(
            missing
                .view(Some("1"))
                .unwrap_err()
                .contains("isn't installed")
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn complaints_in_a_line() {
        let twice = r#"{"message":["Another open merge request already exists: !12"]}"#;
        let err = "glab: map[message:[Another]]\n";
        assert_eq!(
            complaint(twice, err),
            "Another open merge request already exists: !12"
        );
        let field = r#"{"message":{"title":["is too long","is odd"]}}"#;
        assert_eq!(complaint(field, err), "title is too long, is odd");
        assert_eq!(
            complaint(r#"{"error":"sha is missing"}"#, err),
            "sha is missing"
        );
        assert_eq!(
            complaint("", "\n   ERROR  \n\n  No such host.\n"),
            "No such host."
        );
        assert_eq!(complaint("", ""), "glab failed");
    }

    #[test]
    fn logs_lose_their_marks() {
        let d = temp("lab-log");
        let lab = fake(&d);
        let log = "2024-05-22T12:43:46.962646Z 00O \x1b[0KRunning on a runner\x1b[0;m\n\
            2024-05-22T12:43:46.962650Z 00O section_start:1716381826:step_script\r\x1b[0K\
            \x1b[0K\x1b[36;1mExecuting \"step_script\"\x1b[0;m\n\
            2024-05-22T12:43:47.000000Z 01O 10%\r50%\r100%\n\
            2024-05-22T12:43:47.000001Z 01E error: \n\
            2024-05-22T12:43:47.000002Z 01E+no\n\
            2024-05-22T12:43:47.000003Z 01O \n\
            section_start:1716381827:my_part[collapsed=true]\r\x1b[0K\n\
            section_end:1716381827:my_part\r\x1b[0K\n\
            ERROR: Job failed: exit code 1\n";
        std::fs::write(d.join("projects_tools_2Fweb_2Fshop_jobs_52_trace"), log).unwrap();
        let c = &checks(&Value::Null, &[job(52, "lint", "failed", false)])[0];
        assert_eq!(
            lab.log(&parse(&sample()), c).unwrap(),
            "Running on a runner\n== Executing \"step_script\"\n100%\nerror:no\n\n\
             == my_part\nERROR: Job failed: exit code 1\n"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn what_stands_before_the_merge() {
        let of = |detailed: &str, old: &str| {
            can_merge(&json!({"detailed_merge_status": detailed, "merge_status": old}))
        };
        assert_eq!(of("mergeable", "can_be_merged"), Merge::Clean);
        assert_eq!(of("need_rebase", "can_be_merged"), Merge::Behind);
        assert_eq!(of("conflict", "cannot_be_merged"), Merge::Conflicts);
        assert_eq!(of("checking", "checking"), Merge::Unknown);
        assert_eq!(of("not_approved", "can_be_merged"), Merge::Blocked);
        // Before GitLab 15.6.
        assert_eq!(of("", "can_be_merged"), Merge::Clean);
        assert_eq!(of("", "unchecked"), Merge::Unknown);
        let ways = |method: &str, squash: &str| {
            rules(&json!({"merge_method": method, "squash_option": squash})).methods
        };
        assert_eq!(ways("merge", "default_off"), ["merge", "squash"]);
        assert_eq!(ways("ff", "never"), ["ff"]);
        assert_eq!(ways("rebase_merge", "default_on"), ["squash", "linear"]);
        assert_eq!(ways("ff", "always"), ["squash"]);
    }

    #[test]
    fn addresses() {
        let of = |u: &str| address(u).map(|(h, p, n)| format!("{h} {p} {n}"));
        assert_eq!(
            of(&format!("{URL}/diffs#note_3")).unwrap(),
            "gitlab.com tools/web/shop 12"
        );
        for no in [
            "https://gitlab.com/ana/shop/-/merge_requests/new?x=1",
            "https://gitlab.com/ana/shop/-/issues/3",
            "https://github.com/ana/shop/pull/3",
            "https://gitlab.com/-/merge_requests/3",
        ] {
            assert_eq!(of(no), None, "{no}");
        }
        assert_eq!(encode("a b/ü"), "a%20b%2F%C3%BC");
    }
}
