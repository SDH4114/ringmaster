//! Starts a helper (`ring agent start`): at once, or when it has a place.
//!
//! One that has to wait is a small program in the core (`ring agent
//! queued`), a child of the agent like a helper is. It ends with that
//! agent, can be closed like any terminal, and starts the helper the usual
//! way when its turn comes. So there is no list to keep, and nothing that
//! could start twice.

use super::look::{AGENT, QUEUED, TASK};
use crate::config::UserLayer;
use crate::daemon::proto::{ErrorBody, Info, Op, Run};
use crate::daemon::{self, Client, templates};
use crate::engine::shell::SpawnSpec;
use crate::engine::status::Report;
use crate::projectsetup::{self, Teardown};
use crate::{profiles, worktree};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

/// Most helpers of one agent that wait: more is an agent going in circles.
const WAITING: usize = 20;
/// Where one that waits finds what it is to start.
const ORDER: &str = "RING_HELPER_ORDER";
/// Settings change without a word from the core.
const LOOK: Duration = Duration::from_secs(30);

pub(super) type Call<'a> = &'a dyn Fn(Op) -> Result<Value, ErrorBody>;
type Say<'a> = &'a dyn Fn(String);

pub(super) fn bad(message: impl Into<String>) -> ErrorBody {
    ErrorBody {
        kind: "bad_request".into(),
        message: message.into(),
    }
}

/// What an agent wants done.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Order {
    /// An agent, a profile or a template.
    pub what: String,
    pub task: String,
    pub name: String,
    /// None: `ring/<name>`.
    pub branch: Option<String>,
    /// The folder of the agent that wants it.
    pub here: PathBuf,
}

// ── Places ──────────────────────────────────────────────────────────────

fn mine<'a>(all: &'a [Info], me: &'a str) -> impl Iterator<Item = &'a Info> {
    let its = move |i: &&Info| i.state == "live" && i.parent.as_deref() == Some(me);
    all.iter().filter(its)
}

fn queued(i: &Info, how: &str) -> bool {
    i.labels.get(QUEUED).is_some_and(|q| q == how)
}

/// Whether there is a place among the helpers of `me`. One that is done
/// keeps its own until it is finished: its work waits there.
fn place(all: &[Info], me: &str, max: usize) -> bool {
    let holds = |i: &&Info| i.labels.contains_key("worktree") || queued(i, "starts");
    mine(all, me).filter(holds).count() < max
}

/// Whether a new helper has to wait: there is no place, or others came
/// before it.
pub fn full(all: &[Info], me: &str, max: usize) -> bool {
    !place(all, me, max) || mine(all, me).any(|i| queued(i, "waits"))
}

/// Whether the one that waits in terminal `id` may start.
fn turn(all: &[Info], me: &str, id: &str, max: usize) -> bool {
    let number = |i: &&Info| i.id.trim_start_matches('t').parse::<u32>().ok();
    let first = mine(all, me)
        .filter(|i| queued(i, "waits"))
        .min_by_key(number);
    place(all, me, max) && first.is_some_and(|i| i.id == id)
}

/// The name asked for, or the first free one after the agent.
pub fn name(
    wanted: Option<&str>,
    what: &str,
    here: &Path,
    root: &Path,
    all: &[Info],
    me: &str,
) -> Result<String, ErrorBody> {
    let waits = |n: &str| {
        let named = |i: &Info| i.name.as_deref() == Some(n) && i.labels.contains_key(QUEUED);
        mine(all, me).any(named)
    };
    if let Some(n) = wanted {
        return match waits(n) {
            true => Err(bad(format!("a helper called {n} waits already"))),
            false => Ok(n.into()),
        };
    }
    let base = what.rsplit('/').next().unwrap_or(what);
    let taken = |name: &String| {
        let branch = format!("ring/{name}");
        waits(name)
            || worktree::branch_exists(here, &branch)
            || worktree::path_for(here, &branch, root).is_some_and(|p| p.exists())
    };
    let mut names = (1..).map(|n| format!("{base}-{n}"));
    Ok(names.find(|n| !taken(n)).expect("a free name"))
}

