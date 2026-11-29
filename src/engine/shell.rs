//! What to run in a new pane: which shell, with which arguments,
//! environment and folder. Also the optional prompt integration for zsh
//! and bash (a small startup file that sets the prompt from Silk's config
//! AFTER the user's own config has run).

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SpawnSpec {
    pub program: PathBuf,
    /// argv, including argv[0].
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    /// Variables to set (on top of Silk's own environment).
    pub env: Vec<(String, String)>,
}

pub struct ShellOptions<'a> {
    /// "zsh", "bash", a path, or "" for $SHELL.
    pub shell: &'a str,
    pub login: bool,
    /// "" = keep the shell's own prompt.
    pub prompt: &'a str,
    pub right_prompt: &'a str,
    /// Shell integration (zsh, bash): prompt marks (OSC 133) for
    /// jump_to_prompt, the folder (OSC 7) and an automatic title.
    pub integration: bool,
    pub cwd: PathBuf,
}

const SEARCH_DIRS: &[&str] = &["/bin", "/usr/bin", "/opt/homebrew/bin", "/usr/local/bin"];

/// Finds a shell by name ("fish") or path. Falls back to $SHELL, then
/// /bin/zsh, so a typo never leaves the user without a shell.
pub fn resolve_shell(name: &str) -> PathBuf {
    let name = name.trim();
    let from_env = || {
        std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };
    if name.is_empty() {
        return from_env().unwrap_or_else(|| PathBuf::from("/bin/zsh"));
    }
    if name.contains('/') {
        let p = PathBuf::from(name);
        if p.is_file() {
            return p;
        }
    } else {
        let path_var = std::env::var("PATH").unwrap_or_default();
        let dirs = SEARCH_DIRS
            .iter()
            .map(PathBuf::from)
            .chain(std::env::split_paths(&path_var));
        for dir in dirs {
            let p = dir.join(name);
            if p.is_file() {
                return p;
            }
        }
    }
    eprintln!("silk: shell `{name}` not found, using $SHELL");
    from_env().unwrap_or_else(|| PathBuf::from("/bin/zsh"))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Zsh,
    Bash,
    Other,
}

fn kind_of(program: &Path) -> Kind {
    match program.file_name().and_then(|n| n.to_str()) {
        Some("zsh") => Kind::Zsh,
        Some("bash") => Kind::Bash,
        _ => Kind::Other,
    }
}

/// Built-in prompt presets: (zsh, bash).
fn preset(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "silk" => (
            "%F{red}%~%f %F{red}❯%f ",
            "\\[\\e[31m\\]\\w\\[\\e[0m\\] \\[\\e[31m\\]❯\\[\\e[0m\\] ",
        ),
        "minimal" => ("%~ ❯ ", "\\w ❯ "),
        "classic" => ("%n@%m %~ %# ", "\\u@\\h \\w \\$ "),
        "arrow" => (
            "%F{red}➜%f %F{cyan}%c%f ",
            "\\[\\e[31m\\]➜\\[\\e[0m\\] \\[\\e[36m\\]\\W\\[\\e[0m\\] ",
        ),
        _ => return None,
    })
}

