//! Shared URL query parameters for `/v{v}/collaboration/comments/*`.

use std::fmt;

use liberty_core::{DatasetName, DatasetScope, OrganizationId, ProjectId, TransactionId};

/// The resource addressed by a Comments v2 request (`resourceType` + `resourceId`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommentResource {
    /// A Content Lake dataset (`resourceType=dataset`, `resourceId=<projectId>.<dataset>`).
    Dataset(DatasetScope),
}

impl CommentResource {
    /// The wire `resourceType` string.
    pub const fn resource_type(&self) -> &'static str {
        match self {
            Self::Dataset(_) => "dataset",
        }
    }

    /// The wire `resourceId` string (`<projectId>.<dataset>`).
    pub fn resource_id(&self) -> String {
        match self {
            Self::Dataset(scope) => format!("{}.{}", scope.project, scope.dataset),
        }
    }

    /// The prefix shared by `target.document._ref` of every comment targeting
    /// this resource (`dataset:<projectId>.<dataset>:`).
    pub fn target_ref_prefix(&self) -> String {
        format!("{}:{}:", self.resource_type(), self.resource_id())
    }

    /// The addressed [`DatasetScope`].
    pub const fn dataset_scope(&self) -> &DatasetScope {
        match self {
            Self::Dataset(scope) => scope,
        }
    }
}

/// Shared URL parameters required on every Comments v2 endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollaborationParams {
    /// Owning organization (`organizationId`).
    pub organization_id: OrganizationId,
    /// Target resource (`resourceType` + `resourceId`).
    pub resource: CommentResource,
    /// Optional client version telemetry (`clientVersion`, writes only).
    pub client_version: Option<String>,
    /// Optional caller-supplied transaction id (`transactionId`, writes only).
    pub transaction_id: Option<TransactionId>,
    /// Optional request log tag (`tag`).
    pub tag: Option<String>,
}

/// Why a Comments v2 URL query string is invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollaborationParamError {
    /// A required parameter was omitted or empty.
    Missing {
        /// The missing parameter name.
        name: &'static str,
    },
    /// `organizationId` is not a valid organization id.
    InvalidOrganizationId {
        /// Raw parameter value.
        value: String,
        /// Why parsing failed.
        reason: String,
    },
    /// `resourceType` is not supported (e.g. `canvas`).
    UnsupportedResourceType(String),
    /// `resourceId` does not match the format required for `resourceType`.
    InvalidResourceId {
        /// The `resourceType`.
        resource_type: &'static str,
        /// The raw `resourceId` value.
        value: String,
        /// Why parsing failed.
        reason: String,
    },
    /// `transactionId` is invalid (empty or too long).
    InvalidTransactionId(String),
}

impl fmt::Display for CollaborationParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { name } => write!(f, "Missing required query parameter \"{name}\""),
            Self::InvalidOrganizationId { value, reason } => {
                write!(f, "Invalid organizationId {value:?}: {reason}")
            }
            Self::UnsupportedResourceType(raw) => {
                write!(
                    f,
                    "Unsupported resourceType {raw:?}: only \"dataset\" is supported"
                )
            }
            Self::InvalidResourceId {
                resource_type,
                value,
                reason,
            } => write!(
                f,
                "Invalid resourceId {value:?} for resourceType \"{resource_type}\": {reason}"
            ),
            Self::InvalidTransactionId(reason) => write!(f, "Invalid transactionId: {reason}"),
        }
    }
}

impl std::error::Error for CollaborationParamError {}

