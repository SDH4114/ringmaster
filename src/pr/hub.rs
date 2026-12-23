//! GitHub or GitLab: which one a repository is on, what they are called
//! there, and what both can be asked (`gh.rs`, `glab.rs`).

use super::gh::{Check, Gh, Issue, Listed, New, Past, Pr, Rules};
use super::glab::Glab;
use super::local;
use crate::review::repo::git;
use serde::Serialize;
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    #[default]
    GitHub,
    GitLab,
}

impl Service {
    fn or<T>(self, hub: T, lab: T) -> T {
        match self {
            Service::GitHub => hub,
            Service::GitLab => lab,
        }
    }

    pub fn name(self) -> &'static str {
        self.or("GitHub", "GitLab")
    }

    /// What it calls a branch that asks to be merged.
    pub fn request(self) -> &'static str {
        self.or("pull request", "merge request")
    }

    /// The same at the start of a line.
    pub fn title(self) -> &'static str {
        self.or("Pull request", "Merge request")
    }

    /// The same as a title of its own.
    pub fn heading(self) -> &'static str {
        self.or("Pull Request", "Merge Request")
    }

    /// Stands before such a request's number; an issue has a `#` on both.
    pub fn mark(self) -> char {
        self.or('#', '!')
    }

    /// Its command line tool.
    pub fn program(self) -> &'static str {
        self.or("gh", "glab")
    }

    /// "#12", on GitLab "!12".
    pub fn numbered(self, n: impl std::fmt::Display) -> String {
        format!("{}{n}", self.mark())
    }

    /// Whose page this is: all of GitLab's about a project have a `/-/`.
    pub fn of_page(url: &str) -> Service {
        match url.starts_with("http") && url.contains("/-/") {
            true => Service::GitLab,
            false => Service::GitHub,
        }
    }
}

/// What a number stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Issue,
    Request,
}

/// A service as the person's own tool reaches it, for one repository. What
/// the calls do is told where they are written: `Gh`, `Glab`.
pub trait Hub: Send + Sync {
    fn service(&self) -> Service;
    /// The same in another checkout.
    fn at(&self, root: &Path) -> Box<dyn Hub>;
    fn view(&self, which: Option<&str>) -> Result<Option<Pr>, String>;
    fn brief(&self, which: Option<&str>) -> Result<Option<Pr>, String>;
    fn pulls(&self) -> Result<Vec<Listed>, String>;
    fn issues(&self) -> Result<Vec<Listed>, String>;
    fn past(&self) -> Result<Vec<Past>, String>;
    /// `kind`: None when only a number was typed.
    fn numbered(&self, n: u64, kind: Option<Kind>) -> Result<Listed, String>;
    fn issue(&self, n: u64) -> Result<Issue, String>;
    fn checkout(&self, n: u64, branch: &str) -> Result<(), String>;
    fn log(&self, pr: &Pr, c: &Check) -> Result<String, String>;
    fn rules(&self) -> Result<Rules, String>;
    fn rerun(&self, pr: &Pr) -> Result<(), String>;
    fn ready(&self, pr: &Pr, ready: bool) -> Result<(), String>;
    fn update(&self, pr: &Pr) -> Result<(), String>;
    fn merge(&self, pr: &Pr, method: &str, when_green: bool) -> Result<(), String>;
    fn resolve(&self, pr: &Pr, thread: &str, done: bool) -> Result<(), String>;
    fn create(&self, n: &New) -> Result<String, String>;
}

impl Hub for Gh {
    fn service(&self) -> Service {
        Service::GitHub
    }
    fn at(&self, root: &Path) -> Box<dyn Hub> {
        Box::new(self.within(root))
    }
    fn view(&self, which: Option<&str>) -> Result<Option<Pr>, String> {
        self.view(which)
    }
    fn brief(&self, which: Option<&str>) -> Result<Option<Pr>, String> {
        self.brief(which)
    }
    fn pulls(&self) -> Result<Vec<Listed>, String> {
        self.pulls()
    }
    fn issues(&self) -> Result<Vec<Listed>, String> {
        self.issues()
    }
    fn past(&self) -> Result<Vec<Past>, String> {
        self.past()
    }
    fn numbered(&self, n: u64, _: Option<Kind>) -> Result<Listed, String> {
        // One count for both: GitHub knows which it is.
        self.numbered(n)
    }
    fn issue(&self, n: u64) -> Result<Issue, String> {
        self.issue(n)
    }
    fn checkout(&self, n: u64, branch: &str) -> Result<(), String> {
        self.checkout(n, branch)
    }
    fn log(&self, pr: &Pr, c: &Check) -> Result<String, String> {
        self.log(pr, c)
    }
    fn rules(&self) -> Result<Rules, String> {
        self.rules()
    }
    fn rerun(&self, pr: &Pr) -> Result<(), String> {
        self.rerun(pr)
    }
    fn ready(&self, pr: &Pr, ready: bool) -> Result<(), String> {
        self.ready(pr, ready)
    }
    fn update(&self, pr: &Pr) -> Result<(), String> {
        self.update(pr)
    }
    fn merge(&self, pr: &Pr, method: &str, when_green: bool) -> Result<(), String> {
        self.merge(pr, method, when_green)
    }
    fn resolve(&self, pr: &Pr, thread: &str, done: bool) -> Result<(), String> {
        self.resolve(pr, thread, done)
    }
    fn create(&self, n: &New) -> Result<String, String> {
        self.create(n)
    }
}

