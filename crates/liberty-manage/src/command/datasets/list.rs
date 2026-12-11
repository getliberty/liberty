//! `dataset.list` and `alias.list`: a project's datasets, and its aliases
//! (always none). A dataset's description is free text its editors wrote:
//! the list shows it only to a caller who may change the dataset, the one
//! who also reads it in `dataset.edit`'s answer.

use liberty_store::ManageCatalog;

use super::{AliasList, List, Listed};
use crate::policy::{Action, Resource, ResourcePermission};
use crate::service::{Call, ManageTx, ReadCommand, page_limit};

/// The grant that shows descriptions: `dataset.edit`'s.
const EDIT: ResourcePermission = ResourcePermission {
    resource: Resource::ProjectDatasets,
    action: Action::Update,
};

impl ReadCommand for AliasList {
    fn read(
        self,
        _: &Call<'_>,
        _: &mut ManageTx,
    ) -> impl Future<Output = crate::Result<Self::Output>> + Send {
        // The pipeline has already admitted this project and checked dataset
        // read access. Liberty stores no aliases, so no second lookup is needed.
        std::future::ready(Ok([]))
    }
}

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let rows = ManageCatalog::dataset_page(
            tx.conn(),
            call.scope(),
            &self.project,
            self.after.as_ref(),
            page_limit(self.limit),
        )
        .await?;
        let mut mirrors =
            ManageCatalog::mirror_states_in_project(tx.conn(), call.scope(), &self.project).await?;
        let editor = call.held().contains(EDIT);
        Ok(rows
            .into_iter()
            .map(|mut row| {
                let description = editor.then(|| row.description.take());
                let mirror = mirrors.remove(&row.name).map(super::MirrorInfo::from);
                Listed {
                    summary: row.into(),
                    description,
                    mirror,
                }
            })
            .collect())
    }
}
