use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::text::{Line as Text, Span};
use ratatui::widgets::{Clear, Widget};

use crate::model::{Action, Bytes, Host, Item, Kind, Protected, What, total};
use crate::rules::Pin;
use crate::show;
use crate::tab::Tab;

use super::columns::{self, Cell, Placed, Row, clip, place, slot};
use super::panel::{self, hint, rounded};
use super::state::{By, CHROME, Line, Mode, Reboot, SMALL, State, offered, split};
use super::theme::{Ram, Theme};

/// Below this width the columns no longer fit.
const MIN_WIDTH: u16 = 40;
const WORDMARK: &str = "RAMster";
/// The header's RAM bar, left out when fewer cells are left for it.
const RAM_BAR: (u16, u16) = (8, 32);
/// The confirmation's widest.
const POPUP_WIDTH: u16 = 100;
/// `rule ` or `hand `: who chose a row, in the confirmation.
const BY: u16 = 4;
/// `999 processes`.
const DETAIL: u16 = 13;
const SIZE: u16 = 6;

/// Draws `state` in `theme`'s colors; changes nothing.
pub fn view(state: &State, theme: Theme, frame: &mut Frame) {
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height <= CHROME {
        frame.render_widget(Text::raw("Terminal too small"), area);
        return;
    }
    let split = split(area.as_size(), state.graphs, !state.filtering());
    let [top, tabs, list, panel, status, keys] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(split.preview + split.chart),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    frame.render_widget(header(state, theme, top.width), top);
    frame.render_widget(tab_bar(state, theme), tabs);
    let mut block = rounded(theme);
    if !state.graphs {
        block = block.title_bottom(hint(theme, "g", "shows graphs"));
    }
    let inner = block.inner(list);
    frame.render_widget(block, list);
    rows(state, theme, frame, inner);
    panel::draw(state, theme, frame, panel, split.preview);
    if state.mode == Mode::Confirm {
        confirm(state, theme, frame, list);
    }
    status_line(state, theme, frame, status);
    frame.render_widget(hints(state, theme, keys.width), keys);
}

/// `widget` in the part of `rect` inside `within`, if any.
fn put(frame: &mut Frame, widget: impl Widget, rect: Rect, within: Rect) {
    let rect = rect.intersection(within);
    if !rect.is_empty() {
        frame.render_widget(widget, rect);
    }
}

/// `RAMster  RAM ▕bar▏ 23.0/24GB  wired 16.6  leak 12.1GB (+235MB/day)  swap
/// 3.2G`: the wordmark, physical memory as a bar of wired, compressed, app
/// and free when there is room for one, and the numbers, the leak's only
/// when there is one.
fn header(state: &State, theme: Theme, width: u16) -> Text<'static> {
    let header = show::header(&state.inventory);
    let mut tail = vec![
        Span::raw(" "),
        Span::styled(format!("{:.1}", header.used.gib()), theme.heat(header.used)),
        Span::raw(format!("/{:.0}GB  wired ", header.ram.gib())),
        Span::styled(
            format!("{:.1}", header.wired.gib()),
            theme.heat(header.wired),
        ),
    ];
    if let Some(leak) = header.leak {
        tail.push(Span::raw("  leak "));
        tail.push(Span::styled(
            format!("{:.1}GB", leak.bytes.gib()),
            theme.heat(leak.bytes),
        ));
        let per_day = leak.bytes_per_day.mb();
        tail.push(Span::styled(format!(" (+{per_day:.0}MB/day)"), theme.dim()));
    }
    tail.push(Span::raw("  swap "));
    tail.push(Span::styled(
        header.swap.to_string(),
        theme.heat(header.swap),
    ));

    let letters = WORDMARK.chars().count();
    let mut spans: Vec<Span> = WORDMARK
        .chars()
        .enumerate()
        .map(|(at, letter)| Span::styled(letter.to_string(), theme.wordmark(at, letters)))
        .collect();
    spans.push(Span::raw("  RAM"));
    let used_width = |spans: &[Span]| spans.iter().map(Span::width).sum::<usize>() as u16;
    let room = width.saturating_sub(used_width(&spans) + used_width(&tail) + 1);
    if room >= RAM_BAR.0 {
        spans.push(Span::raw(" "));
        spans.extend(ram_bar(&state.inventory.host, room.min(RAM_BAR.1), theme));
    }
    spans.extend(tail);
    Text::from(spans)
}

/// Physical memory in `width` cells: wired, compressed, what apps hold, free.
fn ram_bar(host: &Host, width: u16, theme: Theme) -> Vec<Span<'static>> {
    let ram = host.ram.0.max(1);
    let app = host
        .ram
        .0
        .saturating_sub(host.wired.0 + host.compressed.0 + host.free.0);
    let parts = [
        (Ram::Wired, host.wired.0),
        (Ram::Compressed, host.compressed.0),
        (Ram::App, app),
        (Ram::Free, host.free.0),
    ];
    let mut spans = Vec::new();
    let (mut held, mut drawn) = (0u128, 0u16);
    for (part, bytes) in parts {
        held += u128::from(bytes);
        let end = ((held * u128::from(width) + u128::from(ram) / 2) / u128::from(ram)) as u16;
        let cells = end.min(width).saturating_sub(drawn);
        let (symbol, style) = theme.ram(part);
        spans.push(Span::styled(symbol.repeat(usize::from(cells)), style));
        drawn += cells;
    }
    spans
}

/// ` Sessions 1.7G │ Dev 1.0G [1] │ ...`: each tab's name, its total, and
/// how many of its rows have an action other than keep, when any do. The
/// shown tab stands out. While a filter lists every tab, a `filter: all
/// tabs` label stands out instead and the tabs are dimmed.
fn tab_bar(state: &State, theme: Theme) -> Text<'static> {
    let chosen = state.chosen();
    let filtering = state.filtering();
    let mut spans = Vec::new();
    if filtering {
        spans.push(Span::styled(" filter: all tabs ", theme.tab(true)));
    }
    for tab in Tab::ALL {
        let current = !filtering && tab == state.tab;
        let items = state.inventory.items.iter();
        let held = total(items.filter(|i| Tab::of(i.kind()) == tab));
        let count = chosen
            .iter()
            .filter(|(i, _)| Tab::of(i.kind()) == tab)
            .count();
        if !spans.is_empty() {
            spans.push(Span::styled("│", theme.dim()));
        }
        let mut label = match current {
            true => vec![Span::raw(format!(" {} {} ", tab.name(), held))],
            false => vec![
                Span::raw(format!(" {} ", tab.name())),
                Span::styled(held.to_string(), theme.heat(held)),
                Span::raw(" "),
            ],
        };
        if count > 0 {
            label.push(Span::styled(format!("[{count}] "), theme.bold()));
        }
        let style = match (current, filtering) {
            (true, _) => theme.tab(true),
            (false, true) => theme.dim(),
            (false, false) => theme.tab(false),
        };
        spans.extend(label.into_iter().map(|span| span.patch_style(style)));
    }
    Text::from(spans)
}

