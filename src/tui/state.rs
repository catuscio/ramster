use std::collections::HashMap;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Size;

use crate::act::{self, Refusal, Request};
use crate::held::Window;
use crate::model::{
    Action, Bytes, Inventory, Item, ItemId, ItemKey, Kind, Sample, Snapshot, total,
};
use crate::rules::{self, Pin, Rules};
use crate::tab::Tab;
use crate::title::title;
use crate::units::MB;

/// Rows under this footprint wait behind a `... N more` line.
pub const SMALL: Bytes = Bytes(50 * MB);
/// Terminal lines that are neither list lines nor the panel: the RAM line,
/// the tab bar, the list's two borders and its column titles, the status and
/// key lines. A filter's list has no column titles of its own.
pub const CHROME: u16 = 7;
/// List lines the panel leaves at the least.
const LIST_MIN: u16 = 8;
/// The release preview's rows, with its borders.
const PREVIEW: u16 = 6;
const CHART_MIN: u16 = 8;
const CHART_MAX: u16 = 20;
/// Below this width the panel is left out.
const PANEL_MIN_WIDTH: u16 = 60;

/// What follows a confirmation when `ramster reboot` opens the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reboot {
    /// The choices run, then the Mac restarts.
    Restart,
    /// `--dry-run`: nothing is cleaned or restarted; reboot prints what
    /// would be.
    DryRun,
}

/// How a terminal's rows go to the list and to the panel under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Split {
    /// List lines, not counting the column titles a tab shows above them.
    pub list: u16,
    /// The release preview's rows, 0 when the panel is left out.
    pub preview: u16,
    /// The chart's rows, 0 when only the preview fits.
    pub chart: u16,
}

/// The panel takes rows only while the list keeps `LIST_MIN` lines: first
/// the preview, then a chart two fifths of what is left, and none at all
/// when `graphs` is off or the terminal is narrow. `titles` is whether the
/// list has a row of column titles above it.
pub fn split(size: Size, graphs: bool, titles: bool) -> Split {
    let lines = size.height.saturating_sub(CHROME);
    let room = lines.saturating_sub(LIST_MIN);
    let (preview, chart) = if !graphs || size.width < PANEL_MIN_WIDTH || room < PREVIEW {
        (0, 0)
    } else if room < PREVIEW + CHART_MIN {
        (PREVIEW, 0)
    } else {
        let chart = ((lines - PREVIEW) * 2 / 5).clamp(CHART_MIN, CHART_MAX);
        (PREVIEW, chart.min(room - PREVIEW))
    };
    Split {
        list: lines - preview - chart + u16::from(!titles),
        preview,
        chart,
    }
}

/// Everything the screen shows. Only `update` changes it.
pub struct State {
    /// What `inventory` was built from; `plan` reads both.
    pub snapshot: Snapshot,
    /// Preselected by `rules`.
    pub inventory: Inventory,
    /// The rules file as this screen last changed it.
    pub rules: Rules,
    /// One choice per item, always one of `offered(item)`, whichever tab
    /// shows the item.
    pub choices: HashMap<ItemId, Choice>,
    /// Shown on the status line until the next key.
    pub notice: Option<String>,
    pub filter: String,
    pub mode: Mode,
    /// The tab on screen while no filter is active.
    pub tab: Tab,
    /// Each tab's place, by `Tab as usize`.
    tabs: [Place; Tab::ALL.len()],
    /// The filtered list's place; `/` starts it at the tab's.
    found: Place,
    /// Whether rows under `SMALL` are shown without a filter.
    pub show_small: bool,
    /// Whether the panel under the list is wanted, room allowing.
    pub graphs: bool,
    /// The span the panel's chart shows.
    pub window: Window,
    /// What the history held when the screen opened, in file order.
    pub samples: Vec<Sample>,
    /// The terminal's size.
    pub size: Size,
    /// What `plan` decides for each non-keep choice, worked out when the
    /// confirmation opens and again on each refresh while it is open; empty
    /// while it is closed.
    pub pending: Vec<Pending>,
    /// Set when `ramster reboot` opens the list: what follows a
    /// confirmation, which then goes ahead even with nothing chosen.
    pub reboot: Option<Reboot>,
}

/// Where one list stands.
#[derive(Clone, Default)]
struct Place {
    /// A selectable row of the list, or `None` when it shows none.
    cursor: Option<ItemId>,
    /// The first list line on screen.
    scroll: usize,
    /// The line the cursor was on when `settle` last placed it, 0 with no
    /// cursor: where the next event finds it.
    line: usize,
}

/// A list the screen can show: one tab, or what a filter matches on all of
/// them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Tab(Tab),
    Found,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Browse,
    /// Typed text goes into the filter.
    Filter,
    /// Asking to run the choices; only while some choice is not keep.
    Confirm,
}

/// A row's action and who picked it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub action: Action,
    pub by: By,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    /// The rules preselected it, and the person has not changed it since.
    Rule,
    /// The person picked it.
    Hand,
}

pub enum Event {
    Key(KeyEvent),
    /// A listing nothing has preselected yet. The snapshot is boxed so the
    /// other events do not take its size.
    Refresh(Box<Snapshot>, Inventory),
    Resize(Size),
    /// The history's samples, read once the screen opens.
    Samples(Vec<Sample>),
    /// An effect could not be carried out, and why.
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "a quit or a run the caller drops never happens"]
pub enum Effect {
    None,
    /// Take a new snapshot now.
    Refresh,
    /// Leave without doing anything.
    Quit,
    /// Leave and run these through `act`.
    Run(Vec<Request>),
    /// Put the key on the list `Pin` names in the rules file, or on neither.
    Pin(ItemKey, Option<Pin>),
}

/// One line of the list.
pub enum Line<'a> {
    Section {
        kind: Kind,
        total: Bytes,
    },
    /// The column titles of a tab's rows, under each section of a filter's
    /// list, where sections of different tabs mix.
    Titles(Tab),
    Row(&'a Item),
    /// Rows hidden for being small.
    More {
        count: usize,
        total: Bytes,
    },
}

/// What one non-keep choice would do, as `plan` decided it.
pub struct Pending {
    pub id: ItemId,
    /// The row's title.
    pub title: String,
    pub action: Action,
    pub by: By,
    /// The number of processes it would signal and their summed footprint.
    pub result: Result<(usize, Bytes), Refusal>,
}

/// The actions a row can take: its kind's, as far as `act` runs them on it.
/// A protected row can only keep.
pub fn offered(item: &Item) -> Vec<Action> {
    if item.protected.is_some() {
        return vec![Action::Keep];
    }
    let runs = item
        .kind()
        .actions()
        .iter()
        .copied()
        .filter(|&a| act::runs_on(item, a));
    runs.collect()
}

/// `kept` while the item can take its action, else what the rules
/// preselected for it.
fn choose(item: &Item, kept: Option<Choice>) -> Choice {
    let offered = offered(item);
    kept.filter(|c| offered.contains(&c.action))
        .unwrap_or_else(|| Choice {
            action: Some(item.preselected)
                .filter(|a| offered.contains(a))
                .unwrap_or(Action::Keep),
            by: By::Rule,
        })
}

fn selectable(line: &Line) -> Option<ItemId> {
    match line {
        Line::Row(item) if item.kind() != Kind::System => Some(item.id()),
        _ => None,
    }
}

/// Selectable rows as (line, id), top to bottom.
fn selectable_rows(lines: &[Line]) -> Vec<(usize, ItemId)> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(at, line)| Some((at, selectable(line)?)))
        .collect()
}

