//! Validate the stream beyond the first tar end marker.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};

use super::io::map_io;
use crate::archive::limits::RatioGuard;
use crate::{Error, Result};

/// Tar stops at its first zero block. Only zero padding may follow.
/// Read through every gzip member to check CRC and size, keeping the
/// ratio guard in the read path. O(tail bytes) time and O(1) space.
pub(super) fn finish(
    mut src: impl Read,
    ratio: Option<&RatioGuard>,
    cancel: &AtomicBool,
) -> Result<()> {
    let context = if ratio.is_some() {
        "gzip trailer"
    } else {
        "tar padding"
    };
    let mut buffer = [0; 8192];
    while !cancel.load(Ordering::Acquire) {
        let count = match src.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(map_io(e, context, ratio)),
        };
        if buffer[..count].iter().any(|&byte| byte != 0) {
            return Err(Error::MalformedTar {
                message:
                    "nonzero data after the tar end marker. Supply one complete export at a time"
                        .to_owned(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct CancelOnRead<'a>(&'a AtomicBool);

    impl Read for CancelOnRead<'_> {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            assert!(
                !self.0.swap(true, Ordering::AcqRel),
                "retried after cancellation"
            );
            Err(io::ErrorKind::Interrupted.into())
        }
    }

    #[test]
    fn cancellation_stops_an_interrupted_trailer_read() {
        let cancel = AtomicBool::new(false);
        super::finish(CancelOnRead(&cancel), None, &cancel).unwrap();
        assert!(cancel.load(Ordering::Acquire));
    }
}
