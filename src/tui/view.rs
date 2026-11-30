use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line as Text, Span};

use crate::model::{Action, Bytes, Item, Kind, Protected};
use crate::show::{self, dur, size};

use super::state::{CHROME, Line, Mode, SMALL, State, offered};
use super::title::title;

/// Below this width the columns no longer fit.
const MIN_WIDTH: u16 = 40;
/// `[hibernate]`, the longest action in brackets.
const SLOT: u16 = 11;
const DETAIL: u16 = 14;
const SIZE: u16 = 6;

const DIM: Style = Style::new().fg(Color::DarkGray);
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);

/// Draws `state`; changes nothing.
pub fn view(state: &State, frame: &mut Frame) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height <= CHROME {
        frame.render_widget(Text::raw("Terminal too small"), area);
        return;
    }
    let [top, _, list, status, keys] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    frame.render_widget(Text::styled(show::header(&state.inventory), BOLD), top);
    match state.mode {
        Mode::Confirm => confirm(state, frame, list),
        Mode::Browse | Mode::Filter => rows(state, frame, list),
    }
    status_line(state, frame, status);
    frame.render_widget(Text::styled(hints(state), DIM), keys);
}

/// Where each column of a row sits; `y` is set per line.
struct Columns {
    slot: Rect,
    title: Rect,
    detail: Rect,
    size: Rect,
}

impl Columns {
    fn new(area: Rect) -> Self {
        let [_, slot, _, title, _, detail, _, size, _] = Layout::horizontal([
            Constraint::Length(2),
            Constraint::Length(SLOT),
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(2),
            Constraint::Length(DETAIL),
            Constraint::Length(1),
            Constraint::Length(SIZE),
            Constraint::Length(1),
        ])
        .areas(Rect { height: 1, ..area });
        Columns {
            slot,
            title,
            detail,
            size,
        }
    }
}

fn at(column: Rect, y: u16) -> Rect {
    Rect { y, ..column }
}

fn rows(state: &State, frame: &mut Frame, area: Rect) {
    let lines = state.lines();
    let height = usize::from(area.height);
    let mut top = state.scroll.min(lines.len().saturating_sub(height));
    let cursor = state.cursor.as_ref().and_then(|cursor| {
        lines
            .iter()
            .position(|line| matches!(line, Line::Row(item) if &item.id == cursor))
    });
    if let Some(line) = cursor {
        top = top.min(line).max((line + 1).saturating_sub(height));
    }
    let cols = Columns::new(area);
    for (offset, line) in lines.iter().enumerate().skip(top).take(height) {
        let y = area.y + (offset - top) as u16;
        match line {
            Line::Section { kind, total } => {
                let name = Rect {
                    x: area.x + 1,
                    y,
                    width: cols.size.x.saturating_sub(area.x + 1),
                    height: 1,
                };
                frame.render_widget(Text::styled(show::section(*kind), BOLD), name);
                frame.render_widget(
                    Text::styled(size(*total), BOLD).right_aligned(),
                    at(cols.size, y),
                );
            }
            Line::Row(item) => {
                row(state, frame, &cols, y, item);
                if Some(offset) == cursor {
                    let full = Rect {
                        y,
                        height: 1,
                        ..area
                    };
                    frame
                        .buffer_mut()
                        .set_style(full, Style::new().add_modifier(Modifier::REVERSED));
                }
            }
            Line::More { count, total } => {
                let text = format!("... {count} more under {} (a shows all)", size(SMALL));
                frame.render_widget(Text::styled(text, DIM), at(cols.title, y));
                frame.render_widget(
                    Text::styled(size(*total), DIM).right_aligned(),
                    at(cols.size, y),
                );
            }
        }
    }
}

