//! Export tarball extraction and normalized NDJSON document comparison for
//! `cli-smoke` round-trip assertions.

use std::collections::{BTreeSet, HashMap};

use anyhow::{Context as _, bail, ensure};
use camino::Utf8Path;
use liberty_assets::ContentHasher;
use liberty_core::{AssetFamily, AssetId};
use serde_json::{Map, Value};

use crate::process;

/// Compares the `data.ndjson` entries of two `.tar.gz` dataset exports after
/// stripping top-level `ignore_fields`, canonicalizing key order, and sorting
/// documents deterministically by `_id`.
///
/// Corrupt tarballs, missing `data.ndjson` entries, or invalid NDJSON lines
/// return `Ok(Err(reason))` so the step fails cleanly without aborting the
/// rest of the suite.
pub(super) fn compare_tarballs(
    left: &Utf8Path,
    right: &Utf8Path,
    ignore_fields: &[String],
    min_docs: Option<usize>,
    asset_files: &[String],
) -> anyhow::Result<Result<(), String>> {
    let left_raw = match read_tarball_ndjson(left, asset_files) {
        Ok(raw) => raw,
        Err(err) => return Ok(Err(format!("invalid export tarball {left}: {err:#}"))),
    };
    let right_raw = match read_tarball_ndjson(right, asset_files) {
        Ok(raw) => raw,
        Err(err) => return Ok(Err(format!("invalid export tarball {right}: {err:#}"))),
    };
    let left_docs = match normalize_ndjson(&left_raw, ignore_fields) {
        Ok(docs) => docs,
        Err(err) => return Ok(Err(format!("invalid NDJSON in {left}: {err:#}"))),
    };
    let right_docs = match normalize_ndjson(&right_raw, ignore_fields) {
        Ok(docs) => docs,
        Err(err) => return Ok(Err(format!("invalid NDJSON in {right}: {err:#}"))),
    };
    if let Some(min) = min_docs
        && left_docs.len() < min
    {
        return Ok(Err(format!(
            "expected at least {min} exported documents in {left}, got {}",
            left_docs.len()
        )));
    }
    if left_docs == right_docs {
        Ok(Ok(()))
    } else {
        Ok(Err(format!(
            "normalized NDJSON mismatch between {left} ({} docs) and {right} ({} docs)\n\
             left:  {}\nright: {}",
            left_docs.len(),
            right_docs.len(),
            serde_json::to_string_pretty(&left_docs)?,
            serde_json::to_string_pretty(&right_docs)?,
        )))
    }
}

/// Extracts `data.ndjson` from a gzipped tar archive via `tar`.
fn read_tarball_ndjson(archive: &Utf8Path, asset_files: &[String]) -> anyhow::Result<String> {
    let listing = process::output(process::tool("tar").args(["-tzf", archive.as_str()]))
        .with_context(|| format!("listing tarball {archive}"))?;
    if !asset_files.is_empty() {
        check_assets(archive, &listing, asset_files)?;
    }
    let Some(entry) = listing
        .lines()
        .map(str::trim)
        .find(|line| *line == "data.ndjson" || line.ends_with("/data.ndjson"))
    else {
        bail!("no `data.ndjson` entry found in {archive}");
    };
    process::output(process::tool("tar").args(["-xOzf", archive.as_str(), entry]))
        .with_context(|| format!("extracting `{entry}` from {archive}"))
}

/// Check the exact file set and bytes, including when both archives are
/// identically damaged. Read each asserted member separately because tar
/// concatenates output without boundaries. One pass per named fixture,
/// confined to the small CLI smoke corpus.
fn check_assets(archive: &Utf8Path, listing: &str, files: &[String]) -> anyhow::Result<()> {
    let mut originals = HashMap::new();
    for file in files {
        let bytes = std::fs::read(file).with_context(|| format!("reading {file}"))?;
        ensure!(!bytes.is_empty(), "empty asset input {file}");
        let mut hasher = ContentHasher::new(bytes.len() as u64);
        hasher.update(&bytes)?;
        let prior = originals.insert(hasher.finish().sha1, (file, bytes));
        ensure!(prior.is_none(), "duplicate asset input {file}");
    }
    for line in listing.lines().filter(|line| !line.ends_with('/')) {
        let path = Utf8Path::new(line);
        let Some(family) = [AssetFamily::Image, AssetFamily::File]
            .into_iter()
            .find(|f| path.parent().and_then(Utf8Path::file_name) == Some(f.cdn_segment()))
        else {
            continue;
        };
        let id = AssetId::from_file_name(family, path.file_name().context("missing asset name")?)?;
        let (file, bytes) = originals
            .remove(&id.sha1)
            .with_context(|| format!("unexpected or duplicate asset {line}"))?;
        let result =
            process::capture(process::tool("tar").args(["-xOzf", archive.as_str(), "--", line]))?;
        ensure!(
            result.status.success(),
            "extracting {line}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        ensure!(
            result.stdout == bytes,
            "exported {line} bytes differ from {file}"
        );
    }
    ensure!(
        originals.is_empty(),
        "missing assets: {:?}",
        originals.values().map(|(name, _)| name).collect::<Vec<_>>()
    );
    Ok(())
}