pub fn update(state: &mut State, event: Event) -> Effect {
    let before: Vec<(View, usize)> = state
        .views()
        .into_iter()
        .map(|view| (view, state.place(view).line))
        .collect();
    let refreshed = matches!(event, Event::Refresh(..));
    let confirming = state.mode == Mode::Confirm;
    let effect = match event {
        Event::Key(key) => state.key(key),
        Event::Refresh(snapshot, inventory) => {
            state.replace(*snapshot, inventory);
            Effect::None
        }
        Event::Resize(size) => {
            state.size = size;
            Effect::None
        }
        Event::Samples(samples) => {
            state.samples = samples;
            Effect::None
        }
        Event::Failed(why) => {
            state.notice = Some(why);
            Effect::None
        }
    };
    state.settle(&before);
    if state.mode != Mode::Confirm {
        state.pending.clear();
    } else if refreshed || !confirming {
        state.pending = state.plan();
    }
    effect
}

impl State {
    /// Preselects `inventory` by `rules` and starts every row there. Opens on
    /// the first tab with a selectable row, Sessions when none has.
    pub fn new(snapshot: Snapshot, mut inventory: Inventory, rules: Rules, size: Size) -> Self {
        rules::preselect(&mut inventory.items, &rules);
        let mut state = State {
            snapshot,
            inventory,
            rules,
            choices: HashMap::new(),
            notice: None,
            filter: String::new(),
            mode: Mode::Browse,
            tab: Tab::Sessions,
            tabs: Default::default(),
            found: Place::default(),
            show_small: false,
            graphs: true,
            window: Window::Day,
            samples: Vec::new(),
            size,
            pending: Vec::new(),
            reboot: None,
        };
        state.choices = state.chosen_again();
        state.tab = Tab::ALL
            .into_iter()
            .find(|&tab| !selectable_rows(&state.lines_in(View::Tab(tab))).is_empty())
            .unwrap_or(Tab::Sessions);
        state.settle(&[]);
        state
    }

    pub fn choice(&self, id: &ItemId) -> Action {
        self.choices.get(id).map_or(Action::Keep, |c| c.action)
    }

    /// The list `item`'s key is on, if it has a key and the key is on one.
    pub fn pinned(&self, item: &Item) -> Option<Pin> {
        item.key().and_then(|key| self.rules.pin(&key))
    }

    /// Whether the list shows the filter's matches from every tab, while it
    /// is typed or kept, instead of one tab.
    pub fn filtering(&self) -> bool {
        self.mode == Mode::Filter || !self.filter.is_empty()
    }

    fn view(&self) -> View {
        if self.filtering() {
            View::Found
        } else {
            View::Tab(self.tab)
        }
    }

    /// Every list that keeps a place now: the tabs, and the filter's while
    /// one is active.
    fn views(&self) -> Vec<View> {
        let mut views: Vec<View> = Tab::ALL.into_iter().map(View::Tab).collect();
        if self.filtering() {
            views.push(View::Found);
        }
        views
    }

    fn place(&self, view: View) -> &Place {
        match view {
            View::Tab(tab) => &self.tabs[tab as usize],
            View::Found => &self.found,
        }
    }

    fn place_mut(&mut self, view: View) -> &mut Place {
        match view {
            View::Tab(tab) => &mut self.tabs[tab as usize],
            View::Found => &mut self.found,
        }
    }

    /// A selectable row in `lines()`, or `None` when none is shown.
    pub fn cursor(&self) -> Option<&ItemId> {
        self.place(self.view()).cursor.as_ref()
    }

    /// The first line of `lines()` on screen.
    pub fn scroll(&self) -> usize {
        self.place(self.view()).scroll
    }

    /// List lines the terminal has room for, around the panel.
    pub fn height(&self) -> usize {
        usize::from(split(self.size, self.graphs, !self.filtering()).list)
    }