/// A row with nothing to choose but keep is dimmed.
fn row(state: &State, frame: &mut Frame, cols: &Columns, y: u16, item: &Item) {
    let info_only = item.kind == Kind::System;
    let style = if offered(item) == [Action::Keep] {
        DIM
    } else {
        Style::new()
    };
    if !info_only {
        frame.render_widget(slot(state.choice(&item.id)), at(cols.slot, y));
    }
    let closed = item.app.as_ref().is_some_and(|app| app.main.is_none());
    let note = match item.protected {
        _ if info_only => "",
        Some(Protected::CurrentSession) => "  current session",
        Some(Protected::NotOurs) => "  not ours",
        None if closed => "  app not running",
        None => "",
    };
    let room = usize::from(cols.title.width).saturating_sub(note.len());
    let title = Text::from(vec![
        Span::styled(clip(&title(item, &state.snapshot), room), style),
        Span::styled(note, style.add_modifier(Modifier::ITALIC)),
    ]);
    frame.render_widget(title, at(cols.title, y));
    frame.render_widget(Text::styled(detail(item), style), at(cols.detail, y));
    frame.render_widget(
        Text::styled(size(item.footprint), style).right_aligned(),
        at(cols.size, y),
    );
}

/// The chosen action in a fixed width; keep is empty brackets.
fn slot(action: Action) -> Span<'static> {
    let style = match action {
        Action::Keep => DIM,
        Action::Hibernate | Action::Restart => BOLD.fg(Color::Yellow),
        Action::Kill | Action::Close | Action::Quit => BOLD.fg(Color::Red),
    };
    let name = match action {
        Action::Keep => String::new(),
        action => action.to_string(),
    };
    Span::styled(format!("[{name:<9}]"), style)
}

/// Sessions: status and idle time. Dev processes: age and ports. Apps and
/// system groups: how many processes.
fn detail(item: &Item) -> String {
    match item.kind {
        Kind::AgentSession => format!(
            "{:<5} idle {:>3}",
            item.agent
                .as_ref()
                .and_then(|a| a.status.as_deref())
                .unwrap_or("?"),
            item.idle_secs.map_or_else(|| "?".to_owned(), dur),
        ),
        Kind::DevServer | Kind::Daemon | Kind::Other => {
            let ports: Vec<String> = item.ports.iter().map(|p| format!(":{p}")).collect();
            format!("{:>4}  {}", dur(item.age_secs), ports.join(","))
        }
        Kind::App | Kind::System => format!("{} procs", item.members.len()),
    }
}

/// Every non-keep choice with what `plan` says it would signal, then the
/// total. Lines that do not fit are left out, with a `... N more` line.
fn confirm(state: &State, frame: &mut Frame, area: Rect) {
    let pending = state.pending();
    let cols = Columns::new(area);
    let mut put = |widget: Text, rect: Rect| {
        let rect = rect.intersection(area);
        if !rect.is_empty() {
            frame.render_widget(widget, rect);
        }
    };
    let line = |y: u16| Rect {
        y,
        height: 1,
        ..area
    };
    put(Text::styled(" Run these?", BOLD), line(area.y));
    let room = usize::from(area.height).saturating_sub(3);
    let shown = if pending.len() > room {
        room.saturating_sub(1)
    } else {
        pending.len()
    };
    for (offset, p) in pending.iter().take(shown).enumerate() {
        let y = area.y + 1 + offset as u16;
        put(Text::from(slot(p.action)), at(cols.slot, y));
        let (detail, note) = match &p.result {
            Ok((count, _)) => (format!("{count} procs"), String::new()),
            Err(reason) => ("refused".to_owned(), format!("  {reason}")),
        };
        let room = usize::from(cols.title.width).saturating_sub(note.len());
        let title = Text::from(vec![
            Span::raw(clip(&title(p.item, &state.snapshot), room)),
            Span::styled(note, Style::new().fg(Color::Red)),
        ]);
        put(title, at(cols.title, y));
        put(Text::raw(detail), at(cols.detail, y));
        if let Ok((_, bytes)) = p.result {
            put(Text::raw(size(bytes)).right_aligned(), at(cols.size, y));
        }
    }
    let mut y = area.y + 1 + shown as u16;
    if shown < pending.len() {
        let more = format!("... {} more", pending.len() - shown);
        put(Text::styled(more, DIM), at(cols.title, y));
        y += 1;
    }
    let (procs, bytes) = pending
        .iter()
        .filter_map(|p| p.result.as_ref().ok())
        .fold((0, 0), |(n, b), (count, bytes)| (n + count, b + bytes.0));
    let total = format!(
        " Releases about {} from {}",
        size(Bytes(bytes)),
        processes(procs)
    );
    put(Text::styled(total, BOLD), line(y + 1));
}

