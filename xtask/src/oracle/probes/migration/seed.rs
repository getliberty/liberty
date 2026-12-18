//! The corpus seeded into the scratch dataset the way an editor's writes
//! reach the hosted API: every asset uploaded (its fields as upload
//! parameters, its `altText` patched after, since the upload has none),
//! releases and variant definitions through their actions, every other
//! document through one mutation each with its pointers turned into
//! references to the uploaded asset documents and shown in the fixture by
//! id and digest (the corpus is their one home), and the releases moved
//! into their corpus state last (a scheduled release locks its versions).
//! O(corpus bytes).

use std::collections::BTreeMap;

use anyhow::Context as _;
use camino::Utf8Path;
use serde_json::{Map, Value, json};

use super::corpus::{self, AssetKind, Corpus, DIR, Document, POINTER_KEY, Role};
use crate::oracle::probe::{
    Binding, ByReference, Host, Http, RequestBody, Step, Upload, UploadRoot,
};
use crate::oracle::probes::steps::{
    ACTIONS_VERSION, ASSETS_VERSION, VARIANTS_VERSION, actions, mutate,
};

/// The release actions' type prefix.
const RELEASE: &str = "sanity.action.release";

/// The setup steps that seed `corpus`, in order.
pub(super) fn steps(corpus: &Corpus) -> anyhow::Result<Vec<Step>> {
    // The n-th upload binds `<assetDoc:n>`: its file's placeholder.
    let numbered: Vec<String> = (1..=corpus.assets.len())
        .map(|n| format!("<assetDoc:{n}>"))
        .collect();
    let placeholders: BTreeMap<&str, &str> = corpus
        .assets
        .iter()
        .zip(&numbered)
        .map(|(asset, id)| (asset.file.as_str(), id.as_str()))
        .collect();
    let mut steps = corpus
        .assets
        .iter()
        .map(upload)
        .collect::<anyhow::Result<Vec<_>>>()?;
    let patches: Vec<Value> = corpus
        .assets
        .iter()
        .zip(&numbered)
        .filter_map(|(asset, id)| {
            let alt = asset.alt_text.as_ref()?;
            Some(json!({"patch": {"id": id, "set": {"altText": alt}}}))
        })
        .collect();
    if !patches.is_empty() {
        steps.push(
            mutate(ACTIONS_VERSION, json!({"mutations": patches}))
                .note("setup: the assets' altText")
                .setup(),
        );
    }
    let mut transitions = Vec::new();
    for document in &corpus.documents {
        let fields = &document.fields;
        let id = corpus::id(fields)?;
        let step = match corpus::role(id)? {
            Role::Release(release) => {
                transitions.extend(transition(release.as_str(), fields)?);
                release_create(release.as_str(), fields)
            }
            Role::Variant(variant) => variant_create(variant.as_str(), fields),
            Role::Content(_) => content_create(id, document, &placeholders)?,
        };
        steps.push(step);
    }
    steps.extend(transitions);
    Ok(steps)
}

/// The upload of `asset`, its fields as query parameters; binds its document id.
fn upload(asset: &corpus::Asset) -> anyhow::Result<Step> {
    let kind = AssetKind::of_file(&asset.file)?;
    let name = Utf8Path::new(&asset.file)
        .file_name()
        .with_context(|| format!("{}: no file name", asset.file))?;
    let path = format!("/{ASSETS_VERSION}/assets/{}/<dataset>", kind.plural());
    let file = format!("{DIR}/{}", asset.file);
    let mut http = Http::upload(
        Host::Project,
        &path,
        Upload::new(UploadRoot::Workspace, &file, &asset.content_type),
    )
    .query("filename", name);
    let source = asset.source.as_ref();
    let fields = [
        ("label", asset.label.as_deref()),
        ("title", asset.title.as_deref()),
        ("description", asset.description.as_deref()),
        ("creditLine", asset.credit_line.as_deref()),
        ("sourceName", source.map(|source| source.name.as_str())),
        ("sourceId", source.map(|source| source.id.as_str())),
        ("sourceUrl", source.and_then(|source| source.url.as_deref())),
    ];
    for (name, value) in fields {
        if let Some(value) = value {
            http = http.query(name, value);
        }
    }
    for meta in &asset.meta {
        http = http.query("meta", meta);
    }
    Ok(http
        .binds(Binding::AssetDocument)
        .note(format!("setup: upload {}", asset.file))
        .setup())
}

