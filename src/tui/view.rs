use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line as Text, Span};

use crate::model::{Action, Bytes, Item, Kind, Protected};
use crate::rules::Pin;
use crate::show::{self, dur, size};
use crate::title::title;

use super::state::{By, CHROME, Line, Mode, SMALL, State, offered, total};
use super::tab::Tab;

/// Below this width the columns no longer fit.
const MIN_WIDTH: u16 = 40;
/// `[hibernate]`, the longest action in brackets.
const SLOT: u16 = 11;
const DETAIL: u16 = 14;
const SIZE: u16 = 6;
/// `rule ` or `hand `: who chose a row, in the confirmation.
const BY: u16 = 5;

const DIM: Style = Style::new().fg(Color::DarkGray);
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
const CURRENT: Style = BOLD.add_modifier(Modifier::REVERSED);

/// Draws `state`; changes nothing.
pub fn view(state: &State, frame: &mut Frame) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height <= CHROME {
        frame.render_widget(Text::raw("Terminal too small"), area);
        return;
    }
    let [top, tabs, _, list, status, keys] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    frame.render_widget(Text::styled(show::header(&state.inventory), BOLD), top);
    frame.render_widget(tab_bar(state), tabs);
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

/// ` Sessions 1.7G │ Dev 1.0G [1] │ ...`: each tab's name, its total, and
/// how many of its rows have an action other than keep, when any do. The
/// shown tab stands out. While a filter lists every tab, a `filter: all
/// tabs` label stands out instead and the tabs are dimmed.
fn tab_bar(state: &State) -> Text<'static> {
    let chosen = state.chosen();
    let filtering = state.filtering();
    let mut spans = Vec::new();
    if filtering {
        spans.push(Span::styled(" filter: all tabs ", CURRENT));
    }
    for tab in Tab::ALL {
        let style = if filtering {
            DIM
        } else if tab == state.tab {
            CURRENT
        } else {
            Style::new()
        };
        let items = state.inventory.items.iter();
        let held = total(items.filter(|i| Tab::of(i.kind) == tab));
        let count = chosen
            .iter()
            .filter(|(i, _)| Tab::of(i.kind) == tab)
            .count();
        if !spans.is_empty() {
            spans.push(Span::styled("│", DIM));
        }
        spans.push(Span::styled(
            format!(" {} {} ", tab.name(), size(held)),
            style,
        ));
        if count > 0 {
            spans.push(Span::styled(format!("[{count}] "), style.patch(BOLD)));
        }
    }
    Text::from(spans)
}