// ── Starting ────────────────────────────────────────────────────────────

/// How an order is carried out. Making it changes nothing: what can't work
/// stops here, before anything is made.
pub struct Plan {
    order: Order,
    /// The checkout it starts from.
    source: PathBuf,
    setup: Option<projectsetup::Config>,
    /// Of the file the setup is in.
    hash: String,
    teardown: Option<Teardown>,
    template: Option<templates::Template>,
    agent: String,
    /// As the menus open it: a chat, where its kind of agent has one. Only
    /// a chat's answer reaches the agent above word for word.
    chat: bool,
}

pub struct Started {
    pub id: String,
    pub branch: String,
    pub dir: PathBuf,
}

impl Plan {
    pub fn of(order: Order, user: &UserLayer) -> Result<Plan, ErrorBody> {
        let cfg = &user.config;
        let source = worktree::toplevel(&order.here).map_err(bad)?;
        let setup = projectsetup::hashed(&source).map_err(bad)?;
        let (hash, setup) = setup.unzip();
        let teardown = setup
            .clone()
            .and_then(|c| c.teardown())
            .filter(|_| cfg.worktree_teardown != "skip");
        let template = match templates::load(&order.what) {
            Some(Ok(t)) => Some(t),
            Some(Err(e)) => return Err(bad(format!("template {}: {e}", order.what))),
            None => None,
        };
        let (agent, chat) = match &template {
            Some(t) => {
                let program = t.command.split_whitespace().next().unwrap_or_default();
                let name = program.rsplit('/').next().unwrap_or(program);
                (name.to_string(), false)
            }
            None => {
                let agent = profiles::resolve(&order.what).map_err(bad)?.agent;
                let chat = cfg.agent_view == "chat" && crate::chat::supports(&agent);
                (agent, chat)
            }
        };
        Ok(Plan {
            order,
            source,
            setup,
            hash: hash.unwrap_or_default(),
            teardown,
            template,
            agent,
            chat,
        })
    }

    /// Asks the person about the project's setup. The caller is an agent,
    /// so a flag it passes can't be their consent: they say yes in the
    /// window. `later`: the helper starts later, and isn't asked about
    /// again unless the setup is another one by then.
    pub fn agree(&self, core: Call, later: bool, say: Say) -> Result<(), ErrorBody> {
        let asks = |s: &&projectsetup::Config| !s.is_empty() || self.teardown.is_some();
        let Some(config) = self.setup.as_ref().filter(asks) else {
            return Ok(());
        };
        say(format!(
            "{} has workspace setup; waiting for approval in the Ringmaster window…",
            self.source.display()
        ));
        let answer = core(Op::TrustProject {
            dir: self.source.display().to_string(),
            summary: config.trust_summary(),
            schedule: None,
            hash: self.hash.clone(),
            later,
        })?;
        match answer["allow"] == true {
            true => Ok(()),
            false => Err(bad(
                "The project setup in ringmaster.toml was not approved.",
            )),
        }
    }

