//! What becomes of a helper's work when it is done, for the agent that
//! started it (`ring agent finish`) and for a person (`ring helpers`).

use super::look::{self, QUEUED, REVIEWS, Work};
use super::review::reviews;
use crate::daemon::proto::{ErrorBody, Info, Op};
use crate::worktree;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum How {
    /// Its branch into the checkout it was started from.
    Merge,
    /// The branch and the checkout stay.
    Keep,
    Drop,
}

pub enum By {
    /// The agent with this terminal: its own helper.
    Agent(String),
    /// A person, after they saw this. Files that are nowhere else go to
    /// the Trash; the agent above is told.
    Person(Box<Work>, fn(&Path) -> Result<(), String>),
}

fn bad(message: impl Into<String>) -> ErrorBody {
    ErrorBody {
        kind: "bad_request".into(),
        message: message.into(),
    }
}

/// Ends the helper and does with its work what `how` says. `say`: what
/// happens on the way.
pub fn finish(
    core: &dyn Fn(Op) -> Result<Value, ErrorBody>,
    info: &Info,
    how: How,
    by: &By,
    say: &dyn Fn(String),
) -> Result<String, ErrorBody> {
    let from = match by {
        By::Agent(me) => Some(me.clone()),
        By::Person(..) => None,
    };
    // What the agent that started it is told when a person does this.
    let who = match &info.name {
        Some(n) => format!("{} {n}", info.id),
        None => info.id.clone(),
    };
    let end = |note: String| {
        let person = matches!(by, By::Person(..));
        core(Op::Kill {
            t: info.id.clone(),
            from: from.clone(),
            note: person.then_some(note),
        })?;
        // Its reviewers work in its checkout and have nothing left to do.
        let all = core(Op::Ls { all: false })?;
        let all: Vec<Info> = serde_json::from_value(all).unwrap_or_default();
        for r in all.iter().filter(|r| reviews(r, &info.id)) {
            core(Op::Rm {
                t: r.id.clone(),
                from: from.clone(),
            })?;
        }
        Ok(())
    };
    let forget = || {
        core(Op::Rm {
            t: info.id.clone(),
            from: from.clone(),
        })
    };
    if info.labels.contains_key(QUEUED) {
        if how != How::Drop {
            return Err(bad(format!(
                "{} hasn't started, it waits for a place: --drop takes it back",
                info.id
            )));
        }
        end(format!("the user took back {who}: it never started"))?;
        let _ = forget();
        return Ok("taken back, it never started".into());
    }
    if info.labels.contains_key(REVIEWS) {
        if how != How::Drop {
            return Err(bad(format!(
                "{} is a reviewer, it has no work of its own: --drop closes it",
                info.id
            )));
        }
        end(format!("the user closed the reviewer {who}"))?;
        let _ = forget();
        return Ok("closed, it only read".into());
    }
    let (Some(wt), Some(branch)) = (info.labels.get("worktree"), info.labels.get("branch")) else {
        return Err(bad(format!(
            "{} wasn't started by ring agent start",
            info.id
        )));
    };
    let wt = PathBuf::from(wt);
    if how == How::Keep {
        end(format!(
            "the user closed {who}; its branch {branch} stays in {}",
            wt.display()
        ))?;
        forget()?;
        return Ok(format!("kept {branch} in {}", wt.display()));
    }
    let main = look::origin(info).map_err(bad)?;
    let target = worktree::toplevel(&main).map_err(bad)?;
    if !worktree::list(&wt)
        .map_err(bad)?
        .iter()
        .any(|w| w.path == target)
    {
        return Err(bad(
            "The original checkout no longer belongs to this repository",
        ));
    }
    let changed = "It changed meanwhile: look again";
    let still = || match by {
        By::Person(seen, _) => look::work(info).is_ok_and(|now| now.same(seen)),
        By::Agent(_) => true,
    };
    if !still() {
        return Err(bad(changed));
    }
    if how == How::Merge && !worktree::is_clean(&target).map_err(bad)? {
        return Err(bad(format!(
            "Merge destination has uncommitted changes: {}",
            target.display()
        )));
    }
    if how == How::Merge && !worktree::is_clean(&wt).map_err(bad)? {
        return Err(bad(format!(
            "{} has uncommitted changes in {}: have it commit (or --keep)",
            info.id,
            wt.display()
        )));
    }
    // It may have switched branches: its work is on what is checked
    // out there, not on the branch it got.
    if how == How::Merge {
        let on = worktree::current_branch(&wt).map_err(bad)?;
        if on.as_deref() != Some(branch.as_str()) {
            return Err(bad(format!(
                "{} is on {} in {}, not {branch}: merge it by hand (or --keep)",
                info.id,
                on.as_deref().unwrap_or("a detached HEAD"),
                wt.display()
            )));
        }
    }
    // Merge while the helper still runs: on a conflict nothing
    // changed and it can still be asked to rebase.
    if how == How::Merge {
        say(format!(
            "Merge {branch} ({}) into {} ({})",
            wt.display(),
            worktree::current_branch(&main)
                .map_err(bad)?
                .unwrap_or_else(|| "detached HEAD".into()),
            main.display()
        ));
        worktree::merge(&main, branch).map_err(|e| {
            bad(format!(
                "{e}; {} still runs: ask it to rebase on {} (ring send), then finish again",
                info.id,
                worktree::current_branch(&main)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "the main checkout".into())
            ))
        })?;
    }
    // While it still runs: when this fails it can be finished again.
    if let Some(command) = info.labels.get("teardown") {
        let now = crate::projectsetup::teardown_of(&main).map_err(bad)?;
        let mode = crate::config::UserLayer::load().config.worktree_teardown;
        if let Some(t) = now.filter(|_| mode != "skip") {
            if t.command != *command {
                return Err(bad(format!(
                    "The teardown script in {}/ringmaster.toml isn't the one that was approved: finish with --keep",
                    main.display()
                )));
            }
            say(format!("Teardown: {command}"));
            t.run(&main, &wt, None)
                .map_err(|e| bad(format!("{e}\nNothing was removed: finish again, or --keep")))?;
            if how == How::Merge && !worktree::is_clean(&wt).map_err(bad)? {
                return Err(bad(format!(
                    "The teardown script left changes in {}: --drop removes them (the work is merged)",
                    wt.display()
                )));
            }
        }
    }
    let _ = end(match how {
        How::Merge => format!(
            "the user merged {branch} of {who} into {} and closed it",
            main.display()
        ),
        _ => format!("the user dropped {who} with its branch {branch}"),
    });
    let mut away = "";
    if let By::Person(seen, trash) = by
        && seen.held.at_risk()
    {
        trash(&wt).map_err(bad)?;
        away = ", its folder is in the Trash";
    }
    let drop = how == How::Drop;
    worktree::remove(&main, &wt, drop || !away.is_empty()).map_err(bad)?;
    worktree::delete_branch(&main, branch, drop).map_err(bad)?;
    let said = if how == How::Merge {
        format!("merged {branch} into {}{away}", main.display())
    } else {
        match by {
            By::Agent(_) => format!("dropped {branch} and {}", wt.display()),
            By::Person(seen, _) => {
                let at: String = seen.head.chars().take(9).collect();
                format!("dropped{away}: git branch {branch} {at} brings its commits back")
            }
        }
    };
    let _ = forget();
    Ok(said)
}

