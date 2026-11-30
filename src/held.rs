//! What holds memory now, and since when: the numbers the panel under the
//! list draws and a history sample records. Read only from one snapshot and
//! its inventory, so the chart is memory held now placed at the time each
//! holder started, not a record of the past; the samples it lays over it are.

use crate::model::{Bytes, Inventory, ItemId, Sample, Snapshot};
use crate::tab::Tab;
use crate::units::DAY;

/// The chart's time span, in the order `]` steps through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Day,
    Week,
    Boot,
}

/// `turn` indexes `ALL` by `window as usize`: reordering `ALL` or the
/// variants apart fails the build.
const _: () = {
    let mut at = 0;
    while at < Window::ALL.len() {
        assert!(
            Window::ALL[at] as usize == at,
            "Window::ALL is not in declaration order"
        );
        at += 1;
    }
};

impl Window {
    /// In declaration order: a window's place here is `window as usize`.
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
/// What the rows `chosen` picks hold is what cleaning would remove.
pub fn now(snapshot: &Snapshot, inventory: &Inventory, chosen: impl Fn(&ItemId) -> bool) -> Held {
    let holders = Holders::new(snapshot, inventory, chosen);
    holders.at(holders.now, &mut 0, &mut Held::default())
}

/// What `inventory` measured, for the history: the host's memory, and what
/// holds it divided as the preview and the chart divide it.
pub fn sample(snapshot: &Snapshot, inventory: &Inventory) -> Sample {
    let held = now(snapshot, inventory, |_| false);
    let part = |part: Part| Bytes(held.kept(part));
    let host = &inventory.host;
    Sample {
        at: inventory.taken_at,
        boot: host.boot_time,
        ram: host.ram,
        wired: host.wired,
        compressed: host.compressed,
        swap_used: host.swap_used,
        leak: part(Part::Leak),
        other_kernel: part(Part::Kernel),
        sessions: part(Part::Tab(Tab::Sessions)),
        dev: part(Part::Tab(Tab::Dev)),
        apps: part(Part::Tab(Tab::Apps)),
        system: part(Part::Tab(Tab::System)),
        demand: Bytes(held.demand()),
    }
}

/// Each running process holds its footprint from its start onward, in its
/// row's tab, removed when `chosen` picks its row. The leak grows in a
/// straight line from nothing at boot; other kernel memory is flat from boot.
pub fn series(
    snapshot: &Snapshot,
    inventory: &Inventory,
    chosen: impl Fn(&ItemId) -> bool,
    window: Window,
    width: u16,
) -> Series {
    let holders = Holders::new(snapshot, inventory, chosen);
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

/// The latest of `samples` in each of `width` columns from `from` to `to`:
/// the columns `series` gives that window, each the one whose step ends at
/// or after the sample. A sample outside the window is in none, whichever
/// boot it was taken in, and so is one younger than `Sample::FRESH` at `to`:
/// it stands for the present, which the series' last column draws already.
pub fn measured(samples: &[Sample], from: u64, to: u64, width: u16) -> Vec<Option<&Sample>> {
    let mut columns = vec![None; usize::from(width)];
    let (span, width) = (u128::from(to.saturating_sub(from)), u128::from(width));
    let past = |s: &&Sample| s.at >= from && s.at.saturating_add(Sample::FRESH) <= to;
    let shown = samples.iter().filter(|s| width > 0 && past(s));
    for sample in shown {
        let reach = u128::from(sample.at - from) * width;
        let column = reach.div_ceil(span.max(1)).saturating_sub(1);
        let latest: &mut Option<&Sample> = &mut columns[column as usize];
        if latest.is_none_or(|kept| kept.at <= sample.at) {
            *latest = Some(sample);
        }
    }
    columns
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
    fn new(snapshot: &Snapshot, inventory: &Inventory, chosen: impl Fn(&ItemId) -> bool) -> Self {
        let host = &inventory.host;
        let now = inventory.taken_at;
        let leak = inventory.leak.as_ref().map_or(0, |leak| leak.bytes.0);
        let gpu = host.gpu_alloc.map_or(0, |gpu| gpu.0);
        let mut procs: Vec<(u64, Part, u64, bool)> = inventory
            .items
            .iter()
            .flat_map(|item| {
                let part = Part::Tab(Tab::of(item.kind()));
                let chosen = chosen(&item.id());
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
    use crate::fixture::{NOW, listing, procs};
    use crate::model::{Bytes, Inventory, ItemId, Kind, Leak, Sample, Snapshot, StartTime};
    use crate::tab::Tab;
    use crate::units::{DAY, GIB, HOUR, MB};

    use super::{Part, Window, measured, now, sample, series};

    /// The standard machine with the dev server's tree (350M) started an hour
    /// ago, a 2G leak, 5G wired of which 1G is the GPU's, booted 10 days ago.
    fn machine() -> (Snapshot, Inventory) {
        let mut machine = procs();
        for p in machine.iter_mut().filter(|p| [200, 201].contains(&p.pid.0)) {
            p.own.as_mut().unwrap().start = StartTime(NOW - HOUR);
        }
        let (mut snapshot, mut inventory) = listing(machine);
        for host in [&mut snapshot.host, &mut inventory.host] {
            host.wired = Bytes(5 * GIB);
            host.gpu_alloc = Some(Bytes(GIB));
        }
        inventory.leak = Some(Leak {
            zone: "data.kalloc.1024".into(),
            bytes: Bytes(2 * GIB),
            bytes_per_day: Bytes(0),
        });
        (snapshot, inventory)
    }

    fn server(inventory: &Inventory) -> ItemId {
        let found = inventory.items.iter().find(|i| i.kind() == Kind::DevServer);
        found.unwrap().id().clone()
    }

    /// Chooses the row `id` and no other.
    fn only(id: ItemId) -> impl Fn(&ItemId) -> bool {
        move |row| *row == id
    }

    fn none(_: &ItemId) -> bool {
        false
    }

    fn footprints(inventory: &Inventory, tab: Tab) -> u64 {
        let items = inventory.items.iter().filter(|i| Tab::of(i.kind()) == tab);
        items.map(|i| i.footprint.0).sum()
    }

    #[test]
    fn demand_is_leak_other_kernel_and_every_footprint_and_cleaning_removes_the_chosen() {
        let (snapshot, inventory) = machine();
        let all: u64 = inventory.items.iter().map(|i| i.footprint.0).sum();
        let held = now(&snapshot, &inventory, none);
        assert_eq!(held.kept(Part::Leak), 2 * GIB);
        assert_eq!(
            held.kept(Part::Kernel),
            2 * GIB,
            "5G wired - 2G leak - 1G GPU"
        );
        assert_eq!(held.demand(), 4 * GIB + all);
        assert_eq!((held.released(), held.after()), (0, held.demand()));

        let chosen = only(server(&inventory));
        let held = now(&snapshot, &inventory, chosen);
        assert_eq!(
            held.demand(),
            4 * GIB + all,
            "choosing moves bytes, never adds"
        );
        assert_eq!(held.released(), 350 * MB);
        assert_eq!(held.removed(Part::Tab(Tab::Dev)), 350 * MB);
        assert_eq!(
            held.kept(Part::Tab(Tab::Dev)),
            footprints(&inventory, Tab::Dev) - 350 * MB
        );
        assert_eq!(held.after(), held.demand() - 350 * MB);
    }

    #[test]
    fn other_kernel_memory_is_floored_at_zero() {
        let (snapshot, mut inventory) = machine();
        inventory.host.wired = Bytes(2 * GIB + GIB / 2);
        let held = now(&snapshot, &inventory, none);
        assert_eq!(
            held.kept(Part::Kernel),
            0,
            "2.5G wired under 2G leak + 1G GPU"
        );
        inventory.leak = None;
        inventory.host.gpu_alloc = None;
        let held = now(&snapshot, &inventory, none);
        assert_eq!(
            (held.kept(Part::Leak), held.kept(Part::Kernel)),
            (0, 2 * GIB + GIB / 2)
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
            let s = series(&snapshot, &inventory, none, window, 48);
            assert_eq!(
                (s.from, s.to, s.columns.len()),
                (from, NOW, 48),
                "{window:?}"
            );
            assert_eq!(s.ram, 24 * GIB);
            assert_eq!(
                s.columns.last(),
                Some(&now(&snapshot, &inventory, none)),
                "the last column is now"
            );
        }
        let s = series(&snapshot, &inventory, none, Window::Day, 0);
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
        let s = series(&snapshot, &inventory, none, Window::Day, 24);
        let dev_at =
            |s: &super::Series, i: usize| (s.columns[i].kept(dev), s.columns[i].removed(dev));
        assert_eq!(dev_at(&s, 0), (others, 0), "only what started 3 days ago");
        assert_eq!(dev_at(&s, 21), (others, 0));
        assert_eq!(dev_at(&s, 22), (others + 350 * MB, 0), "from its start on");
        assert_eq!(dev_at(&s, 23), (others + 350 * MB, 0));

        let chosen = only(server(&inventory));
        let s = series(&snapshot, &inventory, chosen, Window::Day, 24);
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
        let s = series(&snapshot, &inventory, none, Window::Boot, 10);
        let leak: Vec<u64> = s.columns.iter().map(|c| c.kept(Part::Leak)).collect();
        let line: Vec<u64> = (1..=10).map(|day| 2 * GIB * day / 10).collect();
        assert_eq!(leak, line, "a tenth more each of the ten days");
        assert!(s.columns.iter().all(|c| c.kept(Part::Kernel) == 2 * GIB));

        let s = series(&snapshot, &inventory, none, Window::Week, 7);
        assert_eq!(
            s.columns[0].kept(Part::Leak),
            2 * GIB * 4 / 10,
            "4 of 10 days up"
        );

        let mut young = inventory.clone();
        young.host.boot_time = NOW - DAY / 2;
        let s = series(&snapshot, &young, none, Window::Day, 4);
        let first = s.columns[0];
        assert_eq!(
            (first.kept(Part::Leak), first.kept(Part::Kernel)),
            (0, 0),
            "no kernel memory before boot"
        );
        assert_eq!(s.columns[2].kept(Part::Leak), GIB, "half way from boot");
        assert_eq!(s.columns[2].kept(Part::Kernel), 2 * GIB);
    }

    #[test]
    fn a_sample_is_the_host_and_what_holds_memory_now_and_demand_is_their_sum() {
        let (snapshot, mut inventory) = machine();
        inventory.host.compressed = Bytes(3 * GIB);
        inventory.host.swap_used = Bytes(GIB / 2);
        let all: u64 = inventory.items.iter().map(|i| i.footprint.0).sum();
        let tab = |tab: Tab| Bytes(footprints(&inventory, tab));
        let taken = sample(&snapshot, &inventory);
        assert_eq!(
            taken,
            Sample {
                at: NOW,
                boot: NOW - 10 * DAY,
                ram: Bytes(24 * GIB),
                wired: Bytes(5 * GIB),
                compressed: Bytes(3 * GIB),
                swap_used: Bytes(GIB / 2),
                leak: Bytes(2 * GIB),
                other_kernel: Bytes(2 * GIB),
                sessions: tab(Tab::Sessions),
                dev: tab(Tab::Dev),
                apps: tab(Tab::Apps),
                system: tab(Tab::System),
                demand: Bytes(4 * GIB + all),
            }
        );
        let parts = [
            taken.leak,
            taken.other_kernel,
            taken.sessions,
            taken.dev,
            taken.apps,
            taken.system,
        ];
        assert!(parts.iter().all(|part| part.0 > 0), "{parts:?}");
        assert_eq!(parts.iter().map(|part| part.0).sum::<u64>(), taken.demand.0);
        assert_eq!(
            taken.demand.0,
            now(&snapshot, &inventory, none).demand(),
            "the demand the preview shows"
        );
    }

    /// A sample taken at `at` in the boot at `boot`, told apart by `demand`.
    fn taken(at: u64, boot: u64, demand: u64) -> Sample {
        Sample {
            at,
            boot,
            ram: Bytes(24 * GIB),
            wired: Bytes(0),
            compressed: Bytes(0),
            swap_used: Bytes(0),
            leak: Bytes(0),
            other_kernel: Bytes(0),
            sessions: Bytes(0),
            dev: Bytes(0),
            apps: Bytes(0),
            system: Bytes(0),
            demand: Bytes(demand),
        }
    }

    /// Each column's sample by when it was taken and its demand.
    fn shown(columns: &[Option<&Sample>]) -> Vec<Option<(u64, u64)>> {
        let at = |s: &&Sample| (s.at, s.demand.0);
        columns
            .iter()
            .map(|column| column.as_ref().map(at))
            .collect()
    }

    #[test]
    fn a_sample_takes_the_column_whose_step_ends_at_or_after_it_and_none_outside_the_window() {
        // Ten columns over 1000 seconds: column i is the step ending at 1100 + 100 i.
        let at = |at: u64| taken(at, 0, at);
        let samples = [999, 1000, 1001, 1100, 1101, 1940, 2001].map(at);
        let mut expected = vec![None; 10];
        expected[0] = Some((1100, 1100));
        expected[1] = Some((1101, 1101));
        expected[9] = Some((1940, 1940));
        assert_eq!(shown(&measured(&samples, 1000, 2000, 10)), expected);
        assert_eq!(shown(&measured(&samples, 1000, 2000, 0)), []);

        let fresh = [1941, 1999, 2000].map(at);
        assert_eq!(
            shown(&measured(&fresh, 1000, 2000, 10)),
            vec![None; 10],
            "under a minute before the end is the present, which the series draws"
        );
    }

    #[test]
    fn many_samples_in_a_column_make_one_point_the_latest() {
        let samples = [
            taken(1150, 0, 1),
            taken(1190, 0, 2),
            taken(1120, 0, 3),
            taken(1170, 0, 4),
            taken(1190, 0, 5),
        ];
        let columns = measured(&samples, 1000, 2000, 10);
        assert_eq!(
            columns.iter().flatten().count(),
            1,
            "all five end in one column"
        );
        assert_eq!(
            shown(&columns)[1],
            Some((1190, 5)),
            "the latest taken, the later line on a tie"
        );
    }

    #[test]
    fn samples_from_before_this_boot_show_where_the_window_reaches_them() {
        let (snapshot, mut young) = machine();
        young.host.boot_time = NOW - DAY / 2;
        let before = NOW - 30 * DAY;
        let samples = [
            taken(NOW - 2 * DAY, before, 1),
            taken(NOW - 20 * HOUR, before, 2),
            taken(NOW - HOUR, young.host.boot_time, 3),
        ];
        let s = series(&snapshot, &young, none, Window::Day, 24);
        let day = shown(&measured(&samples, s.from, s.to, 24));
        assert_eq!(
            day[3],
            Some((NOW - 20 * HOUR, 2)),
            "an earlier boot's sample"
        );
        assert_eq!(day[22], Some((NOW - HOUR, 3)));
        assert_eq!(day.iter().flatten().count(), 2, "two days ago is outside");

        let s = series(&snapshot, &young, none, Window::Boot, 24);
        let boot = shown(&measured(&samples, s.from, s.to, 24));
        assert_eq!(
            boot.iter().flatten().collect::<Vec<_>>(),
            [&(NOW - HOUR, 3)],
            "since boot starts at this boot"
        );
    }
}
