//! Shared dataset seeding helper for incoming reference integration tests.

use liberty_core::{AclMode, DatasetScope};
use liberty_store::DocumentBody;

use crate::grants_read::fixture::GrantEnv;

pub(super) async fn seed_dataset(env: &GrantEnv, name: &str, acl: AclMode, docs: &[&str]) {
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: name.parse().unwrap(),
    };
    if name != "d1" {
        env.store
            .catalog()
            .create_dataset(&scope, acl, None, "admin")
            .await
            .unwrap();
    }
    let handle = env.store.dataset(&scope).await.unwrap();
    if !docs.is_empty() {
        let items: Vec<Result<_, std::convert::Infallible>> = docs
            .iter()
            .map(|raw| Ok(DocumentBody::from_json((*raw).to_owned()).unwrap()))
            .collect();
        env.store.import(&handle, items, "seed").await.unwrap();
    }
}