fn status_line(state: &State, frame: &mut Frame, area: Rect) {
    let chosen = state.chosen();
    if !chosen.is_empty() {
        let bytes = chosen.iter().map(|(item, _)| item.footprint.0).sum();
        let text = format!("{} selected, {} ", chosen.len(), size(Bytes(bytes)));
        frame.render_widget(Text::styled(text, BOLD).right_aligned(), area);
    }
    let text = match state.mode {
        Mode::Filter => format!(" /{}", state.filter),
        _ if !state.filter.is_empty() => format!(" filter: {}  (esc clears)", state.filter),
        _ => return,
    };
    let width = Span::raw(&text).width() as u16;
    frame.render_widget(Text::raw(text), area);
    if state.mode == Mode::Filter {
        frame.set_cursor_position((area.x + width.min(area.width.saturating_sub(1)), area.y));
    }
}

fn hints(state: &State) -> &'static str {
    match state.mode {
        Mode::Confirm => " y/enter run   n/esc back   q quit",
        Mode::Filter => " type to filter   enter keep   esc clear   ↑↓ move",
        Mode::Browse if state.show_small => {
            " space select  ←→ action  / filter  a fewer  r refresh  enter run  q quit"
        }
        Mode::Browse => " space select  ←→ action  / filter  a all  r refresh  enter run  q quit",
    }
}

pub fn processes(count: usize) -> String {
    match count {
        1 => "1 process".to_owned(),
        n => format!("{n} processes"),
    }
}

