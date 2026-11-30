//! The tabs the list is split into, which also divide what holds memory in
//! the panel and in a history sample.

use crate::model::Kind;

/// Declared in tab bar order, the order of `ALL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Sessions,
    Dev,
    Apps,
    System,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Sessions, Tab::Dev, Tab::Apps, Tab::System];

    /// The tab that holds rows of `kind`: the one place that decides it.
    pub const fn of(kind: Kind) -> Tab {
        match kind {
            Kind::AgentSession => Tab::Sessions,
            Kind::DevServer | Kind::Daemon | Kind::Other => Tab::Dev,
            Kind::App => Tab::Apps,
            Kind::System => Tab::System,
        }
    }

    /// The tab a digit key shows, `1` for the first.
    pub fn keyed(key: char) -> Option<Tab> {
        let at = key.to_digit(10)?.checked_sub(1)?;
        Tab::ALL.get(at as usize).copied()
    }

    pub const fn name(self) -> &'static str {
        match self {
            Tab::Sessions => "Sessions",
            Tab::Dev => "Dev",
            Tab::Apps => "Apps",
            Tab::System => "System",
        }
    }
}
