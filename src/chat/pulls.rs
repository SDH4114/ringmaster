//! What a turn did to pull requests, read from its commands and what they
//! printed: the ones it opened, the branches it pushed. Pure; how they
//! stand is asked elsewhere (`pr/brief.rs`).

use super::model::{Item, Kind, ToolKind};
use crate::pr::hub::Service;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Pull {
    /// Its address, `https://github.com/ana/shop/pull/12` or
    /// `https://gitlab.com/ana/shop/-/merge_requests/12`.
    Opened(String),
    /// A branch went to a repository (its address as Git printed it): it
    /// may have a pull request.
    Pushed { to: String, branch: String },
}

/// The number in a pull request's address.
pub fn number(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or(url)
}

/// What the commands of a turn did. A turn that opened some shows only
/// those: their branches were pushed for them.
pub fn of(items: &[Item]) -> Vec<Pull> {
    let (mut opened, mut pushed) = (Vec::new(), Vec::new());
    for i in items {
        let Kind::Tool(t) = &i.kind else { continue };
        let has = |w: &str| t.target.contains(w);
        // Nearly all commands are about something else.
        let may = has("gh") && has("pr") || has("glab") && has("mr") || has("git") && has("push");
        if t.kind != ToolKind::Run || !may {
            continue;
        }
        let commands = commands(&t.target);
        let by = |s| opened_by(s, &commands, &t.output);
        for url in [by(Service::GitHub), by(Service::GitLab)].concat() {
            let p = Pull::Opened(url);
            if !opened.contains(&p) {
                opened.push(p);
            }
        }
        for p in pushed_by(&commands, &t.output) {
            if !pushed.contains(&p) {
                pushed.push(p);
            }
        }
    }
    if opened.is_empty() { pushed } else { opened }
}

/// Addresses on lines of their own in the output of `gh pr create`, `glab mr
/// create` or a push that asks GitLab to open one, unless something else in
/// the script may have printed them.
fn opened_by(on: Service, commands: &[Command], output: &str) -> Vec<String> {
    // docs.gitlab.com/topics/git/commit/#push-options-for-merge-requests
    let pushes = |c: &Command| {
        let asks = |w: &String| w.ends_with("merge_request.create");
        on == Service::GitLab
            && matches!(c.sub("git"), Some(["push", _]))
            && c.words.iter().any(asks)
    };
    let creates = |c: &Command| {
        let sub = c.sub(on.program());
        match on {
            Service::GitHub => matches!(sub, Some(["pr", "create" | "new"])),
            Service::GitLab => matches!(sub, Some(["mr", "create" | "new"])) || pushes(c),
        }
    };
    let many = commands.iter().filter(|c| creates(c)).count();
    // What only makes its arguments prints nothing: `--body "$(cat …)"`.
    let inside = |c: &Command| {
        let mut outer = c.within;
        while let Some(o) = commands.iter().find(|o| o.id == outer) {
            if creates(o) {
                return true;
            }
            outer = o.within;
        }
        false
    };
    let others = || commands.iter().filter(|c| !creates(c) && !inside(c));
    let lists = others().any(|c| {
        let sub = c.sub(on.program());
        match on {
            Service::GitHub => matches!(
                sub,
                Some(["pr", "list" | "ls" | "status"] | ["search", "prs"] | ["api", _])
            ),
            Service::GitLab => matches!(sub, Some(["mr", "list" | "ls"] | ["api", _])),
        }
    });
    if many == 0 || lists {
        return Vec::new();
    }
    let mut found: Vec<String> = Vec::new();
    // What the server says to a push comes after "remote:".
    let said = |l: &'_ str| match commands.iter().any(pushes) {
        true => address(l.trim().trim_start_matches("remote:").trim()),
        false => address(l.trim()),
    };
    let its = |url: &String| Service::of_page(url) == on;
    for url in output.lines().filter_map(said).filter(its) {
        // `gh pr view 12`, `echo …/pull/12`: it was there before.
        if !found.contains(&url) && !others().any(|c| c.names(number(&url))) {
            found.push(url);
        }
    }
    if found.len() > many {
        return Vec::new();
    }
    found
}

