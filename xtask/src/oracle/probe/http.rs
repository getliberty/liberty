//! An HTTP step: its host, method, path, query, body or uploaded file, and
//! the builders of one. [`Http::note`] makes it a [`Step`].

use serde::Serialize;
use serde_json::Value;

use super::step::{Action, Step};

/// Which API host a step goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Host {
    /// `https://<projectId>.api.sanity.io`.
    Project,
    /// `https://api.sanity.io`.
    Global,
    /// `https://cdn.sanity.io`: the image and file CDN (paths without an API version).
    Cdn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum Method {
    #[serde(rename = "GET")]
    Get,
    #[serde(rename = "POST")]
    Post,
    #[serde(rename = "PUT")]
    Put,
    #[serde(rename = "PATCH")]
    Patch,
    #[serde(rename = "DELETE")]
    Delete,
}

/// One request, in placeholder form.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Http {
    pub(crate) method: Method,
    pub(crate) host: Host,
    /// The path with its API version, e.g. `/v1/data/mutate/<dataset>`.
    pub(crate) path: String,
    /// Query parameters, unencoded; the HTTP client encodes them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) query: Vec<(String, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) body: Option<RequestBody>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) upload: Option<Upload>,
    /// Sent without the token (the client's anonymous requests).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) anonymous: bool,
    /// The `Accept` header, when the client sends one that matters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) accept: Option<String>,
    /// A value of the answer later steps name by placeholder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) binds: Option<Binding>,
    /// Mutations sent after an SSE stream's `welcome` event, reading events
    /// until `until_doc` arrives.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) trigger: Option<Box<ListenTrigger>>,
}

/// Mutations sent once an SSE `/data/listen` stream emits `welcome`, so the
/// probe records which mutations match its filter.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListenTrigger {
    pub(crate) path: String,
    pub(crate) bodies: Vec<Value>,
    pub(crate) until_doc: String,
}

/// A JSON request body, in placeholder form.
#[derive(Debug, Clone)]
pub(crate) enum RequestBody {
    /// Written in the probe: sent and shown as it is.
    Json(Value),
    /// Built from corpus documents: sent whole, shown by reference.
    ByReference(Box<ByReference>),
}

/// A body sent whole and shown as `shown` (each corpus document named by
/// its id and digest), so the corpus stays the one home of the documents.
#[derive(Debug, Clone)]
pub(crate) struct ByReference {
    pub(crate) shown: Value,
    pub(crate) sent: Value,
}

impl RequestBody {
    /// The body sent, before its placeholders are rendered.
    pub(crate) fn sent(&self) -> &Value {
        match self {
            Self::Json(value) => value,
            Self::ByReference(body) => &body.sent,
        }
    }
}

impl From<Value> for RequestBody {
    fn from(value: Value) -> Self {
        Self::Json(value)
    }
}

/// The fixture form: the body as shown.
impl Serialize for RequestBody {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Json(value) => value.serialize(serializer),
            Self::ByReference(body) => body.shown.serialize(serializer),
        }
    }
}

/// A request body read from a file (an asset upload).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Upload {
    /// The file's path below `root`.
    pub(crate) file: String,
    pub(crate) content_type: String,
    #[serde(skip_serializing_if = "UploadRoot::is_inputs")]
    pub(crate) root: UploadRoot,
}

/// The directory an [`Upload`]'s `file` is relative to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum UploadRoot {
    /// [`fixture::INPUTS`](crate::oracle::fixture::INPUTS): the oracle's own inputs.
    Inputs,
    /// The workspace root: a corpus another suite shares (the migration corpus).
    Workspace,
}

impl Upload {
    /// `file` below `root`, sent as `content_type`.
    pub(crate) fn new(root: UploadRoot, file: &str, content_type: &str) -> Self {
        Self {
            file: file.to_owned(),
            content_type: content_type.to_owned(),
            root,
        }
    }
}

impl UploadRoot {
    fn is_inputs(&self) -> bool {
        *self == Self::Inputs
    }
}

/// A value read from a step's answer and given a placeholder, for a later
/// step to name: the answer field no [`Volatile`](crate::oracle::placeholder)
/// key carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Binding {
    /// An upload's asset document id (`document._id`), as `<assetDoc:n>`.
    AssetDocument,
    /// A created webhook's id (`/id`), as `<hook:n>`.
    Hook,
}

impl Http {
    fn new(method: Method, host: Host, path: &str, body: Option<RequestBody>) -> Self {
        Self {
            method,
            host,
            path: path.to_owned(),
            query: Vec::new(),
            body,
            upload: None,
            anonymous: false,
            accept: None,
            binds: None,
            trigger: None,
        }
    }

    pub(crate) fn get(host: Host, path: &str) -> Self {
        Self::new(Method::Get, host, path, None)
    }

    pub(crate) fn post(host: Host, path: &str, body: impl Into<RequestBody>) -> Self {
        Self::new(Method::Post, host, path, Some(body.into()))
    }

    /// A `POST` without a body (`/comments/<dataset>/setup`).
    pub(crate) fn post_empty(host: Host, path: &str) -> Self {
        Self::new(Method::Post, host, path, None)
    }

    /// A `POST` whose body is `upload`'s file.
    pub(crate) fn upload(host: Host, path: &str, upload: Upload) -> Self {
        let mut http = Self::new(Method::Post, host, path, None);
        http.upload = Some(upload);
        http
    }

    pub(crate) fn put(host: Host, path: &str, body: impl Into<RequestBody>) -> Self {
        Self::new(Method::Put, host, path, Some(body.into()))
    }

    pub(crate) fn patch(host: Host, path: &str, body: impl Into<RequestBody>) -> Self {
        Self::new(Method::Patch, host, path, Some(body.into()))
    }

    pub(crate) fn delete(host: Host, path: &str) -> Self {
        Self::new(Method::Delete, host, path, None)
    }

    pub(crate) fn query(mut self, name: &str, value: &str) -> Self {
        self.query.push((name.to_owned(), value.to_owned()));
        self
    }

    pub(crate) fn anonymous(mut self) -> Self {
        self.anonymous = true;
        self
    }

    pub(crate) fn accept(mut self, accept: &str) -> Self {
        self.accept = Some(accept.to_owned());
        self
    }

    pub(crate) fn binds(mut self, binding: Binding) -> Self {
        self.binds = Some(binding);
        self
    }

    /// Sends `bodies` to `path` after an SSE `welcome` event and reads events
    /// until `until_doc` arrives.
    pub(crate) fn trigger(mut self, path: &str, bodies: Vec<Value>, until_doc: &str) -> Self {
        self.trigger = Some(Box::new(ListenTrigger {
            path: path.to_owned(),
            bodies,
            until_doc: until_doc.to_owned(),
        }));
        self
    }

    /// The step this request makes, with the axis it varies.
    pub(crate) fn note(self, note: impl Into<String>) -> Step {
        Step::new(note.into(), Action::Http(self))
    }
}
