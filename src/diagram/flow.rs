//! Reads Mermaid's flowcharts (`flowchart`, `graph`) into a `Graph`.
//! Syntax: https://mermaid.js.org/syntax/flowchart.html
//! Whatever isn't known here makes the whole text not a diagram.

use std::collections::{HashMap, HashSet};

use super::graph::{Dir, Edge, Form, Graph, Group, Line, Maker, Tip};
use super::mermaid::{self, Source};

pub fn parse(s: &Source) -> Option<Graph> {
    let text = s.lines.join("\n");
    let mut statements = statements(&text)?.into_iter();
    let head = statements.next()?;
    let (kind, rest) = mermaid::word(&head);
    if !matches!(kind, "flowchart" | "graph" | "flowchart-elk") {
        return None;
    }
    let mut p = Parser {
        make: Maker::new(if rest.is_empty() {
            Dir::Down
        } else {
            Dir::parse(rest)?
        }),
        styles: HashMap::new(),
        classes: Vec::new(),
        links: HashSet::new(),
        aside: false,
    };
    for s in statements {
        p.statement(s.trim())?;
    }
    for (node, class) in std::mem::take(&mut p.classes) {
        if let Some(c) = p.styles.get(&class) {
            p.make.nodes[node].color = *c;
        }
    }
    if let Some(Some(c)) = p.styles.get("default") {
        for n in p.make.nodes.iter_mut().filter(|n| n.color.is_none()) {
            n.color = Some(*c);
        }
    }
    p.make.finish()
}

/// Lines and what `;` separates, but not inside quotes or brackets.
fn statements(text: &str) -> Option<Vec<String>> {
    let mut out = vec![String::new()];
    let (mut quoted, mut deep) = (false, 0i32);
    for c in text.chars() {
        let last = out.last_mut()?;
        match c {
            '"' => quoted = !quoted,
            '[' | '{' | '(' if !quoted => deep += 1,
            ']' | '}' | ')' if !quoted => deep -= 1,
            '\n' if !quoted => {
                deep = 0;
                out.push(String::new());
                continue;
            }
            ';' if !quoted && deep <= 0 && !mermaid::ends_in_code(last) => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        last.push(c);
    }
    out.retain(|s| !s.trim().is_empty());
    (!quoted).then_some(out)
}

struct Parser {
    make: Maker,
    styles: HashMap<String, Option<u32>>,
    classes: Vec<(usize, String)>,
    /// Names of links (`e1@-->`).
    links: HashSet<String>,
    /// Inside `accDescr { ... }`.
    aside: bool,
}

/// How a link is drawn, and where it ends in the text.
struct Tail {
    end: usize,
    tip: Tip,
    len: usize,
}

struct Cur<'a> {
    c: &'a [char],
    i: usize,
}

