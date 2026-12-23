//! What to run in a new pane: which shell, with which arguments,
//! environment and folder. Also the optional prompt integration for zsh
//! and bash (a small startup file that sets the prompt from Ringmaster's config
//! AFTER the user's own config has run), and shell integration for zsh,
//! bash, fish, elvish and nushell (Ghostty's way: ZDOTDIR, --rcfile, or
//! files found through XDG_DATA_DIRS).

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SpawnSpec {
    pub program: PathBuf,
    /// argv, including argv[0].
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    /// Variables to set (on top of Ringmaster's own environment).
    pub env: Vec<(String, String)>,
}

pub struct ShellOptions<'a> {
    /// "zsh", "bash", a path, or "" for $SHELL.
    pub shell: &'a str,
    pub login: bool,
    /// "" = keep the shell's own prompt.
    pub prompt: &'a str,
    pub right_prompt: &'a str,
    /// Shell integration: prompt marks (OSC 133) for jump_to_prompt, the
    /// folder (OSC 7) and an automatic title.
    pub integration: bool,
    /// With integration: the cursor at the prompt (DECSCUSR 5 = blinking
    /// bar, 6 = steady bar); the normal one comes back for commands.
    pub cursor: Option<u8>,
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
    eprintln!("ring: shell `{name}` not found, using $SHELL");
    from_env().unwrap_or_else(|| PathBuf::from("/bin/zsh"))
}

