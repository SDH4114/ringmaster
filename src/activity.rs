//! In-memory feed of status changes. No terminal output is stored.
use crate::engine::{layout::PaneId, status::Report};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum View {
    History,
    Unread,
    Attention,
    Working,
}

impl View {
    pub fn matches(self, urgency: u8) -> bool {
        match self {
            Self::Attention => urgency >= 3,
            Self::Working => urgency == 1,
            _ => false,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::History => "Agent Activity",
            Self::Unread => "Unread Agent Activity",
            Self::Attention => "Agents Needing You",
            Self::Working => "Working Agents",
        }
    }
}

#[derive(Default)]
pub struct Feed {
    pub rows: VecDeque<Event>,
}
pub struct Event {
    pub pane: PaneId,
    pub time: i64,
    pub app: String,
    pub state: &'static str,
    pub message: String,
    pub project: String,
    pub unread: bool,
}

impl Feed {
    pub fn record(
        &mut self,
        pane: PaneId,
        before: Option<&str>,
        report: &Report,
        project: &str,
        looking: bool,
    ) {
        if before == Some(report.shown()) {
            return;
        }
        let state = match report.shown() {
            "blocked" => "blocked",
            "done" => "done",
            "error" => "error",
            "paused" => "paused",
            "idle" if before == Some("working") => "done",
            _ => return,
        };
        let clean = |s: &str| {
            s.chars()
                .take(240)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
        };
        self.rows.push_front(Event {
            pane,
            time: crate::usage::now(),
            state,
            app: clean(&report.app),
            message: clean(if report.msg.is_empty() {
                &report.title
            } else {
                &report.msg
            }),
            project: clean(project),
            unread: !looking,
        });
        self.rows.truncate(200);
    }
    pub fn read(&mut self, pane: PaneId) {
        for e in &mut self.rows {
            if e.pane == pane {
                e.unread = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn report(state: &str) -> Report {
        Report {
            state: state.into(),
            app: "agent".into(),
            msg: "built\nOK".into(),
            ..Default::default()
        }
    }
    #[test]
    fn idle_after_work_is_a_completion_and_repeat_reports_are_quiet() {
        let mut feed = Feed::default();
        feed.record(1, None, &report("idle"), "one", false);
        feed.record(1, Some("idle"), &report("working"), "one", false);
        assert!(feed.rows.is_empty());
        feed.record(1, Some("working"), &report("idle"), "one", false);
        feed.record(1, Some("idle"), &report("idle"), "one", false);
        assert_eq!(feed.rows.len(), 1);
        assert_eq!(feed.rows[0].state, "done");
        assert_eq!(feed.rows[0].message, "built OK");
        assert!(feed.rows[0].unread);
        feed.record(2, None, &report("blocked"), "two", true);
        assert!(!feed.rows[0].unread);
        feed.read(1);
        assert!(feed.rows.iter().all(|i| !i.unread));
        // At its usage limit; when it goes on, that is no news.
        let paused = Report {
            kind: Some("limit".into()),
            ..report("working")
        };
        feed.record(3, Some("working"), &paused, "one", false);
        assert_eq!(feed.rows[0].state, "paused");
        feed.record(3, Some("paused"), &report("working"), "one", false);
        assert_eq!(feed.rows.len(), 3);
    }
    #[test]
    fn history_is_bounded_and_filters_live_states_separately() {
        let mut feed = Feed::default();
        for id in 0..250 {
            feed.record(id, None, &report("error"), "one", false);
        }
        assert_eq!(feed.rows.len(), 200);
        assert_eq!(feed.rows[0].pane, 249);
        assert!(View::Attention.matches(4));
        assert!(View::Attention.matches(3));
        assert!(!View::Attention.matches(2));
        assert!(View::Working.matches(1));
        assert!(!View::Working.matches(0));
    }
}
