//! Every color and text style the TUI uses. Hamster fur: golden yellow,
//! amber, orange, tan and brown, with red kept for what cannot be cleaned
//! and for destructive actions.

use std::ffi::OsStr;

use ratatui::style::{Color, Modifier, Style};

use crate::held::Part;
use crate::model::{Action, Bytes};
use crate::tab::Tab;
use crate::title::Role;

/// How many colors the terminal shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colors {
    /// 24-bit color.
    True,
    /// The xterm 256-color palette.
    Indexed,
    /// No color: bold, dim, reverse and underline only.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    colors: Colors,
}

/// Text is drawn only in hues readable on dark and light backgrounds alike,
/// at least 3:1 against both black and white: gold, deep orange, brown and
/// red. Amber, orange and tan fill bars and backgrounds, and ink is the text
/// on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hue {
    Gold,
    Amber,
    Orange,
    Deep,
    Tan,
    Brown,
    Red,
    Ink,
}

impl Hue {
    /// sRGB, and the xterm 256 color that stands in for it.
    const fn rgb(self) -> ([u8; 3], u8) {
        match self {
            Hue::Gold => ([0xB8, 0x86, 0x0B], 136),
            Hue::Amber => ([0xE9, 0xB4, 0x4C], 179),
            Hue::Orange => ([0xF2, 0x99, 0x4A], 209),
            Hue::Deep => ([0xD9, 0x72, 0x2B], 166),
            Hue::Tan => ([0xD8, 0xA4, 0x7F], 180),
            Hue::Brown => ([0xA0, 0x70, 0x3F], 137),
            Hue::Red => ([0xE5, 0x48, 0x4D], 167),
            Hue::Ink => ([0x2B, 0x1A, 0x0E], 234),
        }
    }
}

/// Where memory sizes turn from gold to deep orange to red.
const HEAT: [(Bytes, Hue); 2] = [(Bytes(512 << 20), Hue::Gold), (Bytes(2 << 30), Hue::Deep)];
/// Where ages and idle times turn gold, then deep orange, then bold.
const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;
const WEEK: u64 = 7 * DAY;

/// A part of physical memory in the header's RAM bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ram {
    Wired,
    Compressed,
    App,
    Free,
}

const PLAIN: Style = Style::new();
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
const DIM: Style = Style::new().add_modifier(Modifier::DIM);
const ITALIC: Style = Style::new().add_modifier(Modifier::ITALIC);
const FULL: &str = "█";
/// What cleaning would remove, in the bar and the chart.
const GOING: &str = "░";
/// A measured sample on the chart.
const DOT: &str = "●";

impl Theme {
    pub const fn new(colors: Colors) -> Self {
        Theme { colors }
    }

    /// The palette the environment asks for, given the values of
    /// `NO_COLOR` and `COLORTERM`: none when `NO_COLOR` is not empty, true
    /// color when `COLORTERM` is `truecolor` or `24bit`, else 256 colors.
    pub fn detect(no_color: Option<&OsStr>, colorterm: Option<&OsStr>) -> Self {
        let colors = if no_color.is_some_and(|v| !v.is_empty()) {
            Colors::None
        } else if colorterm.is_some_and(|v| v == "truecolor" || v == "24bit") {
            Colors::True
        } else {
            Colors::Indexed
        };
        Theme::new(colors)
    }

    fn color(self, hue: Hue) -> Option<Color> {
        let ([r, g, b], index) = hue.rgb();
        match self.colors {
            Colors::True => Some(Color::Rgb(r, g, b)),
            Colors::Indexed => Some(Color::Indexed(index)),
            Colors::None => None,
        }
    }

    /// `style` in `hue`, or with `bare` instead when there are no colors.
    fn tint(self, style: Style, hue: Hue, bare: Style) -> Style {
        match self.color(hue) {
            Some(color) => style.fg(color),
            None => style.patch(bare),
        }
    }