#[cfg(test)]
mod tests {
    use super::super::look::tests::{commit_in, helper};
    use super::*;
    use crate::review::repo::tests::Temp;
    use crate::trees::look::tests::run;
    use serde_json::json;
    use std::cell::RefCell;

    /// Moves it beside where it was.
    fn trash(p: &Path) -> Result<(), String> {
        std::fs::rename(p, p.with_extension("trashed")).map_err(|e| e.to_string())
    }

    /// Runs it against a core that only writes down what it is told.
    fn go(i: &Info, how: How, by: &By) -> (Result<String, String>, Vec<String>) {
        let told = RefCell::new(Vec::new());
        let core = |op: Op| {
            if let Op::Ls { .. } = op {
                // Reviewers of this one, of another one, and one that ended.
                let r = |id: &str, of: &str| {
                    let mut r = look::tests::info(id, Some("t2"), "done");
                    look::tests::label(&mut r, REVIEWS, of);
                    r
                };
                let mut old = r("t23", "t5");
                old.state = "finished".into();
                return Ok(json!([r("t21", "t5"), r("t22", "t6"), old]));
            }
            told.borrow_mut().push(match op {
                Op::Kill { t, from, note } => format!("kill {t} {from:?} {note:?}"),
                Op::Rm { t, from } => format!("rm {t} {from:?}"),
                _ => "?".into(),
            });
            Ok(json!(true))
        };
        let r = finish(&core, i, how, by, &|_| ()).map_err(|e| e.message);
        (r, told.into_inner())
    }

    fn person(i: &Info) -> By {
        By::Person(Box::new(look::work(i).unwrap()), trash)
    }

    fn agent() -> By {
        By::Agent("t2".into())
    }

    fn there(t: &Temp, i: &Info) -> (bool, bool, bool) {
        let branch = worktree::branch_exists(&t.0, &i.labels["branch"]);
        let folder = Path::new(&i.labels["worktree"]).exists();
        (t.0.join("b.txt").exists(), folder, branch)
    }

