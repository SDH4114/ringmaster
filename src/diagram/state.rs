//! Reads Mermaid's state diagrams into the boxes and links of a flowchart.
//! Syntax: https://mermaid.js.org/syntax/stateDiagram.html

use super::graph::{Dir, Edge, Form, Graph, Group, Line, Maker, Tip};
use super::mermaid::{self, Source};

pub fn parse(s: &Source) -> Option<Graph> {
    let mut lines = s
        .lines
        .iter()
        .map(|l| l.trim().trim_end_matches(';').trim());
    if !matches!(lines.next()?, "stateDiagram-v2" | "stateDiagram") {
        return None;
    }
    let mut p = Parser {
        make: Maker::new(Dir::Down),
        notes: 0,
    };
    while let Some(l) = lines.next() {
        // A note of several lines ends with "end note".
        if let Some((of, None)) = note(l) {
            let mut text = Vec::new();
            loop {
                match lines.next()? {
                    "end note" => break,
                    t => text.push(t),
                }
            }
            p.note(&of, &text.join("\n"))?;
            continue;
        }
        p.line(l)?;
    }
    p.make.finish()
}

/// `note right of X : text` → the state and the text, if it is there.
fn note(l: &str) -> Option<(String, Option<String>)> {
    let rest = l.strip_prefix("note ")?.trim();
    let rest = rest
        .strip_prefix("right of ")
        .or(rest.strip_prefix("left of "))?;
    Some(match rest.split_once(':') {
        Some((of, t)) => (of.trim().into(), Some(t.trim().into())),
        None => (rest.trim().into(), None),
    })
}

struct Parser {
    make: Maker,
    notes: usize,
}

fn is_name(s: &str) -> bool {
    let ok = |c: char| c.is_alphanumeric() || "_-.".contains(c);
    s.starts_with(|c: char| c.is_alphanumeric() || c == '_') && s.chars().all(ok)
}

impl Parser {
    fn line(&mut self, l: &str) -> Option<()> {
        if let Some((of, Some(text))) = note(l) {
            return self.note(&of, &text);
        }
        let (first, rest) = mermaid::word(l);
        match first {
            "}" if rest.is_empty() => return self.make.close(),
            "direction" => {
                self.make.turn(Dir::parse(rest)?);
                return Some(());
            }
            "classDef" | "class" | "style" | "accTitle:" | "accDescr:" => return Some(()),
            "hide" if rest == "empty description" => return Some(()),
            "state" => return self.state(rest),
            _ => {}
        }
        let (states, text) = match l.split_once(':') {
            // a:::class
            Some((s, t)) if !t.starts_with(':') => (s, t),
            _ => (l, ""),
        };
        let text = mermaid::label(text)?;
        if let Some((a, b)) = states.split_once("-->") {
            let (from, to) = (self.end(a, true)?, self.end(b, false)?);
            return self.make.edge(Edge {
                from,
                to,
                text,
                end: Tip::Arrow,
                len: 1,
                ..Edge::default()
            });
        }
        let n = self.named(states)?;
        if !text.is_empty() {
            self.make.nodes[n].text = text;
        }
        Some(())
    }

    /// A state in a transition; `[*]` is the start or the end of the
    /// states around it.
    fn end(&mut self, s: &str, start: bool) -> Option<usize> {
        if s.trim() != "[*]" {
            return self.named(s);
        }
        let around = self.make.open.last().map_or(0, |g| g + 1);
        let (side, form) = match start {
            true => ("start", Form::Start),
            false => ("end", Form::End),
        };
        let n = self.make.node(&format!("[{side} {around}]"))?;
        self.shape(n, form, "");
        Some(n)
    }

    fn named(&mut self, s: &str) -> Option<usize> {
        let id = s.split(":::").next()?.trim();
        if !is_name(id) {
            return None;
        }
        let n = self.make.node(id)?;
        if self.make.nodes[n].form == Form::Rect {
            self.make.nodes[n].form = Form::Round;
        }
        Some(n)
    }

    fn shape(&mut self, n: usize, form: Form, text: &str) {
        self.make.nodes[n].form = form;
        self.make.nodes[n].text = text.into();
    }

    /// What follows `state`.
    fn state(&mut self, rest: &str) -> Option<()> {
        for (mark, form) in [
            ("<<choice>>", Form::Diamond),
            ("<<fork>>", Form::Bar),
            ("<<join>>", Form::Bar),
        ] {
            if let Some(id) = rest.strip_suffix(mark) {
                let n = self.named(id)?;
                self.shape(n, form, "");
                return Some(());
            }
        }
        let (rest, opens) = match rest.strip_suffix('{') {
            Some(r) => (r.trim(), true),
            None => (rest, false),
        };
        let (id, title) = match rest.strip_prefix('"') {
            Some(t) => {
                let (title, id) = t.split_once('"')?;
                (id.trim().strip_prefix("as ")?.trim(), title)
            }
            None => (rest, rest),
        };
        let title = mermaid::label(title)?;
        if !is_name(id) {
            return None;
        }
        if opens {
            // Told about before: "Name: A longer name".
            let told = self.make.nodes.iter().find(|n| n.id == id);
            let title = told.map_or(title.clone(), |n| match n.text == n.id {
                true => title,
                false => n.text.clone(),
            });
            return self.make.begin(Group {
                id: id.into(),
                title,
                ..Group::default()
            });
        }
        let n = self.named(id)?;
        self.make.nodes[n].text = title;
        Some(())
    }

    fn note(&mut self, of: &str, text: &str) -> Option<()> {
        let to = self.named(of)?;
        self.notes += 1;
        let n = self.make.node(&format!("[note {}]", self.notes))?;
        let text = mermaid::label(text)?;
        self.shape(n, Form::Note, &text);
        self.make.edge(Edge {
            from: to,
            to: n,
            line: Line::Dotted,
            len: 1,
            ..Edge::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::graph::End;
    use super::*;

    fn read(text: &str) -> Option<Graph> {
        parse(&mermaid::source(text)?)
    }

    #[test]
    fn states_are_boxes() {
        let g = read(
            "stateDiagram-v2\n [*] --> Idle\n Idle --> Busy: a job\n state \"At work\" as Busy\n\
             Busy --> check\n state check <<choice>>\n check --> [*] : done\n\
             state Busy2 {\n [*] --> x\n x --> [*]\n }\n Idle --> Busy2\n\
             note right of Idle: Waits\n note left of Busy\n two\n lines\n end note",
        )
        .expect("read");
        let text = |id: &str| {
            let n = g.nodes.iter().find(|n| n.id == id).expect("a state");
            (n.form, n.text.clone())
        };
        assert_eq!(text("Busy"), (Form::Round, "At work".into()));
        assert_eq!(text("check"), (Form::Diamond, String::new()));
        assert_eq!(text("[start 0]").0, Form::Start);
        assert_eq!(text("[start 1]").0, Form::Start);
        assert_eq!(text("[note 2]"), (Form::Note, "two\nlines".into()));
        assert_eq!(g.edges[1].text, "a job");
        assert!(g.edges.iter().any(|e| e.b == End::Group(0)));
    }

    #[test]
    fn what_is_not_known_is_no_diagram() {
        for t in [
            "stateDiagram-v2\nstate A {\n[*] --> x\n--\n[*] --> y\n}",
            "stateDiagram-v2\nA -> B",
            "stateDiagram-v2\nstate A {\nB",
            "stateDiagram-v2\nnote right of A\nnever ends",
            "stateDiagram-v2",
        ] {
            assert!(read(t).is_none(), "{t}");
        }
    }
}