/// The list in the bordered block's `area`: a tab's column titles above
/// it, then the lines the state lists.
fn rows(state: &State, theme: Theme, frame: &mut Frame, area: Rect) {
    let mut area = area;
    if !state.filtering() && !area.is_empty() {
        titles(state.tab, theme, frame, Rect { height: 1, ..area });
        area.y += 1;
        area.height -= 1;
    }
    let lines = state.lines();
    let height = usize::from(area.height);
    let mut top = state.scroll().min(lines.len().saturating_sub(height));
    let cursor = state.cursor().and_then(|cursor| {
        lines
            .iter()
            .position(|line| matches!(line, Line::Row(item) if &item.id() == cursor))
    });
    if let Some(line) = cursor {
        top = top.min(line).max((line + 1).saturating_sub(height));
    }
    let largest = lines
        .iter()
        .filter_map(|line| match line {
            Line::Row(item) => Some(item.footprint),
            _ => None,
        })
        .max()
        .unwrap_or_default();
    for (offset, line) in lines.iter().enumerate().skip(top).take(height) {
        let full = Rect {
            y: area.y + (offset - top) as u16,
            height: 1,
            ..area
        };
        match line {
            Line::Section { kind, total } => {
                let name = Text::styled(show::section(*kind), theme.bold());
                put(frame, name, full.inner(Margin::new(1, 0)), area);
                if let Some(memory) = find(&place(Tab::of(*kind), full), Cell::Memory) {
                    let style = theme.heat(*total).patch(theme.bold());
                    let total = Text::styled(total.to_string(), style).right_aligned();
                    put(frame, total, memory.rect(full.y), area);
                }
            }
            Line::Titles(tab) => titles(*tab, theme, frame, full),
            Line::Row(item) => {
                row(state, theme, frame, full, item, largest);
                if Some(offset) == cursor {
                    frame.buffer_mut().set_style(full, theme.cursor());
                }
            }
            Line::More { count, total } => {
                let placed = place(state.tab, full);
                let text = format!("... {count} more under {} (a shows all)", SMALL);
                let memory = find(&placed, Cell::Memory);
                if let (Some(title), Some(memory)) = (find(&placed, Cell::Title), memory) {
                    let across = Rect {
                        width: memory.x.saturating_sub(title.x + 1),
                        ..title.rect(full.y)
                    };
                    put(frame, Text::styled(text, theme.dim()), across, area);
                }
                if let Some(memory) = memory {
                    let total = Text::styled(total.to_string(), theme.dim()).right_aligned();
                    put(frame, total, memory.rect(full.y), area);
                }
            }
        }
    }
}

fn find(placed: &[Placed], cell: Cell) -> Option<&Placed> {
    placed.iter().find(|p| p.column.cell == cell)
}

/// `tab`'s column titles on the one-line `area`, dimmed like the rows when
/// the tab has no action column.
fn titles(tab: Tab, theme: Theme, frame: &mut Frame, area: Rect) {
    let placed = place(tab, area);
    let info_only = find(&placed, Cell::Action).is_none();
    for placed in &placed {
        let heading = columns::heading(placed, info_only, theme);
        put(frame, heading, placed.rect(area.y), area);
    }
}

/// One row in its tab's columns. A row with nothing to choose but keep is
/// dimmed.
fn row(state: &State, theme: Theme, frame: &mut Frame, area: Rect, item: &Item, largest: Bytes) {
    let closed = matches!(&item.what, What::App(app) if app.main.is_none());
    let note = match (item.protected, state.pinned(item)) {
        _ if item.kind() == Kind::System => None,
        (Some(Protected::CurrentSession), _) => Some(("  current session", true)),
        (Some(Protected::NotOurs), _) => Some(("  not ours", true)),
        (None, Some(Pin::Keep)) => Some(("  keep always", false)),
        (None, Some(Pin::Clean)) => Some(("  clean always", false)),
        (None, None) if closed => Some(("  app not running", false)),
        (None, None) if item.tree().is_some_and(|tree| tree.launchd_job.is_some()) => {
            Some(("  launchd job", false))
        }
        (None, None) => None,
    };
    let row = Row {
        item,
        snapshot: &state.snapshot,
        action: state.choice(&item.id()),
        note,
        largest,
    };
    for placed in place(Tab::of(item.kind()), area) {
        put(
            frame,
            columns::cell(&placed, &row, theme),
            placed.rect(area.y),
            area,
        );
    }
    if offered(item) == [Action::Keep] {
        frame.buffer_mut().set_style(area, theme.dim());
    }
}

/// A popup over the list with every non-keep choice, who chose it (`rule`
/// for what the rules preselected, `hand` for the person's own) and what
/// `plan` says it would signal, then the total. Lines that do not fit are
/// left out, with a `... N more` line.
fn confirm(state: &State, theme: Theme, frame: &mut Frame, area: Rect) {
    let pending = &state.pending;
    let width = area.width.saturating_sub(4).min(POPUP_WIDTH);
    let height = (pending.len() as u16).saturating_add(4).min(area.height);
    let popup = area.centered(Constraint::Length(width), Constraint::Length(height));
    frame.render_widget(Clear, popup);
    let question = match state.reboot {
        Some(Reboot::Restart) => " Run these, then restart? ",
        Some(Reboot::DryRun) => " Dry run: print what these would do? ",
        None => " Run these? ",
    };
    let block = rounded(theme).title(Text::styled(question, theme.label()));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let [_, slot_x, _, by_x, _, title_x, _, detail_x, _, size_x, _] = Layout::horizontal([
        Constraint::Length(1),
        Constraint::Length(11),
        Constraint::Length(1),
        Constraint::Length(BY),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(2),
        Constraint::Length(DETAIL),
        Constraint::Length(1),
        Constraint::Length(SIZE),
        Constraint::Length(1),
    ])
    .areas(Rect { height: 1, ..inner });
    let at = |column: Rect, y: u16| Rect { y, ..column };
    let room = usize::from(inner.height).saturating_sub(2);
    let shown = if pending.len() > room {
        room.saturating_sub(1)
    } else {
        pending.len()
    };
    for (offset, p) in pending.iter().take(shown).enumerate() {
        let y = inner.y + offset as u16;
        put(
            frame,
            Text::from(slot(p.action, theme)),
            at(slot_x, y),
            inner,
        );
        let who = match p.by {
            By::Rule => Span::styled("rule", theme.bold()),
            By::Hand => Span::raw("hand"),
        };
        put(frame, Text::from(who), at(by_x, y), inner);
        let (detail, note) = match &p.result {
            Ok((count, _)) => (show::processes(*count), String::new()),
            Err(reason) => ("refused".to_owned(), format!("  {reason}")),
        };
        let room = usize::from(title_x.width).saturating_sub(note.len());
        let title = Text::from(vec![
            Span::raw(clip(&p.title, room)),
            Span::styled(note, theme.alert()),
        ]);
        put(frame, title, at(title_x, y), inner);
        put(frame, Text::raw(detail), at(detail_x, y), inner);
        if let Ok((_, bytes)) = p.result {
            let size = Text::styled(bytes.to_string(), theme.heat(bytes)).right_aligned();
            put(frame, size, at(size_x, y), inner);
        }
    }
    let mut y = inner.y + shown as u16;
    if shown < pending.len() {
        let more = format!("... {} more", pending.len() - shown);
        put(
            frame,
            Text::styled(more, theme.dim()),
            at(title_x, y),
            inner,
        );
        y += 1;
    }
    let (procs, bytes) = pending
        .iter()
        .filter_map(|p| p.result.as_ref().ok())
        .fold((0, Bytes(0)), |(n, b), &(count, bytes)| {
            (n + count, b + bytes)
        });
    let releases = format!("about {bytes} from {}", show::processes(procs));
    let total = match (state.reboot, pending.is_empty()) {
        (Some(Reboot::Restart), true) => " Cleans nothing, then restarts this Mac".to_owned(),
        (Some(Reboot::Restart), false) => format!(" Releases {releases}, then restarts this Mac"),
        (Some(Reboot::DryRun), true) => {
            " Dry run: would clean nothing and restart; does neither".to_owned()
        }
        (Some(Reboot::DryRun), false) => {
            format!(" Dry run: would release {releases} and restart; does neither")
        }
        (None, _) => format!(" Releases {releases}"),
    };
    let line = Rect {
        y: y + 1,
        height: 1,
        ..inner
    };
    put(frame, Text::styled(total, theme.bold()), line, inner);
}