/// A pull request's address without what may follow (`/files`).
pub fn address(text: &str) -> Option<String> {
    let word = |w: &str| {
        let ok = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
        !w.is_empty() && w.bytes().all(ok)
    };
    if let Some((host, path, n)) = crate::pr::glab::address(text) {
        let scheme = text.split("://").next()?;
        let host_is = word(host.split(':').next()?);
        return (host_is && path.contains('/') && path.split('/').all(word))
            .then(|| format!("{scheme}://{host}/{path}/-/merge_requests/{n}"));
    }
    let rest = text.strip_prefix("https://")?;
    let mut parts = rest.split('/');
    let (host, owner, repo) = (parts.next()?, parts.next()?, parts.next()?);
    let pull = parts.next()? == "pull";
    let n = parts.next()?.split(['?', '#']).next()?;
    let number = !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    (pull && number && word(host) && word(owner) && word(repo))
        .then(|| format!("https://{host}/{owner}/{repo}/pull/{n}"))
}

/// The branches `git push` says it updated.
fn pushed_by(commands: &[Command], output: &str) -> Vec<Pull> {
    let mut pushes = commands
        .iter()
        .filter(|c| matches!(c.sub("git"), Some(["push", _])))
        .peekable();
    // A dry run prints the same lines.
    let dry = |c: &Command| c.words.iter().any(|w| w == "--dry-run" || w == "-n");
    if pushes.peek().is_none() || pushes.any(dry) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut to = "";
    for line in output.lines() {
        if let Some(url) = line.strip_prefix("To ") {
            to = url.trim();
        } else if let Some(branch) = updated(line).filter(|_| !to.is_empty()) {
            out.push(Pull::Pushed {
                to: to.into(),
                branch: branch.into(),
            });
        }
    }
    out
}

/// The branch of a line like ` + 1a2b..3c4d  fold -> fold (forced update)`.
/// Tags, deleted and rejected ones don't count.
fn updated(line: &str) -> Option<&str> {
    let mut chars = line.chars();
    let flag = (chars.next()?, chars.next()?, chars.next()?);
    if !matches!(flag, (' ', ' ' | '+' | '*', ' ')) {
        return None;
    }
    let (what, refs) = match chars.as_str().strip_prefix("[new branch]") {
        Some(refs) => ("", refs),
        None => chars.as_str().split_once(' ')?,
    };
    let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'.');
    if !hex(what) || !(what.is_empty() || what.contains("..")) {
        return None;
    }
    let to = refs.split_once(" -> ")?.1.split_whitespace().next()?;
    match to.strip_prefix("refs/") {
        Some(full) => full.strip_prefix("heads/"),
        None => Some(to),
    }
}

/// A command that a script runs.
#[derive(Debug, Default, PartialEq)]
struct Command {
    /// Without quotes and redirections.
    words: Vec<String>,
    /// What it reads from the script itself (`<<EOF`).
    fed: String,
    id: usize,
    /// The command whose `$(…)` it is in; 0 = none.
    within: usize,
}

impl Command {
    /// The first two words after `program` that aren't options, if this
    /// runs it; "" where there is none.
    fn sub(&self, program: &str) -> Option<[&str; 2]> {
        let mut words = self.words.iter().map(String::as_str).peekable();
        // What may stand in front of a command.
        while let Some(w) = words.peek() {
            let set = w.split_once('=').is_some_and(|(n, _)| {
                let name = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
                !n.is_empty() && n.bytes().all(name)
            });
            match *w {
                "{" | "!" | "if" | "then" | "elif" | "else" | "while" | "until" | "do" | "time"
                | "env" | "nohup" | "command" | "exec" => {}
                "timeout" => {
                    words.next();
                    while words.peek().is_some_and(|w| w.starts_with('-')) {
                        words.next();
                    }
                }
                _ if set => {}
                _ => break,
            }
            words.next();
        }
        if words.next()?.rsplit('/').next() != Some(program) {
            return None;
        }
        let mut sub = ["", ""];
        let mut n = 0;
        while let Some(w) = words.next().filter(|_| n < 2) {
            match w {
                // These take the next word.
                "-R" | "--repo" | "-C" | "-c" | "--git-dir" | "--work-tree" => {
                    words.next();
                }
                _ if w.starts_with('-') => {}
                _ => {
                    sub[n] = w;
                    n += 1;
                }
            }
        }
        Some(sub)
    }

