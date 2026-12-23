//! Sums of what turns used: by day, project, agent and model. Pure.

use super::store::{Turn, Used};
use std::collections::HashMap;

/// What some turns used together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sum {
    pub turns: u64,
    pub input: u64,
    pub output: u64,
    pub read: u64,
    pub write: u64,
    /// US dollars the agents reported; None: none of them did.
    pub cost: Option<f64>,
    /// Turns whose agent reported no cost, or not for all of it.
    pub unpriced: u64,
}

impl Sum {
    pub fn tokens(&self) -> u64 {
        self.input + self.output + self.cache()
    }

    pub fn cache(&self) -> u64 {
        self.read + self.write
    }

    fn take(&mut self, u: &Used) {
        self.input += u.input;
        self.output += u.output;
        self.read += u.read;
        self.write += u.write;
        if let Some(c) = u.cost {
            *self.cost.get_or_insert(0.0) += c;
        }
    }

    pub fn add(&mut self, t: &Turn) {
        let turns = |priced: bool| {
            let of = t.used.iter().filter(|u| u.cost.is_some() == priced);
            of.map(|u| u.turns).sum::<u64>().min(t.turns)
        };
        self.unpriced += turns(false).max(t.turns - turns(true));
        self.turns += t.turns;
        t.used.iter().for_each(|u| self.take(u));
    }

    fn add_model(&mut self, u: &Used) {
        self.turns += u.turns;
        self.unpriced += if u.cost.is_none() { u.turns } else { 0 };
        self.take(u);
    }

    pub fn of<'a>(turns: impl IntoIterator<Item = &'a Turn>) -> Sum {
        let mut sum = Sum::default();
        turns.into_iter().for_each(|t| sum.add(t));
        sum
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    Project,
    Agent,
    Model,
}

/// The last `n` days up to `today`.
pub fn last(turns: &[Turn], today: i64, n: i64) -> impl Iterator<Item = &Turn> {
    turns
        .iter()
        .filter(move |t| t.day > today - n && t.day <= today)
}

/// A sum for each of the last `n` days, the oldest first.
pub fn by_day(turns: &[Turn], today: i64, n: i64) -> Vec<(i64, Sum)> {
    let mut out: Vec<(i64, Sum)> = (0..n)
        .map(|i| (today - n + 1 + i, Sum::default()))
        .collect();
    for t in last(turns, today, n) {
        out[(t.day - (today - n + 1)) as usize].1.add(t);
    }
    out
}

/// A sum for each project (its folder), agent (its profile) or model.
pub fn grouped<'a>(turns: impl Iterator<Item = &'a Turn>, by: By) -> Vec<(String, Sum)> {
    let mut out: Vec<(String, Sum)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut sum = |key: &str, f: &dyn Fn(&mut Sum)| {
        let i = *at.entry(key.to_string()).or_insert(out.len());
        if i == out.len() {
            out.push((key.to_string(), Sum::default()));
        }
        f(&mut out[i].1);
    };
    for t in turns {
        match by {
            By::Project => sum(&t.dir, &|s| s.add(t)),
            By::Agent if t.profile.is_empty() => sum(&t.agent, &|s| s.add(t)),
            By::Agent => sum(&t.profile, &|s| s.add(t)),
            By::Model if t.used.is_empty() => sum("", &|s| s.add(t)),
            By::Model => t
                .used
                .iter()
                .for_each(|u| sum(&u.model, &|s| s.add_model(u))),
        }
    }
    out
}

/// "940", "12k", "1.2M".
pub fn tokens(n: u64) -> String {
    let short = |x: f64, unit: &str| match x < 9.95 {
        true => format!("{x:.1}{unit}"),
        false => format!("{x:.0}{unit}"),
    };
    match n {
        0..1_000 => n.to_string(),
        1_000..999_500 => short(n as f64 / 1e3, "k"),
        999_500..999_500_000 => short(n as f64 / 1e6, "M"),
        _ => short(n as f64 / 1e9, "B"),
    }
}

/// "$12.40"; what is less than a cent isn't nothing.
pub fn dollars(c: f64) -> String {
    match c {
        c if c <= 0.0 => "$0.00".into(),
        c if c < 0.005 => "<$0.01".into(),
        c => format!("${c:.2}"),
    }
}

/// The cost of a sum in words; "≥": some of its turns came without one.
pub fn cost(s: &Sum) -> Option<String> {
    let least = if s.unpriced > 0 { "≥" } else { "" };
    s.cost.map(|c| format!("{least}{}", dollars(c)))
}