const ZSH_INTEGRATION: &str = r#"# Silk prompt integration (generated, safe to delete).
# Silk points ZDOTDIR here so this file runs first. Put ZDOTDIR back so
# zsh reads the user's own files, then set the prompt after they ran.
if [[ -n "$SILK_ORIG_ZDOTDIR" ]]; then ZDOTDIR="$SILK_ORIG_ZDOTDIR"; else unset ZDOTDIR; fi
unset SILK_ORIG_ZDOTDIR
[[ -f "${ZDOTDIR:-$HOME}/.zshenv" ]] && source "${ZDOTDIR:-$HOME}/.zshenv"
_silk_prompt() {
  [[ -n "$SILK_PROMPT" ]] && PROMPT="$SILK_PROMPT"
  [[ -n "$SILK_RPROMPT" ]] && RPROMPT="$SILK_RPROMPT"
}
# Runs once at the first prompt (after .zshrc), then moves the real hook
# to the end of precmd_functions so prompt frameworks don't override it.
_silk_prompt_init() {
  # After .zshrc set PATH: the `silk` command of this Silk, if missing.
  [[ -n "$SILK_BIN_DIR" && ":$PATH:" != *":$SILK_BIN_DIR:"* ]] && PATH="$PATH:$SILK_BIN_DIR"
  precmd_functions=(${precmd_functions:#_silk_prompt_init})
  precmd_functions+=(_silk_prompt)
  _silk_prompt
}
typeset -ga precmd_functions
precmd_functions+=(_silk_prompt_init)
# Shell integration: tell Silk where prompts start (OSC 133), the current
# folder (OSC 7) and a title (cwd at the prompt, the command while it runs).
if [[ -n "$SILK_INTEGRATION" ]]; then
  _silk_marks_precmd() {
    print -rn -- $'\e]133;D\a\e]133;A\a\e]7;file://'"${HOST}${PWD}"$'\a'
    print -Pn -- '\e]2;%~\a'
  }
  _silk_marks_preexec() {
    print -rn -- $'\e]133;C\a\e]2;'"${1//[[:cntrl:]]/}"$'\a'
  }
  typeset -ga preexec_functions
  precmd_functions+=(_silk_marks_precmd)
  preexec_functions+=(_silk_marks_preexec)
fi
unset SILK_INTEGRATION
"#;

const BASH_INTEGRATION: &str = r#"# Silk prompt integration (generated, safe to delete).
# bash runs this instead of ~/.bashrc, so load the usual files first.
if [ -n "$SILK_LOGIN" ]; then
  [ -f /etc/profile ] && . /etc/profile
  if [ -f ~/.bash_profile ]; then . ~/.bash_profile
  elif [ -f ~/.bash_login ]; then . ~/.bash_login
  elif [ -f ~/.profile ]; then . ~/.profile
  fi
else
  [ -f ~/.bashrc ] && . ~/.bashrc
fi
unset SILK_LOGIN
# The `silk` command of this Silk, if PATH lacks it.
case ":$PATH:" in *":$SILK_BIN_DIR:"*) ;; *) [ -n "$SILK_BIN_DIR" ] && PATH="$PATH:$SILK_BIN_DIR" ;; esac
_silk_prompt() {
  [ -n "$SILK_PROMPT" ] && PS1="$SILK_PROMPT"
  if [ -n "$_SILK_MARKS" ]; then
    printf '\e]133;D\a\e]133;A\a\e]7;file://%s%s\a\e]2;%s\a' "$HOSTNAME" "$PWD" "${PWD/#$HOME/\~}"
  fi
}
_SILK_MARKS="$SILK_INTEGRATION"
unset SILK_INTEGRATION
PROMPT_COMMAND="${PROMPT_COMMAND:+$PROMPT_COMMAND; }_silk_prompt"
"#;

/// Writes `content` to `path` unless it is already there.
fn write_if_changed(path: &Path, content: &str) -> std::io::Result<()> {
    if fs::read_to_string(path).is_ok_and(|old| old == content) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)
}

fn base_env() -> Vec<(String, String)> {
    let mut env = vec![
        ("TERM".into(), "xterm-256color".into()),
        ("COLORTERM".into(), "truecolor".into()),
        ("TERM_PROGRAM".into(), "Silk".into()),
        (
            "TERM_PROGRAM_VERSION".into(),
            env!("CARGO_PKG_VERSION").into(),
        ),
    ];
    // Apps started from Finder get no locale; shells need UTF-8.
    if std::env::var_os("LANG").is_none() {
        env.push(("LANG".into(), "en_US.UTF-8".into()));
    }
    if let Some(dir) = bin_dir() {
        env.push(("SILK_BIN_DIR".into(), dir));
    }
    env
}

/// The folder of the running `silk` binary (inside Silk.app when bundled):
/// shell integration adds it to PATH so `silk` works in Silk terminals.
pub fn bin_dir() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.to_string_lossy().into_owned())
}