    #[test]
    fn merges_and_tells_the_agent_above() {
        let (t, i) = helper("finish-merge");
        commit_in(&i, "b.txt");
        // Git ignores it and would delete it without a word.
        std::fs::write(format!("{}/.env", i.labels["worktree"]), "KEY=1").unwrap();
        let (r, told) = go(&i, How::Merge, &person(&i));
        let r = r.unwrap();
        assert!(r.starts_with("merged finish-merge into ") && r.ends_with("in the Trash"));
        let trashed = Path::new(&i.labels["worktree"]).with_extension("trashed");
        assert!(trashed.join(".env").exists());
        assert_eq!(there(&t, &i), (true, false, false));
        let note = format!(
            "the user merged finish-merge of t5 tests into {} and closed it",
            t.0.display()
        );
        let want = [
            format!("kill t5 None {:?}", Some(note)),
            // Its reviewer.
            "rm t21 None".into(),
            "rm t5 None".into(),
        ];
        assert_eq!(told, want);
    }

    #[test]
    fn an_agent_needs_no_note() {
        let (t, i) = helper("finish-agent");
        commit_in(&i, "b.txt");
        std::fs::write(format!("{}/open.txt", i.labels["worktree"]), "x").unwrap();
        let (r, told) = go(&i, How::Merge, &agent());
        assert!(r.unwrap_err().contains("uncommitted changes") && told.is_empty());
        let (r, told) = go(&i, How::Drop, &agent());
        assert!(r.unwrap().starts_with("dropped finish-agent and "));
        assert_eq!(there(&t, &i), (false, false, false));
        let rm = |t: &str| format!("rm {t} Some(\"t2\")");
        let kill = "kill t5 Some(\"t2\") None".to_string();
        assert_eq!(told, [kill, rm("t21"), rm("t5")]);
    }

    #[test]
    fn nothing_a_person_did_not_see_goes() {
        let (t, i) = helper("finish-drop");
        let seen = person(&i);
        commit_in(&i, "b.txt");
        for how in [How::Drop, How::Merge] {
            let (r, told) = go(&i, how, &seen);
            assert_eq!(r.unwrap_err(), "It changed meanwhile: look again");
            assert!(told.is_empty());
        }
        std::fs::write(format!("{}/open.txt", i.labels["worktree"]), "x").unwrap();
        let (r, _) = go(&i, How::Drop, &person(&i));
        let r = r.unwrap();
        assert!(r.contains("in the Trash: git branch finish-drop "), "{r}");
        assert_eq!(there(&t, &i), (false, false, false));
        let trashed = Path::new(&i.labels["worktree"]).with_extension("trashed");
        assert!(trashed.join("open.txt").exists());
    }

    #[test]
    fn one_that_waits_is_taken_back() {
        let mut i = crate::helpers::look::tests::info("t8", Some("t2"), "idle");
        i.labels.insert(QUEUED.into(), "waits".into());
        let (r, told) = go(&i, How::Merge, &agent());
        assert!(r.unwrap_err().contains("hasn't started") && told.is_empty());
        let (r, told) = go(&i, How::Drop, &agent());
        assert!(r.unwrap().contains("never started"));
        assert_eq!(told, ["kill t8 Some(\"t2\") None", "rm t8 Some(\"t2\")"]);
        let by = By::Person(Box::default(), trash);
        let (_, told) = go(&i, How::Drop, &by);
        assert!(told[0].contains("the user took back t8: it never started"));
    }

    #[test]
    fn a_reviewer_is_only_closed() {
        let mut i = look::tests::info("t21", Some("t2"), "done");
        look::tests::label(&mut i, REVIEWS, "t5");
        for how in [How::Merge, How::Keep] {
            let (r, told) = go(&i, how, &agent());
            assert!(r.unwrap_err().contains("no work of its own") && told.is_empty());
        }
        let (r, told) = go(&i, How::Drop, &agent());
        assert_eq!(r.unwrap(), "closed, it only read");
        assert_eq!(told, ["kill t21 Some(\"t2\") None", "rm t21 Some(\"t2\")"]);
    }

    #[test]
    fn a_conflict_changes_nothing() {
        let (t, i) = helper("finish-clash");
        commit_in(&i, "a.txt");
        std::fs::write(t.0.join("a.txt"), "other\n").unwrap();
        let (r, _) = go(&i, How::Merge, &person(&i));
        assert!(r.unwrap_err().contains("Merge destination has uncommitted"));
        run(&t.0, &["commit", "-qam", "other"]);
        let (r, told) = go(&i, How::Merge, &person(&i));
        assert!(r.unwrap_err().contains("still runs") && told.is_empty());
        assert_eq!(there(&t, &i), (false, true, true));
        let (r, told) = go(&i, How::Keep, &person(&i));
        assert!(r.unwrap().starts_with("kept finish-clash in "));
        assert!(
            told[0].contains("its branch finish-clash stays in "),
            "{told:?}"
        );
        assert_eq!(there(&t, &i), (false, true, true));
    }
}
