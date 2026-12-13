//! The matrix's dimensions, its answers, its tokens and its one table,
//! [`RULES`].

use crate::cdn::fixture::sanity_hosts;
use crate::data::lake::{HOST, TestToken};

/// The matrix's tokens: viewer and editor of `p1`, and an editor of `p2`.
pub(super) const TOKENS: &[TestToken] = &[
    TestToken {
        token: "viewer-token",
        project: Some("p1"),
        user: "viewer",
    },
    TestToken {
        token: "editor-token",
        project: Some("p1"),
        user: "editor",
    },
    TestToken {
        token: "p2-token",
        project: Some("p2"),
        user: "p2-editor",
    },
];

/// Who sends the request, and through which credential channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Principal {
    Anonymous,
    Viewer,
    Editor,
    /// A valid token, of project `p2`.
    OtherProject,
    /// An `Authorization` header that is no bearer token (more shapes:
    /// `headers`).
    MalformedHeader,
    /// The viewer's token as a session cookie: cookies are never
    /// credentials (`liberty_api` `extract::identity`).
    SessionCookie,
    /// The viewer's token as `?token=`: not a credential either.
    QueryToken,
}

impl Principal {
    pub(super) const ALL: [Self; 7] = [
        Self::Anonymous,
        Self::Viewer,
        Self::Editor,
        Self::OtherProject,
        Self::MalformedHeader,
        Self::SessionCookie,
        Self::QueryToken,
    ];

    /// The headers this principal sends, and what it appends to the path.
    pub(super) fn sends(self) -> (&'static [(&'static str, &'static str)], &'static str) {
        match self {
            Self::Anonymous => (&[], ""),
            Self::Viewer => (&[("authorization", "Bearer viewer-token")], ""),
            Self::Editor => (&[("authorization", "Bearer editor-token")], ""),
            Self::OtherProject => (&[("authorization", "Bearer p2-token")], ""),
            Self::MalformedHeader => (&[("authorization", "Basic dmlld2VyOnNlY3JldA==")], ""),
            Self::SessionCookie => (&[("cookie", "sanitySession=viewer-token")], ""),
            Self::QueryToken => (&[], "?token=viewer-token"),
        }
    }
}

/// The dataset of `p1` the path names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dataset {
    /// Public documents, public assets (`d1`).
    Public,
    /// Private documents, public assets.
    Private,
    /// Private documents, private assets.
    PrivateAssets,
}

impl Dataset {
    pub(super) const ALL: [Self; 3] = [Self::Public, Self::Private, Self::PrivateAssets];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Public => "d1",
            Self::Private => "closed",
            Self::PrivateAssets => "vault",
        }
    }
}

/// The asset routes.
#[derive(Debug, Clone, Copy)]
pub(super) enum Route {
    Image,
    File,
}

/// The methods that read an asset: `HEAD` answers as `GET` does, with no
/// body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    Get,
    Head,
}

impl Method {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
        }
    }
}

/// The hosts that serve them.
#[derive(Debug, Clone, Copy)]
pub(super) enum Host {
    /// `p1`'s project host.
    Api,
    /// The CDN host.
    Cdn,
}

impl Host {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Api => HOST,
            Self::Cdn => sanity_hosts().cdn,
        }
    }
}

/// What the response is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    /// 200 with the stored bytes, cacheable by shared caches.
    PublicAsset,
    /// 200 with the stored bytes, `Cache-Control: private`.
    PrivateAsset,
    /// 401 `SIO-401-ANF` "Session not found" (Studio logs out).
    SessionNotFound,
    /// 400 "Invalid authorization header".
    MalformedAuthorization,
}

/// Where a rule's answer comes from.
#[derive(Clone, Copy)]
pub(super) enum Source {
    /// A recorded decision or plan rule (the document that holds it).
    Decision(&'static str),
    /// Not yet recorded from the hosted CDN: the fixture that will settle it.
    Unverified(&'static str),
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decision(document) => write!(f, "decided: {document}"),
            Self::Unverified(fixture) => write!(f, "unverified: {fixture}"),
        }
    }
}

pub(super) struct Rule {
    pub(super) principal: Principal,
    pub(super) dataset: Dataset,
    pub(super) answer: Answer,
    pub(super) source: Source,
}

const fn rule(principal: Principal, dataset: Dataset, answer: Answer, source: Source) -> Rule {
    Rule {
        principal,
        dataset,
        answer,
        source,
    }
}

const PLAN: Source = Source::Decision("plan 2026-12-03-m4-assets-images, Review Focus 9");
const A10: Source = Source::Decision("decisions/2026-12-04-m4-a10-cdn-routes-serving-service");
const PRIVATE_ASSET: Source = Source::Unverified("private-asset-anonymous");
const AUTH_HEADER: Source = Source::Unverified("cdn-auth-header");

/// The matrix: one rule per principal and dataset.
pub(super) const RULES: &[Rule] = {
    use Answer::{MalformedAuthorization as Malformed, PrivateAsset, PublicAsset, SessionNotFound};
    use Dataset::{Private, PrivateAssets, Public};
    use Principal::{
        Anonymous, Editor, MalformedHeader, OtherProject, QueryToken, SessionCookie, Viewer,
    };
    &[
        rule(Anonymous, Public, PublicAsset, PLAN),
        rule(Anonymous, Private, PublicAsset, A10),
        rule(Anonymous, PrivateAssets, SessionNotFound, PRIVATE_ASSET),
        rule(Viewer, Public, PublicAsset, PLAN),
        rule(Viewer, Private, PublicAsset, A10),
        rule(Viewer, PrivateAssets, PrivateAsset, PRIVATE_ASSET),
        rule(Editor, Public, PublicAsset, PLAN),
        rule(Editor, Private, PublicAsset, A10),
        rule(Editor, PrivateAssets, PrivateAsset, PRIVATE_ASSET),
        // A token is checked for the path's project before anything is
        // served, so another project's token fails even on public assets
        // (human review: the hosted CDN may ignore it there).
        rule(OtherProject, Public, SessionNotFound, AUTH_HEADER),
        rule(OtherProject, Private, SessionNotFound, AUTH_HEADER),
        rule(OtherProject, PrivateAssets, SessionNotFound, PRIVATE_ASSET),
        rule(MalformedHeader, Public, Malformed, AUTH_HEADER),
        rule(MalformedHeader, Private, Malformed, AUTH_HEADER),
        rule(MalformedHeader, PrivateAssets, Malformed, AUTH_HEADER),
        // Neither a cookie nor `?token=` is a credential: anonymous.
        rule(SessionCookie, Public, PublicAsset, PRIVATE_ASSET),
        rule(SessionCookie, Private, PublicAsset, PRIVATE_ASSET),
        rule(SessionCookie, PrivateAssets, SessionNotFound, PRIVATE_ASSET),
        rule(QueryToken, Public, PublicAsset, PRIVATE_ASSET),
        rule(QueryToken, Private, PublicAsset, PRIVATE_ASSET),
        rule(QueryToken, PrivateAssets, SessionNotFound, PRIVATE_ASSET),
    ]
};

#[test]
fn the_table_has_one_rule_per_principal_and_dataset() {
    for principal in Principal::ALL {
        for dataset in Dataset::ALL {
            let rules = RULES
                .iter()
                .filter(|r| r.principal == principal && r.dataset == dataset)
                .count();
            assert_eq!(rules, 1, "{principal:?} on {dataset:?}");
        }
    }
    assert_eq!(RULES.len(), Principal::ALL.len() * Dataset::ALL.len());
}
