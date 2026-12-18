//! The migration corpus, read and typed: [`DIR`]`/documents.ndjson`
//! (documents in the shapes a migration must keep, assets named by
//! `_sanityAsset` pointers to files beside it), the generated
//! [`DIR`]`/big-document.ndjson`, and [`DIR`]`/assets.toml` (each asset file
//! once, with the asset document fields an upload sets). The one home of
//! the corpus: the oracle seeds it; M6-T1's import tests are to read it.

use anyhow::Context as _;
use camino::Utf8Path;
use liberty_core::{DocumentId, DocumentVariant, ReleaseId, VariantId};
use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use crate::oracle::corpus_assets::BIG_DOCUMENT;

/// The corpus directory, relative to the workspace root.
pub(crate) const DIR: &str = "conformance/cli-smoke/fixtures/migration";

/// The documents file within [`DIR`].
pub(super) const DOCUMENTS: &str = "documents.ndjson";

/// Every documents file within [`DIR`], in corpus order.
pub(super) const DOCUMENT_FILES: [&str; 2] = [DOCUMENTS, BIG_DOCUMENT];

/// The asset manifest within [`DIR`].
pub(super) const ASSETS: &str = "assets.toml";

/// The key of an asset pointer, as `sanity dataset export` writes it.
pub(super) const POINTER_KEY: &str = "_sanityAsset";

/// The corpus: its documents in file order, its assets in manifest order.
#[derive(Debug)]
pub(super) struct Corpus {
    pub(super) documents: Vec<Document>,
    pub(super) assets: Vec<Asset>,
}

/// One corpus document: its fields, and the hex sha256 of its line as
/// committed, by which a fixture names it.
#[derive(Debug)]
pub(super) struct Document {
    pub(super) fields: Map<String, Value>,
    pub(super) sha256: String,
}

/// One asset file and the fields its asset document gets.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(super) struct Asset {
    /// The path below [`DIR`]: `images/<name>` or `files/<name>`.
    pub(super) file: String,
    pub(super) content_type: String,
    pub(super) label: Option<String>,
    pub(super) title: Option<String>,
    pub(super) description: Option<String>,
    pub(super) credit_line: Option<String>,
    /// Set by a patch after the upload: the upload has no parameter for it.
    pub(super) alt_text: Option<String>,
    pub(super) source: Option<Source>,
    /// The upload's `meta` (metadata to extract), when not the default.
    #[serde(default)]
    pub(super) meta: Vec<String>,
}

/// An asset's `source` (the upload's `sourceName`, `sourceId`, `sourceUrl`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Source {
    pub(super) name: String,
    pub(super) id: String,
    pub(super) url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    asset: Vec<Asset>,
}

/// An asset family: the pointer's prefix, the file's directory, the upload
/// endpoint's path segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AssetKind {
    Image,
    File,
}

impl AssetKind {
    /// The family of a corpus file, from its directory.
    pub(super) fn of_file(file: &str) -> anyhow::Result<Self> {
        match file.split_once('/') {
            Some(("images", _)) => Ok(Self::Image),
            Some(("files", _)) => Ok(Self::File),
            _ => anyhow::bail!("{file}: an asset file lives in images/ or files/"),
        }
    }

    /// `images` or `files`: the directory and the upload path segment.
    pub(super) fn plural(self) -> &'static str {
        match self {
            Self::Image => "images",
            Self::File => "files",
        }
    }

    fn pointer_prefix(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::File => "file",
        }
    }
}

/// What a corpus document is, from its `_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Role {
    /// `_.releases.<id>`: made by the release actions.
    Release(ReleaseId),
    /// `_.variants.<id>`: made by the variant definition actions.
    Variant(VariantId),
    /// Any other document, made by a mutation.
    Content(DocumentVariant),
}

