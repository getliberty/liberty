//! The wire parameters of an operation, by shape. Each shape macro has
//! three rules for `opcodes!`: `read` (build the variant from the wire),
//! `pattern` (bind the variant's parameters to `a` and `b`) and `write`
//! (put the bound parameters on the wire).

use liberty_value::{Str, Value};

use crate::Error;

/// Where decoding reads parameters from.
pub(crate) trait ReadParams {
    /// Any JSON value.
    fn value(&mut self) -> Result<Value, Error>;
    /// A string (a key or text).
    fn string(&mut self) -> Result<Str, Error>;
    /// A non-negative integer (an index or ancestor count).
    fn uint(&mut self) -> Result<usize, Error>;
}

/// Where encoding writes parameters to, borrowing them for `'a`.
pub(crate) trait WriteParams<'a> {
    /// What writing can fail with.
    type Error;
    /// Any JSON value.
    fn value(&mut self, value: &'a Value) -> Result<(), Self::Error>;
    /// A string.
    fn string(&mut self, text: &'a str) -> Result<(), Self::Error>;
    /// A non-negative integer.
    fn uint(&mut self, n: &'a usize) -> Result<(), Self::Error>;
}

/// No parameters.
macro_rules! none {
    (read $name:ident $wire:ident) => {
        $crate::Op::$name
    };
    (pattern $name:ident $a:ident $b:ident) => {
        $crate::Op::$name
    };
    (write $wire:ident $a:ident $b:ident) => {
        Ok(())
    };
}

/// One parameter, read and written by the [`ReadParams`] and
/// [`WriteParams`] method `$param`: the one rule set of the single-parameter
/// shapes below.
macro_rules! one {
    ($param:ident read $name:ident $wire:ident) => {
        $crate::Op::$name($wire.$param()?)
    };
    ($param:ident pattern $name:ident $a:ident $b:ident) => {
        $crate::Op::$name($a)
    };
    ($param:ident write $wire:ident $a:ident $b:ident) => {
        $wire.$param($a)
    };
}

/// One JSON value.
macro_rules! value {
    ($($rule:tt)*) => {
        $crate::op::params::one!(value $($rule)*)
    };
}

/// One string.
macro_rules! string {
    ($($rule:tt)*) => {
        $crate::op::params::one!(string $($rule)*)
    };
}

/// One index.
macro_rules! uint {
    ($($rule:tt)*) => {
        $crate::op::params::one!(uint $($rule)*)
    };
}

/// A value, then the key to store it under.
macro_rules! value_key {
    (read $name:ident $wire:ident) => {{
        let value = $wire.value()?;
        let key = $wire.string()?;
        $crate::Op::$name { value, key }
    }};
    (pattern $name:ident $a:ident $b:ident) => {
        $crate::Op::$name { value: $a, key: $b }
    };
    (write $wire:ident $a:ident $b:ident) => {
        $wire.value($a).and_then(|()| $wire.string($b))
    };
}

/// A range: start and end index.
macro_rules! range {
    (read $name:ident $wire:ident) => {{
        let left = $wire.uint()?;
        let right = $wire.uint()?;
        $crate::Op::$name { left, right }
    }};
    (pattern $name:ident $a:ident $b:ident) => {
        $crate::Op::$name {
            left: $a,
            right: $b,
        }
    };
    (write $wire:ident $a:ident $b:ident) => {
        $wire.uint($a).and_then(|()| $wire.uint($b))
    };
}

pub(super) use {none, one, range, string, uint, value, value_key};
