//! The TUI tests' helpers, on the machine of `crate::fixture`.

use std::collections::BTreeMap;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Size;

use crate::fixture::{listing, procs};
use crate::model::ItemKey;
use crate::rules::{Pin, Rules};

use super::state::{CHROME, Event, State};

/// Rules no threshold of which matches anything, with these pins.
pub fn rules(pins: &[(&ItemKey, Pin)]) -> Rules {
    Rules {
        daemon_max_cpu_pct: 0.0,
        dev_server_min_age_hours: u32::MAX,
        agent_idle_days: u32::MAX,
        messenger_min_gb: f64::INFINITY,
        messengers: Vec::new(),
        pins: pins
            .iter()
            .map(|&(key, pin)| (key.clone(), pin))
            .collect::<BTreeMap<_, _>>(),
    }
}

/// A terminal 100 columns wide and `rows` lines tall.
pub fn size(rows: u16) -> Size {
    Size::new(100, rows)
}

/// The machine on a terminal `rows` lines tall, under `rules(&[])`.
pub fn state(rows: u16) -> State {
    let (snapshot, inventory) = listing(procs());
    State::new(snapshot, inventory, rules(&[]), size(rows))
}

pub fn tall() -> State {
    state(CHROME + 40)
}

pub fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

pub fn chars(text: &str) -> Vec<Event> {
    text.chars().map(|c| key(KeyCode::Char(c))).collect()
}