fn release_create(release: &str, document: &Map<String, Value>) -> Step {
    actions(
        ACTIONS_VERSION,
        json!([{"actionType": format!("{RELEASE}.create"), "releaseId": release, "metadata": document.get("metadata")}]),
    )
    .note(format!("setup: release {release}"))
    .setup()
}

/// The action that moves `release` into the corpus document's `state`
/// once its versions exist: none for `active`, `schedule` for `scheduled`.
fn transition(release: &str, document: &Map<String, Value>) -> anyhow::Result<Option<Step>> {
    match document.get("state").and_then(Value::as_str) {
        Some("active") => Ok(None),
        Some("scheduled") => {
            let at = document
                .get("publishAt")
                .context("a scheduled release without publishAt")?;
            Ok(Some(
                actions(
                    ACTIONS_VERSION,
                    json!([{"actionType": format!("{RELEASE}.schedule"), "releaseId": release, "publishAt": at}]),
                )
                .note(format!("setup: schedule release {release}"))
                .setup(),
            ))
        }
        other => anyhow::bail!("release {release}: state {other:?} is not active or scheduled"),
    }
}

/// A variant definition: refused (and recorded) on a project without the
/// feature, as the dev project's plan is.
fn variant_create(variant: &str, document: &Map<String, Value>) -> Step {
    actions(
        VARIANTS_VERSION,
        json!([{
            "actionType": "sanity.action.variant.definition.create",
            "variantId": variant,
            "conditions": document.get("conditions"),
            "priority": document.get("priority"),
            "metadata": document.get("metadata"),
        }]),
    )
    .note(format!("setup: variant definition {variant}"))
    .setup()
}

/// The `create` of a content document, shown by its id and digest.
fn content_create(
    id: &str,
    document: &Document,
    placeholders: &BTreeMap<&str, &str>,
) -> anyhow::Result<Step> {
    let sent = resolve(&Value::Object(document.fields.clone()), placeholders)?;
    let shown = json!({"corpusDocument": id, "sha256": document.sha256});
    Ok(mutate(
        ACTIONS_VERSION,
        RequestBody::ByReference(Box::new(ByReference {
            shown: json!({"mutations": [{"create": shown}]}),
            sent: json!({"mutations": [{"create": sent}]}),
        })),
    )
    .note(format!("setup: create {id}"))
    .setup())
}

/// `value` with each `_sanityAsset` pointer replaced, in its place, by an
/// `asset` reference to the uploaded document: what the CLI's import does.
fn resolve(value: &Value, placeholders: &BTreeMap<&str, &str>) -> anyhow::Result<Value> {
    Ok(match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| resolve(item, placeholders))
                .collect::<anyhow::Result<_>>()?,
        ),
        Value::Object(fields) => {
            let mut out = Map::new();
            for (key, item) in fields {
                if key == POINTER_KEY {
                    let text = item
                        .as_str()
                        .context("a `_sanityAsset` that is not a string")?;
                    let (_, file) = corpus::pointer(text)?;
                    let asset = placeholders
                        .get(file.as_str())
                        .with_context(|| format!("{text}: no such asset in {}", corpus::ASSETS))?;
                    out.insert(
                        "asset".to_owned(),
                        json!({"_type": "reference", "_ref": asset}),
                    );
                } else {
                    out.insert(key.clone(), resolve(item, placeholders)?);
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    })
}