    /// Whether the number stands somewhere in it, by itself.
    fn names(&self, number: &str) -> bool {
        let alone = |text: &str| {
            text.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| w == number)
        };
        self.words.iter().any(|w| alone(w)) || alone(&self.fed)
    }
}

/// The commands of a shell script, also those in `$(…)`: just enough of
/// the shell's grammar to tell them from the text they carry.
fn commands(script: &str) -> Vec<Command> {
    let mut r = Reader {
        text: script.chars().collect(),
        ..Reader::default()
    };
    r.list(None, 0);
    r.done
}

/// `<<EOF`: whose it is, the line it ends at, and whether that line may
/// start with tabs.
struct Here {
    id: usize,
    end: String,
    tabs: bool,
}

#[derive(Default)]
struct Reader {
    text: Vec<char>,
    at: usize,
    done: Vec<Command>,
    ids: usize,
    /// Their texts start after this line.
    heres: Vec<Here>,
}

/// A command as far as it is read.
#[derive(Default)]
struct Open {
    command: Command,
    word: Option<String>,
    /// The next word is a file of a redirection.
    file: bool,
}

impl Open {
    fn push(&mut self, c: char) {
        self.word.get_or_insert_default().push(c);
    }

    fn end_word(&mut self) {
        if let Some(w) = self.word.take()
            && !std::mem::take(&mut self.file)
        {
            self.command.words.push(w);
        }
    }
}

impl Reader {
    fn peek(&self) -> Option<char> {
        self.text.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        self.at += usize::from(c.is_some());
        c
    }

    fn takes(&mut self, c: char) -> bool {
        let yes = self.peek() == Some(c);
        self.at += usize::from(yes);
        yes
    }

    fn open(&mut self, within: usize) -> Open {
        self.ids += 1;
        let mut o = Open::default();
        (o.command.id, o.command.within) = (self.ids, within);
        o
    }

    fn end(&mut self, o: &mut Open) {
        o.end_word();
        o.file = false;
        let next = self.open(o.command.within);
        let c = std::mem::replace(o, next).command;
        if !c.words.is_empty() {
            self.done.push(c);
        }
    }