impl Cur<'_> {
    fn at(&self, k: usize) -> Option<char> {
        self.c.get(k).copied()
    }

    fn peek(&self) -> Option<char> {
        self.at(self.i)
    }

    fn blank(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.i += 1;
        }
    }

    fn has(&self, k: usize, s: &str) -> bool {
        s.chars()
            .enumerate()
            .all(|(n, c)| self.at(k + n) == Some(c))
    }

    fn take(&mut self, s: &str) -> bool {
        let there = self.has(self.i, s);
        if there {
            self.i += s.chars().count();
        }
        there
    }

    fn slice(&self, a: usize, z: usize) -> String {
        self.c[a..z].iter().collect()
    }

    /// The name of a box, up to where a link or its shape begins.
    fn id(&mut self) -> Option<String> {
        let from = self.i;
        while let Some(c) = self.peek() {
            let next = self.at(self.i + 1);
            let ok = match c {
                '-' => !matches!(next, Some('-' | '.' | '>') | None),
                '=' => next != Some('=') && self.i > from,
                c => c.is_alphanumeric() || "_./*+!?'$#%\\".contains(c),
            };
            if !ok {
                break;
            }
            self.i += 1;
        }
        (self.i > from).then(|| self.slice(from, self.i))
    }

    /// Text up to `close`, from `self.i` on; quoted, or with brackets in
    /// pairs. Leaves `self.i` after it.
    fn body(&mut self, close: &str) -> Option<String> {
        let mut k = self.i;
        while self.at(k).is_some_and(char::is_whitespace) {
            k += 1;
        }
        if self.at(k) == Some('"') {
            let end = (k + 1..self.c.len()).find(|j| self.c[*j] == '"')?;
            let text = self.slice(k + 1, end);
            self.i = end + 1;
            self.blank();
            return self.take(close).then_some(text);
        }
        let mut deep = 0;
        for j in k..self.c.len() {
            if deep == 0 && self.has(j, close) {
                let text = self.slice(k, j);
                self.i = j + close.chars().count();
                return Some(text);
            }
            match self.c[j] {
                '"' => return None,
                '(' | '[' | '{' => deep += 1,
                ')' | ']' | '}' => deep -= 1,
                _ => {}
            }
            if deep < 0 {
                return None;
            }
        }
        None
    }

    /// What stands in `@{ ... }`, from `self.i` on.
    fn settings(&mut self) -> Option<String> {
        let mut quoted = false;
        let end = (self.i..self.c.len()).find(|j| {
            quoted ^= self.c[*j] == '"';
            !quoted && self.c[*j] == '}'
        })?;
        let text = self.slice(self.i, end);
        self.i = end + 1;
        Some(text)
    }

    /// The end of a link at `k`: `-->`, `---`, `==>`, `.->`, `--x`.
    fn tail(&self, k: usize, line: Line) -> Option<Tail> {
        let mut j = k;
        let count = |j: &mut usize, c: char| {
            let from = *j;
            while self.at(*j) == Some(c) {
                *j += 1;
            }
            *j - from
        };
        let tip = |j: usize| match self.at(j) {
            Some('>') => Some(Tip::Arrow),
            Some('x') => Some(Tip::Cross),
            Some('o') => Some(Tip::Circle),
            _ => None,
        };
        let len = if line == Line::Dotted {
            count(&mut j, '-');
            let dots = count(&mut j, '.');
            if j - k > dots + 1 || dots == 0 || count(&mut j, '-') != 1 {
                return None;
            }
            dots
        } else {
            let n = count(&mut j, if line == Line::Thick { '=' } else { '-' });
            let least = if tip(j).is_some() { 2 } else { 3 };
            if n < least {
                return None;
            }
            n + 1 - least
        };
        let found = tip(j);
        Some(Tail {
            end: j + usize::from(found.is_some()),
            tip: found.unwrap_or(Tip::None),
            len,
        })
    }

    /// Where a link begins at `k`: its start, whether it has one.
    fn opens(&self, k: usize) -> Option<(usize, Tip, Line)> {
        let (k, tip) = match self.at(k)? {
            '<' => (k + 1, Tip::Arrow),
            'x' => (k + 1, Tip::Cross),
            'o' => (k + 1, Tip::Circle),
            _ => (k, Tip::None),
        };
        let line = [
            ("--", Line::Solid),
            ("==", Line::Thick),
            ("-.", Line::Dotted),
        ];
        let found = line.iter().find(|(s, _)| self.has(k, s))?;
        Some((k, tip, found.1))
    }

    fn link(&mut self) -> Option<(Edge, Option<String>)> {
        // e1@-->
        let from = self.i;
        let mut name = None;
        if let Some(id) = self.id()
            && self.take("@")
            && self.peek() != Some('{')
        {
            name = Some(id);
        } else {
            self.i = from;
        }
        let mut edge = Edge::default();
        if self.has(self.i, "~~~") {
            let from = self.i;
            while self.peek() == Some('~') {
                self.i += 1;
            }
            edge.line = Line::Hidden;
            edge.len = self.i - from - 2;
            return Some((edge, name));
        }
        let (at, tip, line) = self.opens(self.i)?;
        (edge.start, edge.line) = (tip, line);
        let tail = match self.tail(at, line) {
            Some(t) => t,
            None => {
                // -- text -->
                let from = at + 2;
                let mut quoted = false;
                let mut found = None;
                for j in from..self.c.len() {
                    match self.c[j] {
                        '"' => quoted = !quoted,
                        _ if quoted || j == from => {}
                        '-' | '=' | '.' => found = self.tail(j, line).map(|t| (j, t)),
                        _ => {}
                    }
                    if found.is_some() {
                        break;
                    }
                }
                let (j, t) = found?;
                edge.text = mermaid::label(&self.slice(from, j))?;
                if edge.text.is_empty() {
                    return None;
                }
                t
            }
        };
        self.i = tail.end;
        (edge.end, edge.len) = (tail.tip, tail.len);
        self.blank();
        if self.take("|") {
            edge.text = mermaid::label(&self.body("|")?)?;
        }
        Some((edge, name))
    }
}

