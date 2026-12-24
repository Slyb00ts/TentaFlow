// =============================================================================
// File: services/data_watch/mod.rs - whether the data a flow brings is as it usually is
//
// The block "data_watch" stands where the data comes in. It counts what came
// (`measure`), compares it with the author's limits and with the runs before (`judge`)
// and keeps the numbers of the run (`store`). Alerts read the last run of every such
// block, so whoever is told of failed flows is told of odd data as well.
//
// Only counts, kinds and names of columns are kept, never a value.
// =============================================================================

pub mod judge;
pub mod measure;
pub mod store;

pub use judge::{remarks, rules, Columns, Remark, Rules, Then};
pub use measure::Measured;