fn status_line(state: &State, theme: Theme, frame: &mut Frame, area: Rect) {
    let chosen = state.chosen();
    if !chosen.is_empty() {
        let bytes = total(chosen.iter().map(|&(item, _)| item));
        let text = format!("{} selected, {bytes} ", chosen.len());
        frame.render_widget(Text::styled(text, theme.bold()).right_aligned(), area);
    }
    if let Some(notice) = &state.notice {
        let text = format!(" {notice}");
        frame.render_widget(Text::styled(text, theme.alert()), area);
        return;
    }
    let text = match state.mode {
        Mode::Filter => format!(" /{}", state.filter),
        _ if !state.filter.is_empty() => format!(" filter: {}  (esc clears)", state.filter),
        _ => {
            let text = match state.reboot {
                Some(Reboot::Restart) => {
                    " A restart follows: enter runs the choices, then restarts this Mac"
                }
                Some(Reboot::DryRun) => {
                    " Dry run: nothing will be cleaned or restarted; enter prints the plan"
                }
                None => return,
            };
            frame.render_widget(Text::styled(text, theme.alert()), area);
            return;
        }
    };
    let width = Span::raw(&text).width() as u16;
    frame.render_widget(Text::raw(text), area);
    if state.mode == Mode::Filter {
        frame.set_cursor_position((area.x + width.min(area.width.saturating_sub(1)), area.y));
    }
}

/// The keys of the mode, each with what it does; the ones that matter
/// least come last.
fn keys(state: &State) -> Vec<(&'static str, &'static str)> {
    match state.mode {
        Mode::Confirm if state.reboot == Some(Reboot::Restart) => {
            vec![
                ("y/enter", "run and restart"),
                ("n/esc", "back"),
                ("q", "quit"),
            ]
        }
        Mode::Confirm if state.reboot == Some(Reboot::DryRun) => {
            vec![
                ("y/enter", "print the dry run"),
                ("n/esc", "back"),
                ("q", "quit"),
            ]
        }
        Mode::Confirm => vec![("y/enter", "run"), ("n/esc", "back"), ("q", "quit")],
        Mode::Filter => vec![
            ("", "type to filter"),
            ("enter", "keep"),
            ("esc", "clear"),
            ("↑↓", "move"),
        ],
        Mode::Browse => vec![
            ("space/←→", "action"),
            ("tab/1-4", "tabs"),
            ("/", "filter"),
            ("a", if state.show_small { "fewer" } else { "all" }),
            ("K/C", "always"),
            ("enter", "run"),
            ("q", "quit"),
            ("g", "graphs"),
            ("[ ]", "window"),
        ],
    }
}

