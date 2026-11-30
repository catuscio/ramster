//! What holds memory now, and since when: the numbers the panel under the
//! list draws. Read only from one snapshot and its inventory, so the chart is
//! memory held now placed at the time each holder started, not a record of
//! the past.

use std::collections::HashMap;

use crate::model::{Action, Inventory, ItemId, Snapshot};

use super::state::Choice;
use super::tab::Tab;

const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;

/// The chart's time span, in the order `]` steps through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Day,
    Week,
    Boot,
}

impl Window {
    pub const ALL: [Window; 3] = [Window::Day, Window::Week, Window::Boot];

    pub const fn label(self) -> &'static str {
        match self {
            Window::Day => "last 24 hours",
            Window::Week => "last 7 days",
            Window::Boot => "since boot",
        }
    }

    /// The window `steps` places on in `ALL`, wrapping.
    pub fn turn(self, steps: usize) -> Window {
        Window::ALL[(self as usize + steps) % Window::ALL.len()]
    }

    /// The first and last second the window shows, the last being `now`.
    fn span(self, boot: u64, now: u64) -> (u64, u64) {
        let from = match self {
            Window::Day => now.saturating_sub(DAY),
            Window::Week => now.saturating_sub(7 * DAY),
            Window::Boot => boot.min(now),
        };
        (from, now)
    }
}

/// What holds memory, in the order the bar and the chart stack it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The kernel leak, `Inventory.leak`.
    Leak,
    /// Wired memory that is neither the leak nor the GPU's.
    Kernel,
    /// The footprint of the processes the tab lists.
    Tab(Tab),
}

pub const PARTS: [Part; 6] = [
    Part::Leak,
    Part::Kernel,
    Part::Tab(Tab::Sessions),
    Part::Tab(Tab::Dev),
    Part::Tab(Tab::Apps),
    Part::Tab(Tab::System),
];

impl Part {
    const fn at(self) -> usize {
        match self {
            Part::Leak => 0,
            Part::Kernel => 1,
            Part::Tab(tab) => 2 + tab as usize,
        }
    }
}

/// Bytes held at one moment by each part: what stays after cleaning, and
/// what cleaning the rows with a non-keep choice would release. Only the
/// tabs' parts release anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    kept: [u64; PARTS.len()],
    removed: [u64; PARTS.len()],
}

impl Held {
    pub const fn kept(&self, part: Part) -> u64 {
        self.kept[part.at()]
    }

    pub const fn removed(&self, part: Part) -> u64 {
        self.removed[part.at()]
    }

    /// Everything held: the leak, other kernel memory and every footprint.
    pub fn demand(&self) -> u64 {
        self.after() + self.released()
    }

    pub fn released(&self) -> u64 {
        self.removed.iter().sum()
    }

    pub fn after(&self) -> u64 {
        self.kept.iter().sum()
    }
}

/// What was held at the end of each of `columns.len()` equal steps from
/// `from` to `to`, the last one being now.
#[derive(Debug)]
pub struct Series {
    pub from: u64,
    pub to: u64,
    pub ram: u64,
    pub columns: Vec<Held>,
}

/// Held now: what the release preview draws, and the series' last column.
pub fn now(snapshot: &Snapshot, inventory: &Inventory, choices: &HashMap<ItemId, Choice>) -> Held {
    let holders = Holders::new(snapshot, inventory, choices);
    holders.at(holders.now, &mut 0, &mut Held::default())
}

/// Each running process holds its footprint from its start onward, in its
/// row's tab, removed when its row is chosen. The leak grows in a straight
/// line from nothing at boot; other kernel memory is flat from boot.
pub fn series(
    snapshot: &Snapshot,
    inventory: &Inventory,
    choices: &HashMap<ItemId, Choice>,
    window: Window,
    width: u16,
) -> Series {
    let holders = Holders::new(snapshot, inventory, choices);
    let (from, to) = window.span(holders.boot, holders.now);
    let width = u64::from(width);
    let (mut next, mut procs) = (0, Held::default());
    let columns = (1..=width)
        .map(|step| holders.at(from + (to - from) * step / width, &mut next, &mut procs))
        .collect();
    Series {
        from,
        to,
        ram: inventory.host.ram.0,
        columns,
    }
}

struct Holders {
    boot: u64,
    now: u64,
    leak: u64,
    kernel: u64,
    /// Start, part, footprint and whether its row is chosen, by start.
    procs: Vec<(u64, Part, u64, bool)>,
}

