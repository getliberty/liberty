//! Fake commands with real catalog rows: a write that changes the store
//! and then fails on request, and carries a secret; a destructive command.

use futures_util::future::{BoxFuture, ready};
use liberty_core::{CorsOriginId, ProjectId};
use liberty_manage::{
    Applied, Call, Change, Command, Fields, Handler, ManageTx, Missing, ProjectRole, RowIdentity,
    Subject, Target, ValidationError, cors,
};
use liberty_store::ManageCatalog;
use schemars::JsonSchema;
use serde::Deserialize;

/// A write with the catalog row of `cors.add`: it adds [`FAKE_ORIGIN`] to
/// its project in the call's transaction, fails validation or (after the
/// change) apply on request, and carries a secret it must never audit.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FakeWrite {
    pub(crate) project: ProjectId,
    pub(crate) token: String,
    #[serde(default)]
    pub(crate) invalid: bool,
    #[serde(default)]
    pub(crate) fail: bool,
}

impl FakeWrite {
    pub(crate) fn on(project: &str) -> Self {
        Self {
            project: project.parse().unwrap(),
            token: SECRET.to_owned(),
            invalid: false,
            fail: false,
        }
    }

    fn change(&self) -> Change {
        Change::created(
            Fields::new()
                .with("project", &self.project)
                .with("role", &ProjectRole::Editor),
        )
    }
}

/// The origin [`FakeWrite`] adds.
pub(crate) const FAKE_ORIGIN: &str = "https://fake.example.test";

/// The secret every fake command carries.
pub(crate) const SECRET: &str = "olsk_do-not-audit-me";

impl Command for FakeWrite {
    type Output = String;
    const ENTRY: liberty_manage::CatalogEntry = <cors::Add as Command>::ENTRY;

    fn target(&self) -> Target {
        Target::Project(self.project.clone())
    }
}

impl liberty_manage::Validate for FakeWrite {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.invalid {
            return Err(ValidationError::Field {
                field: "invalid",
                reason: "asked to be invalid".to_owned(),
            });
        }
        Ok(())
    }
}

impl Handler for FakeWrite {
    fn subject(&self) -> Subject {
        Subject::Project(self.project.clone())
    }

    fn plan(&self) -> liberty_manage::Result<Change> {
        Ok(self.change())
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, liberty_manage::Result<Applied<String>>> {
        Box::pin(async move {
            let scope = call.scope();
            ManageCatalog::add_cors_origin(tx.conn(), scope, &self.project, FAKE_ORIGIN, false)
                .await?;
            if self.fail {
                return Err(liberty_manage::Error::NotFound(Missing::CorsOrigin));
            }
            Ok(Applied {
                output: format!("added with {}", self.token),
                change: self.change(),
            })
        })
    }
}

/// A delete with the catalog row of `cors.delete` that changes nothing;
/// its subject is `id`, which is also its row identity.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct FakeDelete {
    pub(crate) project: ProjectId,
    pub(crate) id: CorsOriginId,
}

impl FakeDelete {
    pub(crate) fn of(project: &str, id: i64) -> Self {
        Self {
            project: project.parse().unwrap(),
            id: CorsOriginId::try_new(id).unwrap(),
        }
    }
}

impl Command for FakeDelete {
    type Output = bool;
    const ENTRY: liberty_manage::CatalogEntry = <cors::Delete as Command>::ENTRY;

    fn target(&self) -> Target {
        Target::Project(self.project.clone())
    }
}

impl liberty_manage::Validate for FakeDelete {
    fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

impl Handler for FakeDelete {
    fn subject(&self) -> Subject {
        Subject::CorsOrigin(self.id)
    }

    fn plan(&self) -> liberty_manage::Result<Change> {
        Ok(Change::deleted(Fields::new().with("id", &self.id)))
    }

    fn identity<'a>(
        &'a self,
        _call: &'a Call<'a>,
        _tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, liberty_manage::Result<RowIdentity>> {
        Box::pin(ready(Ok(RowIdentity::key(self.id.into_inner()))))
    }

    fn apply<'a>(
        self,
        _call: &'a Call<'a>,
        _tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, liberty_manage::Result<Applied<bool>>> {
        Box::pin(ready(Ok(Applied {
            output: true,
            change: Change::deleted(Fields::new().with("id", &self.id)),
        })))
    }
}

/// A destructive handler that does not override [`Handler::identity`]:
/// verifies the pipeline refuses to run an unbound delete on generated front
/// ends (`Error::NotImplemented`), whatever confirmation is supplied.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct UnboundDelete(pub(crate) FakeDelete);

impl Command for UnboundDelete {
    type Output = bool;
    const ENTRY: liberty_manage::CatalogEntry = <cors::Delete as Command>::ENTRY;

    fn target(&self) -> Target {
        self.0.target()
    }
}

impl liberty_manage::Validate for UnboundDelete {
    fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

impl Handler for UnboundDelete {
    fn subject(&self) -> Subject {
        self.0.subject()
    }

    fn plan(&self) -> liberty_manage::Result<Change> {
        self.0.plan()
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, liberty_manage::Result<Applied<bool>>> {
        self.0.apply(call, tx)
    }
}