#[cfg(test)]
pub mod tests {
    use super::super::store::tests::{turn, used};
    use super::*;

    /// Three days before day 100, two projects, three agents.
    pub fn history() -> Vec<Turn> {
        let opus = |c| used("claude-opus-5-6", [1_000, 2_000, 30_000, 4_000], Some(c));
        let codex = used("gpt-6-codex", [500, 700, 90_000, 0], None);
        let mut own = turn(100, "claude", "/w/ring", vec![opus(1.0)]);
        own.profile = "work".into();
        vec![
            turn(60, "claude", "/w/old", vec![opus(9.0)]),
            turn(72, "claude", "/w/ring", vec![opus(0.5)]),
            turn(97, "claude", "/w/ring", vec![opus(2.0)]),
            turn(
                99,
                "claude",
                "/w/site",
                vec![
                    opus(0.25),
                    used("claude-haiku-5-5", [10, 20, 0, 0], Some(0.001)),
                ],
            ),
            turn(100, "codex", "/w/site", vec![codex]),
            turn(100, "gemini", "/w/site", vec![]),
            own,
        ]
    }

    #[test]
    fn sums_the_last_days() {
        let all = history();
        let today = Sum::of(last(&all, 100, 1));
        assert_eq!((today.turns, today.unpriced), (3, 2));
        assert_eq!(cost(&today).unwrap(), "≥$1.00");
        assert_eq!(
            (today.input, today.output, today.cache()),
            (1_500, 2_700, 124_000)
        );
        let week = Sum::of(last(&all, 100, 7));
        assert_eq!((week.turns, cost(&week).unwrap().as_str()), (5, "≥$3.25"));
        let month = Sum::of(last(&all, 100, 30));
        assert_eq!((month.turns, cost(&month).unwrap().as_str()), (6, "≥$3.75"));
        let days = by_day(&all, 100, 7);
        let turns: Vec<u64> = days.iter().map(|d| d.1.turns).collect();
        assert_eq!((days[0].0, turns), (94, vec![0, 0, 0, 1, 0, 1, 3]));
    }

    #[test]
    fn groups_by_project_agent_and_model() {
        let all = history();
        let of = |by| -> Vec<(String, u64)> {
            let all = grouped(last(&all, 100, 7), by);
            all.into_iter().map(|(k, s)| (k, s.turns)).collect()
        };
        let list = |x: &[(&str, u64)]| -> Vec<(String, u64)> {
            x.iter().map(|(k, n)| (k.to_string(), *n)).collect()
        };
        assert_eq!(of(By::Project), list(&[("/w/ring", 2), ("/w/site", 3)]));
        assert_eq!(
            of(By::Agent),
            list(&[("claude", 2), ("codex", 1), ("gemini", 1), ("work", 1)])
        );
        assert_eq!(
            of(By::Model),
            list(&[
                ("claude-opus-5-6", 3),
                ("claude-haiku-5-5", 1),
                ("gpt-6-codex", 1),
                ("", 1)
            ])
        );
    }

    #[test]
    fn a_sum_knows_what_has_no_cost() {
        let mut t = turn(1, "x", "/w", vec![]);
        t.turns = 5;
        t.used = vec![
            Used {
                turns: 2,
                ..used("m", [1, 0, 0, 0], Some(1.0))
            },
            Used {
                turns: 1,
                ..used("m", [1, 0, 0, 0], None)
            },
        ];
        // Two of the five reported nothing at all.
        assert_eq!(Sum::of([&t]).unpriced, 3);
        t.used.pop();
        assert_eq!(Sum::of([&t]).unpriced, 3);
        assert_eq!(cost(&Sum::of([&turn(1, "x", "/w", vec![])])), None);
    }

    #[test]
    fn numbers_are_short() {
        let all = [
            0,
            999,
            1_000,
            9_949,
            12_300,
            999_499,
            999_500,
            45_000_000,
            2_000_000_000,
        ];
        let all = all.map(tokens);
        assert_eq!(
            all,
            [
                "0", "999", "1.0k", "9.9k", "12k", "999k", "1.0M", "45M", "2.0B"
            ]
        );
        assert_eq!(
            [0.0, 0.001, 0.005, 12.4].map(dollars),
            ["$0.00", "<$0.01", "$0.01", "$12.40"]
        );
    }
}