/// The shell `-lic` scripts run through: the person's, unless that doesn't
/// take them (fish, nu, elvish); then zsh where it is (always on macOS),
/// else sh.
pub fn script_shell(name: &str) -> PathBuf {
    let sh = resolve_shell(name);
    if sh
        .file_name()
        .is_some_and(|n| matches!(n.to_str(), Some("zsh" | "bash" | "sh")))
    {
        return sh;
    }
    let zsh = PathBuf::from("/bin/zsh");
    match zsh.exists() {
        true => zsh,
        false => PathBuf::from("/bin/sh"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Zsh,
    Bash,
    Fish,
    Elvish,
    Nu,
    Other,
}

fn kind_of(program: &Path) -> Kind {
    match program.file_name().and_then(|n| n.to_str()) {
        Some("zsh") => Kind::Zsh,
        Some("bash") => Kind::Bash,
        Some("fish") => Kind::Fish,
        Some("elvish") => Kind::Elvish,
        Some("nu") => Kind::Nu,
        _ => Kind::Other,
    }
}

/// The prompt cursor the config asks for (`shell_cursor`), blinking like
/// the configured cursor.
pub fn prompt_cursor(cfg: &crate::config::Config) -> Option<u8> {
    (cfg.shell_integration && cfg.shell_cursor).then_some(if cfg.cursor_blink { 5 } else { 6 })
}

/// Built-in prompt presets: (zsh, bash).
fn preset(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        // "silk": its name from when the app was Silk.
        "ringmaster" | "silk" => (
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

const ZSH_INTEGRATION: &str = r#"# Ringmaster prompt integration (generated, safe to delete).
# Ringmaster points ZDOTDIR here so this file runs first. Put ZDOTDIR back so
# zsh reads the user's own files, then set the prompt after they ran.
if [[ -n "$RING_ORIG_ZDOTDIR" ]]; then ZDOTDIR="$RING_ORIG_ZDOTDIR"; else unset ZDOTDIR; fi
unset RING_ORIG_ZDOTDIR
[[ -f "${ZDOTDIR:-$HOME}/.zshenv" ]] && source "${ZDOTDIR:-$HOME}/.zshenv"
_ring_prompt() {
  [[ -n "$RING_PROMPT" ]] && PROMPT="$RING_PROMPT"
  [[ -n "$RING_RPROMPT" ]] && RPROMPT="$RING_RPROMPT"
  # The prompt's end (OSC 133;B): typing starts there, so a click in the
  # command can move the cursor. Runs last, after prompt frameworks.
  if [[ -n "$_ring_input_mark" && "$PROMPT" != *$'\e]133;B\a'* ]]; then
    PROMPT="$PROMPT%{"$'\e]133;B\a'"%}"
  fi
}
# Runs once at the first prompt (after .zshrc), then moves the real hook
# to the end of precmd_functions so prompt frameworks don't override it.
_ring_prompt_init() {
  # After .zshrc set PATH: the `ring` command of this Ringmaster, if missing.
  [[ -n "$RING_BIN_DIR" && ":$PATH:" != *":$RING_BIN_DIR:"* ]] && PATH="$PATH:$RING_BIN_DIR"
  precmd_functions=(${precmd_functions:#_ring_prompt_init})
  precmd_functions+=(_ring_prompt)
  _ring_prompt
}
typeset -ga precmd_functions
precmd_functions+=(_ring_prompt_init)
# Shell integration: tell Ringmaster where prompts start (OSC 133), the current
# folder (OSC 7) and a title (cwd at the prompt, the command while it runs).
if [[ -n "$RING_INTEGRATION" ]]; then
  # A bar cursor at the prompt, the normal one for commands.
  _ring_cursor="$RING_CURSOR"
  _ring_input_mark=1
  _ring_marks_precmd() {
    # redraw=1: zsh draws its prompt again itself when the width changes.
    print -rn -- $'\e]133;D\a\e]133;A;redraw=1\a\e]7;file://'"${HOST}${PWD}"$'\a'
    print -Pn -- '\e]2;%~\a'
    [[ -n "$_ring_cursor" ]] && print -rn -- $'\e['"$_ring_cursor"' q'
  }
  _ring_marks_preexec() {
    [[ -n "$_ring_cursor" ]] && print -rn -- $'\e[0 q'
    print -rn -- $'\e]133;C\a\e]2;'"${1//[[:cntrl:]]/}"$'\a'
  }
  typeset -ga preexec_functions
  precmd_functions+=(_ring_marks_precmd)
  preexec_functions+=(_ring_marks_preexec)
fi
unset RING_INTEGRATION RING_CURSOR
"#;

const BASH_INTEGRATION: &str = r#"# Ringmaster prompt integration (generated, safe to delete).
# bash runs this instead of ~/.bashrc, so load the usual files first.
if [ -n "$RING_LOGIN" ]; then
  [ -f /etc/profile ] && . /etc/profile
  if [ -f ~/.bash_profile ]; then . ~/.bash_profile
  elif [ -f ~/.bash_login ]; then . ~/.bash_login
  elif [ -f ~/.profile ]; then . ~/.profile
  fi
else
  [ -f ~/.bashrc ] && . ~/.bashrc
fi
unset RING_LOGIN
# The `ring` command of this Ringmaster, if PATH lacks it.
case ":$PATH:" in *":$RING_BIN_DIR:"*) ;; *) [ -n "$RING_BIN_DIR" ] && PATH="$PATH:$RING_BIN_DIR" ;; esac
_ring_prompt() {
  [ -n "$RING_PROMPT" ] && PS1="$RING_PROMPT"
  if [ -n "$_RING_MARKS" ]; then
    printf '\e]133;D\a\e]133;A\a\e]7;file://%s%s\a\e]2;%s\a' "$HOSTNAME" "$PWD" "${PWD/#$HOME/\~}"
    [ -n "$_RING_CURSOR" ] && printf '\e[%s q' "$_RING_CURSOR"
    # The prompt's end (OSC 133;B): typing starts there.
    case "$PS1" in *'\e]133;B\a'*) ;; *) PS1="$PS1"'\[\e]133;B\a\]' ;; esac
  fi
}
_RING_MARKS="$RING_INTEGRATION"
_RING_CURSOR=
# bash 4.4+ prints PS0 before each command: output starts there, and the
# prompt's bar cursor goes back to normal (older bash has no hook for it).
if [ -n "$_RING_MARKS" ] && { [ "${BASH_VERSINFO[0]}" -gt 4 ] || { [ "${BASH_VERSINFO[0]}" -eq 4 ] && [ "${BASH_VERSINFO[1]}" -ge 4 ]; }; }; then
  _RING_CURSOR="$RING_CURSOR"
  PS0="${PS0}"'\e]133;C\a'
  [ -n "$_RING_CURSOR" ] && PS0="${PS0}"'\e[0 q'
fi
unset RING_INTEGRATION RING_CURSOR
PROMPT_COMMAND="${PROMPT_COMMAND:+$PROMPT_COMMAND; }_ring_prompt"
"#;

const FISH_INTEGRATION: &str = r#"# Ringmaster shell integration for fish (generated, safe to delete).
# Ringmaster put its folder first in XDG_DATA_DIRS so fish finds this file; take
# it out again so other programs don't see it.
if set -q RING_XDG_DIR; and set -q XDG_DATA_DIRS
    set --local dirs (string split : -- $XDG_DATA_DIRS)
    if set --local i (contains --index -- $RING_XDG_DIR $dirs)
        set --erase dirs[$i]
    end
    if set -q dirs[1]
        set --global --export XDG_DATA_DIRS (string join : -- $dirs)
    else
        set --erase XDG_DATA_DIRS
    end
end
set --erase RING_XDG_DIR
status --is-interactive; or exit 0

set --global __ring_cursor "$RING_CURSOR"
set --erase RING_CURSOR

# At the first prompt, after config.fish.
function __ring_setup --on-event fish_prompt
    functions --erase __ring_setup
    if test -n "$RING_BIN_DIR"; and not contains -- $RING_BIN_DIR $PATH
        set --global --export --append PATH $RING_BIN_DIR
    end

    function __ring_prompt_start --on-event fish_prompt --on-event fish_posterror
        if test "$__ring_state" != prompt
            printf '\e]133;D\a'
        end
        set --global __ring_state prompt
        printf '\e]133;A\a'
        if test -n "$__ring_cursor"; and not functions -q fish_vi_cursor_handle
            printf '\e[%s q' $__ring_cursor
        end
    end

    function __ring_output_start --on-event fish_preexec
        set --global __ring_state exec
        if test -n "$__ring_cursor"; and not functions -q fish_vi_cursor_handle
            printf '\e[0 q'
        end
        printf '\e]133;C\a'
    end

    function __ring_output_end --on-event fish_postexec
        set --global __ring_state done
        printf '\e]133;D;%s\a' $status
    end

    function __ring_report_cwd --on-variable PWD
        status --is-command-substitution; and return
        printf '\e]7;file://%s%s\a' $hostname (string escape --style=url -- $PWD)
    end

    __ring_prompt_start
    __ring_report_cwd
end
"#;

const ELVISH_INTEGRATION: &str = r#"# Ringmaster shell integration for elvish (generated, safe to delete).
# Elvish finds this module through XDG_DATA_DIRS; load it from rc.elv:
#   if (eq $E:TERM_PROGRAM Ringmaster) { use ring-integration }
use str
use platform

if (and (has-env RING_XDG_DIR) (has-env XDG_DATA_DIRS)) {
  set-env XDG_DATA_DIRS (str:replace $E:RING_XDG_DIR":" "" $E:XDG_DATA_DIRS)
}
unset-env RING_XDG_DIR
var cursor = $E:RING_CURSOR
unset-env RING_CURSOR
var state = ''

fn prompt-start {
  if (not-eq $state prompt) { print "\e]133;D\a" }
  set state = prompt
  print "\e]133;A\a"
  if (not-eq $cursor '') { print "\e["$cursor" q" }
}

fn output-start {|_|
  set state = exec
  if (not-eq $cursor '') { print "\e[0 q" }
  print "\e]133;C\a"
}

fn output-end {|info|
  var code = 0
  if (not-eq $nil $info[error]) { set code = 1 }
  set state = done
  print "\e]133;D;"$code"\a"
}

fn report-pwd { print "\e]7;file://"(platform:hostname)$pwd"\a" }

set edit:before-readline = (conj $edit:before-readline $prompt-start~)
set edit:after-readline = (conj $edit:after-readline $output-start~)
set edit:after-command = (conj $edit:after-command $output-end~)
set after-chdir = (conj $after-chdir {|_| report-pwd })
report-pwd

if (and (has-env RING_BIN_DIR) (not (has-value $paths $E:RING_BIN_DIR))) {
  set paths = [$@paths $E:RING_BIN_DIR]
}
"#;

const NU_INTEGRATION: &str = r#"# Ringmaster shell integration for nushell (generated, safe to delete).
# Nushell marks prompts (OSC 133), reports its folder (OSC 7) and sets the
# title by itself; Ringmaster adds its `ring` command to PATH and takes its
# folder out of XDG_DATA_DIRS again.
if ($env.RING_XDG_DIR? | is-not-empty) and ($env.XDG_DATA_DIRS? | is-not-empty) {
    $env.XDG_DATA_DIRS = ($env.XDG_DATA_DIRS | split row ':' | where {|d| $d != $env.RING_XDG_DIR } | str join ':')
}
hide-env -i RING_XDG_DIR
if ($env.RING_BIN_DIR? | is-not-empty) and ($env.RING_BIN_DIR not-in $env.PATH) {
    $env.PATH = ($env.PATH | append $env.RING_BIN_DIR)
}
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
        ("TERM_PROGRAM".into(), "Ringmaster".into()),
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
        env.push(("RING_BIN_DIR".into(), dir));
    }
    env
}

