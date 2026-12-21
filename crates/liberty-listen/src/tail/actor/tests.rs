use std::sync::Arc;

use liberty_core::{AclMode, DatasetScope, ListenLimits};
use liberty_store::{DatasetHandle, Materializer, NoCache, ReadAccess, Seq, Store, StoreOptions};
use liberty_wire::ListenVisibility;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::{Notify, mpsc, oneshot};

use super::{Command, Shell};
use crate::core::dataset::DatasetCore;
use crate::core::delivery::NodeBudget;
use crate::core::subscriber::{Live, Subscriber};
use crate::filter::compile::tests::filter;
use crate::spec::{EventShape, ListenerSpec, Visible};

/// A tailer without its task, over a store that never connects.
fn shell() -> Shell {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    let store = Store::from_pool(pool, StoreOptions::TEST).unwrap();
    let ds = DatasetHandle {
        id: 1,
        scope: DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        },
        acl_mode: AclMode::Private,
    };
    Shell {
        bodies: Materializer::new(store.clone(), ds.clone(), Arc::new(NoCache)),
        store,
        ds,
        limits: ListenLimits::DEFAULT,
        core: DatasetCore::new(Seq::from(0)),
        wake: Arc::new(Notify::new()),
    }
}

fn subscriber() -> (Subscriber, Live) {
    let spec = ListenerSpec {
        filter: Arc::new(filter("*", "v2021-10-21".parse().unwrap()).unwrap()),
        visible: Visible::new(ReadAccess::All, false),
        shape: EventShape {
            result: false,
            previous: false,
            mutations: false,
            effects: false,
            visibility: ListenVisibility::Query,
        },
    };
    let budget = NodeBudget::new(&ListenLimits::DEFAULT).subscriber();
    Subscriber::channel(spec, budget, 4)
}

/// The client goes away after the tailer answered and before its request
/// reads the answer: nobody holds the key, yet the subscriber must go.
#[tokio::test]
async fn a_reply_nobody_reads_leaves_no_subscriber() {
    let mut shell = shell();
    let (commands, mut inbox) = mpsc::unbounded_channel::<Command>();
    // A busy core registers without reading the log head.
    let (first, _) = shell.core.subscribe(subscriber().0);

    let (reply, answer) = oneshot::channel();
    let (sub, _live) = subscriber();
    let subscribe = Command::Subscribe {
        sub,
        commands,
        reply,
    };
    shell.command(subscribe).await;
    drop(answer);

    shell.core.unsubscribe(first);
    while let Ok(command) = inbox.try_recv() {
        shell.command(command).await;
    }
    assert!(shell.core.is_idle(), "the abandoned subscriber stayed");
}
