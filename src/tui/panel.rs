//! The panel under the list: what cleaning the chosen rows would release,
//! and the memory held now placed at the time each holder started, with the
//! history's measured samples over it. Both draw `held`'s numbers and change
//! the moment a choice does.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding};

use crate::held::{self, Held, PARTS, Part, Window};
use crate::model::{Action, Bytes, ItemId};
use crate::show::dur;
use crate::tab::Tab;

use super::state::State;
use super::theme::Theme;

pub const CHART_TITLE: &str =
    "Memory held now, placed at the time each holder started, leak estimated";
/// The chart's y labels and the space after them.
const GUTTER: u16 = 7;

/// The preview in the top `preview` rows of `area`, the chart in the rest.
/// The legend names the measured dots only while the chart shows one.
pub fn draw(state: &State, theme: Theme, frame: &mut Frame, area: Rect, preview: u16) {
    let preview = Rect {
        height: preview.min(area.height),
        ..area
    };
    let chart = Rect {
        y: area.y + preview.height,
        height: area.height - preview.height,
        ..area
    };
    let measured = if chart.is_empty() {
        false
    } else {
        draw_chart(state, theme, frame, chart)
    };
    if !preview.is_empty() {
        draw_preview(state, theme, frame, preview, measured);
    }
}

/// The rows `state` would clean: those chosen for anything but keep.
fn chosen(state: &State) -> impl Fn(&ItemId) -> bool {
    |id| state.choice(id) != Action::Keep
}

/// The blocks the list, the panel and the confirmation sit in.
pub fn rounded(theme: Theme) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.border())
}

fn block(theme: Theme, title: &str) -> Block<'static> {
    rounded(theme).title(Line::styled(format!(" {title} "), theme.label()))
}

/// A key and what it does, for a block's bottom border.
pub fn hint(theme: Theme, key: &str, what: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!(" {key}"), theme.key()),
        Span::styled(format!(" {what} "), theme.dim()),
    ])
    .right_aligned()
}

/// A stacked bar of the memory demand with a mark at physical RAM, a
/// legend, and the numbers in words. The legend has the chart's measured
/// dots when `measured`.
fn draw_preview(state: &State, theme: Theme, frame: &mut Frame, area: Rect, measured: bool) {
    let block = block(theme, "Release preview")
        .title(Line::styled(" numbers are approximate ", theme.dim()).right_aligned())
        .title_bottom(hint(theme, "g", "hides graphs"))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let held = held::now(&state.snapshot, &state.inventory, chosen(state));
    let ram = state.inventory.host.ram.0;
    let width = inner.width;
    let rows: Vec<Rect> = (0..inner.height)
        .map(|at| Rect::new(inner.x, inner.y + at, width, 1))
        .collect();
    let Some(&bar) = rows.first() else {
        return;
    };
    let scale = held.demand().max(ram);
    let cells = cells(&pieces(&held, false), scale, width);
    let mark = mark(ram, scale, width);
    let buffer = frame.buffer_mut();
    for (at, cell) in cells.iter().enumerate() {
        let Some(&(part, removed)) = cell.as_ref() else {
            continue;
        };
        let (symbol, style) = theme.part(part, removed);
        if let Some(c) = buffer.cell_mut((bar.x + at as u16, bar.y)) {
            c.set_symbol(symbol).set_style(style);
        }
    }
    if let Some(x) = mark
        && let Some(c) = buffer.cell_mut((bar.x + x, bar.y))
    {
        let under = cells[usize::from(x)].map(|(part, _)| part);
        c.set_symbol("┃").set_style(theme.line(under));
    }
    if let (Some(&label), Some(x)) = (rows.get(1), mark) {
        let text = format!("└ RAM {}", Bytes(ram));
        let room = width.saturating_sub(x);
        let (x, text) = match Span::raw(&text).width() as u16 <= room {
            true => (x, text),
            false => {
                let text = format!("RAM {} ┘", Bytes(ram));
                (x.saturating_sub(Span::raw(&text).width() as u16 - 1), text)
            }
        };
        let label = Rect {
            x: label.x + x,
            width: width - x,
            ..label
        };
        frame.render_widget(Line::styled(text, theme.line(None)), label);
    }
    if let Some(&row) = rows.get(2) {
        frame.render_widget(legend(&held, theme, width, measured), row);
    }
    if let Some(&row) = rows.get(3) {
        frame.render_widget(words(&held, ram, theme), row);
    }
}

