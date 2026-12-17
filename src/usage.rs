//! Plan usage limits of coding agents (5-hour and weekly windows), for the
//! usage bar at the bottom of the window.
//!
//! Where the numbers come from (each agent writes them itself; Ringmaster never
//! calls an API or reads credentials):
//! - Claude Code passes `rate_limits.five_hour` / `seven_day`
//!   (`used_percentage`, `resets_at` in epoch seconds) to its status line
//!   command. `ring integration install claude` makes that command
//!   `ring statusline`, which saves them to `<cache>/usage/claude.json`.
//! - Codex: its own app server answers `account/rateLimits/read` (Ringmaster
//!   runs `codex app-server` and asks, like Codex's TUI does; Codex uses
//!   its own login). Older Codex versions wrote the same `rate_limits`
//!   into session logs under `$CODEX_HOME/sessions`: the fallback.
//!   `primary` = 5 h, `secondary` = week.
//! - OpenCode has no plan limits (it runs on the user's own keys): its
//!   `opencode stats --days 0 --json` gives today's cost and tokens.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Agents the bar knows how to read: (id, name).
pub const AGENTS: &[(&str, &str)] = &[
    ("claude", "Claude"),
    ("codex", "Codex"),
    ("opencode", "OpenCode"),
];

/// What an agent without plan limits spent today.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spent {
    /// US dollars, as the agent counts them.
    pub cost: f64,
    /// Input + output + reasoning tokens (cache reads not counted).
    pub tokens: u64,
}

impl Spent {
    /// `$0.42 · 1.2M tok` (cost left out when it's zero: own or free models).
    pub fn text(self) -> String {
        let t = self.tokens as f64;
        let tokens = if t >= 1e6 {
            format!("{:.1}M tok", t / 1e6)
        } else if t >= 1e3 {
            format!("{:.0}k tok", t / 1e3)
        } else {
            format!("{} tok", self.tokens)
        };
        if self.cost > 0.0 {
            format!("today ${:.2} · {tokens}", self.cost)
        } else {
            format!("today {tokens}")
        }
    }
}

/// `opencode stats --json` -> what it spent.
pub fn from_opencode_stats(v: &Value, updated: i64) -> Option<Usage> {
    let t = v.get("tokens")?;
    let n = |k: &str| t.get(k).and_then(Value::as_u64).unwrap_or(0);
    let spent = Spent {
        cost: v.get("cost").and_then(Value::as_f64).unwrap_or(0.0),
        tokens: n("input") + n("output") + n("reasoning"),
    };
    Some(Usage {
        today: Some(spent),
        updated,
        ..Usage::default()
    })
}

/// Asks OpenCode for today's stats (through a login shell for PATH).
pub fn ask_opencode(shell: &str, timeout: std::time::Duration) -> Option<Usage> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(shell)
        .args(["-lc", "exec opencode stats --days 0 --json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut out, &mut text);
        let _ = tx.send(text);
    });
    let text = rx.recv_timeout(timeout).ok();
    let _ = child.kill();
    let _ = child.wait();
    let v: Value = serde_json::from_str(text?.trim()).ok()?;
    from_opencode_stats(&v, now())
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    /// 0..=100.
    pub used: f64,
    /// Epoch seconds when the window starts over.
    pub resets_at: Option<i64>,
}