    /// Dark text on `hue`, or `bare` when there are no colors.
    fn badge(self, hue: Hue, bare: Style) -> Style {
        match (self.color(Hue::Ink), self.color(hue)) {
            (Some(ink), Some(back)) => BOLD.fg(ink).bg(back),
            _ => bare,
        }
    }

    pub const fn plain(self) -> Style {
        PLAIN
    }

    pub const fn bold(self) -> Style {
        BOLD
    }

    /// What matters less: hint descriptions, rows that can only keep.
    pub const fn dim(self) -> Style {
        DIM
    }

    /// Letter `at` of a word `of` letters long, shaded from gold to deep orange.
    pub fn wordmark(self, at: usize, of: usize) -> Style {
        let ([r0, g0, b0], _) = Hue::Gold.rgb();
        let ([r1, g1, b1], _) = Hue::Deep.rgb();
        let mix = |from: u8, to: u8| {
            let span = of.saturating_sub(1).max(1) as i32;
            let at = at.min(of.saturating_sub(1)) as i32;
            (i32::from(from) + (i32::from(to) - i32::from(from)) * at / span) as u8
        };
        let (r, g, b) = (mix(r0, r1), mix(g0, g1), mix(b0, b1));
        match self.colors {
            Colors::True => BOLD.fg(Color::Rgb(r, g, b)),
            Colors::Indexed => BOLD.fg(Color::Indexed(xterm(r, g, b))),
            Colors::None => BOLD,
        }
    }

    /// A memory size by how big it is: gold, deep orange, then red.
    pub fn heat(self, bytes: Bytes) -> Style {
        match HEAT.iter().find(|(under, _)| bytes < *under) {
            Some(&(_, hue)) => self.tint(PLAIN, hue, PLAIN),
            None => self.tint(PLAIN, Hue::Red, BOLD),
        }
    }

    /// An age or an idle time: warmer the longer it is.
    pub fn warmth(self, secs: u64) -> Style {
        match secs {
            0..HOUR => PLAIN,
            HOUR..DAY => self.tint(PLAIN, Hue::Gold, PLAIN),
            DAY..WEEK => self.tint(PLAIN, Hue::Deep, PLAIN),
            _ => self.tint(BOLD, Hue::Deep, BOLD),
        }
    }

    /// A session at work.
    pub fn busy(self) -> Style {
        self.badge(Hue::Amber, BOLD.add_modifier(Modifier::REVERSED))
    }

    /// A piece of a dev process's title.
    pub fn role(self, role: Role) -> Style {
        match role {
            Role::Folder => self.tint(PLAIN, Hue::Brown, DIM),
            Role::Program => BOLD,
            Role::Port => self.tint(
                PLAIN,
                Hue::Deep,
                Style::new().add_modifier(Modifier::UNDERLINED),
            ),
            Role::Arg | Role::Gap => PLAIN,
        }
    }

    /// An action slot: red for what ends something, gold for what brings
    /// it back, keep unstyled.
    pub fn action(self, action: Action) -> Style {
        match action {
            Action::Keep => PLAIN,
            Action::Hibernate | Action::Restart => self.tint(BOLD, Hue::Gold, BOLD),
            Action::Kill | Action::Close | Action::Quit => {
                self.tint(BOLD, Hue::Red, BOLD.add_modifier(Modifier::UNDERLINED))
            }
        }
    }

    /// A note after a row's title; red when it says the row cannot be cleaned.
    pub fn note(self, cannot_clean: bool) -> Style {
        match (cannot_clean, self.colors) {
            (_, Colors::None) => DIM,
            (true, _) => self.tint(ITALIC, Hue::Red, DIM),
            (false, _) => ITALIC,
        }
    }

    /// Column titles, dimmed over a list nothing in which can be chosen.
    pub fn heading(self, info_only: bool) -> Style {
        let style = self.tint(BOLD, Hue::Brown, BOLD.add_modifier(Modifier::UNDERLINED));
        match info_only {
            true => style.patch(DIM),
            false => style,
        }
    }

