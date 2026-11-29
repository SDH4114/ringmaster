//! SSH machines (like herdr-app's Machines): a space can live on another
//! machine; its tabs and splits start `ssh -t <target>` instead of a local
//! shell. Targets come from `~/.ssh/config` or are typed (`user@host`).

/// `Host` names from an ssh config (no wildcards or negations).
pub fn ssh_hosts(config: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in config.lines() {
        let line = line.trim();
        let Some((key, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        if !key.eq_ignore_ascii_case("host") {
            continue;
        }
        for name in rest.split_whitespace() {
            if name.contains(['*', '?', '!']) || out.iter().any(|h| h == name) {
                continue;
            }
            out.push(name.to_string());
        }
    }
    out
}

/// Hosts from `~/.ssh/config`.
pub fn read_hosts() -> Vec<String> {
    dirs::home_dir()
        .and_then(|h| std::fs::read_to_string(h.join(".ssh/config")).ok())
        .map(|t| ssh_hosts(&t))
        .unwrap_or_default()
}

/// The command a pane on `target` runs.
pub fn ssh_argv(target: &str) -> Vec<String> {
    vec!["ssh".into(), "-t".into(), target.into()]
}

/// A short name for a target: the host without the user.
pub fn label(target: &str) -> String {
    target.rsplit('@').next().unwrap_or(target).to_string()
}

/// A typed target is a plain `[user@]host[:port]`-ish word: no spaces or
/// shell characters (it goes to ssh as one argument, but keep it sane).
pub fn valid(target: &str) -> bool {
    !target.is_empty()
        && !target.starts_with('-')
        && target.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '-' | '_' | ':' | '[' | ']')
        })
}

/// The TOML array literal for `machines = [...]`.
pub fn toml_list(list: &[String]) -> String {
    let items: Vec<String> = list
        .iter()
        .map(|m| format!("\"{}\"", m.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect();
    format!("[{}]", items.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_from_ssh_config() {
        let cfg = "Host *\n  ServerAliveInterval 30\nHost vps pi\n  HostName 1.2.3.4\nhost  box\nHost !bad *.corp\nMatch host x\nHost vps\n";
        assert_eq!(ssh_hosts(cfg), ["vps", "pi", "box"]);
    }

    #[test]
    fn targets() {
        assert_eq!(label("me@vps.example.com"), "vps.example.com");
        assert_eq!(label("pi"), "pi");
        assert!(valid("me@host-1.local"));
        assert!(!valid("-oProxyCommand=x"));
        assert!(!valid("a b"));
        assert!(!valid("x;rm"));
        assert_eq!(ssh_argv("pi"), ["ssh", "-t", "pi"]);
        assert_eq!(toml_list(&["a".into(), "b@c".into()]), "[\"a\", \"b@c\"]");
    }
}
