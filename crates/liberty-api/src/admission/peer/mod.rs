//! The client address ([`Peer`]) and what one address may hold.
//!
//! - `table`: [`Peer`] and [`PeerTable`], one semaphore per address for
//!   the per-address caps (result memory, request text, connections).
//! - `client`: [`TrustedProxies`] and [`ClientAddress`], which address a
//!   request comes from (the TCP peer, or behind a trusted reverse proxy
//!   its `X-Forwarded-For` client).
//! - `connections`: [`ConnectionCaps`], the connections one address, and
//!   the trusted proxies together, may hold.
//! - `exports`: [`ExportSlots`], the export gate paired with a per-address cap.
//! - `memory`: [`PeerMemory`], what one address may hold of the result
//!   memory.

mod client;
mod connections;
mod exports;
mod memory;
mod table;

pub(crate) use client::ClientAddress;
pub use client::{TrustedProxies, TrustedProxy, TrustedProxyError};
pub(crate) use connections::{ConnectionCaps, ConnectionSlot, Refused};
pub(crate) use exports::{ExportRefused, ExportSlot, ExportSlots};
pub(crate) use memory::{PeerLimit, PeerMemory};
pub(crate) use table::{Peer, PeerPermit, PeerTable, PooledPermit};