// ── Running their tools ─────────────────────────────────────────────────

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

/// Runs a tool in a folder to its end.
pub fn run(
    program: &Path,
    root: &Path,
    env: &[(&str, &str)],
    args: &[&str],
    input: &str,
) -> std::io::Result<Output> {
    let start = |path: Option<&str>| -> std::io::Result<Child> {
        let mut c = Command::new(program);
        c.args(args)
            .current_dir(root)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(p) = path {
            c.env("PATH", p);
        }
        c.spawn()
    };
    let mut child = match start(None) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => start(login_path()),
        r => r,
    }?;
    if let Some(mut pipe) = child.stdin.take() {
        let _ = pipe.write_all(input.as_bytes());
    }
    child.wait_with_output()
}

// ── Which one ───────────────────────────────────────────────────────────

/// The setting `gitlab_hosts`.
fn listed_hosts() -> Vec<String> {
    match cfg!(test) {
        // Never the person's own settings.
        true => Vec::new(),
        false => std::fs::read_to_string(crate::config::config_dir().join("config.toml"))
            .ok()
            .and_then(|t| toml::from_str::<crate::config::Config>(&t).ok())
            .map(|c| c.gitlab_hosts)
            .unwrap_or_default(),
    }
}

/// `h` is this host or one under it (`altssh.gitlab.com`); SSH and the web
/// have ports of their own.
fn under(h: &str, host: &str) -> bool {
    let bare = |h: &str| h.trim().split(':').next().unwrap_or("").to_lowercase();
    let (h, host) = (bare(h), bare(host));
    let above = h.strip_suffix(&*host).filter(|_| !host.is_empty());
    above.is_some_and(|a| a.is_empty() || a.ends_with('.'))
}

/// What a host is known as, without asking anybody.
fn by_name(host: &str, gitlab: &[String]) -> Option<Service> {
    if under(host, "github.com") || under(host, "ghe.com") {
        Some(Service::GitHub)
    } else if under(host, "gitlab.com") || gitlab.iter().any(|h| under(host, h)) {
        Some(Service::GitLab)
    } else {
        None
    }
}

/// The host GitLab answers at: Git may use another one for SSH.
fn web_host(host: &str, gitlab: &[String]) -> String {
    let known = gitlab.iter().map(|h| h.trim());
    let main = known.chain(["gitlab.com"]).find(|h| under(host, h));
    let host = main.unwrap_or(host).to_lowercase();
    // A name out of ~/.ssh/config, as `gitlab` or `gitlab-work`.
    match host.contains('.') {
        true => host,
        false => "gitlab.com".into(),
    }
}

/// A last guess, for a host nobody is signed in to.
fn by_looks(host: &str) -> Service {
    match host.split('.').any(|p| p.starts_with("gitlab")) {
        true => Service::GitLab,
        false => Service::GitHub,
    }
}

/// A tool's answer to `auth status --hostname`: it has that host, even if
/// the sign-in is out of date.
fn is_known(program: Service, out: &std::io::Result<Output>) -> bool {
    let Ok(out) = out else { return false };
    let said = [&out.stdout[..], &out.stderr[..]].concat();
    let said = String::from_utf8_lossy(&said);
    out.status.success()
        || match program {
            Service::GitHub => said.contains("Failed to log in"),
            // internal/commands/auth/status/status.go says "could not
            // authenticate" for a host it has, "has not been
            // authenticated" for one it hasn't.
            Service::GitLab => said.contains("could not authenticate"),
        }
}

