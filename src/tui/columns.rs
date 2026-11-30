//! The columns of each tab's list. Each is defined once, and both the
//! header row and every row under it are placed and drawn from that
//! definition, so they line up.

use ratatui::layout::{Alignment, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::model::{Action, AgentStatus, Bytes, Item, Snapshot, What};
use crate::show::{self, dur};
use crate::tab::Tab;
use crate::title::{Parts, Role, title_parts};

use super::theme::Theme;

/// What a column holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell {
    /// The chosen action in brackets.
    Action,
    Title,
    /// A session's status and idle time.
    State,
    Age,
    Ports,
    Procs,
    Memory,
    /// The footprint as a bar, against the largest row of the list.
    Bar,
}

pub struct Column {
    pub title: &'static str,
    pub cell: Cell,
    /// `None` for the title, which takes the width the others leave.
    pub width: Option<u16>,
    pub align: Alignment,
    /// Spaces before the column, after the one to its left.
    pub gap: u16,
    /// Optional columns go on a narrow terminal, the lowest first.
    pub drop: Option<u8>,
}

const fn column(title: &'static str, cell: Cell, width: u16, align: Alignment) -> Column {
    Column {
        title,
        cell,
        width: Some(width),
        align,
        gap: 2,
        drop: None,
    }
}

const fn title(title: &'static str) -> Column {
    Column {
        width: None,
        ..column(title, Cell::Title, 0, Alignment::Left)
    }
}

const fn optional(column: Column, rank: u8) -> Column {
    Column {
        drop: Some(rank),
        ..column
    }
}

/// `[hibernate]`, the longest action in brackets.
const ACTION: Column = Column {
    gap: 0,
    ..column("action", Cell::Action, 11, Alignment::Left)
};
const STATE: Column = optional(column("state", Cell::State, 8, Alignment::Left), 2);
const AGE: Column = optional(column("age", Cell::Age, 4, Alignment::Right), 3);
const PORTS: Column = optional(column("ports", Cell::Ports, 12, Alignment::Left), 2);
const PROCS: Column = optional(column("processes", Cell::Procs, 9, Alignment::Right), 2);
const MEMORY: Column = column("memory", Cell::Memory, 6, Alignment::Right);
/// Bars go before any other column.
const BAR: Column = Column {
    gap: 1,
    ..optional(column("", Cell::Bar, 8, Alignment::Left), 1)
};
/// The title column keeps at least this much before others are dropped.
const TITLE_MIN: u16 = 16;

const SESSIONS: [Column; 5] = [
    ACTION,
    Column {
        gap: 1,
        ..title("title")
    },
    STATE,
    MEMORY,
    BAR,
];
const DEV: [Column; 6] = [
    ACTION,
    Column {
        gap: 1,
        ..title("what")
    },
    AGE,
    PORTS,
    MEMORY,
    BAR,
];
const APPS: [Column; 5] = [
    ACTION,
    Column {
        gap: 1,
        ..title("app")
    },
    PROCS,
    MEMORY,
    BAR,
];
const SYSTEM: [Column; 4] = [
    Column {
        gap: 0,
        ..title("name")
    },
    PROCS,
    MEMORY,
    BAR,
];

/// The columns of `tab`'s list, left to right.
pub const fn columns(tab: Tab) -> &'static [Column] {
    match tab {
        Tab::Sessions => &SESSIONS,
        Tab::Dev => &DEV,
        Tab::Apps => &APPS,
        Tab::System => &SYSTEM,
    }
}

/// A column with where it sits on a line.
pub struct Placed {
    pub column: &'static Column,
    pub x: u16,
    pub width: u16,
}

/// `tab`'s columns across `area`, one space in from each side, without
/// the optional ones the title column needs the room of.
pub fn place(tab: Tab, area: Rect) -> Vec<Placed> {
    let room = area.width.saturating_sub(2);
    let mut kept: Vec<&'static Column> = columns(tab).iter().collect();
    let fixed = |kept: &[&Column]| -> u16 {
        kept.iter()
            .enumerate()
            .map(|(at, c)| c.width.unwrap_or(0) + if at == 0 { 0 } else { c.gap })
            .sum()
    };
    while room.saturating_sub(fixed(&kept)) < TITLE_MIN {
        let Some(at) = (0..kept.len())
            .rev()
            .filter(|&at| kept[at].drop.is_some())
            .min_by_key(|&at| kept[at].drop)
        else {
            break;
        };
        kept.remove(at);
    }
    let fill = room.saturating_sub(fixed(&kept));
    let mut x = area.x + 1;
    let mut placed = Vec::new();
    for (at, column) in kept.into_iter().enumerate() {
        if at > 0 {
            x = x.saturating_add(column.gap);
        }
        let width = column.width.unwrap_or(fill);
        placed.push(Placed { column, x, width });
        x = x.saturating_add(width);
    }
    placed
}

impl Placed {
    pub fn rect(&self, y: u16) -> Rect {
        Rect::new(self.x, y, self.width, 1)
    }
}