impl Corpus {
    /// The corpus below the workspace `root`.
    pub(super) fn load(root: &Utf8Path) -> anyhow::Result<Self> {
        let read = |name: &str| {
            let path = root.join(DIR).join(name);
            std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))
        };
        let documents = DOCUMENT_FILES
            .iter()
            .map(|name| Ok((*name, read(name)?)))
            .collect::<anyhow::Result<Vec<_>>>()?;
        Self::parse(&documents, &read(ASSETS)?)
            .with_context(|| format!("in the migration corpus {DIR}"))
    }

    /// The corpus of its documents files (name, text) and an asset manifest.
    pub(super) fn parse(files: &[(&str, String)], assets: &str) -> anyhow::Result<Self> {
        let mut documents = Vec::new();
        for (name, text) in files {
            for (at, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let fields = serde_json::from_str::<Map<String, Value>>(line)
                    .with_context(|| format!("{name} line {}: not a JSON object", at + 1))?;
                let sha256 = hex::encode(Sha256::digest(line.as_bytes()));
                documents.push(Document { fields, sha256 });
            }
        }
        let Manifest { asset: assets } = toml::from_str(assets).context(ASSETS)?;
        for document in &documents {
            for (_, file) in pointers(&Value::Object(document.fields.clone()))? {
                anyhow::ensure!(
                    assets.iter().any(|asset: &Asset| asset.file == file),
                    "{}: the pointer to {file} names no asset of {ASSETS}",
                    id(&document.fields)?
                );
            }
        }
        Ok(Self { documents, assets })
    }
}

/// The `_id` of a corpus document.
pub(super) fn id(document: &Map<String, Value>) -> anyhow::Result<&str> {
    document
        .get("_id")
        .and_then(Value::as_str)
        .context("a corpus document without a string `_id`")
}

/// What `id` is: a release or variant definition, or content.
pub(super) fn role(id: &str) -> anyhow::Result<Role> {
    if let Some(release) = id.strip_prefix("_.releases.") {
        return Ok(Role::Release(
            release.parse().with_context(|| id.to_owned())?,
        ));
    }
    if let Some(variant) = id.strip_prefix("_.variants.") {
        return Ok(Role::Variant(
            variant.parse().with_context(|| id.to_owned())?,
        ));
    }
    let parsed: DocumentId = id.parse().with_context(|| format!("document id {id}"))?;
    Ok(Role::Content(parsed.variant().clone()))
}

/// Every `_sanityAsset` pointer in `value`, as `(kind, file below DIR)`.
pub(super) fn pointers(value: &Value) -> anyhow::Result<Vec<(AssetKind, String)>> {
    let mut found = Vec::new();
    collect_pointers(value, &mut found)?;
    Ok(found)
}

fn collect_pointers(value: &Value, found: &mut Vec<(AssetKind, String)>) -> anyhow::Result<()> {
    match value {
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| collect_pointers(item, found)),
        Value::Object(fields) => fields.iter().try_for_each(|(key, item)| {
            if key == POINTER_KEY {
                let text = item
                    .as_str()
                    .context("a `_sanityAsset` that is not a string")?;
                found.push(pointer(text)?);
                Ok(())
            } else {
                collect_pointers(item, found)
            }
        }),
        _ => Ok(()),
    }
}

/// `image@file://./images/a.png` → `(Image, "images/a.png")`: a local file
/// of the kind's directory, as the CLI's import resolves it.
pub(super) fn pointer(text: &str) -> anyhow::Result<(AssetKind, String)> {
    let (prefix, url) = text
        .split_once('@')
        .with_context(|| format!("pointer {text}: no `<kind>@`"))?;
    let file = url
        .strip_prefix("file://./")
        .with_context(|| format!("pointer {text}: not a `file://./` path"))?;
    let kind = AssetKind::of_file(file)?;
    anyhow::ensure!(
        prefix == kind.pointer_prefix() && !file.contains(".."),
        "pointer {text}: a `{prefix}@` pointer to {file}"
    );
    Ok((kind, file.to_owned()))
}