/// Asks a tool whether it has this host. For another one it only looks into
/// its settings.
fn signed_in(s: Service, host: &str) -> bool {
    let args = ["auth", "status", "--hostname", host];
    let env = [("NO_COLOR", "1")];
    let out = run(
        Path::new(s.program()),
        &std::env::temp_dir(),
        &env,
        &args,
        "",
    );
    is_known(s, &out)
}

/// Which service is at a host with a name of its own. `ask` runs a tool's
/// `auth status`.
fn find_out(host: &str, ask: impl Fn(Service) -> bool) -> (Service, bool) {
    let sure = [Service::GitHub, Service::GitLab]
        .into_iter()
        .find(|s| ask(*s));
    (sure.unwrap_or_else(|| by_looks(host)), sure.is_some())
}

/// Hosts that were asked about, until when that is good.
type Hosts = HashMap<String, (Service, Option<Instant>)>;
static HOSTS: LazyLock<Mutex<Hosts>> = LazyLock::new(Default::default);
/// Somebody may sign in any moment.
const UNSURE: Duration = Duration::from_secs(60);

fn remembered(host: &str, old: bool) -> Option<Service> {
    let hosts = HOSTS.lock().ok()?;
    let (s, until) = hosts.get(host)?;
    (old || until.is_none_or(|u| Instant::now() < u)).then_some(*s)
}

/// The service at a host. Slow for one with a name of its own: `gh` and
/// `glab` are asked whether they are signed in to it.
fn service_at(host: &str, gitlab: &[String]) -> Service {
    // A name out of ~/.ssh/config says nothing; it was GitHub's before.
    if !host.contains('.') && by_name(host, gitlab).is_none() {
        return by_looks(host);
    }
    if let Some(s) = by_name(host, gitlab).or_else(|| remembered(host, false)) {
        return s;
    }
    let (s, sure) = find_out(host, |s| signed_in(s, host));
    if let Ok(mut hosts) = HOSTS.lock() {
        let until = (!sure).then(|| Instant::now() + UNSURE);
        hosts.insert(host.into(), (s, until));
    }
    s
}

/// The address of the repository's home: origin's, else the first remote's.
fn address(root: &Path) -> Option<String> {
    let origin = local::origin(root);
    if !origin.is_empty() {
        return Some(origin);
    }
    let all = git(root, &["remote", "-v"], None).ok()?;
    let all = String::from_utf8_lossy(&all);
    Some(all.lines().next()?.split_whitespace().nth(1)?.to_string())
}

/// The service as far as it is known at once: for words on the screen.
pub fn guess(root: &Path) -> Service {
    let Some(host) = address(root).and_then(|a| local::host_of(&a)) else {
        return Service::GitHub;
    };
    by_name(&host, &listed_hosts())
        .or_else(|| remembered(&host, true))
        .unwrap_or_else(|| by_looks(&host))
}

/// What reaches the service of the repository in `root`. May take a
/// while: not for the thread that draws.
pub fn of(root: &Path) -> Box<dyn Hub> {
    let gitlab = listed_hosts();
    let place = address(root).and_then(|a| Some((local::host_of(&a)?, local::path_of(&a)?)));
    match place {
        Some((host, path)) if service_at(&host, &gitlab) == Service::GitLab => {
            Box::new(Glab::new(root, &web_host(&host, &gitlab), &path))
        }
        _ => Box::new(Gh::new(root)),
    }
}

/// Whether the person has to do with this GitLab. An address may come from
/// what a program printed, and older versions of `glab` send a token out of
/// the environment to any host.
fn is_gitlab(root: &Path, host: &str, gitlab: &[String]) -> bool {
    let remote = || local::host_of(&address(root)?);
    by_name(host, gitlab) == Some(Service::GitLab)
        || remote().is_some_and(|r| web_host(&r, gitlab) == host)
        || signed_in(Service::GitLab, host)
}