/// How shapes open and close, those that begin alike with the longer first.
const FORMS: [(&str, &str, Form); 13] = [
    ("(((", ")))", Form::Double),
    ("((", "))", Form::Circle),
    ("([", "])", Form::Stadium),
    ("(-", "-)", Form::Ellipse),
    ("(", ")", Form::Round),
    ("[[", "]]", Form::Subroutine),
    ("[(", ")]", Form::Cylinder),
    ("[/", "]", Form::LeanRight),
    ("[\\", "]", Form::LeanLeft),
    ("[", "]", Form::Rect),
    ("{{", "}}", Form::Hexagon),
    ("{", "}", Form::Diamond),
    (">", "]", Form::Flag),
];

/// A shape by its name in `A@{ shape: rect }`.
fn named(shape: &str) -> Option<Form> {
    Some(match shape {
        "rect" | "rectangle" | "proc" | "process" => Form::Rect,
        "rounded" | "event" => Form::Round,
        "stadium" | "pill" | "terminal" => Form::Stadium,
        "fr-rect" | "framed-rectangle" | "subproc" | "subprocess" | "subroutine" => {
            Form::Subroutine
        }
        "cyl" | "cylinder" | "database" | "db" => Form::Cylinder,
        "circle" | "circ" => Form::Circle,
        "dbl-circ" | "double-circle" => Form::Double,
        "diam" | "diamond" | "decision" | "question" => Form::Diamond,
        "hex" | "hexagon" | "prepare" => Form::Hexagon,
        "lean-r" | "lean-right" | "in-out" => Form::LeanRight,
        "lean-l" | "lean-left" | "out-in" => Form::LeanLeft,
        "odd" => Form::Flag,
        "ellipse" => Form::Ellipse,
        _ => return None,
    })
}

impl Parser {
    fn statement(&mut self, s: &str) -> Option<()> {
        if self.aside {
            self.aside = !s.contains('}');
            return Some(());
        }
        let (first, rest) = mermaid::word(s);
        match first {
            "end" if rest.is_empty() => return self.make.close(),
            "subgraph" => return self.subgraph(rest),
            "direction" => {
                let g = *self.make.open.last()?;
                self.make.groups[g].dir = Some(Dir::parse(rest)?);
                return Some(());
            }
            // Colors of links and what a click does aren't shown.
            "linkStyle" | "click" => return Some(()),
            "classDef" => {
                let (names, style) = mermaid::word(rest);
                for n in names.split(',') {
                    self.styles.insert(n.trim().into(), mermaid::fill(style));
                }
                return Some(());
            }
            "class" => {
                let (nodes, class) = rest.rsplit_once(char::is_whitespace)?;
                for n in nodes.split(',').map(str::trim) {
                    if !self.links.contains(n) {
                        let n = self.make.node(n)?;
                        self.classes.push((n, class.trim_end_matches(';').into()));
                    }
                }
                return Some(());
            }
            "style" => {
                let (nodes, style) = mermaid::word(rest);
                for n in nodes.split(',').map(str::trim) {
                    let n = self.make.node(n)?;
                    self.make.nodes[n].color = mermaid::fill(style);
                }
                return Some(());
            }
            _ => {}
        }
        if s.starts_with("accTitle") || s.starts_with("accDescr") {
            self.aside = s.contains('{') && !s.contains('}');
            return Some(());
        }
        let c: Vec<char> = s.chars().collect();
        let mut cur = Cur { c: &c, i: 0 };
        let mut from = self.row(&mut cur)?;
        loop {
            cur.blank();
            if cur.peek().is_none() {
                return Some(());
            }
            let (edge, name) = cur.link()?;
            self.links.extend(name);
            cur.blank();
            let to = self.row(&mut cur)?;
            for a in &from {
                for b in &to {
                    self.make.edge(Edge {
                        from: *a,
                        to: *b,
                        ..edge.clone()
                    })?;
                }
            }
            from = to;
        }
    }