/// Builds the command for a new pane. `integration_dir` is where the
/// prompt startup files go (a cache folder).
pub fn build(opts: &ShellOptions, integration_dir: &Path) -> SpawnSpec {
    let program = resolve_shell(opts.shell);
    let name = program
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sh".into());
    let argv0 = if opts.login {
        format!("-{name}")
    } else {
        name.clone()
    };
    let mut spec = SpawnSpec {
        program: program.clone(),
        argv: vec![argv0],
        cwd: opts.cwd.clone(),
        env: base_env(),
    };

    let kind = kind_of(&program);
    let (prompt, right) = match preset(opts.prompt) {
        Some((zsh, bash)) => (
            if kind == Kind::Bash { bash } else { zsh }.to_string(),
            opts.right_prompt.to_string(),
        ),
        None => (opts.prompt.to_string(), opts.right_prompt.to_string()),
    };
    if prompt.is_empty() && right.is_empty() && !opts.integration {
        return spec;
    }
    if opts.integration {
        spec.env.push(("SILK_INTEGRATION".into(), "1".into()));
    }

    match kind {
        Kind::Zsh => {
            let dir = integration_dir.join("zsh");
            match write_if_changed(&dir.join(".zshenv"), ZSH_INTEGRATION) {
                Ok(()) => {
                    let orig = std::env::var("ZDOTDIR").unwrap_or_default();
                    spec.env.push(("SILK_ORIG_ZDOTDIR".into(), orig));
                    spec.env
                        .push(("ZDOTDIR".into(), dir.to_string_lossy().into_owned()));
                    spec.env.push(("SILK_PROMPT".into(), prompt));
                    spec.env.push(("SILK_RPROMPT".into(), right));
                }
                Err(e) => eprintln!("silk: prompt integration: {e}"),
            }
        }
        Kind::Bash => {
            let file = integration_dir.join("bash").join("silk.bash");
            match write_if_changed(&file, BASH_INTEGRATION) {
                Ok(()) => {
                    // --rcfile only works for non-login shells, so login is
                    // emulated inside the file.
                    spec.argv = vec![
                        name,
                        "--rcfile".into(),
                        file.to_string_lossy().into_owned(),
                        "-i".into(),
                    ];
                    if opts.login {
                        spec.env.push(("SILK_LOGIN".into(), "1".into()));
                    }
                    spec.env.push(("SILK_PROMPT".into(), prompt));
                }
                Err(e) => eprintln!("silk: prompt integration: {e}"),
            }
        }
        Kind::Other if !prompt.is_empty() || !right.is_empty() => {
            eprintln!("silk: `prompt` is supported for zsh and bash only")
        }
        Kind::Other => {}
    }
    spec
}

