//! Bounded JSON serialisation: write a response at most `limit` bytes
//! long, refusing the first write past it, so a result never grows past
//! the memory reserved for it (SEC-1, `result_memory`). One pass, no
//! second copy; [`bounded_json_len`] counts without allocating.

/// Serialise once, refusing the first write past the caller's remaining
/// result budget. Each endpoint keeps its own wire formatter and error
/// mapping. An I/O error means the output would exceed `limit` bytes.
pub(crate) fn bounded_json(
    output: &impl serde::Serialize,
    limit: u64,
    formatter: impl serde_json::ser::Formatter,
) -> serde_json::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    write_bounded(output, limit, formatter, &mut bytes)?;
    Ok(bytes)
}

/// Count compact JSON bytes with the same bound, without allocating a copy.
pub(crate) fn bounded_json_len(
    input: &impl serde::Serialize,
    limit: usize,
) -> serde_json::Result<usize> {
    let written = write_bounded(
        input,
        limit as u64,
        serde_json::ser::CompactFormatter,
        std::io::sink(),
    )?;
    // The writer cannot accept more than the usize limit.
    usize::try_from(written).map_err(serde::ser::Error::custom)
}

fn write_bounded(
    output: &impl serde::Serialize,
    limit: u64,
    formatter: impl serde_json::ser::Formatter,
    sink: impl std::io::Write,
) -> serde_json::Result<u64> {
    struct Writer<W> {
        sink: W,
        remaining: u64,
    }

    impl<W: std::io::Write> std::io::Write for Writer<W> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.remaining = self
                .remaining
                .checked_sub(buf.len() as u64)
                .ok_or(std::io::ErrorKind::FileTooLarge)?;
            self.sink.write_all(buf)?;
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.sink.flush()
        }
    }

    let mut writer = Writer {
        sink,
        remaining: limit,
    };
    output.serialize(&mut serde_json::Serializer::with_formatter(
        &mut writer,
        formatter,
    ))?;
    Ok(limit - writer.remaining)
}
