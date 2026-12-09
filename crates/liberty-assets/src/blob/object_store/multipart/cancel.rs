//! The store requests of a multipart upload that must not be cut short
//! when the `put_stream` future is dropped mid-request (the client went
//! away): starting it (the store registers the upload before it answers,
//! so a dropped start would lose the upload id), completing it and
//! aborting it. Each runs under [`run`]: awaited by the caller, or, if the
//! caller is dropped first, handed to [`DetachedAborts`] (same cap, same
//! logging), which drives it to the end:
//!
//! | Request | Dropped mid-request |
//! |---|---|
//! | start | finished, then the upload it began is aborted |
//! | complete (`finish`) | finished: every part is uploaded, so the object is whole |
//! | abort | finished |

use futures_util::future::BoxFuture;

use super::super::aborts::DetachedAborts;
use crate::blob::BlobKey;

/// A store request that owns what it needs, so it can outlive its caller.
pub(super) type Request<T> = BoxFuture<'static, ::object_store::Result<T>>;

/// What to run detached when the caller of [`run`] is dropped mid-request.
pub(super) type Detach<T> = fn(Request<T>) -> Request<()>;

/// Awaits `request`; if this future is dropped first, `detach(request)`
/// runs as a detached abort of the upload to `key`.
pub(super) async fn run<T: 'static>(
    request: Request<T>,
    detach: Detach<T>,
    key: &BlobKey,
    aborts: &DetachedAborts,
) -> ::object_store::Result<T> {
    let mut guard = DetachOnDrop {
        pending: Some((request, detach)),
        key: key.clone(),
        aborts: aborts.clone(),
    };
    let Some((pending, _)) = guard.pending.as_mut() else {
        unreachable!("set above, taken only below")
    };
    let answer = pending.await;
    // Disarmed: the request ended here.
    guard.pending = None;
    answer
}

/// Runs a request whose caller went away to its end.
struct DetachOnDrop<T: 'static> {
    pending: Option<(Request<T>, Detach<T>)>,
    key: BlobKey,
    aborts: DetachedAborts,
}

impl<T: 'static> Drop for DetachOnDrop<T> {
    fn drop(&mut self) {
        let Some((pending, detach)) = self.pending.take() else {
            return;
        };
        // Every outcome (a failed request included) is logged by `spawn`.
        self.aborts.spawn(&self.key, detach(pending));
    }
}

/// [`Detach`] of a start: finish it, then abort the upload it began.
pub(super) fn abort_started(
    start: Request<Box<dyn ::object_store::MultipartUpload>>,
) -> Request<()> {
    Box::pin(async move { start.await?.abort().await })
}

/// [`Detach`] of a completion or an abort: finish it.
pub(super) fn finish<T: Send + 'static>(request: Request<T>) -> Request<()> {
    Box::pin(async move { request.await.map(drop) })
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use ::object_store::{MultipartUpload, PutPayload, PutResult, UploadPart};
    use liberty_core::Sha256Hex;
    use tokio::sync::{Notify, oneshot};

    use super::{Request, abort_started, finish, run};
    use crate::blob::BlobKey;
    use crate::blob::object_store::aborts::DetachedAborts;

    type Boxed<'a, T> = Pin<Box<dyn Future<Output = ::object_store::Result<T>> + Send + 'a>>;

    /// Set when a request ran to its end, and woken then.
    #[derive(Debug, Clone, Default)]
    struct Ended {
        flag: Arc<AtomicBool>,
        notify: Arc<Notify>,
    }

    impl Ended {
        fn mark(&self) {
            self.flag.store(true, Ordering::SeqCst);
            self.notify.notify_one();
        }

        fn is_set(&self) -> bool {
            self.flag.load(Ordering::SeqCst)
        }
    }

    /// An upload that records its abort.
    #[derive(Debug)]
    struct Upload(Ended);

    impl MultipartUpload for Upload {
        fn put_part(&mut self, _data: PutPayload) -> UploadPart {
            Box::pin(async { Ok(()) })
        }

        fn complete<'a, 'b>(&'a mut self) -> Boxed<'b, PutResult>
        where
            'a: 'b,
            Self: 'b,
        {
            Box::pin(async {
                Ok(PutResult {
                    e_tag: None,
                    version: None,
                    extensions: ::object_store::Extensions::default(),
                })
            })
        }

        fn abort<'a, 'b>(&'a mut self) -> Boxed<'b, ()>
        where
            'a: 'b,
            Self: 'b,
        {
            Box::pin(async move {
                self.0.mark();
                Ok(())
            })
        }
    }

    fn key() -> BlobKey {
        BlobKey::blob(&Sha256Hex::from_bytes([0xcd; 32]))
    }

    /// A request that answers `answer` once `release` fires, like a store
    /// answer in flight.
    fn delayed<T: Send + 'static>(release: oneshot::Receiver<()>, answer: T) -> Request<T> {
        Box::pin(async move {
            release
                .await
                .map_err(|closed| ::object_store::Error::Generic {
                    store: "test",
                    source: closed.into(),
                })?;
            Ok(answer)
        })
    }

    /// Polls `run(request, detach)` once, drops it mid-request, then lets
    /// the store answer.
    async fn drop_mid_request<T: 'static>(
        request: Request<T>,
        detach: super::Detach<T>,
        release: oneshot::Sender<()>,
    ) {
        let key = key();
        let aborts = DetachedAborts::new(1);
        let mut running = Box::pin(run(request, detach, &key, &aborts));
        assert!(futures_util::poll!(&mut running).is_pending());
        drop(running);
        release.send(()).expect("the detached request still waits");
    }

    /// Waits (at most 10 s) until `ended` is marked.
    async fn ended_within(ended: &Ended) {
        tokio::time::timeout(std::time::Duration::from_secs(10), ended.notify.notified())
            .await
            .expect("the detached request ran to its end within 10 s");
    }

    #[tokio::test]
    async fn a_start_dropped_mid_request_aborts_the_upload_it_began() {
        let aborted = Ended::default();
        let (release, released) = oneshot::channel();
        let upload: Box<dyn MultipartUpload> = Box::new(Upload(aborted.clone()));
        drop_mid_request(delayed(released, upload), abort_started, release).await;
        ended_within(&aborted).await;
        assert!(aborted.is_set());
    }

    #[tokio::test]
    async fn a_completion_or_abort_dropped_mid_request_runs_to_its_end() {
        let ended = Ended::default();
        let (release, released) = oneshot::channel();
        let marked = ended.clone();
        let request: Request<()> = Box::pin(async move {
            delayed(released, ()).await?;
            marked.mark();
            Ok(())
        });
        drop_mid_request(request, finish, release).await;
        ended_within(&ended).await;
        assert!(ended.is_set());
    }

    #[tokio::test]
    async fn a_request_that_ends_is_not_detached() {
        let aborted = Ended::default();
        let (release, released) = oneshot::channel();
        release.send(()).expect("receiver alive");
        let upload: Box<dyn MultipartUpload> = Box::new(Upload(aborted.clone()));
        let started = run(
            delayed(released, upload),
            abort_started,
            &key(),
            &DetachedAborts::new(1),
        )
        .await
        .expect("start");
        drop(started);
        tokio::task::yield_now().await;
        assert!(!aborted.is_set());
    }
}
