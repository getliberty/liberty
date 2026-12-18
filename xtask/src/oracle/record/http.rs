//! One HTTP step of a probe: its request rendered from placeholder form,
//! sent, the value it binds learnt, and its answer normalized into an
//! [`Exchange`].

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use serde_json::Value;

use crate::oracle::fixture::{Exchange, Outcome, Response};
use crate::oracle::http::{Answer, Api, Body, PACE, Payload, RenderedTrigger, Request};
use crate::oracle::normalize::{Normalizer, Volatile};
use crate::oracle::probe::{Binding, Http, Step, UploadRoot};

struct RenderedInputs {
    path: String,
    query: Vec<(String, String)>,
    body: Option<Value>,
    upload: Option<Vec<u8>>,
    trigger: Option<(String, Vec<Value>)>,
}

pub(super) fn exchange<'a>(
    api: &Api,
    normalizer: &mut Normalizer,
    (step, http): (&'a Step, &Http),
    roots: &Roots,
) -> anyhow::Result<Exchange<'a>> {
    let inputs = render_inputs(normalizer, http, roots)?;
    let payload = match (&inputs.body, &inputs.upload, &http.upload) {
        (Some(body), _, _) => Payload::Json(body),
        (None, Some(bytes), Some(upload)) => Payload::Bytes {
            bytes,
            content_type: &upload.content_type,
        },
        _ => Payload::None,
    };
    let trigger =
        http.trigger
            .as_ref()
            .zip(inputs.trigger.as_ref())
            .map(|(spec, (path, bodies))| RenderedTrigger {
                shown: &spec.path,
                path,
                bodies,
                until_doc: &spec.until_doc,
            });
    let request = Request {
        shown: &http.path,
        method: http.method,
        host: http.host,
        path: &inputs.path,
        query: &inputs.query,
        body: payload,
        anonymous: http.anonymous,
        accept: http.accept.as_deref(),
        trigger,
    };
    let answer: Answer = api.send(&request)?;
    std::thread::sleep(PACE);
    if let Some(binding) = http.binds.filter(|_| (200..300).contains(&answer.status)) {
        bind(normalizer, binding, &answer)
            .with_context(|| format!("{}: {binding:?}", http.path))?;
    }
    Ok(Exchange {
        request: step,
        response: Outcome::Http(Response::normalized(answer, normalizer)),
    })
}

fn render_inputs(
    normalizer: &mut Normalizer,
    http: &Http,
    roots: &Roots,
) -> anyhow::Result<RenderedInputs> {
    let path = normalizer.render(&http.path)?;
    let query = http
        .query
        .iter()
        .map(|(name, value)| Ok((name.clone(), normalizer.render(value)?)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let body = http
        .body
        .as_ref()
        .map(|body| normalizer.render_value(body.sent()))
        .transpose()?;
    if let Some(body) = &body {
        normalizer.keep_request(body);
    }
    for (_, value) in &query {
        normalizer.keep_request(&Value::String(value.clone()));
    }
    let upload = http
        .upload
        .as_ref()
        .map(|upload| {
            let path = roots.of(&upload.root).join(&upload.file);
            std::fs::read(&path).with_context(|| format!("reading the upload {path}"))
        })
        .transpose()?;
    let trigger = http
        .trigger
        .as_ref()
        .map(|trigger| render_trigger(normalizer, trigger))
        .transpose()?;
    Ok(RenderedInputs {
        path,
        query,
        body,
        upload,
        trigger,
    })
}

fn render_trigger(
    normalizer: &mut Normalizer,
    trigger: &crate::oracle::probe::ListenTrigger,
) -> anyhow::Result<(String, Vec<Value>)> {
    let path = normalizer.render(&trigger.path)?;
    let bodies = trigger
        .bodies
        .iter()
        .map(|body| normalizer.render_value(body))
        .collect::<anyhow::Result<Vec<_>>>()?;
    for body in &bodies {
        normalizer.keep_request(body);
    }
    Ok((path, bodies))
}

/// Learns the value `binding` names in `answer`, before the answer is
/// normalized, so the answer already shows it as its placeholder.
fn bind(normalizer: &mut Normalizer, binding: Binding, answer: &Answer) -> anyhow::Result<()> {
    let (kind, pointer) = match binding {
        Binding::AssetDocument => (Volatile::AssetDocument, "/document/_id"),
        Binding::Hook => (Volatile::Hook, "/id"),
    };
    let Body::Text(text) = &answer.body else {
        anyhow::bail!("the answer is an image, not JSON");
    };
    let value: Value = serde_json::from_str(text)
        .with_context(|| format!("the answer ({}) is not JSON", answer.status))?;
    let real = value
        .pointer(pointer)
        .and_then(Value::as_str)
        .with_context(|| format!("the answer ({}) has no string at {pointer}", answer.status))?;
    normalizer.bind(kind, real);
    Ok(())
}

/// The directories an upload's file can be relative to.
pub(super) struct Roots {
    /// The workspace root.
    pub(super) workspace: Utf8PathBuf,
    /// [`fixture::INPUTS`](crate::oracle::fixture::INPUTS) below the fixtures.
    pub(super) inputs: Utf8PathBuf,
}

impl Roots {
    fn of(&self, root: &UploadRoot) -> &Utf8Path {
        match root {
            UploadRoot::Inputs => &self.inputs,
            UploadRoot::Workspace => &self.workspace,
        }
    }
}
