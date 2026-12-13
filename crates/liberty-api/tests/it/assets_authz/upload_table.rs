//! The upload authz matrix dimensions, answers and rules (`upload_rules()`)
//! for `POST /v{version}/assets/{images,files}/{dataset}` (M4 Task A14;
//! human review: authz).

use super::table::{Dataset, Route, Source};

/// Who sends an upload request and through which credential channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UploadPrincipal {
    Anonymous,
    Viewer,
    /// Built-in `contributor` role (`0013_access.sql` / `builtin.rs`).
    Contributor,
    /// Custom role granting `read` and `create` on `sanity.imageAsset` only.
    ImageAssetOnly,
    Editor,
    Administrator,
    /// Valid `administrator` token belonging to another project (`p2`).
    OtherProject,
    /// Non-Bearer `Authorization` header (`Basic ...`).
    MalformedHeader,
    /// Well-formed `Bearer` header with an unknown token.
    UnknownBearer,
    /// Editor token in `Cookie: sanitySession=…` (never a credential).
    SessionCookie,
    /// Editor token in `?token=…` (never a credential).
    QueryToken,
}

impl UploadPrincipal {
    pub(super) const ALL: [Self; 11] = [
        Self::Anonymous,
        Self::Viewer,
        Self::Contributor,
        Self::ImageAssetOnly,
        Self::Editor,
        Self::Administrator,
        Self::OtherProject,
        Self::MalformedHeader,
        Self::UnknownBearer,
        Self::SessionCookie,
        Self::QueryToken,
    ];
}

/// The dataset targeted by the upload path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UploadDataset {
    /// Public documents, public assets (`d1`).
    Public,
    /// Private documents, public assets (`closed`).
    Private,
    /// Private documents, private assets (`vault`).
    PrivateAssets,
    /// Non-existent dataset (`missing`).
    Missing,
}

impl UploadDataset {
    pub(super) const ALL: [Self; 4] = [
        Self::Public,
        Self::Private,
        Self::PrivateAssets,
        Self::Missing,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Public => Dataset::Public.name(),
            Self::Private => Dataset::Private.name(),
            Self::PrivateAssets => Dataset::PrivateAssets.name(),
            Self::Missing => "missing",
        }
    }
}

/// Expected HTTP outcome of an upload request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UploadAnswer {
    /// 200 with `{"document": { "_type": "sanity.{image,file}Asset", ... }}`.
    Accepted,
    /// 401 `SIO-401-ANF` ("Session not found").
    SessionNotFound,
    /// 400 "Invalid authorization header - please double-check token".
    MalformedAuthorization,
    /// 403 `insufficientPermissionsError`.
    Forbidden,
    /// 404 `datasetNotFoundError`.
    DatasetNotFound,
}

pub(super) struct UploadRule {
    pub(super) principal: UploadPrincipal,
    pub(super) dataset: UploadDataset,
    pub(super) route: Route,
    pub(super) answer: UploadAnswer,
    pub(super) source: Source,
}

const A12: Source = Source::Decision("decisions/2026-12-12-m4-a12-upload-endpoint-commit-adapter");
const M5_G1: Source = Source::Decision("liberty-auth/src/grants/builtin.rs (0013_access.sql)");
const CONTRIBUTOR_UPLOAD: Source =
    Source::Decision("decisions/2026-12-16-contributor-asset-grants");
const AUTH_HEADER: Source = Source::Unverified("upload-auth-header");

/// The expected answer and provenance for one `(principal, dataset, route)` cell.
pub(super) const fn expected(
    principal: UploadPrincipal,
    dataset: UploadDataset,
    route: Route,
) -> UploadRule {
    use UploadAnswer::{
        Accepted, DatasetNotFound, Forbidden, MalformedAuthorization, SessionNotFound,
    };
    use UploadDataset::Missing;
    use UploadPrincipal::{
        Administrator, Anonymous, Contributor, Editor, ImageAssetOnly, MalformedHeader,
        OtherProject, QueryToken, SessionCookie, UnknownBearer, Viewer,
    };

    let (answer, source) = match (principal, dataset, route) {
        (MalformedHeader, _, _) => (MalformedAuthorization, AUTH_HEADER),
        (Anonymous | OtherProject | UnknownBearer | SessionCookie | QueryToken, _, _) => {
            (SessionNotFound, A12)
        }
        (Viewer | Contributor | ImageAssetOnly | Editor | Administrator, Missing, _) => {
            (DatasetNotFound, A12)
        }
        (Viewer, _, _) => (Forbidden, A12),
        (Contributor, _, _) => (Accepted, CONTRIBUTOR_UPLOAD),
        (ImageAssetOnly, _, Route::Image) => (Accepted, M5_G1),
        (ImageAssetOnly, _, Route::File) => (Forbidden, M5_G1),
        (Editor | Administrator, _, _) => (Accepted, A12),
    };
    UploadRule {
        principal,
        dataset,
        route,
        answer,
        source,
    }
}

/// Every `(principal, dataset, route)` cell of the upload authz matrix.
pub(super) fn upload_rules() -> Vec<UploadRule> {
    let mut rules = Vec::with_capacity(UploadPrincipal::ALL.len() * UploadDataset::ALL.len() * 2);
    for principal in UploadPrincipal::ALL {
        for dataset in UploadDataset::ALL {
            for route in [Route::Image, Route::File] {
                rules.push(expected(principal, dataset, route));
            }
        }
    }
    rules
}

#[test]
fn the_upload_table_covers_every_principal_dataset_and_route() {
    let rules = upload_rules();
    assert_eq!(
        rules.len(),
        UploadPrincipal::ALL.len() * UploadDataset::ALL.len() * 2
    );
    for principal in UploadPrincipal::ALL {
        for dataset in UploadDataset::ALL {
            for route in [Route::Image, Route::File] {
                let count = rules
                    .iter()
                    .filter(|r| {
                        r.principal == principal
                            && r.dataset == dataset
                            && std::mem::discriminant(&r.route) == std::mem::discriminant(&route)
                    })
                    .count();
                assert_eq!(count, 1, "{principal:?} {dataset:?} {route:?}");
            }
        }
    }
}
