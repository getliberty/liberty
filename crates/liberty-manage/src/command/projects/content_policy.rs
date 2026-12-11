//! `project.content_policy.set`: set a project's Content MCP ceiling
//! (`read`, `drafts`, or `publish`). Both dry run and apply record the
//! before and after policy levels in the audit row.

use futures_util::future::BoxFuture;
use liberty_core::ContentMcpPolicy;
use liberty_store::ManageCatalog;

use super::{SetContentPolicy, Summary};
use crate::audit::{Change, Fields, Subject};
use crate::catalog::Command;
use crate::error::Result;
use crate::service::{Applied, Call, Handler, ManageTx, target_gone};

impl SetContentPolicy {
    fn fields(&self, policy: ContentMcpPolicy) -> Fields {
        Fields::new()
            .with("projectId", &self.project)
            .with("contentMcpPolicy", &policy)
    }
}

impl Handler for SetContentPolicy {
    fn subject(&self) -> Subject {
        self.target().into()
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::updated(
            Fields::new().with("projectId", &self.project),
            self.fields(self.policy),
        ))
    }

    fn preview<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Change>> {
        Box::pin(async move {
            let current = ManageCatalog::project(tx.conn(), call.scope(), &self.project)
                .await
                .map_err(target_gone)?;
            Ok(Change::updated(
                self.fields(current.content_mcp_policy),
                self.fields(self.policy),
            ))
        })
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Summary>>> {
        Box::pin(async move {
            let current = ManageCatalog::project(tx.conn(), call.scope(), &self.project)
                .await
                .map_err(target_gone)?;
            let row = ManageCatalog::set_project_content_mcp_policy(
                tx.conn(),
                call.scope(),
                &self.project,
                self.policy,
            )
            .await
            .map_err(target_gone)?;
            let change = Change::updated(
                self.fields(current.content_mcp_policy),
                self.fields(row.content_mcp_policy),
            );
            let output = Summary::scoped(call, row).map_err(target_gone)?;
            Ok(Applied { output, change })
        })
    }
}