    /// What memory would be left after cleaning: lit while some row is
    /// chosen.
    pub fn outcome(self, chosen: bool) -> Style {
        match chosen {
            true => self.tint(BOLD, Hue::Deep, BOLD.add_modifier(Modifier::UNDERLINED)),
            false => BOLD,
        }
    }

    pub fn border(self) -> Style {
        self.tint(PLAIN, Hue::Brown, PLAIN)
    }

    /// Block titles.
    pub fn label(self) -> Style {
        self.tint(BOLD, Hue::Deep, BOLD)
    }

    /// A key in the hints.
    pub fn key(self) -> Style {
        self.tint(BOLD, Hue::Deep, BOLD)
    }

    pub fn tab(self, current: bool) -> Style {
        match current {
            true => self.badge(Hue::Orange, BOLD.add_modifier(Modifier::REVERSED)),
            false => PLAIN,
        }
    }

    /// The row under the cursor, laid over what the row draws.
    pub fn cursor(self) -> Style {
        match (self.color(Hue::Ink), self.color(Hue::Orange)) {
            (Some(ink), Some(back)) => Style::new().fg(ink).bg(back),
            _ => Style::new().add_modifier(Modifier::REVERSED),
        }
    }

    /// Refusals and errors.
    pub fn alert(self) -> Style {
        self.tint(PLAIN, Hue::Red, BOLD)
    }

    /// A cell of the header's RAM bar.
    pub fn ram(self, ram: Ram) -> (&'static str, Style) {
        let (hue, bare) = match ram {
            Ram::Free => return (GOING, DIM),
            Ram::Wired => (Hue::Brown, FULL),
            Ram::Compressed => (Hue::Deep, "▓"),
            Ram::App => (Hue::Amber, "▒"),
        };
        match self.color(hue) {
            Some(color) => (FULL, PLAIN.fg(color)),
            None => (bare, PLAIN),
        }
    }

    /// A cell of `part` in the release preview and the chart: full while
    /// it stays after cleaning, shaded where cleaning would remove it.
    pub fn part(self, part: Part, removed: bool) -> (&'static str, Style) {
        if let Some(color) = self.color(part_hue(part)) {
            return (if removed { GOING } else { FULL }, PLAIN.fg(color));
        }
        let style = match part {
            Part::Tab(Tab::Dev | Tab::System) => DIM,
            _ => PLAIN,
        };
        let symbol = match (part, removed) {
            (_, true) => GOING,
            (Part::Leak, _) => "▓",
            (Part::Kernel, _) => "▒",
            (Part::Tab(_), _) => FULL,
        };
        (symbol, style)
    }

    /// A sample's measured demand or leak on the chart, drawn over a cell
    /// of `under`: a dot, never a block like the stack, dark on the color of
    /// what it covers or gold where nothing is.
    pub fn measured(self, under: Option<Part>) -> (&'static str, Style) {
        let back = under.and_then(|part| self.color(part_hue(part)));
        let style = match (self.color(Hue::Ink), back) {
            (Some(ink), Some(back)) => BOLD.fg(ink).bg(back),
            _ => self.tint(BOLD, Hue::Gold, BOLD),
        };
        (DOT, style.remove_modifier(Modifier::DIM))
    }

    /// The line at physical RAM size, drawn over a cell of `under`.
    pub fn line(self, under: Option<Part>) -> Style {
        let style = self.tint(BOLD, Hue::Red, BOLD);
        match under.and_then(|part| self.color(part_hue(part))) {
            Some(back) => style.bg(back),
            None => style,
        }
    }
}

const fn part_hue(part: Part) -> Hue {
    match part {
        Part::Leak => Hue::Red,
        Part::Kernel => Hue::Brown,
        Part::Tab(Tab::Sessions) => Hue::Orange,
        Part::Tab(Tab::Dev) => Hue::Amber,
        Part::Tab(Tab::Apps) => Hue::Deep,
        Part::Tab(Tab::System) => Hue::Tan,
    }
}