    fn subgraph(&mut self, rest: &str) -> Option<()> {
        let c: Vec<char> = rest.chars().collect();
        let mut cur = Cur { c: &c, i: 0 };
        let (id, title) = match rest.split_once('[') {
            Some((id, _)) if rest.ends_with(']') && !id.contains('"') => {
                cur.i = id.chars().count() + 1;
                let title = cur.body("]")?;
                if cur.peek().is_some() {
                    return None;
                }
                (id.trim().to_string(), mermaid::label(&title)?)
            }
            _ => {
                let title = mermaid::label(rest)?;
                (title.clone(), title)
            }
        };
        self.make.begin(Group {
            id,
            title,
            ..Group::default()
        })
    }

    /// `A & B[text]`
    fn row(&mut self, cur: &mut Cur) -> Option<Vec<usize>> {
        let mut out = Vec::new();
        loop {
            cur.blank();
            let n = self.vertex(cur)?;
            out.extend(n);
            let was = cur.i;
            cur.blank();
            if !cur.take("&") {
                cur.i = was;
                return Some(out);
            }
        }
    }

    /// One box; None inside = what was told about a link by its name.
    fn vertex(&mut self, cur: &mut Cur) -> Option<Option<usize>> {
        let id = cur.id()?;
        if id == "end" {
            return None;
        }
        let mut form = None;
        let mut text = None;
        if cur.has(cur.i, "@{") {
            cur.i += 2;
            let told = cur.settings()?;
            if self.links.contains(&id) {
                return Some(None);
            }
            for (k, v) in settings(&told)? {
                match k.as_str() {
                    "shape" => form = Some(named(&v)?),
                    "label" => text = Some(mermaid::label(&v)?),
                    _ => return None,
                }
            }
        } else {
            let from = cur.i;
            for (open, close, shape) in FORMS {
                cur.i = from;
                if !cur.take(open) {
                    continue;
                }
                let Some(mut t) = cur.body(close) else {
                    continue;
                };
                let mut shape = shape;
                if matches!(shape, Form::LeanRight | Form::LeanLeft) {
                    // [/a/] [/a\] [\a\] [\a/]; "[/users]" is a plain box.
                    shape = match (shape, t.pop()) {
                        (Form::LeanRight, Some('/')) => Form::LeanRight,
                        (Form::LeanRight, Some('\\')) => Form::Trap,
                        (_, Some('\\')) => Form::LeanLeft,
                        (_, Some('/')) => Form::TrapDown,
                        _ => continue,
                    };
                }
                (form, text) = (Some(shape), Some(mermaid::label(&t)?));
                break;
            }
            if form.is_none() {
                cur.i = from;
            }
        }
        let n = self.make.node(&id)?;
        let node = &mut self.make.nodes[n];
        if let Some(t) = text {
            node.text = t;
        }
        if let Some(f) = form {
            node.form = f;
            node.told = true;
        }
        if cur.take(":::") {
            let class = cur.id()?;
            self.classes.push((n, class));
        }
        Some(Some(n))
    }
}

