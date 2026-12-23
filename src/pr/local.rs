//! The checkout beside a pull request: its branch, what isn't committed or
//! on GitHub yet, and what a new pull request would bring.

use super::gh::Pr;
use super::hub::{self, Service};
use super::prompt::Branch;
use crate::gitreview::{Sync, SyncPlan};
use crate::review::repo::{git, line};
use std::path::{Path, PathBuf};

/// Where a pull request's branch is, as this folder reaches it.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// A remote's name or an address.
    pub remote: String,
    /// `refs/heads/x`; `refs/pull/3/head` can only be read.
    pub what: String,
}

impl Place {
    /// The branch commits can be pushed to.
    pub fn branch(&self) -> Option<&str> {
        self.what.strip_prefix("refs/heads/")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Local {
    /// None: no branch is checked out.
    pub branch: Option<String>,
    /// Files with changes that aren't committed.
    pub dirty: usize,
    /// Commits here that GitHub doesn't have.
    pub ahead: usize,
    /// GitHub has commits that aren't here.
    pub newer: bool,
    /// GitHub has the branch.
    pub pushed: bool,
    /// The pull request's branch, when it is the one checked out here.
    pub place: Option<Place>,
}

/// Host (with a web server's port) and path of a remote's address; None for
/// a folder.
fn parts(url: &str) -> Option<(&str, &str)> {
    let url = url.trim().trim_end_matches('/');
    if url.starts_with(['/', '.', '~']) || url.starts_with("file:") {
        return None;
    }
    let (host, path) = match url.split_once("://") {
        Some((scheme, rest)) => {
            let (host, path) = rest.split_once('/')?;
            let host = host.rsplit('@').next()?;
            match scheme {
                "http" | "https" => (host, path),
                // SSH has a port of its own.
                _ => (host.split(':').next()?, path),
            }
        }
        // `git@github.com:ana/shop`; without a colon it's a folder.
        None => match url.split_once(':') {
            Some((host, path)) if !host.contains('/') => (host.rsplit('@').next()?, path),
            _ => ("", url),
        },
    };
    Some((host, path.trim_matches('/').trim_end_matches(".git")))
}

/// Who has the repository at a remote's address, and its name; None for a
/// folder. On GitLab the owner may be a group in a group: `tools/web`.
pub fn repo_of(url: &str) -> Option<(&str, &str)> {
    let (owner, name) = parts(url)?.1.rsplit_once('/')?;
    let part = |p: &str| {
        let fits = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
        !p.is_empty() && p.bytes().all(fits)
    };
    (!name.is_empty() && owner.split('/').all(part)).then_some((owner, name))
}

/// The host at a remote's address, or its name in ~/.ssh/config.
pub fn host_of(url: &str) -> Option<String> {
    let (host, _) = parts(url)?;
    (!host.is_empty()).then(|| host.to_lowercase())
}

/// `OWNER/REPO` at a remote's address.
pub fn path_of(url: &str) -> Option<String> {
    repo_of(url).map(|(owner, name)| format!("{owner}/{name}"))
}

/// The page of the repository at a remote's address.
pub fn page_of(url: &str) -> Option<String> {
    let (owner, name) = repo_of(url)?;
    let (host, _) = parts(url)?;
    host.contains('.')
        .then(|| format!("https://{host}/{owner}/{name}"))
}

/// Whether the address is `repo`'s (OWNER/REPO). Only the owner counts: a
/// renamed repository keeps its old addresses.
fn is_of(url: &str, repo: &str) -> bool {
    let owner = repo.rsplit_once('/').map_or("", |(owner, _)| owner);
    // A folder doesn't say whose it is.
    !owner.is_empty() && repo_of(url).is_none_or(|(o, _)| o.eq_ignore_ascii_case(owner))
}

/// The number in `refs/pull/3/head`, GitLab's `refs/merge-requests/3/head`.
pub fn read_only(what: &str) -> Option<u64> {
    ["refs/pull/", "refs/merge-requests/"]
        .iter()
        .find_map(|p| what.strip_prefix(p)?.strip_suffix("/head")?.parse().ok())
}

/// Where `branch` comes from, if that is the pull request's branch: the
/// same name alone says nothing, forks have a `main` too.
fn place(root: &Path, branch: &str, pr: &Pr) -> Option<Place> {
    let conf = |k: &str| line(root, &["config", "--get", &format!("branch.{branch}.{k}")]);
    let address = |r: &str| line(root, &["remote", "get-url", "--push", r]);
    let theirs = format!("refs/heads/{}", pr.head);
    let remote = conf("pushRemote").or_else(|| conf("remote"));
    if let (Some(remote), Some(what)) = (remote.filter(|r| r != "."), conf("merge")) {
        let url = address(&remote).unwrap_or_else(|| remote.clone());
        // `gh pr checkout` of a fork that lets nobody else push; `glab mr
        // checkout` of one that can't be reached.
        let reads = read_only(&what) == Some(pr.number);
        if reads || what == theirs && is_of(&url, &pr.from) {
            return Some(Place { remote, what });
        }
    }
    (branch == pr.head && is_of(&address("origin")?, &pr.from)).then(|| Place {
        remote: "origin".into(),
        what: theirs,
    })
}

/// Without a pull request the branch is compared with what origin had last.
pub fn look(root: &Path, pr: Option<&Pr>) -> Local {
    let branch = line(root, &["symbolic-ref", "--short", "-q", "HEAD"]);
    let there = pr.map(|p| p.commit.as_str());
    let dirty = git(root, &["status", "--porcelain"], None)
        .map(|o| o.split(|b| *b == b'\n').filter(|l| !l.is_empty()).count())
        .unwrap_or(0);
    let mut out = Local {
        place: pr.and_then(|p| place(root, branch.as_deref()?, p)),
        branch,
        dirty,
        ..Local::default()
    };
    let known = |r: &str| {
        let name = format!("{r}^{{commit}}");
        git(root, &["rev-parse", "--verify", "--quiet", &name], None).is_ok()
    };
    let last = match (pr, &out.place, &out.branch) {
        (None, _, Some(b)) => Some(("origin", b.as_str())),
        (Some(_), Some(p), _) => p.branch().map(|b| (p.remote.as_str(), b)),
        _ => None,
    }
    .map(|(remote, b)| format!("refs/remotes/{remote}/{b}"))
    .filter(|r| known(r));
    out.pushed = there.is_some() || last.is_some();
    let mut with = there.map(String::from).or(last.clone());
    if let Some(t) = there.filter(|t| !known(t)) {
        // Somebody pushed since the last fetch.
        out.newer = true;
        with = last.filter(|l| line(root, &["rev-parse", l]).is_some_and(|c| c != t));
    }
    if let Some(w) = with {
        let range = format!("{w}...HEAD");
        let counts = line(root, &["rev-list", "--left-right", "--count", &range]);
        if let Some((there, here)) = counts.as_deref().and_then(|c| c.split_once('\t')) {
            out.newer |= there != "0";
            out.ahead = here.parse().unwrap_or(0);
        }
    }
    out
}

/// Where a pull request's branch came from, when that isn't origin's branch
/// of its name: `gh pr checkout` writes it into the branch's settings.
pub fn elsewhere(root: &Path) -> Option<Place> {
    let branch = line(root, &["symbolic-ref", "--short", "-q", "HEAD"])?;
    let conf = |k: &str| line(root, &["config", "--get", &format!("branch.{branch}.{k}")]);
    let remote = conf("pushRemote").or_else(|| conf("remote"))?;
    let what = conf("merge")?;
    let named = line(root, &["remote", "get-url", &remote]).is_some();
    (super::source::pull_of(root, &branch).is_some() || !named && remote != ".")
        .then_some(Place { remote, what })
}

/// Pull and Push for the branch that is checked out: origin's branch of its
/// name, or where its pull request came from.
pub fn sync(root: &Path, action: Sync) -> Result<SyncPlan, String> {
    match elsewhere(root).filter(|_| action != Sync::Fetch) {
        Some(p) => at(root, action, &p),
        None => SyncPlan::prepare(root, action),
    }
}

pub fn at(root: &Path, action: Sync, p: &Place) -> Result<SyncPlan, String> {
    if action == Sync::Push && p.branch().is_none() {
        return Err("Its fork lets nobody else push".into());
    }
    SyncPlan::prepare_at(root, action, Some((&p.remote, &p.what)))
}

/// The branch as origin has it, else the one here.
fn reference(root: &Path, base: &str) -> Result<String, String> {
    // A name, never an option or a range.
    if base.is_empty() || base.starts_with('-') || base.contains("..") {
        return Err(format!("{base}: not a branch"));
    }
    [format!("refs/remotes/origin/{base}"), base.to_string()]
        .into_iter()
        .find(|r| {
            let name = format!("{r}^{{commit}}");
            git(root, &["rev-parse", "--verify", "--quiet", &name], None).is_ok()
        })
        .ok_or_else(|| format!("There is no branch {base}"))
}

/// Subjects of the commits `base` doesn't have, newest first.
pub fn commits(root: &Path, base: &str) -> Result<Vec<String>, String> {
    let range = format!("{}..HEAD", reference(root, base)?);
    let out = git(
        root,
        &["log", "--no-merges", "--format=%h %s", &range],
        None,
    )?;
    let text = String::from_utf8_lossy(&out);
    Ok(text.lines().map(String::from).collect())
}

/// `branch`, or `owner:branch` when origin is a fork of `repo`.
pub fn head_ref(origin: &str, repo: &str, branch: &str) -> String {
    match repo_of(origin) {
        Some((owner, _)) if !repo.is_empty() && !is_of(origin, repo) => {
            format!("{owner}:{branch}")
        }
        _ => branch.to_string(),
    }
}

/// Remembers where a branch was pushed, unless it follows one already.
pub fn follow(root: &Path, branch: &str) {
    let merge = format!("branch.{branch}.merge");
    if line(root, &["config", "--get", &merge]).is_none() {
        let to = format!("--set-upstream-to=origin/{branch}");
        // Only a comfort: the push itself worked.
        let _ = git(root, &["branch", &to, branch], None);
    }
}

pub fn origin(root: &Path) -> String {
    line(root, &["remote", "get-url", "--push", "origin"]).unwrap_or_default()
}

/// The repository a pull request of a chat in `dir` is about: in a folder
/// with several the one that has its address, else `dir`.
pub fn home(dir: &Path, pull: &crate::chat::pulls::Pull) -> PathBuf {
    use crate::chat::pulls::Pull;
    let fits = |r: &PathBuf| match pull {
        Pull::Pushed { to, .. } => is_remote(r, to),
        Pull::Opened(url) => {
            let page = url.split("/pull/").next().unwrap_or_default();
            let page = page.split("/-/").next().unwrap_or_default();
            let all = git(r, &["remote", "-v"], None).unwrap_or_default();
            let all = String::from_utf8_lossy(&all);
            let mut urls = all.lines().filter_map(|l| l.split_whitespace().nth(1));
            // A server of its own may do without https.
            let bare = |p: &str| p.split_once("://").map(|(_, p)| p.to_lowercase());
            urls.any(|u| page_of(u).is_some_and(|p| bare(&p) == bare(page)))
        }
    };
    let repos = crate::taskfolder::repos(dir);
    let mut there = repos.iter().map(|r| dir.join(r));
    there.find(fits).unwrap_or_else(|| dir.into())
}

/// Whether a push to `address`, as Git printed it, went to one of the
/// remotes here.
pub fn is_remote(root: &Path, address: &str) -> bool {
    let all = git(root, &["remote", "-v"], None).unwrap_or_default();
    let all = String::from_utf8_lossy(&all);
    all.lines()
        .filter_map(|l| l.strip_suffix(" (push)")?.split_once('\t'))
        .any(|(_, url)| without_login(url) == without_login(address))
}

/// Git leaves the login out where it prints an address:
/// `git@github.com:ana/shop` → `github.com:ana/shop`.
fn without_login(url: &str) -> String {
    let (scheme, rest) = match url.split_once("://") {
        Some((s, rest)) => (format!("{s}://"), rest),
        None => (String::new(), url),
    };
    let host = rest.find(['/', ':']).unwrap_or(rest.len());
    // A password may hold a ':'; a folder's name may hold an '@'.
    let end = if scheme.is_empty() {
        host
    } else {
        rest.find('/').unwrap_or(rest.len())
    };
    match rest[..end].rfind('@') {
        Some(at) => format!("{scheme}{}", &rest[at + 1..]),
        None => url.to_string(),
    }
}

/// The repository's form for a pull request: GitHub's places for it, or
/// GitLab's (doc/user/project/description_templates.md, "default.md" in any
/// case).
fn template(root: &Path) -> String {
    const HUB: [&str; 2] = ["pull_request_template.md", "pull_request_template.txt"];
    let hub = [".github", "", "docs"].map(|d| (d, &HUB[..]));
    let lab = [(".gitlab/merge_request_templates", &["default.md"][..])];
    let places = match hub::guess(root) {
        Service::GitHub => &hub[..],
        Service::GitLab => &lab[..],
    };
    places
        .iter()
        .filter_map(|(d, names)| Some((std::fs::read_dir(root.join(d)).ok()?, names)))
        .flat_map(|(dir, names)| dir.flatten().map(move |e| (e, names)))
        .find(|(e, names)| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            names.contains(&&*name)
        })
        .map(|(e, _)| e)
        .and_then(|e| std::fs::read_to_string(e.path()).ok())
        .unwrap_or_default()
}

/// A first title and description: the only commit's words, else the
/// branch's name and the repository's form.
pub fn first_words(root: &Path, base: &str, branch: &str) -> (String, String) {
    let form = template(root);
    let range = match reference(root, base) {
        Ok(r) => format!("{r}..HEAD"),
        Err(_) => return (from_branch(branch), form),
    };
    let one = |f: &str| {
        let format = format!("--format={f}");
        git(root, &["log", "--no-merges", "-z", &format, &range], None)
            .map(|o| String::from_utf8_lossy(&o).into_owned())
            .unwrap_or_default()
    };
    let subjects = one("%s");
    let mut each = subjects.split('\0').filter(|s| !s.trim().is_empty());
    match (each.next(), each.next()) {
        (Some(s), None) => {
            let body = one("%b").trim_matches(['\0', '\n', ' ']).to_string();
            (
                s.trim().to_string(),
                if form.is_empty() { body } else { form },
            )
        }
        _ => (from_branch(branch), form),
    }
}

/// `feat/fold-the_sidebar` → "Fold the sidebar".
fn from_branch(branch: &str) -> String {
    let name = branch.rsplit('/').next().unwrap_or(branch);
    let words = name.replace(['-', '_'], " ");
    let mut it = words.trim().chars();
    it.next()
        .map(|c| c.to_uppercase().collect::<String>() + it.as_str())
        .unwrap_or_default()
}

/// What an agent writes the title and the description from.
pub fn changes(root: &Path, base: &str, head: &str) -> Result<Branch, String> {
    let from = reference(root, base)?;
    let text =
        |args: &[&str]| git(root, args, None).map(|o| String::from_utf8_lossy(&o).into_owned());
    let commits = text(&[
        "log",
        "--no-merges",
        "--format=%h %s%n%b",
        &format!("{from}..HEAD"),
    ])?;
    if commits.trim().is_empty() {
        return Err(format!("{head} has no commits that {base} doesn't have"));
    }
    let range = format!("{from}...HEAD");
    Ok(Branch {
        service: hub::guess(root),
        head: head.into(),
        base: base.into(),
        commits,
        stat: text(&["diff", "--stat", &range])?,
        diff: text(&[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            &range,
        ])?,
        template: template(root),
        ..Branch::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::repo::tests::{Temp, commit, repo, write};

    fn run(t: &Temp, args: &[&str]) {
        git(&t.0, args, None).unwrap();
    }

    #[test]
    fn a_pull_request_in_a_folder_with_several_repositories() {
        use crate::chat::pulls::Pull;
        use crate::taskfolder::tests::{acme, git};
        let (_t, a) = acme("pulls");
        for (r, url) in [
            ("api", "git@github.com:ana/api.git"),
            ("tools", "https://github.com/ana/tools"),
        ] {
            git(&a.join(r), &["remote", "add", "origin", url]);
        }
        let of = |pull| home(&a, &pull);
        let opened = |r: &str| Pull::Opened(format!("https://github.com/ana/{r}/pull/7"));
        assert_eq!(of(opened("api")), a.join("api"));
        assert_eq!(of(opened("tools")), a.join("tools"));
        assert_eq!(of(opened("other")), a);
        let (to, branch) = ("https://github.com/ana/tools".into(), "x".into());
        assert_eq!(of(Pull::Pushed { to, branch }), a.join("tools"));
        // In a repository it's that one.
        assert_eq!(home(&a.join("api"), &opened("tools")), a.join("api"));
    }

    #[test]
    fn a_repository_has_a_page() {
        let page = |url: &str| page_of(url).unwrap_or_default();
        for url in [
            "git@github.com:ana/shop.git",
            "ssh://git@github.com/ana/shop.git",
            "ssh://git@github.com:22/ana/shop",
            "https://ana:token@github.com/ana/shop.git/",
        ] {
            assert_eq!(page(url), "https://github.com/ana/shop", "{url}");
        }
        assert_eq!(
            page("https://git.example.com:8443/ana/shop"),
            "https://git.example.com:8443/ana/shop"
        );
        // A folder, a host of ~/.ssh/config.
        for url in ["/srv/ana/shop.git", "../hub.git", "work:ana/shop.git", ""] {
            assert_eq!(page(url), "", "{url}");
        }
    }

    #[test]
    fn groups_in_groups() {
        for url in [
            "git@gitlab.com:tools/web/shop.git",
            "ssh://git@gitlab.com:2222/tools/web/shop.git",
            "https://oauth2:token@gitlab.com/tools/web/shop/",
        ] {
            assert_eq!(repo_of(url), Some(("tools/web", "shop")), "{url}");
            assert_eq!(host_of(url).as_deref(), Some("gitlab.com"), "{url}");
            let page = "https://gitlab.com/tools/web/shop";
            assert_eq!(page_of(url).as_deref(), Some(page), "{url}");
        }
        assert_eq!(path_of("work:a.b/shop.git").as_deref(), Some("a.b/shop"));
        assert_eq!(host_of("Work:a.b/shop.git").as_deref(), Some("work"));
        for url in ["https://github.com/shop", "/srv/ana/shop", "", "a/b"] {
            assert_eq!(host_of(url).filter(|_| repo_of(url).is_some()), None);
        }
        // The same name in another group is another repository.
        assert!(is_of("git@gitlab.com:tools/web/shop.git", "tools/web/shop"));
        assert!(!is_of(
            "git@gitlab.com:tools/app/shop.git",
            "tools/web/shop"
        ));
        let head = head_ref("git@gitlab.com:ana/shop.git", "tools/web/shop", "x");
        assert_eq!(head, "ana:x");
    }

    #[test]
    fn gitlab_has_its_own_form_and_refs() {
        let t = branch("mr-words");
        run(
            &t,
            &["remote", "add", "origin", "git@gitlab.com:ana/shop.git"],
        );
        write(&t, ".github/pull_request_template.md", "## Hub\n");
        assert_eq!(template(&t.0), "");
        write(&t, ".gitlab/merge_request_templates/Default.md", "## Lab\n");
        assert_eq!(template(&t.0), "## Lab\n");
        let conf = |k: &str, v: &str| run(&t, &["config", &format!("branch.mr-3.{k}"), v]);
        conf("remote", "origin");
        conf("merge", "refs/merge-requests/3/head");
        let p = super::place(&t.0, "mr-3", &pull("bob/shop", "main", "")).unwrap();
        assert_eq!(p.branch(), None);
    }

    #[test]
    fn a_remote_is_known_by_what_git_prints() {
        let t = repo("remotes");
        run(
            &t,
            &["remote", "add", "origin", "git@github.com:ana/shop.git"],
        );
        run(
            &t,
            &[
                "remote",
                "add",
                "fork",
                "https://bob:pa:ss@example.com/bob/shop",
            ],
        );
        run(&t, &["remote", "add", "disk", "/srv/a@b/shop.git"]);
        for (address, here) in [
            ("github.com:ana/shop.git", true),
            ("https://example.com/bob/shop", true),
            ("/srv/a@b/shop.git", true),
            ("github.com:ana/other.git", false),
            ("b/shop.git", false),
            ("", false),
        ] {
            assert_eq!(is_remote(&t.0, address), here, "{address}");
        }
    }

    /// `main` with a commit, on `feat/two-words` with another one.
    fn branch(name: &str) -> Temp {
        let t = repo(name);
        write(&t, "a.txt", "one\n");
        commit(&t);
        run(&t, &["switch", "-q", "-c", "feat/two-words"]);
        write(&t, "a.txt", "one\ntwo\n");
        run(
            &t,
            &["commit", "-q", "-am", "Add two\n\nBecause one is few"],
        );
        t
    }

    fn head(t: &Temp, r: &str) -> String {
        line(&t.0, &["rev-parse", r]).unwrap()
    }

    /// #3 of acme/app, from a branch in `from`.
    fn pull(from: &str, branch: &str, commit: &str) -> Pr {
        Pr {
            number: 3,
            from: from.into(),
            head: branch.into(),
            commit: commit.into(),
            ..Pr::default()
        }
    }

    #[test]
    fn says_what_github_does_not_have() {
        let t = branch("pr-local");
        run(
            &t,
            &["remote", "add", "origin", "https://github.com/acme/app"],
        );
        let l = look(&t.0, None);
        let at = |commit: &str| pull("acme/app", "feat/two-words", commit);
        assert_eq!(l.branch.as_deref(), Some("feat/two-words"));
        assert_eq!((l.pushed, l.ahead, l.newer, l.dirty), (false, 0, false, 0));
        // Pushed, then one commit and one file more.
        let there = head(&t, "HEAD");
        run(
            &t,
            &["update-ref", "refs/remotes/origin/feat/two-words", &there],
        );
        write(&t, "b.txt", "x\n");
        commit(&t);
        write(&t, "c.txt", "x\n");
        let l = look(&t.0, None);
        assert_eq!((l.pushed, l.ahead, l.newer, l.dirty), (true, 1, false, 1));
        let with = look(&t.0, Some(&at(&there)));
        assert_eq!(with.place.as_ref().unwrap().remote, "origin");
        assert_eq!(
            Local {
                place: None,
                ..with
            },
            l
        );
        // Someone else pushed a commit that was never fetched.
        let l = look(&t.0, Some(&at("1111111111111111111111111111111111111111")));
        assert_eq!((l.ahead, l.newer), (1, true));
        // GitHub is ahead of a checkout that was reset.
        let now = head(&t, "HEAD");
        run(&t, &["reset", "-q", "--hard", &there]);
        let l = look(&t.0, Some(&at(&now)));
        assert_eq!((l.ahead, l.newer), (0, true));
        run(&t, &["checkout", "-q", "--detach"]);
        assert_eq!(look(&t.0, None).branch, None);
    }

    #[test]
    fn a_branch_of_the_same_name_is_not_the_pull_requests() {
        let t = branch("pr-place");
        run(
            &t,
            &["remote", "add", "origin", "git@github.com:acme/app.git"],
        );
        let place = |b: &str, p: &Pr| super::place(&t.0, b, p).map(|p| (p.remote, p.what));
        let is = |r: &str, w: &str| Some((r.to_string(), w.to_string()));
        let ours = pull("Acme/app", "feat/two-words", "");
        let theirs = pull("ana/app", "main", "");
        let there = is("origin", "refs/heads/feat/two-words");
        assert_eq!(place("feat/two-words", &ours), there);
        assert_eq!(place("main", &ours), None);
        // Every fork has a `main`.
        assert_eq!(place("main", &theirs), None);
        // Made from origin/main, so it follows that: never pushed there.
        let conf = |b: &str, remote: &str, merge: &str| {
            run(&t, &["config", &format!("branch.{b}.remote"), remote]);
            run(&t, &["config", &format!("branch.{b}.merge"), merge]);
        };
        conf("feat/two-words", "origin", "refs/heads/main");
        assert_eq!(place("feat/two-words", &ours), there);
        conf("main", "origin", "refs/heads/main");
        assert_eq!(place("main", &theirs), None);
        // What `gh pr checkout` writes down.
        let fork = "https://github.com/ana/app.git";
        conf("pr-3", fork, "refs/heads/main");
        assert_eq!(place("pr-3", &theirs), is(fork, "refs/heads/main"));
        conf("pr-3", "origin", "refs/pull/3/head");
        let p = super::place(&t.0, "pr-3", &theirs).unwrap();
        assert_eq!((&*p.what, p.branch()), ("refs/pull/3/head", None));
        let other = Pr {
            number: 4,
            ..theirs
        };
        assert_eq!(place("pr-3", &other), None);
    }

    #[test]
    fn a_new_one_starts_with_words() {
        let t = branch("pr-words");
        let words = |t: &Temp| first_words(&t.0, "main", "feat/two-words");
        assert_eq!(words(&t), ("Add two".into(), "Because one is few".into()));
        assert_eq!(commits(&t.0, "main").unwrap().len(), 1);
        // The repository's own form comes before the commit's body.
        write(&t, ".github/Pull_Request_Template.md", "## What\n");
        assert_eq!(words(&t), ("Add two".into(), "## What\n".into()));
        commit(&t);
        assert_eq!(words(&t), ("Two words".into(), "## What\n".into()));
        let b = changes(&t.0, "main", "feat/two-words").unwrap();
        assert!(b.commits.contains("Because one is few"), "{}", b.commits);
        assert!(b.stat.contains("a.txt") && b.diff.contains("+two"));
        assert_eq!(b.template, "## What\n");
        assert!(changes(&t.0, "feat/two-words", "x").is_err());
        assert!(commits(&t.0, "nowhere").is_err());
        assert!(commits(&t.0, "--all").is_err());
    }

    #[test]
    fn forks_name_their_owner() {
        let f = |origin| head_ref(origin, "Acme/app", "x");
        assert_eq!(f("git@github.com:acme/app.git"), "x");
        assert_eq!(f("https://github.com/Acme/app"), "x");
        assert_eq!(f("ssh://git@github.com/me/app.git"), "me:x");
        assert_eq!(f("https://github.com/me/app/"), "me:x");
        assert_eq!(f(""), "x");
        assert_eq!(f("../app.git"), "x");
    }
}
