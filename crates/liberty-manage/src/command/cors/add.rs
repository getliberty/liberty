//! `cors.add`: a new origin of the caller's project. The input is parsed
//! by the one origin model and refused before any store call when it is
//! not an origin, or is `*` with credentials (Sanity's documented 400). A
//! project that lists the origin already is `Conflict::CorsOriginExists`
//! (Sanity's 409).

use futures_util::future::BoxFuture;
use liberty_store::{ManageCatalog, StoreError};

use super::{Add, Origin, identified};
use crate::audit::{Change, Fields, Subject};
use crate::catalog::Command;
use crate::cors::{CorsOrigin, CorsRule, OriginError};
use crate::error::{Conflict, Error, Result, ValidationError};
use crate::service::{Applied, Call, Handler, ManageTx, Validate, target_gone};

impl Add {
    /// The rule this input asks for: its origin parsed and normalised.
    fn rule(&self) -> std::result::Result<CorsRule, ValidationError> {
        let origin = CorsOrigin::parse(&self.origin).map_err(|error| refused("origin", &error))?;
        CorsRule::new(origin, self.allow_credentials)
            .map_err(|error| refused("allow_credentials", &error))
    }
}

/// Why `field` is refused, without the value: an origin can hold text a
/// person pasted by mistake, and a refusal never echoes input.
fn refused(field: &'static str, error: &OriginError) -> ValidationError {
    let reason = match error {
        OriginError::Invalid { .. } => {
            "must include protocol (https://some.host) and nothing after the host and port"
                .to_owned()
        }
        other => other.to_string(),
    };
    ValidationError::Field { field, reason }
}

/// `fields` with the audit fields of `rule`.
fn described(fields: Fields, rule: &CorsRule) -> Fields {
    fields
        .with("origin", rule.origin())
        .with("allowCredentials", &rule.allow_credentials())
}

impl Validate for Add {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        self.rule().map(drop)
    }
}

impl Handler for Add {
    fn subject(&self) -> Subject {
        self.target().into()
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::created(described(Fields::new(), &self.rule()?)))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Origin>>> {
        Box::pin(async move {
            let rule = self.rule()?;
            let row = ManageCatalog::add_cors_origin(
                tx.conn(),
                call.scope(),
                &self.project,
                rule.origin().as_str(),
                rule.allow_credentials(),
            )
            .await
            .map_err(|error| match error {
                StoreError::CorsOriginExists(_) => Error::Conflict(Conflict::CorsOriginExists),
                other => target_gone(other),
            })?;
            let after = described(identified(row.id), &rule);
            Ok(Applied {
                output: Origin::of(&self.project, row),
                change: Change::created(after),
            })
        })
    }
}