/// The xterm 256 color cube entry nearest to `r`, `g`, `b`.
fn xterm(r: u8, g: u8, b: u8) -> u8 {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| {
        let at = LEVELS.iter().enumerate().min_by_key(|(_, l)| l.abs_diff(v));
        at.map_or(0, |(i, _)| i as u8)
    };
    16 + 36 * near(r) + 6 * near(g) + near(b)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use ratatui::style::Color;

    use super::{Colors, Hue, Theme, xterm};

    #[test]
    fn the_environment_picks_the_palette() {
        let pick = |no: Option<&str>, term: Option<&str>| {
            Theme::detect(no.map(OsStr::new), term.map(OsStr::new))
        };
        assert_eq!(pick(None, Some("truecolor")), Theme::new(Colors::True));
        assert_eq!(pick(None, Some("24bit")), Theme::new(Colors::True));
        assert_eq!(pick(None, None), Theme::new(Colors::Indexed));
        assert_eq!(pick(None, Some("yes")), Theme::new(Colors::Indexed));
        assert_eq!(pick(Some(""), Some("truecolor")), Theme::new(Colors::True));
        assert_eq!(pick(Some("1"), Some("truecolor")), Theme::new(Colors::None));
    }

    /// An xterm 256 color cube entry's sRGB.
    fn cube(index: u8) -> [u8; 3] {
        let level = |v: u8| [0u8, 95, 135, 175, 215, 255][usize::from(v)];
        let at = index - 16;
        [level(at / 36), level(at / 6 % 6), level(at % 6)]
    }

    #[test]
    fn each_256_color_is_about_as_near_its_hue_as_the_nearest_cube_entry() {
        for hue in [
            Hue::Gold,
            Hue::Amber,
            Hue::Orange,
            Hue::Deep,
            Hue::Tan,
            Hue::Brown,
            Hue::Red,
        ] {
            let ([r, g, b], index) = hue.rgb();
            let off = |i: u8| {
                let c = cube(i);
                [r, g, b]
                    .iter()
                    .zip(c)
                    .map(|(a, b)| a.abs_diff(b))
                    .max()
                    .unwrap()
            };
            assert!(off(index) <= off(xterm(r, g, b)) + 15, "{hue:?} {index}");
        }
        assert_eq!(
            Theme::new(Colors::Indexed).color(Hue::Red),
            Some(Color::Indexed(167))
        );
    }

    #[test]
    fn text_hues_read_on_black_and_on_white_in_both_palettes() {
        let luminance = |rgb: [u8; 3]| {
            let channel = |c: u8| {
                let c = f64::from(c) / 255.0;
                if c <= 0.03928 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
        };
        let contrast = |a: f64, b: f64| (a.max(b) + 0.05) / (a.min(b) + 0.05);
        for hue in [Hue::Gold, Hue::Deep, Hue::Brown, Hue::Red] {
            let (rgb, index) = hue.rgb();
            for (palette, rgb) in [("true", rgb), ("256", cube(index))] {
                let l = luminance(rgb);
                let (dark, light) = (contrast(l, 0.0), contrast(l, 1.0));
                assert!(
                    dark >= 3.0 && light >= 3.0,
                    "{hue:?} in {palette}: {dark:.2} on black, {light:.2} on white"
                );
            }
        }
        let (ink, ink_index) = Hue::Ink.rgb();
        for back in [Hue::Orange, Hue::Amber] {
            let (rgb, index) = back.rgb();
            for (palette, ink, back_rgb) in
                [("true", ink, rgb), ("256", grey(ink_index), cube(index))]
            {
                let ratio = contrast(luminance(ink), luminance(back_rgb));
                assert!(ratio >= 4.5, "ink on {back:?} in {palette}: {ratio:.2}");
            }
        }
    }

    /// An xterm 256 grey ramp entry's sRGB.
    fn grey(index: u8) -> [u8; 3] {
        [8 + 10 * (index - 232); 3]
    }
}
