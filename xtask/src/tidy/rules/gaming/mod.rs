//! Anti-gaming rules (design spec §7.5) over non-test code: no suite
//! knowledge, no test-only behaviour switches, `tests` modules always
//! `#[cfg(test)]`, and the pattern-audit warnings.
//!
//! - `patterns`: review warnings for non-test product code.
//! - `suite_leak`: product code must not know the referee.
//! - `test_switch`: product code behaves the same under test.
//! - `tests_cfg`: every `mod tests` (inline or file, at any depth) is gated by `#[cfg(test)]`.

mod patterns;
mod suite_leak;
mod test_switch;
mod tests_cfg;

pub(crate) use patterns::Patterns;
pub(crate) use suite_leak::SuiteLeak;
pub(crate) use test_switch::TestSwitch;
pub(crate) use tests_cfg::TestsCfg;