pub fn integration_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("silk")
        .join("shell")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts<'a>(shell: &'a str, prompt: &'a str) -> ShellOptions<'a> {
        ShellOptions {
            shell,
            login: true,
            prompt,
            right_prompt: "",
            integration: false,
            cwd: PathBuf::from("/tmp"),
        }
    }

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("silk-shell-{name}-{}", std::process::id()))
    }

    #[test]
    fn resolves_by_name_and_path() {
        assert_eq!(resolve_shell("zsh"), PathBuf::from("/bin/zsh"));
        assert_eq!(resolve_shell("/bin/bash"), PathBuf::from("/bin/bash"));
    }

    #[test]
    fn unknown_shell_falls_back() {
        assert!(resolve_shell("no-such-shell-xyz").is_file());
    }

    #[test]
    fn no_prompt_means_plain_login_shell() {
        let spec = build(&opts("zsh", ""), &tmp("plain"));
        assert_eq!(spec.argv, ["-zsh"]);
        assert!(!spec.env.iter().any(|(k, _)| k == "ZDOTDIR"));
        assert!(
            spec.env
                .iter()
                .any(|(k, v)| k == "TERM" && v == "xterm-256color")
        );
    }

    #[test]
    fn zsh_prompt_uses_zdotdir() {
        let dir = tmp("zsh");
        let spec = build(&opts("zsh", "minimal"), &dir);
        let get = |key: &str| {
            spec.env
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(get("SILK_PROMPT").as_deref(), Some("%~ ❯ "));
        assert_eq!(
            get("ZDOTDIR"),
            Some(dir.join("zsh").to_string_lossy().into_owned())
        );
        assert!(dir.join("zsh/.zshenv").is_file());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn bash_prompt_uses_rcfile() {
        let dir = tmp("bash");
        let spec = build(&opts("bash", "\\w > "), &dir);
        assert_eq!(spec.argv[1], "--rcfile");
        assert_eq!(spec.argv[3], "-i");
        assert!(spec.env.contains(&("SILK_LOGIN".into(), "1".into())));
        let _ = fs::remove_dir_all(dir);
    }

    /// Runs the real shell (with the user's own dotfiles) and waits until
    /// Silk's prompt shows up.
    fn prompt_appears(shell: &str, prompt: &str, expect: &str) {
        use crate::engine::grid::Term;
        use crate::engine::parser::Parser;
        use crate::engine::pty::Pty;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let dir = tmp(&format!("live-{shell}"));
        let spec = build(&opts(shell, prompt), &dir);
        let mut pty = Pty::spawn(&spec, 80, 10).expect("spawn");
        let (tx, rx) = mpsc::channel();
        pty.spawn_reader(move |b| drop(tx.send(b)), || {})
            .expect("reader");
        let mut term = Term::new(80, 10, 100);
        let mut parser = Parser::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut found = false;
        while Instant::now() < deadline && !found {
            if let Ok(bytes) = rx.recv_timeout(Duration::from_millis(200)) {
                parser.advance(&mut term, &bytes);
                // Answer cursor-position queries some prompts send.
                let replies = std::mem::take(&mut term.responses);
                pty.write(&replies);
            }
            found = term.lines_text().iter().any(|l| l.starts_with(expect));
        }
        pty.write(b"exit\n");
        let _ = fs::remove_dir_all(dir);
        assert!(found, "{shell}: {:?}", term.lines_text());
    }

    #[test]
    fn zsh_shows_silk_prompt() {
        prompt_appears("zsh", "SILKZ> ", "SILKZ>");
    }

    #[test]
    fn bash_shows_silk_prompt() {
        prompt_appears("bash", "SILKB> ", "SILKB>");
    }

    #[test]
    fn zsh_preset_expands() {
        // "classic" = "%n@%m %~ %# "; %n expands to the user name.
        let user = std::env::var("USER").unwrap_or_default();
        prompt_appears("zsh", "classic", &format!("{user}@"));
    }

    /// A real shell with integration puts SILK_BIN_DIR on PATH after the
    /// user's own files ran.
    fn bin_dir_on_path(shell: &str) {
        use crate::engine::grid::Term;
        use crate::engine::parser::Parser;
        use crate::engine::pty::Pty;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let dir = tmp(&format!("path-{shell}"));
        let mut o = opts(shell, "SILKP> ");
        o.integration = true;
        let mut spec = build(&o, &dir);
        spec.env.retain(|(k, _)| k != "SILK_BIN_DIR");
        spec.env
            .push(("SILK_BIN_DIR".into(), "/silk-test-bin".into()));
        let mut pty = Pty::spawn(&spec, 120, 10).expect("spawn");
        let (tx, rx) = mpsc::channel();
        pty.spawn_reader(move |b| drop(tx.send(b)), || {})
            .expect("reader");
        let mut term = Term::new(120, 10, 100);
        let mut parser = Parser::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut asked = false;
        let mut found = false;
        while Instant::now() < deadline && !found {
            if let Ok(bytes) = rx.recv_timeout(Duration::from_millis(200)) {
                parser.advance(&mut term, &bytes);
                let replies = std::mem::take(&mut term.responses);
                pty.write(&replies);
            }
            let lines = term.lines_text();
            if !asked && lines.iter().any(|l| l.starts_with("SILKP>")) {
                pty.write(b"case :$PATH: in *:/silk-test-bin:*) echo ON''PATH;; esac\n");
                asked = true;
            }
            found = lines.iter().any(|l| l.trim() == "ONPATH");
        }
        pty.write(b"exit\n");
        let _ = fs::remove_dir_all(dir);
        assert!(found, "{shell}: {:?}", term.lines_text());
    }

    #[test]
    fn zsh_gets_silk_on_path() {
        bin_dir_on_path("zsh");
    }

    #[test]
    fn bash_gets_silk_on_path() {
        bin_dir_on_path("bash");
    }
}
