//! Terminal state: screen grid, cursor, scrollback, alternate screen,
//! selection. Implements [`Perform`], so the parser drives it directly.

use std::collections::{HashMap, VecDeque};
use unicode_width::UnicodeWidthChar;

use super::action::Adjust;
use super::grapheme;
use super::graphics::{self, Graphics};
#[path = "inline.rs"]
mod inline;
use super::keybind;
use super::parser::Perform;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

pub mod flags {
    pub const BOLD: u8 = 1;
    pub const DIM: u8 = 1 << 1;
    pub const ITALIC: u8 = 1 << 2;
    pub const UNDERLINE: u8 = 1 << 3;
    pub const INVERSE: u8 = 1 << 4;
    pub const HIDDEN: u8 = 1 << 5;
    pub const STRIKE: u8 = 1 << 6;
    /// Right half of a double-width character: draw nothing.
    pub const WIDE_SPACER: u8 = 1 << 7;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    pub c: char,
    pub fg: Color,
    pub bg: Color,
    pub flags: u8,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            c: ' ',
            fg: Color::Default,
            bg: Color::Default,
            flags: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub cells: Vec<Cell>,
    /// The line continues on the next row (soft wrap), so copying joins them.
    pub wrapped: bool,
    /// A shell prompt starts on this row (OSC 133;A from shell integration).
    pub prompt: bool,
    /// A command's output starts on this row (OSC 133;C).
    pub output: bool,
}

impl Row {
    fn new(cols: usize, blank: Cell) -> Row {
        Row {
            cells: vec![blank; cols],
            wrapped: false,
            prompt: false,
            output: false,
        }
    }
}

/// Which mouse events the app asked for (DECSET 9/1000/1002/1003).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum MouseMode {
    #[default]
    Off,
    /// 9: presses only.
    X10,
    /// 1000: presses and releases.
    Normal,
    /// 1002: plus motion while a button is held.
    Button,
    /// 1003: plus all motion.
    Any,
}

/// Something the terminal wants the app (outside the core) to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// OSC 52: put this text on the clipboard.
    Clipboard(String),
    /// OSC 9 / OSC 777: show a desktop notification (title, body).
    Notify(String, String),
    /// BEL.
    Bell,
    /// OSC 10/11/12 with `?`: report this dynamic color (10 = fg,
    /// 11 = bg, 12 = cursor).
    ColorQuery(u8),
    /// OSC 7501: the program reports its status.
    Status(super::status::Report),
    /// The shell printed a new prompt (OSC 133;A).
    Prompt,
    /// The shell started a command (OSC 133;C).
    CommandStart,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    x: usize,
    y: usize,
    /// Attributes for newly printed characters (c is unused).
    template: Cell,
    /// Cursor sits past the last column; the next print wraps first.
    pending_wrap: bool,
}

/// A point in "absolute" line space: index into `scrollback ++ screen`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Point {
    pub line: usize,
    pub col: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct Selection {
    pub anchor: Point,
    pub head: Point,
    /// A rectangle (Option+drag): the same columns on every line.
    pub block: bool,
}

/// What a mouse selection grows by: cells (a press and drag), words (a
/// double click) or whole lines (a triple click).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectBy {
    Cell,
    Word,
    Line,
}

impl Selection {
    pub fn new(anchor: Point, head: Point) -> Selection {
        Selection {
            anchor,
            head,
            block: false,
        }
    }

    pub fn ordered(&self) -> (Point, Point) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

/// A rectangle selection's first and last column.
fn block_cols(sel: &Selection) -> (usize, usize) {
    (
        sel.anchor.col.min(sel.head.col),
        sel.anchor.col.max(sel.head.col),
    )
}

pub struct Term {
    cols: usize,
    rows: usize,
    screen: Vec<Row>,
    /// The other screen buffer (primary while the alt screen is active).
    other_screen: Vec<Row>,
    alt_active: bool,
    scrollback: VecDeque<Row>,
    scrollback_limit: usize,
    cursor: Cursor,
    saved_cursor: Option<Cursor>,
    saved_cursor_other: Option<Cursor>,
    scroll_top: usize,
    scroll_bottom: usize,
    tabs: Vec<bool>,
    last_printed: Option<char>,

    // Modes.
    autowrap: bool,
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    /// The program takes every ⌘ key (private mode 7502, Ringmaster's own:
    /// `ring edit`); see `keybind::kept_from_programs`.
    program_keys: bool,
    /// The ⌘ keys a program takes by name (OSC 7502: `ring review`); the
    /// others stay Ringmaster's.
    named_keys: Vec<keybind::Trigger>,
    /// Wheel reports carry the distance in pixels (private mode 7503,
    /// Ringmaster's own: `ring view` scrolls smoothly with it).
    pub pixel_wheel: bool,
    /// One of Ringmaster's own screens (private mode 7505): the window may
    /// draw it as interface (appview.rs).
    pub app_screen: bool,
    pub cursor_visible: bool,
    /// Shape requested by the app (DECSCUSR); None = use the config.
    pub cursor_shape: Option<CursorShape>,
    /// Blinking asked for by the app (DECSCUSR / mode 12); None = config.
    pub cursor_blink: Option<bool>,
    pub mouse_mode: MouseMode,
    /// Kitty keyboard protocol flags, a stack per screen (top = active).
    kitty_stack: Vec<u8>,
    kitty_stack_other: Vec<u8>,
    /// 1006: SGR mouse encoding.
    pub mouse_sgr: bool,
    /// 1004: send focus in/out.
    pub focus_events: bool,
    /// Folder reported by the shell (OSC 7).
    pub cwd: Option<String>,
    /// Things for the app to do, drained after each parse.
    pub requests: Vec<Request>,
    /// The shell is at its prompt, reading a command (OSC 133;A until
    /// 133;C): a click there may move its cursor.
    pub at_input: bool,
    /// The row of the latest prompt mark was erased (Ctrl-L redraws the
    /// prompt without a new mark): the marks left are stale until the
    /// next OSC 133;A.
    prompt_lost: bool,
    /// The shell draws its prompt again itself when the width changes
    /// (`redraw=1` in its OSC 133;A: zsh).
    redraws: bool,
    /// Where typing starts (OSC 133;B, the prompt's end): absolute line,
    /// column. None without that mark.
    input_start: Option<Point>,