/// The parts with their colors and sizes, or without the sizes when they
/// do not fit in `width`, then the shading of what cleaning removes and,
/// when `measured`, the dot of a measured sample.
fn legend(held: &Held, theme: Theme, width: u16, measured: bool) -> Line<'static> {
    let line = |sizes: bool| {
        let mut spans = Vec::new();
        for part in PARTS {
            let bytes = held.kept(part) + held.removed(part);
            if part == Part::Leak && bytes == 0 {
                continue;
            }
            let (symbol, style) = theme.part(part, false);
            spans.push(Span::styled(symbol, style));
            let text = match sizes {
                true => format!(" {} {}  ", name(part), Bytes(bytes)),
                false => format!(" {}  ", name(part)),
            };
            spans.push(Span::raw(text));
        }
        let (symbol, _) = theme.part(Part::Tab(Tab::Sessions), true);
        spans.push(Span::raw(format!("{symbol} cleaned")));
        if measured {
            let (symbol, style) = theme.measured(None);
            spans.push(Span::raw("  "));
            spans.push(Span::styled(symbol, style));
            spans.push(Span::raw(" measured"));
        }
        Line::from(spans)
    };
    let full = line(true);
    match full.width() <= usize::from(width) {
        true => full,
        false => line(false),
    }
}

fn name(part: Part) -> &'static str {
    match part {
        Part::Leak => "leak",
        Part::Kernel => "other kernel",
        Part::Tab(tab) => tab.name(),
    }
}

/// `demand 41.6G  RAM 24.0G  after cleaning 40.6G (-1.0G)`, `(-0)` when
/// nothing is chosen; the outcome lights up while something is.
fn words(held: &Held, ram: u64, theme: Theme) -> Line<'static> {
    let released = match held.released() {
        0 => "0".to_owned(),
        bytes => Bytes(bytes).to_string(),
    };
    Line::from(vec![
        Span::raw("demand "),
        Span::styled(
            Bytes(held.demand()).to_string(),
            theme.heat(Bytes(held.demand())),
        ),
        Span::raw("  RAM "),
        Span::raw(Bytes(ram).to_string()),
        Span::raw("  "),
        Span::styled(
            format!("after cleaning {} (-{released})", Bytes(held.after())),
            theme.outcome(held.released() > 0),
        ),
    ])
}

/// What holds memory bottom to top, or left to right: each part as it
/// stays after cleaning, with what cleaning removes from a tab right after
/// it, or on top of everything when `removed_last`.
fn pieces(held: &Held, removed_last: bool) -> Vec<(Part, bool, u64)> {
    let kept = PARTS.iter().map(|&part| (part, false, held.kept(part)));
    let removed = |part: Part| (part, true, held.removed(part));
    match removed_last {
        true => kept
            .chain(PARTS.iter().map(|&part| removed(part)))
            .collect(),
        false => kept.flat_map(|piece| [piece, removed(piece.0)]).collect(),
    }
}

/// The piece that holds byte `at` of the stack, if the stack reaches it.
fn piece_at(pieces: &[(Part, bool, u64)], at: u128) -> Option<(Part, bool)> {
    let mut end = 0u128;
    for &(part, removed, bytes) in pieces {
        end += u128::from(bytes);
        if at < end {
            return Some((part, removed));
        }
    }
    None
}

/// Each of `width` cells across `scale` bytes, by the piece that holds its
/// middle. A piece cleaning would remove gets a cell even when it is
/// smaller than one, so choosing a row always shows.
fn cells(pieces: &[(Part, bool, u64)], scale: u64, width: u16) -> Vec<Option<(Part, bool)>> {
    let (width, scale) = (u128::from(width), u128::from(scale.max(1)));
    let mut cells: Vec<Option<(Part, bool)>> = (0..width)
        .map(|at| piece_at(pieces, (2 * at + 1) * scale / (2 * width)))
        .collect();
    let mut start = 0u128;
    for &(part, removed, bytes) in pieces {
        let shown = cells.contains(&Some((part, removed)));
        if removed && bytes > 0 && !shown && width > 0 {
            let at = (start * width / scale).min(width - 1);
            cells[at as usize] = Some((part, true));
        }
        start += u128::from(bytes);
    }
    cells
}

/// The cell `ram` falls in, `width` cells across `scale` bytes.
fn mark(ram: u64, scale: u64, width: u16) -> Option<u16> {
    let at = u128::from(ram) * u128::from(width) / u128::from(scale.max(1));
    (width > 0).then(|| (at as u16).min(width - 1))
}

