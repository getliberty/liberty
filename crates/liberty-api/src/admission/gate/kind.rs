//! [`GateKind`]: the closed set of admission gates, as exported on the
//! `liberty.gate` telemetry attribute, and its compact `u8` form for
//! [`WaitingGate`](super::WaitingGate).

/// Which admission gate held or refused work: the closed value set of the
/// `liberty.gate` telemetry attribute (plan `2026-12-04-observability` §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GateKind {
    /// Concurrent HTTP requests (`HttpLimits::max_concurrent_requests`) and
    /// request-text memory pre-budgeting.
    Requests,
    /// Open SSE listener streams (`HttpLimits::max_listeners`).
    Listeners,
    /// Concurrent GROQ query evaluations (the query slots).
    QuerySlot,
    /// Open `/data/export` streams, each holding its snapshot's pooled
    /// connection (`HttpLimits::max_concurrent_exports`, carved out of the
    /// pool by `PoolPartition`).
    Export,
    /// Database connection pool and reserve store slots.
    DbPool,
    /// The asset compute pool (transforms and upload metadata); occupancy
    /// and refusals come from the pool itself (`telemetry::assets`).
    Compute,
    /// Node commit pool saturation (immediate refusal only).
    CommitNode,
    /// Per-dataset commit saturation, aggregated across datasets.
    CommitDataset,
    /// Result memory for a response written before its size was known,
    /// when neither the result pool nor staging has its bytes
    /// (`admission::staging`; immediate refusal only).
    ResultMemory,
    /// Connections closed at accept because their address holds its
    /// `HttpLimits::max_connections_per_peer` (refusals only).
    PeerConnections,
    /// Connections closed at accept because the trusted proxies hold
    /// `max_connections` minus `direct_connection_reserve` (refusals only).
    ProxyConnections,
    /// Connections closed at accept because their network (IPv6 /48,
    /// IPv4 /24) holds `HttpLimits::max_connections_per_network`
    /// (refusals only).
    NetworkConnections,
    /// Connections closed at accept because only the light peers' reserve
    /// (`HttpLimits::light_peer_reserve`) is left and their address
    /// already holds connections (refusals only).
    LightPeerReserve,
    /// `/data/export` requests refused because their address holds its
    /// `HttpLimits::max_exports_per_peer` share (refusals only).
    PeerExports,
}

impl GateKind {
    /// The attribute value as exported on `liberty.gate`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Requests => "requests",
            Self::Listeners => "listeners",
            Self::QuerySlot => "query_slot",
            Self::DbPool => "db_pool",
            Self::Compute => "compute",
            Self::Export => "export",
            Self::CommitNode => "commit_node",
            Self::CommitDataset => "commit_dataset",
            Self::ResultMemory => "result_memory",
            Self::PeerConnections => "peer_connections",
            Self::ProxyConnections => "proxy_connections",
            Self::NetworkConnections => "network_connections",
            Self::LightPeerReserve => "light_peer_reserve",
            Self::PeerExports => "peer_exports",
        }
    }

    pub(super) const fn to_u8(self) -> u8 {
        match self {
            Self::Requests => 1,
            Self::Listeners => 2,
            Self::QuerySlot => 3,
            Self::DbPool => 4,
            Self::Compute => 5,
            Self::Export => 6,
            Self::CommitNode => 7,
            Self::CommitDataset => 8,
            Self::ResultMemory => 9,
            Self::PeerConnections => 10,
            Self::ProxyConnections => 11,
            Self::NetworkConnections => 12,
            Self::LightPeerReserve => 13,
            Self::PeerExports => 14,
        }
    }

    pub(super) const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Requests),
            2 => Some(Self::Listeners),
            3 => Some(Self::QuerySlot),
            4 => Some(Self::DbPool),
            5 => Some(Self::Compute),
            6 => Some(Self::Export),
            7 => Some(Self::CommitNode),
            8 => Some(Self::CommitDataset),
            9 => Some(Self::ResultMemory),
            10 => Some(Self::PeerConnections),
            11 => Some(Self::ProxyConnections),
            12 => Some(Self::NetworkConnections),
            13 => Some(Self::LightPeerReserve),
            14 => Some(Self::PeerExports),
            _ => None,
        }
    }
}