/// What a row's cells are drawn from.
pub struct Row<'a> {
    pub item: &'a Item,
    pub snapshot: &'a Snapshot,
    pub action: Action,
    /// Said after the title, and whether it says the row cannot be cleaned.
    pub note: Option<(&'static str, bool)>,
    /// The largest footprint of the list the row is in.
    pub largest: Bytes,
}

/// The column's title for the header row; `info_only` when the list's
/// rows offer no action.
pub fn heading(placed: &Placed, info_only: bool, theme: Theme) -> Line<'static> {
    let style = theme.heading(info_only);
    Line::styled(placed.column.title, style).alignment(placed.column.align)
}

/// The row's cell in `placed`.
pub fn cell(placed: &Placed, row: &Row, theme: Theme) -> Line<'static> {
    let item = row.item;
    let width = usize::from(placed.width);
    let spans = match placed.column.cell {
        Cell::Action => vec![slot(row.action, theme)],
        Cell::Title => title_cell(row, theme, width),
        Cell::State => match &item.what {
            What::AgentSession(session) => {
                let status = session.agent.as_ref().and_then(|a| a.status.as_ref());
                let style = match (status, session.idle_secs) {
                    (Some(AgentStatus::Busy), _) => theme.busy(),
                    (None, _) => theme.dim(),
                    (_, Some(idle)) => theme.warmth(idle),
                    (_, None) => theme.plain(),
                };
                vec![Span::styled(show::session(session), style)]
            }
            // Only the sessions' tab has this column.
            _ => Vec::new(),
        },
        Cell::Age => vec![Span::styled(
            dur(item.age_secs),
            theme.warmth(item.age_secs),
        )],
        Cell::Ports => {
            let ports: Vec<String> = item.ports.iter().map(|p| format!(":{p}")).collect();
            let style = theme.role(Role::Port);
            vec![Span::styled(clip(&ports.join(","), width), style)]
        }
        Cell::Procs => vec![Span::raw(item.members.len().to_string())],
        Cell::Memory => vec![Span::styled(
            item.footprint.to_string(),
            theme.heat(item.footprint),
        )],
        Cell::Bar => vec![Span::styled(
            bar(item.footprint, row.largest, placed.width),
            theme.heat(item.footprint),
        )],
    };
    Line::from(spans).alignment(placed.column.align)
}

/// The chosen action in a fixed width; keep is empty brackets.
pub fn slot(action: Action, theme: Theme) -> Span<'static> {
    let name = match action {
        Action::Keep => String::new(),
        action => action.to_string(),
    };
    Span::styled(format!("[{name:<9}]"), theme.action(action))
}

/// The title in its pieces, cut to leave room for the note after it.
fn title_cell(row: &Row, theme: Theme, width: usize) -> Vec<Span<'static>> {
    let (note, cannot) = row.note.unwrap_or(("", false));
    let room = width.saturating_sub(note.len());
    let pieces: Vec<Span> = match title_parts(row.item, row.snapshot) {
        Parts::Plain(text) => vec![Span::raw(text.to_owned())],
        Parts::Dev(parts) => parts
            .into_iter()
            .map(|(role, text)| Span::styled(text, theme.role(role)))
            .collect(),
    };
    let mut spans = clip_spans(pieces, room);
    if !note.is_empty() {
        spans.push(Span::styled(note, theme.note(cannot)));
    }
    spans
}

/// `bytes` against `largest` in `width` cells, in eighths of a cell; a
/// row that holds anything shows at least one eighth.
pub fn bar(bytes: Bytes, largest: Bytes, width: u16) -> String {
    const EIGHTHS: [&str; 8] = ["▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
    if bytes.0 == 0 || largest.0 == 0 || width == 0 {
        return String::new();
    }
    let total = u64::from(width) * 8;
    let eighths = (u128::from(bytes.0.min(largest.0)) * u128::from(total) / u128::from(largest.0))
        .max(1) as u64;
    let (full, part) = (eighths / 8, eighths % 8);
    let mut out = "█".repeat(full as usize);
    if part > 0 {
        out += EIGHTHS[part as usize - 1];
    }
    out
}

/// `text` cut to `max` columns, ending in `…` when cut.
pub fn clip(text: &str, max: usize) -> String {
    if Span::raw(text).width() <= max {
        return text.to_owned();
    }
    cut(text, max)
}

/// `text` cut to leave room for the `…` that ends it within `max` columns.
fn cut(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let width = Span::raw(ch.to_string()).width();
        if used + width + 1 > max {
            break;
        }
        out.push(ch);
        used += width;
    }
    if max > 0 {
        out.push('…');
    }
    out
}

/// `spans` cut to `max` columns as one text, keeping each piece's style.
fn clip_spans(spans: Vec<Span<'static>>, max: usize) -> Vec<Span<'static>> {
    let whole: usize = spans.iter().map(Span::width).sum();
    if whole <= max {
        return spans;
    }
    let mut out = Vec::new();
    let mut used = 0;
    for span in spans {
        let left = max.saturating_sub(used);
        if span.width() < left {
            used += span.width();
            out.push(span);
            continue;
        }
        let style: Style = span.style;
        out.push(Span::styled(cut(&span.content, left), style));
        break;
    }
    out
}