impl Holders {
    fn new(snapshot: &Snapshot, inventory: &Inventory, choices: &HashMap<ItemId, Choice>) -> Self {
        let host = &inventory.host;
        let now = inventory.taken_at;
        let leak = inventory.leak.as_ref().map_or(0, |leak| leak.bytes.0);
        let gpu = host.gpu_alloc.map_or(0, |gpu| gpu.0);
        let mut procs: Vec<(u64, Part, u64, bool)> = inventory
            .items
            .iter()
            .flat_map(|item| {
                let part = Part::Tab(Tab::of(item.kind));
                let chosen = choices
                    .get(&item.id)
                    .is_some_and(|c| c.action != Action::Keep);
                item.members.iter().filter_map(move |key| {
                    let own = snapshot.procs.get(&key.pid)?.own.as_ref()?;
                    (own.start == key.start).then_some((
                        own.start.0.min(now),
                        part,
                        own.footprint.0,
                        chosen,
                    ))
                })
            })
            .collect();
        procs.sort_by_key(|&(start, ..)| start);
        Holders {
            boot: host.boot_time.min(now),
            now,
            leak,
            kernel: host.wired.0.saturating_sub(leak).saturating_sub(gpu),
            procs,
        }
    }

    /// Held at `t`, adding to `procs` the processes from `procs[next..]`
    /// that started by then; times must not go back between calls.
    fn at(&self, t: u64, next: &mut usize, procs: &mut Held) -> Held {
        while let Some(&(_, part, bytes, chosen)) = self.procs.get(*next).filter(|p| p.0 <= t) {
            let into = if chosen {
                &mut procs.removed
            } else {
                &mut procs.kept
            };
            into[part.at()] += bytes;
            *next += 1;
        }
        let mut held = *procs;
        if t >= self.boot {
            let up = self.now - self.boot;
            held.kept[Part::Leak.at()] = match up {
                0 => self.leak,
                _ => {
                    (self.leak as u128 * u128::from(t.min(self.now) - self.boot) / u128::from(up))
                        as u64
                }
            };
            held.kept[Part::Kernel.at()] = self.kernel;
        }
        held
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::model::{Action, Bytes, Inventory, ItemId, Kind, Leak, Snapshot, StartTime};

    use super::super::fixture::{DAY, MB, NOW, listing, procs};
    use super::super::state::{By, Choice};
    use super::super::tab::Tab;
    use super::{Part, Window, now, series};

    const GB: u64 = 1 << 30;

    /// The fixture machine with the dev server's tree (350M) started an hour
    /// ago, a 2G leak, 5G wired of which 1G is the GPU's, booted 10 days ago.
    fn machine() -> (Snapshot, Inventory) {
        let mut machine = procs();
        for p in machine.iter_mut().filter(|p| [200, 201].contains(&p.pid.0)) {
            p.own.as_mut().unwrap().start = StartTime(NOW - 3600);
        }
        let (mut snapshot, mut inventory) = listing(machine);
        for host in [&mut snapshot.host, &mut inventory.host] {
            host.wired = Bytes(5 * GB);
            host.gpu_alloc = Some(Bytes(GB));
        }
        inventory.leak = Some(Leak {
            zone: "data.kalloc.1024".into(),
            bytes: Bytes(2 * GB),
            bytes_per_day: Bytes(0),
        });
        (snapshot, inventory)
    }

    fn server(inventory: &Inventory) -> ItemId {
        let found = inventory.items.iter().find(|i| i.kind == Kind::DevServer);
        found.unwrap().id.clone()
    }

    fn chose(id: &ItemId, action: Action) -> HashMap<ItemId, Choice> {
        let by = By::Hand;
        HashMap::from([(id.clone(), Choice { action, by })])
    }

    fn footprints(inventory: &Inventory, tab: Tab) -> u64 {
        let items = inventory.items.iter().filter(|i| Tab::of(i.kind) == tab);
        items.map(|i| i.footprint.0).sum()
    }

    #[test]
    fn demand_is_leak_other_kernel_and_every_footprint_and_cleaning_removes_the_chosen() {
        let (snapshot, inventory) = machine();
        let all: u64 = inventory.items.iter().map(|i| i.footprint.0).sum();
        let held = now(&snapshot, &inventory, &HashMap::new());
        assert_eq!(held.kept(Part::Leak), 2 * GB);
        assert_eq!(
            held.kept(Part::Kernel),
            2 * GB,
            "5G wired - 2G leak - 1G GPU"
        );
        assert_eq!(held.demand(), 4 * GB + all);
        assert_eq!((held.released(), held.after()), (0, held.demand()));

        let chosen = chose(&server(&inventory), Action::Kill);
        let held = now(&snapshot, &inventory, &chosen);
        assert_eq!(
            held.demand(),
            4 * GB + all,
            "choosing moves bytes, never adds"
        );
        assert_eq!(held.released(), 350 * MB);
        assert_eq!(held.removed(Part::Tab(Tab::Dev)), 350 * MB);
        assert_eq!(
            held.kept(Part::Tab(Tab::Dev)),
            footprints(&inventory, Tab::Dev) - 350 * MB
        );
        assert_eq!(held.after(), held.demand() - 350 * MB);
        assert_eq!(
            now(
                &snapshot,
                &inventory,
                &chose(&server(&inventory), Action::Keep)
            )
            .released(),
            0,
            "keep is not chosen"
        );
    }

    #[test]
    fn other_kernel_memory_is_floored_at_zero() {
        let (snapshot, mut inventory) = machine();
        inventory.host.wired = Bytes(2 * GB + GB / 2);
        let held = now(&snapshot, &inventory, &HashMap::new());
        assert_eq!(
            held.kept(Part::Kernel),
            0,
            "2.5G wired under 2G leak + 1G GPU"
        );
        inventory.leak = None;
        inventory.host.gpu_alloc = None;
        let held = now(&snapshot, &inventory, &HashMap::new());
        assert_eq!(
            (held.kept(Part::Leak), held.kept(Part::Kernel)),
            (0, 2 * GB + GB / 2)
        );
    }

    #[test]
    fn each_window_ends_now_and_starts_where_it_says() {
        let (snapshot, inventory) = machine();
        for (window, from) in [
            (Window::Day, NOW - DAY),
            (Window::Week, NOW - 7 * DAY),
            (Window::Boot, NOW - 10 * DAY),
        ] {
            let s = series(&snapshot, &inventory, &HashMap::new(), window, 48);
            assert_eq!(
                (s.from, s.to, s.columns.len()),
                (from, NOW, 48),
                "{window:?}"
            );
            assert_eq!(s.ram, 24 * GB);
            assert_eq!(
                s.columns.last(),
                Some(&now(&snapshot, &inventory, &HashMap::new())),
                "the last column is now"
            );
        }
        let s = series(&snapshot, &inventory, &HashMap::new(), Window::Day, 0);
        assert!(s.columns.is_empty());
        assert_eq!(Window::Day.turn(1), Window::Week);
        assert_eq!(Window::Boot.turn(1), Window::Day);
        assert_eq!(Window::Day.turn(2), Window::Boot);
    }

    #[test]
    fn a_process_holds_its_footprint_from_its_start_and_a_chosen_one_is_removed_from_then() {
        let (snapshot, inventory) = machine();
        let dev = Part::Tab(Tab::Dev);
        let others = footprints(&inventory, Tab::Dev) - 350 * MB;
        // 24 columns of an hour each: the server started at the end of the 23rd.
        let s = series(&snapshot, &inventory, &HashMap::new(), Window::Day, 24);
        let dev_at =
            |s: &super::Series, i: usize| (s.columns[i].kept(dev), s.columns[i].removed(dev));
        assert_eq!(dev_at(&s, 0), (others, 0), "only what started 3 days ago");
        assert_eq!(dev_at(&s, 21), (others, 0));
        assert_eq!(dev_at(&s, 22), (others + 350 * MB, 0), "from its start on");
        assert_eq!(dev_at(&s, 23), (others + 350 * MB, 0));

        let chosen = chose(&server(&inventory), Action::Kill);
        let s = series(&snapshot, &inventory, &chosen, Window::Day, 24);
        assert_eq!(
            dev_at(&s, 21),
            (others, 0),
            "nothing to remove before it started"
        );
        assert_eq!(dev_at(&s, 22), (others, 350 * MB));
        assert_eq!(dev_at(&s, 23), (others, 350 * MB));
        let sessions = Part::Tab(Tab::Sessions);
        assert_eq!(
            s.columns[0].kept(sessions),
            footprints(&inventory, Tab::Sessions),
            "older than the window: held from its first column"
        );
    }

    #[test]
    fn the_leak_grows_in_a_line_from_boot_and_other_kernel_is_flat_from_boot() {
        let (snapshot, inventory) = machine();
        let s = series(&snapshot, &inventory, &HashMap::new(), Window::Boot, 10);
        let leak: Vec<u64> = s.columns.iter().map(|c| c.kept(Part::Leak)).collect();
        let line: Vec<u64> = (1..=10).map(|day| 2 * GB * day / 10).collect();
        assert_eq!(leak, line, "a tenth more each of the ten days");
        assert!(s.columns.iter().all(|c| c.kept(Part::Kernel) == 2 * GB));

        let s = series(&snapshot, &inventory, &HashMap::new(), Window::Week, 7);
        assert_eq!(
            s.columns[0].kept(Part::Leak),
            2 * GB * 4 / 10,
            "4 of 10 days up"
        );

        let mut young = inventory.clone();
        young.host.boot_time = NOW - DAY / 2;
        let s = series(&snapshot, &young, &HashMap::new(), Window::Day, 4);
        let first = s.columns[0];
        assert_eq!(
            (first.kept(Part::Leak), first.kept(Part::Kernel)),
            (0, 0),
            "no kernel memory before boot"
        );
        assert_eq!(s.columns[2].kept(Part::Leak), GB, "half way from boot");
        assert_eq!(s.columns[2].kept(Part::Kernel), 2 * GB);
    }
}
