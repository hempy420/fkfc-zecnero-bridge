//! FKFC: the full-screen text interface, when the bridge is started in a
//! terminal. Redrawn twice a second.
//!
//! Keys: `S` settings, `L` log, `Esc` back, `Q` quit (asks first). In the
//! settings: Up/Down choose, Enter changes (on/off flips, others ask for a
//! value), `W` writes the config file.

use std::io::{self, Stdout, Write};
use std::sync::Arc;
use std::time::Duration;

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::style::{Attribute, Color, Print, ResetColor, SetAttribute, SetForegroundColor};
use crossterm::terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::{execute, queue};

use crate::devfee::DevFee;
use crate::display::{self, Line, Style};
use crate::live::{Live, Settings};
use crate::logbuf::LogSink;
use crate::stats::Stats;

/// What the screen needs.
#[derive(Clone, Debug)]
pub struct Context {
    /// Figures.
    pub stats: Arc<Stats>,
    /// Settings.
    pub live: Arc<Live>,
    /// Log lines.
    pub logs: LogSink,
    /// The fee in force.
    pub dev_fee: Arc<DevFee>,
    /// Version to show.
    pub version: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Importance {
    Earnings,
    Work,
    Display,
}

/// One row of the settings page.
struct Item {
    key: &'static str,
    help: &'static str,
    importance: Importance,
    restart: bool,
    get: fn(&Settings) -> String,
    /// Sets from typed text, or flips a switch when `None`.
    set: fn(&mut Settings, Option<&str>) -> Result<(), String>,
}

fn parse_u64(text: Option<&str>) -> Result<u64, String> {
    text.unwrap_or("")
        .trim()
        .replace('_', "")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v as u64)
        .ok_or_else(|| "enter a number".to_string())
}

fn parse_f64(text: Option<&str>) -> Result<f64, String> {
    text.unwrap_or("")
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or_else(|| "enter a number".to_string())
}

fn on_off(value: bool) -> String {
    if value { "on" } else { "off" }.to_string()
}

const ITEMS: [Item; 10] = [
    Item {
        key: "var_diff",
        help: "Auto-tune: each connection's share difficulty follows its hashrate, so every rig sends about the same number of shares.",
        importance: Importance::Work,
        restart: false,
        get: |s| on_off(s.var_diff),
        set: |s, _| {
            s.var_diff = !s.var_diff;
            Ok(())
        },
    },
    Item {
        key: "shares_per_minute",
        help: "How many shares a minute auto-tune aims for, per connection. More = smoother hashrate readings, more checking work.",
        importance: Importance::Work,
        restart: false,
        get: |s| format!("{}", s.shares_per_minute),
        set: |s, t| {
            let v = parse_f64(t)?;
            if !(0.1..=600.0).contains(&v) {
                return Err("between 0.1 and 600".into());
            }
            s.shares_per_minute = v;
            Ok(())
        },
    },
    Item {
        key: "start_share_difficulty",
        help: "The difficulty a new rig starts at. Reconnecting rigs start at their last one.",
        importance: Importance::Work,
        restart: false,
        get: |s| s.start_share_difficulty.to_string(),
        set: |s, t| {
            s.start_share_difficulty = parse_u64(t)?.max(1);
            Ok(())
        },
    },
    Item {
        key: "min_share_difficulty",
        help: "The lowest difficulty auto-tune goes to.",
        importance: Importance::Work,
        restart: false,
        get: |s| s.min_share_difficulty.to_string(),
        set: |s, t| {
            s.min_share_difficulty = parse_u64(t)?.max(1);
            Ok(())
        },
    },
    Item {
        key: "share_difficulty",
        help: "A fixed share difficulty for every rig, instead of auto-tune. 0 = off.",
        importance: Importance::Work,
        restart: false,
        get: |s| s.share_difficulty.map_or("off".to_string(), |d| d.to_string()),
        set: |s, t| {
            let v = parse_u64(t)?;
            s.share_difficulty = (v > 0).then_some(v);
            Ok(())
        },
    },
    Item {
        key: "solo_difficulty",
        help: "Give rigs the network target, so they send only blocks. Same earnings; hashrate readings are lost.",
        importance: Importance::Work,
        restart: false,
        get: |s| on_off(s.solo_difficulty),
        set: |s, _| {
            s.solo_difficulty = !s.solo_difficulty;
            Ok(())
        },
    },
    Item {
        key: "dev_fee_percent",
        help: "Developer fee, percent of the miner's block reward (0 = off). Paid only when a block is found.",
        importance: Importance::Earnings,
        restart: true,
        get: |s| format!("{}", s.dev_fee_percent),
        set: |s, t| {
            let v = parse_f64(t)?;
            if v > crate::devfee::MAX_DEV_FEE_PERCENT {
                return Err(format!("at most {}", crate::devfee::MAX_DEV_FEE_PERCENT));
            }
            s.dev_fee_percent = v;
            Ok(())
        },
    },
    Item {
        key: "rolling_stats",
        help: "Share counts in the table cover the last 24 hours instead of since the start.",
        importance: Importance::Display,
        restart: false,
        get: |s| on_off(s.rolling_stats),
        set: |s, _| {
            s.rolling_stats = !s.rolling_stats;
            Ok(())
        },
    },
    Item {
        key: "remove_disconnected",
        help: "Drop a rig from the table as soon as it disconnects (otherwise it stays a day, dimmed).",
        importance: Importance::Display,
        restart: false,
        get: |s| on_off(s.remove_disconnected),
        set: |s, _| {
            s.remove_disconnected = !s.remove_disconnected;
            Ok(())
        },
    },
    Item {
        key: "color",
        help: "Colours on the screen.",
        importance: Importance::Display,
        restart: false,
        get: |s| on_off(s.color),
        set: |s, _| {
            s.color = !s.color;
            Ok(())
        },
    },
];