/// `text` cut to `max` columns, ending in `…` when cut.
fn clip(text: &str, max: usize) -> String {
    if Span::raw(text).width() <= max {
        return text.to_owned();
    }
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

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyCode;
    use ratatui::style::{Color, Modifier};

    use crate::model::ItemId;

    use super::super::fixture::{chars, key, state, tall, tree};
    use super::super::state::{CHROME, Mode, State, update};
    use super::view;

    fn draw(state: &State, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| view(state, frame)).unwrap();
        terminal
    }

    fn screen(terminal: &Terminal<TestBackend>) -> Vec<String> {
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                let line: String = (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect();
                line.trim_end().to_owned()
            })
            .collect()
    }

    /// The screen line holding `needle`, and its row number.
    fn find<'a>(lines: &'a [String], needle: &str) -> (usize, &'a str) {
        lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.contains(needle))
            .map(|(y, line)| (y, line.as_str()))
            .unwrap_or_else(|| panic!("no line with {needle:?} in\n{}", lines.join("\n")))
    }

    fn choose(state: &mut State, id: &ItemId, presses: usize) {
        update(state, key(KeyCode::Home));
        while state.cursor.as_ref() != Some(id) {
            update(state, key(KeyCode::Down));
        }
        for _ in 0..presses {
            update(state, key(KeyCode::Right));
        }
    }

    #[test]
    fn draws_sections_totals_action_slots_and_the_protected_marker() {
        let mut s = tall();
        choose(&mut s, &tree(200), 1);
        choose(&mut s, &tree(300), 1);
        let terminal = draw(&s, 100, 34);
        let lines = screen(&terminal);

        assert!(
            lines[0].starts_with("RAM 22.0/24GB  wired 8.0"),
            "{}",
            lines[0]
        );
        let sections = [
            ("Agent sessions", "1.7G"),
            ("Dev servers", "350M"),
            ("Daemons", "600M"),
            ("Other dev processes", "78M"),
            ("Apps", "780M"),
            ("System (info only)", "110M"),
        ];
        let at: Vec<usize> = sections
            .iter()
            .map(|(name, total)| {
                let (y, line) = find(&lines, name);
                assert!(
                    line.starts_with(&format!(" {name}")) && line.ends_with(total),
                    "{line}"
                );
                y
            })
            .collect();
        assert!(at.is_sorted(), "sections in Kind order: {at:?}");

        let (_, session) = find(&lines, "Refactor billing");
        let slot = format!(
            "  [{:<9}] Refactor billing",
            s.choice(&tree(300)).to_string()
        );
        assert!(session.starts_with(&slot), "{session}");
        assert!(
            session.contains("idle  idle  4d") && session.ends_with("1000M"),
            "{session}"
        );
        let (_, server) = find(&lines, "web  server.js");
        assert!(
            server.starts_with("  [kill     ] web  server.js"),
            "{server}"
        );
        assert!(
            server.contains("3d  :3000") && server.ends_with("350M"),
            "{server}"
        );
        let (_, gradle) = find(&lines, "GradleDaemon 8.8");
        assert!(
            gradle.starts_with("  [         ] GradleDaemon 8.8"),
            "{gradle}"
        );
        let (_, chat) = find(&lines, "Chat");
        assert!(chat.contains("2 procs") && chat.ends_with("650M"), "{chat}");

        let (y, mine) = find(&lines, "current session");
        assert!(
            mine.starts_with("  [         ] ~/proj  current session"),
            "{mine}"
        );
        let buffer = terminal.backend().buffer();
        assert_eq!(
            buffer[(14, y as u16)].fg,
            Color::DarkGray,
            "protected rows are dimmed"
        );
        let (_, system) = find(&lines, "bigagent");
        assert!(
            !system.contains('['),
            "system rows have no action: {system}"
        );
        let (_, more) = find(&lines, "... 2 more under 50M");
        assert!(more.ends_with("30M"), "{more}");

        let (y, _) = find(&lines, "Refactor billing");
        assert!(
            buffer[(30, y as u16)].modifier.contains(Modifier::REVERSED),
            "the cursor row"
        );
        let (_, status) = find(&lines, "selected");
        assert!(status.ends_with("2 selected, 1.3G"), "{status}");
    }

    #[test]
    fn the_confirmation_lists_each_choice_with_its_targets_and_the_total() {
        let mut s = tall();
        choose(&mut s, &tree(200), 1);
        update(&mut s, key(KeyCode::Enter));
        assert_eq!(s.mode, Mode::Confirm);
        let lines = screen(&draw(&s, 100, 30));
        find(&lines, " Run these?");
        let (_, server) = find(&lines, "web  server.js");
        assert!(
            server.starts_with("  [kill     ] web  server.js"),
            "{server}"
        );
        assert!(
            server.contains("2 procs") && server.ends_with("350M"),
            "{server}"
        );
        find(&lines, " Releases about 350M from 2 processes");
        find(&lines, "y/enter run");
    }

    #[test]
    fn the_filter_shows_what_is_typed_and_hides_the_rest() {
        let mut s = tall();
        for event in [key(KeyCode::Char('/'))].into_iter().chain(chars("gradle")) {
            update(&mut s, event);
        }
        let lines = screen(&draw(&s, 100, 30));
        find(&lines, " /gradle");
        find(&lines, "GradleDaemon 8.8");
        assert!(!lines.iter().any(|l| l.contains("Refactor billing")));
    }

    #[test]
    fn a_long_list_scrolls_with_the_cursor() {
        let mut s = state(CHROME + 4);
        update(&mut s, key(KeyCode::End));
        let lines = screen(&draw(&s, 80, CHROME + 4));
        let (y, term) = find(&lines, "Term");
        assert!(term.contains("current session"), "{term}");
        assert!(y >= 2 && y < 2 + 4, "inside the list area: {lines:?}");
        assert!(!lines.iter().any(|l| l.contains("Refactor billing")));
    }

    #[test]
    fn tiny_terminals_draw_without_panicking() {
        let mut filtering = tall();
        for event in [key(KeyCode::Char('/'))].into_iter().chain(chars("web")) {
            update(&mut filtering, event);
        }
        let mut confirming = tall();
        for _ in 0..3 {
            update(&mut confirming, key(KeyCode::Char('a')));
        }
        choose(&mut confirming, &tree(200), 1);
        choose(&mut confirming, &tree(300), 1);
        choose(&mut confirming, &tree(460), 1);
        update(&mut confirming, key(KeyCode::Enter));
        assert_eq!(confirming.mode, Mode::Confirm);

        for state in [tall(), filtering, confirming] {
            for (width, height) in [
                (0, 0),
                (1, 1),
                (3, 40),
                (39, 30),
                (40, 4),
                (40, 5),
                (40, 6),
                (41, 7),
                (200, 5),
                (12, 2),
            ] {
                let lines = screen(&draw(&state, width, height));
                assert_eq!(lines.len(), usize::from(height));
            }
        }
        let lines = screen(&draw(&tall(), 39, 10));
        assert_eq!(lines[0], "Terminal too small");
    }
}
