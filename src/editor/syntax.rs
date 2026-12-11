//! Syntax colors from a small lexer per language: comments, strings,
//! numbers, keywords, types, functions, constants. Lines are colored one
//! at a time; what a line leaves open (a block comment, a long string)
//! carries to the next one through `State`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tok {
    Plain,
    Comment,
    String,
    Number,
    Keyword,
    Type,
    Function,
    Constant,
    /// Markdown headings, TOML/INI sections.
    Heading,
    /// Keys in JSON, TOML, YAML.
    Key,
    /// Rust macros / attributes, decorators, preprocessor lines.
    Meta,
}

/// What a line leaves open for the next one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Normal,
    BlockComment,
    /// A string that spans lines, closed by this many `delim` chars.
    LongString {
        delim: char,
        count: u8,
    },
    /// Inside a Markdown code fence.
    Fence,
}

pub struct Lang {
    pub name: &'static str,
    exts: &'static [&'static str],
    pub line_comment: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    /// Characters that start strings; `"""`/`'''` and backticks may span
    /// lines.
    quotes: &'static str,
    triple: bool,
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    constants: &'static [&'static str],
    /// Capitalized words are types.
    caps_are_types: bool,
    /// `#` starts a meta line (C preprocessor); `@` starts a decorator.
    hash_meta: bool,
    at_meta: bool,
    /// `name!(` is a macro (Rust).
    bang_macros: bool,
    /// Indent with tabs (Go, Makefile).
    pub tabs: bool,
    kind: Special,
}

#[derive(Clone, Copy, PartialEq)]
enum Special {
    Code,
    Markdown,
    Keys,
}

const RUST_KW: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "type", "unsafe", "use",
    "where", "while", "yield",
];
const RUST_TYPES: &[&str] = &[
    "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64",
    "i128", "isize", "f32", "f64",
];
const PY_KW: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "match", "case", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with",
    "yield", "self",
];
const JS_KW: &[&str] = &[
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "of",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "try",
    "type",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "enum",
    "implements",
    "private",
    "protected",
    "public",
    "readonly",
    "declare",
    "namespace",
    "keyof",
];
const C_KW: &[&str] = &[
    "auto",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "constexpr",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "explicit",
    "extern",
    "for",
    "friend",
    "goto",
    "if",
    "inline",
    "namespace",
    "new",
    "noexcept",
    "operator",
    "override",
    "private",
    "protected",
    "public",
    "register",
    "return",
    "sizeof",
    "static",
    "struct",
    "switch",
    "template",
    "this",
    "throw",
    "try",
    "typedef",
    "typename",
    "union",
    "using",
    "virtual",
    "volatile",
    "while",
];
const C_TYPES: &[&str] = &[
    "bool", "char", "double", "float", "int", "long", "short", "signed", "unsigned", "void",
    "size_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "int8_t", "int16_t", "int32_t",
    "int64_t", "string",
];
const GO_KW: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "map",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "type",
    "var",
];
const GO_TYPES: &[&str] = &[
    "bool",
    "byte",
    "complex64",
    "complex128",
    "error",
    "float32",
    "float64",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "rune",
    "string",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "any",
];
const SWIFT_KW: &[&str] = &[
    "actor",
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "continue",
    "default",
    "defer",
    "do",
    "else",
    "enum",
    "extension",
    "fileprivate",
    "for",
    "func",
    "guard",
    "if",
    "import",
    "in",
    "init",
    "inout",
    "internal",
    "is",
    "let",
    "mutating",
    "open",
    "private",
    "protocol",
    "public",
    "repeat",
    "return",
    "self",
    "Self",
    "static",
    "struct",
    "subscript",
    "super",
    "switch",
    "throw",
    "throws",
    "try",
    "typealias",
    "var",
    "where",
    "while",
    "some",
    "any",
    "override",
    "final",
    "lazy",
    "weak",
];
const JAVA_KW: &[&str] = &[
    "abstract",
    "break",
    "case",
    "catch",
    "class",
    "continue",
    "default",
    "do",
    "else",
    "enum",
    "extends",
    "final",
    "finally",
    "for",
    "if",
    "implements",
    "import",
    "instanceof",
    "interface",
    "new",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "throws",
    "try",
    "while",
    "fun",
    "val",
    "var",
    "when",
    "object",
    "companion",
    "data",
    "sealed",
    "override",
    "is",
    "in",
    "as",
    "suspend",
    "record",
    "yield",
];
const LUA_KW: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in", "local",
    "not", "or", "repeat", "return", "then", "until", "while",
];
const SH_KW: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "in", "function", "return", "local", "export", "set", "unset", "readonly", "source", "alias",
    "exit", "shift", "break", "continue", "echo", "printf", "cd", "eval", "exec", "trap",
];
const CSS_KW: &[&str] = &[
    "important",
    "media",
    "import",
    "keyframes",
    "supports",
    "font-face",
];
const COMMON_CONSTANTS: &[&str] = &[
    "true",
    "false",
    "null",
    "nil",
    "None",
    "True",
    "False",
    "undefined",
    "NULL",
    "nullptr",
];