fn rows(state: &State, frame: &mut Frame, area: Rect) {
    let lines = state.lines();
    let height = usize::from(area.height);
    let mut top = state.scroll().min(lines.len().saturating_sub(height));
    let cursor = state.cursor().and_then(|cursor| {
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
    let note = match (item.protected, state.pinned(item)) {
        _ if info_only => "",
        (Some(Protected::CurrentSession), _) => "  current session",
        (Some(Protected::NotOurs), _) => "  not ours",
        (None, Some(Pin::Keep)) => "  keep always",
        (None, Some(Pin::Clean)) => "  clean always",
        (None, None) if closed => "  app not running",
        (None, None) => "",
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
        Kind::AgentSession => show::session(item),
        Kind::DevServer | Kind::Daemon | Kind::Other => {
            let ports: Vec<String> = item.ports.iter().map(|p| format!(":{p}")).collect();
            format!("{:>4}  {}", dur(item.age_secs), ports.join(","))
        }
        Kind::App | Kind::System => format!("{} procs", item.members.len()),
    }
}

/// Every non-keep choice with who chose it (`rule` for what the rules
/// preselected, `hand` for the person's own) and what `plan` says it would
/// signal, then the total. Lines that do not fit are left out, with a
/// `... N more` line.
fn confirm(state: &State, frame: &mut Frame, area: Rect) {
    let pending = state.pending();
    let mut cols = Columns::new(area);
    let by = Rect {
        width: BY.min(cols.title.width),
        ..cols.title
    };
    cols.title.x += by.width;
    cols.title.width -= by.width;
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
        let who = match p.by {
            By::Rule => Span::styled("rule", BOLD),
            By::Hand => Span::raw("hand"),
        };
        put(Text::from(who), at(by, y));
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
    if let Some(notice) = &state.notice {
        let text = format!(" {notice}");
        frame.render_widget(Text::styled(text, Style::new().fg(Color::Red)), area);
        return;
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
            " space/←→ action  tab/1-4 tabs  / filter  a fewer  K/C always  enter run  q quit"
        }
        Mode::Browse => {
            " space/←→ action  tab/1-4 tabs  / filter  a all  K/C always  enter run  q quit"
        }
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
    use ratatui::text::Span;

    use crate::model::{ItemId, ItemKey};
    use crate::rules::Pin;

    use super::super::fixture::{chars, key, listing, procs, rules, server_key, state, tall, tree};
    use super::super::state::{CHROME, Mode, State, update};
    use super::super::tab::Tab;
    use super::{hints, view};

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

    fn absent(lines: &[String], needles: &[&str]) {
        for needle in needles {
            assert!(
                !lines.iter().any(|l| l.contains(needle)),
                "{needle:?} in\n{}",
                lines.join("\n")
            );
        }
    }

    /// Whether the cell under the first `needle` on line `y` is drawn reversed.
    fn reversed(terminal: &Terminal<TestBackend>, y: usize, needle: &str) -> bool {
        let lines = screen(terminal);
        let x = lines[y].find(needle).expect(needle);
        let x = lines[y][..x].chars().count() as u16;
        let buffer = terminal.backend().buffer();
        buffer[(x, y as u16)].modifier.contains(Modifier::REVERSED)
    }

    fn press(state: &mut State, code: KeyCode) {
        update(state, key(code));
    }

    /// Shows `id`'s tab, puts the cursor on it and presses Right `presses`
    /// times, failing if the tab or the row is never reached.
    fn choose(state: &mut State, id: &ItemId, presses: usize) {
        let item = state.inventory.items.iter().find(|i| &i.id == id);
        let tab = Tab::of(item.unwrap().kind);
        for _ in 0..Tab::ALL.len() {
            if state.tab != tab {
                press(state, KeyCode::Tab);
            }
        }
        assert_eq!(state.tab, tab);
        press(state, KeyCode::Home);
        for _ in 0..50 {
            if state.cursor() != Some(id) {
                press(state, KeyCode::Down);
            }
        }
        assert_eq!(state.cursor(), Some(id));
        for _ in 0..presses {
            press(state, KeyCode::Right);
        }
    }

    #[test]
    fn the_tab_bar_shows_each_tab_with_its_total_and_chosen_count() {
        let mut s = tall();
        choose(&mut s, &tree(200), 1);
        choose(&mut s, &tree(460), 1);
        choose(&mut s, &tree(300), 1);
        let terminal = draw(&s, 100, 30);
        let lines = screen(&terminal);
        assert!(lines[0].starts_with("RAM 22.0/24GB"), "{}", lines[0]);
        assert_eq!(
            lines[1],
            " Sessions 1.7G [1] │ Dev 1.0G [2] │ Apps 780M │ System 110M"
        );
        assert_eq!(lines[2], "", "a blank line under the bar");
        assert!(reversed(&terminal, 1, "Sessions"), "the shown tab");
        assert!(!reversed(&terminal, 1, "Dev"));

        press(&mut s, KeyCode::Char('2'));
        let terminal = draw(&s, 100, 30);
        assert!(reversed(&terminal, 1, "Dev 1.0G [2]"));
        assert!(!reversed(&terminal, 1, "Sessions"));
    }

    #[test]
    fn each_tab_draws_only_its_own_sections_and_rows() {
        let mut s = tall();
        choose(&mut s, &tree(200), 1);
        choose(&mut s, &tree(300), 1);

        let terminal = draw(&s, 100, 34);
        let lines = screen(&terminal);
        let (y, header) = find(&lines, "Agent sessions");
        assert_eq!(y, 3, "the list starts under the blank line");
        assert!(header.starts_with(" Agent sessions") && header.ends_with("1.7G"));
        let (_, session) = find(&lines, "Refactor billing");
        let slot = format!(
            "  [{:<9}] Refactor billing",
            s.choice(&tree(300)).to_string()
        );
        assert!(session.starts_with(&slot), "{session}");
        assert!(
            session.contains("  idle 4d") && session.ends_with("1000M"),
            "status and idle time once: {session}"
        );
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
        let (y, _) = find(&lines, "Refactor billing");
        assert!(
            buffer[(30, y as u16)].modifier.contains(Modifier::REVERSED),
            "the cursor row"
        );
        let (_, status) = find(&lines, "selected");
        assert!(status.ends_with("2 selected, 1.3G"), "{status}");
        absent(
            &lines,
            &["web  server.js", "Dev servers", "Chat", "bigagent"],
        );

        press(&mut s, KeyCode::Char('2'));
        let lines = screen(&draw(&s, 100, 34));
        let sections = [
            ("Dev servers", "350M"),
            ("Daemons", "600M"),
            ("Other dev processes", "78M"),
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
        let (_, more) = find(&lines, "... 1 more under 50M");
        assert!(more.ends_with("8M"), "{more}");
        absent(
            &lines,
            &["Refactor billing", "Agent sessions", "Chat", "bigagent"],
        );

        press(&mut s, KeyCode::Char('3'));
        let lines = screen(&draw(&s, 100, 34));
        let (_, chat) = find(&lines, "Chat");
        assert!(chat.contains("2 procs") && chat.ends_with("650M"), "{chat}");
        absent(&lines, &["Refactor billing", "web  server.js", "bigagent"]);

        press(&mut s, KeyCode::Char('4'));
        let terminal = draw(&s, 100, 34);
        let lines = screen(&terminal);
        let (_, system) = find(&lines, " System (info only)");
        assert!(system.ends_with("110M"), "{system}");
        let (y, agent) = find(&lines, "bigagent");
        assert!(!agent.contains('['), "system rows have no action: {agent}");
        assert!(!reversed(&terminal, y, "bigagent"), "and no cursor");
        let (_, more) = find(&lines, "... 2 more under 50M");
        assert!(more.ends_with("30M"), "{more}");
        absent(&lines, &["Refactor billing", "web  server.js", "Chat"]);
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
            server.starts_with("  [kill     ] hand web  server.js"),
            "{server}"
        );
        assert!(
            server.contains("2 procs") && server.ends_with("350M"),
            "{server}"
        );
        find(&lines, " Releases about 350M from 2 processes");
        find(&lines, "y/enter run");

        update(&mut s, key(KeyCode::Esc));
        choose(&mut s, &tree(300), 1);
        update(&mut s, key(KeyCode::Enter));
        let lines = screen(&draw(&s, 100, 30));
        find(&lines, "web  server.js");
        find(&lines, "Refactor billing");
    }

    #[test]
    fn the_confirmation_marks_rows_the_rules_chose_apart_from_hand_chosen_ones() {
        let gradle = ItemKey::Dev {
            folder: "~/.gradle/daemon/8.8".into(),
            command: "GradleDaemon 8.8".into(),
        };
        let (snapshot, inventory) = listing(procs());
        let pins = rules(&[(&server_key(), Pin::Clean), (&gradle, Pin::Keep)]);
        let mut s = State::new(snapshot, inventory, pins, CHROME + 40);
        choose(&mut s, &tree(460), 1);
        update(&mut s, key(KeyCode::Enter));
        assert_eq!(s.mode, Mode::Confirm);

        let lines = screen(&draw(&s, 100, 30));
        let (_, server) = find(&lines, "web  server.js");
        assert!(
            server.starts_with("  [kill     ] rule web  server.js"),
            "preselected and untouched: {server}"
        );
        let (_, worker) = find(&lines, "worker --queue mail");
        assert!(
            worker.starts_with("  [kill     ] hand worker --queue mail"),
            "{worker}"
        );
        absent(&lines, &["GradleDaemon"]);

        update(&mut s, key(KeyCode::Esc));
        choose(&mut s, &tree(200), 1);
        choose(&mut s, &tree(200), 1);
        update(&mut s, key(KeyCode::Enter));
        let lines = screen(&draw(&s, 100, 30));
        let (_, server) = find(&lines, "web  server.js");
        assert!(
            server.starts_with("  [kill     ] hand web  server.js"),
            "changed by hand, even back to the same action: {server}"
        );
    }

    #[test]
    fn a_row_whose_key_is_on_a_list_says_which() {
        let gradle = ItemKey::Dev {
            folder: "~/.gradle/daemon/8.8".into(),
            command: "GradleDaemon 8.8".into(),
        };
        let (snapshot, inventory) = listing(procs());
        let pins = rules(&[(&server_key(), Pin::Clean), (&gradle, Pin::Keep)]);
        let mut s = State::new(snapshot, inventory, pins, CHROME + 40);
        update(&mut s, key(KeyCode::Char('2')));
        let lines = screen(&draw(&s, 100, 30));
        let (_, server) = find(&lines, "web  server.js");
        assert!(
            server.starts_with("  [kill     ] web  server.js  clean always"),
            "{server}"
        );
        let (_, daemon) = find(&lines, "GradleDaemon 8.8");
        assert!(
            daemon.starts_with("  [         ] GradleDaemon 8.8  keep always"),
            "{daemon}"
        );
        let (_, worker) = find(&lines, "worker --queue mail");
        assert!(!worker.contains("always"), "{worker}");

        choose(&mut s, &tree(200), 0);
        update(&mut s, key(KeyCode::Char('C')));
        let lines = screen(&draw(&s, 100, 30));
        let (_, server) = find(&lines, "web  server.js");
        assert!(!server.contains("always"), "C took it off: {server}");
    }

    #[test]
    fn every_key_hint_fits_in_80_columns() {
        let mut s = tall();
        let mut seen = Vec::new();
        for event in [
            key(KeyCode::Char('a')),
            key(KeyCode::Char('a')),
            key(KeyCode::Char('/')),
            key(KeyCode::Esc),
            key(KeyCode::Char(' ')),
            key(KeyCode::Enter),
        ] {
            seen.push(hints(&s));
            update(&mut s, event);
        }
        seen.push(hints(&s));
        assert!(seen.iter().any(|hint| hint.contains("K/C")), "{seen:?}");
        for hint in seen {
            assert!(
                Span::raw(hint).width() <= 80,
                "{} columns: {hint}",
                hint.len()
            );
        }
    }

    #[test]
    fn the_filter_shows_matches_from_every_tab_and_says_so_in_the_bar() {
        let mut s = tall();
        for event in [key(KeyCode::Char('/'))].into_iter().chain(chars("gradle")) {
            update(&mut s, event);
        }
        let terminal = draw(&s, 100, 30);
        let lines = screen(&terminal);
        find(&lines, " /gradle");
        find(&lines, "GradleDaemon 8.8");
        absent(&lines, &["Refactor billing"]);
        assert!(
            lines[1].starts_with(" filter: all tabs │ Sessions 1.7G │ Dev"),
            "{}",
            lines[1]
        );
        assert!(reversed(&terminal, 1, "filter: all tabs"));
        assert!(!reversed(&terminal, 1, "Sessions"), "no tab stands out");

        for _ in 0..6 {
            update(&mut s, key(KeyCode::Backspace));
        }
        for event in chars("tree:").into_iter().chain([key(KeyCode::Enter)]) {
            update(&mut s, event);
        }
        let lines = screen(&draw(&s, 100, 30));
        find(&lines, " filter: tree:");
        find(&lines, " filter: all tabs");
        for needle in [
            "Agent sessions",
            "Refactor billing",
            "Dev servers",
            "web  server.js",
        ] {
            find(&lines, needle);
        }

        update(&mut s, key(KeyCode::Esc));
        let terminal = draw(&s, 100, 30);
        let lines = screen(&terminal);
        assert!(lines[1].starts_with(" Sessions 1.7G │"), "{}", lines[1]);
        assert!(reversed(&terminal, 1, "Sessions"));
        absent(&lines, &["web  server.js"]);
    }

    #[test]
    fn a_long_list_scrolls_with_the_cursor() {
        let mut s = state(CHROME + 4);
        update(&mut s, key(KeyCode::Char('2')));
        update(&mut s, key(KeyCode::End));
        let lines = screen(&draw(&s, 80, CHROME + 4));
        let (y, worker) = find(&lines, "worker --queue mail");
        assert!(worker.ends_with("70M"), "{worker}");
        assert!((3..3 + 4).contains(&y), "inside the list area: {lines:?}");
        absent(&lines, &["web  server.js"]);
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
        let mut dev = tall();
        update(&mut dev, key(KeyCode::Char('2')));
        update(&mut dev, key(KeyCode::End));
        let mut system = tall();
        update(&mut system, key(KeyCode::Char('4')));
        update(&mut system, key(KeyCode::End));

        for state in [tall(), filtering, confirming, dev, system] {
            for (width, height) in [
                (0, 0),
                (1, 1),
                (3, 40),
                (39, 30),
                (40, 4),
                (40, 5),
                (40, 6),
                (41, 7),
                (200, 6),
                (12, 2),
            ] {
                let lines = screen(&draw(&state, width, height));
                assert_eq!(lines.len(), usize::from(height));
            }
        }
        let lines = screen(&draw(&tall(), 39, 10));
        assert_eq!(lines[0], "Terminal too small");
        let lines = screen(&draw(&tall(), 40, CHROME));
        assert_eq!(lines[0], "Terminal too small");
    }
}