impl CollaborationParams {
    /// Parses the shared collaboration parameters from `pairs` and returns
    /// `(params, remaining)` where `remaining` contains the non-collaboration
    /// pairs ready for `QueryParams::parse` or `ListenParams::parse`.
    pub fn extract(
        pairs: &[(String, String)],
    ) -> Result<(Self, Vec<(String, String)>), CollaborationParamError> {
        let mut org_raw: Option<&str> = None;
        let mut resource_type: Option<&str> = None;
        let mut resource_id: Option<&str> = None;
        let mut client_version: Option<String> = None;
        let mut txn_raw: Option<&str> = None;
        let mut tag: Option<String> = None;
        let mut remaining = Vec::with_capacity(pairs.len());

        for (name, value) in pairs {
            match name.as_str() {
                "organizationId" => org_raw = Some(value.as_str()),
                "resourceType" => resource_type = Some(value.as_str()),
                "resourceId" => resource_id = Some(value.as_str()),
                "clientVersion" => client_version = Some(value.clone()),
                "transactionId" => txn_raw = Some(value.as_str()),
                "tag" => {
                    tag = Some(value.clone());
                    remaining.push((name.clone(), value.clone()));
                }
                _ => remaining.push((name.clone(), value.clone())),
            }
        }

        let organization_id = parse_org(org_raw)?;
        let resource = parse_resource(resource_type, resource_id)?;
        let transaction_id = txn_raw
            .filter(|s| !s.is_empty())
            .map(|raw| {
                raw.parse::<TransactionId>()
                    .map_err(|err| CollaborationParamError::InvalidTransactionId(err.to_string()))
            })
            .transpose()?;

        Ok((
            Self {
                organization_id,
                resource,
                client_version,
                transaction_id,
                tag,
            },
            remaining,
        ))
    }
}

fn parse_org(raw: Option<&str>) -> Result<OrganizationId, CollaborationParamError> {
    let raw = raw
        .filter(|s| !s.is_empty())
        .ok_or(CollaborationParamError::Missing {
            name: "organizationId",
        })?;
    raw.parse::<OrganizationId>()
        .map_err(|err| CollaborationParamError::InvalidOrganizationId {
            value: raw.to_owned(),
            reason: err.to_string(),
        })
}

fn parse_resource(
    resource_type: Option<&str>,
    resource_id: Option<&str>,
) -> Result<CommentResource, CollaborationParamError> {
    let rtype =
        resource_type
            .filter(|s| !s.is_empty())
            .ok_or(CollaborationParamError::Missing {
                name: "resourceType",
            })?;
    let rid = resource_id
        .filter(|s| !s.is_empty())
        .ok_or(CollaborationParamError::Missing { name: "resourceId" })?;

    match rtype {
        "dataset" => {
            let Some((proj_raw, ds_raw)) = rid.split_once('.') else {
                return Err(CollaborationParamError::InvalidResourceId {
                    resource_type: "dataset",
                    value: rid.to_owned(),
                    reason: "expected \"<projectId>.<dataset>\"".to_owned(),
                });
            };
            let project: ProjectId =
                proj_raw
                    .parse()
                    .map_err(|err| CollaborationParamError::InvalidResourceId {
                        resource_type: "dataset",
                        value: rid.to_owned(),
                        reason: format!("invalid projectId: {err}"),
                    })?;
            let dataset: DatasetName =
                ds_raw
                    .parse()
                    .map_err(|err| CollaborationParamError::InvalidResourceId {
                        resource_type: "dataset",
                        value: rid.to_owned(),
                        reason: format!("invalid dataset: {err}"),
                    })?;
            Ok(CommentResource::Dataset(DatasetScope { project, dataset }))
        }
        other => Err(CollaborationParamError::UnsupportedResourceType(
            other.to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn extracts_dataset_resource_and_forwards_query_pairs() {
        let (params, rest) = CollaborationParams::extract(&pairs(&[
            ("organizationId", "default"),
            ("resourceType", "dataset"),
            ("resourceId", "proj1.production"),
            ("query", "*[_type == \"sanity.comment\"]"),
            ("$gdr", "\"dataset:proj1.production:doc1\""),
            ("tag", "comments-store"),
        ]))
        .unwrap();
        assert_eq!(params.organization_id.as_str(), "default");
        assert_eq!(
            params.resource.target_ref_prefix(),
            "dataset:proj1.production:"
        );
        assert_eq!(params.tag.as_deref(), Some("comments-store"));
        assert_eq!(rest.len(), 3);
    }

    #[test]
    fn rejects_unsupported_resource_type_and_bad_resource_id() {
        let err = CollaborationParams::extract(&pairs(&[
            ("organizationId", "default"),
            ("resourceType", "canvas"),
            ("resourceId", "canvas-123"),
        ]))
        .unwrap_err();
        assert!(matches!(
            err,
            CollaborationParamError::UnsupportedResourceType(ref s) if s == "canvas"
        ));

        let bad_id = CollaborationParams::extract(&pairs(&[
            ("organizationId", "default"),
            ("resourceType", "dataset"),
            ("resourceId", "no-dot"),
        ]))
        .unwrap_err();
        assert!(matches!(
            bad_id,
            CollaborationParamError::InvalidResourceId { .. }
        ));
    }
}