    /// Makes the worktree and starts the agent in it, as a child of `me`.
    pub fn start(
        self,
        core: Call,
        me: &str,
        user: &UserLayer,
        say: Say,
    ) -> Result<Started, ErrorBody> {
        let Order {
            what,
            task,
            name,
            branch,
            here,
        } = &self.order;
        let root = worktree::expand(&user.config.worktree_dir);
        let branch = branch.clone().unwrap_or_else(|| format!("ring/{name}"));
        let new_branch = !worktree::branch_exists(here, &branch);
        let dir = worktree::add(here, &branch, &root).map_err(bad)?;
        if let Some(cfg) = &self.setup
            && let Err(e) = projectsetup::prepare(&self.source, &dir, cfg)
                .map(|skipped| {
                    if !skipped.is_empty() {
                        say(format!(
                            "not shared yet (missing in the source checkout): {}",
                            skipped.join(", ")
                        ));
                    }
                })
                .and_then(|()| projectsetup::run_setup(&self.source, &dir, name, cfg, None))
        {
            return Err(bad(format!(
                "Workspace preparation failed; checkout kept at {}: {e}",
                dir.display()
            )));
        }
        let (argv, first) = match &self.template {
            Some(t) => (vec![t.command.clone()], templates::first_message(t, task)),
            None if self.chat => {
                let argv = crate::tui::window::ring(&["chat", what]).map_err(bad)?;
                (argv, task.clone())
            }
            None => {
                let own = profiles::load().0.iter().any(|p| p.id == *what);
                let argv = match own {
                    true => profiles::exec_words(what),
                    false => vec![what.clone()],
                };
                (argv, task.clone())
            }
        };
        let spec = (self.setup.is_some() || self.chat).then(|| {
            let mut spec = match self.chat {
                true => own_spec(user, &argv, &dir),
                false => daemon::server::default_spec(user, &argv, dir.clone()),
            };
            if let Some(config) = &self.setup {
                spec.env.retain(|(key, _)| !config.env.contains_key(key));
                let env = config.env.iter().map(|(k, v)| (k.clone(), v.clone()));
                spec.env.extend(env);
            }
            spec
        });
        let template = self.template.as_ref();
        let run = Run {
            spec,
            argv,
            task: Some(first),
            // A chat says when it is up.
            ready_quiet: !self.chat && template.is_none_or(|t| t.ready_quiet),
            submit: template.map(|t| t.submit.clone()).unwrap_or_default(),
            paste_gap_ms: template.and_then(|t| t.paste_gap_ms),
            answer_now: true,
            cwd: Some(dir.to_string_lossy().into_owned()),
            name: Some(name.clone()),
            parent: Some(me.into()),
            notify: true,
            ..Run::default()
        };
        let id = match run_it(core, run) {
            Ok(info) => info.id,
            Err(e) => {
                // Nothing runs in it: take back the new worktree and branch.
                let _ = worktree::remove(here, &dir, true);
                if new_branch {
                    let _ = worktree::delete_branch(here, &branch, true);
                }
                return Err(e);
            }
        };
        let teardown = self.teardown.map(|t| t.command);
        let template = template.is_some();
        for (key, value) in [
            ("worktree", dir.to_string_lossy().into_owned()),
            ("branch", branch.clone()),
            ("origin", self.source.to_string_lossy().into_owned()),
            // What the person said yes to, for `finish`.
            ("teardown", teardown.unwrap_or_default()),
            (TASK, short(task)),
            // A template's name says nothing to others.
            (
                AGENT,
                if template {
                    self.agent.clone()
                } else {
                    what.clone()
                },
            ),
        ] {
            if !value.is_empty() {
                label(core, &id, key, &value)?;
            }
        }
        // A tab in the window, in the space of the agent that started it.
        let _ = core(Op::Do {
            action: format!("open_terminal:{id}"),
            t: Some(me.into()),
        });
        Ok(Started { id, branch, dir })
    }

    /// Lets it wait for a place, as a child of `me`.
    pub fn queue(
        self,
        core: Call,
        me: &str,
        user: &UserLayer,
        all: &[Info],
    ) -> Result<Info, ErrorBody> {
        if mine(all, me).filter(|i| queued(i, "waits")).count() >= WAITING {
            return Err(ErrorBody {
                kind: "too_many".into(),
                message: format!("{WAITING} helpers wait already: finish some first"),
            });
        }
        let argv = crate::tui::window::ring(&["agent", "queued"]).map_err(bad)?;
        let order = serde_json::to_string(&self.order).map_err(|e| bad(e.to_string()))?;
        let mut spec = own_spec(user, &argv, &self.order.here);
        spec.env.push((ORDER.into(), order));
        let labels = [(QUEUED, "waits".into()), (TASK, short(&self.order.task))];
        let info = run_it(
            core,
            Run {
                spec: Some(spec),
                argv,
                cwd: Some(self.order.here.to_string_lossy().into_owned()),
                name: Some(self.order.name),
                parent: Some(me.into()),
                notify: true,
                labels: labels.map(|(k, v)| (k.to_string(), v)).into(),
                ..Run::default()
            },
        )?;
        if !info.labels.contains_key(QUEUED) {
            // The running core is older than this program and knows no queue.
            let _ = core(Op::Rm {
                t: info.id,
                from: Some(me.into()),
            });
            return Err(ErrorBody {
                kind: "too_many".into(),
                message: "no place for another helper (agent_helpers_max): finish one first".into(),
            });
        }
        Ok(info)
    }
}

