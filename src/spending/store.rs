//! What finished turns used, on this computer: `spending.jsonl` in the state
//! folder, a line a turn. Lines are only added; after `KEEP` days those of a
//! day become one. No text of a conversation is in it.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Days whose turns stay as they were; older ones are summed up.
pub const KEEP: i64 = 90;

fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn is_one(n: &u64) -> bool {
    *n == 1
}

fn one() -> u64 {
    1
}

/// What one model used, in a turn or in several.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Used {
    /// "" = the agent didn't say.
    #[serde(rename = "m", default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Tokens it read anew: without those of the cache.
    #[serde(rename = "i", default, skip_serializing_if = "is_zero")]
    pub input: u64,
    #[serde(rename = "o", default, skip_serializing_if = "is_zero")]
    pub output: u64,
    #[serde(rename = "r", default, skip_serializing_if = "is_zero")]
    pub read: u64,
    #[serde(rename = "w", default, skip_serializing_if = "is_zero")]
    pub write: u64,
    /// US dollars, as the agent says; None: it said nothing.
    #[serde(rename = "c", default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    /// How many turns this is the sum of.
    #[serde(rename = "n", default = "one", skip_serializing_if = "is_one")]
    pub turns: u64,
}

impl Used {
    pub fn tokens(&self) -> u64 {
        self.input + self.output + self.read + self.write
    }

    pub fn is_empty(&self) -> bool {
        self.tokens() == 0 && self.cost.unwrap_or(0.0) <= 0.0
    }

    /// Whether a total that only grows went down: it was started anew.
    pub fn fell(&self, before: &Used) -> bool {
        let less = |a: Option<f64>, b: Option<f64>| a.zip(b).is_some_and(|(a, b)| a < b - 1e-9);
        self.input < before.input
            || self.output < before.output
            || self.read < before.read
            || self.write < before.write
            || less(self.cost, before.cost)
    }

    /// What came to a total since `before`.
    pub fn since(&self, before: &Used) -> Used {
        Used {
            model: self.model.clone(),
            input: self.input.saturating_sub(before.input),
            output: self.output.saturating_sub(before.output),
            read: self.read.saturating_sub(before.read),
            write: self.write.saturating_sub(before.write),
            cost: match (self.cost, before.cost) {
                (Some(c), Some(b)) => Some((c - b).max(0.0)),
                (c, None) if before.tokens() == 0 => c,
                // How much of it is new, nobody knows.
                _ => None,
            },
            turns: 1,
        }
    }

    /// Takes `x` in; the cost only where both have one or both have none.
    pub fn add(&mut self, x: &Used) {
        self.input += x.input;
        self.output += x.output;
        self.read += x.read;
        self.write += x.write;
        self.turns += x.turns;
        self.cost = match (self.cost, x.cost) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
    }
}

/// A finished turn, or the sum of a day's.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    /// The day here when it ended, counted from 1970.
    pub day: i64,
    /// When exactly, Unix seconds; None: a sum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
    pub agent: String,
    /// The profile of agents.toml, when it was one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub profile: String,
    /// The project's folder.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dir: String,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub turns: u64,
    /// A model each; empty: the agent reported nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<Used>,
}

pub fn path(state: &Path) -> PathBuf {
    state.join("spending.jsonl")
}