#[derive(Clone, Debug, PartialEq)]
enum Page {
    Main,
    Log { scroll: usize },
    Settings { selected: usize, editing: Option<String> },
    Quit,
}

/// Restores the terminal however the screen ends.
struct Guard(Stdout);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = execute!(self.0, Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

/// Runs the screen until the operator quits; then sends on `quit`.
pub fn run(context: Context, quit: tokio::sync::oneshot::Sender<()>) {
    if let Err(error) = run_inner(&context) {
        context.logs.set_stdout(true);
        tracing::error!(%error, "the screen stopped; carrying on without it");
        // Keep running headless rather than stopping the bridge.
        return;
    }
    let _ = quit.send(());
}

fn run_inner(context: &Context) -> io::Result<()> {
    terminal::enable_raw_mode()?;
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, Hide)?;
    let mut guard = Guard(io::stdout());
    context.logs.set_stdout(false);

    let mut page = Page::Main;
    let mut message = String::new();

    loop {
        draw(&mut guard.0, context, &page, &message)?;

        if !event::poll(Duration::from_millis(500))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            page = Page::Quit;
            continue;
        }

        match &mut page {
            Page::Quit => {
                if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    drop(guard);
                    context.logs.set_stdout(true);
                    return Ok(());
                }
                page = Page::Main;
            }
            Page::Settings { selected, editing: Some(text) } => match key.code {
                KeyCode::Enter => {
                    let item = &ITEMS[*selected];
                    let mut result = Ok(());
                    context.live.update(|s| result = (item.set)(s, Some(text.as_str())));
                    message = match result {
                        Ok(()) => changed(item),
                        Err(e) => format!("{}: {e}", item.key),
                    };
                    let selected = *selected;
                    page = Page::Settings { selected, editing: None };
                }
                KeyCode::Esc => {
                    let selected = *selected;
                    page = Page::Settings { selected, editing: None };
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) if text.len() < 32 => text.push(c),
                _ => {}
            },
            Page::Settings { selected, editing: None } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(ITEMS.len() - 1),
                KeyCode::Enter => {
                    let item = &ITEMS[*selected];
                    if is_switch(item) {
                        let mut result = Ok(());
                        context.live.update(|s| result = (item.set)(s, None));
                        message = match result {
                            Ok(()) => changed(item),
                            Err(e) => e,
                        };
                    } else {
                        let selected = *selected;
                        page = Page::Settings { selected, editing: Some(String::new()) };
                    }
                }
                KeyCode::Char('w') | KeyCode::Char('W') => {
                    message = match context.live.save() {
                        Ok(path) => format!("written to {}", path.display()),
                        Err(e) => e,
                    };
                }
                KeyCode::Esc => page = Page::Main,
                KeyCode::Char('q') | KeyCode::Char('Q') => page = Page::Quit,
                KeyCode::Char('l') | KeyCode::Char('L') => page = Page::Log { scroll: 0 },
                _ => {}
            },
            Page::Log { scroll } => match key.code {
                KeyCode::Up => *scroll += 1,
                KeyCode::Down => *scroll = scroll.saturating_sub(1),
                KeyCode::PageUp => *scroll += 20,
                KeyCode::PageDown => *scroll = scroll.saturating_sub(20),
                KeyCode::Esc => page = Page::Main,
                KeyCode::Char('s') | KeyCode::Char('S') => page = Page::Settings { selected: 0, editing: None },
                KeyCode::Char('q') | KeyCode::Char('Q') => page = Page::Quit,
                _ => {}
            },
            Page::Main => match key.code {
                KeyCode::Char('s') | KeyCode::Char('S') => {
                    message.clear();
                    page = Page::Settings { selected: 0, editing: None };
                }
                KeyCode::Char('l') | KeyCode::Char('L') => page = Page::Log { scroll: 0 },
                KeyCode::Char('q') | KeyCode::Char('Q') => page = Page::Quit,
                _ => {}
            },
        }
    }
}