    /// How many lines the view is scrolled back (0 = live bottom).
    pub display_offset: usize,
    pub selection: Option<Selection>,
    pub title: String,
    pub title_changed: bool,
    /// Replies for the PTY (device status reports etc.).
    pub responses: Vec<u8>,
    /// Kitty graphics: images and where they're shown.
    pub graphics: Graphics,
    /// The chat `ring chat` sends (`chat/wire.rs`): the window draws it
    /// instead of the grid.
    pub chat: Option<Box<crate::chat::model::Chat>>,
    /// The web page `ring browse` keeps (`browser/wire.rs`): the window
    /// draws it instead of the grid.
    pub web: Option<Box<crate::browser::view::Page>>,
    /// Cell size in pixels (for image sizes), set by the window.
    cell_px: (usize, usize),
    /// SIXEL and iTerm2 images are shown (`inline_images`).
    pub inline_images: bool,
    inline: inline::Inline,
    /// ED 2 at a shell prompt moves the screen into the scrollback
    /// instead of erasing it (`clear_to_scrollback`).
    pub clear_to_scrollback: bool,
}

impl Term {
    pub fn new(cols: usize, rows: usize, scrollback_limit: usize) -> Term {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Term {
            cols,
            rows,
            screen: blank_rows(cols, rows),
            other_screen: blank_rows(cols, rows),
            alt_active: false,
            scrollback: VecDeque::new(),
            scrollback_limit,
            cursor: Cursor {
                x: 0,
                y: 0,
                template: Cell::default(),
                pending_wrap: false,
            },
            saved_cursor: None,
            saved_cursor_other: None,
            scroll_top: 0,
            scroll_bottom: rows - 1,
            tabs: default_tabs(cols),
            last_printed: None,
            autowrap: true,
            app_cursor: false,
            bracketed_paste: false,
            program_keys: false,
            named_keys: Vec::new(),
            pixel_wheel: false,
            app_screen: false,
            cursor_visible: true,
            cursor_shape: None,
            cursor_blink: None,
            mouse_mode: MouseMode::Off,
            kitty_stack: Vec::new(),
            kitty_stack_other: Vec::new(),
            mouse_sgr: false,
            focus_events: false,
            cwd: None,
            requests: Vec::new(),
            display_offset: 0,
            selection: None,
            at_input: false,
            prompt_lost: false,
            redraws: false,
            input_start: None,
            title: String::new(),
            title_changed: false,
            responses: Vec::new(),
            graphics: Graphics::default(),
            chat: None,
            web: None,
            cell_px: (10, 20),
            inline_images: true,
            inline: inline::Inline::default(),
            clear_to_scrollback: false,
        }
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn alt_active(&self) -> bool {
        self.alt_active
    }

    pub fn scrollback_len(&self) -> usize {
        if self.alt_active {
            0
        } else {
            self.scrollback.len()
        }
    }

    /// Everything the inspector shows about this terminal, as lines.
    pub fn inspect(&self) -> Vec<String> {
        let on = |b: bool| if b { "on" } else { "off" };
        let mut out = vec![
            format!(
                "grid      {}x{}  scrollback {}",
                self.cols,
                self.rows,
                self.scrollback.len()
            ),
            format!(
                "cursor    col {} row {}  visible {}  shape {:?}  blink {:?}",
                self.cursor.x,
                self.cursor.y,
                on(self.cursor_visible),
                self.cursor_shape,
                self.cursor_blink
            ),
            format!(
                "screen    {}  view offset {}  scroll region {}..{}",
                if self.alt_active {
                    "alternate"
                } else {
                    "primary"
                },
                self.display_offset,
                self.scroll_top,
                self.scroll_bottom
            ),
            format!(
                "modes     app-cursor {}  autowrap {}  bracketed-paste {}  focus {}",
                on(self.app_cursor),
                on(self.autowrap),
                on(self.bracketed_paste),
                on(self.focus_events)
            ),
            format!(
                "mouse     {:?}  sgr {}  kitty-keys {:#04b}",
                self.mouse_mode,
                on(self.mouse_sgr),
                self.kitty_flags()
            ),
            format!("prompts   {} marked", self.prompt_lines().len()),
            format!("title     {}", self.title),
            format!(
                "cwd       {}",
                self.cwd.as_deref().unwrap_or("(not reported)")
            ),
        ];
        if let Some(sel) = self.selection {
            let (a, b) = sel.ordered();
            out.push(format!(
                "selection {}:{} .. {}:{}",
                a.line, a.col, b.line, b.col
            ));
        }
        out
    }

    /// The shell waits at its prompt with nothing typed: the cursor sits
    /// where typing starts (OSC 133;B) and nothing follows it on the line.
    /// False without that mark (can't tell).
    pub fn input_empty(&self) -> bool {
        let Some(start) = self
            .input_start
            .filter(|_| self.at_input && !self.alt_active)
        else {
            return false;
        };
        let here = Point {
            line: self.scrollback_len() + self.cursor.y,
            col: self.cursor.x,
        };
        here == start
            && self.screen[self.cursor.y].cells[self.cursor.x.min(self.cols)..]
                .iter()
                .all(|c| c.c == ' ' || c.c == '\0')
    }

    /// Where the cursor is on the screen (column, row), shown or not.
    pub fn cursor_point(&self) -> (usize, usize) {
        (self.cursor.x.min(self.cols - 1), self.cursor.y)
    }

    /// Cursor position on screen, if it should be drawn in the current view.
    pub fn cursor_on_screen(&self) -> Option<(usize, usize)> {
        if !self.cursor_visible || self.display_offset > 0 {
            return None;
        }
        Some((self.cursor.x.min(self.cols - 1), self.cursor.y))
    }

    /// Row `y` of the current view (takes scrolling into account).
    pub fn view_row(&self, y: usize) -> &Row {
        let line = self.view_to_line(y);
        self.line(line)
    }

    /// Absolute line index of view row `y`.
    pub fn view_to_line(&self, y: usize) -> usize {
        self.scrollback_len() - self.display_offset + y
    }

    pub fn line(&self, line: usize) -> &Row {
        let sb = self.scrollback_len();
        if line < sb {
            &self.scrollback[line]
        } else {
            &self.screen[(line - sb).min(self.rows - 1)]
        }
    }

    pub fn total_lines(&self) -> usize {
        self.scrollback_len() + self.rows
    }

    /// All lines (scrollback + screen) as trimmed text. Test helper.
    #[cfg(test)]
    pub fn lines_text(&self) -> Vec<String> {
        (0..self.total_lines())
            .map(|l| {
                self.line(l)
                    .cells
                    .iter()
                    .map(|c| grapheme::text(c.c))
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    // ---- Scrolling the view -------------------------------------------

    pub fn scroll_view(&mut self, delta: isize) {
        let max = self.scrollback_len() as isize;
        self.display_offset = (self.display_offset as isize + delta).clamp(0, max) as usize;
    }

    pub fn scroll_to_top(&mut self) {
        self.display_offset = self.scrollback_len();
    }

    pub fn scroll_to_bottom(&mut self) {
        self.display_offset = 0;
    }

    /// Scrolls so absolute `line` is the top row (as far as possible).
    pub fn scroll_to_line(&mut self, line: usize) {
        let sb = self.scrollback_len();
        self.display_offset = sb.saturating_sub(line.min(sb));
    }

    /// Scrolls just enough that absolute `line` is visible.
    pub fn reveal_line(&mut self, line: usize) {
        let top = self.view_to_line(0);
        if line < top {
            self.scroll_to_line(line);
        } else if line >= top + self.rows {
            self.scroll_to_line(line + 1 - self.rows);
        }
    }

    /// Active kitty keyboard flags (0 = legacy encoding).
    pub fn kitty_flags(&self) -> u8 {
        self.kitty_stack.last().copied().unwrap_or(0)
    }

    /// The whole terminal as bytes that rebuild it in a fresh `Term` of
    /// the same size: scrollback, screen(s), colors, cursor, modes, title.
    /// The core sends this to a window that attaches to a running terminal.
    /// Whether a pressed key goes to the program and not to Ringmaster:
    /// `keys` are its spellings (layout, physical), `with` its modifiers.
    pub fn takes_key(&self, with: u8, keys: &[keybind::Trigger]) -> bool {
        with & keybind::mods::SUPER != 0
            && (self.program_keys || keys.iter().any(|k| self.named_keys.contains(k)))
            && !keys.iter().any(keybind::kept_from_programs)
    }

    /// Whether it takes any: the menu bar would have them first.
    pub fn takes_cmd_keys(&self) -> bool {
        self.program_keys || !self.named_keys.is_empty()
    }

    pub fn snapshot(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let (primary, alt) = if self.alt_active {
            (&self.other_screen, Some(&self.screen))
        } else {
            (&self.screen, None)
        };
        let lines: Vec<&Row> = self.scrollback.iter().chain(primary.iter()).collect();
        // Images first, then each placement where its row is drawn.
        out.extend(self.graphics.snapshot_images());
        let places = |alt: bool, base: usize| {
            move |i: usize| -> Vec<u8> {
                let mut v = Vec::new();
                for p in self
                    .graphics
                    .placements
                    .iter()
                    .filter(|p| p.alt == alt && p.line == base + i)
                {
                    if p.col > 0 {
                        v.extend(format!("\x1b[{}C", p.col).into_bytes());
                    }
                    v.extend(graphics::placement_command(p));
                    v.push(b'\r');
                }
                v
            }
        };
        let marks = Marks {
            redrawn: self.redrawn_prompt().map(|y| self.scrollback.len() + y),
            input: self.input_start.filter(|_| self.at_input),
        };
        write_rows(&mut out, &lines, marks, &places(false, 0));
        if let Some(alt) = alt {
            // The primary screen's cursor is lost; apps redraw anyway.
            out.extend_from_slice(b"\x1b[?1049h\x1b[H\x1b[2J");
            let rows: Vec<&Row> = alt.iter().collect();
            // Lines of the alternate screen count from its top.
            let places = places(true, 0);
            write_rows(&mut out, &rows, Marks::default(), &places);
        }
        let on = |b: bool| if b { 'h' } else { 'l' };
        let mut modes = format!(
            "\x1b[{};{}r\x1b[?1{}\x1b[?7{}\x1b[?2004{}\x1b[?25{}\x1b[?1004{}\x1b[?1006{}",
            self.scroll_top + 1,
            self.scroll_bottom + 1,
            on(self.app_cursor),
            on(self.autowrap),
            on(self.bracketed_paste),
            on(self.cursor_visible),
            on(self.focus_events),
            on(self.mouse_sgr),
        );
        if self.program_keys {
            modes.push_str("\x1b[?7502h");
        }
        if !self.named_keys.is_empty() {
            let keys: Vec<String> = self.named_keys.iter().map(|k| k.to_string()).collect();
            modes.push_str(&format!("\x1b]7502;{}\x1b\\", keys.join(" ")));
        }
        if self.pixel_wheel {
            modes.push_str("\x1b[?7503h");
        }
        if self.app_screen {
            modes.push_str("\x1b[?7505h");
        }
        if let Some(chat) = &self.chat {
            out.extend(crate::chat::wire::encode(&crate::chat::model::Op::Reset {
                chat: chat.clone(),
            }));
        }
        if let Some(page) = &self.web {
            out.extend(crate::browser::wire::encode(
                &crate::browser::wire::Op::Show {
                    page: (**page).clone(),
                },
            ));
        }
        let mouse = match self.mouse_mode {
            MouseMode::Off => None,
            MouseMode::X10 => Some(9),
            MouseMode::Normal => Some(1000),
            MouseMode::Button => Some(1002),
            MouseMode::Any => Some(1003),
        };
        if let Some(m) = mouse {
            modes.push_str(&format!("\x1b[?{m}h"));
        }
        if let Some(shape) = self.cursor_shape {
            let blink = self.cursor_blink.unwrap_or(false);
            let n = match shape {
                CursorShape::Block => 2,
                CursorShape::Underline => 4,
                CursorShape::Bar => 6,
            } - blink as u8;
            modes.push_str(&format!("\x1b[{n} q"));
        }
        for flags in &self.kitty_stack {
            modes.push_str(&format!("\x1b[>{flags}u"));
        }
        if !self.title.is_empty() {
            modes.push_str(&format!("\x1b]2;{}\x1b\\", self.title));
        }
        if let Some(cwd) = &self.cwd {
            modes.push_str(&format!("\x1b]7;file://localhost{cwd}\x1b\\"));
        }
        out.extend_from_slice(modes.as_bytes());
        out.extend(self.inline_snapshot());
        // Last: DECSTBM above moved the cursor home.
        out.extend_from_slice(
            format!("\x1b[{};{}H", self.cursor.y + 1, self.cursor.x + 1).as_bytes(),
        );
        out.extend_from_slice(sgr(&self.cursor.template).as_bytes());
        out
    }

    /// The primary screen's text with its colors (scrollback and screen
    /// down to the last non-blank row) as bytes for a fresh `Term`, ending
    /// on a new line: what `scrollback_restore` saves. No modes, no alt
    /// screen (the program that drew it is gone).
    pub fn history(&self) -> Vec<u8> {
        let primary = if self.alt_active {
            &self.other_screen
        } else {
            &self.screen
        };
        let mut lines: Vec<&Row> = self.scrollback.iter().chain(primary.iter()).collect();
        while lines
            .last()
            .is_some_and(|r| r.cells.iter().all(|c| *c == Cell::default()))
        {
            lines.pop();
        }
        let mut out = Vec::new();
        if lines.is_empty() {
            return out;
        }
        write_rows(&mut out, &lines, Marks::default(), &|_| Vec::new());
        out.extend_from_slice(b"\r\n");
        out
    }

    /// Absolute lines where prompts start.
    pub fn prompt_lines(&self) -> Vec<usize> {
        (0..self.total_lines())
            .filter(|&l| self.line(l).prompt)
            .collect()
    }

    /// The output of the last command that finished (OSC 133;C up to the
    /// next prompt), trailing blank lines dropped; None without shell
    /// integration marks or when nothing finished yet.
    pub fn last_output(&self) -> Option<String> {
        if self.prompt_lost {
            return None;
        }
        let total = self.total_lines();
        let prompts = self.prompt_lines();
        // The prompt the shell is showing now ends the last output.
        let end = *prompts.last()?;
        let start = (0..end).rev().find(|&l| self.line(l).output)?;
        // An output mark older than the prompt before it belongs to a
        // command whose output was cut off (cleared): don't reach back.
        if prompts.iter().any(|&p| p > start && p < end) {
            return None;
        }
        let text = self.text_range(start, end.min(total));
        let text = text.trim_end_matches(['\n', ' ']).to_string();
        (!text.is_empty()).then_some(text)
    }

    /// The last command, running or not: the prompt it was typed at and
    /// what it has printed since (OSC 133 marks).
    pub fn last_command(&self) -> Option<String> {
        if self.prompt_lost || self.alt_active {
            return None;
        }
        let prompts = self.prompt_lines();
        // At the prompt the shell is showing now, or still printing.
        let end = match self.at_input {
            true => *prompts.last()?,
            false => self.total_lines(),
        };
        // One that printed nothing began on the row of the prompt after it.
        let marks = 0..(end + 1).min(self.total_lines());
        let out = marks.rev().find(|&l| self.line(l).output)?;
        if prompts.iter().any(|&p| p > out && p < end) {
            return None;
        }
        let typed = prompts.iter().rev().find(|&&p| p <= out && p < end);
        let text = self.text_range(typed.copied().unwrap_or(out), end);
        let text = text.trim_start_matches('\n').trim_end();
        (!text.is_empty()).then(|| text.to_string())
    }

    /// The row of the view the person has in mind: where the selection
    /// ends, else the cursor's.
    pub fn row_in_mind(&self) -> usize {
        let top = self.view_to_line(0);
        let end = self.selection.map(|s| s.ordered().1.line);
        let end = end.filter(|l| (top..top + self.rows).contains(l));
        end.map_or(self.cursor.y, |l| l - top)
    }

    /// Moves the view `n` prompts down (n > 0) or up (n < 0) from the
    /// current top row. Returns false if there is no such prompt.
    pub fn jump_to_prompt(&mut self, n: i32) -> bool {
        if n == 0 || self.alt_active {
            return false;
        }
        let top = self.view_to_line(0);
        let prompts = self.prompt_lines();
        let target = if n < 0 {
            let above: Vec<usize> = prompts.iter().copied().filter(|&l| l < top).collect();
            let k = n.unsigned_abs() as usize;
            above.len().checked_sub(k).map(|i| above[i])
        } else {
            prompts
                .iter()
                .copied()
                .filter(|&l| l > top)
                .nth(n as usize - 1)
        };
        match target {
            Some(line) => {
                self.scroll_to_line(line);
                true
            }
            None => false,
        }
    }

    /// Plain text of absolute lines `from..to`, soft wraps joined.
    pub fn text_range(&self, from: usize, to: usize) -> String {
        let mut out = String::new();
        let to = to.min(self.total_lines());
        for l in from..to {
            let row = self.line(l);
            let mut text = String::new();
            for c in row
                .cells
                .iter()
                .filter(|c| c.flags & flags::WIDE_SPACER == 0)
            {
                grapheme::push(&mut text, c.c);
            }
            if row.wrapped && l + 1 < to {
                out.push_str(&text);
            } else {
                out.push_str(text.trim_end());
                out.push('\n');
            }
        }
        // No run of empty lines at the end (unused screen rows).
        let trimmed = out.trim_end_matches('\n').len();
        out.truncate(trimmed);
        out.push('\n');
        out
    }

    /// The last `lines` lines of text (scrollback and screen; just the
    /// screen while a full-screen program shows the other one).
    pub fn recent_text(&self, lines: usize) -> String {
        if self.alt_active {
            return self.screen_text();
        }
        let total = self.total_lines();
        self.text_range(total.saturating_sub(lines), total)
    }

    /// The visible screen as text.
    pub fn screen_text(&self) -> String {
        let top = self.view_to_line(0);
        self.text_range(top, top + self.rows)
    }

    /// Scrollback plus screen as text.
    pub fn all_text(&self) -> String {
        self.text_range(0, self.total_lines())
    }

    // ---- Selection ------------------------------------------------------

    pub fn is_selected(&self, line: usize, col: usize) -> bool {
        let Some(sel) = self.selection else {
            return false;
        };
        let (start, end) = sel.ordered();
        if sel.block {
            let (l, r) = block_cols(&sel);
            return line >= start.line && line <= end.line && col >= l && col <= r;
        }
        let p = Point { line, col };
        p >= start && p <= end
    }

    fn cell_char(&self, line: usize, col: usize) -> char {
        self.line(line)
            .cells
            .get(col)
            .map_or(' ', |c| grapheme::base(c.c))
    }

    /// Steps one cell left/right in reading order, following soft wraps.
    fn step(&self, p: Point, forward: bool) -> Option<Point> {
        let last_line = self.total_lines() - 1;
        if forward {
            if p.col + 1 < self.cols {
                Some(Point {
                    col: p.col + 1,
                    ..p
                })
            } else if p.line < last_line && self.line(p.line).wrapped {
                Some(Point {
                    line: p.line + 1,
                    col: 0,
                })
            } else {
                None
            }
        } else if p.col > 0 {
            Some(Point {
                col: p.col - 1,
                ..p
            })
        } else if p.line > 0 && self.line(p.line - 1).wrapped {
            Some(Point {
                line: p.line - 1,
                col: self.cols - 1,
            })
        } else {
            None
        }
    }

    /// The word under `p`: its first and last cell. A word is a run of
    /// characters that are not whitespace and not in `separators`; on a
    /// separator it is that character, on blanks the run of blanks. A
    /// wide character counts as one (its spacer cell goes with it).
    pub fn word_at(&self, p: Point, separators: &str) -> (Point, Point) {
        let p = self.clamp_point(p);
        let p = self.wide_start(p);
        let is_word = |c: char| !c.is_whitespace() && !separators.contains(c);
        let here = self.cell_char(p.line, p.col);
        let same = |q: Point| {
            let c = self.cell_char(q.line, q.col);
            if self.is_spacer(q) {
                true
            } else if is_word(here) {
                is_word(c)
            } else if here.is_whitespace() {
                c.is_whitespace()
            } else {
                false
            }
        };
        let (mut start, mut end) = (p, p);
        while let Some(q) = self.step(start, false).filter(|&q| same(q)) {
            start = q;
        }
        while let Some(q) = self.step(end, true).filter(|&q| same(q)) {
            end = q;
        }
        (self.wide_start(start), self.wide_end(end))
    }

    /// Double click: select the word under `p`.
    #[cfg(test)]
    pub fn select_word(&mut self, p: Point, separators: &str) {
        let (start, end) = self.word_at(p, separators);
        self.selection = Some(Selection::new(start, end));
    }

    /// The logical line (soft wraps followed) holding `line`: first and
    /// last cell.
    pub fn line_at(&self, line: usize) -> (Point, Point) {
        let mut first = line.min(self.total_lines() - 1);
        while first > 0 && self.line(first - 1).wrapped {
            first -= 1;
        }
        let mut last = line.min(self.total_lines() - 1);
        while last + 1 < self.total_lines() && self.line(last).wrapped {
            last += 1;
        }
        (
            Point {
                line: first,
                col: 0,
            },
            Point {
                line: last,
                col: self.cols - 1,
            },
        )
    }

    fn clamp_point(&self, p: Point) -> Point {
        Point {
            line: p.line.min(self.total_lines() - 1),
            col: p.col.min(self.cols - 1),
        }
    }

    fn is_spacer(&self, p: Point) -> bool {
        self.line(p.line)
            .cells
            .get(p.col)
            .is_some_and(|c| c.flags & flags::WIDE_SPACER != 0)
    }

    /// A wide character's spacer half moves to the character itself.
    fn wide_start(&self, p: Point) -> Point {
        if p.col > 0 && self.is_spacer(p) {
            Point {
                col: p.col - 1,
                ..p
            }
        } else {
            p
        }
    }

    /// A wide character takes its spacer half along.
    fn wide_end(&self, p: Point) -> Point {
        let next = Point {
            col: p.col + 1,
            ..p
        };
        if next.col < self.cols && self.is_spacer(next) {
            next
        } else {
            p
        }
    }

    /// A mouse selection from the press to the mouse now, like macOS
    /// terminals: by cells between `anchor` and `head` given as carets
    /// (col = the gap before that cell, 0..=cols, so a cell counts once the
    /// mouse passes its middle), or by whole words / lines from the cell
    /// pressed to the cell under the mouse. `block`: a rectangle. None when
    /// nothing is between them (a click).
    pub fn drag_selection(
        &self,
        anchor: Point,
        head: Point,
        by: SelectBy,
        separators: &str,
        block: bool,
    ) -> Option<Selection> {
        let last = self.total_lines() - 1;
        let (a, h) = (
            Point {
                line: anchor.line.min(last),
                ..anchor
            },
            Point {
                line: head.line.min(last),
                ..head
            },
        );
        let (start, end) = match by {
            SelectBy::Cell if block => {
                // Columns between the carets, lines between the two.
                let (l, r) = (a.col.min(h.col), a.col.max(h.col));
                if r == l {
                    return None;
                }
                let (top, bottom) = (a.line.min(h.line), a.line.max(h.line));
                return Some(Selection {
                    anchor: Point {
                        line: top,
                        col: l.min(self.cols - 1),
                    },
                    head: Point {
                        line: bottom,
                        col: (r - 1).min(self.cols - 1),
                    },
                    block: true,
                });
            }
            SelectBy::Cell => {
                let (s, e) = if a <= h { (a, h) } else { (h, a) };
                if s == e {
                    return None;
                }
                // The first cell after caret `s`, the last before `e`.
                let start = if s.col >= self.cols {
                    Point {
                        line: s.line + 1,
                        col: 0,
                    }
                } else {
                    s
                };
                let end = if e.col == 0 {
                    if e.line == 0 {
                        return None;
                    }
                    Point {
                        line: e.line - 1,
                        col: self.cols - 1,
                    }
                } else {
                    Point {
                        col: (e.col - 1).min(self.cols - 1),
                        ..e
                    }
                };
                if start > end {
                    return None;
                }
                (self.wide_start(start), self.wide_end(end))
            }
            SelectBy::Word => {
                let (a0, a1) = self.word_at(a, separators);
                let (h0, h1) = self.word_at(h, separators);
                (a0.min(h0), a1.max(h1))
            }
            SelectBy::Line => {
                let (a0, a1) = self.line_at(a.line);
                let (h0, h1) = self.line_at(h.line);
                (a0.min(h0), a1.max(h1))
            }
        };
        // The end that moves is the one toward the mouse.
        Some(if h < a {
            Selection::new(end, start)
        } else {
            Selection::new(start, end)
        })
    }

    /// Triple click: select the whole logical line (all its soft-wrapped rows).
    #[cfg(test)]
    pub fn select_line(&mut self, p: Point) {
        let (start, end) = self.line_at(p.line);
        self.selection = Some(Selection::new(start, end));
    }

    /// Moves the selection's moving end (Ghostty's adjust_selection) and
    /// keeps it in view. False if there is no selection.
    pub fn adjust_selection(&mut self, adjust: Adjust) -> bool {
        let Some(mut sel) = self.selection else {
            return false;
        };
        let last = self.total_lines() - 1;
        let h = sel.head;
        sel.head = match adjust {
            Adjust::Left if h.col > 0 => Point {
                col: h.col - 1,
                ..h
            },
            Adjust::Left if h.line > 0 => Point {
                line: h.line - 1,
                col: self.cols - 1,
            },
            Adjust::Right if h.col + 1 < self.cols => Point {
                col: h.col + 1,
                ..h
            },
            Adjust::Right if h.line < last => Point {
                line: h.line + 1,
                col: 0,
            },
            Adjust::Left | Adjust::Right => h,
            Adjust::Up => Point {
                line: h.line.saturating_sub(1),
                ..h
            },
            Adjust::Down => Point {
                line: (h.line + 1).min(last),
                ..h
            },
            Adjust::PageUp => Point {
                line: h.line.saturating_sub(self.rows),
                ..h
            },
            Adjust::PageDown => Point {
                line: (h.line + self.rows).min(last),
                ..h
            },
            Adjust::Home => Point { line: 0, col: 0 },
            Adjust::End => Point {
                line: last,
                col: self.cols - 1,
            },
            Adjust::BeginningOfLine => Point { col: 0, ..h },
            Adjust::EndOfLine => Point {
                col: self.cols - 1,
                ..h
            },
        };
        self.selection = Some(sel);
        self.reveal_line(sel.head.line);
        true
    }

    /// A click in the command being typed (Terminal.app's Option+click,
    /// Ghostty's cursor-click-to-move): how many characters the shell's
    /// cursor must move (left < 0) to reach the gap before `p`. The target
    /// is kept within the command: not before where typing starts (OSC
    /// 133;B, else the prompt's first row) and not past its last
    /// character. None when the shell isn't reading a command or `p` is
    /// outside it.
    pub fn cursor_moves_to(&self, p: Point) -> Option<isize> {
        if !self.at_input || self.alt_active {
            return None;
        }
        let cols = self.cols;
        let at = |q: Point| q.line * cols + q.col.min(cols);
        let cur = Point {
            line: self.scrollback_len() + self.cursor.y,
            col: self.cursor.x,
        };
        let first = (0..=cur.line).rev().find(|&l| self.line(l).prompt)?;
        let last = self.line_at(cur.line).1.line;
        if p.line < first || p.line > last {
            return None;
        }
        let start = self
            .input_start
            .filter(|s| s.line >= first && *s <= cur)
            .map_or(first * cols, at);
        // Just after the command's last character (or the cursor, if it
        // sits past it).
        let end = (first..=last)
            .rev()
            .find_map(|l| {
                let row = self.line(l);
                let c = row.cells.iter().rposition(|c| {
                    c.flags & flags::WIDE_SPACER != 0 || !grapheme::base(c.c).is_whitespace()
                })?;
                Some(l * cols + c + 1)
            })
            .unwrap_or(start)
            .max(at(cur));
        let target = at(p).clamp(start, end.max(start));
        let here = at(cur);
        let (a, b) = (target.min(here), target.max(here));
        // Characters between, a wide one counted once.
        let n = (a..b)
            .filter(|&i| {
                !self.is_spacer(Point {
                    line: i / cols,
                    col: i % cols,
                })
            })
            .count() as isize;
        Some(if target < here { -n } else { n })
    }

    pub fn select_all(&mut self) {
        let last = self.total_lines() - 1;
        self.selection = Some(Selection::new(
            Point { line: 0, col: 0 },
            Point {
                line: last,
                col: self.cols - 1,
            },
        ));
    }

    pub fn selection_text(&self) -> Option<String> {
        let sel = self.selection?;
        let (start, end) = sel.ordered();
        let last_line = self.total_lines() - 1;
        let mut out = String::new();
        let block = sel.block.then(|| block_cols(&sel));
        for line in start.line..=end.line.min(last_line) {
            let row = self.line(line);
            let (from, to) = match block {
                Some(cols) => cols,
                None => (
                    if line == start.line { start.col } else { 0 },
                    if line == end.line {
                        end.col
                    } else {
                        row.cells.len().saturating_sub(1)
                    },
                ),
            };
            let mut text = String::new();
            for cell in row
                .cells
                .iter()
                .skip(from)
                .take((to + 1).saturating_sub(from))
            {
                if cell.flags & flags::WIDE_SPACER == 0 {
                    grapheme::push(&mut text, cell.c);
                }
            }
            let soft_wrapped = row.wrapped && line != end.line && block.is_none();
            if soft_wrapped {
                out.push_str(&text);
            } else {
                out.push_str(text.trim_end());
                if line != end.line {
                    out.push('\n');
                }
            }
        }
        // Blank lines above or below the text (a drag past the last line
        // of output) are not copied; the text's own indent stays.
        let start = out
            .char_indices()
            .find(|(_, c)| !c.is_whitespace())
            .map_or(out.len(), |(i, _)| {
                out[..i].rfind('\n').map_or(0, |n| n + 1)
            });
        let out = out[start..].trim_end();
        if out.is_empty() {
            None
        } else {
            Some(out.to_string())
        }
    }

    // ---- Whole-terminal operations -------------------------------------

    /// Cmd+K: drop scrollback and everything above the cursor line, so the
    /// current line (usually the prompt) moves to the top.
    pub fn clear_screen_and_scrollback(&mut self) {
        if self.alt_active {
            return;
        }
        let y = self.cursor.y;
        self.input_moves_up(self.scrollback.len() + y);
        self.scrollback.clear();
        self.display_offset = 0;
        self.selection = None;
        let blank = Cell::default();
        self.screen.drain(..y);
        while self.screen.len() < self.rows {
            self.screen.push(Row::new(self.cols, blank));
        }
        self.cursor.y = 0;
    }

    /// RIS: full reset, keeps the size.
    pub fn reset(&mut self) {
        let (cols, rows, limit) = (self.cols, self.rows, self.scrollback_limit);
        let title = std::mem::take(&mut self.title);
        let (cell, images) = (self.cell_px, self.inline_images);
        *self = Term::new(cols, rows, limit);
        self.title = title;
        self.set_cell_px(cell);
        self.inline_images = images;
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        if cols == self.cols && rows == self.rows {
            return;
        }
        if self.alt_active {
            self.resize_plain(cols, rows);
        } else {
            self.resize_reflow(cols, rows);
        }
        self.cols = cols;
        self.rows = rows;
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
        self.tabs = default_tabs(cols);
        self.cursor.x = self.cursor.x.min(cols - 1);
        self.cursor.y = self.cursor.y.min(rows - 1);
        self.cursor.pending_wrap = false;
        self.display_offset = self.display_offset.min(self.scrollback_len());
        self.selection = None;
    }

    /// The screen row where the prompt begins, while the shell is at it
    /// and draws it again itself when the width changes.
    fn redrawn_prompt(&self) -> Option<usize> {
        if !self.at_input || !self.redraws || self.alt_active {
            return None;
        }
        (0..=self.cursor.y).rev().find(|&y| self.screen[y].prompt)
    }

    /// Primary screen: re-wrap all text (scrollback included) to the new
    /// width, like Ghostty/iTerm, so narrowing never cuts lines off.
    /// Only a prompt the shell draws again keeps its rows: zsh goes up from
    /// the cursor by the rows it had at the old width, and wrapped anew it
    /// would leave a copy of the prompt or erase the output above it.
    fn resize_reflow(&mut self, cols: usize, rows: usize) {
        let blank = Cell::default();
        // Blank rows below the cursor carry no content; they come back as
        // padding at the bottom.
        let last = (0..self.rows)
            .rev()
            .find(|&y| y <= self.cursor.y || !row_is_blank(&self.screen[y]))
            .unwrap_or(0);
        let sb_len = self.scrollback.len();
        let prompt = self.redrawn_prompt().map(|y| sb_len + y);
        let mut all: Vec<Row> = self.scrollback.drain(..).collect();
        all.extend(self.screen.drain(..).take(last + 1));
        let kept = prompt.map(|line| all.split_off(line));
        let cursor_x = self.cursor.x + self.cursor.pending_wrap as usize;
        // Images on the primary screen move with their text.
        let anchors: Vec<(usize, usize)> = self
            .graphics
            .placements
            .iter()
            .filter(|p| !p.alt && !p.virtual_ && p.parent.is_none())
            .map(|p| (p.line, p.col))
            .collect();
        let cursor = (sb_len + self.cursor.y, cursor_x);
        let (mut wrapped, (mut cy, mut cx), mut moved) = reflow_marks(all, cursor, &anchors, cols);
        if let (Some(from), Some(kept)) = (prompt, kept) {
            // The row that stood for a cursor after the text.
            wrapped.pop();
            let to = wrapped.len();
            wrapped.extend(kept.into_iter().map(|mut row| {
                row.cells.resize(cols, blank);
                row
            }));
            (cy, cx) = (to + cursor.0 - from, cursor_x);
            for (new, &(line, col)) in moved.iter_mut().zip(&anchors) {
                if line >= from {
                    *new = Some((to + line - from, col.min(cols - 1)));
                }
            }
        }
        let moved: HashMap<(usize, usize), (usize, usize)> = anchors
            .iter()
            .zip(&moved)
            .filter_map(|(a, m)| Some((*a, (*m)?)))
            .collect();
        self.graphics
            .reflow(&|line, col| moved.get(&(line, col)).copied());

        let start = wrapped.len().saturating_sub(rows).min(cy);
        let mut screen = wrapped.split_off(start);
        screen.truncate(rows);
        screen.resize(rows, Row::new(cols, blank));
        let overflow = wrapped.len().saturating_sub(self.scrollback_limit);
        self.scrollback = wrapped.into_iter().skip(overflow).collect();
        if overflow > 0 {
            self.graphics.drop_lines(overflow);
        }
        self.screen = screen;
        self.cursor.x = cx.min(cols - 1);
        self.cursor.y = cy - start;

        // The alternate buffer is blank while unused; just size it.
        self.other_screen = blank_rows(cols, rows);
    }

    /// Alternate screen (vim, less...): cut/pad; the app redraws anyway.
    fn resize_plain(&mut self, cols: usize, rows: usize) {
        let blank = Cell::default();
        for screen in [&mut self.screen, &mut self.other_screen] {
            for row in screen.iter_mut() {
                row.cells.resize(cols, blank);
            }
        }
        if rows < self.rows {
            let shift = (self.cursor.y + 1).saturating_sub(rows);
            self.screen.drain(..shift);
            self.cursor.y -= shift;
        }
        for screen in [&mut self.screen, &mut self.other_screen] {
            screen.resize(rows, Row::new(cols, blank));
        }
    }

    // ---- Internal editing helpers --------------------------------------

    fn blank(&self) -> Cell {
        // Erased cells take the current background color (xterm "BCE").
        Cell {
            bg: self.cursor.template.bg,
            ..Cell::default()
        }
    }

    fn push_scrollback(&mut self, mut row: Row) {
        if self.scrollback_limit == 0 {
            return;
        }
        // A line in scrollback keeps only its written cells: most lines are
        // short, and full-width rows (16 bytes a cell) made an agent's
        // 10 000 lines tens of MB. Readers treat missing cells as blank, and
        // reflow drops the same trailing cells anyway. A soft-wrapped row
        // stays whole (its last cells join the next row's text).
        if !row.wrapped {
            let used = row
                .cells
                .iter()
                .rposition(|c| *c != Cell::default())
                .map_or(0, |p| p + 1);
            row.cells.truncate(used);
            row.cells.shrink_to_fit();
        }
        if self.scrollback.len() >= self.scrollback_limit {
            self.drop_oldest();
        } else if self.display_offset > 0 {
            // Keep the scrolled-back view still while output arrives.
            self.display_offset += 1;
        }
        self.scrollback.push_back(row);
    }

    /// `n` lines above where typing starts are gone.
    fn input_moves_up(&mut self, n: usize) {
        self.input_start = self.input_start.and_then(|p| {
            let line = p.line.checked_sub(n)?;
            Some(Point { line, ..p })
        });
    }

    /// Forgets the oldest scrollback line.
    fn drop_oldest(&mut self) {
        if self.scrollback.pop_front().is_none() {
            return;
        }
        self.graphics.drop_lines(1);
        // Absolute line indexes shifted by one.
        self.input_moves_up(1);
        if let Some(sel) = &mut self.selection {
            if sel.anchor.line == 0 || sel.head.line == 0 {
                self.selection = None;
            } else {
                sel.anchor.line -= 1;
                sel.head.line -= 1;
            }
        }
    }

    /// A new scrollback size (Settings): a smaller one drops the oldest
    /// lines right away.
    pub fn set_scrollback_limit(&mut self, limit: usize) {
        self.scrollback_limit = limit;
        while self.scrollback.len() > limit {
            self.drop_oldest();
        }
        self.display_offset = self.display_offset.min(self.scrollback.len());
    }

    /// Scroll the region [top, bottom] up by `n` lines.
    fn scroll_up(&mut self, top: usize, n: usize) {
        let bottom = self.scroll_bottom;
        let n = n.min(bottom + 1 - top);
        let blank = self.blank();
        for _ in 0..n {
            let row = self.screen.remove(top);
            self.screen.insert(bottom, Row::new(self.cols, blank));
            if top == 0 && !self.alt_active && self.scrollback_limit > 0 {
                self.push_scrollback(row);
            } else if !self.graphics.placements.is_empty() {
                let sb = self.scrollback_len();
                let alt = self.alt_active;
                self.graphics.scroll_region(sb + top, sb + bottom, 1, alt);
            }
        }
    }

    /// Scroll the region [top, bottom] down by `n` lines.
    fn scroll_down(&mut self, top: usize, n: usize) {
        let bottom = self.scroll_bottom;
        let n = n.min(bottom + 1 - top);
        let blank = self.blank();
        for _ in 0..n {
            self.screen.remove(bottom);
            self.screen.insert(top, Row::new(self.cols, blank));
        }
        if n > 0 && !self.graphics.placements.is_empty() {
            let sb = self.scrollback_len();
            let alt = self.alt_active;
            self.graphics
                .scroll_region_down(sb + top, sb + bottom, n, alt);
        }
    }

    fn linefeed(&mut self) {
        self.cursor.pending_wrap = false;
        if self.cursor.y == self.scroll_bottom {
            self.scroll_up(self.scroll_top, 1);
        } else if self.cursor.y + 1 < self.rows {
            self.cursor.y += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.cursor.pending_wrap = false;
        if self.cursor.y == self.scroll_top {
            self.scroll_down(self.scroll_top, 1);
        } else if self.cursor.y > 0 {
            self.cursor.y -= 1;
        }
    }

    fn goto(&mut self, x: usize, y: usize) {
        self.cursor.x = x.min(self.cols - 1);
        self.cursor.y = y.min(self.rows - 1);
        self.cursor.pending_wrap = false;
    }

    fn erase_cells(&mut self, y: usize, from: usize, to: usize) {
        self.wipe(y, from, to.min(self.cols));
        let blank = self.blank();
        let row = &mut self.screen[y];
        let to = to.min(self.cols);
        for cell in &mut row.cells[from.min(to)..to] {
            *cell = blank;
        }
        if to == self.cols {
            row.wrapped = false;
        }
    }

    /// The cell holding the cluster just before the cursor (where a
    /// combining mark or a ZWJ-joined emoji goes).
    fn cluster_before_cursor(&self) -> Option<(usize, usize)> {
        let y = self.cursor.y;
        let mut x = if self.cursor.pending_wrap {
            self.cursor.x
        } else {
            self.cursor.x.checked_sub(1)?
        };
        let cells = &self.screen[y].cells;
        if x > 0 && cells[x].flags & flags::WIDE_SPACER != 0 {
            x -= 1;
        }
        Some((x, y))
    }

    /// `c` continues the cluster before the cursor: the cell gets the
    /// longer cluster (and a second column when it became wide).
    fn join(&mut self, x: usize, y: usize, c: char) -> bool {
        let old = self.screen[y].cells[x];
        if old.flags & flags::WIDE_SPACER != 0 {
            return false;
        }
        let mut text = grapheme::text(old.c);
        if !grapheme::joins(&text, c) {
            return false;
        }
        text.push(c);
        let Some(stand_in) = grapheme::intern(&text) else {
            return true; // table full: drop the extra char
        };
        self.screen[y].cells[x].c = stand_in;
        let was_wide = self.screen[y]
            .cells
            .get(x + 1)
            .is_some_and(|n| n.flags & flags::WIDE_SPACER != 0);
        if grapheme::width(&text) == 2 && !was_wide && x + 1 < self.cols {
            let mut spacer = old;
            spacer.c = ' ';
            spacer.flags |= flags::WIDE_SPACER;
            self.screen[y].cells[x + 1] = spacer;
            if !self.cursor.pending_wrap && self.cursor.x == x + 1 {
                if x + 2 >= self.cols {
                    self.cursor.x = self.cols - 1;
                    self.cursor.pending_wrap = true;
                } else {
                    self.cursor.x = x + 2;
                }
            }
        }
        true
    }

    /// Ghostty's "clearing at a prompt": when the last non-blank row of
    /// the primary screen belongs to a shell prompt, the rows up to it go
    /// into the scrollback (the caller then erases the screen). Programs
    /// that redraw by clearing (not at a prompt) still just erase.
    fn scroll_clear_at_prompt(&mut self) {
        if self.alt_active || self.scrollback_limit == 0 {
            return;
        }
        let Some(last) = (0..self.rows)
            .rev()
            .find(|&y| self.screen[y].cells.iter().any(|c| c.c != ' '))
        else {
            return;
        };
        let mut start = last;
        while start > 0 && self.screen[start - 1].wrapped {
            start -= 1;
        }
        if !self.screen[start].prompt {
            return;
        }
        let blank = self.blank();
        for _ in 0..=last {
            let row = self.screen.remove(0);
            self.screen.push(Row::new(self.cols, blank));
            self.push_scrollback(row);
        }
    }

    fn erase_rows(&mut self, from: usize, to: usize) {
        for y in from..to.min(self.rows) {
            self.erase_cells(y, 0, self.cols);
            if self.screen[y].prompt {
                self.prompt_lost = true;
            }
            self.screen[y].prompt = false;
            self.screen[y].output = false;
        }
    }

    fn save_cursor(&mut self) {
        self.saved_cursor = Some(self.cursor);
    }

    fn restore_cursor(&mut self) {
        if let Some(saved) = self.saved_cursor {
            self.cursor = saved;
            self.cursor.x = self.cursor.x.min(self.cols - 1);
            self.cursor.y = self.cursor.y.min(self.rows - 1);
        } else {
            self.goto(0, 0);
        }
    }

    fn set_alt_screen(&mut self, on: bool, save_cursor: bool, clear: bool) {
        if on {
            self.at_input = false;
        }
        if on == self.alt_active {
            return;
        }
        if on && save_cursor {
            self.save_cursor();
        }
        std::mem::swap(&mut self.screen, &mut self.other_screen);
        std::mem::swap(&mut self.saved_cursor, &mut self.saved_cursor_other);
        std::mem::swap(&mut self.kitty_stack, &mut self.kitty_stack_other);
        if !on {
            self.graphics.clear_alt();
        }
        self.alt_active = on;
        self.display_offset = 0;
        self.selection = None;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        if on && clear {
            self.erase_rows(0, self.rows);
        }
        if !on && save_cursor {
            // The primary screen's saved cursor came back with the swap.
            self.restore_cursor();
        }
    }

    fn set_private_mode(&mut self, mode: u16, on: bool) {
        match mode {
            1 => self.app_cursor = on,
            7 => self.autowrap = on,
            25 => self.cursor_visible = on,
            47 | 1047 => self.set_alt_screen(on, false, on),
            1048 => {
                if on {
                    self.save_cursor()
                } else {
                    self.restore_cursor()
                }
            }
            1049 => self.set_alt_screen(on, true, true),
            2004 => self.bracketed_paste = on,
            7502 => {
                self.program_keys = on;
                self.named_keys.clear();
            }
            7503 => self.pixel_wheel = on,
            7505 => self.app_screen = on,
            80 => self.inline.display = on,
            8452 => self.inline.right = on,
            9 | 1000 | 1002 | 1003 => {
                self.mouse_mode = match (on, mode) {
                    (false, _) => MouseMode::Off,
                    (true, 9) => MouseMode::X10,
                    (true, 1000) => MouseMode::Normal,
                    (true, 1002) => MouseMode::Button,
                    _ => MouseMode::Any,
                }
            }
            12 => self.cursor_blink = Some(on),
            1004 => self.focus_events = on,
            1006 => self.mouse_sgr = on,
            _ => {}
        }
    }

    fn sgr(&mut self, params: &[u16]) {
        let t = &mut self.cursor.template;
        if params.is_empty() {
            *t = Cell::default();
            return;
        }
        let mut i = 0;
        while i < params.len() {
            match params[i] {
                0 => *t = Cell::default(),
                1 => t.flags |= flags::BOLD,
                2 => t.flags |= flags::DIM,
                3 => t.flags |= flags::ITALIC,
                4 => t.flags |= flags::UNDERLINE,
                7 => t.flags |= flags::INVERSE,
                8 => t.flags |= flags::HIDDEN,
                9 => t.flags |= flags::STRIKE,
                21 | 22 => t.flags &= !(flags::BOLD | flags::DIM),
                23 => t.flags &= !flags::ITALIC,
                24 => t.flags &= !flags::UNDERLINE,
                27 => t.flags &= !flags::INVERSE,
                28 => t.flags &= !flags::HIDDEN,
                29 => t.flags &= !flags::STRIKE,
                n @ 30..=37 => t.fg = Color::Indexed((n - 30) as u8),
                39 => t.fg = Color::Default,
                n @ 40..=47 => t.bg = Color::Indexed((n - 40) as u8),
                49 => t.bg = Color::Default,
                n @ 90..=97 => t.fg = Color::Indexed((n - 90 + 8) as u8),
                n @ 100..=107 => t.bg = Color::Indexed((n - 100 + 8) as u8),
                n @ (38 | 48) => {
                    let (color, used) = extended_color(&params[i + 1..]);
                    if let Some(color) = color {
                        if n == 38 {
                            t.fg = color;
                        } else {
                            t.bg = color;
                        }
                    }
                    i += used;
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// Parses `5;n` or `2;r;g;b` after 38/48. Returns the color and how many
/// parameters were consumed.
fn extended_color(rest: &[u16]) -> (Option<Color>, usize) {
    match rest.first() {
        Some(5) if rest.len() >= 2 => (Some(Color::Indexed(rest[1].min(255) as u8)), 2),
        Some(2) if rest.len() >= 4 => {
            let c = |v: u16| v.min(255) as u8;
            (Some(Color::Rgb(c(rest[1]), c(rest[2]), c(rest[3]))), 4)
        }
        _ => (None, rest.len()),
    }
}

fn row_is_blank(row: &Row) -> bool {
    !row.wrapped && row.cells.iter().all(|c| *c == Cell::default())
}

/// Joins soft-wrapped rows into logical lines and wraps them again at
/// `cols`. `cursor` is (row index into `rows`, column); returns the new
/// rows and where the cursor ends up.
/// Joins soft-wrapped rows into logical lines and wraps them again at
/// `cols`. `cursor` is (row index into `rows`, column). Also maps `marks`
/// ((line, col) points, e.g. where images are anchored) to the new rows. A mark past the end of its
/// line stays on the line's last row.
/// New rows, the cursor, and where each mark went.
type Reflowed = (Vec<Row>, (usize, usize), Vec<Option<(usize, usize)>>);

fn reflow_marks(
    rows: Vec<Row>,
    cursor: (usize, usize),
    marks: &[(usize, usize)],
    cols: usize,
) -> Reflowed {
    let mut out = Vec::with_capacity(rows.len());
    let mut new_cursor = (0, 0);
    let mut mapped = vec![None; marks.len()];
    let mut line: Vec<Cell> = Vec::new();
    let mut cursor_offset = None;
    // (mark index, offset into the logical line).
    let mut in_line: Vec<(usize, usize)> = Vec::new();
    let (mut prompt, mut output) = (false, false);
    let count = rows.len();
    for (i, row) in rows.into_iter().enumerate() {
        if i == cursor.0 {
            cursor_offset = Some(line.len() + cursor.1);
        }
        for (m, &(l, c)) in marks.iter().enumerate() {
            if l == i {
                in_line.push((m, line.len() + c));
            }
        }
        if line.is_empty() {
            prompt = row.prompt;
            output = row.output;
        }
        let ends = !row.wrapped || i + 1 == count;
        line.extend(row.cells);
        if ends {
            let first = out.len();
            let line = std::mem::take(&mut line);
            if let Some(pos) = wrap_line(line, cursor_offset.take(), cols, &mut out) {
                new_cursor = pos;
            }
            for (m, offset) in in_line.drain(..) {
                // Same walk as wrap_line for plain cells: offset / cols,
                // kept inside the rows the line got.
                let last = out.len() - 1;
                let (row, col) = (first + offset / cols, offset % cols);
                mapped[m] = Some(if row <= last {
                    (row, col)
                } else {
                    (last, (offset - (last - first) * cols).min(cols - 1))
                });
            }
            if let Some(r) = out.get_mut(first) {
                r.prompt = prompt;
                r.output = output;
            }
        }
    }
    if cursor.0 >= count {
        out.push(Row::new(cols, Cell::default()));
        new_cursor = (out.len() - 1, 0);
    }
    (out, new_cursor, mapped)
}

/// Appends one logical line to `out`, wrapped at `cols`. Returns the
/// cursor position if `cursor` (an offset into the line) is in it.
fn wrap_line(
    mut line: Vec<Cell>,
    cursor: Option<usize>,
    cols: usize,
    out: &mut Vec<Row>,
) -> Option<(usize, usize)> {
    let blank = Cell::default();
    // Unwritten trailing cells aren't text, but keep what's left of the cursor.
    let keep = cursor.unwrap_or(0);
    while line.len() > keep && line.last() == Some(&blank) {
        line.pop();
    }
    let first_row = out.len();
    let mut found = None;
    let mut cells: Vec<Cell> = Vec::with_capacity(cols);
    let mut i = 0;
    while i < line.len() {
        let wide = line
            .get(i + 1)
            .is_some_and(|c| c.flags & flags::WIDE_SPACER != 0);
        let width = if wide { 2 } else { 1 };
        if cells.len() + width > cols {
            cells.resize(cols, blank);
            out.push(Row {
                cells: std::mem::replace(&mut cells, Vec::with_capacity(cols)),
                wrapped: true,
                prompt: false,
                output: false,
            });
        }
        if cursor == Some(i) {
            found = Some((out.len(), cells.len()));
        }
        cells.push(line[i]);
        if wide && width <= cols {
            cells.push(line[i + 1]);
            if cursor == Some(i + 1) {
                found = Some((out.len(), cells.len() - 1));
            }
            i += 1;
        }
        i += 1;
    }
    let used = cells.len();
    cells.resize(cols, blank);
    out.push(Row {
        cells,
        wrapped: false,
        prompt: false,
        output: false,
    });
    if found.is_none()
        && let Some(offset) = cursor
    {
        // Cursor past the text (e.g. after the prompt's trailing space).
        let (mut row, mut col) = (out.len() - 1, used + offset.saturating_sub(line.len()));
        if line.is_empty() {
            row = first_row;
        }
        while col >= cols {
            if row + 1 == out.len() && col == cols {
                col = cols - 1;
                break;
            }
            out[row].wrapped = true;
            if row + 1 == out.len() {
                out.push(Row::new(cols, blank));
            }
            row += 1;
            col -= cols;
        }
        found = Some((row, col));
    }
    found
}

/// `%20` style escapes in OSC 7 paths.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            let b = (h * 16 + l) as u8;
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `\x1b[0;...m` for a cell's colors and attributes.
fn sgr(cell: &Cell) -> String {
    let mut s = String::from("\x1b[0");
    for (bit, code) in [
        (flags::BOLD, 1),
        (flags::DIM, 2),
        (flags::ITALIC, 3),
        (flags::UNDERLINE, 4),
        (flags::INVERSE, 7),
        (flags::HIDDEN, 8),
        (flags::STRIKE, 9),
    ] {
        if cell.flags & bit != 0 {
            s.push_str(&format!(";{code}"));
        }
    }
    let color = |s: &mut String, c: Color, base: u8, bright: u8, ext: u8| match c {
        Color::Default => {}
        Color::Indexed(n) if n < 8 => s.push_str(&format!(";{}", base + n)),
        Color::Indexed(n) if n < 16 => s.push_str(&format!(";{}", bright + n - 8)),
        Color::Indexed(n) => s.push_str(&format!(";{ext};5;{n}")),
        Color::Rgb(r, g, b) => s.push_str(&format!(";{ext};2;{r};{g};{b}")),
    };
    color(&mut s, cell.fg, 30, 90, 38);
    color(&mut s, cell.bg, 40, 100, 48);
    s.push('m');
    s
}

/// What the shell said about the prompt it shows now.
#[derive(Default)]
struct Marks {
    /// Its first row, if the shell draws it again on a resize.
    redrawn: Option<usize>,
    /// Where typing starts.
    input: Option<Point>,
}

/// OSC 133;B: typing starts here.
const TYPING: &[u8] = b"\x1b]133;B\x1b\\";

/// Rows as printable bytes. A soft-wrapped row is printed full so the
/// next one wraps onto a new row; other rows drop trailing blanks and end
/// with CR LF (except the last).
/// `before(i)`: bytes to send at the start of row `i` (the cursor is at
/// its first column), e.g. image placements anchored there.
/// `marks`: the prompt the shell shows now, when it does.
fn write_rows(out: &mut Vec<u8>, rows: &[&Row], marks: Marks, before: &dyn Fn(usize) -> Vec<u8>) {
    let mut last = Cell::default();
    out.extend_from_slice(b"\x1b[0m");
    for (i, row) in rows.iter().enumerate() {
        if i == 0 || !rows[i - 1].wrapped {
            out.extend(before(i));
        }
        // Before the prompt: one that printed nothing shares its row with
        // the prompt after it.
        if row.output {
            out.extend_from_slice(b"\x1b]133;C\x1b\\");
        }
        if marks.redrawn == Some(i) {
            out.extend_from_slice(b"\x1b]133;A;redraw=1\x1b\\");
        } else if row.prompt {
            out.extend_from_slice(b"\x1b]133;A\x1b\\");
        }
        let end = if row.wrapped {
            row.cells.len()
        } else {
            row.cells
                .iter()
                .rposition(|c| *c != Cell::default())
                .map_or(0, |p| p + 1)
        };
        // The blank after the prompt's sign is part of the prompt.
        let input = marks.input.filter(|p| p.line == i).map(|p| p.col);
        let end = end.max(input.unwrap_or(0)).min(row.cells.len());
        // On the row of a wrapped line the cursor arrives with its first
        // character.
        let mut late = match i > 0 && rows[i - 1].wrapped {
            true => before(i),
            false => Vec::new(),
        };
        for (x, cell) in row.cells[..end].iter().enumerate() {
            if x == 1 && !late.is_empty() && cell.flags & flags::WIDE_SPACER == 0 {
                out.push(b'\r');
                out.append(&mut late);
                out.extend_from_slice(b"\x1b[C");
            }
            if input == Some(x) {
                out.extend_from_slice(TYPING);
            }
            if cell.flags & flags::WIDE_SPACER != 0 {
                continue;
            }
            let attrs = Cell { c: ' ', ..*cell };
            if attrs != last {
                out.extend_from_slice(sgr(cell).as_bytes());
                last = attrs;
            }
            let mut text = String::new();
            grapheme::push(&mut text, cell.c);
            out.extend_from_slice(text.as_bytes());
        }
        if input == Some(end) {
            out.extend_from_slice(TYPING);
        }
        if !row.wrapped && i + 1 < rows.len() {
            if last != Cell::default() {
                out.extend_from_slice(b"\x1b[0m");
                last = Cell::default();
            }
            out.extend_from_slice(b"\r\n");
        }
    }
    out.extend_from_slice(b"\x1b[0m");
}

/// Standard base64 with padding.
pub fn base64_encode(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// Standard base64 (OSC 52). None on bad input.
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn blank_rows(cols: usize, rows: usize) -> Vec<Row> {
    vec![Row::new(cols, Cell::default()); rows]
}

fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(|i| i > 0 && i % 8 == 0).collect()
}

/// First parameter, with 0/missing replaced by 1.
fn arg1(params: &[u16], i: usize) -> usize {
    params.get(i).copied().filter(|&v| v > 0).unwrap_or(1) as usize
}

fn arg0(params: &[u16], i: usize) -> usize {
    params.get(i).copied().unwrap_or(0) as usize
}

impl Term {
    /// A chat's change, or the question whether chats are drawn here.
    fn chat_apc(&mut self, body: &[u8]) {
        use crate::chat::{model, wire};
        if body == b"?" {
            self.responses.extend(wire::encode(&model::Input::Hello));
            return;
        }
        match wire::decode(body) {
            Some(model::Op::Close) => self.chat = None,
            Some(op @ model::Op::Reset { .. }) => {
                self.chat.get_or_insert_default().apply(op);
            }
            Some(op) => {
                if let Some(chat) = &mut self.chat {
                    chat.apply(op);
                }
            }
            None => {}
        }
    }
}

impl Term {
    /// A browser's state, or the question whether pages are drawn here
    /// (only the macOS window can).
    fn web_apc(&mut self, body: &[u8]) {
        use crate::browser::wire;
        if body == b"?" {
            if cfg!(target_os = "macos") {
                self.responses.extend(wire::encode(&wire::Input::Hello));
            }
            return;
        }
        match crate::chat::wire::decode(body) {
            Some(wire::Op::Show { page }) => self.web = Some(Box::new(page)),
            Some(wire::Op::Close) => self.web = None,
            None => {}
        }
    }
}

impl Perform for Term {
    fn print(&mut self, c: char) {
        if let Some((x, y)) = self.cluster_before_cursor()
            && self.join(x, y, c)
        {
            return;
        }
        let width = c.width().unwrap_or(0);
        if width == 0 {
            // Nothing to attach a mark to.
            return;
        }
        if self.cursor.pending_wrap && self.autowrap {
            self.screen[self.cursor.y].wrapped = true;
            self.cursor.x = 0;
            self.linefeed();
        }
        if width == 2 && self.cursor.x + 1 >= self.cols {
            if self.autowrap {
                self.screen[self.cursor.y].wrapped = true;
                self.cursor.x = 0;
                self.linefeed();
            } else {
                return;
            }
        }

        let (x, y) = (self.cursor.x, self.cursor.y);
        self.wipe(y, x, x + width);
        self.graphics.asked = false;
        let mut cell = self.cursor.template;
        cell.c = c;
        cell.flags &= !flags::WIDE_SPACER;
        self.screen[y].cells[x] = cell;
        if width == 2 {
            cell.c = ' ';
            cell.flags |= flags::WIDE_SPACER;
            self.screen[y].cells[x + 1] = cell;
        }
        self.last_printed = Some(c);

        if x + width >= self.cols {
            self.cursor.x = self.cols - 1;
            self.cursor.pending_wrap = true;
        } else {
            self.cursor.x = x + width;
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x08 => {
                self.cursor.x = self.cursor.x.saturating_sub(1);
                self.cursor.pending_wrap = false;
            }
            0x09 => {
                let next = (self.cursor.x + 1..self.cols).find(|&i| self.tabs[i]);
                self.cursor.x = next.unwrap_or(self.cols - 1);
                self.cursor.pending_wrap = false;
            }
            0x0A..=0x0C => self.linefeed(),
            0x0D => {
                self.cursor.x = 0;
                self.cursor.pending_wrap = false;
            }
            0x07 => self.requests.push(Request::Bell),
            _ => {}
        }
    }

    fn csi(&mut self, params: &[u16], intermediates: &[u8], private: Option<u8>, action: u8) {
        let (x, y) = (self.cursor.x, self.cursor.y);
        match (private, intermediates, action) {
            (None, [], b'@') => {
                let n = arg1(params, 0).min(self.cols - x);
                let blank = self.blank();
                let row = &mut self.screen[y].cells;
                row.truncate(self.cols - n);
                for _ in 0..n {
                    row.insert(x, blank);
                }
            }
            (None, [], b'A') => self.goto(
                x,
                y.saturating_sub(arg1(params, 0))
                    .max(if y >= self.scroll_top {
                        self.scroll_top
                    } else {
                        0
                    }),
            ),
            (None, [], b'B') => {
                let limit = if y <= self.scroll_bottom {
                    self.scroll_bottom
                } else {
                    self.rows - 1
                };
                self.goto(x, (y + arg1(params, 0)).min(limit))
            }
            (None, [], b'C') => self.goto(x + arg1(params, 0), y),
            (None, [], b'D') => self.goto(x.saturating_sub(arg1(params, 0)), y),
            (None, [], b'E') => self.goto(0, y + arg1(params, 0)),
            (None, [], b'F') => self.goto(0, y.saturating_sub(arg1(params, 0))),
            (None, [], b'G' | b'`') => self.goto(arg1(params, 0) - 1, y),
            (None, [], b'H' | b'f') => self.goto(arg1(params, 1) - 1, arg1(params, 0) - 1),
            (None, [], b'd') => self.goto(x, arg1(params, 0) - 1),
            (None, [], b'J' | b'K') if private.is_none() => {
                let mode = arg0(params, 0);
                if action == b'K' {
                    match mode {
                        0 => self.erase_cells(y, x, self.cols),
                        1 => self.erase_cells(y, 0, x + 1),
                        2 => self.erase_cells(y, 0, self.cols),
                        _ => {}
                    }
                } else {
                    match mode {
                        0 => {
                            self.erase_cells(y, x, self.cols);
                            self.erase_rows(y + 1, self.rows);
                        }
                        1 => {
                            self.erase_rows(0, y);
                            self.erase_cells(y, 0, x + 1);
                        }
                        2 => {
                            if self.clear_to_scrollback {
                                self.scroll_clear_at_prompt();
                            }
                            self.erase_rows(0, self.rows);
                            // Ctrl-L: the shell draws its prompt here again,
                            // without a mark.
                            if self.at_input && self.prompt_lost {
                                self.screen[y].prompt = true;
                            }
                            let alt = self.alt_active;
                            self.graphics.clear_screen_lines(self.scrollback_len(), alt);
                        }
                        3 => {
                            let dropped = self.scrollback.len();
                            self.scrollback.clear();
                            self.input_moves_up(dropped);
                            if !self.alt_active {
                                self.graphics.drop_lines(dropped);
                            }
                            self.display_offset = 0;
                            self.selection = None;
                        }
                        _ => {}
                    }
                }
                self.cursor.pending_wrap = false;
            }
            (None, [], b'L') => {
                if (self.scroll_top..=self.scroll_bottom).contains(&y) {
                    self.scroll_down(y, arg1(params, 0));
                    self.cursor.x = 0;
                }
            }
            (None, [], b'M') => {
                if (self.scroll_top..=self.scroll_bottom).contains(&y) {
                    self.scroll_up(y, arg1(params, 0));
                    self.cursor.x = 0;
                }
            }
            (None, [], b'P') => {
                let n = arg1(params, 0).min(self.cols - x);
                let blank = self.blank();
                let row = &mut self.screen[y].cells;
                row.drain(x..x + n);
                row.resize(self.cols, blank);
                self.cursor.pending_wrap = false;
            }
            (None, [], b'S') => self.scroll_up(self.scroll_top, arg1(params, 0)),
            (None, [], b'T') => self.scroll_down(self.scroll_top, arg1(params, 0)),
            (None, [], b'X') => {
                let n = arg1(params, 0);
                self.erase_cells(y, x, x + n);
            }
            (None, [], b'b') => {
                if let Some(c) = self.last_printed {
                    for _ in 0..arg1(params, 0).min(65535) {
                        self.print(c);
                    }
                }
            }
            (None, [], b'c') if arg0(params, 0) == 0 => {
                self.device_attributes();
            }
            (Some(b'>'), [], b'c') => self.responses.extend_from_slice(b"\x1b[>0;0;0c"),
            (None, [], b'g') => match arg0(params, 0) {
                0 => {
                    if x < self.cols {
                        self.tabs[x] = false;
                    }
                }
                3 => self.tabs.iter_mut().for_each(|t| *t = false),
                _ => {}
            },
            (None, [], b'h' | b'l') => {} // ANSI modes (IRM etc.): not supported
            (Some(b'?'), [], b'h') => params.iter().for_each(|&m| self.set_private_mode(m, true)),
            (Some(b'?'), [], b'l') => params.iter().for_each(|&m| self.set_private_mode(m, false)),
            (None, [], b'm') => self.sgr(params),
            (None, [], b'n') => match arg0(params, 0) {
                5 => self.responses.extend_from_slice(b"\x1b[0n"),
                6 => {
                    let reply = format!("\x1b[{};{}R", self.cursor.y + 1, self.cursor.x + 1);
                    self.responses.extend_from_slice(reply.as_bytes());
                }
                _ => {}
            },
            (None, [], b'r') => {
                let top = arg1(params, 0) - 1;
                let bottom = params
                    .get(1)
                    .copied()
                    .filter(|&v| v > 0)
                    .map(|v| v as usize - 1)
                    .unwrap_or(self.rows - 1)
                    .min(self.rows - 1);
                if top < bottom {
                    self.scroll_top = top;
                    self.scroll_bottom = bottom;
                    self.goto(0, 0);
                }
            }
            (Some(b'?'), [], b'S') => self.graphics_attributes(params),
            (None, [], b't') => self.report_size(arg0(params, 0)),
            (None, [], b's') => self.save_cursor(),
            (None, [], b'u') => self.restore_cursor(),
            // Kitty keyboard protocol: push / pop / set / query flags.
            (Some(b'>'), [], b'u') => {
                if self.kitty_stack.len() >= 16 {
                    self.kitty_stack.remove(0);
                }
                self.kitty_stack.push(arg0(params, 0) as u8 & 0x1f);
            }
            (Some(b'<'), [], b'u') => {
                let n = arg1(params, 0).min(self.kitty_stack.len());
                self.kitty_stack.truncate(self.kitty_stack.len() - n);
            }
            (Some(b'='), [], b'u') => {
                let flags = arg0(params, 0) as u8 & 0x1f;
                if self.kitty_stack.is_empty() {
                    self.kitty_stack.push(0);
                }
                let top = self.kitty_stack.last_mut().expect("not empty");
                match arg1(params, 1) {
                    2 => *top |= flags,
                    3 => *top &= !flags,
                    _ => *top = flags,
                }
            }
            (Some(b'?'), [], b'u') => {
                let reply = format!("\x1b[?{}u", self.kitty_flags());
                self.responses.extend_from_slice(reply.as_bytes());
            }
            (None, [b' '], b'q') => {
                // Odd = blinking, even = steady; 0 = back to the defaults.
                self.cursor_blink = match arg0(params, 0) {
                    0 => None,
                    n @ 1..=6 => Some(n % 2 == 1),
                    _ => self.cursor_blink,
                };
                self.cursor_shape = match arg0(params, 0) {
                    0 => None,
                    1 | 2 => Some(CursorShape::Block),
                    3 | 4 => Some(CursorShape::Underline),
                    5 | 6 => Some(CursorShape::Bar),
                    _ => self.cursor_shape,
                }
            }
            _ => {}
        }
    }

    fn esc(&mut self, intermediates: &[u8], byte: u8) {
        match (intermediates, byte) {
            ([], b'7') => self.save_cursor(),
            ([], b'8') => self.restore_cursor(),
            ([], b'D') => self.linefeed(),
            ([], b'E') => {
                self.cursor.x = 0;
                self.linefeed();
            }
            ([], b'H') => {
                let x = self.cursor.x;
                if x < self.cols {
                    self.tabs[x] = true;
                }
            }
            ([], b'M') => self.reverse_index(),
            ([], b'c') => self.reset(),
            _ => {} // charsets, keypad modes, DECALN: ignored
        }
    }

    fn apc(&mut self, data: &[u8]) {
        if let Some(body) = data.strip_prefix(crate::chat::wire::PREFIX.as_bytes()) {
            self.chat_apc(body);
            return;
        }
        if let Some(body) = data.strip_prefix(crate::browser::wire::PREFIX.as_bytes()) {
            self.web_apc(body);
            return;
        }
        let Some(data) = data.strip_prefix(b"G") else {
            return;
        };
        let at = graphics::Cursor {
            line: self.scrollback_len() + self.cursor.y,
            col: self.cursor.x,
            screen_top: self.scrollback_len(),
            rows: self.rows,
            cell_w: self.cell_px.0,
            cell_h: self.cell_px.1,
            alt: self.alt_active,
        };
        let effect = self.graphics.command(data, &at);
        if let Some(reply) = effect.reply {
            self.responses.extend_from_slice(reply.as_bytes());
        }
        if let Some(p) = effect.placed
            && effect.move_cursor
        {
            // Like kitty: the cursor ends on the image's last row, just
            // after its last column (scrolling if needed).
            for _ in 1..p.rows {
                self.linefeed();
            }
            self.cursor.x = (p.col + p.cols).min(self.cols - 1);
            self.cursor.pending_wrap = false;
        }
    }

    fn sixel(&mut self, params: &[u16], data: &[u8]) {
        self.show_sixel(params, data);
    }

    fn osc(&mut self, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        let (kind, rest) = text.split_once(';').unwrap_or((&text, ""));
        match kind {
            "0" | "2" => {
                self.title = rest.to_string();
                self.title_changed = true;
            }
            "7502" => {
                let keys = rest
                    .split(' ')
                    .filter_map(|k| keybind::parse_trigger(k).ok());
                let cmd = keys.filter(|k| k.mods & keybind::mods::SUPER != 0);
                self.named_keys = cmd.take(64).collect();
            }
            "1337" => self.iterm(rest),
            "7501" if rest == "?" => {
                self.responses
                    .extend_from_slice(super::status::QUERY_REPLY.as_bytes());
            }
            "7501" => {
                if let Some(report) = super::status::parse(rest) {
                    self.requests.push(Request::Status(report));
                }
            }
            // file://host/path (kitty-shell-cwd:// from some shells)
            "7" => {
                if let Some(path) = rest
                    .strip_prefix("file://")
                    .or_else(|| rest.strip_prefix("kitty-shell-cwd://"))
                {
                    let path = path.find('/').map_or("", |i| &path[i..]);
                    self.cwd = Some(percent_decode(path));
                }
            }
            "133" => {
                if rest.starts_with('C') {
                    self.at_input = false;
                    self.input_start = None;
                    if !self.alt_active {
                        self.screen[self.cursor.y].output = true;
                    }
                    self.requests.push(Request::CommandStart);
                }
                if rest.starts_with('B') && self.at_input && !self.alt_active {
                    self.input_start = Some(Point {
                        line: self.scrollback_len() + self.cursor.y,
                        col: self.cursor.x,
                    });
                }
                if rest.starts_with('A') {
                    // A program that asked for ⌘ keys and was killed never
                    // gave them back; the shell's prompt does.
                    self.program_keys = false;
                    self.named_keys.clear();
                    self.pixel_wheel = false;
                    self.app_screen = false;
                    self.chat = None;
                    self.web = None;
                }
                if rest.starts_with('A') && !self.alt_active {
                    self.at_input = true;
                    self.prompt_lost = false;
                    self.redraws = rest.split(';').any(|p| p == "redraw=1");
                    self.input_start = None;
                    self.screen[self.cursor.y].prompt = true;
                    // The shell is back in front: whatever ran is over.
                    self.requests.push(Request::Prompt);
                }
            }
            // 52;<targets>;<base64>. Reading the clipboard ("?") is not
            // allowed: any program could steal it.
            "52" => {
                let data = rest.split_once(';').map_or("", |(_, d)| d);
                if data != "?"
                    && let Some(bytes) = base64_decode(data)
                {
                    self.requests
                        .push(Request::Clipboard(String::from_utf8_lossy(&bytes).into()));
                }
            }
            // 9;<body>. 9;4;... is ConEmu's progress report, not a notification.
            "9" if !rest.starts_with("4;") => {
                self.requests
                    .push(Request::Notify(String::new(), rest.to_string()));
            }
            "777" => {
                let mut parts = rest.splitn(3, ';');
                if parts.next() == Some("notify") {
                    let title = parts.next().unwrap_or("").to_string();
                    let body = parts.next().unwrap_or("").to_string();
                    self.requests.push(Request::Notify(title, body));
                }
            }
            "10" | "11" | "12" if rest == "?" => {
                self.requests
                    .push(Request::ColorQuery(kind.parse().unwrap_or(10)));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::parser::Parser;

    fn term_with(cols: usize, rows: usize, input: &[u8]) -> Term {
        let mut term = Term::new(cols, rows, 100);
        Parser::new().advance(&mut term, input);
        term
    }

    fn row_text(term: &Term, y: usize) -> String {
        term.view_row(y)
            .cells
            .iter()
            .filter(|c| c.flags & flags::WIDE_SPACER == 0)
            .map(|c| grapheme::text(c.c))
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn a_browsers_state_is_kept_and_snapshots_carry_it() {
        use crate::browser::view::Page;
        use crate::browser::wire::{self, Input, Op};
        let mut term = term_with(20, 5, wire::QUERY.as_bytes());
        let hello = wire::encode(&Input::Hello);
        let drawn = if cfg!(target_os = "macos") {
            hello
        } else {
            Vec::new()
        };
        assert_eq!(term.responses, drawn);
        let page = Page::new("http://localhost:1/");
        let show = wire::encode(&Op::Show { page: page.clone() });
        Parser::new().advance(&mut term, &show);
        assert_eq!(term.web.as_deref(), Some(&page));
        let again = term_with(20, 5, &term.snapshot());
        assert_eq!(again.web.as_deref(), Some(&page));
        Parser::new().advance(&mut term, &wire::encode(&Op::Close));
        assert_eq!(term.web, None);
        // A shell's prompt takes over from a program that was killed.
        let mut bytes = show;
        bytes.extend(b"\x1b]133;A\x07");
        assert_eq!(term_with(20, 5, &bytes).web, None);
    }

    #[test]
    fn prints_and_wraps() {
        let term = term_with(4, 2, b"abcdef");
        assert_eq!(row_text(&term, 0), "abcd");
        assert_eq!(row_text(&term, 1), "ef");
        assert!(term.view_row(0).wrapped);
    }

    #[test]
    fn scrollback_keeps_only_written_cells() {
        let mut term = term_with(80, 2, b"hi\r\n\x1b[41m  \x1b[0m\r\n");
        Parser::new().advance(&mut term, &[b'x'; 100]);
        Parser::new().advance(&mut term, b"\r\nend\r\n\r\n");
        assert_eq!(term.line(0).cells.len(), 2, "short line trimmed");
        assert_eq!(term.line(1).cells.len(), 2, "colored blanks are kept");
        assert_eq!(
            term.line(2).cells.len(),
            80,
            "a soft-wrapped row stays whole"
        );
        assert_eq!(
            term.text_range(0, 4),
            "hi\n\n".to_string() + &"x".repeat(100) + "\n"
        );
        // Reflow still rebuilds full-width rows from the short ones.
        term.resize(40, 2);
        term.resize(80, 2);
        assert!(term.screen.iter().all(|r| r.cells.len() == 80));
        assert_eq!(
            term.line(0)
                .cells
                .iter()
                .map(|c| c.c)
                .collect::<String>()
                .trim_end(),
            "hi"
        );
    }

    #[test]
    fn scrolls_into_scrollback() {
        let term = term_with(5, 2, b"one\r\ntwo\r\nthree");
        assert_eq!(term.scrollback_len(), 1);
        assert_eq!(row_text(&term, 0), "two");
        assert_eq!(row_text(&term, 1), "three");
    }

    #[test]
    fn cursor_movement_and_erase() {
        let term = term_with(10, 3, b"hello\x1b[1;3H\x1b[K");
        assert_eq!(row_text(&term, 0), "he");
    }

    #[test]
    fn sgr_truecolor_and_reset() {
        let term = term_with(5, 1, b"\x1b[1;38;2;10;20;30mA\x1b[0mB");
        let row = term.view_row(0);
        assert_eq!(row.cells[0].fg, Color::Rgb(10, 20, 30));
        assert!(row.cells[0].flags & flags::BOLD != 0);
        assert_eq!(row.cells[1].fg, Color::Default);
    }

    #[test]
    fn alt_screen_restores_primary() {
        let term = term_with(5, 2, b"main\x1b[?1049hALT\x1b[?1049l");
        assert_eq!(row_text(&term, 0), "main");
        assert!(!term.alt_active());
    }

    #[test]
    fn scroll_region_keeps_outside_lines() {
        // Region rows 1..2 (0-based), linefeed at bottom scrolls only them.
        let term = term_with(5, 3, b"top\x1b[2;3r\x1b[2;1Ha\r\nb\r\nc");
        assert_eq!(row_text(&term, 0), "top");
        assert_eq!(row_text(&term, 1), "b");
        assert_eq!(row_text(&term, 2), "c");
        assert_eq!(term.scrollback_len(), 0);
    }

    #[test]
    fn wide_chars_take_two_cells() {
        let term = term_with(4, 1, "日x".as_bytes());
        let row = term.view_row(0);
        assert_eq!(row.cells[0].c, '日');
        assert!(row.cells[1].flags & flags::WIDE_SPACER != 0);
        assert_eq!(row.cells[2].c, 'x');
    }

    #[test]
    fn cursor_position_report() {
        let term = term_with(10, 5, b"\x1b[3;4H\x1b[6n");
        assert_eq!(term.responses, b"\x1b[3;4R");
    }

    #[test]
    fn selection_text_joins_soft_wraps() {
        let mut term = term_with(4, 3, b"abcdef\r\nxy");
        term.select_all();
        assert_eq!(term.selection_text().unwrap(), "abcdef\nxy");
    }

    #[test]
    fn double_click_selects_word() {
        let mut term = term_with(30, 2, b"amiko@machine ~/giti (main)");
        term.select_word(Point { line: 0, col: 9 }, " \t'\"`|:;,()[]{}<>$");
        assert_eq!(term.selection_text().unwrap(), "amiko@machine");
        term.select_word(Point { line: 0, col: 23 }, " \t'\"`|:;,()[]{}<>$");
        assert_eq!(term.selection_text().unwrap(), "main");
    }

    #[test]
    fn double_click_word_across_soft_wrap() {
        let mut term = term_with(5, 3, b"ab cdefgh");
        term.select_word(Point { line: 1, col: 1 }, " ");
        assert_eq!(term.selection_text().unwrap(), "cdefgh");
    }

    #[test]
    fn triple_click_selects_logical_line() {
        let mut term = term_with(4, 3, b"abcdef\r\nxy");
        term.select_line(Point { line: 1, col: 0 });
        assert_eq!(term.selection_text().unwrap(), "abcdef");
    }

    const SEP: &str = " \t'\"`|:;,()[]{}<>$";

    fn drag(t: &mut Term, a: (usize, usize), h: (usize, usize), by: SelectBy) -> Option<String> {
        let p = |(line, col)| Point { line, col };
        t.selection = t.drag_selection(p(a), p(h), by, SEP, false);
        t.selection_text()
    }

    #[test]
    fn double_click_then_drag_grows_by_words() {
        // The bug: after a double click the selection stopped growing.
        let mut t = term_with(40, 2, b"cargo build --release now");
        assert_eq!(
            drag(&mut t, (0, 7), (0, 7), SelectBy::Word).as_deref(),
            Some("build")
        );
        assert_eq!(
            drag(&mut t, (0, 7), (0, 15), SelectBy::Word).as_deref(),
            Some("build --release")
        );
        // Backwards: from the word pressed to the start of the earlier one.
        assert_eq!(
            drag(&mut t, (0, 7), (0, 2), SelectBy::Word).as_deref(),
            Some("cargo build")
        );
    }

    #[test]
    fn triple_click_then_drag_grows_by_lines() {
        let mut t = term_with(10, 4, b"one\r\ntwo\r\nthree");
        assert_eq!(
            drag(&mut t, (0, 1), (2, 0), SelectBy::Line).as_deref(),
            Some("one\ntwo\nthree")
        );
    }

    #[test]
    fn a_cell_counts_once_the_mouse_passes_its_middle() {
        let mut t = term_with(20, 2, b"hello world");
        // Carets: 0 = before 'h', 5 = after 'o'.
        assert_eq!(
            drag(&mut t, (0, 0), (0, 5), SelectBy::Cell).as_deref(),
            Some("hello")
        );
        assert_eq!(
            drag(&mut t, (0, 5), (0, 0), SelectBy::Cell).as_deref(),
            Some("hello")
        );
        // A click (or a wiggle that crosses no middle) selects nothing.
        assert!(
            t.drag_selection(
                Point { line: 0, col: 3 },
                Point { line: 0, col: 3 },
                SelectBy::Cell,
                SEP,
                false
            )
            .is_none()
        );
        // Down to the start of the next line takes the first line whole.
        assert_eq!(
            drag(&mut t, (0, 6), (1, 0), SelectBy::Cell).as_deref(),
            Some("world")
        );
    }

    #[test]
    fn wide_characters_select_whole() {
        let t = term_with(10, 2, "a日本b".as_bytes());
        // Caret 2 is in the middle of 日 (cells 1-2): it comes whole.
        let sel = t
            .drag_selection(
                Point { line: 0, col: 0 },
                Point { line: 0, col: 2 },
                SelectBy::Cell,
                SEP,
                false,
            )
            .unwrap();
        assert_eq!(sel.ordered().1.col, 2);
        let mut c = term_with(10, 2, "a日本b".as_bytes());
        c.selection = Some(sel);
        assert_eq!(c.selection_text().as_deref(), Some("a日"));
        c.selection = t.drag_selection(
            Point { line: 0, col: 4 },
            Point { line: 0, col: 4 },
            SelectBy::Word,
            SEP,
            false,
        );
        assert_eq!(c.selection_text().as_deref(), Some("a日本b"));
    }

    #[test]
    fn option_click_moves_the_cursor_at_a_prompt() {
        let mut t = term_with(10, 4, b"out\r\n\x1b]133;A\x07$ echo hello");
        // Cursor after "hello" (line 2, col 2: "$ echo hel" + "lo"); col 7
        // of line 1 is the "h": five characters back.
        assert_eq!(t.cursor_moves_to(Point { line: 1, col: 7 }), Some(-5));
        assert_eq!(t.cursor_moves_to(Point { line: 2, col: 0 }), Some(-2));
        // Right of the last character: the cursor is already at the end.
        assert_eq!(t.cursor_moves_to(Point { line: 2, col: 9 }), Some(0));
        // Past the command's end: stops after its last character.
        assert_eq!(t.cursor_moves_to(Point { line: 3, col: 5 }), None);
        // Output above the prompt: not part of the command.
        assert_eq!(t.cursor_moves_to(Point { line: 0, col: 1 }), None);
        // A command running: no moving.
        Parser::new().advance(&mut t, b"\x1b]133;C\x07");
        assert_eq!(t.cursor_moves_to(Point { line: 1, col: 7 }), None);
        // No shell integration at all: never.
        let plain = term_with(10, 2, b"$ ls");
        assert_eq!(plain.cursor_moves_to(Point { line: 0, col: 0 }), None);
    }

    #[test]
    fn a_click_stays_within_the_command() {
        // "$ " is the prompt (133;B after it), "ls -la" is typed.
        let mut t = term_with(20, 3, b"\x1b]133;A\x07$ \x1b]133;B\x07ls -la");
        // On the prompt itself: to the command's start, not into "$ ".
        assert_eq!(t.cursor_moves_to(Point { line: 0, col: 0 }), Some(-6));
        // Past the end of the line: nowhere (the cursor is already there).
        assert_eq!(t.cursor_moves_to(Point { line: 0, col: 15 }), Some(0));
        Parser::new().advance(&mut t, b"\x1b[3D");
        // Cursor before "la": a click after "la" moves to the end.
        assert_eq!(t.cursor_moves_to(Point { line: 0, col: 15 }), Some(3));
        assert_eq!(t.cursor_moves_to(Point { line: 0, col: 2 }), Some(-3));
    }

    #[test]
    fn blank_lines_around_a_selection_are_not_copied() {
        let mut t = term_with(10, 6, b"\r\n  ab\r\ncd");
        t.select_all();
        // The indent of "  ab" stays; the empty rows before and after go.
        assert_eq!(t.selection_text().as_deref(), Some("  ab\ncd"));
        // Only blank cells selected: nothing to copy.
        t.selection = Some(Selection::new(
            Point { line: 4, col: 0 },
            Point { line: 5, col: 9 },
        ));
        assert_eq!(t.selection_text(), None);
    }

    #[test]
    fn option_drag_selects_a_rectangle() {
        let mut t = term_with(10, 3, b"abcdef\r\nghijkl\r\nmnopqr");
        t.selection = t.drag_selection(
            Point { line: 0, col: 1 },
            Point { line: 2, col: 4 },
            SelectBy::Cell,
            SEP,
            true,
        );
        assert_eq!(t.selection_text().as_deref(), Some("bcd\nhij\nnop"));
        assert!(t.is_selected(1, 2) && !t.is_selected(1, 5));
    }

    #[test]
    fn reflow_narrow_then_wide_round_trips() {
        let mut term = term_with(10, 3, b"abcdefgh\r\nxy");
        term.resize(4, 3);
        assert_eq!(term.lines_text(), ["abcd", "efgh", "xy"]);
        assert!(term.view_row(0).wrapped);
        term.resize(10, 3);
        assert_eq!(term.lines_text(), ["abcdefgh", "xy", ""]);
    }

    #[test]
    fn reflow_keeps_cursor_after_text() {
        let mut term = term_with(10, 3, b"hello");
        term.resize(3, 3);
        assert_eq!(term.lines_text(), ["hel", "lo", ""]);
        assert_eq!(term.cursor_on_screen(), Some((2, 1)));
        // Typing continues where the cursor is.
        Parser::new().advance(&mut term, b"!");
        assert_eq!(term.lines_text()[1], "lo!");
    }

    #[test]
    fn reflow_moves_overflow_into_scrollback() {
        let mut term = term_with(6, 2, b"abcdef\r\n$ ");
        term.resize(3, 2);
        // "abc" "def" "$" -> top row goes to scrollback, cursor stays visible.
        assert_eq!(term.scrollback_len(), 1);
        assert_eq!(term.lines_text(), ["abc", "def", "$"]);
        assert_eq!(term.cursor_on_screen(), Some((2, 1)));
    }

    #[test]
    fn reflow_wide_char_not_split() {
        let mut term = term_with(5, 2, "ab日".as_bytes());
        term.resize(3, 2);
        assert_eq!(term.lines_text(), ["ab", "日"]);
    }

    #[test]
    fn alt_screen_resize_does_not_reflow() {
        let mut term = term_with(6, 2, b"\x1b[?1049habcdef");
        term.resize(3, 2);
        assert_eq!(term.lines_text(), ["abc", ""]);
    }

    #[test]
    fn resize_shrink_keeps_cursor_line() {
        let mut term = term_with(5, 4, b"1\r\n2\r\n3\r\n4");
        term.resize(5, 2);
        assert_eq!(row_text(&term, 0), "3");
        assert_eq!(row_text(&term, 1), "4");
        term.resize(5, 4);
        assert_eq!(row_text(&term, 0), "1");
    }

    #[test]
    fn clear_keeps_cursor_line_at_top() {
        let mut term = term_with(5, 3, b"a\r\nb\r\n$ ");
        term.clear_screen_and_scrollback();
        assert_eq!(row_text(&term, 0), "$");
        assert_eq!(term.scrollback_len(), 0);
    }

    #[test]
    fn mouse_and_focus_modes() {
        let t = term_with(10, 3, b"\x1b[?1002h\x1b[?1006h\x1b[?1004h");
        assert_eq!(t.mouse_mode, MouseMode::Button);
        assert!(t.mouse_sgr && t.focus_events);
        let t = term_with(10, 3, b"\x1b[?1003h\x1b[?1003l");
        assert_eq!(t.mouse_mode, MouseMode::Off);
    }

    #[test]
    fn osc7_sets_cwd() {
        let t = term_with(10, 3, b"\x1b]7;file://mac/Users/me/My%20Dir\x07");
        assert_eq!(t.cwd.as_deref(), Some("/Users/me/My Dir"));
    }

    #[test]
    fn osc52_requests_clipboard_but_never_reads() {
        let t = term_with(10, 3, b"\x1b]52;c;aGVsbG8=\x07\x1b]52;c;?\x07");
        assert_eq!(t.requests, vec![Request::Clipboard("hello".into())]);
    }

    #[test]
    fn notifications_and_bell() {
        let t = term_with(
            10,
            3,
            b"\x1b]9;done\x07\x1b]9;4;1;50\x07\x1b]777;notify;T;B\x07\x07",
        );
        assert_eq!(
            t.requests,
            vec![
                Request::Notify(String::new(), "done".into()),
                Request::Notify("T".into(), "B".into()),
                Request::Bell,
            ]
        );
    }

    #[test]
    fn a_smaller_scrollback_drops_the_oldest_lines() {
        let mut t = Term::new(10, 2, 100);
        let mut p = crate::engine::parser::Parser::new();
        for i in 0..20 {
            p.advance(&mut t, format!("{i}\r\n").as_bytes());
        }
        let before = t.scrollback_len();
        t.set_scrollback_limit(5);
        assert_eq!(t.scrollback_len(), 5);
        assert!(before > 5);
        let h = String::from_utf8_lossy(&t.history()).into_owned();
        assert!(h.contains("14") && !h.contains("13\r"), "{h:?}");
    }

    #[test]
    fn a_program_takes_only_the_cmd_keys_it_names() {
        use crate::engine::keybind::{mods, parse_trigger};
        let takes = |t: &Term, s: &str| {
            let key = parse_trigger(s).unwrap();
            t.takes_key(key.mods, &[key])
        };
        let mut t = Term::new(10, 3, 100);
        let mut p = crate::engine::parser::Parser::new();
        assert!(!takes(&t, "super+c"));
        // What isn't a ⌘ key or a key at all is left out.
        p.advance(
            &mut t,
            b"\x1b]7502;super+c super+enter super+w junk ctrl+c\x1b\\",
        );
        let mut again = Term::new(10, 3, 100);
        crate::engine::parser::Parser::new().advance(&mut again, &t.snapshot());
        for t in [&t, &again] {
            assert!(takes(t, "super+c") && takes(t, "super+enter"));
            assert!(!takes(t, "super+p") && !takes(t, "super+alt+p"));
            assert!(!takes(t, "super+w"), "closing stays the window's");
            assert!(!takes(t, "ctrl+c"));
            assert!(t.takes_cmd_keys());
        }
        p.advance(&mut t, b"\x1b[?7502h");
        assert!(takes(&t, "super+p") && !takes(&t, "super+alt+p"));
        assert!(t.takes_key(mods::SUPER, &[]), "a key without a name");
        // A program that leaves, and one that was killed.
        p.advance(&mut t, b"\x1b[?7502l");
        assert!(!takes(&t, "super+c") && !t.takes_cmd_keys());
        p.advance(&mut t, b"\x1b]7502;super+c\x1b\\\x1b]133;A\x07");
        assert!(!takes(&t, "super+c"));
    }

    #[test]
    fn a_prompt_takes_cmd_keys_back_from_a_killed_program() {
        let mut t = Term::new(10, 3, 100);
        let mut p = crate::engine::parser::Parser::new();
        p.advance(&mut t, b"\x1b[?1049h\x1b[?7502h\x1b[?7503h\x1b[?7505h");
        assert!(t.takes_cmd_keys());
        assert!(t.pixel_wheel && t.app_screen);
        p.advance(&mut t, b"\x1b]133;A\x07");
        assert!(!t.takes_cmd_keys());
        assert!(!t.pixel_wheel && !t.app_screen);
    }

    #[test]
    fn prompt_marks_and_jumps() {
        // Three prompts, 2 rows each, on a 2-row screen: two in scrollback.
        let mut t = term_with(
            10,
            2,
            b"\x1b]133;A\x07$ a\r\nout\r\n\x1b]133;A\x07$ b\r\nout\r\n\x1b]133;A\x07$ c",
        );
        assert_eq!(t.prompt_lines(), vec![0, 2, 4]);
        assert!(t.jump_to_prompt(-1));
        assert_eq!(t.view_to_line(0), 2);
        assert!(t.jump_to_prompt(-1));
        assert_eq!(t.view_to_line(0), 0);
        assert!(!t.jump_to_prompt(-1));
        assert!(t.jump_to_prompt(1));
        assert_eq!(t.view_to_line(0), 2);
    }

    #[test]
    fn prompt_mark_survives_reflow() {
        let mut t = term_with(10, 4, b"x\r\n\x1b]133;A\x07$ abcdefghij");
        assert_eq!(t.prompt_lines(), vec![1]);
        t.resize(5, 4);
        assert_eq!(t.prompt_lines(), vec![1]);
    }

    /// What zsh 5.9 prints when the width of its window changes (recorded):
    /// it goes back to where the prompt began at the old width, erases
    /// everything below and draws the prompt and the typed text again.
    fn zsh_redraw(up: usize, line: &str) -> Vec<u8> {
        let up = "\x1b[A".repeat(up);
        format!("\r\r{up}\x1b[0m\x1b[27m\x1b[24m\x1b[J{line}").into_bytes()
    }

    fn all_text(t: &Term) -> Vec<String> {
        let mut rows = t.lines_text();
        while rows.last().is_some_and(|l| l.trim().is_empty()) {
            rows.pop();
        }
        rows.iter().map(|l| l.trim_end().to_string()).collect()
    }

    #[test]
    fn a_prompt_the_shell_draws_again_leaves_no_copy_after_a_resize() {
        let line = format!("{} % ls -la", "p".repeat(30));
        let mut t = term_with(
            60,
            8,
            b"\x1b]133;A;redraw=1\x07$ ls\r\n\x1b]133;C\x07out\r\n",
        );
        let mut p = Parser::new();
        p.advance(&mut t, format!("\x1b]133;A;redraw=1\x07{line}").as_bytes());
        // Narrower: the prompt takes two rows now.
        t.resize(20, 8);
        p.advance(&mut t, &zsh_redraw(0, &line));
        let wrapped = ["p".repeat(20), format!("{} % ls -la", "p".repeat(10))];
        assert_eq!(all_text(&t), ["$ ls", "out", &wrapped[0], &wrapped[1]]);
        // Wider again: one row, and the output above it is still there.
        t.resize(60, 8);
        p.advance(&mut t, &zsh_redraw(1, &line));
        assert_eq!(all_text(&t), ["$ ls", "out", &line]);
        // It is the same prompt: the marks are still right.
        assert_eq!(t.prompt_lines(), vec![0, 2]);
        assert_eq!(t.last_output().as_deref(), Some("out"));
        // Two widths before zsh looks: it still counts from the first one.
        t.resize(20, 8);
        t.resize(34, 8);
        p.advance(&mut t, &zsh_redraw(0, &line));
        assert_eq!(
            all_text(&t)[2..],
            [line[..34].to_string(), line[34..].to_string()]
        );
    }

    #[test]
    fn a_prompt_of_two_lines_stays_whole_after_a_resize() {
        let mut t = term_with(60, 6, b"out\r\n\x1b]133;A;redraw=1\x07first line\r\n> abc");
        let mut p = Parser::new();
        for (cols, up) in [(30, 1), (8, 1), (60, 2), (8, 1)] {
            t.resize(cols, 6);
            p.advance(&mut t, &zsh_redraw(up, "first line\r\n> abc"));
            let first: &[&str] = if cols == 8 {
                &["first li", "ne"]
            } else {
                &["first line"]
            };
            let rows = [&["out"], first, &["> abc"]].concat();
            assert_eq!(all_text(&t), rows, "{cols} columns");
        }
        // Also in a pane that gets lower at the same time.
        t.resize(20, 3);
        p.advance(&mut t, &zsh_redraw(2, "first line\r\n> abc"));
        assert_eq!(all_text(&t), ["out", "first line", "> abc"]);
        assert_eq!((t.cursor.y, t.scrollback_len()), (1, 1));
    }

    #[test]
    fn a_prompt_drawn_after_clearing_the_screen_is_known_too() {
        let line = "p".repeat(30);
        let mut t = term_with(
            60,
            4,
            b"\x1b]133;A;redraw=1\x07$ ls\r\n\x1b]133;C\x07out\r\n",
        );
        let mut p = Parser::new();
        p.advance(&mut t, format!("\x1b]133;A;redraw=1\x07{line}").as_bytes());
        // Ctrl-L: the prompt comes back at the top, without a new mark.
        p.advance(&mut t, format!("\x1b[H\x1b[2J{line}").as_bytes());
        t.resize(20, 4);
        p.advance(&mut t, &zsh_redraw(0, &line));
        assert_eq!(all_text(&t), ["p".repeat(20), "p".repeat(10)]);
        assert_eq!(t.last_output(), None, "its output was cleared");
        // What a window attached later is told.
        let mut copy = Term::new(20, 4, 100);
        Parser::new().advance(&mut copy, &t.snapshot());
        for t in [&mut t, &mut copy] {
            t.resize(60, 4);
            p.advance(t, &zsh_redraw(1, &line));
            assert_eq!(all_text(t), [line.as_str()]);
        }
    }

    #[test]
    fn other_text_is_wrapped_as_before_whatever_the_prompt_does() {
        // A shell that doesn't say it draws the prompt again: wrapped.
        let line = "p".repeat(30);
        let mut t = term_with(60, 4, format!("\x1b]133;A\x07{line}").as_bytes());
        t.resize(20, 4);
        assert_eq!(all_text(&t), ["p".repeat(20), "p".repeat(10)]);
        // A command runs: its output and the prompt above it wrap.
        let run = format!("\x1b]133;A;redraw=1\x07{line}\r\n\x1b]133;C\x07{line}");
        let mut t = term_with(60, 8, run.as_bytes());
        t.resize(20, 8);
        let (a, b) = ("p".repeat(20), "p".repeat(10));
        assert_eq!(all_text(&t), [&*a, &*b, &*a, &*b]);
    }

    #[test]
    fn clear_at_a_prompt_keeps_history_only_when_asked() {
        let run = |keep: bool, input: &[u8]| {
            let mut t = Term::new(10, 4, 100);
            t.clear_to_scrollback = keep;
            Parser::new().advance(&mut t, input);
            t
        };
        let at_prompt = b"out1\r\nout2\r\n\x1b]133;A\x07$ \x1b[H\x1b[2J";
        // Off (the default): ED 2 erases, nothing goes to the scrollback.
        let t = run(false, at_prompt);
        assert_eq!(t.scrollback_len(), 0);
        assert_eq!(row_text(&t, 0), "");
        // On: the rows up to the prompt move up into the scrollback.
        let t = run(true, at_prompt);
        assert_eq!(t.scrollback_len(), 3);
        assert_eq!(row_text(&t, 0), "", "the screen is clear");
        assert_eq!(t.line(0).cells[0].c, 'o');
        assert!(t.line(2).prompt, "the prompt mark moves with its row");
        // Not at a prompt (a program redrawing): erased as before.
        let t = run(true, b"\x1b]133;A\x07$ top\r\nframe\x1b[H\x1b[2J");
        assert_eq!(t.scrollback_len(), 0);
    }

    #[test]
    fn history_rebuilds_text_colors_and_prompts_without_modes() {
        let t = term_with(
            10,
            4,
            b"\x1b]133;A\x07$ ls\r\n\x1b[31mred\x1b[0m\r\nlong line wraps\x1b[?1049h\x1b[?25l",
        );
        let h = t.history();
        let mut back = Term::new(20, 6, 100);
        Parser::new().advance(&mut back, &h);
        assert_eq!(row_text(&back, 0), "$ ls");
        assert_eq!(row_text(&back, 1), "red");
        assert_eq!(back.view_row(1).cells[0].fg, Color::Indexed(1));
        assert_eq!(
            row_text(&back, 2),
            "long line wraps",
            "rejoined at a new width"
        );
        assert_eq!(back.prompt_lines(), vec![0]);
        assert!(back.cursor_visible, "modes aren't part of it");
        assert!(!back.alt_active);
        assert_eq!(back.cursor.y, 3, "the new shell starts on a fresh line");
        assert!(Term::new(5, 3, 10).history().is_empty());
    }

    #[test]
    fn snapshot_keeps_images_and_where_they_are() {
        let img = base64_encode(&[1, 2, 3]);
        let mut t = term_with(10, 3, b"a\r\n  ");
        t.set_cell_px((10, 20));
        Parser::new().advance(
            &mut t,
            format!("\x1b_Ga=T,f=24,s=1,v=1,i=5,q=2;{img}\x1b\\\r\nb\r\nc\r\nd").as_bytes(),
        );
        assert_eq!(t.scrollback_len(), 2);
        let p = t.graphics.placements[0];
        assert_eq!((p.line, p.col), (1, 2));
        let mut back = Term::new(10, 3, 100);
        back.set_cell_px((10, 20));
        Parser::new().advance(&mut back, &t.snapshot());
        assert!(back.responses.is_empty(), "quiet");
        assert_eq!(back.graphics.images[&5].pixels()[0], 0xff010203);
        let q = back.graphics.placements[0];
        assert_eq!((q.line, q.col), (1, 2), "in the scrollback, same cell");
        assert_eq!(back.screen_text(), t.screen_text());
    }

    #[test]
    fn images_move_with_reflowed_text() {
        let img = base64_encode(&[1, 2, 3]);
        let mut t = term_with(10, 4, b"");
        t.set_cell_px((10, 20));
        // An image after 8 characters of a 10-column line.
        let input = format!("abcdefgh\x1b_Ga=T,f=24,s=1,v=1,i=1,C=1,q=2;{img}\x1b\\");
        Parser::new().advance(&mut t, input.as_bytes());
        assert_eq!(t.graphics.placements[0].col, 8);
        // At 5 columns, offset 8 is row 1, column 3.
        t.resize(5, 4);
        let p = t.graphics.placements[0];
        assert_eq!((p.line, p.col), (1, 3));
        t.resize(10, 4);
        let p = t.graphics.placements[0];
        assert_eq!((p.line, p.col), (0, 8));
    }

    #[test]
    fn grapheme_clusters_share_a_cell() {
        // e + combining acute: one column.
        let t = term_with(10, 2, "e\u{301}x".as_bytes());
        assert_eq!(row_text(&t, 0), "e\u{301}x");
        assert_eq!(t.cursor.x, 2);
        // A ZWJ sequence and a flag: two columns each.
        let t = term_with(10, 2, "👩\u{200D}💻🇺🇸|".as_bytes());
        assert_eq!(row_text(&t, 0), "👩\u{200D}💻🇺🇸|");
        assert_eq!(t.cursor.x, 5);
        assert_eq!(t.screen[0].cells[4].c, '|');
        // Two flags in a row stay two flags.
        let t = term_with(10, 2, "🇺🇸🇩🇪".as_bytes());
        assert_eq!(t.cursor.x, 4);
        // U+FE0F widens a narrow symbol to two columns.
        let t = term_with(10, 2, "❤\u{FE0F}x".as_bytes());
        assert_eq!(t.screen[0].cells[2].c, 'x');
        assert_ne!(t.screen[0].cells[1].flags & flags::WIDE_SPACER, 0);
        // A skin tone joins its emoji.
        let t = term_with(10, 2, "👍\u{1F3FD}.".as_bytes());
        assert_eq!(t.cursor.x, 3);
        // Selection copies the whole cluster; reflow keeps it.
        let mut t = term_with(4, 2, "ab👩\u{200D}💻".as_bytes());
        t.resize(2, 3);
        assert!(t.lines_text().concat().contains("👩\u{200D}💻"));
        // A mark with nothing before it is dropped.
        let t = term_with(10, 2, "\u{301}a".as_bytes());
        assert_eq!(row_text(&t, 0), "a");
    }

    #[test]
    fn screen_text_drops_trailing_blank_rows() {
        let t = term_with(10, 4, b"one\r\ntwo");
        assert_eq!(t.screen_text(), "one\ntwo\n");
    }

    #[test]
    fn base64_decodes() {
        assert_eq!(base64_decode("aGk=").unwrap(), b"hi");
        assert!(base64_decode("@@").is_none());
    }

    #[test]
    fn adjust_selection_moves_head() {
        let mut t = term_with(5, 3, b"abcde\r\nfghij");
        assert!(!t.adjust_selection(Adjust::Right));
        let p = Point { line: 0, col: 4 };
        t.selection = Some(Selection::new(p, p));
        t.adjust_selection(Adjust::Right);
        assert_eq!(t.selection.unwrap().head, Point { line: 1, col: 0 });
        t.adjust_selection(Adjust::Left);
        t.adjust_selection(Adjust::BeginningOfLine);
        assert_eq!(t.selection.unwrap().head, Point { line: 0, col: 0 });
        t.adjust_selection(Adjust::End);
        assert_eq!(t.selection.unwrap().head, Point { line: 2, col: 4 });
    }

    #[test]
    fn cursor_blink_from_app() {
        let t = term_with(10, 3, b"\x1b[2 q");
        assert_eq!(t.cursor_blink, Some(false));
        assert_eq!(t.cursor_shape, Some(CursorShape::Block));
        let t = term_with(10, 3, b"\x1b[5 q");
        assert_eq!(t.cursor_blink, Some(true));
        let t = term_with(10, 3, b"\x1b[5 q\x1b[0 q");
        assert_eq!(t.cursor_blink, None);
    }

    #[test]
    fn kitty_keyboard_stack() {
        let mut t = term_with(10, 3, b"\x1b[>1u");
        assert_eq!(t.kitty_flags(), 1);
        Parser::new().advance(&mut t, b"\x1b[=8;2u\x1b[?u");
        assert_eq!(t.kitty_flags(), 9);
        assert_eq!(t.responses, b"\x1b[?9u");
        // The alt screen has its own stack.
        Parser::new().advance(&mut t, b"\x1b[?1049h");
        assert_eq!(t.kitty_flags(), 0);
        Parser::new().advance(&mut t, b"\x1b[?1049l\x1b[<u");
        assert_eq!(t.kitty_flags(), 0);
    }

    /// A snapshot rebuilds the same text, colors, wraps, cursor and modes
    /// in a fresh terminal.
    /// How far a click at the start of the cursor's row moves the cursor.
    fn to_the_start(t: &Term) -> Option<isize> {
        t.cursor_moves_to(Point {
            line: t.scrollback_len() + t.cursor.y,
            col: 0,
        })
    }

    #[test]
    fn typing_starts_where_it_did_when_the_text_above_is_cleared() {
        let typed = b"a\r\nb\r\nc\r\nd\r\n\x1b]133;A\x07$ \x1b]133;B\x07ls -l";
        let mut t = term_with(20, 4, typed);
        assert!(t.scrollback_len() > 0);
        assert_eq!(to_the_start(&t), Some(-5));
        Parser::new().advance(&mut t, b"\x1b[3J");
        assert_eq!(t.scrollback_len(), 0);
        assert_eq!(to_the_start(&t), Some(-5), "ED 3");
        let mut t = term_with(20, 4, typed);
        t.clear_screen_and_scrollback();
        assert_eq!(to_the_start(&t), Some(-5), "clear_screen");
    }

    #[test]
    fn a_snapshot_knows_whether_a_command_runs() {
        let again = |t: &Term| {
            let mut back = Term::new(20, 4, 100);
            Parser::new().advance(&mut back, &t.snapshot());
            back
        };
        let prompt = "\x1b]133;A\x07$ \x1b]133;B\x07";
        let run = format!("{prompt}make\r\n\x1b]133;C\x07one\r\ntwo\r\n");
        let t = term_with(20, 4, run.as_bytes());
        let back = again(&t);
        assert!(!t.at_input && !back.at_input);
        assert_eq!(back.last_command(), t.last_command());
        assert_eq!(back.screen_text(), t.screen_text());

        // Back at the prompt, with nothing typed and with something.
        for typed in ["", "ls -l"] {
            let t = term_with(20, 4, format!("{run}{prompt}{typed}").as_bytes());
            let back = again(&t);
            assert!(t.at_input && back.at_input);
            assert_eq!(back.last_output().as_deref(), Some("one\ntwo"));
            assert_eq!(to_the_start(&back), to_the_start(&t));
            assert_eq!(to_the_start(&back), Some(-(typed.len() as isize)));
            assert_eq!((back.cursor.x, back.cursor.y), (t.cursor.x, t.cursor.y));
        }
    }

    #[test]
    fn snapshot_round_trip() {
        let mut a = Term::new(10, 3, 100);
        Parser::new().advance(
            &mut a,
            b"\x1b]133;A\x1b\\one\r\n\x1b[1;31mred\x1b[0m \x1b[38;2;1;2;3mrgb\x1b[0m\r\n\
              wrapped-long-line\r\nfour\r\nfive\x1b[?2004h\x1b[?1h\x1b]2;title\x07\x1b[2;3H\x1b[4m",
        );
        let mut b = Term::new(10, 3, 100);
        Parser::new().advance(&mut b, &a.snapshot());
        assert_eq!(b.lines_text(), a.lines_text());
        assert_eq!(b.scrollback_len(), a.scrollback_len());
        for l in 0..a.total_lines() {
            assert_eq!(b.line(l).cells, a.line(l).cells, "line {l}");
            assert_eq!(b.line(l).wrapped, a.line(l).wrapped, "line {l}");
            assert_eq!(b.line(l).prompt, a.line(l).prompt, "line {l}");
        }
        assert_eq!((b.cursor.x, b.cursor.y), (a.cursor.x, a.cursor.y));
        assert_eq!(b.cursor.template, a.cursor.template);
        assert!(b.bracketed_paste && b.app_cursor);
        assert_eq!(b.title, "title");
    }

    #[test]
    fn snapshot_keeps_alt_screen() {
        let mut a = Term::new(8, 2, 100);
        Parser::new().advance(&mut a, b"main\x1b[?1049hvim\x1b[?1000h");
        let mut b = Term::new(8, 2, 100);
        Parser::new().advance(&mut b, &a.snapshot());
        assert!(b.alt_active());
        assert_eq!(b.screen_text(), a.screen_text());
        assert_eq!(b.mouse_mode, MouseMode::Normal);
        Parser::new().advance(&mut b, b"\x1b[?1049l");
        assert!(b.screen_text().starts_with("main"));
    }

    #[test]
    fn input_is_empty_only_at_a_fresh_prompt() {
        let mut t = term_with(20, 3, b"\x1b]133;A\x07$ \x1b]133;B\x07");
        assert!(t.input_empty());
        Parser::new().advance(&mut t, b"ls");
        assert!(!t.input_empty());
        let plain = term_with(20, 3, b"$ ");
        assert!(!plain.input_empty(), "no marks: can't tell");
    }

    #[test]
    fn input_is_never_empty_on_the_alternate_screen() {
        let t = term_with(20, 3, b"\x1b[?1049h\x1b]133;A\x07$ \x1b]133;B\x07");
        assert!(!t.input_empty());
    }

    #[test]
    fn recent_text_limits_only_the_primary_screen() {
        let mut t = term_with(20, 3, b"one\r\ntwo\r\nthree\r\nfour");
        assert_eq!(t.recent_text(2), "three\nfour\n");
        Parser::new().advance(&mut t, b"\x1b[?1049h\x1b[Htop\r\nmiddle\r\nbottom");
        assert_eq!(t.recent_text(2), "top\nmiddle\nbottom\n");
    }

    #[test]
    fn last_output_survives_reflow() {
        let mut t = term_with(
            20,
            8,
            b"\x1b]133;A\x07$ ls\r\n\x1b]133;C\x07first.txt\r\nsecond.txt\r\n\x1b]133;A\x07$ ",
        );
        t.resize(6, 8);
        assert_eq!(t.last_output().as_deref(), Some("first.txt\nsecond.txt"));
    }

    #[test]
    fn last_output_is_none_after_the_screen_is_cleared_at_a_prompt() {
        // Two commands scroll the first prompts into the scrollback, then
        // Ctrl-L (ED 2) clears the screen and the shell redraws its prompt
        // without a new mark: the marks left are stale.
        let mut t = term_with(
            20,
            2,
            b"\x1b]133;A\x07$ a\r\n\x1b]133;C\x07old\r\n\x1b]133;A\x07$ b\r\n\x1b]133;C\x07new\r\n\x1b]133;A\x07$ ",
        );
        assert_eq!(t.last_output().as_deref(), Some("new"));
        Parser::new().advance(&mut t, b"\x1b[H\x1b[2J$ ");
        assert_eq!(t.last_output(), None);
        // The next command and prompt bring it back.
        Parser::new().advance(&mut t, b"c\r\n\x1b]133;C\x07fresh\r\n\x1b]133;A\x07$ ");
        assert_eq!(t.last_output().as_deref(), Some("fresh"));
    }

    #[test]
    fn last_output_is_between_the_command_start_and_the_prompt() {
        let t = term_with(
            20,
            8,
            b"\x1b]133;A\x07$ ls\r\n\x1b]133;C\x07a.rs\r\nb.rs\r\n\r\n\x1b]133;A\x07$ ",
        );
        assert_eq!(t.last_output().as_deref(), Some("a.rs\nb.rs"));
        // At a prompt with no command run yet: nothing.
        let fresh = term_with(20, 4, b"\x1b]133;A\x07$ ");
        assert_eq!(fresh.last_output(), None);
        // A command with no output: nothing either (not the line before).
        let quiet = term_with(
            20,
            8,
            b"\x1b]133;A\x07$ ls\r\n\x1b]133;C\x07x\r\n\x1b]133;A\x07$ true\r\n\x1b]133;C\x07\x1b]133;A\x07$ ",
        );
        assert_eq!(quiet.last_output(), None);
    }

    #[test]
    fn the_last_command_comes_with_the_line_it_was_typed_in() {
        let ran = b"\x1b]133;A\x07$ ls\r\n\x1b]133;C\x07a.rs\r\n\x1b]133;A\x07$ make\r\n\x1b]133;C\x07cc a.c\r\nerror: x\r\n";
        let mut t = term_with(20, 6, ran);
        // It runs: what it has printed so far.
        assert_eq!(
            t.last_command().as_deref(),
            Some("$ make\ncc a.c\nerror: x")
        );
        assert_eq!(t.last_output().as_deref(), Some("a.rs"), "the finished one");
        assert_eq!(t.row_in_mind(), 5, "the cursor's");
        let at = |line: usize, col: usize| Point { line, col };
        t.selection = Some(Selection {
            anchor: at(4, 3),
            head: at(1, 0),
            block: false,
        });
        assert_eq!(t.row_in_mind(), 4, "the end of the selection");
        t.selection = None;
        // Done; what is being typed now doesn't belong to it.
        Parser::new().advance(&mut t, b"\r\n\x1b]133;A\x07$ git sta");
        assert_eq!(
            t.last_command().as_deref(),
            Some("$ make\ncc a.c\nerror: x")
        );
        // A command that printed nothing is still the last one.
        Parser::new().advance(&mut t, b"\r\n\x1b]133;C\x07\x1b]133;A\x07$ ");
        assert_eq!(t.last_command().as_deref(), Some("$ git sta"));
        // Nothing has run, or a full-screen program is in front.
        assert_eq!(term_with(20, 4, b"\x1b]133;A\x07$ ").last_command(), None);
        assert_eq!(term_with(20, 4, b"no marks").last_command(), None);
        Parser::new().advance(&mut t, b"\x1b[?1049hvim");
        assert_eq!(t.last_command(), None);
    }

    #[test]
    fn status_and_prompt_requests() {
        let mut t = Term::new(20, 3, 10);
        Parser::new().advance(
            &mut t,
            b"\x1b]7501;state=working:app=x\x1b\\\x1b]133;A\x07\x1b]7501;?\x07",
        );
        assert!(matches!(&t.requests[0], Request::Status(r) if r.state == "working"));
        assert_eq!(t.requests[1], Request::Prompt);
        assert!(String::from_utf8_lossy(&t.responses).starts_with("\x1b]7501;?:states="));
    }
}