impl Limit {
    /// As of `now`: a window whose reset time has passed is empty again.
    pub fn at(self, now: i64) -> Limit {
        match self.resets_at {
            Some(r) if r <= now => Limit {
                used: 0.0,
                resets_at: None,
            },
            _ => self,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Usage {
    pub five_hour: Option<Limit>,
    pub week: Option<Limit>,
    /// Epoch seconds the agent reported it.
    pub updated: i64,
    /// Agents without plan limits: what they spent today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub today: Option<Spent>,
}

/// `$RING_USAGE_DIR`, else `~/Library/Caches/ringmaster/usage`.
pub fn cache_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RING_USAGE_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ringmaster")
        .join("usage")
}

fn limit_from(v: &Value, used_key: &str) -> Option<Limit> {
    let used = v.get(used_key)?.as_f64()?;
    Some(Limit {
        used: used.clamp(0.0, 100.0),
        resets_at: v
            .get("resets_at")
            .or_else(|| v.get("resetsAt"))
            .and_then(Value::as_i64),
    })
}

/// Claude Code's status line input -> usage (None without `rate_limits`,
/// e.g. API key sessions or before the first answer).
pub fn from_claude_statusline(input: &Value, now: i64) -> Option<Usage> {
    let rl = input.get("rate_limits")?;
    let u = Usage {
        five_hour: rl
            .get("five_hour")
            .and_then(|v| limit_from(v, "used_percentage")),
        week: rl
            .get("seven_day")
            .and_then(|v| limit_from(v, "used_percentage")),
        updated: now,
        today: None,
    };
    (u.five_hour.is_some() || u.week.is_some()).then_some(u)
}

/// One Codex `rate_limits` object -> usage. Windows are told apart by
/// their length (300 min, 10080 min), falling back to primary/secondary.
pub fn from_codex_rate_limits(rl: &Value, updated: i64) -> Option<Usage> {
    let mut u = Usage {
        updated,
        ..Usage::default()
    };
    for (key, fallback_week) in [("primary", false), ("secondary", true)] {
        let Some(v) = rl.get(key).filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(l) = limit_from(v, "used_percent").or_else(|| limit_from(v, "usedPercent")) else {
            continue;
        };
        let minutes = v
            .get("window_minutes")
            .or_else(|| v.get("windowDurationMins"))
            .and_then(Value::as_i64);
        let week = match minutes {
            Some(m) => m > 24 * 60,
            None => fallback_week,
        };
        if week {
            u.week = Some(l);
        } else {
            u.five_hour = Some(l);
        }
    }
    (u.five_hour.is_some() || u.week.is_some()).then_some(u)
}

/// The last `rate_limits` in a Codex session log.
pub fn codex_from_log(text: &str, updated: i64) -> Option<Usage> {
    text.lines()
        .rev()
        .filter(|l| l.contains("\"rate_limits\""))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| {
            find_key(&v, "rate_limits").and_then(|rl| from_codex_rate_limits(rl, updated))
        })
}

fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m
            .get(key)
            .filter(|x| x.is_object())
            .or_else(|| m.values().find_map(|x| find_key(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find_key(x, key)),
        _ => None,
    }
}

/// The newest session log under `sessions` (folders YYYY/MM/DD).
fn newest_log(sessions: &Path) -> Option<PathBuf> {
    let newest_entry = |dir: &Path, want_dir: bool| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() == want_dir)
            .collect();
        v.sort();
        v.reverse();
        v
    };
    // Newest day first; a day may hold only logs without limits.
    for y in newest_entry(sessions, true) {
        for m in newest_entry(&y, true) {
            for d in newest_entry(&m, true) {
                let mut logs: Vec<(std::time::SystemTime, PathBuf)> = newest_entry(&d, false)
                    .into_iter()
                    .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
                    .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
                    .collect();
                logs.sort();
                if let Some((_, p)) = logs.pop() {
                    return Some(p);
                }
            }
        }
    }
    None
}

pub fn codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".codex"))
}

fn mtime_secs(p: &Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn read_codex(home: &Path) -> Option<Usage> {
    let log = newest_log(&home.join("sessions"))?;
    let text = std::fs::read_to_string(&log).ok()?;
    codex_from_log(&text, mtime_secs(&log))
}

/// Asks Codex's app server (`codex app-server` on stdio, JSON-RPC lines)
/// for the account's limits. `shell` runs it as a login shell, so PATH
/// from the user's profile finds `codex`.
pub fn ask_codex(shell: &str, timeout: std::time::Duration) -> Option<Usage> {
    use std::io::{BufRead, Write};
    use std::process::{Command, Stdio};
    let mut child = Command::new(shell)
        .args(["-lc", "exec codex app-server"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
        {
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["id"] == 2
            {
                let _ = tx.send(v);
                return;
            }
        }
    });
    let requests = [
        r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"ringmaster","version":"1"}}}"#,
        r#"{"method":"initialized"}"#,
        r#"{"id":2,"method":"account/rateLimits/read","params":{"excludeResetCreditDetails":true}}"#,
    ];
    for r in requests {
        let _ = writeln!(stdin, "{r}");
    }
    let answer = rx.recv_timeout(timeout).ok();
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    from_codex_rate_limits(&answer?["result"]["rateLimits"], now())
}