/// Whether Enter flips the setting rather than asking for a value.
fn is_switch(item: &Item) -> bool {
    matches!(
        item.key,
        "var_diff" | "solo_difficulty" | "rolling_stats" | "remove_disconnected" | "color"
    )
}

fn changed(item: &Item) -> String {
    if item.restart {
        format!("{} changed: applies after a restart (W to save it)", item.key)
    } else {
        format!("{} changed (W to save it)", item.key)
    }
}

fn color_of(style: Style) -> Option<Color> {
    match style {
        Style::Normal | Style::Bold => None,
        Style::Good => Some(Color::Green),
        Style::Warn => Some(Color::Yellow),
        Style::Bad => Some(Color::Red),
        Style::Dim => Some(Color::DarkGrey),
    }
}

fn put(out: &mut Stdout, row: u16, line: &Line, width: usize, color: bool) -> io::Result<()> {
    queue!(out, MoveTo(0, row), Clear(ClearType::CurrentLine))?;
    let mut used = 0;
    for (style, text) in line {
        let room = width.saturating_sub(used);
        if room == 0 {
            break;
        }
        let text: String = text.chars().take(room).collect();
        used += text.chars().count();
        if color {
            if let Some(c) = color_of(*style) {
                queue!(out, SetForegroundColor(c))?;
            }
            if *style == Style::Bold {
                queue!(out, SetAttribute(Attribute::Bold))?;
            }
        }
        queue!(out, Print(text))?;
        if color {
            queue!(out, ResetColor, SetAttribute(Attribute::Reset))?;
        }
    }
    Ok(())
}

fn draw(out: &mut Stdout, context: &Context, page: &Page, message: &str) -> io::Result<()> {
    let (cols, rows) = terminal::size().unwrap_or((120, 40));
    let width = cols as usize;
    let settings = context.live.get();
    let color = settings.color;
    let mut lines: Vec<Line> = Vec::new();

    match page {
        Page::Main | Page::Quit => {
            let snap = context.stats.snapshot(settings.rolling_stats, settings.remove_disconnected);
            lines.extend(display::summary(&snap, &settings, context.dev_fee.percent(), context.version));
            lines.push(Vec::new());
            lines.extend(display::table(&snap, width));
        }
        Page::Log { scroll } => {
            lines.push(vec![(Style::Bold, "Log (Up/Down/PgUp/PgDn scroll, Esc back)".to_string())]);
            let all = context.logs.lines();
            let room = (rows as usize).saturating_sub(3);
            let end = all.len().saturating_sub(*scroll);
            let start = end.saturating_sub(room);
            for line in &all[start..end] {
                lines.push(vec![(Style::Normal, line.clone())]);
            }
        }
        Page::Settings { selected, editing } => {
            lines.push(vec![(
                Style::Bold,
                "Settings (Up/Down choose, Enter change, W write the config file, Esc back)".to_string(),
            )]);
            lines.push(vec![(
                Style::Dim,
                "How much it matters: red = what you earn, yellow = the bridge's work, green = display only".to_string(),
            )]);
            lines.push(Vec::new());
            for (i, item) in ITEMS.iter().enumerate() {
                let marker = if i == *selected { "> " } else { "  " };
                let importance = match item.importance {
                    Importance::Earnings => Style::Bad,
                    Importance::Work => Style::Warn,
                    Importance::Display => Style::Good,
                };
                let value = match editing {
                    Some(text) if i == *selected => format!("{text}_"),
                    _ => (item.get)(&settings),
                };
                lines.push(vec![
                    (Style::Bold, format!("{marker}{:<24}", item.key)),
                    (importance, format!("{value:<12}")),
                    (Style::Dim, if item.restart { " (needs restart) " } else { " " }.to_string()),
                ]);
                if i == *selected {
                    lines.push(vec![(Style::Normal, format!("    {}", item.help))]);
                }
            }
        }
    }

    let footer: Line = match page {
        Page::Quit => vec![(Style::Warn, "Quit the bridge? Y = yes, any other key = carry on".to_string())],
        _ if !message.is_empty() => vec![(Style::Normal, message.to_string())],
        _ => vec![(Style::Dim, "S settings | L log | Q quit".to_string())],
    };

    let body_rows = (rows as usize).saturating_sub(1);
    for row in 0..body_rows {
        let line = lines.get(row).cloned().unwrap_or_default();
        put(out, row as u16, &line, width, color)?;
    }
    put(out, rows.saturating_sub(1), &footer, width, color)?;
    out.flush()
}
