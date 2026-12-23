//! Agents that can get a message from a program in a pane: the ones that
//! run (in this folder first), a new one, or the clipboard.

use crate::daemon::proto::{Info, Op};
use crate::editor::keys::{K, Key};
use std::path::Path;
use std::time::Duration;

use super::window::{ring, run_in_tab};
use super::{Entry, latin};

/// Who gets it.
#[derive(Clone, Debug, PartialEq)]
pub enum To {
    Terminal(String),
    New(String),
    Copy,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub label: String,
    pub detail: String,
    pub to: To,
}

/// The menu of them.
#[derive(Default)]
pub struct Menu {
    /// None: still looking.
    pub list: Option<Vec<Choice>>,
    pub sel: usize,
}

pub enum Picked {
    Nothing,
    Close,
    To(To),
}

impl Menu {
    pub fn key(&mut self, k: &Key) -> Picked {
        let n = self.list.as_ref().map_or(0, Vec::len);
        match &k.key {
            K::Esc => return Picked::Close,
            K::Up => self.sel = self.sel.saturating_sub(1),
            K::Down => self.sel = (self.sel + 1).min(n.saturating_sub(1)),
            K::Enter => return self.pick(self.sel),
            K::Char(c) => {
                if let Some(d) = c.to_digit(10).filter(|d| *d > 0) {
                    return self.pick(d as usize - 1);
                } else if latin(*c) == 'q' {
                    return Picked::Close;
                }
            }
            _ => {}
        }
        Picked::Nothing
    }

    pub fn pick(&self, i: usize) -> Picked {
        match self.list.as_ref().and_then(|l| l.get(i)) {
            Some(c) => Picked::To(c.to.clone()),
            None => Picked::Nothing,
        }
    }

    pub fn entries(&self) -> Vec<Entry> {
        let Some(l) = &self.list else {
            return vec![Entry {
                left: "Looking for agents…".into(),
                ..Entry::default()
            }];
        };
        let key = |i: usize| match i {
            0..=8 => format!("{} ", i + 1),
            _ => "  ".into(),
        };
        l.iter()
            .enumerate()
            .map(|(i, c)| Entry {
                left: key(i) + &c.label,
                right: c.detail.clone(),
                choice: Some(i),
                lit: i == self.sel,
            })
            .collect()
    }
}

pub fn core() -> Result<crate::daemon::Client, String> {
    let s = crate::daemon::connect_existing().ok_or("Ringmaster isn't running")?;
    crate::daemon::Client::open(s, |_| {})
}

/// The agent a terminal runs, by its report or the program in front.
pub fn agent_in(i: &Info) -> Option<String> {
    let app = i.status.as_ref().map(|s| s.app.clone());
    if let Some(app) = app.filter(|a| !a.is_empty()) {
        return Some(app);
    }
    let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    i.foreground
        .as_deref()
        .map(base)
        .into_iter()
        .chain(i.command.split_whitespace().next().map(base))
        .find(|n| crate::agents::is_agent(n))
}

/// Running agents, the ones in this repository first, then new ones.
pub fn choices(root: &Path, running: &[Info], installed: &[String]) -> Vec<Choice> {
    let mut list: Vec<(bool, Choice)> = running
        .iter()
        .filter(|i| i.state == "live")
        .filter_map(|i| {
            let app = agent_in(i)?;
            let dir = i.where_.as_deref().unwrap_or(&i.cwd);
            let here = Path::new(dir)
                .canonicalize()
                .is_ok_and(|d| d.starts_with(root));
            let state = i.status.as_ref().map(|s| s.state.to_string());
            let folder = Path::new(dir)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut label = crate::agents::display_name(&app);
            let title = i.title.trim();
            if !title.is_empty() && !title.eq_ignore_ascii_case(&label) {
                let short: String = title.chars().take(40).collect();
                label.push_str(&format!(" · {short}"));
            }
            let detail = [state.unwrap_or_default(), folder]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            let to = To::Terminal(i.id.clone());
            Some((here, Choice { label, detail, to }))
        })
        .collect();
    list.sort_by_key(|(here, _)| !here);
    let mut out: Vec<Choice> = list.into_iter().map(|(_, c)| c).collect();
    out.extend(installed.iter().map(|a| Choice {
        label: format!("New {}", crate::agents::display_name(a)),
        detail: "in a new tab".into(),
        to: To::New(a.clone()),
    }));
    out.push(Choice {
        label: "Copy as text".into(),
        detail: "for any other agent".into(),
        to: To::Copy,
    });
    out
}

pub fn find(root: &Path) -> Vec<Choice> {
    let running = core()
        .and_then(|c| c.call(Op::Ls { all: false }).map_err(|e| e.message))
        .and_then(|v| serde_json::from_value::<Vec<Info>>(v).map_err(|e| e.to_string()))
        .unwrap_or_default();
    // Without the core there is nowhere to start one.
    let installed = if crate::daemon::connect_existing().is_some() {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        crate::agents::installed(&shell, Duration::from_secs(6)).0
    } else {
        Vec::new()
    };
    choices(root, &running, &installed)
}

pub fn send(root: &Path, to: &To, text: &str) -> Result<String, String> {
    match to {
        To::Terminal(t) => {
            core()?
                .call(Op::Send {
                    t: t.clone(),
                    text: text.to_string(),
                    no_enter: false,
                    force: false,
                    from: None,
                })
                .map_err(|e| e.message)?;
            Ok("Sent".into())
        }
        To::New(agent) => {
            let user = crate::config::UserLayer::load();
            let chat = user.config.agent_view != "terminal" && crate::chat::supports(agent);
            let argv = match chat {
                true => ring(&["chat", agent, text])?,
                false => vec![agent.clone()],
            };
            let name = crate::agents::display_name(agent);
            let task = (!chat).then(|| text.to_string());
            Ok(match run_in_tab(argv, &name, root, task)? {
                (_, true) => format!("{name} started in a new tab"),
                (id, false) => format!("{name} started ({id})"),
            })
        }
        To::Copy => Ok(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_of_this_repository_come_first() {
        let t = crate::review::repo::tests::repo("agents");
        let info = |id: &str, cwd: &str, command: &str, app: &str| Info {
            id: id.into(),
            cwd: cwd.into(),
            command: command.into(),
            state: "live".into(),
            status: (!app.is_empty()).then(|| crate::engine::status::Report {
                app: app.into(),
                ..Default::default()
            }),
            ..Info::default()
        };
        let here = t.0.to_string_lossy();
        let l = choices(
            &t.0,
            &[
                info("t1", "/", "zsh", "codex"),
                info("t2", &here, "zsh", ""),
                info("t3", &here, "claude --resume x", ""),
            ],
            &["claude".into()],
        );
        let to: Vec<_> = l.iter().map(|c| c.to.clone()).collect();
        assert_eq!(
            to,
            [
                To::Terminal("t3".into()),
                To::Terminal("t1".into()),
                To::New("claude".into()),
                To::Copy
            ]
        );
    }
}