pub fn read_claude(cache: &Path) -> Option<Usage> {
    let text = std::fs::read_to_string(cache.join("claude.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Saves what Claude Code's status line got (written through a temporary
/// file: the bar may read it at any time).
pub fn save_claude(cache: &Path, u: &Usage) -> Result<(), String> {
    std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let file = cache.join("claude.json");
    let tmp = cache.join("claude.json.tmp");
    let text = serde_json::to_string(u).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &file).map_err(|e| e.to_string())
}

/// Usage of each agent in `ids` (in that order) that has numbers.
pub fn read(ids: &[String]) -> Vec<(String, Usage)> {
    ids.iter()
        .filter_map(|id| {
            let u = match id.as_str() {
                "claude" => read_claude(&cache_dir()),
                "codex" => read_codex(&codex_home()),
                _ => None,
            }?;
            Some((id.clone(), u))
        })
        .collect()
}

/// Keeps reading the agents named in `wanted` (it may change any time) in
/// a thread: Claude's saved file every 30 s, Codex every 5 minutes (it
/// asks the network), and calls `on_update` with what changed. Stops when
/// `on_update` returns false.
pub fn spawn_poller<F>(
    wanted: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    shell: String,
    on_update: F,
) where
    F: Fn(Vec<(String, Usage)>) -> bool + Send + 'static,
{
    use std::time::{Duration, Instant};
    std::thread::spawn(move || {
        let mut last: Vec<(String, Usage)> = Vec::new();
        let mut codex: Option<(Instant, Option<Usage>)> = None;
        let mut claude_read: Option<Instant> = None;
        let mut claude: Option<Usage> = None;
        let mut opencode: Option<(Instant, Option<Usage>)> = None;
        let mut seen: Vec<String> = Vec::new();
        loop {
            let ids = wanted.lock().map(|w| w.clone()).unwrap_or_default();
            let changed_list = ids != seen;
            seen = ids.clone();
            if ids.iter().any(|i| i == "claude")
                && (changed_list
                    || claude_read.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)))
            {
                claude = read_claude(&cache_dir());
                claude_read = Some(Instant::now());
            }
            if ids.iter().any(|i| i == "codex")
                && codex
                    .as_ref()
                    .is_none_or(|(t, _)| t.elapsed() >= Duration::from_secs(300))
            {
                let u = ask_codex(&shell, Duration::from_secs(20))
                    .or_else(|| read_codex(&codex_home()));
                codex = Some((Instant::now(), u));
            }
            // Local numbers: every minute.
            if ids.iter().any(|i| i == "opencode")
                && opencode
                    .as_ref()
                    .is_none_or(|(t, _)| t.elapsed() >= Duration::from_secs(60))
            {
                let u = ask_opencode(&shell, Duration::from_secs(20));
                opencode = Some((Instant::now(), u));
            }
            let now_list: Vec<(String, Usage)> = ids
                .iter()
                .filter_map(|id| {
                    let u = match id.as_str() {
                        "claude" => claude.clone(),
                        "codex" => codex.as_ref().and_then(|(_, u)| u.clone()),
                        "opencode" => opencode.as_ref().and_then(|(_, u)| u.clone()),
                        _ => None,
                    }?;
                    Some((id.clone(), u))
                })
                .collect();
            if (now_list != last || changed_list) && !on_update(now_list.clone()) {
                return;
            }
            last = now_list;
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// "2h 05m", "3d 4h", "12m" until `at`.
pub fn until(at: i64, now: i64) -> String {
    let s = (at - now).max(0);
    let (d, h, m) = (s / 86400, s % 86400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m")
    }
}

/// `ring statusline`: Claude Code's status line command. Saves the limits,
/// then prints the user's own status line (the command Ringmaster replaced, if
/// any) or a short one of Ringmaster's.
pub fn statusline(input: &str, original: Option<&str>) -> String {
    let v: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let now = now();
    if let Some(u) = from_claude_statusline(&v, now)
        && let Err(e) = save_claude(&cache_dir(), &u)
    {
        eprintln!("ring statusline: {e}");
    }
    if let Some(cmd) = original.filter(|c| !c.trim().is_empty()) {
        use std::io::Write;
        let child = std::process::Command::new("/bin/sh")
            .args(["-c", cmd])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn();
        if let Ok(mut child) = child {
            if let Some(mut si) = child.stdin.take() {
                let _ = si.write_all(input.as_bytes());
            }
            if let Ok(out) = child.wait_with_output() {
                return String::from_utf8_lossy(&out.stdout).into_owned();
            }
        }
        return String::new();
    }
    default_line(&v, now)
}

/// Model · context · 5 h · week.
pub fn default_line(v: &Value, now: i64) -> String {
    let mut parts = Vec::new();
    if let Some(m) = v["model"]["display_name"].as_str() {
        parts.push(m.to_string());
    }
    if let Some(c) = v["context_window"]["used_percentage"].as_f64() {
        parts.push(format!("ctx {c:.0}%"));
    }
    if let Some(u) = from_claude_statusline(v, now) {
        if let Some(l) = u.five_hour {
            parts.push(format!("5h {:.0}%", l.used));
        }
        if let Some(l) = u.week {
            parts.push(format!("week {:.0}%", l.used));
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_claude_statusline_input() {
        let v = json!({"model": {"display_name": "Opus"},
            "context_window": {"used_percentage": 8},
            "rate_limits": {"five_hour": {"used_percentage": 23.5, "resets_at": 1000},
                            "seven_day": {"used_percentage": 41.2, "resets_at": 9000}}});
        let u = from_claude_statusline(&v, 500).unwrap();
        assert_eq!(u.five_hour.unwrap().used, 23.5);
        assert_eq!(u.week.unwrap().resets_at, Some(9000));
        assert_eq!(default_line(&v, 500), "Opus · ctx 8% · 5h 24% · week 41%");
        assert!(from_claude_statusline(&json!({"model": {}}), 0).is_none());
        // One window missing is fine.
        let only = json!({"rate_limits": {"seven_day": {"used_percentage": 5}}});
        let u = from_claude_statusline(&only, 0).unwrap();
        assert!(u.five_hour.is_none() && u.week.is_some());
    }

    #[test]
    fn reads_the_last_codex_limits() {
        let log = concat!(
            r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":1.0,"window_minutes":300,"resets_at":10},"secondary":null}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"other"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"limit_id":"codex","primary":{"used_percent":3.0,"window_minutes":300,"resets_at":100},"secondary":{"used_percent":1.0,"window_minutes":10080,"resets_at":900}}}}"#,
            "\n",
            "not json\n",
        );
        let u = codex_from_log(log, 7).unwrap();
        assert_eq!(u.five_hour.unwrap().used, 3.0);
        assert_eq!(u.week.unwrap().used, 1.0);
        assert_eq!(u.updated, 7);
        assert!(codex_from_log("{}\n", 0).is_none());
        // The app server's names.
        let rl = serde_json::json!({"primary": {"usedPercent": 12, "windowDurationMins": 300, "resetsAt": 50},
            "secondary": {"usedPercent": 4, "windowDurationMins": 10080, "resetsAt": null}});
        let u = from_codex_rate_limits(&rl, 1).unwrap();
        assert_eq!(u.five_hour.unwrap().resets_at, Some(50));
        assert_eq!(u.week.unwrap().used, 4.0);
    }

    #[test]
    fn finds_the_newest_codex_log() {
        let d = std::env::temp_dir().join(format!("ring-codex-{}", std::process::id()));
        let old = d.join("sessions/2026/10/01");
        let new = d.join("sessions/2026/11/22");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        let line = |p: f64| {
            format!(
                r#"{{"payload":{{"rate_limits":{{"primary":{{"used_percent":{p},"window_minutes":300}}}}}}}}"#
            )
        };
        std::fs::write(old.join("rollout-a.jsonl"), line(50.0)).unwrap();
        std::fs::write(new.join("rollout-b.jsonl"), line(9.0)).unwrap();
        let u = read_codex(&d).unwrap();
        assert_eq!(u.five_hour.unwrap().used, 9.0);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_passed_reset_empties_the_window() {
        let l = Limit {
            used: 80.0,
            resets_at: Some(100),
        };
        assert_eq!(l.at(50).used, 80.0);
        assert_eq!(l.at(100).used, 0.0);
        assert_eq!(until(100 + 2 * 3600 + 5 * 60, 100), "2h 05m");
        assert_eq!(until(100 + 3 * 86400 + 4 * 3600, 100), "3d 4h");
        assert_eq!(until(50, 100), "0m");
    }

    #[test]
    fn opencode_stats_are_today_spent() {
        let v: Value = serde_json::from_str(
            r#"{"sessions":2,"tokens":{"input":1200000,"output":30000,"reasoning":5000,"cache":{"read":900000,"write":0}},"cost":0.4249}"#,
        )
        .unwrap();
        let u = from_opencode_stats(&v, 7).unwrap();
        assert_eq!(u.five_hour, None);
        let s = u.today.unwrap();
        assert_eq!(s.tokens, 1_235_000);
        assert_eq!(s.text(), "today $0.42 · 1.2M tok");
        assert_eq!(
            Spent {
                cost: 0.0,
                tokens: 900
            }
            .text(),
            "today 900 tok"
        );
        assert_eq!(
            Spent {
                cost: 0.0,
                tokens: 45_000
            }
            .text(),
            "today 45k tok"
        );
        assert!(from_opencode_stats(&serde_json::json!({}), 0).is_none());
        // An older cache file without `today` still reads.
        let old: Usage =
            serde_json::from_str(r#"{"five_hour":null,"week":null,"updated":1}"#).unwrap();
        assert_eq!(old.today, None);
    }

    #[test]
    fn claude_cache_round_trip() {
        let d = std::env::temp_dir().join(format!("ring-usage-{}", std::process::id()));
        let u = Usage {
            five_hour: Some(Limit {
                used: 12.0,
                resets_at: Some(5),
            }),
            week: None,
            updated: 3,
            today: None,
        };
        save_claude(&d, &u).unwrap();
        assert_eq!(read_claude(&d), Some(u));
        let _ = std::fs::remove_dir_all(d);
    }
}
