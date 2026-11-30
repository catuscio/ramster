//! The units times and sizes are counted in.

pub const MINUTE: u64 = 60;
pub const HOUR: u64 = 60 * MINUTE;
pub const DAY: u64 = 24 * HOUR;
/// 2^20 bytes: the `M` a size prints.
pub const MB: u64 = 1 << 20;
/// 2^30 bytes: the `G` a size prints.
pub const GIB: u64 = 1 << 30;