/// As many of the mode's keys as fit in `width`, keys in the accent color
/// and what they do dimmed.
fn hints(state: &State, theme: Theme, width: u16) -> Text<'static> {
    let mut spans = Vec::new();
    let mut used = 0;
    for (key, what) in keys(state) {
        let gap = if spans.is_empty() { " " } else { "  " };
        let text = match key {
            "" => format!("{gap}{what}"),
            key => format!("{gap}{key} {what}"),
        };
        let wide = Span::raw(&text).width();
        if used + wide > usize::from(width) {
            break;
        }
        used += wide;
        let cut = gap.len() + key.len();
        spans.push(Span::styled(text[..cut].to_owned(), theme.key()));
        spans.push(Span::styled(text[cut..].to_owned(), theme.dim()));
    }
    Text::from(spans)
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::crossterm::event::KeyCode;
    use ratatui::style::{Color, Modifier};

    use crate::held::Part;
    use crate::model::{Bytes, DevKey, ItemId, ItemKey, Sample};
    use crate::rules::Pin;
    use crate::tab::Tab;

    use crate::units::{DAY, GIB};

    use crate::fixture::{NOW, listing, procs, server_key, tree};

    use super::super::fixture::{chars, key, rules, size, state, tall};
    use super::super::panel::CHART_TITLE;
    use super::super::state::{CHROME, Event, Mode, Reboot, State, update};
    use super::super::theme::{Colors, Theme};
    use super::view;

    const THEME: Theme = Theme::new(Colors::True);

    fn draw_in(state: &State, theme: Theme, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| view(state, theme, frame)).unwrap();
        terminal
    }

    fn draw(state: &State, width: u16, height: u16) -> Terminal<TestBackend> {
        draw_in(state, THEME, width, height)
    }

    fn buffer(terminal: &Terminal<TestBackend>) -> &Buffer {
        terminal.backend().buffer()
    }

    fn screen(terminal: &Terminal<TestBackend>) -> Vec<String> {
        let buffer = buffer(terminal);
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

    /// The text of a list line between the block's borders, without the
    /// space inside each.
    fn inside(line: &str) -> &str {
        let line = line.strip_prefix("│ ").unwrap_or(line);
        line.trim_end_matches('│').trim_end()
    }

    /// The screen column where `needle` starts on line `y`.
    fn column(lines: &[String], y: usize, needle: &str) -> usize {
        let at = lines[y]
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} in {}", lines[y]));
        lines[y][..at].chars().count()
    }

    /// The screen column right after where `needle` ends on line `y`.
    fn end(lines: &[String], y: usize, needle: &str) -> usize {
        column(lines, y, needle) + needle.chars().count()
    }

    /// Whether the cell under the first `needle` on line `y` is drawn with
    /// the cursor's background.
    fn highlighted(terminal: &Terminal<TestBackend>, y: usize, needle: &str) -> bool {
        let x = column(&screen(terminal), y, needle) as u16;
        let want = THEME.cursor().bg.unwrap();
        buffer(terminal)[(x, y as u16)].bg == want
    }

    /// Sends `event`; these tests read the screen, not the effect.
    fn send(state: &mut State, event: Event) {
        let _ = update(state, event);
    }

    fn press(state: &mut State, code: KeyCode) {
        send(state, key(code));
    }

    /// Shows `id`'s tab, puts the cursor on it and presses Right `presses`
    /// times, failing if the tab or the row is never reached.
    fn choose(state: &mut State, id: &ItemId, presses: usize) {
        let item = state.inventory.items.iter().find(|i| &i.id() == id);
        let tab = Tab::of(item.unwrap().kind());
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
    fn the_top_line_shows_the_wordmark_and_ram_and_the_tab_bar_each_tab() {
        let mut s = tall();
        choose(&mut s, &tree(200), 1);
        choose(&mut s, &tree(460), 1);
        choose(&mut s, &tree(300), 1);
        let terminal = draw(&s, 100, 30);
        let lines = screen(&terminal);
        assert!(lines[0].starts_with("RAMster  RAM "), "{}", lines[0]);
        assert!(
            lines[0].ends_with(" 22.0/24GB  wired 8.0  swap 0M"),
            "{}",
            lines[0]
        );
        let bar = &lines[0]["RAMster  RAM ".len()..];
        let cells = bar.chars().take_while(|&c| c != ' ').count();
        assert!((8..=32).contains(&cells), "a RAM bar: {bar}");
        assert_eq!(
            lines[1],
            " Sessions 1.7G [1] │ Dev 1.0G [2] │ Apps 780M │ System 110M"
        );
        let buffer = buffer(&terminal);
        let shaded: Vec<Color> = (0..7).map(|x| buffer[(x, 0)].fg).collect();
        assert!(shaded.windows(2).all(|w| w[0] != w[1] || w[0] == shaded[3]));
        assert_ne!(shaded[0], shaded[6], "gold to orange");
        assert!((0..7).all(|x| buffer[(x, 0)].modifier.contains(Modifier::BOLD)));
        assert!(highlighted(&terminal, 1, "Sessions"), "the shown tab");
        assert!(!highlighted(&terminal, 1, "Dev"));

        press(&mut s, KeyCode::Char('2'));
        let terminal = draw(&s, 100, 30);
        assert!(highlighted(&terminal, 1, "Dev 1.0G [2]"));
        assert!(!highlighted(&terminal, 1, "Sessions"));
        let lines = screen(&draw(&s, 40, 30));
        assert!(
            lines[0].starts_with("RAMster  RAM 22.0/24GB"),
            "no bar room: {}",
            lines[0]
        );
    }

    #[test]
    fn each_tab_has_its_column_titles_lined_up_with_its_rows() {
        let mut s = tall();
        for (tab, titles, row) in [
            (
                Tab::Sessions,
                vec!["action", "title", "state", "memory"],
                "Refactor billing",
            ),
            (
                Tab::Dev,
                vec!["action", "what", "age", "ports", "memory"],
                "web  server.js",
            ),
            (
                Tab::Apps,
                vec!["action", "app", "processes", "memory"],
                "Chat",
            ),
            (Tab::System, vec!["name", "processes", "memory"], "bigagent"),
        ] {
            press(&mut s, KeyCode::Char(char::from(b'1' + tab as u8)));
            let lines = screen(&draw(&s, 100, 30));
            let y = 3;
            let heads: Vec<&str> = inside(&lines[y]).split_whitespace().collect();
            assert_eq!(heads, titles, "{tab:?}: {}", lines[y]);
            let (at, line) = find(&lines, row);
            let text = column(&lines, at, row);
            let first = column(&lines, y, titles[0]);
            if titles[0] == "action" {
                assert_eq!(column(&lines, at, "["), first, "{tab:?} action: {line}");
                assert_eq!(text, column(&lines, y, titles[1]), "{tab:?} title: {line}");
            } else {
                assert_eq!(text, first, "{tab:?} name: {line}");
            }
            let size = line
                .split_whitespace()
                .find(|w| w.ends_with('M') || w.ends_with('G'));
            let size = size.unwrap();
            assert_eq!(
                end(&lines, at, size),
                end(&lines, y, "memory"),
                "{tab:?}: sizes end under the title: {line}"
            );
        }
        press(&mut s, KeyCode::Char('2'));
        let lines = screen(&draw(&s, 100, 30));
        let (at, server) = find(&lines, "web  server.js");
        assert_eq!(end(&lines, at, "3d"), end(&lines, 3, "age"), "{server}");
        assert_eq!(
            column(&lines, at, ":3000"),
            column(&lines, 3, "ports"),
            "{server}"
        );
        let (at, chat) = {
            press(&mut s, KeyCode::Char('3'));
            let lines = screen(&draw(&s, 100, 30));
            let (at, chat) = find(&lines, "Chat");
            assert_eq!(
                end(&lines, at, " 2 ") - 1,
                end(&lines, 3, "processes"),
                "{chat}"
            );
            (at, chat.to_owned())
        };
        assert!(at > 3, "{chat}");
    }

    #[test]
    fn each_tab_draws_only_its_own_sections_and_rows() {
        let mut s = tall();
        choose(&mut s, &tree(200), 1);
        choose(&mut s, &tree(300), 1);

        let terminal = draw(&s, 100, 34);
        let lines = screen(&terminal);
        let (y, header) = find(&lines, "Agent sessions");
        assert_eq!(y, 4, "under the block's border and the column titles");
        assert!(inside(header).starts_with("Agent sessions") && inside(header).ends_with("1.7G"));
        let (_, session) = find(&lines, "Refactor billing");
        let slot = format!("[{:<9}] Refactor billing", s.choice(&tree(300)).to_string());
        assert!(inside(session).starts_with(&slot), "{session}");
        assert!(
            inside(session).contains("  idle 4d") && session.contains("1000M"),
            "status and idle time once: {session}"
        );
        let (y, mine) = find(&lines, "current session");
        assert!(
            inside(mine).starts_with("[         ] ~/proj  current session"),
            "{mine}"
        );
        let buffer = buffer(&terminal);
        let x = column(&lines, y, "~/proj") as u16;
        assert!(
            buffer[(x, y as u16)].modifier.contains(Modifier::DIM),
            "protected rows are dimmed"
        );
        let (y, _) = find(&lines, "Refactor billing");
        assert!(highlighted(&terminal, y, "Refactor"), "the cursor row");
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
                let line = inside(line);
                assert!(line.starts_with(name) && line.ends_with(total), "{line}");
                y
            })
            .collect();
        assert!(at.is_sorted(), "sections in Kind order: {at:?}");
        let (_, server) = find(&lines, "web  server.js");
        assert!(
            inside(server).starts_with("[kill     ] web  server.js"),
            "{server}"
        );
        assert!(
            server.contains("3d  :3000") && server.contains("350M"),
            "{server}"
        );
        let (_, gradle) = find(&lines, "GradleDaemon 8.8");
        assert!(
            inside(gradle).starts_with("[         ] GradleDaemon 8.8"),
            "{gradle}"
        );
        let (_, more) = find(&lines, "... 1 more under 50M");
        assert!(inside(more).ends_with("8M"), "{more}");
        absent(
            &lines,
            &["Refactor billing", "Agent sessions", "Chat", "bigagent"],
        );

        press(&mut s, KeyCode::Char('3'));
        let lines = screen(&draw(&s, 100, 34));
        let (_, chat) = find(&lines, "Chat");
        assert!(chat.contains(" 2 ") && chat.contains("650M"), "{chat}");
        absent(&lines, &["Refactor billing", "web  server.js", "bigagent"]);

        press(&mut s, KeyCode::Char('4'));
        let terminal = draw(&s, 100, 34);
        let lines = screen(&terminal);
        let (_, system) = find(&lines, "System (info only)");
        assert!(inside(system).ends_with("110M"), "{system}");
        let (y, agent) = find(&lines, "bigagent");
        assert!(!agent.contains('['), "system rows have no action: {agent}");
        assert!(!highlighted(&terminal, y, "bigagent"), "and no cursor");
        let (_, more) = find(&lines, "... 2 more under 50M");
        assert!(inside(more).ends_with("30M"), "{more}");
        absent(&lines, &["Refactor billing", "web  server.js", "Chat"]);
    }

    #[test]
    fn each_row_has_a_bar_against_the_largest_row_of_its_list() {
        let mut s = tall();
        press(&mut s, KeyCode::Char('2'));
        let lines = screen(&draw(&s, 100, 34));
        let bar = |needle: &str| -> usize {
            let (_, line) = find(&lines, needle);
            let after = line.rsplit_once(['M', 'G']).unwrap().1;
            after.chars().filter(|c| "▏▎▍▌▋▊▉█".contains(*c)).count()
        };
        assert_eq!(bar("GradleDaemon"), 8, "the largest fills it");
        assert_eq!(
            bar("web  server.js"),
            5,
            "350 of 600 in eighths: 4 full and a part"
        );
        assert_eq!(bar("worker --queue"), 1);
        let narrow = screen(&draw(&s, 60, 34));
        let (_, line) = find(&narrow, "GradleDaemon");
        assert!(
            !line.contains('█'),
            "bars go first on a narrow terminal: {line}"
        );
    }

    #[test]
    fn the_confirmation_is_a_popup_with_each_choice_its_targets_and_the_total() {
        let mut s = tall();
        choose(&mut s, &tree(200), 1);
        send(&mut s, key(KeyCode::Enter));
        assert_eq!(s.mode, Mode::Confirm);
        let lines = screen(&draw(&s, 100, 30));
        let (top, popup) = find(&lines, "╭ Run these? ─");
        assert!(popup.starts_with("│ "), "over the list: {popup}");
        let (y, server) = find(&lines, "[kill     ] hand web  server.js");
        assert!(
            server.contains("2 processes") && server.contains("350M"),
            "{server}"
        );
        let (total, _) = find(&lines, " Releases about 350M from 2 processes");
        assert!(top < y && y < total);
        find(&lines, "y/enter run");
        let left = column(&lines, top, "╭");
        assert!(left > 1 && left < 50, "centered, inside the list: {popup}");

        send(&mut s, key(KeyCode::Esc));
        choose(&mut s, &tree(300), 1);
        send(&mut s, key(KeyCode::Enter));
        let lines = screen(&draw(&s, 100, 30));
        find(&lines, "web  server.js");
        find(&lines, "Refactor billing");
    }

    #[test]
    fn before_a_restart_the_screen_says_one_follows() {
        let mut s = tall();
        s.reboot = Some(Reboot::Restart);
        let lines = screen(&draw(&s, 100, 30));
        find(
            &lines,
            " A restart follows: enter runs the choices, then restarts this Mac",
        );
        send(&mut s, key(KeyCode::Enter));
        let lines = screen(&draw(&s, 100, 30));
        find(&lines, "╭ Run these, then restart? ─");
        find(&lines, " Cleans nothing, then restarts this Mac");
        find(&lines, "y/enter run and restart");
        send(&mut s, key(KeyCode::Esc));
        choose(&mut s, &tree(200), 1);
        send(&mut s, key(KeyCode::Enter));
        let lines = screen(&draw(&s, 100, 30));
        find(
            &lines,
            " Releases about 350M from 2 processes, then restarts this Mac",
        );
    }

    /// `ramster reboot --dry-run` on a terminal: every line that would speak
    /// of a restart says instead that this is a dry run and that nothing is
    /// cleaned or restarted.
    #[test]
    fn a_dry_run_says_so_and_that_nothing_is_cleaned_or_restarted() {
        let mut s = tall();
        s.reboot = Some(Reboot::DryRun);
        let restart = [
            "A restart follows",
            "then restarts this Mac",
            "then restart?",
            "run and restart",
        ];
        let lines = screen(&draw(&s, 100, 30));
        find(
            &lines,
            " Dry run: nothing will be cleaned or restarted; enter prints the plan",
        );
        absent(&lines, &restart);
        send(&mut s, key(KeyCode::Enter));
        let lines = screen(&draw(&s, 100, 30));
        find(&lines, "╭ Dry run: print what these would do? ─");
        find(
            &lines,
            " Dry run: would clean nothing and restart; does neither",
        );
        find(&lines, "y/enter print the dry run");
        absent(&lines, &restart);
        send(&mut s, key(KeyCode::Esc));
        choose(&mut s, &tree(200), 1);
        send(&mut s, key(KeyCode::Enter));
        let lines = screen(&draw(&s, 100, 30));
        find(
            &lines,
            " Dry run: would release about 350M from 2 processes and restart; does neither",
        );
        absent(&lines, &restart);
    }

    #[test]
    fn the_confirmation_marks_rows_the_rules_chose_apart_from_hand_chosen_ones() {
        let gradle = ItemKey::Dev(DevKey {
            folder: "~/.gradle/daemon/8.8".into(),
            command: "GradleDaemon 8.8".into(),
        });
        let (snapshot, inventory) = listing(procs());
        let pins = rules(&[(&server_key(), Pin::Clean), (&gradle, Pin::Keep)]);
        let mut s = State::new(snapshot, inventory, pins, size(CHROME + 40));
        choose(&mut s, &tree(460), 1);
        send(&mut s, key(KeyCode::Enter));
        assert_eq!(s.mode, Mode::Confirm);

        let lines = screen(&draw(&s, 100, 30));
        let (_, server) = find(&lines, "] rule web  server.js");
        assert!(
            server.contains("[kill     ] rule"),
            "preselected and untouched: {server}"
        );
        let (_, worker) = find(&lines, "worker --queue mail");
        assert!(
            worker.contains("[kill     ] hand worker --queue mail"),
            "{worker}"
        );
        let (_, popup) = find(&lines, "Run these?");
        let x = column(&lines, find(&lines, "Run these?").0, "╭");
        absent(
            &lines
                .iter()
                .map(|l| l.chars().skip(x).collect::<String>())
                .take(20)
                .collect::<Vec<_>>()[..1],
            &["GradleDaemon"],
        );
        assert!(!popup.is_empty());

        send(&mut s, key(KeyCode::Esc));
        choose(&mut s, &tree(200), 1);
        choose(&mut s, &tree(200), 1);
        send(&mut s, key(KeyCode::Enter));
        let lines = screen(&draw(&s, 100, 30));
        let (_, server) = find(&lines, "web  server.js");
        assert!(
            server.contains("[kill     ] hand web  server.js"),
            "changed by hand, even back to the same action: {server}"
        );
    }

    #[test]
    fn a_row_whose_key_is_on_a_list_says_which() {
        let gradle = ItemKey::Dev(DevKey {
            folder: "~/.gradle/daemon/8.8".into(),
            command: "GradleDaemon 8.8".into(),
        });
        let (snapshot, inventory) = listing(procs());
        let pins = rules(&[(&server_key(), Pin::Clean), (&gradle, Pin::Keep)]);
        let mut s = State::new(snapshot, inventory, pins, size(CHROME + 40));
        send(&mut s, key(KeyCode::Char('2')));
        let lines = screen(&draw(&s, 100, 30));
        let (_, server) = find(&lines, "web  server.js");
        assert!(
            inside(server).starts_with("[kill     ] web  server.js  clean always"),
            "{server}"
        );
        let (_, daemon) = find(&lines, "GradleDaemon 8.8");
        assert!(
            inside(daemon).starts_with("[         ] GradleDaemon 8.8  keep always"),
            "{daemon}"
        );
        let (_, worker) = find(&lines, "worker --queue mail");
        assert!(!worker.contains("always"), "{worker}");

        choose(&mut s, &tree(200), 0);
        send(&mut s, key(KeyCode::Char('C')));
        let lines = screen(&draw(&s, 100, 30));
        let (_, server) = find(&lines, "web  server.js");
        assert!(!server.contains("always"), "C took it off: {server}");
    }

    #[test]
    fn a_launchd_job_row_says_so_unless_a_list_has_it() {
        let mut machine = procs();
        let web = machine.iter_mut().find(|p| p.pid.0 == 200).unwrap();
        web.own.as_mut().unwrap().launchd = Some("com.example.web".into());
        let (snapshot, inventory) = listing(machine);
        let mut s = State::new(
            snapshot.clone(),
            inventory.clone(),
            rules(&[]),
            size(CHROME + 40),
        );
        send(&mut s, key(KeyCode::Char('2')));
        let lines = screen(&draw(&s, 100, 30));
        let (_, server) = find(&lines, "web  server.js");
        assert!(
            inside(server).starts_with("[         ] web  server.js  launchd job"),
            "{server}"
        );
        let (_, worker) = find(&lines, "worker --queue mail");
        assert!(!worker.contains("launchd"), "{worker}");

        let pinned = rules(&[(&server_key(), Pin::Clean)]);
        let mut s = State::new(snapshot, inventory, pinned, size(CHROME + 40));
        send(&mut s, key(KeyCode::Char('2')));
        let lines = screen(&draw(&s, 100, 30));
        let (_, server) = find(&lines, "web  server.js");
        assert!(
            inside(server).starts_with("[kill     ] web  server.js  clean always"),
            "the list a person wrote says why it is chosen: {server}"
        );
    }

    #[test]
    fn a_dev_title_styles_its_folder_program_and_ports_apart() {
        let mut machine = procs();
        let web = machine.iter_mut().find(|p| p.pid.0 == 200).unwrap();
        web.own.as_mut().unwrap().args = ["node", "server.js", "127.0.0.1:3000"]
            .map(String::from)
            .to_vec();
        let (snapshot, inventory) = listing(machine);
        let mut s = State::new(snapshot, inventory, rules(&[]), size(CHROME + 40));
        send(&mut s, key(KeyCode::Char('2')));
        send(&mut s, key(KeyCode::Down));
        let terminal = draw(&s, 100, 34);
        let lines = screen(&terminal);
        let (y, line) = find(&lines, "web  server.js :3000");
        let style =
            |needle: &str| buffer(&terminal)[(column(&lines, y, needle) as u16, y as u16)].clone();
        let (folder, program, port) = (style("web"), style("server.js"), style(":3000"));
        assert!(
            folder.fg != program.fg && program.fg != port.fg && folder.fg != port.fg,
            "{line}"
        );
        assert!(program.modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn the_hints_show_keys_in_the_accent_and_what_they_do_dimmed() {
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
            let lines = screen(&draw(&s, 80, 30));
            seen.push(lines.last().unwrap().clone());
            send(&mut s, event);
        }
        let lines = screen(&draw(&s, 80, 30));
        seen.push(lines.last().unwrap().clone());
        for hint in &seen {
            assert!(
                hint.contains("quit") || hint.contains("move"),
                "the mode's own keys fit in 80 columns: {hint}"
            );
        }
        assert!(
            seen.iter().any(|hint| hint.contains("K/C always")),
            "{seen:?}"
        );
        let s = tall();
        let terminal = draw(&s, 120, 30);
        let lines = screen(&terminal);
        let y = lines.len() - 1;
        assert!(
            lines[y].ends_with("q quit  g graphs  [ ] window"),
            "{}",
            lines[y]
        );
        let cell =
            |needle: &str| buffer(&terminal)[(column(&lines, y, needle) as u16, y as u16)].clone();
        assert!(cell("enter").modifier.contains(Modifier::BOLD));
        assert_ne!(cell("enter").fg, Color::Reset, "the key in the accent");
        assert!(cell("run").modifier.contains(Modifier::DIM));
    }

    #[test]
    fn the_filter_shows_matches_from_every_tab_each_section_with_its_titles() {
        let mut s = tall();
        for event in [key(KeyCode::Char('/'))].into_iter().chain(chars("gradle")) {
            send(&mut s, event);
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
        assert!(highlighted(&terminal, 1, "filter: all tabs"));
        assert!(!highlighted(&terminal, 1, "Sessions"), "no tab stands out");

        for _ in 0..6 {
            send(&mut s, key(KeyCode::Backspace));
        }
        for event in chars("tree:").into_iter().chain([key(KeyCode::Enter)]) {
            send(&mut s, event);
        }
        let lines = screen(&draw(&s, 100, 40));
        find(&lines, " filter: tree:");
        find(&lines, " filter: all tabs");
        let (sessions, _) = find(&lines, "Agent sessions");
        let (dev, _) = find(&lines, "Dev servers");
        let heads = |y: usize| inside(&lines[y]).split_whitespace().collect::<Vec<_>>();
        assert_eq!(heads(sessions + 1), ["action", "title", "state", "memory"]);
        assert_eq!(heads(dev + 1), ["action", "what", "age", "ports", "memory"]);
        find(&lines, "Refactor billing");
        find(&lines, "web  server.js");

        send(&mut s, key(KeyCode::Esc));
        let terminal = draw(&s, 100, 30);
        let lines = screen(&terminal);
        assert!(lines[1].starts_with(" Sessions 1.7G │"), "{}", lines[1]);
        assert!(highlighted(&terminal, 1, "Sessions"));
        absent(&lines, &["web  server.js"]);
    }

    #[test]
    fn a_long_list_scrolls_with_the_cursor() {
        let mut s = state(CHROME + 4);
        send(&mut s, key(KeyCode::Char('2')));
        send(&mut s, key(KeyCode::End));
        let lines = screen(&draw(&s, 80, CHROME + 4));
        let (y, worker) = find(&lines, "worker --queue mail");
        assert!(worker.contains("70M"), "{worker}");
        assert!((4..4 + 4).contains(&y), "inside the list area: {lines:?}");
        absent(&lines, &["web  server.js"]);
    }

    /// The text of the release preview's words line.
    fn preview(lines: &[String]) -> String {
        let (_, line) = find(lines, "after cleaning");
        inside(line).to_owned()
    }

    #[test]
    fn the_release_preview_says_what_cleaning_the_chosen_rows_would_release() {
        let mut s = tall();
        let lines = screen(&draw(&s, 120, 47));
        let words = preview(&lines);
        assert!(
            words.starts_with("demand ") && words.contains("  RAM 24.0G  after cleaning "),
            "{words}"
        );
        assert!(words.ends_with(" (-0)"), "{words}");
        let demand = words.split_whitespace().nth(1).unwrap().to_owned();
        assert!(
            words.contains(&format!("after cleaning {demand} (-0)")),
            "{words}"
        );
        find(&lines, "Release preview");
        find(&lines, "numbers are approximate");
        find(&lines, "RAM 24.0G ┘");
        let (_, legend) = find(&lines, "other kernel 8.0G");
        assert!(
            legend.contains("Sessions 1.7G") && legend.contains("░ cleaned"),
            "{legend}"
        );
        assert!(
            !legend.contains("leak"),
            "no leak, no leak in the legend: {legend}"
        );

        choose(&mut s, &tree(200), 1);
        let words = preview(&screen(&draw(&s, 120, 47)));
        assert!(words.ends_with(" (-350M)"), "{words}");
        choose(&mut s, &tree(300), 1);
        let words = preview(&screen(&draw(&s, 120, 47)));
        assert!(words.ends_with(" (-1.3G)"), "{words}");
        for id in [tree(300), tree(200)] {
            choose(&mut s, &id, 0);
            press(&mut s, KeyCode::Char(' '));
        }
        let words = preview(&screen(&draw(&s, 120, 47)));
        assert!(words.ends_with(" (-0)"), "keep again: {words}");
    }

    #[test]
    fn info_only_titles_are_dimmed_and_the_outcome_lights_up_while_a_row_is_chosen() {
        let mut s = tall();
        let style_of = |s: &State, needle: &str| {
            let terminal = draw(s, 120, 47);
            let lines = screen(&terminal);
            let (y, _) = find(&lines, needle);
            buffer(&terminal)[(column(&lines, y, needle) as u16, y as u16)].clone()
        };
        press(&mut s, KeyCode::Char('3'));
        assert!(!style_of(&s, "processes").modifier.contains(Modifier::DIM));
        press(&mut s, KeyCode::Char('4'));
        assert!(
            style_of(&s, "processes").modifier.contains(Modifier::DIM),
            "nothing on System can be chosen"
        );

        let idle = style_of(&s, "after cleaning");
        choose(&mut s, &tree(460), 1);
        let lit = style_of(&s, "after cleaning");
        assert_ne!((idle.fg, idle.modifier), (lit.fg, lit.modifier));
        choose(&mut s, &tree(460), 0);
        press(&mut s, KeyCode::Char(' '));
        let back = style_of(&s, "after cleaning");
        assert_eq!((back.fg, back.modifier), (idle.fg, idle.modifier));
    }

    #[test]
    fn the_chart_titles_what_it_is_and_its_window_and_draws_the_ram_line() {
        let mut s = tall();
        let lines = screen(&draw(&s, 120, 47));
        find(&lines, CHART_TITLE);
        absent(&lines, &["history"]);
        find(&lines, "[ ] last 24 hours");
        find(&lines, "1d ago");
        let (y, ram) = find(&lines, "RAM ─");
        assert!(ram.contains("───"), "{ram}");
        assert!(y > find(&lines, CHART_TITLE).0);
        send(&mut s, key(KeyCode::Char(']')));
        let lines = screen(&draw(&s, 120, 47));
        find(&lines, "[ ] last 7 days");
        find(&lines, "7d ago");
        send(&mut s, key(KeyCode::Char(']')));
        let lines = screen(&draw(&s, 120, 47));
        find(&lines, "[ ] since boot");
        find(&lines, "boot, 10d ago");
    }

    /// Where `●` is drawn below the chart's title, top to bottom.
    fn dots(lines: &[String]) -> Vec<(usize, usize)> {
        let below = find(lines, CHART_TITLE).0;
        let on = |(y, line): (usize, &String)| {
            let at = line.chars().enumerate().filter(|&(_, c)| c == '●');
            at.map(move |(x, _)| (x, y)).collect::<Vec<_>>()
        };
        lines.iter().enumerate().skip(below).flat_map(on).collect()
    }

    #[test]
    fn the_chart_dots_the_samples_in_its_window_and_the_legend_names_them_only_then() {
        let two_days_ago = Sample {
            at: NOW - 2 * DAY,
            boot: NOW - 10 * DAY,
            ram: Bytes(24 * GIB),
            wired: Bytes(9 * GIB),
            compressed: Bytes(0),
            swap_used: Bytes(0),
            leak: Bytes(3 * GIB),
            other_kernel: Bytes(6 * GIB),
            sessions: Bytes(4 * GIB),
            dev: Bytes(GIB),
            apps: Bytes(15 * GIB),
            system: Bytes(GIB),
            demand: Bytes(30 * GIB),
        };
        let just_now = Sample {
            at: NOW - 30,
            ..two_days_ago
        };
        let mut s = tall();
        absent(&screen(&draw(&s, 120, 47)), &["measured", "●"]);
        send(&mut s, Event::Samples(vec![two_days_ago, just_now]));
        let lines = screen(&draw(&s, 120, 47));
        find(&lines, "[ ] last 24 hours");
        absent(&lines, &["measured", "●"]);

        send(&mut s, key(KeyCode::Char(']')));
        let terminal = draw(&s, 120, 47);
        let lines = screen(&terminal);
        let (_, legend) = find(&lines, "░ cleaned");
        assert!(
            inside(legend).ends_with("░ cleaned  ● measured"),
            "{legend}"
        );
        let drawn = dots(&lines);
        assert_eq!(drawn.len(), 2, "its demand and its leak: {drawn:?}");
        let ((x, demand), (leak_x, leak)) = (drawn[0], drawn[1]);
        assert_eq!(x, leak_x, "in one column");
        assert!(demand < leak, "the demand above the leak");
        let axis = find(&lines, "7d ago").0;
        let (left, right) = (column(&lines, axis, "7d ago"), end(&lines, axis, "now"));
        assert_eq!(
            x,
            left + (5 * (right - left)).div_ceil(7) - 1,
            "5 of the 7 days across"
        );
        assert!(
            lines[demand].contains(" 30.0G"),
            "the scale reaches the measured demand: {}",
            lines[demand]
        );
        let cell = |y: usize| buffer(&terminal)[(x as u16, y as u16)].clone();
        let (_, over_kernel) = THEME.measured(Some(Part::Kernel));
        let (_, over_nothing) = THEME.measured(None);
        assert_eq!(
            (cell(leak).fg, cell(leak).bg),
            (over_kernel.fg.unwrap(), over_kernel.bg.unwrap()),
            "a dot in the stack keeps the stack's color behind it"
        );
        assert_eq!(cell(demand).fg, over_nothing.fg.unwrap());

        let lines = screen(&draw(&s, 80, 24));
        find(&lines, "after cleaning");
        absent(&lines, &[CHART_TITLE, "measured"]);
        let terminal = draw_in(&s, Theme::new(Colors::None), 120, 47);
        assert_eq!(dots(&screen(&terminal)).len(), 2, "no color, still dots");
    }

    #[test]
    fn g_hides_the_panel_and_a_short_terminal_hides_it_by_itself() {
        let mut s = tall();
        let lines = screen(&draw(&s, 120, 47));
        find(&lines, "Release preview");
        find(&lines, CHART_TITLE);

        send(&mut s, key(KeyCode::Char('g')));
        let lines = screen(&draw(&s, 120, 47));
        absent(&lines, &["Release preview", CHART_TITLE, "after cleaning"]);
        find(&lines, "g shows graphs");
        send(&mut s, key(KeyCode::Char('g')));
        let lines = screen(&draw(&s, 120, 47));
        find(&lines, "Release preview");

        let lines = screen(&draw(&s, 80, 24));
        find(&lines, "after cleaning");
        absent(&lines, &[CHART_TITLE]);
        let lines = screen(&draw(&s, 80, 20));
        absent(&lines, &["Release preview", "after cleaning", CHART_TITLE]);
        absent(&lines, &["g shows graphs"]);
        let lines = screen(&draw(&s, 59, 47));
        absent(&lines, &["Release preview"]);
    }

    #[test]
    fn each_palette_draws_in_its_own_colors_and_no_color_in_none() {
        let mut s = tall();
        choose(&mut s, &tree(200), 1);
        let colors = |theme: Theme| -> Vec<Color> {
            let terminal = draw_in(&s, theme, 120, 47);
            let buffer = buffer(&terminal);
            buffer
                .content()
                .iter()
                .flat_map(|cell| [cell.fg, cell.bg])
                .filter(|&c| c != Color::Reset)
                .collect()
        };
        let rgb = |c: &Color| matches!(c, Color::Rgb(..));
        let indexed = |c: &Color| matches!(c, Color::Indexed(_));
        let truecolor = colors(Theme::new(Colors::True));
        assert!(!truecolor.is_empty() && truecolor.iter().all(rgb));
        let palette = colors(Theme::new(Colors::Indexed));
        assert!(!palette.is_empty() && palette.iter().all(indexed));
        assert_eq!(colors(Theme::new(Colors::None)), [], "no color at all");

        let terminal = draw_in(&s, Theme::new(Colors::None), 120, 47);
        let lines = screen(&terminal);
        let (y, _) = find(&lines, "web  server.js");
        let cell = &buffer(&terminal)[(column(&lines, y, "web") as u16, y as u16)];
        assert!(cell.modifier.contains(Modifier::REVERSED), "the cursor row");
    }

    #[test]
    fn tiny_terminals_draw_without_panicking() {
        let mut filtering = tall();
        for event in [key(KeyCode::Char('/'))].into_iter().chain(chars("web")) {
            send(&mut filtering, event);
        }
        let mut confirming = tall();
        for _ in 0..3 {
            send(&mut confirming, key(KeyCode::Char('a')));
        }
        choose(&mut confirming, &tree(200), 1);
        choose(&mut confirming, &tree(300), 1);
        choose(&mut confirming, &tree(460), 1);
        send(&mut confirming, key(KeyCode::Enter));
        assert_eq!(confirming.mode, Mode::Confirm);
        let mut dev = tall();
        send(&mut dev, key(KeyCode::Char('2')));
        send(&mut dev, key(KeyCode::End));
        let mut system = tall();
        send(&mut system, key(KeyCode::Char('4')));
        send(&mut system, key(KeyCode::End));
        let mut boot = tall();
        send(&mut boot, key(KeyCode::Char('[')));

        for state in [tall(), filtering, confirming, dev, system, boot] {
            for theme in [Colors::True, Colors::Indexed, Colors::None].map(Theme::new) {
                for (width, height) in [
                    (0, 0),
                    (1, 1),
                    (3, 40),
                    (39, 30),
                    (40, 4),
                    (40, 7),
                    (40, 8),
                    (41, 9),
                    (40, 60),
                    (60, 21),
                    (60, 30),
                    (61, 35),
                    (200, 6),
                    (200, 60),
                    (300, 200),
                    (12, 2),
                ] {
                    let lines = screen(&draw_in(&state, theme, width, height));
                    assert_eq!(lines.len(), usize::from(height));
                }
            }
        }
        let lines = screen(&draw(&tall(), 39, 10));
        assert_eq!(lines[0], "Terminal too small");
        let lines = screen(&draw(&tall(), 40, CHROME));
        assert_eq!(lines[0], "Terminal too small");
    }
}