/// Stacked columns of the memory held now, each holder from its start;
/// what cleaning would remove stacked on top, so the solid shape is what
/// stays, and shown in a cell even when it is smaller than one. A line
/// marks physical RAM. Over them, a dot at the demand and one at the leak
/// of the latest sample in each column. Whether it drew a dot.
fn draw_chart(state: &State, theme: Theme, frame: &mut Frame, area: Rect) -> bool {
    let block = block(theme, CHART_TITLE)
        .title_bottom(hint(theme, "[ ]", state.window.label()))
        .padding(Padding::right(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 2 || inner.width <= GUTTER {
        return false;
    }
    let plot = Rect {
        x: inner.x + GUTTER,
        width: inner.width - GUTTER,
        height: inner.height - 1,
        ..inner
    };
    let series = held::series(
        &state.snapshot,
        &state.inventory,
        chosen(state),
        state.window,
        plot.width,
    );
    let measured = held::measured(&state.samples, series.from, series.to, plot.width);
    let demands = series.columns.iter().map(Held::demand);
    let top = demands
        .chain(measured.iter().flatten().map(|sample| sample.demand.0))
        .max()
        .unwrap_or(0);
    let top = u128::from(top.max(series.ram).max(1));
    let rows = u128::from(plot.height);
    let row_of = |bytes: u64| (u128::from(bytes) * rows / top).min(rows - 1) as u16;
    let ram_row = row_of(series.ram);
    let buffer = frame.buffer_mut();
    for (column, (held, sample)) in series.columns.iter().zip(&measured).enumerate() {
        let pieces = pieces(held, true);
        let mut drawn: Vec<Option<(Part, bool)>> = (0..u128::from(plot.height))
            .map(|row| piece_at(&pieces, (2 * row + 1) * top / (2 * rows)))
            .collect();
        let going = pieces
            .iter()
            .find(|&&(_, removed, bytes)| removed && bytes > 0);
        if let Some(&(part, ..)) = going
            && !drawn.iter().any(|cell| matches!(cell, Some((_, true))))
        {
            drawn[usize::from(row_of(held.after()))] = Some((part, true));
        }
        let x = plot.x + column as u16;
        for (row, &piece) in (0..plot.height).zip(&drawn) {
            let y = plot.bottom() - 1 - row;
            let Some(cell) = buffer.cell_mut((x, y)) else {
                continue;
            };
            if row == ram_row {
                cell.set_symbol("─")
                    .set_style(theme.line(piece.map(|(part, _)| part)));
            } else if let Some((part, removed)) = piece {
                let (symbol, style) = theme.part(part, removed);
                cell.set_symbol(symbol).set_style(style);
            }
        }
        for bytes in sample.iter().flat_map(|s| [s.leak, s.demand]) {
            let row = row_of(bytes.0);
            let under = drawn[usize::from(row)].map(|(part, _)| part);
            if let Some(cell) = buffer.cell_mut((x, plot.bottom() - 1 - row)) {
                let (symbol, style) = theme.measured(under);
                cell.set_symbol(symbol).set_style(style);
            }
        }
    }
    let labels = [
        (plot.height - 1, Bytes(top as u64).to_string()),
        (0, "0".to_owned()),
        (ram_row, "RAM".to_owned()),
    ];
    for (at, (row, text)) in labels.iter().enumerate() {
        if labels[at + 1..].iter().any(|(later, _)| later == row) {
            continue;
        }
        let label = Rect::new(inner.x, plot.bottom() - 1 - row, GUTTER - 1, 1);
        frame.render_widget(
            Line::styled(text.clone(), theme.dim()).right_aligned(),
            label,
        );
    }
    let axis = Rect {
        y: plot.bottom(),
        height: 1,
        ..plot
    };
    let span = series.to - series.from;
    let start = match state.window {
        Window::Boot => format!("boot, {} ago", dur(span)),
        _ => format!("{} ago", dur(span)),
    };
    let middle = format!("{} ago", dur(span / 2));
    for line in [
        Line::raw(start).left_aligned(),
        Line::raw(middle).centered(),
        Line::raw("now").right_aligned(),
    ] {
        frame.render_widget(line.style(theme.dim()), axis);
    }
    measured.iter().any(Option::is_some)
}

#[cfg(test)]
mod tests {
    use crate::held::Part;
    use crate::tab::Tab;
    use crate::units::{GIB, MB};

    use super::{cells, mark, piece_at};

    #[test]
    fn the_bar_draws_each_piece_by_its_share_and_never_hides_a_removal() {
        let sessions = Part::Tab(Tab::Sessions);
        let pieces = [
            (Part::Leak, false, 2 * GIB),
            (sessions, false, 2 * GIB),
            (sessions, true, MB),
        ];
        let drawn = cells(&pieces, 8 * GIB, 8);
        assert_eq!(
            drawn,
            [
                Some((Part::Leak, false)),
                Some((Part::Leak, false)),
                Some((sessions, false)),
                Some((sessions, false)),
                Some((sessions, true)),
                None,
                None,
                None,
            ],
            "1M is under a cell yet shows where it starts"
        );
        assert_eq!(mark(8 * GIB, 8 * GIB, 8), Some(7), "RAM at the end");
        assert_eq!(mark(4 * GIB, 8 * GIB, 8), Some(4));
        assert_eq!(mark(GIB, GIB, 0), None);
        assert_eq!(
            piece_at(&pieces, u128::from(4 * GIB)),
            Some((sessions, true))
        );
        assert_eq!(piece_at(&pieces, u128::from(5 * GIB)), None);
    }
}
