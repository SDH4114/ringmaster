//! OSC 7501, the program status protocol used by Herdr: an agent tells the
//! terminal it is `idle`, `working`, `done`, `blocked` or in `error`.
//! `ESC ] 7501 ; state=working:app=claude-code:progress=40 ST`; `title`
//! and `msg` are base64; `id` names a child record; `state=clear` removes
//! records. Ringmaster stores what the program says and never guesses.

use serde::{Deserialize, Serialize};

use super::grid::base64_decode;

pub const STATES: &[&str] = &["idle", "working", "done", "blocked", "error", "clear"];

/// Reply to `ESC ] 7501 ; ? ST` (does this terminal speak the protocol?).
pub const QUERY_REPLY: &str = "\x1b]7501;?:states=idle,working,done,blocked,error,clear\x1b\\";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub state: String,
    /// permission, question or auth (when blocked), limit (at its plan's
    /// usage limit: working = goes on by itself when it resets), queue (a
    /// helper that waits for a place, idle).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub msg: String,
    /// Child record id (a subagent); empty = the program itself.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// The agent's session, when it says (to continue it elsewhere).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
}

impl Report {
    /// The state for people: "paused" is an agent that waits for its usage
    /// limit to reset, and needs nobody; "queued" one that hasn't started.
    pub fn shown(&self) -> &str {
        match (self.state.as_str(), self.kind.as_deref()) {
            ("working", Some("limit")) => "paused",
            ("idle", Some("queue")) => "queued",
            (state, _) => state,
        }
    }

    /// Most reports don't name the session: it stays the one said before
    /// by the same agent.
    pub fn keep_session(mut self, before: Option<&Report>) -> Report {
        if self.session.is_empty()
            && let Some(b) = before
            && b.app == self.app
        {
            self.session = b.session.clone();
        }
        self
    }
}

/// Parses the part after `7501;`. None for unknown states or junk.
pub fn parse(data: &str) -> Option<Report> {
    let mut r = Report::default();
    for field in data.split(':') {
        let (k, v) = field.split_once('=')?;
        let text = || {
            base64_decode(v)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default()
        };
        match k {
            "state" => r.state = v.to_string(),
            "kind" => r.kind = Some(v.to_string()).filter(|k| !k.is_empty()),
            "progress" => r.progress = v.parse::<u8>().ok().map(|p| p.min(100)),
            "app" => r.app = v.to_string(),
            "title" => r.title = text(),
            "msg" => r.msg = text(),
            "id" => r.id = v.to_string(),
            "session" => r.session = v.to_string(),
            _ => {}
        }
    }
    STATES.contains(&r.state.as_str()).then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_reports() {
        let r = parse("state=working:app=claude-code:progress=40").unwrap();
        assert_eq!(
            (r.state.as_str(), r.app.as_str(), r.progress),
            ("working", "claude-code", Some(40))
        );
        let r = parse("state=blocked:kind=permission:id=a/b:msg=QXBwbHk/").unwrap();
        assert_eq!(
            (r.kind.as_deref(), r.id.as_str(), r.msg.as_str()),
            (Some("permission"), "a/b", "Apply?")
        );
        assert_eq!(parse("state=clear").unwrap().state, "clear");
        let first = parse("state=idle:app=claude:session=ab-1").unwrap();
        let next = parse("state=working:app=claude").unwrap();
        assert_eq!(next.clone().keep_session(Some(&first)).session, "ab-1");
        let other = Report {
            app: "codex".into(),
            ..first
        };
        assert_eq!(next.keep_session(Some(&other)).session, "");
        assert!(parse("state=bogus").is_none());
        assert!(parse("junk").is_none());
    }
}