/// The folder of the running `ring` binary (inside Ringmaster.app when bundled):
/// shell integration adds it to PATH so `ring` works in Ringmaster terminals.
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
        spec.env.push(("RING_INTEGRATION".into(), "1".into()));
        if let Some(c) = opts.cursor {
            spec.env.push(("RING_CURSOR".into(), c.to_string()));
        }
    }

    match kind {
        Kind::Zsh => {
            let dir = integration_dir.join("zsh");
            match write_if_changed(&dir.join(".zshenv"), ZSH_INTEGRATION) {
                Ok(()) => {
                    let orig = std::env::var("ZDOTDIR").unwrap_or_default();
                    spec.env.push(("RING_ORIG_ZDOTDIR".into(), orig));
                    spec.env
                        .push(("ZDOTDIR".into(), dir.to_string_lossy().into_owned()));
                    spec.env.push(("RING_PROMPT".into(), prompt));
                    spec.env.push(("RING_RPROMPT".into(), right));
                }
                Err(e) => eprintln!("ring: prompt integration: {e}"),
            }
        }
        Kind::Bash => {
            let file = integration_dir.join("bash").join("ring.bash");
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
                        spec.env.push(("RING_LOGIN".into(), "1".into()));
                    }
                    spec.env.push(("RING_PROMPT".into(), prompt));
                }
                Err(e) => eprintln!("ring: prompt integration: {e}"),
            }
        }
        Kind::Fish | Kind::Elvish | Kind::Nu if opts.integration => {
            // Like Ghostty: these shells load files from XDG_DATA_DIRS
            // (fish/vendor_conf.d, elvish/lib, nushell/vendor/autoload).
            let files = [
                (
                    "fish/vendor_conf.d/ring-shell-integration.fish",
                    FISH_INTEGRATION,
                ),
                ("elvish/lib/ring-integration.elv", ELVISH_INTEGRATION),
                ("nushell/vendor/autoload/ring.nu", NU_INTEGRATION),
            ];
            match files
                .iter()
                .try_for_each(|(f, text)| write_if_changed(&integration_dir.join(f), text))
            {
                Ok(()) => {
                    let dir = integration_dir.to_string_lossy().into_owned();
                    let old = std::env::var("XDG_DATA_DIRS")
                        .ok()
                        .filter(|d| !d.is_empty())
                        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
                    spec.env
                        .push(("XDG_DATA_DIRS".into(), format!("{dir}:{old}")));
                    spec.env.push(("RING_XDG_DIR".into(), dir));
                }
                Err(e) => eprintln!("ring: shell integration: {e}"),
            }
            if !prompt.is_empty() || !right.is_empty() {
                eprintln!("ring: `prompt` is supported for zsh and bash only")
            }
        }
        _ if !prompt.is_empty() || !right.is_empty() => {
            eprintln!("ring: `prompt` is supported for zsh and bash only")
        }
        _ => {}
    }
    spec
}

