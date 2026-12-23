//! Ringmaster's own programs in tabs (`ring review`, `ring edit`...). Asked
//! for again, the one that is open is shown and told which file to go to.

use crate::editor::HOLD_ERRORS;
use crate::review::TURN;

/// OSC 7504, Ringmaster's own, from the window to the program.
const GO: &str = "7504;";

/// What tells an open one from the others, of its command: the file and
/// the turn a review was opened at and the line in an editor don't count.
fn name(command: &str) -> String {
    let command = command.replacen(&format!(" {HOLD_ERRORS}"), "", 1);
    match command.split_whitespace().nth(1) {
        Some("review") => {
            let options = command.split_once(" -- ").map_or(&command[..], |c| c.0);
            let mut words = options.split(' ');
            let mut kept = Vec::new();
            while let Some(w) = words.next() {
                if w == TURN {
                    words.next();
                } else {
                    kept.push(w);
                }
            }
            kept.join(" ")
        }
        Some(one @ ("conflicts" | "helpers" | "extensions" | "worktrees")) => {
            format!("ring {one}")
        }
        Some("edit") => crate::editor::place_suffix(&command).0.to_string(),
        _ => command,
    }
}

/// Whether the program that was started as `command` is the one asked for.
pub fn is_open(command: &str, asked: &[String]) -> bool {
    name(command) == name(&asked.join(" "))
}

/// Typed into the open one so that it shows what was asked for.
pub fn go_to(asked: &[String]) -> Option<String> {
    let mut words = asked.iter().skip(1);
    let place = match words.next().map(String::as_str) {
        Some("review") => {
            let turn = words.clone().skip_while(|w| *w != TURN).nth(1);
            let file = words.skip_while(|w| *w != "--").nth(1);
            match (turn, file) {
                (Some(t), Some(f)) => Some(format!("{TURN} {t} -- {f}")),
                (Some(t), None) => Some(format!("{TURN} {t}")),
                (None, f) => f.cloned(),
            }
        }
        Some("conflicts") => words.skip_while(|w| *w != "--").nth(1).cloned(),
        Some("worktrees") => words
            .find(|w| *w == "--picked" || *w == "--removed")
            .cloned(),
        Some("helpers" | "extensions") => words.find(|w| !w.starts_with("--")).cloned(),
        Some("edit") => words.next_back().filter(|w| !w.starts_with("--")).cloned(),
        _ => None,
    }?;
    // The programs read no longer ones (`editor::keys`).
    let fits = place.len() < 1000 && !place.chars().any(char::is_control);
    fits.then(|| format!("\x1b]{GO}{place}\x1b\\"))
}

/// The place, in the program: its input had it as an OSC.
pub fn place(osc: &str) -> Option<&str> {
    osc.strip_prefix(GO)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::keys::{Decoder, Event};

    fn argv(s: &str) -> Vec<String> {
        s.split('|').map(String::from).collect()
    }

    #[test]
    fn an_open_program_is_known_again() {
        let review = argv("ring|review|--|/r/a b.rs");
        for (open, same) in [
            ("ring review", true),
            ("ring review -- /r/c.rs", true),
            ("ring review --hold-errors --turn a..b -- /r/c.rs", true),
            ("ring review --turn a..b", true),
            ("ring review --staged", false),
            ("ring pr", false),
            ("zsh", false),
        ] {
            assert_eq!(is_open(open, &review), same, "{open}");
        }
        let conflicts = argv("ring|conflicts|--|/r/a b.rs");
        assert!(is_open("ring conflicts --hold-errors", &conflicts));
        assert!(is_open("ring conflicts -- /r/c.rs", &conflicts));
        assert!(!is_open("ring review -- /r/a b.rs", &conflicts));
        let edit = argv("ring|edit|--hold-errors|/r/a b.rs:12:1");
        assert!(is_open("ring edit --hold-errors /r/a b.rs", &edit));
        assert!(is_open("ring edit --hold-errors /r/a b.rs:3:1", &edit));
        assert!(!is_open("ring edit --hold-errors /r/b.rs", &edit));
        assert!(is_open("ring pr 12", &argv("ring|pr|12")));
        assert!(!is_open("ring pr 12", &argv("ring|pr")));
        let extensions = argv("ring|extensions|skills");
        assert!(is_open("ring extensions --hold-errors mcp", &extensions));
        let picked = argv("ring|worktrees|--picked");
        assert!(is_open("ring worktrees --hold-errors", &picked));
        let helpers = argv("ring|helpers|t5");
        assert!(is_open("ring helpers --hold-errors", &helpers));
        assert!(is_open("ring helpers --hold-errors t9", &helpers));
    }

    #[test]
    fn the_open_one_is_told_the_place() {
        let told = |s: &str| {
            let typed = go_to(&argv(s))?;
            let mut events = Decoder::default().feed(typed.as_bytes());
            let Some(Event::Osc(o)) = events.pop() else {
                panic!("{typed:?}");
            };
            Some(place(&o).unwrap().to_string())
        };
        assert_eq!(told("ring|review|--|/r/ä b.rs").unwrap(), "/r/ä b.rs");
        let turn = "ring|review|--turn|a..b|--|/r/b.rs";
        assert_eq!(told(turn).unwrap(), "--turn a..b -- /r/b.rs");
        assert_eq!(told("ring|conflicts|--|/r/b.rs").unwrap(), "/r/b.rs");
        assert_eq!(told("ring|conflicts"), None);
        assert_eq!(told("ring|helpers|t5").unwrap(), "t5");
        assert_eq!(told("ring|helpers"), None);
        assert_eq!(told("ring|worktrees|--picked").unwrap(), "--picked");
        assert_eq!(told("ring|worktrees"), None);
        assert_eq!(told("ring|extensions|skills").unwrap(), "skills");
        let edit = "ring|edit|--hold-errors|/r/a.rs:12:1";
        assert_eq!(told(edit).unwrap(), "/r/a.rs:12:1");
        for none in [
            "ring|review",
            "ring|review|--staged",
            "ring|top",
            "ring|pr|12",
        ] {
            assert_eq!(told(none), None, "{none}");
        }
        assert_eq!(told("ring|edit|--hold-errors"), None);
        assert_eq!(told("ring|review|--|/r/\x1b]0;x"), None);
        let far = |n: usize| told(&format!("ring|review|--|/{}", "d/".repeat(n)));
        assert!(far(499).is_some() && far(500).is_none());
        assert_eq!(place("11;rgb:0/0/0"), None);
    }
}