/// Whoever writes holds this file's lock: the history itself is replaced
/// when it is summed up.
fn lock(state: &Path) -> std::io::Result<File> {
    std::fs::create_dir_all(state)?;
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(state.join("spending.lock"))?;
    loop {
        // SAFETY: a call on a descriptor we hold; closing it lets go.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(file);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// Adds a finished turn.
pub fn add(state: &Path, turn: &Turn) -> std::io::Result<()> {
    let _held = lock(state)?;
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .mode(0o600)
        .open(path(state))?;
    let mut line = serde_json::to_string(turn)?;
    line.push('\n');
    // A line cut off by a crash must not swallow this one.
    if file.metadata()?.len() > 0 {
        let mut last = [0u8];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last != *b"\n" {
            line.insert(0, '\n');
        }
    }
    file.write_all(line.as_bytes())
}

fn text(state: &Path) -> std::io::Result<String> {
    match std::fs::read(path(state)) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// Everything recorded, oldest first. A line that can't be read is left out.
pub fn load(state: &Path) -> std::io::Result<Vec<Turn>> {
    let text = text(state)?;
    let read = |l: &str| serde_json::from_str(l).ok();
    Ok(text.lines().filter_map(read).collect())
}

/// The turns of each day, agent, profile and folder in one.
fn sum_up(turns: Vec<Turn>) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    let mut at = std::collections::HashMap::new();
    for t in turns {
        let key = (t.day, t.agent.clone(), t.profile.clone(), t.dir.clone());
        let i = *at.entry(key).or_insert(out.len());
        let Some(sum) = out.get_mut(i) else {
            let sum = Turn { at: None, ..t };
            out.push(sum);
            continue;
        };
        sum.turns += t.turns;
        for u in t.used {
            // Those without a cost stay apart: else nobody could tell
            // how much of the sum has one.
            let same = |s: &&mut Used| s.model == u.model && s.cost.is_some() == u.cost.is_some();
            match sum.used.iter_mut().find(same) {
                Some(s) => s.add(&u),
                None => sum.used.push(u),
            }
        }
    }
    out
}

/// Sums up what is older than `KEEP` days. True: there was something.
pub fn tidy(state: &Path, today: i64) -> std::io::Result<bool> {
    let old = |t: &Turn| t.at.is_some() && t.day < today - KEEP;
    // Mostly there is nothing to do.
    if !load(state)?.iter().any(old) {
        return Ok(false);
    }
    let _held = lock(state)?;
    let (mut before, mut rest) = (Vec::new(), String::new());
    for line in text(state)?.lines() {
        match serde_json::from_str::<Turn>(line) {
            Ok(t) if t.day < today - KEEP => before.push(t),
            // Also one a newer version wrote.
            _ => rest.extend([line, "\n"]),
        }
    }
    let mut new = String::new();
    for t in sum_up(before) {
        new.push_str(&serde_json::to_string(&t)?);
        new.push('\n');
    }
    new.push_str(&rest);
    let tmp = state.join("spending.tmp");
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(new.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, path(state))?;
    Ok(true)
}

/// Forgets everything.
pub fn clear(state: &Path) -> std::io::Result<()> {
    let _held = lock(state)?;
    match std::fs::remove_file(path(state)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ring-spend-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn used(model: &str, tokens: [u64; 4], cost: Option<f64>) -> Used {
        let [input, output, read, write] = tokens;
        Used {
            model: model.into(),
            input,
            output,
            read,
            write,
            cost,
            turns: 1,
        }
    }

    pub fn turn(day: i64, agent: &str, dir: &str, used: Vec<Used>) -> Turn {
        Turn {
            day,
            at: Some(day * 86_400),
            agent: agent.into(),
            dir: dir.into(),
            turns: 1,
            used,
            ..Turn::default()
        }
    }

    #[test]
    fn keeps_turns_in_short_lines() {
        let dir = folder("lines");
        assert_eq!(load(&dir).unwrap(), []);
        let a = turn(
            5,
            "claude",
            "/w",
            vec![used("opus", [1, 2, 0, 0], Some(0.5))],
        );
        let b = Turn {
            profile: "gem".into(),
            ..turn(6, "gemini", "/w", vec![])
        };
        add(&dir, &a).unwrap();
        add(&dir, &b).unwrap();
        assert_eq!(load(&dir).unwrap(), [a, b]);
        let text = std::fs::read_to_string(path(&dir)).unwrap();
        assert_eq!(
            text.lines().next().unwrap(),
            r#"{"day":5,"at":432000,"agent":"claude","dir":"/w","used":[{"m":"opus","i":1,"o":2,"c":0.5}]}"#
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path(&dir)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "projects' names are nobody else's");
        clear(&dir).unwrap();
        clear(&dir).unwrap();
        assert_eq!(load(&dir).unwrap(), []);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_crash_costs_only_its_own_line() {
        let dir = folder("crash");
        let a = turn(5, "claude", "/w", vec![]);
        add(&dir, &a).unwrap();
        let mut f = OpenOptions::new().append(true).open(path(&dir)).unwrap();
        f.write_all(b"{\"day\":5,\"agent\":\"cl").unwrap();
        add(&dir, &a).unwrap();
        add(&dir, &a).unwrap();
        assert_eq!(load(&dir).unwrap(), [a.clone(), a.clone(), a]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn many_chats_write_at_once_while_it_is_summed_up() {
        let dir = folder("many");
        let old = |n| turn(n, "claude", "/old", vec![used("m", [1, 0, 0, 0], None)]);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for i in 0..40 {
                        add(&dir, &old(i % 4)).unwrap();
                        add(&dir, &turn(500, "codex", "/new", vec![])).unwrap();
                    }
                });
            }
            for _ in 0..20 {
                tidy(&dir, 500).unwrap();
            }
        });
        tidy(&dir, 500).unwrap();
        let all = load(&dir).unwrap();
        let (before, after): (Vec<_>, Vec<_>) = all.iter().partition(|t| t.day < 100);
        assert_eq!((before.len(), after.len()), (4, 320));
        assert_eq!(before.iter().map(|t| t.turns).sum::<u64>(), 320);
        assert_eq!(before.iter().map(|t| t.used[0].input).sum::<u64>(), 320);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_turns_are_summed_up_by_day() {
        let dir = folder("tidy");
        let opus = |c| used("opus", [1, 2, 3, 4], c);
        for t in [
            turn(
                1,
                "claude",
                "/w",
                vec![opus(Some(0.5)), used("haiku", [9, 0, 0, 0], Some(0.1))],
            ),
            turn(1, "claude", "/w", vec![opus(Some(0.25))]),
            turn(1, "claude", "/w", vec![opus(None)]),
            turn(1, "claude", "/x", vec![]),
            turn(2, "claude", "/w", vec![opus(None)]),
            turn(10, "claude", "/w", vec![opus(None)]),
            turn(10, "claude", "/w", vec![opus(None)]),
        ] {
            add(&dir, &t).unwrap();
        }
        // The last day that counts as new is `KEEP` days ago.
        assert!(!tidy(&dir, 1 + KEEP).unwrap());
        assert!(tidy(&dir, 10 + KEEP).unwrap());
        let all = load(&dir).unwrap();
        assert_eq!(all.len(), 5);
        let sum = &all[0];
        assert_eq!((sum.day, sum.at, sum.turns), (1, None, 3));
        let mut two = opus(Some(0.75));
        (two.input, two.output, two.read, two.write, two.turns) = (2, 4, 6, 8, 2);
        assert_eq!(
            sum.used,
            [two, used("haiku", [9, 0, 0, 0], Some(0.1)), opus(None)]
        );
        // Nothing is counted twice when it is done again.
        assert!(!tidy(&dir, 10 + KEEP).unwrap());
        // What came later to a day that was summed up already.
        add(&dir, &turn(1, "claude", "/w", vec![opus(None)])).unwrap();
        assert!(tidy(&dir, 10 + KEEP).unwrap());
        let all = load(&dir).unwrap();
        assert_eq!((all.len(), all[0].turns), (5, 4));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_total_that_grows_gives_what_came_to_it() {
        let a = used("m", [10, 20, 30, 40], Some(1.0));
        let b = used("m", [11, 25, 30, 50], Some(1.5));
        assert!(!b.fell(&a) && a.fell(&b) && !a.fell(&a));
        assert_eq!(b.since(&a), used("m", [1, 5, 0, 10], Some(0.5)));
        assert!(a.since(&a).is_empty());
        // Its price isn't known any more: that isn't a fall.
        let c = used("m", [11, 25, 30, 50], None);
        assert!(!c.fell(&a) && !b.fell(&c));
        assert_eq!((c.since(&a).cost, b.since(&c).cost), (None, None));
    }
}
