//! [`PrefaceDeadline`]: a deadline on a new connection until it shows its
//! protocol. hyper-util's auto builder reads up to 24 bytes to tell HTTP/1
//! from the HTTP/2 preface with no timeout of its own, and hyper's
//! `header_read_timeout` starts only once HTTP/1 is chosen, so a silent or
//! partial-preface connection would hold its connection permit for ever
//! (security audit 2026-12-03, SEC-2, review round 1).
//!
//! The deadline holds while every byte read so far is a prefix of the
//! HTTP/2 preface; the first byte that is not (an HTTP/1 request line) or
//! the preface's last byte disarms it. From there hyper's HTTP/1 header
//! timeout, or the HTTP/2 idle timeout and keep-alive, take over. A read
//! that is still waiting at the deadline fails with `TimedOut`, and hyper
//! closes the connection. O(1) per byte, for the first 24 bytes only.

use std::future::Future as _;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Sleep, sleep};

/// The HTTP/2 connection preface (RFC 9113 §3.4).
const H2_PREFACE: &[u8; 24] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// `inner`, whose reads fail once `timeout` passes before the protocol
/// is known.
pub(super) struct PrefaceDeadline<T> {
    inner: T,
    /// Armed until the protocol is known.
    deadline: Option<Pin<Box<Sleep>>>,
    /// Bytes of [`H2_PREFACE`] matched so far.
    matched: usize,
}

impl<T> PrefaceDeadline<T> {
    /// Wraps `inner`; the clock starts now.
    pub(super) fn new(inner: T, timeout: Duration) -> Self {
        Self {
            inner,
            deadline: Some(Box::pin(sleep(timeout))),
            matched: 0,
        }
    }

    /// Follows `bytes` through the preface; disarms the deadline once the
    /// protocol is known.
    fn observe(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if H2_PREFACE.get(self.matched) != Some(&byte) {
                self.deadline = None;
                return;
            }
            self.matched += 1;
        }
        if self.matched == H2_PREFACE.len() {
            self.deadline = None;
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for PrefaceDeadline<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.deadline.is_none() {
            return Pin::new(&mut this.inner).poll_read(cx, buf);
        }
        let before = buf.filled().len();
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                this.observe(&buf.filled()[before..]);
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Pending => match this.deadline.as_mut().map(|d| d.as_mut().poll(cx)) {
                Some(Poll::Ready(())) => Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "no HTTP request line or HTTP/2 preface within header_read_timeout",
                ))),
                Some(Poll::Pending) | None => Poll::Pending,
            },
        }
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for PrefaceDeadline<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the deadline is still armed after reading `chunks`.
    fn still_armed(chunks: &[&[u8]]) -> bool {
        let mut wrapper = PrefaceDeadline::new((), Duration::from_secs(60));
        for chunk in chunks {
            wrapper.observe(chunk);
        }
        wrapper.deadline.is_some()
    }

    #[tokio::test]
    async fn the_deadline_holds_until_the_protocol_is_known() {
        assert!(still_armed(&[]));
        assert!(still_armed(&[b"PRI * HTTP/2.0\r\n"]));
        assert!(still_armed(&[b"P", b"RI * HTTP/2.0\r\n\r\nSM\r\n\r"]));
        assert!(!still_armed(&[H2_PREFACE]));
        assert!(!still_armed(&[b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0"]));
        assert!(!still_armed(&[b"G"]));
        assert!(!still_armed(&[b"POST / HTTP/1.1\r\n"]));
        assert!(!still_armed(&[b"PRI", b"X"]));
    }
}