/// Parses NDJSON lines, strips top-level volatile fields, canonicalizes object
/// keys, and sorts documents deterministically by `_id`.
pub(super) fn normalize_ndjson(raw: &str, ignore_fields: &[String]) -> anyhow::Result<Vec<Value>> {
    let ignored: BTreeSet<&str> = ignore_fields.iter().map(String::as_str).collect();
    let mut keyed = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: Value = serde_json::from_str(trimmed)
            .with_context(|| format!("parsing NDJSON line {}", index + 1))?;
        ensure!(
            parsed.is_object(),
            "NDJSON line {} is not a JSON object",
            index + 1
        );
        let doc = canonicalize_value(parsed, &ignored, 0);
        let key = document_sort_key(&doc)?;
        keyed.push((key, doc));
    }
    keyed.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(keyed.into_iter().map(|(_, doc)| doc).collect())
}

fn document_sort_key(doc: &Value) -> anyhow::Result<(String, String)> {
    let id = doc
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let serialized = serde_json::to_string(doc).context("serializing normalized document")?;
    Ok((id, serialized))
}

/// Recursively sorts object keys; strips keys in `ignored` only at `depth == 0`.
pub(super) fn canonicalize_value(value: Value, ignored: &BTreeSet<&str>, depth: usize) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map
                .into_iter()
                .filter(|(key, _)| depth != 0 || !ignored.contains(key.as_str()))
                .map(|(key, val)| (key, canonicalize_value(val, ignored, depth + 1)))
                .collect();
            entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            let mut ordered = Map::new();
            for (key, val) in entries {
                ordered.insert(key, val);
            }
            Value::Object(ordered)
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| canonicalize_value(item, ignored, depth + 1))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;
    use tempfile::TempDir;

    use super::{compare_tarballs, normalize_ndjson};

    #[test]
    fn ndjson_round_trip_comparator_normalizes_order() {
        let left = concat!(
            "{\"title\":\"B\",\"_id\":\"doc-b\",\"_rev\":\"r1\",\"_updatedAt\":\"2026-01-01T00:00:00Z\",\"_type\":\"article\",\"meta\":{\"_rev\":\"nested-1\"}}\n",
            "{\"_id\":\"doc-a\",\"_type\":\"article\",\"_rev\":\"r2\",\"title\":\"A\"}\n",
        );
        let right = concat!(
            "{\"_type\":\"article\",\"title\":\"A\",\"_id\":\"doc-a\",\"_rev\":\"r9\",\"_createdAt\":\"2026-02-02T00:00:00Z\"}\n",
            "{\"_id\":\"doc-b\",\"_type\":\"article\",\"title\":\"B\",\"_rev\":\"r8\",\"meta\":{\"_rev\":\"nested-1\"}}\n",
        );
        let ignore = vec![
            "_rev".to_owned(),
            "_createdAt".to_owned(),
            "_updatedAt".to_owned(),
        ];
        let a = normalize_ndjson(left, &ignore).expect("normalize left");
        let b = normalize_ndjson(right, &ignore).expect("normalize right");
        assert_eq!(a, b);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0]["_id"], "doc-a");
        assert_eq!(a[1]["_id"], "doc-b");
        assert_eq!(
            a[1]["meta"]["_rev"], "nested-1",
            "ignore_fields strips only top-level document metadata, not nested fields"
        );

        let nested_changed = concat!(
            "{\"_id\":\"doc-a\",\"_type\":\"article\",\"title\":\"A\"}\n",
            "{\"_id\":\"doc-b\",\"_type\":\"article\",\"title\":\"B\",\"meta\":{\"_rev\":\"nested-2\"}}\n",
        );
        let c = normalize_ndjson(nested_changed, &ignore).expect("normalize nested_changed");
        assert_ne!(a, c);
    }

    #[test]
    fn matching_archives_cannot_hide_missing_or_corrupt_asset_bytes() {
        use crate::process;
        use liberty_assets::ContentHasher;
        let dir = TempDir::new().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let src = root.join("original.bin");
        let archive = root.join("export.tar.gz");
        let bytes = b"\0\xFFbinary";
        std::fs::write(&src, bytes).unwrap();
        let mut hasher = ContentHasher::new(bytes.len() as u64);
        hasher.update(bytes).unwrap();
        let entry = format!("files/{}.bin", hasher.finish().sha1);
        std::fs::create_dir(root.join("files")).unwrap();
        std::fs::write(root.join("data.ndjson"), r#"{"_id":"a","_type":"post"}"#).unwrap();
        let check = || {
            process::run(process::tool("tar").current_dir(root).args([
                "-czf",
                archive.as_str(),
                "data.ndjson",
                "files",
            ]))
            .unwrap();
            compare_tarballs(&archive, &archive, &[], Some(1), &[src.to_string()]).unwrap()
        };
        assert!(check().unwrap_err().contains("missing assets"));
        std::fs::write(root.join(&entry), bytes).unwrap();
        check().unwrap();
        std::fs::write(root.join(&entry), b"\0\xFFbinarx").unwrap();
        assert!(check().unwrap_err().contains("bytes differ"));
    }

    #[test]
    fn corrupt_tarball_fails_the_step_instead_of_aborting_the_suite() {
        let dir = TempDir::new().expect("tempdir");
        let bad = Utf8Path::from_path(dir.path())
            .expect("utf8 path")
            .join("bad.tar.gz");
        std::fs::write(&bad, b"not a gzipped tarball").expect("write bad file");
        let result = compare_tarballs(&bad, &bad, &[], None, &[]).expect("returns step outcome");
        assert!(result.is_err(), "corrupt archive must fail the step");
    }
}