    /// The list on screen.
    pub fn lines(&self) -> Vec<Line<'_>> {
        self.lines_in(self.view())
    }

    /// Sections in `Kind` order, each with its total and its rows by
    /// footprint. A tab shows the kinds `Tab::of` gives it, under the column
    /// titles the screen draws above the list; a filter shows every match of
    /// any kind, with each section's column titles under it. Without a
    /// filter, small rows that keep wait behind a `More` line unless
    /// `show_small`.
    fn lines_in(&self, view: View) -> Vec<Line<'_>> {
        let needle = self.filter.to_lowercase();
        let lists = |item: &Item| match view {
            View::Tab(tab) => Tab::of(item.kind()) == tab,
            View::Found => self.matches(item, &needle),
        };
        let mut lines = Vec::new();
        for items in self.inventory.items.chunk_by(|a, b| a.kind() == b.kind()) {
            let shown: Vec<&Item> = items.iter().filter(|i| lists(i)).collect();
            if shown.is_empty() {
                continue;
            }
            lines.push(Line::Section {
                kind: items[0].kind(),
                total: total(items),
            });
            if view == View::Found {
                lines.push(Line::Titles(Tab::of(items[0].kind())));
            }
            let (hidden, rows): (Vec<&Item>, Vec<&Item>) =
                shown.into_iter().partition(|i| self.hides(i));
            lines.extend(rows.into_iter().map(Line::Row));
            if !hidden.is_empty() {
                lines.push(Line::More {
                    count: hidden.len(),
                    total: total(hidden),
                });
            }
        }
        lines
    }

    /// Every non-keep choice in list order.
    pub fn chosen(&self) -> Vec<(&Item, Choice)> {
        self.inventory
            .items
            .iter()
            .filter_map(|item| Some((item, *self.choices.get(&item.id())?)))
            .filter(|(_, choice)| choice.action != Action::Keep)
            .collect()
    }

    fn plan(&self) -> Vec<Pending> {
        let chosen = self.chosen();
        let requests: Vec<Request> = chosen
            .iter()
            .map(|(item, choice)| Request {
                id: item.id(),
                action: choice.action,
            })
            .collect();
        let decisions = act::plan(&self.inventory, &self.snapshot, &requests);
        chosen
            .into_iter()
            .zip(decisions)
            .map(|((item, choice), decision)| Pending {
                id: item.id(),
                title: title(item, &self.snapshot).into_owned(),
                action: choice.action,
                by: choice.by,
                result: decision.targets().map(|targets| {
                    let footprint = targets
                        .iter()
                        .filter_map(|k| self.snapshot.procs.get(&k.pid)?.own.as_ref())
                        .map(|own| own.footprint)
                        .sum();
                    (targets.len(), footprint)
                }),
            })
            .collect()
    }

    fn matches(&self, item: &Item, needle: &str) -> bool {
        needle.is_empty()
            || [
                title(item, &self.snapshot).as_ref(),
                item.title.as_str(),
                &item.id().to_string(),
            ]
            .iter()
            .any(|text| text.to_lowercase().contains(needle))
    }

    fn hides(&self, item: &Item) -> bool {
        self.filter.is_empty()
            && !self.show_small
            && item.footprint < SMALL
            && self.choice(&item.id()) == Action::Keep
    }

    fn key(&mut self, key: KeyEvent) -> Effect {
        self.notice = None;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Effect::Quit;
        }
        match self.mode {
            Mode::Browse => self.browse(key.code),
            Mode::Filter => self.type_filter(key.code),
            Mode::Confirm => self.confirm(key.code),
        }
    }

    fn browse(&mut self, code: KeyCode) -> Effect {
        match code {
            KeyCode::Char('q') => return Effect::Quit,
            KeyCode::Esc if self.filter.is_empty() => return Effect::Quit,
            KeyCode::Esc => self.filter.clear(),
            KeyCode::Char('r') => return Effect::Refresh,
            KeyCode::Char('/') => {
                if !self.filtering() {
                    self.found = self.tabs[self.tab as usize].clone();
                }
                self.filter.clear();
                self.mode = Mode::Filter;
            }
            KeyCode::Char('a') => self.show_small = !self.show_small,
            KeyCode::Char('g') => self.graphs = !self.graphs,
            KeyCode::Char(']') => self.window = self.window.turn(1),
            KeyCode::Char('[') => self.window = self.window.turn(Window::ALL.len() - 1),
            KeyCode::Char('K') => return self.pin(Pin::Keep),
            KeyCode::Char('C') => return self.pin(Pin::Clean),
            KeyCode::Char(' ') => self.toggle(),
            KeyCode::Left | KeyCode::Char('h') => self.cycle(false),
            KeyCode::Right | KeyCode::Char('l') => self.cycle(true),
            KeyCode::Enter => self.mode = Mode::Confirm,
            KeyCode::Tab => self.show(self.tab.turn(1)),
            KeyCode::BackTab => self.show(self.tab.turn(Tab::ALL.len() - 1)),
            KeyCode::Char(digit) if digit.is_ascii_digit() => {
                if let Some(tab) = Tab::keyed(digit) {
                    self.show(tab);
                }
            }
            KeyCode::Char('k') => self.navigate(KeyCode::Up),
            KeyCode::Char('j') => self.navigate(KeyCode::Down),
            code => self.navigate(code),
        }
        Effect::None
    }

    /// Tabs wait while a filter shows all of them.
    fn show(&mut self, tab: Tab) {
        if !self.filtering() {
            self.tab = tab;
        }
    }

    fn type_filter(&mut self, code: KeyCode) -> Effect {
        match code {
            KeyCode::Enter => self.mode = Mode::Browse,
            KeyCode::Esc => {
                self.filter.clear();
                self.mode = Mode::Browse;
            }
            KeyCode::Backspace => {
                self.filter.pop();
            }
            KeyCode::Char(c) => self.filter.push(c),
            code => self.navigate(code),
        }
        Effect::None
    }

    fn confirm(&mut self, code: KeyCode) -> Effect {
        match code {
            KeyCode::Char('y') | KeyCode::Enter => {
                let pending = self.pending.iter();
                let requests = pending.map(|p| Request {
                    id: p.id.clone(),
                    action: p.action,
                });
                Effect::Run(requests.collect())
            }
            KeyCode::Char('n') | KeyCode::Esc => {
                self.mode = Mode::Browse;
                Effect::None
            }
            KeyCode::Char('q') => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn cursor_item(&self) -> Option<&Item> {
        let cursor = self.cursor()?;
        self.inventory.items.iter().find(|i| &i.id() == cursor)
    }

    /// Between keep and the first other action the row can take.
    fn toggle(&mut self) {
        let Some(item) = self.cursor_item() else {
            return;
        };
        let next = if self.choice(&item.id()) == Action::Keep {
            offered(item).into_iter().find(|&a| a != Action::Keep)
        } else {
            Some(Action::Keep)
        };
        if let Some(next) = next {
            self.choose_by_hand(next);
        }
    }

    fn cycle(&mut self, forward: bool) {
        let Some(item) = self.cursor_item() else {
            return;
        };
        let offered = offered(item);
        let at = offered
            .iter()
            .position(|&a| a == self.choice(&item.id()))
            .unwrap_or(0);
        let step = if forward { 1 } else { offered.len() - 1 };
        self.choose_by_hand(offered[(at + step) % offered.len()]);
    }

    fn choose_by_hand(&mut self, action: Action) {
        if let Some(id) = self.cursor().cloned() {
            let by = By::Hand;
            self.choices.insert(id, Choice { action, by });
        }
    }

    /// Puts the cursor row's key on the `pin` list, or takes it off when it
    /// is there already. Every row with that key then takes what the rules
    /// now preselect, even one chosen by hand. A row with no key ignores it.
    fn pin(&mut self, pin: Pin) -> Effect {
        let Some(key) = self.cursor_item().and_then(|item| item.key()) else {
            return Effect::None;
        };
        let next = (self.rules.pin(&key) != Some(pin)).then_some(pin);
        self.rules.set_pin(key.clone(), next);
        rules::preselect(&mut self.inventory.items, &self.rules);
        for item in &self.inventory.items {
            if item.key().as_ref() == Some(&key) {
                self.choices.insert(item.id(), choose(item, None));
            }
        }
        Effect::Pin(key, next)
    }

    /// Moves the cursor; with no row to select, as on System, scrolls the
    /// list instead and leaves `settle` to keep it in bounds.
    fn navigate(&mut self, code: KeyCode) {
        let view = self.view();
        let rows = selectable_rows(&self.lines_in(view));
        let page = self.height().max(1);
        let Some(last) = rows.len().checked_sub(1) else {
            let scroll = &mut self.place_mut(view).scroll;
            *scroll = match code {
                KeyCode::Up => scroll.saturating_sub(1),
                KeyCode::Down => scroll.saturating_add(1),
                KeyCode::Home => 0,
                KeyCode::End => usize::MAX,
                KeyCode::PageUp => scroll.saturating_sub(page),
                KeyCode::PageDown => scroll.saturating_add(page),
                _ => return,
            };
            return;
        };
        let at = rows
            .iter()
            .position(|(_, id)| Some(id) == self.cursor())
            .unwrap_or(0);
        let line = rows[at].0;
        let next = match code {
            KeyCode::Up => at.saturating_sub(1),
            KeyCode::Down => (at + 1).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::PageUp => rows
                .iter()
                .position(|&(l, _)| l + page >= line)
                .unwrap_or(0)
                .min(at.saturating_sub(1)),
            KeyCode::PageDown => rows
                .iter()
                .rposition(|&(l, _)| l <= line + page)
                .unwrap_or(last)
                .max((at + 1).min(last)),
            _ => return,
        };
        self.place_mut(view).cursor = Some(rows[next].1.clone());
    }

    /// Takes a new listing and preselects it. A choice follows its item,
    /// whoever made it; a new item starts at its preselected action, and a
    /// gone one's choice is dropped.
    fn replace(&mut self, snapshot: Snapshot, mut inventory: Inventory) {
        rules::preselect(&mut inventory.items, &self.rules);
        self.snapshot = snapshot;
        self.inventory = inventory;
        self.choices = self.chosen_again();
    }

    fn chosen_again(&self) -> HashMap<ItemId, Choice> {
        self.inventory
            .items
            .iter()
            .map(|item| {
                let kept = self.choices.get(&item.id()).copied();
                (item.id(), choose(item, kept))
            })
            .collect()
    }

    /// Restores what every event must leave true: confirming needs a choice
    /// unless a reboot opened the list, and in every list of `views()` the cursor is on a shown selectable row
    /// (the one at or after its line in `before` when its own row went away),
    /// and the cursor's line, with its section header and column titles when
    /// it is the first row, is on screen.
    fn settle(&mut self, before: &[(View, usize)]) {
        if self.mode == Mode::Confirm && self.chosen().is_empty() && self.reboot.is_none() {
            self.mode = Mode::Browse;
        }
        for view in self.views() {
            let line = before
                .iter()
                .find(|&&(v, _)| v == view)
                .map_or(0, |&(_, line)| line);
            self.settle_view(view, line);
        }
    }

    fn settle_view(&mut self, view: View, before: usize) {
        let lines = self.lines_in(view);
        let rows = selectable_rows(&lines);
        let current = rows
            .iter()
            .find(|(_, id)| Some(id) == self.place(view).cursor.as_ref())
            .or_else(|| rows.iter().find(|&&(line, _)| line >= before))
            .or(rows.last())
            .cloned();
        let headers_above = current.as_ref().map_or(0, |&(line, _)| {
            let above = lines[..line].iter().rev();
            above
                .take_while(|l| matches!(l, Line::Section { .. } | Line::Titles(_)))
                .count()
        });
        let count = lines.len();
        let height = self.height().max(1);

        let place = self.place_mut(view);
        place.cursor = current.as_ref().map(|(_, id)| id.clone());
        place.line = current.as_ref().map_or(0, |&(line, _)| line);
        if let Some((line, _)) = current {
            let top = line - headers_above;
            if top < place.scroll {
                place.scroll = top;
            } else if line >= place.scroll + height {
                place.scroll = line + 1 - height;
            }
        }
        place.scroll = place.scroll.min(count.saturating_sub(height));
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::KeyCode;

    use crate::act::Request;
    use crate::fixture::{listing, procs, server_key, spec, start, tree};
    use crate::held::Window;
    use crate::model::{Action, Bytes, CmuxTab, DevKey, ItemId, ItemKey, Kind, Pid, Proc};
    use crate::rules::Pin;
    use crate::tab::Tab;

    use crate::units::MB;

    use super::super::fixture::{chars, key, rules, size, state, tall};
    use ratatui::layout::Size;

    use super::{
        By, CHROME, Choice, Effect, Event, Line, Mode, PREVIEW, Reboot, Split, State, split, update,
    };

    fn send(state: &mut State, events: impl IntoIterator<Item = Event>) -> Vec<Effect> {
        events.into_iter().map(|e| update(state, e)).collect()
    }

    fn press(state: &mut State, codes: &[KeyCode]) -> Vec<Effect> {
        send(state, codes.iter().map(|&c| key(c)))
    }

    fn app(name: &str) -> ItemId {
        ItemId::App(name.into())
    }

    /// The tab `Tab::of` gives the item `id`.
    fn tab_of(state: &State, id: &ItemId) -> Tab {
        let item = state.inventory.items.iter().find(|i| &i.id() == id);
        Tab::of(item.unwrap().kind())
    }

    /// Turns to `tab` with the Tab key, failing if it never gets there.
    fn show(state: &mut State, tab: Tab) {
        for _ in 0..Tab::ALL.len() {
            if state.tab == tab {
                return;
            }
            press(state, &[KeyCode::Tab]);
        }
        assert_eq!(state.tab, tab);
    }

    /// Shows the tab holding `id` and moves the cursor onto it with Down from
    /// the top, failing if it never gets there.
    fn go_to(state: &mut State, id: &ItemId) {
        show(state, tab_of(state, id));
        press(state, &[KeyCode::Home]);
        for _ in 0..50 {
            if state.cursor() == Some(id) {
                return;
            }
            press(state, &[KeyCode::Down]);
        }
        panic!("the cursor never reached {id}");
    }

    /// The ids of the rows the list shows, top to bottom.
    fn shown(state: &State) -> Vec<ItemId> {
        state
            .lines()
            .iter()
            .filter_map(|line| match line {
                Line::Row(item) => Some(item.id().clone()),
                _ => None,
            })
            .collect()
    }

    /// The kinds the list has a section for, top to bottom.
    fn sections(state: &State) -> Vec<Kind> {
        state
            .lines()
            .iter()
            .filter_map(|line| match line {
                Line::Section { kind, .. } => Some(*kind),
                _ => None,
            })
            .collect()
    }

    /// Every id the cursor visits going from Home down to End.
    fn reachable(state: &mut State) -> Vec<ItemId> {
        press(state, &[KeyCode::Home]);
        let mut seen = vec![state.cursor().cloned().unwrap()];
        for _ in 0..50 {
            press(state, &[KeyCode::Down]);
            let at = state.cursor().cloned().unwrap();
            if seen.last() == Some(&at) {
                break;
            }
            seen.push(at);
        }
        seen
    }

    /// A session outside cmux offers keep and close.
    #[test]
    fn space_toggles_and_arrows_cycle_through_the_built_actions_only() {
        let mut s = tall();
        assert_eq!(s.cursor(), Some(&tree(300)), "starts on the largest row");
        let mut seen = Vec::new();
        for code in [
            KeyCode::Char(' '),
            KeyCode::Char(' '),
            KeyCode::Right,
            KeyCode::Right,
            KeyCode::Left,
            KeyCode::Char('l'),
            KeyCode::Char('h'),
        ] {
            press(&mut s, &[code]);
            seen.push(s.choice(&tree(300)));
        }
        assert_eq!(
            seen,
            [
                Action::Close,
                Action::Keep,
                Action::Close,
                Action::Keep,
                Action::Close,
                Action::Keep,
                Action::Close,
            ],
            "space toggles, the arrows walk the actions and wrap"
        );

        go_to(&mut s, &tree(200));
        press(&mut s, &[KeyCode::Right]);
        assert_eq!(s.choice(&tree(200)), Action::Kill);

        go_to(&mut s, &app("Chat"));
        press(&mut s, &[KeyCode::Char(' ')]);
        assert_eq!(s.choice(&app("Chat")), Action::Restart);
    }

    #[test]
    fn protected_rows_keep_whatever_is_pressed() {
        let mut s = tall();
        for id in [tree(103), app("Term")] {
            go_to(&mut s, &id);
            for code in [
                KeyCode::Char(' '),
                KeyCode::Right,
                KeyCode::Char('l'),
                KeyCode::Left,
                KeyCode::Char('h'),
            ] {
                press(&mut s, &[code]);
                assert_eq!(s.choice(&id), Action::Keep, "{id} after {code:?}");
            }
        }
        assert_eq!(press(&mut s, &[KeyCode::Enter]), [Effect::None]);
        assert_eq!(s.mode, Mode::Browse, "nothing chosen, nothing to confirm");
    }

    #[test]
    fn app_rows_cycle_restart_and_quit_unless_not_ours_or_not_running() {
        let mut machine = procs();
        machine.extend(
            [
                spec(
                    520,
                    1,
                    "/System/Library/CoreServices/Dock.app/Contents/MacOS/Dock",
                    &[],
                ),
                spec(
                    530,
                    1,
                    "/Applications/Clock.app/Contents/PlugIns/W.appex/Contents/MacOS/W",
                    &[],
                ),
            ]
            .map(|s| Proc::from(s.mb(300))),
        );
        let (snapshot, inventory) = listing(machine);
        let mut s = State::new(snapshot, inventory, rules(&[]), size(CHROME + 40));

        go_to(&mut s, &app("Chat"));
        let mut cycle = Vec::new();
        for _ in 0..3 {
            press(&mut s, &[KeyCode::Right]);
            cycle.push(s.choice(&app("Chat")));
        }
        assert_eq!(cycle, [Action::Restart, Action::Quit, Action::Keep]);

        for id in [app("Dock"), app("Clock")] {
            go_to(&mut s, &id);
            press(&mut s, &[KeyCode::Char(' '), KeyCode::Right, KeyCode::Left]);
            assert_eq!(s.choice(&id), Action::Keep, "{id} offers nothing");
        }
    }

    #[test]
    fn tab_shift_tab_and_digits_switch_tabs_and_wrap() {
        let mut s = tall();
        assert_eq!(s.tab, Tab::Sessions);
        let mut seen = Vec::new();
        for _ in 0..4 {
            press(&mut s, &[KeyCode::Tab]);
            seen.push(s.tab);
        }
        assert_eq!(seen, [Tab::Dev, Tab::Apps, Tab::System, Tab::Sessions]);
        seen.clear();
        for _ in 0..4 {
            press(&mut s, &[KeyCode::BackTab]);
            seen.push(s.tab);
        }
        assert_eq!(seen, [Tab::System, Tab::Apps, Tab::Dev, Tab::Sessions]);
        for (digit, tab) in [
            ('3', Tab::Apps),
            ('1', Tab::Sessions),
            ('4', Tab::System),
            ('2', Tab::Dev),
        ] {
            press(&mut s, &[KeyCode::Char(digit)]);
            assert_eq!(s.tab, tab, "{digit}");
        }
        press(&mut s, &[KeyCode::Char('5'), KeyCode::Char('0')]);
        assert_eq!(s.tab, Tab::Dev, "no tab behind 5 or 0");
    }

    #[test]
    fn each_tab_lists_its_own_kinds_and_the_cursor_skips_headers_and_system_rows() {
        let mut s = tall();
        for (tab, rows) in [
            (Tab::Sessions, vec![tree(300), tree(103)]),
            (Tab::Dev, vec![tree(200), tree(400), tree(460)]),
            (Tab::Apps, vec![app("Chat"), app("Term")]),
        ] {
            show(&mut s, tab);
            assert_eq!(reachable(&mut s), rows, "{tab:?}");
        }
        show(&mut s, Tab::Dev);
        assert_eq!(
            sections(&s),
            [Kind::DevServer, Kind::Daemon, Kind::Other],
            "Dev keeps a section per kind"
        );
        show(&mut s, Tab::System);
        assert_eq!(shown(&s), [ItemId::Group("bigagent".into())]);
        assert_eq!(s.cursor(), None, "system rows are not selectable");

        press(&mut s, &[KeyCode::Char('a')]);
        for tab in Tab::ALL {
            show(&mut s, tab);
            let held: Vec<ItemId> = s
                .inventory
                .items
                .iter()
                .filter(|i| Tab::of(i.kind()) == tab)
                .map(|i| i.id().clone())
                .collect();
            assert_eq!(shown(&s), held, "{tab:?} shows what Tab::of gives it");
        }
        show(&mut s, Tab::Dev);
        assert!(reachable(&mut s).contains(&tree(450)));
        show(&mut s, Tab::Apps);
        assert!(reachable(&mut s).contains(&app("Notes")));
    }

    #[test]
    fn the_system_tab_scrolls_without_a_cursor() {
        let mut s = state(CHROME + 2);
        press(&mut s, &[KeyCode::Char('4'), KeyCode::Char('a')]);
        assert_eq!(s.lines().len(), 4, "a header and three rows");
        assert_eq!((s.cursor(), s.scroll()), (None, 0));
        press(&mut s, &[KeyCode::Down]);
        assert_eq!(s.scroll(), 1);
        press(&mut s, &[KeyCode::Char('j'), KeyCode::Down, KeyCode::Down]);
        assert_eq!(s.scroll(), 2, "stops with the last line at the bottom");
        press(&mut s, &[KeyCode::Home]);
        assert_eq!(s.scroll(), 0);
        press(&mut s, &[KeyCode::End]);
        assert_eq!(s.scroll(), 2);
        press(&mut s, &[KeyCode::PageUp]);
        assert_eq!(s.scroll(), 0);
        press(&mut s, &[KeyCode::PageDown]);
        assert_eq!(s.scroll(), 2);
        press(
            &mut s,
            &[KeyCode::Char(' '), KeyCode::Right, KeyCode::Enter],
        );
        assert!(s.chosen().is_empty());
        assert_eq!((s.mode, s.cursor()), (Mode::Browse, None));
    }

    #[test]
    fn each_tab_remembers_its_cursor_and_scroll() {
        let mut s = state(CHROME + 3);
        press(&mut s, &[KeyCode::Char('2'), KeyCode::End]);
        assert_eq!(s.cursor(), Some(&tree(460)));
        assert!(s.scroll() > 0);
        let dev = (s.cursor().cloned(), s.scroll());
        press(&mut s, &[KeyCode::Char('3'), KeyCode::Down]);
        assert_eq!(s.cursor(), Some(&app("Term")));
        press(&mut s, &[KeyCode::Char('1')]);
        assert_eq!((s.cursor(), s.scroll()), (Some(&tree(300)), 0));
        press(&mut s, &[KeyCode::Tab]);
        assert_eq!((s.cursor().cloned(), s.scroll()), dev);
        press(&mut s, &[KeyCode::Tab]);
        assert_eq!(s.cursor(), Some(&app("Term")));
    }

    #[test]
    fn a_choice_survives_switching_tabs_and_shows_in_the_confirmation() {
        let mut s = tall();
        press(&mut s, &[KeyCode::Char(' ')]);
        let session = s.choice(&tree(300));
        assert_ne!(session, Action::Keep);
        go_to(&mut s, &tree(200));
        press(&mut s, &[KeyCode::Char(' ')]);
        press(
            &mut s,
            &[
                KeyCode::Tab,
                KeyCode::Tab,
                KeyCode::BackTab,
                KeyCode::BackTab,
            ],
        );
        assert_eq!(s.tab, Tab::Dev);
        assert_eq!(s.cursor(), Some(&tree(200)));
        assert_eq!(s.choice(&tree(200)), Action::Kill);
        press(&mut s, &[KeyCode::Char('3')]);
        assert_eq!(s.choice(&tree(300)), session, "kept on a tab not shown");

        press(&mut s, &[KeyCode::Enter]);
        assert_eq!(s.mode, Mode::Confirm);
        let pending: Vec<(ItemId, Action)> =
            s.pending.iter().map(|p| (p.id.clone(), p.action)).collect();
        assert_eq!(
            pending,
            [(tree(300), session), (tree(200), Action::Kill)],
            "every tab's, confirmed on Apps"
        );
        assert_eq!(
            press(&mut s, &[KeyCode::Char('y')]),
            [Effect::Run(vec![
                Request {
                    id: tree(300),
                    action: session,
                },
                Request {
                    id: tree(200),
                    action: Action::Kill,
                },
            ])]
        );
    }

    #[test]
    fn the_first_tab_is_sessions_or_else_the_first_with_a_selectable_row() {
        let start = |keep: fn(Tab) -> bool| {
            let (snapshot, mut inventory) = listing(procs());
            inventory.items.retain(|i| keep(Tab::of(i.kind())));
            State::new(snapshot, inventory, rules(&[]), size(CHROME + 40))
        };
        assert_eq!(start(|_| true).tab, Tab::Sessions);
        let dev = start(|tab| tab != Tab::Sessions);
        assert_eq!((dev.tab, dev.cursor()), (Tab::Dev, Some(&tree(200))));
        assert_eq!(
            start(|tab| matches!(tab, Tab::Apps | Tab::System)).tab,
            Tab::Apps
        );
        assert_eq!(
            start(|tab| tab == Tab::System).tab,
            Tab::Sessions,
            "nothing to select anywhere"
        );
    }

    #[test]
    fn small_rows_wait_behind_a_more_line_until_shown() {
        let mut s = tall();
        let more = |s: &State| -> Vec<(usize, Bytes)> {
            s.lines()
                .iter()
                .filter_map(|line| match line {
                    Line::More { count, total } => Some((*count, *total)),
                    _ => None,
                })
                .collect()
        };
        let mut by_tab = Vec::new();
        for tab in Tab::ALL {
            show(&mut s, tab);
            by_tab.push(more(&s));
        }
        assert_eq!(
            by_tab,
            [
                vec![],
                vec![(1, Bytes(8 * MB))],
                vec![(1, Bytes(10 * MB))],
                vec![(2, Bytes(30 * MB))]
            ]
        );
        show(&mut s, Tab::Dev);
        assert!(!shown(&s).contains(&tree(450)));

        press(&mut s, &[KeyCode::Char('a')]);
        go_to(&mut s, &tree(450));
        press(&mut s, &[KeyCode::Char('a')]);
        assert_eq!(
            s.cursor(),
            Some(&tree(460)),
            "the last row left takes the cursor"
        );

        press(&mut s, &[KeyCode::Char('a')]);
        go_to(&mut s, &tree(450));
        press(&mut s, &[KeyCode::Char('3'), KeyCode::Char('a')]);
        press(&mut s, &[KeyCode::Char('2')]);
        assert_eq!(
            s.cursor(),
            Some(&tree(460)),
            "folded from another tab, the same row takes it"
        );

        press(&mut s, &[KeyCode::Char('a')]);
        go_to(&mut s, &tree(450));
        press(&mut s, &[KeyCode::Char(' '), KeyCode::Char('a')]);
        assert!(
            shown(&s).contains(&tree(450)),
            "a small row with an action stays"
        );
        assert_eq!(s.cursor(), Some(&tree(450)));
    }

    #[test]
    fn a_filter_narrows_by_title_or_id_and_shows_small_matches() {
        let mut s = tall();
        press(&mut s, &[KeyCode::Char('/')]);
        assert_eq!(s.mode, Mode::Filter);
        send(&mut s, chars("GRADLEdaemon"));
        assert_eq!(shown(&s), [tree(400)], "the shown title, any case");
        assert_eq!(s.cursor(), Some(&tree(400)));

        press(&mut s, &[KeyCode::Esc]);
        assert_eq!((s.mode, s.filter.as_str()), (Mode::Browse, ""));
        assert!(shown(&s).len() > 1);

        press(&mut s, &[KeyCode::Char('/')]);
        send(&mut s, chars("tagged-sleeper"));
        assert_eq!(shown(&s), [tree(450)], "under 50M, still found");
        assert_eq!(press(&mut s, &[KeyCode::Enter]), [Effect::None]);
        assert_eq!(
            (s.mode, s.filter.as_str()),
            (Mode::Browse, "tagged-sleeper")
        );
        assert_eq!(s.cursor(), Some(&tree(450)));
        press(&mut s, &[KeyCode::Char(' ')]);
        assert_eq!(s.choice(&tree(450)), Action::Kill);

        press(&mut s, &[KeyCode::Char('/')]);
        send(&mut s, chars(&tree(460).to_string().to_uppercase()));
        assert_eq!(shown(&s), [tree(460)], "by id");
        assert_eq!(
            s.choice(&tree(450)),
            Action::Kill,
            "choices outlive the filter"
        );

        press(&mut s, &[KeyCode::Backspace; 30]);
        send(&mut s, chars("qj"));
        assert_eq!(
            (s.mode, s.filter.as_str()),
            (Mode::Filter, "qj"),
            "keys are text here"
        );
        assert!(shown(&s).is_empty());
        assert_eq!(s.cursor(), None);
        assert_eq!(
            press(&mut s, &[KeyCode::Enter, KeyCode::Char(' ')]),
            [Effect::None, Effect::None]
        );

        assert_eq!(
            press(&mut s, &[KeyCode::Esc]),
            [Effect::None],
            "esc clears a kept filter"
        );
        assert_eq!(s.filter, "");
        assert_eq!(press(&mut s, &[KeyCode::Esc]), [Effect::Quit]);
    }

    #[test]
    fn a_filter_lists_every_tab_and_clearing_it_returns_to_the_tab_and_its_cursor() {
        let mut s = tall();
        go_to(&mut s, &tree(400));
        press(&mut s, &[KeyCode::Char('/')]);
        assert_eq!(s.cursor(), Some(&tree(400)), "the cursor comes along");
        send(&mut s, chars("tree:"));
        let tabs: Vec<Tab> = shown(&s).iter().map(|id| tab_of(&s, id)).collect();
        assert!(
            tabs.contains(&Tab::Sessions) && tabs.contains(&Tab::Dev),
            "{tabs:?}"
        );
        assert_eq!(
            sections(&s),
            [
                Kind::AgentSession,
                Kind::DevServer,
                Kind::Daemon,
                Kind::Other
            ],
            "grouped by kind as one list"
        );
        assert_eq!(s.cursor(), Some(&tree(400)));
        press(&mut s, &[KeyCode::Home]);
        assert_eq!(s.cursor(), Some(&tree(300)));

        press(&mut s, &[KeyCode::Enter]);
        let found = shown(&s);
        press(
            &mut s,
            &[KeyCode::Tab, KeyCode::BackTab, KeyCode::Char('3')],
        );
        assert_eq!(s.tab, Tab::Dev, "tabs wait while the filter is kept");
        assert_eq!(shown(&s), found);
        press(&mut s, &[KeyCode::Down]);
        assert_eq!(s.cursor(), Some(&tree(103)), "the filter's own cursor");

        press(&mut s, &[KeyCode::Esc]);
        assert_eq!(s.filter, "");
        assert_eq!(s.tab, Tab::Dev);
        assert_eq!(s.cursor(), Some(&tree(400)), "where it was");
        assert_eq!(shown(&s), [tree(200), tree(400), tree(460)]);

        press(&mut s, &[KeyCode::Char('/')]);
        send(&mut s, chars("chat"));
        assert_eq!(shown(&s), [app("Chat")]);
        press(&mut s, &[KeyCode::Esc]);
        assert_eq!((s.tab, s.cursor()), (Tab::Dev, Some(&tree(400))));
    }

    #[test]
    fn a_refresh_keeps_the_tab_each_tabs_cursor_and_choices_and_drops_what_is_gone() {
        let mut s = tall();
        go_to(&mut s, &tree(103));
        go_to(&mut s, &app("Term"));
        go_to(&mut s, &tree(200));
        press(&mut s, &[KeyCode::Right]);
        go_to(&mut s, &tree(460));
        press(&mut s, &[KeyCode::Char(' ')]);
        assert_eq!(press(&mut s, &[KeyCode::Char('r')]), [Effect::Refresh]);

        let mut grown = procs();
        grown.retain(|p| p.pid.0 != 200 && p.pid.0 != 201);
        let worker = grown.iter_mut().find(|p| p.pid.0 == 460).unwrap();
        let own = worker.own.as_mut().unwrap();
        own.footprint = Bytes(900 * MB);
        own.cwd = Some("/home/u/jobs".into());
        let mut newcomer = worker.clone();
        newcomer.pid = Pid(470);
        let own = newcomer.own.as_mut().unwrap();
        own.start = start(470);
        own.cwd = Some("/home/u/mail".into());
        grown.push(newcomer);
        let dev = |folder: &str, command: &str| {
            ItemKey::Dev(DevKey {
                folder: folder.into(),
                command: command.into(),
            })
        };
        s.rules = rules(&[
            (&dev("~/.gradle/daemon/8.8", "GradleDaemon 8.8"), Pin::Clean),
            (&dev("~/jobs", "worker --queue mail"), Pin::Keep),
            (&dev("~/mail", "worker --queue mail"), Pin::Clean),
        ]);
        let (snapshot, inventory) = listing(grown.clone());
        let _ = update(&mut s, Event::Refresh(Box::new(snapshot), inventory));

        assert_eq!(s.tab, Tab::Dev);
        assert_eq!(
            s.cursor(),
            Some(&tree(460)),
            "followed its row to the top of its section"
        );
        assert_eq!(
            s.choice(&tree(460)),
            Action::Kill,
            "the person's choice wins"
        );
        assert_eq!(
            s.choice(&tree(400)),
            Action::Keep,
            "an existing row keeps its choice"
        );
        assert_eq!(
            s.choice(&tree(470)),
            Action::Kill,
            "a new row starts preselected"
        );
        assert!(!s.choices.contains_key(&tree(200)));
        press(&mut s, &[KeyCode::Char('1')]);
        assert_eq!(s.cursor(), Some(&tree(103)));
        press(&mut s, &[KeyCode::Char('3')]);
        assert_eq!(s.cursor(), Some(&app("Term")));

        press(&mut s, &[KeyCode::Char('2')]);
        grown.retain(|p| p.pid.0 != 460);
        let (snapshot, inventory) = listing(grown);
        let _ = update(&mut s, Event::Refresh(Box::new(snapshot), inventory));
        assert_eq!(
            s.cursor(),
            Some(&tree(470)),
            "the row below takes the cursor"
        );
        assert!(!s.choices.contains_key(&tree(460)));
    }

    #[test]
    fn rows_open_at_what_the_rules_preselect() {
        let (snapshot, inventory) = listing(procs());
        let mut rules = rules(&[(&server_key(), Pin::Clean)]);
        rules.agent_idle_days = 1;
        let s = State::new(snapshot, inventory, rules, size(CHROME + 40));
        assert_eq!(
            s.choices[&tree(200)],
            Choice {
                action: Action::Kill,
                by: By::Rule,
            },
            "the server's key is on the clean list"
        );
        assert_eq!(
            s.choice(&tree(300)),
            Action::Keep,
            "idle 4 days past a 1 day threshold asks to hibernate, which needs cmux: never close"
        );
        assert_eq!(s.choice(&tree(400)), Action::Keep, "no rule matches it");
    }

    #[test]
    fn a_session_in_cmux_opens_at_hibernate_when_idle_and_offers_it() {
        let mut machine = procs();
        let session = machine.iter_mut().find(|p| p.pid == Pid(300)).unwrap();
        session.own.as_mut().unwrap().cmux = Some(CmuxTab {
            surface: "S-300".into(),
            workspace: "W-1".into(),
        });
        let (snapshot, inventory) = listing(machine);
        let mut rules = rules(&[]);
        rules.agent_idle_days = 1;
        let mut s = State::new(snapshot, inventory, rules, size(CHROME + 40));
        assert_eq!(
            s.choices[&tree(300)],
            Choice {
                action: Action::Hibernate,
                by: By::Rule,
            }
        );
        go_to(&mut s, &tree(300));
        let mut seen = Vec::new();
        for _ in 0..3 {
            press(&mut s, &[KeyCode::Right]);
            seen.push(s.choice(&tree(300)));
        }
        assert_eq!(seen, [Action::Close, Action::Keep, Action::Hibernate]);
    }

    #[test]
    fn k_and_c_toggle_the_rows_key_and_ask_for_the_file_to_be_written() {
        let mut s = tall();
        let key = server_key();
        let rule = |action| Choice {
            action,
            by: By::Rule,
        };
        go_to(&mut s, &tree(200));
        assert_eq!(
            press(&mut s, &[KeyCode::Char('C')]),
            [Effect::Pin(key.clone(), Some(Pin::Clean))]
        );
        assert_eq!(s.rules.pin(&key), Some(Pin::Clean));
        assert_eq!(s.choices[&tree(200)], rule(Action::Kill));

        assert_eq!(
            press(&mut s, &[KeyCode::Char('K')]),
            [Effect::Pin(key.clone(), Some(Pin::Keep))],
            "K moves the key from clean to keep"
        );
        assert_eq!(s.rules.pin(&key), Some(Pin::Keep));
        assert_eq!(s.choices[&tree(200)], rule(Action::Keep));
        assert_eq!(
            press(&mut s, &[KeyCode::Char('K')]),
            [Effect::Pin(key.clone(), None)],
            "pressed again, K takes it off"
        );
        assert_eq!(s.rules.pin(&key), None);

        press(&mut s, &[KeyCode::Char(' ')]);
        assert_eq!(s.choices[&tree(200)].by, By::Hand);
        press(&mut s, &[KeyCode::Char('C'), KeyCode::Char('C')]);
        assert_eq!(
            s.choices[&tree(200)],
            rule(Action::Keep),
            "the rules' answer replaces the hand choice"
        );
        assert!(s.rules.pins.is_empty());

        let _ = update(&mut s, Event::Failed("cannot write".into()));
        assert_eq!(s.notice.as_deref(), Some("cannot write"));
        press(&mut s, &[KeyCode::Down]);
        assert_eq!(s.notice, None, "a key clears it");
    }

    #[test]
    fn a_row_without_a_key_ignores_k_and_c() {
        let mut s = tall();
        go_to(&mut s, &tree(460));
        let worker = s.inventory.items.iter().find(|i| i.id() == tree(460));
        assert_eq!(worker.unwrap().key(), None, "no working folder, no key");
        press(&mut s, &[KeyCode::Char(' ')]);
        assert_eq!(
            press(&mut s, &[KeyCode::Char('K'), KeyCode::Char('C')]),
            [Effect::None, Effect::None]
        );
        assert!(s.rules.pins.is_empty());
        assert_eq!(
            s.choices[&tree(460)],
            Choice {
                action: Action::Kill,
                by: By::Hand,
            }
        );
    }

    #[test]
    fn the_confirmation_is_planned_when_it_opens_and_again_on_each_refresh() {
        let mut s = tall();
        go_to(&mut s, &tree(200));
        press(&mut s, &[KeyCode::Char(' '), KeyCode::Enter]);
        let results = |s: &State| s.pending.iter().map(|p| p.result).collect::<Vec<_>>();
        assert_eq!(results(&s), [Ok((2, Bytes(350 * MB)))]);

        let without_child = procs().into_iter().filter(|p| p.pid != Pid(201)).collect();
        let (snapshot, inventory) = listing(without_child);
        let _ = update(&mut s, Event::Refresh(Box::new(snapshot), inventory));
        assert_eq!(s.mode, Mode::Confirm);
        assert_eq!(
            results(&s),
            [Ok((1, Bytes(300 * MB)))],
            "planned again on the refresh"
        );
    }

    #[test]
    fn confirming_runs_every_choice_and_cancelling_runs_nothing() {
        let mut s = tall();
        go_to(&mut s, &tree(460));
        press(&mut s, &[KeyCode::Char(' ')]);
        go_to(&mut s, &tree(200));
        press(&mut s, &[KeyCode::Char(' ')]);

        assert_eq!(press(&mut s, &[KeyCode::Enter]), [Effect::None]);
        assert_eq!(s.mode, Mode::Confirm);
        let pending: Vec<_> = s
            .pending
            .iter()
            .map(|p| (p.id.clone(), p.action, p.result))
            .collect();
        assert_eq!(
            pending,
            [
                (tree(200), Action::Kill, Ok((2, Bytes(350 * MB)))),
                (tree(460), Action::Kill, Ok((1, Bytes(70 * MB)))),
            ]
        );
        assert_eq!(
            press(&mut s, &[KeyCode::Char(' '), KeyCode::Char('j')]),
            [Effect::None, Effect::None]
        );
        assert_eq!(
            s.choice(&tree(200)),
            Action::Kill,
            "the list does not take keys here"
        );

        assert_eq!(press(&mut s, &[KeyCode::Char('n')]), [Effect::None]);
        assert_eq!(s.mode, Mode::Browse);
        press(&mut s, &[KeyCode::Enter, KeyCode::Esc]);
        assert_eq!(s.mode, Mode::Browse);

        let run = Effect::Run(vec![
            Request {
                id: tree(200),
                action: Action::Kill,
            },
            Request {
                id: tree(460),
                action: Action::Kill,
            },
        ]);
        assert_eq!(press(&mut s, &[KeyCode::Enter, KeyCode::Char('y')])[1], run);
        let mut again = tall();
        go_to(&mut again, &tree(460));
        press(&mut again, &[KeyCode::Char(' ')]);
        assert_eq!(
            press(&mut again, &[KeyCode::Enter, KeyCode::Enter])[1],
            Effect::Run(vec![Request {
                id: tree(460),
                action: Action::Kill,
            }])
        );
        assert_eq!(press(&mut tall(), &[KeyCode::Char('q')]), [Effect::Quit]);
        let mut quit = tall();
        press(&mut quit, &[KeyCode::Char(' '), KeyCode::Enter]);
        assert_eq!(press(&mut quit, &[KeyCode::Char('q')]), [Effect::Quit]);
    }

    #[test]
    fn before_a_restart_the_confirmation_opens_with_nothing_chosen_and_runs_nothing() {
        for reboot in [Reboot::Restart, Reboot::DryRun] {
            let mut s = tall();
            s.reboot = Some(reboot);
            assert_eq!(press(&mut s, &[KeyCode::Enter]), [Effect::None]);
            assert_eq!(s.mode, Mode::Confirm, "{reboot:?}");
            assert!(s.pending.is_empty());
            assert_eq!(
                press(&mut s, &[KeyCode::Char('y')]),
                [Effect::Run(Vec::new())]
            );
        }
    }

    #[test]
    fn a_confirmation_whose_choices_vanish_falls_back_to_the_list() {
        let mut s = tall();
        press(&mut s, &[KeyCode::Char(' '), KeyCode::Enter]);
        assert_eq!(s.mode, Mode::Confirm);
        let mut gone = procs();
        gone.retain(|p| p.pid.0 != 300);
        let (snapshot, inventory) = listing(gone);
        let _ = update(&mut s, Event::Refresh(Box::new(snapshot), inventory));
        assert_eq!(s.mode, Mode::Browse);
    }

    #[test]
    fn g_and_the_brackets_change_only_the_panel_and_its_window() {
        let mut s = tall();
        go_to(&mut s, &tree(200));
        press(&mut s, &[KeyCode::Char(' ')]);
        let rest = |s: &State| {
            (
                s.tab,
                s.cursor().cloned(),
                s.scroll(),
                s.mode,
                s.filter.clone(),
                s.show_small,
                s.choices.clone(),
                s.rules.clone(),
                s.notice.clone(),
            )
        };
        let before = rest(&s);
        assert_eq!((s.graphs, s.window), (true, Window::Day));
        let full = s.height();

        assert_eq!(press(&mut s, &[KeyCode::Char('g')]), [Effect::None]);
        assert_eq!((s.graphs, s.window), (false, Window::Day));
        assert_eq!(
            s.height(),
            usize::from(CHROME + 40 - CHROME),
            "the panel's rows go to the list"
        );
        let mut windows = Vec::new();
        for code in [']', ']', ']', '[', '['] {
            assert_eq!(press(&mut s, &[KeyCode::Char(code)]), [Effect::None]);
            windows.push(s.window);
        }
        assert_eq!(
            windows,
            [
                Window::Week,
                Window::Boot,
                Window::Day,
                Window::Boot,
                Window::Week
            ]
        );
        assert!(!s.graphs, "the brackets leave the panel off");
        press(&mut s, &[KeyCode::Char('g')]);
        assert_eq!((s.graphs, s.height()), (true, full));
        assert_eq!(rest(&s), before, "nothing else moved");

        press(&mut s, &[KeyCode::Char('/')]);
        send(&mut s, chars("g[]"));
        assert_eq!(s.filter, "g[]", "text while filtering");
        assert_eq!((s.graphs, s.window), (true, Window::Week));
        press(&mut s, &[KeyCode::Esc, KeyCode::Enter]);
        assert_eq!(s.mode, Mode::Confirm);
        press(&mut s, &[KeyCode::Char('g'), KeyCode::Char(']')]);
        assert_eq!(
            (s.mode, s.graphs, s.window),
            (Mode::Confirm, true, Window::Week),
            "the confirmation ignores them"
        );
    }

    #[test]
    fn the_panel_takes_rows_only_while_the_list_keeps_eight_lines() {
        let at = |width, height| split(Size::new(width, height), true, true);
        assert_eq!(
            at(80, 24),
            Split {
                list: 11,
                preview: PREVIEW,
                chart: 0
            },
            "the preview without the chart"
        );
        assert_eq!(at(80, CHROME + 8 + PREVIEW - 1).preview, 0, "no room");
        assert_eq!(at(80, CHROME + 8 + PREVIEW).list, 8);
        for (width, height) in [(120, 40), (200, 60), (60, 30)] {
            let split = at(width, height);
            assert!(split.chart >= 8, "{width}x{height}: {split:?}");
            assert!(split.list >= 8);
            assert_eq!(split.list + split.preview + split.chart + CHROME, height);
        }
        assert_eq!(at(59, 60).preview, 0, "too narrow");
        assert_eq!(split(Size::new(120, 40), false, true).list, 40 - CHROME);
        assert_eq!(
            split(Size::new(120, 40), true, false).list,
            at(120, 40).list + 1,
            "a filter's list has no titles row above it"
        );
        assert_eq!(at(0, 0).list, 0);
    }

    #[test]
    fn paging_and_scrolling_keep_the_cursor_on_screen() {
        let mut s = state(CHROME + 3);
        let on_screen = |s: &State| {
            let line = s
                .lines()
                .iter()
                .position(|l| matches!(l, Line::Row(i) if Some(&i.id()) == s.cursor()))
                .unwrap();
            (s.scroll()..s.scroll() + s.height()).contains(&line)
        };
        press(&mut s, &[KeyCode::Char('2')]);
        assert_eq!(s.scroll(), 0);
        press(&mut s, &[KeyCode::End]);
        assert_eq!(s.cursor(), Some(&tree(460)));
        assert!(on_screen(&s) && s.scroll() > 0);
        press(&mut s, &[KeyCode::PageUp]);
        assert!(on_screen(&s));
        assert_ne!(s.cursor(), Some(&tree(460)));
        press(&mut s, &[KeyCode::Home]);
        assert_eq!(
            (s.cursor(), s.scroll()),
            (Some(&tree(200)), 0),
            "its header shows too"
        );
        press(&mut s, &[KeyCode::PageDown]);
        assert!(on_screen(&s));
        assert_ne!(s.cursor(), Some(&tree(200)));
        press(
            &mut s,
            &[KeyCode::Char('k'), KeyCode::Char('j'), KeyCode::Char('j')],
        );
        assert!(on_screen(&s));

        let _ = update(&mut s, Event::Resize(size(2)));
        assert!(on_screen(&s) || s.height() == 0);
        assert_eq!(
            press(&mut s, &[KeyCode::PageDown, KeyCode::Down]),
            [Effect::None, Effect::None]
        );
    }
}