/// `shape: rect, label: "a, b"`
fn settings(s: &str) -> Option<Vec<(String, String)>> {
    let mut parts = vec![String::new()];
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' | '\n' if !quoted => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        parts.last_mut()?.push(c);
    }
    let parts = parts.iter().filter(|p| !p.trim().is_empty());
    parts
        .map(|p| {
            let (k, v) = p.split_once(':')?;
            let bare = |s: &str| s.trim().trim_matches('"').to_string();
            Some((bare(k), bare(v)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::graph::End;
    use super::*;

    fn read(text: &str) -> Option<Graph> {
        parse(&mermaid::source(text)?)
    }

    /// "A[text] -->|label| B" for each edge.
    fn told(text: &str) -> Vec<String> {
        let g = read(text).unwrap_or_else(|| panic!("not read: {text}"));
        let name = |e: End| match e {
            End::Node(n) => format!("{:?}:{}", g.nodes[n].form, g.nodes[n].text),
            End::Group(n) => format!("group:{}", g.groups[n].title),
        };
        let edge = |e: &Edge| {
            let how = format!("{:?}{:?}{:?}{}", e.start, e.line, e.end, e.len);
            format!("{} {how} '{}' {}", name(e.a), e.text, name(e.b))
        };
        g.edges.iter().map(edge).collect()
    }

    #[test]
    fn boxes_and_links_are_read() {
        assert_eq!(
            told("graph TD\n A[Start here] -->|yes| B{Is it?}; B-- no -->C((x))"),
            [
                "Rect:Start here NoneSolidArrow1 'yes' Diamond:Is it?",
                "Diamond:Is it? NoneSolidArrow1 'no' Circle:x"
            ]
        );
        assert_eq!(
            told("flowchart LR\nA & B --> C & D").len(),
            4,
            "every one with every one"
        );
        assert_eq!(
            told("graph\na-b-.->c\nd == thick ==> e\nf<-->g\nh ----> i\nj ~~~ k\nl --x m o--o n"),
            [
                "Rect:a-b NoneDottedArrow1 '' Rect:c",
                "Rect:d NoneThickArrow1 'thick' Rect:e",
                "Rect:f ArrowSolidArrow1 '' Rect:g",
                "Rect:h NoneSolidArrow3 '' Rect:i",
                "Rect:j NoneHiddenNone1 '' Rect:k",
                "Rect:l NoneSolidCross1 '' Rect:m",
                "Rect:m CircleSolidCircle1 '' Rect:n",
            ]
        );
        assert_eq!(
            told(
                "graph LR\nA -. v1.2 .-> B\nC --- D\nE -->|\"a | b\"| F\nG e1@--> H\ne1@{ animate: true }"
            ),
            [
                "Rect:A NoneDottedArrow1 'v1.2' Rect:B",
                "Rect:C NoneSolidNone1 '' Rect:D",
                "Rect:E NoneSolidArrow1 'a | b' Rect:F",
                "Rect:G NoneSolidArrow1 '' Rect:H",
            ]
        );
    }

    #[test]
    fn every_shape_is_known() {
        let g = read(
            "graph TD\na[r]\nb(r)\nc([r])\nd[[r]]\ne[(r)]\nf((r))\ng>r]\nh{r}\ni{{r}}\nj[/r/]\n\
             k[\\r\\]\nl[/r\\]\nm[\\r/]\nn(((r)))\no[/api/users]\np[call (now)]\n\
             q@{ shape: cyl, label: \"r, s\" }\nr[\"a\nb\"]",
        )
        .expect("read");
        let forms: Vec<Form> = g.nodes.iter().map(|n| n.form).collect();
        use Form::*;
        assert_eq!(
            forms,
            [
                Rect, Round, Stadium, Subroutine, Cylinder, Circle, Flag, Diamond, Hexagon,
                LeanRight, LeanLeft, Trap, TrapDown, Double, Rect, Rect, Cylinder, Rect
            ]
        );
        let texts: Vec<&str> = g.nodes[14..].iter().map(|n| n.text.as_str()).collect();
        assert_eq!(texts, ["/api/users", "call (now)", "r, s", "a\nb"]);
    }

    #[test]
    fn groups_hold_what_is_named_in_them() {
        let g = read(
            "flowchart TB\n c1-->a2\n subgraph one [First one]\n direction LR\n a1-->a2\n end\n\
             subgraph two\n subgraph three\n b1\n end\n b2\n end\n one --> two\n style a1 fill:#f00\n\
             classDef hot fill:#0f0\n class b1,b2 hot",
        )
        .expect("read");
        let of = |id: &str| {
            let n = g.nodes.iter().find(|n| n.id == id).expect("a node");
            n.group.map(|g| g + 1)
        };
        assert_eq!(
            [of("c1"), of("a1"), of("a2"), of("b1"), of("b2")],
            [None, Some(1), Some(1), Some(3), Some(2)]
        );
        assert_eq!(g.groups[0].title, "First one");
        assert_eq!(g.groups[0].dir, Some(Dir::Right));
        assert_eq!(g.groups[2].parent, Some(1));
        let colors: Vec<_> = g.nodes.iter().filter_map(|n| n.color).collect();
        assert_eq!(colors, [0xff0000, 0x00ff00, 0x00ff00]);
        let last = g.edges.last().expect("an edge");
        assert_eq!((last.a, last.b), (End::Group(0), End::Group(1)));
    }

    #[test]
    fn what_is_not_known_is_no_diagram() {
        for t in [
            "graph XY\nA-->B",
            "graph TD\nA --> ",
            "graph TD\nA -> B",
            "graph TD\nA[open --> B",
            "graph TD\nsubgraph x\nA",
            "graph TD\nend",
            "graph TD\nA@{ shape: hourglass }",
            "graph TD\nA@{ icon: x }",
            "graph TD\nA --> end",
            "graph TD\nsubgraph x\nA\nend\nx --> A",
            "graph TD\nplease draw this",
            "graph TD\nA: text",
            "graph TD",
        ] {
            assert!(read(t).is_none(), "{t}");
        }
    }
}
