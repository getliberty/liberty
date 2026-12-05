//! `opcodes!`: one table row per operation yields the [`Op`] variant, its
//! [`OpKind`], opcode number and name, and how its parameters are read from
//! and written to the wire. Adding or reordering an operation is one row.
//!
//! A row is `doc, opcode, Name, shape, (fields)`; the shape names the wire
//! parameters (`params.rs`): `none`, `value`, `string`, `uint`,
//! `value_key` (a value, then a key) or `range` (two indices).
//!
//! [`Op`]: super::Op
//! [`OpKind`]: super::OpKind

/// Defines `Op`, `OpKind` and their wire (de)coding from the table.
macro_rules! opcodes {
    ($(
        $(#[doc = $doc:literal])*
        $code:literal $name:ident $shape:ident
            $(( $tuple:ty ))?
            $({ $( $(#[doc = $fdoc:literal])* $field:ident : $fty:ty ),* $(,)? })?
    ;)*) => {
        /// One operation of a Mendoza patch. Composite operations are
        /// shortcuts for a fixed sequence of primitive ones, as noted per
        /// variant.
        #[derive(Debug, Clone)]
        pub enum Op {
            $(
                $(#[doc = $doc])*
                $name $(( $tuple ))? $({ $( $(#[doc = $fdoc])* $field: $fty ),* })?,
            )*
        }

        /// Which operation an [`Op`] is, without its parameters; its
        /// discriminant is the opcode on the wire.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum OpKind {
            $(
                $(#[doc = $doc])*
                $name = $code,
            )*
        }

        impl OpKind {
            /// Every operation, in opcode order.
            pub const ALL: &[OpKind] = &[$(OpKind::$name),*];

            /// The operation with this opcode, if any.
            pub fn from_opcode(opcode: u8) -> Option<Self> {
                match opcode {
                    $($code => Some(OpKind::$name),)*
                    _ => None,
                }
            }

            /// The opcode on the wire.
            pub fn opcode(self) -> u8 {
                self as u8
            }

            /// The name used in the format documentation.
            pub fn name(self) -> &'static str {
                match self {
                    $(OpKind::$name => stringify!($name),)*
                }
            }
        }

        impl Op {
            /// Which operation this is.
            pub fn kind(&self) -> OpKind {
                match self {
                    $(Op::$name { .. } => OpKind::$name,)*
                }
            }

            /// The 8-bit opcode of this operation on the wire.
            pub fn opcode(&self) -> u8 {
                self.kind().opcode()
            }

            /// Reads the parameters of a `kind` operation from `wire`.
            pub(crate) fn read<R: super::params::ReadParams>(
                kind: OpKind,
                wire: &mut R,
            ) -> Result<Self, crate::Error> {
                Ok(match kind {
                    $(OpKind::$name => super::params::$shape!(read $name wire),)*
                })
            }

            /// Writes the parameters (not the opcode) to `wire`.
            pub(crate) fn write<'a, W: super::params::WriteParams<'a>>(
                &'a self,
                wire: &mut W,
            ) -> Result<(), W::Error> {
                // `a` and `b` are written here so that the pattern and the
                // body (two macro expansions) see the same bindings.
                match self {
                    $(super::params::$shape!(pattern $name a b) => {
                        super::params::$shape!(write wire a b)
                    })*
                }
            }
        }
    };
}

pub(super) use opcodes;
