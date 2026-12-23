//! Test bench for the protocols: feeds an adapter the agent's lines and
//! shows the chat that comes out as short text lines.

use serde_json::Value;

use super::model::{Ask, Chat, Choice, Kind, Status};
use super::{Adapter, Answer, Out};

pub struct Talk<A> {
    pub a: A,
    pub chat: Chat,
    /// What the last call wanted besides changes and lines.
    pub last: Out,
    /// Every line from the agent comes 100 ms after the one before.
    pub now: u64,
}

impl<A: Adapter> Talk<A> {
    /// The adapter and the lines it starts with.
    pub fn new(a: A) -> (Talk<A>, Vec<Value>) {
        let mut t = Talk {
            a,
            chat: Chat::default(),
            last: Out::default(),
            now: 1000,
        };
        let lines = t.with(|a, _, out| a.start(out));
        (t, lines)
    }

    fn with(&mut self, f: impl FnOnce(&mut A, u64, &mut Out)) -> Vec<Value> {
        let mut out = Out::default();
        f(&mut self.a, self.now, &mut out);
        for op in std::mem::take(&mut out.ops) {
            self.chat.apply(op);
        }
        let lines = std::mem::take(&mut out.lines);
        self.last = out;
        lines
    }

    pub fn line(&mut self, v: Value) -> Vec<Value> {
        self.now += 100;
        self.with(|a, now, out| a.line(&v, now, out))
    }

    pub fn lines(&mut self, all: impl IntoIterator<Item = Value>) {
        for v in all {
            self.line(v);
        }
    }

    pub fn send(&mut self, text: &str, steer: bool) -> Vec<Value> {
        self.with(|a, _, out| a.send(text, &[], steer, out))
    }

    pub fn stop(&mut self) -> Vec<Value> {
        self.with(|a, _, out| a.stop(out))
    }

    pub fn set(&mut self, id: &str, value: &str) -> Vec<Value> {
        self.with(|a, _, out| a.set(id, value, out))
    }

    /// Answers what the agent waits for by the label of a choice.
    pub fn pick(&mut self, label: &str, note: &str) -> Vec<Value> {
        let (id, ask) = self.chat.asking().expect("a question");
        let (Ask::Permission { choices, .. } | Ask::Plan { choices, .. }) = ask else {
            panic!("no choices: {ask:?}");
        };
        let choice = choices.iter().find(|c| c.label == label);
        let a = Answer {
            id: id.to_string(),
            choice: choice.expect("the choice").id.clone(),
            note: note.to_string(),
            answers: Vec::new(),
        };
        self.with(|x, _, out| x.answer(&a, out))
    }

    /// Answers the questions the agent asked.
    pub fn say(&mut self, answers: &[(&str, &[&str])]) -> Vec<Value> {
        let a = Answer {
            id: self.chat.asking().expect("a question").0.to_string(),
            answers: answers
                .iter()
                .map(|(q, p)| (q.to_string(), p.iter().map(|x| x.to_string()).collect()))
                .collect(),
            ..Answer::default()
        };
        self.with(|x, _, out| x.answer(&a, out))
    }

    /// `model=opus (default, opus, haiku)`.
    pub fn setting(&self, id: &str) -> String {
        let s = self.chat.setting(id).expect("the setting");
        let ids: Vec<&str> = s.choices.iter().map(|c| c.id.as_str()).collect();
        format!("{}={} ({})", s.id, s.value, ids.join(", "))
    }

    /// Where the turns ended: their points.
    pub fn points(&self) -> Vec<&str> {
        let ends = self.chat.items.iter().filter_map(|i| match &i.kind {
            Kind::End { point, .. } => Some(point.as_str()),
            _ => None,
        });
        ends.collect()
    }

    /// The chat, a line an item.
    pub fn show(&self) -> Vec<String> {
        self.chat.items.iter().map(|i| show(&i.kind)).collect()
    }
}

fn labels(choices: &[Choice]) -> String {
    let all = choices
        .iter()
        .map(|c| format!("{}{}", if c.no { "!" } else { "" }, c.label));
    all.collect::<Vec<_>>().join(" | ")
}

fn show(k: &Kind) -> String {
    let live = |l: &bool| if *l { " …" } else { "" };
    let status = |s: &Status| format!("{s:?}").to_lowercase();
    match k {
        Kind::User { text, steer, .. } => format!("you{}: {text}", if *steer { "+" } else { "" }),
        Kind::Text { text, live: l } => format!("says: {text}{}", live(l)),
        Kind::Thought { text, live: l, ms } => format!("thinks {ms}: {text}{}", live(l)),
        Kind::Tool(t) => {
            let mut s = format!("{:?} {} [{} {}]", t.kind, t.target, status(&t.status), t.ms);
            for d in &t.diffs {
                s.push_str(&format!(" {} +{} -{}", d.path, d.added, d.removed));
            }
            if !t.parent.is_empty() {
                s.push_str(&format!(" in {}", t.parent));
            }
            if !t.output.is_empty() {
                s.push_str(&format!(" > {}", t.output));
            }
            s
        }
        Kind::Ask {
            ask,
            answer,
            refused,
        } => {
            let mut s = match ask {
                Ask::Permission {
                    title,
                    target,
                    why,
                    choices,
                    ..
                } => format!("asks: {title} {target} ({why}) {}", labels(choices)),
                Ask::Plan { text, choices } => format!("plan: {text} {}", labels(choices)),
                Ask::Questions { questions, .. } => questions
                    .iter()
                    .map(|q| format!("question: {} {}", q.text, labels(&q.choices)))
                    .collect::<Vec<_>>()
                    .join("; "),
            };
            if let Some(a) = answer {
                s.push_str(if *refused { " => no: " } else { " => " });
                s.push_str(a);
            }
            s
        }
        Kind::Notice { text, error } => {
            format!("{}: {text}", if *error { "error" } else { "note" })
        }
        Kind::End { ms, status: st, .. } => format!("end {} {ms}", status(st)),
        Kind::Back(c) => c.words(),
    }
}