/// The same for a request that may be named by its address: that one says
/// where it is.
pub fn about(root: &Path, which: Option<&str>) -> Box<dyn Hub> {
    let Some(url) = which.filter(|w| w.contains("://")) else {
        return of(root);
    };
    match super::glab::address(url) {
        Some((host, path, _)) => {
            let known = is_gitlab(root, &host, &listed_hosts());
            let mut lab = Glab::new(root, &host, &path);
            lab.stranger = !known;
            Box::new(lab)
        }
        None => Box::new(Gh::new(root)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::repo::tests::repo;

    #[test]
    fn a_host_says_whose_it_is() {
        let mine = [
            "code.example.org:8443".to_string(),
            " git.example.com ".into(),
        ];
        let of = |h: &str| by_name(h, &mine);
        for h in ["github.com", "ssh.github.com", "acme.ghe.com", "GitHub.com"] {
            assert_eq!(of(h), Some(Service::GitHub), "{h}");
        }
        for h in [
            "gitlab.com",
            "altssh.gitlab.com",
            "git.example.com",
            "ssh.git.example.com",
            "git.example.com:8443",
            "code.example.org:8443",
        ] {
            assert_eq!(of(h), Some(Service::GitLab), "{h}");
        }
        for h in ["example.com", "notgitlab.com", "gitlab.example.net", ""] {
            assert_eq!(of(h), None, "{h}");
        }
        assert_eq!(by_name("example.com", &[String::new()]), None);
        assert_eq!(web_host("altssh.gitlab.com", &mine), "gitlab.com");
        assert_eq!(web_host("ssh.git.example.com", &mine), "git.example.com");
        assert_eq!(web_host("Lab.example.net", &mine), "lab.example.net");
    }

    #[test]
    fn a_host_of_its_own_is_known_by_who_is_signed_in() {
        let signed = |s: Service| move |a: Service| a == s;
        let git = "git.example.net";
        assert_eq!(
            find_out(git, signed(Service::GitLab)),
            (Service::GitLab, true)
        );
        // Signed in to GitHub Enterprise there, whatever it's called.
        let named = "gitlab.example.net";
        assert_eq!(
            find_out(named, signed(Service::GitHub)),
            (Service::GitHub, true)
        );
        assert_eq!(find_out(named, |_| false), (Service::GitLab, false));
        assert_eq!(find_out(git, |_| false), (Service::GitHub, false));
        // What the tools say about it.
        let says = |code: i32, text: &str| {
            use std::os::unix::process::ExitStatusExt;
            Ok(Output {
                status: std::process::ExitStatus::from_raw(code << 8),
                stdout: Vec::new(),
                stderr: text.into(),
            })
        };
        let lab = |r| is_known(Service::GitLab, &r);
        assert!(lab(says(0, "")));
        assert!(lab(says(
            1,
            "x could not authenticate to one or more of the"
        )));
        assert!(!lab(says(
            1,
            "x git.example.net has not been authenticated with glab"
        )));
        assert!(!lab(Err(std::io::ErrorKind::NotFound.into())));
        let old = "X Failed to log in to git.example.net account ana (keyring)";
        assert!(is_known(Service::GitHub, &says(1, old)));
    }

    #[test]
    fn a_gitlab_is_known_before_it_is_asked() {
        let t = repo("hub-known");
        git(
            &t.0,
            &[
                "remote",
                "add",
                "origin",
                "ssh://git@git.example.net:22/a/b",
            ],
            None,
        )
        .unwrap();
        assert!(is_gitlab(&t.0, "gitlab.com", &[]));
        assert!(is_gitlab(&t.0, "git.example.net", &[]));
        assert!(is_gitlab(
            &t.0,
            "code.example.org",
            &["code.example.org".into()]
        ));
    }

    #[test]
    fn a_repository_is_where_its_remote_is() {
        let t = repo("hub-of");
        let run = |args: &[&str]| git(&t.0, args, None).unwrap();
        assert_eq!(of(&t.0).service(), Service::GitHub);
        run(&["remote", "add", "work", "git@gitlab.com:ana/tools/shop.git"]);
        assert_eq!(of(&t.0).service(), Service::GitLab);
        assert_eq!(guess(&t.0), Service::GitLab);
        // origin comes first.
        run(&["remote", "add", "origin", "https://github.com/ana/shop"]);
        assert_eq!(of(&t.0).service(), Service::GitHub);
        run(&["remote", "set-url", "origin", "lab:ana/shop.git"]);
        assert_eq!(of(&t.0).service(), Service::GitHub);
        let which = |w: &str| about(&t.0, Some(w)).service();
        let url = "https://gitlab.com/ana/tools/shop/-/merge_requests/12";
        assert_eq!(which(url), Service::GitLab);
        assert_eq!(
            which("https://github.com/ana/shop/pull/12"),
            Service::GitHub
        );
        assert_eq!(which("12"), Service::GitHub);
        run(&[
            "remote",
            "set-url",
            "origin",
            "https://gitlab.example.com/ana/shop",
        ]);
        assert_eq!(guess(&t.0), Service::GitLab);
    }
}