/// How this program is started in the core: itself, not through a shell; it
/// finds the agent where the caller would.
pub(super) fn own_spec(user: &UserLayer, argv: &[String], dir: &Path) -> SpawnSpec {
    let mut spec = daemon::server::default_spec(user, argv, dir.into());
    spec.program = argv[0].clone().into();
    spec.argv = argv.to_vec();
    if let Ok(path) = std::env::var("PATH") {
        spec.env.retain(|(key, _)| key != "PATH");
        spec.env.push(("PATH".into(), path));
    }
    spec
}

fn short(task: &str) -> String {
    crate::chat::model::shorten_to(task, 2000)
}

pub(super) fn run_it(core: Call, run: Run) -> Result<Info, ErrorBody> {
    let v = core(Op::Run(run))?;
    serde_json::from_value(v).map_err(|e| bad(e.to_string()))
}

pub(super) fn label(core: Call, id: &str, key: &str, value: &str) -> Result<(), ErrorBody> {
    let label = Op::Label {
        t: id.into(),
        key: key.into(),
        value: Some(value.into()),
    };
    core(label).map(drop)
}

// ── Waiting ─────────────────────────────────────────────────────────────

/// `ring agent queued`: waits for a place, then starts the helper.
pub fn wait() -> i32 {
    let order = std::env::var(ORDER).ok();
    let order = order.and_then(|o| serde_json::from_str::<Order>(&o).ok());
    let (Some(order), Some(id)) = (order, crate::tui::window::caller()) else {
        eprintln!("ring agent queued is what `ring agent start` runs while a helper waits");
        return 2;
    };
    println!(
        "\x1b]2;{0}\x07{0} waits for a place: its agent has as many helpers as it may have.\n\
         It starts by itself when one of them is finished. Ctrl+C takes it back.\n\n{1}\n",
        order.name, order.task
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let open = daemon::connect_existing().ok_or("the core is gone".to_string());
    let heard = move |ev: Option<Value>| {
        let _ = tx.send(ev.is_some());
    };
    let open = open.and_then(|s| Client::open(s, heard));
    let client = match open {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let core = |op: Op| client.call(op);
    let mut agent = String::new();
    let go = || -> Result<bool, ErrorBody> {
        core(Op::Events)?;
        agent = Plan::of(order.clone(), &UserLayer::load())?.agent;
        report(&core, &id, &agent, "idle", "");
        let me = loop {
            let all = core(Op::Ls { all: false })?;
            let all: Vec<Info> = serde_json::from_value(all).unwrap_or_default();
            let own = all.iter().find(|i| i.id == id);
            let me = own.and_then(|i| i.parent.clone());
            let me = me.filter(|me| all.iter().any(|i| i.id == *me));
            // Nobody is left who wants it.
            let Some(me) = me else { return Ok(false) };
            let max = UserLayer::load().config.agent_helpers_max;
            if turn(&all, &me, &id, max) {
                break me;
            }
            match rx.recv_timeout(LOOK) {
                Ok(true) | Err(RecvTimeoutError::Timeout) => {}
                // The core is gone, and that agent with it.
                Ok(false) | Err(RecvTimeoutError::Disconnected) => return Ok(false),
            }
            while rx.try_recv().is_ok() {}
        };
        label(&core, &id, QUEUED, "starts")?;
        report(&core, &id, &agent, "working", "");
        println!("Starting…");
        let user = UserLayer::load();
        let say = |text: String| println!("{text}");
        let plan = Plan::of(order.clone(), &user)?;
        plan.agree(&core, false, &say)?;
        plan.start(&core, &me, &user, &say).map(|_| true)
    };
    if let Err(e) = { go }() {
        let _ = label(&core, &id, QUEUED, "failed");
        // The agent above hears it from this.
        report(&core, &id, &agent, "error", &e.message);
        println!("\x1b[31m{}\x1b[0m\n\nEnter closes this.", e.message);
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    // Closed by itself it says nothing to the agent above.
    let _ = core(Op::Rm {
        t: id.clone(),
        from: Some(id.clone()),
    });
    0
}

fn report(core: Call, id: &str, agent: &str, state: &str, msg: &str) {
    let _ = core(Op::Status {
        t: id.into(),
        report: Report {
            state: state.into(),
            kind: (state == "idle").then(|| "queue".into()),
            app: agent.into(),
            msg: msg.into(),
            ..Report::default()
        },
    });
}

#[cfg(test)]
mod tests {
    use super::super::look::tests::{info, label as put};
    use super::*;
    use crate::review::repo::tests::{Temp, repo};
    use crate::trees::look::tests::{run, with_tree};
    use serde_json::json;
    use std::cell::RefCell;

    fn waits(id: &str, how: &str) -> Info {
        let mut i = info(id, Some("t2"), "idle");
        put(&mut i, QUEUED, how);
        i
    }

    fn runs(id: &str, state: &str) -> Info {
        let mut i = info(id, Some("t2"), state);
        put(&mut i, "worktree", "/trees/x");
        i
    }

    #[test]
    fn one_after_the_other() {
        let boss = info("t2", None, "working");
        let mut all = vec![boss, runs("t3", "working"), runs("t4", "done")];
        // Somebody else's, and a plain terminal of its own.
        let mut other = runs("t5", "working");
        other.parent = Some("t9".into());
        all.extend([other, info("t6", Some("t2"), "working")]);
        assert!(!full(&all, "t2", 3) && full(&all, "t2", 2));
        // One that is done keeps its place until it is finished.
        all.extend([waits("t10", "waits"), waits("t8", "waits")]);
        assert!(!turn(&all, "t2", "t8", 2) && !turn(&all, "t2", "t10", 2));
        // The first that came, not the first by letters; a new one has to
        // wait behind them.
        assert!(turn(&all, "t2", "t8", 3) && !turn(&all, "t2", "t10", 3));
        assert!(full(&all, "t2", 3));
        // While that one makes its worktree the place is taken.
        put(&mut all[6], QUEUED, "starts");
        assert!(!turn(&all, "t2", "t10", 3) && turn(&all, "t2", "t10", 4));
        // It couldn't start, or it ended.
        put(&mut all[6], QUEUED, "failed");
        assert!(turn(&all, "t2", "t10", 3));
        all[1].state = "finished".into();
        assert!(turn(&all, "t2", "t10", 2) && !turn(&all, "t2", "t10", 1));
    }

    #[test]
    fn names_of_those_that_wait_are_taken() {
        let (t, _) = with_tree("start-names");
        run(&t.0, &["branch", "ring/codex-1"]);
        let mut w = waits("t8", "waits");
        w.name = Some("codex-2".into());
        let all = [info("t2", None, "working"), w];
        let root = t.0.join("trees");
        let name = |n| name(n, "/bin/codex", &t.0, &root, &all, "t2").map_err(|e| e.message);
        assert_eq!(name(None).unwrap(), "codex-3");
        assert_eq!(name(Some("docs")).unwrap(), "docs");
        assert!(name(Some("codex-2")).unwrap_err().contains("waits already"));
    }

    fn user(t: &Temp) -> UserLayer {
        let mut user = UserLayer::load_from(&t.0.join("nothing"));
        user.config.worktree_dir = t.0.join("trees").display().to_string();
        user
    }

    /// Of an agent no profile of the person who runs this is named like.
    fn order(t: &Temp, task: &str) -> Order {
        Order {
            what: "ring-test-agent".into(),
            task: task.into(),
            name: "docs".into(),
            branch: None,
            here: t.0.clone(),
        }
    }

    /// Runs `f` with a core that writes down what it is told and answers
    /// with a terminal that has the labels it got, if it knows them.
    fn with<T>(knows: bool, f: impl FnOnce(Call) -> T) -> (T, Vec<Op>) {
        let told = RefCell::new(Vec::new());
        let core = |op: Op| {
            told.borrow_mut().push(op.clone());
            Ok(match op {
                Op::Run(r) => {
                    let mut i = info("t7", Some("t2"), "idle");
                    i.labels = r.labels.into_iter().filter(|_| knows).collect();
                    json!(i)
                }
                Op::TrustProject { .. } => json!({"allow": true}),
                _ => json!(true),
            })
        };
        let r = f(&core);
        (r, told.into_inner())
    }

    #[test]
    fn a_helper_that_waits_knows_its_order() {
        let t = repo("start-queue");
        let user = user(&t);
        let wants = order(&t, "Write \"docs\"\nand commit");
        let queue = |all: &[Info], knows| {
            let plan = Plan::of(wants.clone(), &user).unwrap();
            with(knows, |core| plan.queue(core, "t2", &user, all))
        };
        let (r, told) = queue(&[], true);
        assert_eq!(r.unwrap().id, "t7");
        let [Op::Run(r)] = &told[..] else {
            panic!("{told:?}");
        };
        assert_eq!(r.labels[QUEUED], "waits");
        assert_eq!(r.labels[TASK], wants.task);
        assert_eq!((r.parent.as_deref(), r.notify), (Some("t2"), true));
        assert_eq!(r.argv[1..], ["agent", "queued"]);
        let env = &r.spec.as_ref().unwrap().env;
        let its = env.iter().find(|(k, _)| k == ORDER).unwrap();
        assert_eq!(serde_json::from_str::<Order>(&its.1).unwrap(), wants);
        // A core from before there was a queue.
        let (r, told) = queue(&[], false);
        assert_eq!(r.unwrap_err().kind, "too_many");
        assert!(matches!(&told[1], Op::Rm { t, .. } if t == "t7"));
        let many: Vec<Info> = (0..WAITING)
            .map(|n| waits(&format!("t{n}"), "waits"))
            .collect();
        let (r, told) = queue(&many, true);
        assert!(r.unwrap_err().kind == "too_many" && told.is_empty());
    }

    #[test]
    fn starts_in_a_worktree_of_its_own() {
        let (t, _) = with_tree("start-now");
        let user = user(&t);
        std::fs::write(
            t.0.join("ringmaster.toml"),
            "[workspace]\nsetup = \"echo ready > ready.txt\"\nenv = { STAGE = \"test\" }\n",
        )
        .unwrap();
        let plan = Plan::of(order(&t, "Write docs"), &user).unwrap();
        let (r, told) = with(true, |core| {
            plan.agree(core, true, &|_| ()).unwrap();
            plan.start(core, "t2", &user, &|_| ())
        });
        let s = r.unwrap();
        assert_eq!((s.id.as_str(), s.branch.as_str()), ("t7", "ring/docs"));
        assert!(s.dir.join("ready.txt").exists());
        assert!(matches!(&told[0], Op::TrustProject { later: true, hash, .. } if !hash.is_empty()));
        let Op::Run(r) = &told[1] else {
            panic!("{told:?}");
        };
        assert_eq!(r.task.as_deref(), Some("Write docs"));
        let env = &r.spec.as_ref().unwrap().env;
        assert!(env.contains(&("STAGE".into(), "test".into())));
        let labels: Vec<&str> = told
            .iter()
            .filter_map(|op| match op {
                Op::Label { key, .. } => Some(key.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["worktree", "branch", "origin", TASK, AGENT]);
        assert!(matches!(told.last(), Some(Op::Do { t: Some(t), .. }) if t == "t2"));
    }

    #[test]
    fn what_cannot_work_is_said_at_once() {
        let t = repo("start-bad");
        let user = user(&t);
        let mut o = order(&t, "x");
        o.here = std::env::temp_dir();
        assert!(Plan::of(o, &user).is_err(), "not in a repository");
    }
}
