//! [`Unit`]: the unit of an instrument, in UCUM as the semantic conventions
//! write it.

/// The unit of an instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::IntoStaticStr)]
pub enum Unit {
    /// A dimensionless fraction (`1`).
    #[strum(serialize = "1")]
    Ratio,
    /// Seconds (`s`).
    #[strum(serialize = "s")]
    Seconds,
    /// Requests (`{request}`).
    #[strum(serialize = "{request}")]
    Requests,
    /// Admission slots (`{slot}`).
    #[strum(serialize = "{slot}")]
    Slots,
    /// Database connections (`{connection}`).
    #[strum(serialize = "{connection}")]
    Connections,
    /// Pool acquire timeouts (`{timeout}`).
    #[strum(serialize = "{timeout}")]
    Timeouts,
    /// Evaluation steps (`{step}`).
    #[strum(serialize = "{step}")]
    Steps,
    /// Query scans (`{scan}`).
    #[strum(serialize = "{scan}")]
    Scans,
    /// Log events (`{event}`).
    #[strum(serialize = "{event}")]
    Events,
    /// Log lines (`{line}`).
    #[strum(serialize = "{line}")]
    Lines,
    /// Datasets (`{dataset}`).
    #[strum(serialize = "{dataset}")]
    Datasets,
    /// Bytes (`By`).
    #[strum(serialize = "By")]
    Bytes,
    /// Cache hits (`{hit}`).
    #[strum(serialize = "{hit}")]
    Hits,
    /// Cache misses (`{miss}`).
    #[strum(serialize = "{miss}")]
    Misses,
    /// Cache entries (`{entry}`).
    #[strum(serialize = "{entry}")]
    Entries,
    /// Transform renders (`{render}`).
    #[strum(serialize = "{render}")]
    Renders,
    /// Cache writes (`{write}`).
    #[strum(serialize = "{write}")]
    Writes,
    /// Job attempts (`{attempt}`).
    #[strum(serialize = "{attempt}")]
    Attempts,
    /// Garbage-collection sweeps (`{sweep}`).
    #[strum(serialize = "{sweep}")]
    Sweeps,
    /// Stored blobs (`{blob}`).
    #[strum(serialize = "{blob}")]
    Blobs,
    /// Stored objects (`{object}`).
    #[strum(serialize = "{object}")]
    Objects,
    /// Runtime tasks (`{task}`).
    #[strum(serialize = "{task}")]
    Tasks,
}

impl Unit {
    /// The unit as exported.
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}