const fn code(name: &'static str, exts: &'static [&'static str]) -> Lang {
    Lang {
        name,
        exts,
        line_comment: &["//"],
        block: Some(("/*", "*/")),
        quotes: "\"'",
        triple: false,
        keywords: &[],
        types: &[],
        constants: COMMON_CONSTANTS,
        caps_are_types: true,
        hash_meta: false,
        at_meta: false,
        bang_macros: false,
        tabs: false,
        kind: Special::Code,
    }
}

pub static LANGS: &[Lang] = &[
    Lang {
        keywords: RUST_KW,
        types: RUST_TYPES,
        bang_macros: true,
        hash_meta: true,
        quotes: "\"",
        ..code("Rust", &["rs"])
    },
    Lang {
        line_comment: &["#"],
        block: None,
        triple: true,
        keywords: PY_KW,
        at_meta: true,
        ..code("Python", &["py", "pyi", "pyw"])
    },
    Lang {
        keywords: JS_KW,
        quotes: "\"'`",
        at_meta: true,
        ..code("JavaScript", &["js", "mjs", "cjs", "jsx"])
    },
    Lang {
        keywords: JS_KW,
        types: &[
            "string", "number", "boolean", "any", "unknown", "never", "void", "object",
        ],
        quotes: "\"'`",
        at_meta: true,
        ..code("TypeScript", &["ts", "tsx", "mts", "cts"])
    },
    Lang {
        keywords: C_KW,
        types: C_TYPES,
        hash_meta: true,
        ..code(
            "C/C++",
            &["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "hxx", "m", "mm"],
        )
    },
    Lang {
        keywords: GO_KW,
        types: GO_TYPES,
        quotes: "\"'`",
        tabs: true,
        ..code("Go", &["go"])
    },
    Lang {
        keywords: SWIFT_KW,
        at_meta: true,
        triple: true,
        quotes: "\"",
        ..code("Swift", &["swift"])
    },
    Lang {
        keywords: JAVA_KW,
        types: &[
            "int", "long", "short", "byte", "char", "boolean", "float", "double", "void",
        ],
        at_meta: true,
        ..code(
            "Java/Kotlin",
            &["java", "kt", "kts", "scala", "groovy", "gradle"],
        )
    },
    Lang {
        line_comment: &["--"],
        block: Some(("--[[", "]]")),
        keywords: LUA_KW,
        caps_are_types: false,
        ..code("Lua", &["lua"])
    },
    Lang {
        line_comment: &["#"],
        block: None,
        keywords: SH_KW,
        caps_are_types: false,
        ..code("Shell", &["sh", "bash", "zsh", "fish", "ksh"])
    },
    Lang {
        line_comment: &["#"],
        block: None,
        keywords: &[],
        caps_are_types: false,
        triple: true,
        kind: Special::Keys,
        ..code("TOML", &["toml", "ini", "cfg", "conf", "properties"])
    },
    Lang {
        line_comment: &["#"],
        block: None,
        caps_are_types: false,
        kind: Special::Keys,
        ..code("YAML", &["yaml", "yml"])
    },
    Lang {
        line_comment: &["//"],
        caps_are_types: false,
        kind: Special::Keys,
        quotes: "\"",
        ..code("JSON", &["json", "jsonc", "json5"])
    },
    Lang {
        line_comment: &[],
        block: Some(("/*", "*/")),
        keywords: CSS_KW,
        caps_are_types: false,
        at_meta: true,
        ..code("CSS", &["css", "scss", "less"])
    },
    Lang {
        line_comment: &[],
        block: Some(("<!--", "-->")),
        caps_are_types: false,
        ..code("HTML", &["html", "htm", "xml", "svg", "vue", "svelte"])
    },
    Lang {
        line_comment: &[],
        block: Some(("<!--", "-->")),
        quotes: "",
        caps_are_types: false,
        constants: &[],
        kind: Special::Markdown,
        ..code("Markdown", &["md", "markdown"])
    },
    Lang {
        line_comment: &["#"],
        block: None,
        caps_are_types: false,
        tabs: true,
        ..code("Makefile", &["mk", "make"])
    },
];

/// Text without colors.
pub static PLAIN: Lang = Lang {
    line_comment: &[],
    block: None,
    quotes: "",
    constants: &[],
    caps_are_types: false,
    ..code("Text", &[])
};

/// The language of a file, by its name.
pub fn for_path(path: &str) -> &'static Lang {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    if lower == "makefile" || lower == "gnumakefile" {
        return &LANGS[LANGS.len() - 1];
    }
    if matches!(
        lower.as_str(),
        ".zshrc" | ".bashrc" | ".zprofile" | ".bash_profile" | ".profile" | ".zshenv"
    ) {
        return LANGS.iter().find(|l| l.name == "Shell").unwrap_or(&PLAIN);
    }
    let Some((_, ext)) = lower.rsplit_once('.') else {
        return &PLAIN;
    };
    LANGS
        .iter()
        .find(|l| l.exts.contains(&ext))
        .unwrap_or(&PLAIN)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Colors of one line: (start char, end char, token) runs, and the state
/// for the next line.
pub fn line(lang: &Lang, text: &str, state: State) -> (Vec<(usize, usize, Tok)>, State) {
    let chars: Vec<char> = text.chars().collect();
    match lang.kind {
        Special::Markdown => return markdown(&chars, state),
        Special::Code | Special::Keys => {}
    }
    let mut out: Vec<(usize, usize, Tok)> = Vec::new();
    let mut push = |s: usize, e: usize, t: Tok| {
        if e > s {
            out.push((s, e, t));
        }
    };
    let n = chars.len();
    let starts = |i: usize, pat: &str| -> bool {
        pat.chars()
            .enumerate()
            .all(|(k, p)| chars.get(i + k) == Some(&p))
    };
    let mut i = 0;
    let mut state = state;
    // What the last line left open.
    match state {
        State::BlockComment => {
            let close = lang.block.map_or("*/", |b| b.1);
            match (0..n).find(|&k| starts(k, close)) {
                Some(k) => {
                    let end = k + close.chars().count();
                    push(0, end, Tok::Comment);
                    i = end;
                    state = State::Normal;
                }
                None => {
                    push(0, n, Tok::Comment);
                    return (out, state);
                }
            }
        }
        State::LongString { delim, count } => match find_close(&chars, 0, delim, count) {
            Some(end) => {
                push(0, end, Tok::String);
                i = end;
                state = State::Normal;
            }
            None => {
                push(0, n, Tok::String);
                return (out, state);
            }
        },
        State::Normal | State::Fence => state = State::Normal,
    }
    // Keys files: a section line, then `key =` / `key:` at the start.
    if lang.kind == Special::Keys && i == 0 {
        let lead = chars.iter().take_while(|c| c.is_whitespace()).count();
        if chars.get(lead) == Some(&'[') && lang.name != "JSON" {
            let end = chars.iter().rposition(|c| *c == ']').map_or(n, |p| p + 1);
            push(lead, end, Tok::Heading);
            i = end;
        } else if lang.name != "JSON" {
            let key_end = (lead..n).find(|&k| matches!(chars[k], '=' | ':'));
            if let Some(k) = key_end
                && chars[lead..k]
                    .iter()
                    .all(|c| is_word(*c) || "-. \"'".contains(*c))
                && k > lead
                && !lang.line_comment.iter().any(|c| starts(lead, c))
            {
                push(lead, k, Tok::Key);
                i = k;
            }
        }
    }
    let mut prev_word = String::new();
    while i < n {
        let c = chars[i];
        if let Some(lc) = lang.line_comment.iter().find(|lc| starts(i, lc))
            // `#` inside a word isn't a comment in shells (a#b).
            && !(lc.starts_with('#') && i > 0 && is_word(chars[i - 1]) && lang.name == "Shell")
        {
            if lang.hash_meta && *lc == "#" {
                push(i, n, Tok::Meta);
            } else {
                push(i, n, Tok::Comment);
            }
            return (out, state);
        }
        if let Some((open, close)) = lang.block
            && starts(i, open)
        {
            let from = i + open.chars().count();
            match (from..n).find(|&k| starts(k, close)) {
                Some(k) => {
                    let end = k + close.chars().count();
                    push(i, end, Tok::Comment);
                    i = end;
                    continue;
                }
                None => {
                    push(i, n, Tok::Comment);
                    return (out, State::BlockComment);
                }
            }
        }
        if lang.hash_meta && c == '#' && lang.name != "Rust" {
            push(i, n, Tok::Meta);
            return (out, state);
        }
        if lang.hash_meta
            && lang.name == "Rust"
            && c == '#'
            && matches!(chars.get(i + 1), Some('[' | '!'))
        {
            let end = chars
                .iter()
                .rposition(|c| *c == ']')
                .map_or(n, |p| p + 1)
                .max(i + 1);
            push(i, end, Tok::Meta);
            i = end;
            continue;
        }
        if lang.at_meta && c == '@' && chars.get(i + 1).is_some_and(|c| c.is_alphabetic()) {
            let end = (i + 1..n)
                .find(|&k| !is_word(chars[k]) && chars[k] != '.')
                .unwrap_or(n);
            push(i, end, Tok::Meta);
            i = end;
            continue;
        }
        if lang.quotes.contains(c) || (c == '\'' && lang.name == "Rust") {
            // Rust lifetimes and chars: 'a is a lifetime unless closed soon.
            if c == '\'' && lang.name == "Rust" {
                let close = (i + 1..n.min(i + 4)).find(|&k| chars[k] == '\'');
                match close {
                    Some(k) if k > i + 1 || chars.get(i + 1) == Some(&'\\') => {
                        let k = if chars.get(i + 1) == Some(&'\\') {
                            (i + 2..n).find(|&k| chars[k] == '\'').unwrap_or(k)
                        } else {
                            k
                        };
                        push(i, k + 1, Tok::String);
                        i = k + 1;
                    }
                    _ => {
                        let end = (i + 1..n).find(|&k| !is_word(chars[k])).unwrap_or(n);
                        push(i, end, Tok::Type);
                        i = end;
                    }
                }
                continue;
            }
            // Apostrophes in words (shell, prose) aren't strings.
            if c == '\'' && i > 0 && is_word(chars[i - 1]) && lang.name != "Python" {
                i += 1;
                continue;
            }
            let count = if lang.triple && starts(i, &c.to_string().repeat(3)) {
                3
            } else {
                1
            };
            let multi = count == 3 || c == '`';
            match find_close(&chars, i + count, c, count as u8) {
                Some(end) => {
                    // A JSON key: a string followed by a colon.
                    let tok = if lang.name == "JSON"
                        && chars[end..].iter().find(|c| !c.is_whitespace()) == Some(&':')
                    {
                        Tok::Key
                    } else {
                        Tok::String
                    };
                    push(i, end, tok);
                    i = end;
                }
                None => {
                    push(i, n, Tok::String);
                    if multi {
                        return (
                            out,
                            State::LongString {
                                delim: c,
                                count: count as u8,
                            },
                        );
                    }
                    return (out, state);
                }
            }
            continue;
        }
        if c.is_ascii_digit() && (i == 0 || !is_word(chars[i - 1])) {
            let end = (i..n)
                .find(|&k| {
                    !(is_word(chars[k])
                        || (chars[k] == '.'
                            && chars.get(k + 1).is_some_and(|d| d.is_ascii_digit())))
                })
                .unwrap_or(n);
            push(i, end, Tok::Number);
            i = end;
            continue;
        }
        if is_word(c) || (c == '$' && lang.name == "Shell") {
            let end = (i + 1..n).find(|&k| !is_word(chars[k])).unwrap_or(n);
            let word: String = chars[i..end].iter().collect();
            let next = chars[end..].iter().find(|c| !c.is_whitespace()).copied();
            let tok = if c == '$' {
                Tok::Constant
            } else if lang.keywords.contains(&word.as_str()) {
                Tok::Keyword
            } else if lang.constants.contains(&word.as_str()) {
                Tok::Constant
            } else if lang.types.contains(&word.as_str()) {
                Tok::Type
            } else if lang.bang_macros
                && chars.get(end) == Some(&'!')
                && chars.get(end + 1) != Some(&'=')
            {
                push(i, end + 1, Tok::Meta);
                i = end + 1;
                prev_word = word;
                continue;
            } else if next == Some('(')
                || matches!(prev_word.as_str(), "fn" | "def" | "func" | "function")
            {
                Tok::Function
            } else if lang.caps_are_types && word.chars().next().is_some_and(|c| c.is_uppercase()) {
                if word.len() > 1
                    && word
                        .chars()
                        .all(|c| c.is_uppercase() || c == '_' || c.is_ascii_digit())
                {
                    Tok::Constant
                } else {
                    Tok::Type
                }
            } else {
                Tok::Plain
            };
            push(i, end, tok);
            prev_word = word;
            i = end;
            continue;
        }
        if !c.is_whitespace() {
            prev_word.clear();
        }
        i += 1;
    }
    (out, state)
}

/// Where a string opened before `from` closes (just after its closing
/// quotes), skipping backslash escapes.
fn find_close(chars: &[char], from: usize, delim: char, count: u8) -> Option<usize> {
    let mut k = from;
    while k < chars.len() {
        if chars[k] == '\\' {
            k += 2;
            continue;
        }
        if chars[k] == delim && (0..count as usize).all(|j| chars.get(k + j) == Some(&delim)) {
            return Some(k + count as usize);
        }
        k += 1;
    }
    None
}

fn markdown(chars: &[char], state: State) -> (Vec<(usize, usize, Tok)>, State) {
    let n = chars.len();
    let lead = chars.iter().take_while(|c| **c == ' ').count();
    let fence =
        chars[lead..].starts_with(&['`', '`', '`']) || chars[lead..].starts_with(&['~', '~', '~']);
    if state == State::Fence {
        return (
            vec![(0, n, Tok::String)],
            if fence { State::Normal } else { State::Fence },
        );
    }
    if fence {
        return (vec![(0, n, Tok::Meta)], State::Fence);
    }
    if chars.get(lead) == Some(&'#') {
        return (vec![(0, n, Tok::Heading)], State::Normal);
    }
    let mut out = Vec::new();
    if chars.get(lead) == Some(&'>') {
        out.push((0, n, Tok::Comment));
        return (out, State::Normal);
    }
    if matches!(chars.get(lead), Some('-' | '*' | '+')) && chars.get(lead + 1) == Some(&' ') {
        out.push((lead, lead + 1, Tok::Keyword));
    }
    let mut i = 0;
    while i < n {
        match chars[i] {
            '`' => {
                let end = (i + 1..n).find(|&k| chars[k] == '`').map_or(n, |k| k + 1);
                out.push((i, end, Tok::String));
                i = end;
            }
            '[' => {
                let close = (i + 1..n).find(|&k| chars[k] == ']');
                if let Some(c) = close
                    && chars.get(c + 1) == Some(&'(')
                {
                    let end = (c + 1..n).find(|&k| chars[k] == ')').map_or(n, |k| k + 1);
                    out.push((i, c + 1, Tok::Function));
                    out.push((c + 1, end, Tok::Comment));
                    i = end;
                } else {
                    i += 1;
                }
            }
            '*' | '_' if chars.get(i + 1) == Some(&chars[i]) => {
                let d = chars[i];
                let end = (i + 2..n.saturating_sub(1))
                    .find(|&k| chars[k] == d && chars[k + 1] == d)
                    .map_or(n, |k| k + 2);
                out.push((i, end, Tok::Keyword));
                i = end;
            }
            _ => i += 1,
        }
    }
    out.sort_by_key(|r| r.0);
    (out, State::Normal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(lang: &Lang, text: &str) -> Vec<(String, Tok)> {
        let chars: Vec<char> = text.chars().collect();
        line(lang, text, State::Normal)
            .0
            .into_iter()
            .filter(|r| r.2 != Tok::Plain)
            .map(|(s, e, t)| (chars[s..e].iter().collect(), t))
            .collect()
    }

    #[test]
    fn picks_languages_by_name() {
        assert_eq!(for_path("src/main.rs").name, "Rust");
        assert_eq!(for_path("/x/Makefile").name, "Makefile");
        assert_eq!(for_path("a.TSX").name, "TypeScript");
        assert_eq!(for_path("~/.zshrc").name, "Shell");
        assert_eq!(for_path("notes").name, "Text");
    }

    #[test]
    fn colors_rust() {
        let rust = for_path("x.rs");
        let t = toks(
            rust,
            r#"pub fn go<'a>(x: &'a str) -> Vec<u8> { println!("hi {}", 42); } // done"#,
        );
        assert!(t.contains(&("pub".into(), Tok::Keyword)));
        assert!(t.contains(&("go".into(), Tok::Function)));
        assert!(t.contains(&("'a".into(), Tok::Type)), "{t:?}");
        assert!(t.contains(&("Vec".into(), Tok::Type)));
        assert!(t.contains(&("u8".into(), Tok::Type)));
        assert!(t.contains(&("println!".into(), Tok::Meta)));
        assert!(t.contains(&("\"hi {}\"".into(), Tok::String)));
        assert!(t.contains(&("42".into(), Tok::Number)));
        assert!(t.contains(&("// done".into(), Tok::Comment)));
        assert!(toks(rust, "let c = 'x';").contains(&("'x'".into(), Tok::String)));
    }

    #[test]
    fn carries_comments_and_long_strings_across_lines() {
        let rust = for_path("x.rs");
        let (_, s) = line(rust, "let a = 1; /* start", State::Normal);
        assert_eq!(s, State::BlockComment);
        let (r, s) = line(rust, "still */ let b", s);
        assert_eq!(s, State::Normal);
        assert_eq!(r[0], (0, 8, Tok::Comment));
        let py = for_path("x.py");
        let (_, s) = line(py, "x = \"\"\"doc", State::Normal);
        assert_eq!(
            s,
            State::LongString {
                delim: '"',
                count: 3
            }
        );
        let (r, s) = line(py, "end\"\"\" + y", s);
        assert_eq!((r[0], s), ((0, 6, Tok::String), State::Normal));
    }

    #[test]
    fn colors_keys_and_markdown() {
        let toml = for_path("Cargo.toml");
        assert_eq!(
            toks(toml, "[package]"),
            vec![("[package]".into(), Tok::Heading)]
        );
        let t = toks(toml, "name = \"ring\" # x");
        assert_eq!(t[0], ("name ".into(), Tok::Key));
        assert!(t.contains(&("# x".into(), Tok::Comment)));
        let json = for_path("a.json");
        let t = toks(json, r#"{"a": "b", "n": true}"#);
        assert_eq!(t[0], ("\"a\"".into(), Tok::Key));
        assert_eq!(t[1], ("\"b\"".into(), Tok::String));
        let md = for_path("a.md");
        assert_eq!(toks(md, "# Title"), vec![("# Title".into(), Tok::Heading)]);
        let (_, s) = line(md, "```rust", State::Normal);
        assert_eq!(s, State::Fence);
        assert_eq!(line(md, "let x", s).0, vec![(0, 5, Tok::String)]);
    }
}