pub fn integration_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ringmaster")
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
            cursor: None,
            cwd: PathBuf::from("/tmp"),
        }
    }

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ring-shell-{name}-{}", std::process::id()))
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
        assert_eq!(get("RING_PROMPT").as_deref(), Some("%~ ❯ "));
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
        assert!(spec.env.contains(&("RING_LOGIN".into(), "1".into())));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn fish_elvish_nu_find_files_through_xdg() {
        let dir = tmp("xdg");
        // Any program named fish/elvish/nu: only the name matters here.
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for name in ["fish", "elvish", "nu"] {
            let exe = bin.join(name);
            fs::write(&exe, "").unwrap();
            let mut o = opts(exe.to_str().unwrap(), "");
            o.integration = true;
            o.cursor = Some(5);
            let spec = build(&o, &dir);
            let get = |key: &str| {
                spec.env
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
            };
            let xdg = get("XDG_DATA_DIRS").unwrap();
            assert!(
                xdg.starts_with(&format!("{}:", dir.display())),
                "{name}: {xdg}"
            );
            assert_eq!(
                get("RING_XDG_DIR"),
                Some(dir.to_string_lossy().into_owned())
            );
            assert_eq!(get("RING_CURSOR").as_deref(), Some("5"));
        }
        assert!(
            dir.join("fish/vendor_conf.d/ring-shell-integration.fish")
                .is_file()
        );
        assert!(dir.join("elvish/lib/ring-integration.elv").is_file());
        assert!(dir.join("nushell/vendor/autoload/ring.nu").is_file());
        // Without integration nothing is added.
        let spec = build(&opts(bin.join("fish").to_str().unwrap(), ""), &dir);
        assert!(!spec.env.iter().any(|(k, _)| k == "XDG_DATA_DIRS"));
        let _ = fs::remove_dir_all(dir);
    }

    /// A real zsh with integration: a bar cursor at the prompt, the
    /// normal one back when a command runs.
    #[test]
    fn zsh_bar_cursor_at_prompt() {
        use crate::engine::grid::{CursorShape, Term};
        use crate::engine::parser::Parser;
        use crate::engine::pty::Pty;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let dir = tmp("cursor");
        let mut o = opts("zsh", "RINGC> ");
        o.integration = true;
        o.cursor = Some(6);
        let spec = build(&o, &dir);
        let mut pty = Pty::spawn(&spec, 80, 10).expect("spawn");
        let (tx, rx) = mpsc::channel();
        pty.spawn_reader(move |b| drop(tx.send(b)), || {})
            .expect("reader");
        let mut term = Term::new(80, 10, 100);
        let mut parser = Parser::new();
        let mut wait = |pty: &mut Pty, term: &mut Term, done: &dyn Fn(&Term) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                if let Ok(bytes) = rx.recv_timeout(Duration::from_millis(200)) {
                    parser.advance(term, &bytes);
                    let replies = std::mem::take(&mut term.responses);
                    pty.write(&replies);
                }
                if done(term) {
                    return true;
                }
            }
            false
        };
        let at_prompt = wait(&mut pty, &mut term, &|t| {
            t.lines_text().iter().any(|l| l.starts_with("RINGC>"))
                && t.cursor_shape == Some(CursorShape::Bar)
        });
        assert!(at_prompt, "bar at the prompt: {:?}", term.cursor_shape);
        // The prompt's end is marked (OSC 133;B): a click on the prompt
        // moves the cursor only to the start of what was typed.
        pty.write(b"abc");
        let typed = wait(&mut pty, &mut term, &|t| {
            t.lines_text().iter().any(|l| l.starts_with("RINGC> abc"))
        });
        assert!(typed, "typed: {:?}", term.lines_text());
        let line = term
            .lines_text()
            .iter()
            .position(|l| l.starts_with("RINGC> abc"))
            .unwrap();
        let on_prompt = crate::engine::grid::Point { line, col: 1 };
        assert_eq!(term.cursor_moves_to(on_prompt), Some(-3));
        pty.write(b"\x15sleep 2\n");
        let running = wait(&mut pty, &mut term, &|t| t.cursor_shape.is_none());
        pty.write(b"exit\n");
        let _ = fs::remove_dir_all(dir);
        assert!(running, "normal cursor while a command runs");
    }

    /// A real zsh in a pane that gets narrower and wider: its prompt is
    /// there once, and the text above it stays.
    #[test]
    fn zsh_prompt_stays_single_when_the_width_changes() {
        use crate::engine::grid::Term;
        use crate::engine::parser::Parser;
        use crate::engine::pty::Pty;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let dir = tmp("width");
        let prompt = format!("RING{}> ", "w".repeat(26));
        let mut o = opts("zsh", &prompt);
        o.integration = true;
        let mut pty = Pty::spawn(&build(&o, &dir), 60, 10).expect("spawn");
        let (tx, rx) = mpsc::channel();
        pty.spawn_reader(move |b| drop(tx.send(b)), || {})
            .expect("reader");
        let mut term = Term::new(60, 10, 100);
        let mut parser = Parser::new();
        // Reads until a line starts with `text` and nothing more comes.
        let mut wait = |pty: &mut Pty, term: &mut Term, text: &str| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                if let Ok(bytes) = rx.recv_timeout(Duration::from_millis(200)) {
                    parser.advance(term, &bytes);
                    let replies = std::mem::take(&mut term.responses);
                    pty.write(&replies);
                } else if term.lines_text().iter().any(|l| l.starts_with(text)) {
                    return true;
                }
            }
            false
        };
        let typed = format!("{prompt}ls -la");
        assert!(
            wait(&mut pty, &mut term, prompt.trim_end()),
            "{:?}",
            term.lines_text()
        );
        pty.write(b"echo a''bove\n");
        assert!(
            wait(&mut pty, &mut term, "above"),
            "{:?}",
            term.lines_text()
        );
        pty.write(b"ls -la");
        assert!(wait(&mut pty, &mut term, &typed), "{:?}", term.lines_text());
        for (cols, end) in [(20, &typed[20..]), (60, &typed[..]), (25, &typed[25..])] {
            term.resize(cols, 10);
            pty.resize(cols as u16, 10, 8, 16);
            assert!(wait(&mut pty, &mut term, end), "{:?}", term.lines_text());
            let lines = term.lines_text();
            let above = lines.iter().position(|l| l.trim_end() == "above");
            let rows: Vec<&str> = lines[above.expect("the output") + 1..]
                .iter()
                .map(|l| l.trim_end())
                .filter(|l| !l.is_empty())
                .collect();
            let expected: Vec<&str> = match cols {
                60 => vec![&typed],
                _ => vec![&typed[..cols], end],
            };
            assert_eq!(rows, expected, "{cols} columns");
        }
        pty.write(b"\x15exit\n");
        let _ = fs::remove_dir_all(dir);
    }

    /// Runs the real shell (with the user's own dotfiles) and waits until
    /// Ringmaster's prompt shows up.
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
    fn zsh_shows_ring_prompt() {
        prompt_appears("zsh", "RINGZ> ", "RINGZ>");
    }

    #[test]
    fn bash_shows_ring_prompt() {
        prompt_appears("bash", "RINGB> ", "RINGB>");
    }

    #[test]
    fn zsh_preset_expands() {
        // "classic" = "%n@%m %~ %# "; %n expands to the user name.
        let user = std::env::var("USER").unwrap_or_default();
        prompt_appears("zsh", "classic", &format!("{user}@"));
    }

    /// A real shell with integration puts RING_BIN_DIR on PATH after the
    /// user's own files ran.
    fn bin_dir_on_path(shell: &str) {
        use crate::engine::grid::Term;
        use crate::engine::parser::Parser;
        use crate::engine::pty::Pty;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let dir = tmp(&format!("path-{shell}"));
        let mut o = opts(shell, "RINGP> ");
        o.integration = true;
        let mut spec = build(&o, &dir);
        spec.env.retain(|(k, _)| k != "RING_BIN_DIR");
        spec.env
            .push(("RING_BIN_DIR".into(), "/ring-test-bin".into()));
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
            if !asked && lines.iter().any(|l| l.starts_with("RINGP>")) {
                pty.write(b"case :$PATH: in *:/ring-test-bin:*) echo ON''PATH;; esac\n");
                asked = true;
            }
            found = lines.iter().any(|l| l.trim() == "ONPATH");
        }
        pty.write(b"exit\n");
        let _ = fs::remove_dir_all(dir);
        assert!(found, "{shell}: {:?}", term.lines_text());
    }

    #[test]
    fn zsh_gets_ring_on_path() {
        bin_dir_on_path("zsh");
    }

    #[test]
    fn bash_gets_ring_on_path() {
        bin_dir_on_path("bash");
    }
}