    /// Reads commands up to the `end` that closes them.
    fn list(&mut self, end: Option<char>, within: usize) {
        let mut o = self.open(within);
        while let Some(c) = self.next().filter(|c| Some(*c) != end) {
            let id = o.command.id;
            match c {
                ' ' | '\t' | '\r' => o.end_word(),
                '\n' => {
                    self.end(&mut o);
                    self.here_texts();
                }
                ';' | '|' | ')' => self.end(&mut o),
                '&' if self.peek() == Some('>') => o.end_word(),
                '&' => self.end(&mut o),
                '(' if o.word.is_none() && o.command.words.is_empty() && self.takes('(') => {
                    self.arithmetic(')', 2);
                }
                '(' => {
                    self.end(&mut o);
                    self.list(Some(')'), within);
                }
                '#' if o.word.is_none() => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.next();
                    }
                }
                '\\' => match self.next() {
                    Some('\n') | None => {}
                    Some(c) => o.push(c),
                },
                '\'' => {
                    let word = o.word.get_or_insert_default();
                    while let Some(c) = self.next().filter(|c| *c != '\'') {
                        word.push(c);
                    }
                }
                '"' => self.quoted(o.word.get_or_insert_default(), id),
                '$' if self.takes('\'') => {
                    let word = o.word.get_or_insert_default();
                    while let Some(c) = self.next().filter(|c| *c != '\'') {
                        word.extend(if c == '\\' { self.next() } else { Some(c) });
                    }
                }
                '$' => self.dollar(o.word.get_or_insert_default(), id),
                '`' => {
                    self.list(Some('`'), id);
                    o.word.get_or_insert_default();
                }
                '<' if self.takes('<') => self.here(&mut o),
                // `<(command)`
                '<' | '>' if self.takes('(') => self.list(Some(')'), within),
                '<' | '>' => {
                    // The number before it says which stream.
                    let stream = |w: &String| w.bytes().all(|b| b.is_ascii_digit());
                    if o.word.as_ref().is_some_and(stream) {
                        o.word = None;
                    }
                    o.end_word();
                    while matches!(self.peek(), Some('>' | '<' | '&' | '|')) {
                        self.next();
                    }
                    o.file = true;
                }
                c => o.push(c),
            }
        }
        self.end(&mut o);
    }

    /// Text in double quotes, up to the closing one.
    fn quoted(&mut self, word: &mut String, id: usize) {
        while let Some(c) = self.next().filter(|c| *c != '"') {
            match c {
                '\\' => word.extend(self.next().filter(|c| *c != '\n')),
                '$' => self.dollar(word, id),
                '`' => self.list(Some('`'), id),
                c => word.push(c),
            }
        }
    }

    /// What follows a `$` in the command `id`.
    fn dollar(&mut self, word: &mut String, id: usize) {
        if self.takes('[') {
            self.arithmetic(']', 1);
        } else if !self.takes('(') {
            word.push('$');
        } else if self.takes('(') {
            self.arithmetic(')', 2);
        } else {
            self.list(Some(')'), id);
        }
    }

    /// Numbers up to the bracket that closes them: `<<` is a shift there.
    fn arithmetic(&mut self, close: char, mut depth: usize) {
        let opens = if close == ')' { '(' } else { '[' };
        while let Some(c) = self.next().filter(|_| depth > 0) {
            depth += usize::from(c == opens);
            depth -= usize::from(c == close);
            if depth == 0 {
                break;
            }
        }
    }

    /// After `<<`: the word its text ends at. `<<<` has its text beside it.
    fn here(&mut self, o: &mut Open) {
        o.end_word();
        if self.takes('<') {
            return;
        }
        let tabs = self.takes('-');
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.next();
        }
        let mut end = String::new();
        while let Some(c) = self.peek() {
            if c.is_whitespace() || ";&|<>()`".contains(c) {
                break;
            }
            self.next();
            match c {
                '\\' => end.extend(self.next()),
                '\'' | '"' => {
                    while let Some(q) = self.next().filter(|q| *q != c) {
                        end.push(q);
                    }
                }
                c => end.push(c),
            }
        }
        let id = o.command.id;
        self.heres.push(Here { id, end, tabs });
    }

    /// After a line: the texts that were announced on it.
    fn here_texts(&mut self) {
        for h in std::mem::take(&mut self.heres) {
            let mut fed = String::new();
            while self.peek().is_some() {
                let mut line = String::new();
                while let Some(c) = self.next().filter(|c| *c != '\n') {
                    line.push(c);
                }
                let mut bare = line.trim_end_matches('\r');
                if h.tabs {
                    bare = bare.trim_start_matches('\t');
                }
                if bare == h.end {
                    break;
                }
                fed.push_str(&line);
                fed.push('\n');
            }
            if let Some(c) = self.done.iter_mut().find(|c| c.id == h.id) {
                c.fed.push_str(&fed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::{Status, Tool};
    use super::*;

    const NEW: &str = "https://github.com/ana/shop/pull/42";
    const OLD: &str = "https://github.com/ana/shop/pull/12";

    fn run(command: &str, output: &str) -> Item {
        let tool = Tool {
            kind: ToolKind::Run,
            target: command.into(),
            status: Status::Done,
            output: output.into(),
            ..Tool::default()
        };
        Item::new("t", Kind::Tool(tool))
    }

    fn opened(command: &str, output: &str) -> Vec<String> {
        let found = of(&[run(command, output)]).into_iter();
        found
            .filter_map(|p| match p {
                Pull::Opened(url) => Some(url),
                Pull::Pushed { .. } => None,
            })
            .collect()
    }

    #[test]
    fn finds_what_a_script_runs() {
        let words = |script: &str| {
            let all = commands(script).into_iter();
            all.map(|c| c.words.join("|")).collect::<Vec<_>>()
        };
        for (script, want) in [
            ("a b && c;d | e & f", vec!["a|b", "c", "d", "e", "f"]),
            ("a 'b c' \"d \\\" e\" f\\ g", vec!["a|b c|d \" e|f g"]),
            ("a \\\n b # c d\ne", vec!["a|b", "e"]),
            ("a \"$(b \"c d\")\" e", vec!["b|c d", "a||e"]),
            ("x=`a b` c", vec!["a|b", "x=|c"]),
            ("a >b 2>&1 c 2>/dev/null &>d", vec!["a|c"]),
            ("a <(b c) <<<d", vec!["b|c", "a|d"]),
            ("(a; b) || { c; }", vec!["a", "b", "{|c", "}"]),
            ("a $((1 << 2)) $[1 << 2]\nb", vec!["a||", "b"]),
            ("((x = 1 << 2))\nb", vec!["b"]),
            ("a <<E b\nc d\nE\ne", vec!["a|b", "e"]),
            ("a <<-'E'\n\tc\n\tE\ne", vec!["a", "e"]),
            ("a $'it\\'s' b", vec!["a|it's|b"]),
            ("echo 'open", vec!["echo|open"]),
            ("a \"$(", vec!["a|"]),
            ("a <<E", vec!["a"]),
            ("", vec![]),
        ] {
            assert_eq!(words(script), want, "{script}");
        }
        let fed = commands("cat <<A <<B > f\n1\nA\n2\nB\nls");
        assert_eq!((&*fed[0].fed, &*fed[1].fed), ("1\n2\n", ""));
    }

    #[test]
    fn a_script_of_any_shape_is_read_to_its_end() {
        // Nothing hangs or panics, whatever is left open.
        let parts = [
            "a", " ", "\n", "'", "\"", "`", "$", "$(", "((", ")", "[", "<<", "E", "\\", "#", ">",
            "&", "ж",
        ];
        let mut n: u32 = 7;
        for _ in 0..20_000 {
            let mut script = String::new();
            for _ in 0..12 {
                n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                script.push_str(parts[(n >> 16) as usize % parts.len()]);
            }
            commands(&script);
        }
    }

    #[test]
    fn a_turn_opens_a_pull_request() {
        for script in [
            "gh pr create --fill",
            "git push -u origin fold && gh pr create --fill",
            "GH_PROMPT_DISABLED=1 timeout 60 gh pr create --fill 2>&1 | tail -3",
            "/opt/homebrew/bin/gh -R ana/shop pr create --title 'Fold'",
            "if true; then gh pr new --fill; fi",
            "cat <<'EOF' > body.md && gh pr create --body-file body.md\nFixes #12\nEOF",
            "cat <<<EOF\ngh pr create --fill",
            "git commit -m \"fix <<EOF handling\"\ngh pr create --fill",
            "# document <<EOF syntax\ngh pr create --fill",
            "cat <<'EOF' > b.md\r\nFixes #12\r\nEOF\r\ngh pr create --body-file b.md",
            "gh pr create --title \"Fix\" --body \"$(cat <<'EOF'\n## Summary\n- Supports 6\" \
             screens, 42 of them\n- Reads gh pr list output\nEOF\n)\"",
            "gh pr create --body \"$(cat <<\\EOF\n- Reads gh pr list\nEOF\n)\"",
            "cat <<-'END-OF-BODY' > b.md && gh pr create -F b.md\n\tReads gh pr list\n\t\
             END-OF-BODY",
            "n=2\n(( mask = 1 << $n ))\nmask=$((1 << $n))\ngh pr create --fill",
            "notes=`cat <<EOF`\nReads gh pr list\nEOF\ngh pr create --fill",
            "gh pr create --title 'Fix' --body-file - <<'EOF'\n- Verified 42 cases\nEOF",
        ] {
            let out = format!("Creating pull request for fold into main\n\n{NEW}\n");
            assert_eq!(opened(script, &out), [NEW], "{script}");
            assert!(opened(script, "error: no commits").is_empty());
        }
        let files = format!("{NEW}/files");
        assert_eq!(opened("gh pr create -f", &files), [NEW]);
        // Two of them, in one command and in two.
        let both = format!("{OLD}\n{NEW}\n{NEW}");
        let two = "gh pr create -f; cd b; gh pr create -f";
        assert_eq!(opened(two, &both), [OLD, NEW]);
        let turn = [
            run("gh pr create -f", OLD),
            run("ls", "a.txt"),
            run("gh pr create -f", NEW),
            run("gh pr create -f", NEW),
        ];
        assert_eq!(of(&turn).len(), 2);
    }

    #[test]
    fn an_older_pull_request_is_not_taken_for_a_new_one() {
        for script in [
            "echo \"gh pr create\"",
            "echo gh pr create",
            "gh pr view 12",
            "printf x \\; gh pr create",
            "cat <<'EOF' > notes.md\ngh pr create --fill\nEOF",
            "cat <<PR-BODY > notes.md\ngh pr create --fill\nPR-BODY",
            "gh pr view 12 --json url && gh pr create --fill",
            "gh pr create --fill; gh pr list",
            "gh pr create --fill; gh search prs fold",
            "gh pr create --fill; gh api repos/ana/shop/pulls",
            &format!("echo {OLD}; gh pr create --fill"),
            &format!("cat <<'EOF'\n{OLD}\nEOF\ngh pr create --fill"),
            "echo \"$(gh pr view 12 --json url -q .url)\"; gh pr create --fill",
            "cat <<EOF\n$(gh pr view 12 --json url -q .url)\nEOF\ngh pr create --fill",
            "gh pr create --help",
        ] {
            let out = match script {
                "gh pr create --help" => format!("Like {OLD}"),
                _ => OLD.to_string(),
            };
            assert!(opened(script, &out).is_empty(), "{script}");
        }
        // The new one beside it counts.
        let both = format!("{OLD}\n{NEW}");
        let script = "gh pr view 12 --json url -q .url\ngh pr create --fill";
        assert_eq!(opened(script, &both), [NEW]);
        assert!(opened("gh pr create -f", &both).is_empty(), "too many");
        let not = [
            "https://github.com/ana/shop/pull/new/fold",
            "https://github.com/ana/shop/issues/12",
            "https://github.com/ana/shop/pull/",
            "http://github.com/ana/shop/pull/12",
            "https://github.com/a b/shop/pull/12",
        ];
        for url in not {
            assert!(opened("gh pr create -f", url).is_empty(), "{url}");
        }
    }

    #[test]
    fn a_turn_pushes_branches() {
        let of_push = |command: &str, output: &str| {
            let all = of(&[run(command, output)]).into_iter();
            all.map(|p| match p {
                Pull::Pushed { to, branch } => format!("{to} {branch}"),
                Pull::Opened(url) => url,
            })
            .collect::<Vec<_>>()
        };
        let out = "remote: Resolving deltas: 100% (3/3), done.\n\
            To github.com:ana/shop.git\n   a1b2c3d..e4f5a6b  fold -> fold\n \
            * [new branch]      HEAD -> feat/new\n \
            + a1b2c3d...e4f5a6b HEAD -> refs/heads/forced (forced update)\n \
            * [new tag]         v1.0.0 -> v1.0.0\n \
            ! [rejected]        main -> main (fetch first)\n \
            - [deleted]         gone\n \
            * [new reference]   refs/notes/x -> refs/notes/x\n";
        let want = ["fold", "feat/new", "forced"].map(|b| format!("github.com:ana/shop.git {b}"));
        for command in [
            "git push",
            "git -C push -c a.b=c push origin HEAD 2>&1",
            "git stash push -- a.rs && git push --force-with-lease",
            "git commit -m 'push it' && (git push)",
        ] {
            assert_eq!(of_push(command, out), want, "{command}");
        }
        for command in [
            "git push --dry-run",
            "git push -n origin fold",
            "git stash push",
            "git -C push status",
            "echo 'git push'",
        ] {
            assert!(of_push(command, out).is_empty(), "{command}");
        }
        assert!(of_push("git push", "Everything up-to-date").is_empty());
        // Its pull request says more than the branch.
        let both = [run("git push", out), run("gh pr create -f", NEW)];
        assert_eq!(of(&both), [Pull::Opened(NEW.into())]);
    }

    #[test]
    fn a_turn_opens_a_merge_request() {
        let url = "https://gitlab.com/tools/web/shop/-/merge_requests/12";
        let made = format!("\nCreating merge request for x into main in tools/web/shop\n\n{url}\n");
        for command in [
            "glab mr create --fill --yes",
            "cd a && glab mr new -t \"$(cat t)\"",
        ] {
            assert_eq!(opened(command, &made), [url], "{command}");
        }
        // A person's terminal has more around it.
        assert_eq!(
            opened("glab mr create", &format!("!12 Fold it (x)\n {url}\n")),
            [url]
        );
        // They were there before.
        for command in [
            "glab mr list",
            "glab mr create && glab mr list",
            "gh pr create",
        ] {
            assert!(opened(command, &made).is_empty(), "{command}");
        }
        assert!(opened("glab mr create; echo 12", &made).is_empty());
        // What a push prints: a page to open one is none, and the one that
        // is there counts for the pushed branch.
        let remote = "To gitlab.com:tools/web/shop.git\n * [new branch]      x -> x\n";
        let page = format!(
            "remote: To create a merge request for x, visit:\n\
            remote:   https://gitlab.com/tools/web/shop/-/merge_requests/new?m%5Bx%5D=x\n{remote}"
        );
        let there = format!("remote: View merge request for x:\nremote:   {url}\n{remote}");
        let pushed = [Pull::Pushed {
            to: "gitlab.com:tools/web/shop.git".into(),
            branch: "x".into(),
        }];
        assert_eq!(of(&[run("git push -u origin x", &page)]), pushed);
        assert_eq!(of(&[run("git push", &there)]), pushed);
        assert_eq!(
            opened("git push && glab mr create --fill", &(page + &made)),
            [url]
        );
        for ask in [
            "-o merge_request.create",
            "--push-option=merge_request.create",
        ] {
            assert_eq!(opened(&format!("git push {ask} origin x"), &there), [url]);
        }
    }

    #[test]
    fn addresses_of_gitlab() {
        let of = |u: &str| address(u).unwrap_or_default();
        let url = "https://git.example.com:8443/a/b.c/d/-/merge_requests/7";
        assert_eq!(of(&format!("{url}/diffs?x=1")), url);
        assert_eq!(number(url), "7");
        for no in [
            "https://gitlab.com/shop/-/merge_requests/7",
            "https://gitlab.com/a/$(x)/-/merge_requests/7",
            "https://gitlab.com/a/b/-/merge_requests/new",
            "https://gitlab.com/a/b/-/issues/7",
        ] {
            assert_eq!(of(no), "", "{no}");
        }
    }
}
