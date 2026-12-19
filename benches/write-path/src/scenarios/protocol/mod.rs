//! WPD §12's certifying protocol: `repeat` runs a step several times
//! under the quiet gate, `gates` judges a run against WPD §8, and `decide`
//! runs every benchmark in order and applies the decision rules, then
//! prints the `caveats` the decision document must carry.

mod caveats;
pub(super) mod decide;
pub(super) mod gates;
pub(super) mod repeat;
