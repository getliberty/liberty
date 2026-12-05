//! Portable Text inline anchor resolution: UTF-16 code-unit range slicing,
//! `\uF000`/`\uF001` selection marker wrapping, and reference-weakened
//! `contentSnapshot` construction.

use liberty_value::{Array, Object, Value};

use super::error::CommentError;
use super::model::{
    PortableTextAnchor, ResolvedAnchor, SELECTION_END_MARKER, SELECTION_START_MARKER,
};
use crate::{Path, extract};

/// Resolves a Portable Text `anchor` against either `anchor.field_value` (when
/// provided) or `field_path` inside `source_doc`, producing the stored
/// `target.path.selection` and reference-weakened `contentSnapshot`.
pub fn resolve_portable_text_anchor(
    anchor: &PortableTextAnchor,
    field_path: &str,
    source_doc: Option<&Value>,
) -> Result<ResolvedAnchor, CommentError> {
    let owned_blocks;
    let blocks: &[Value] = if let Some(blocks) = &anchor.field_value {
        blocks.as_slice()
    } else {
        owned_blocks = extract_field_blocks(field_path, source_doc)?;
        owned_blocks.as_slice()
    };

    let start_idx = find_block_index(blocks, &anchor.start.key)?;
    let end_idx = find_block_index(blocks, &anchor.end.key)?;
    if start_idx > end_idx {
        return Err(CommentError::InvalidAnchor(format!(
            "start block {:?} appears after end block {:?}",
            anchor.start.key, anchor.end.key
        )));
    }
    if start_idx == end_idx && anchor.start.offset > anchor.end.offset {
        return Err(CommentError::InvalidAnchor(format!(
            "start offset {} exceeds end offset {} in block {:?}",
            anchor.start.offset, anchor.end.offset, anchor.start.key
        )));
    }

    let mut selection_items = Vec::with_capacity(end_idx - start_idx + 1);
    let mut snapshot_blocks = Vec::with_capacity(end_idx - start_idx + 1);
    for (idx, block) in blocks.iter().enumerate().take(end_idx + 1).skip(start_idx) {
        let (sel_item, snap_block) = resolve_block_entry(block, idx, start_idx, end_idx, anchor)?;
        selection_items.push(sel_item);
        snapshot_blocks.push(snap_block);
    }

    let mut selection = Object::new();
    selection.insert("type", Value::String("text".into()));
    selection.insert("value", Value::Array(Array::from(selection_items)));

    Ok(ResolvedAnchor {
        selection: Value::Object(selection),
        content_snapshot: Value::Array(Array::from(snapshot_blocks)),
    })
}

fn resolve_block_entry(
    block: &Value,
    idx: usize,
    start_idx: usize,
    end_idx: usize,
    anchor: &PortableTextAnchor,
) -> Result<(Value, Value), CommentError> {
    let key = block_key(block).ok_or_else(|| {
        CommentError::InvalidAnchor(format!("block at index {idx} is missing string _key"))
    })?;
    let plain = block_plain_text(block);
    let sel_start = if idx == start_idx {
        anchor.start.offset
    } else {
        0
    };
    let sel_end = if idx == end_idx {
        anchor.end.offset
    } else {
        utf16_len(&plain)
    };
    let wrapped = wrap_selection_utf16(&plain, sel_start, sel_end, key)?;
    let mut entry = Object::new();
    entry.insert("_key", Value::String(key.into()));
    entry.insert("text", Value::String(wrapped.into()));
    let sliced = slice_block_snapshot(block, sel_start, sel_end, key)?;
    Ok((Value::Object(entry), weaken_references(&sliced)))
}

fn extract_field_blocks(
    field_path: &str,
    source_doc: Option<&Value>,
) -> Result<Vec<Value>, CommentError> {
    let doc = source_doc.ok_or_else(|| {
        CommentError::InvalidAnchor(
            "source document is required to resolve anchor when fieldValue is omitted".to_owned(),
        )
    })?;
    let path = Path::parse(field_path).map_err(|err| {
        CommentError::InvalidAnchor(format!("invalid field path {field_path:?}: {err}"))
    })?;
    let matches = extract(&path, doc).map_err(|err| {
        CommentError::InvalidAnchor(format!("extracting field {field_path:?}: {err}"))
    })?;
    let value = matches.first().ok_or_else(|| {
        CommentError::InvalidAnchor(format!("field {field_path:?} not found in target document"))
    })?;
    let Value::Array(items) = value else {
        return Err(CommentError::InvalidAnchor(format!(
            "field {field_path:?} is not a Portable Text array"
        )));
    };
    Ok(items.iter().cloned().collect())
}

fn find_block_index(blocks: &[Value], key: &str) -> Result<usize, CommentError> {
    blocks
        .iter()
        .position(|block| block_key(block) == Some(key))
        .ok_or_else(|| CommentError::InvalidAnchor(format!("block with _key {key:?} not found")))
}

fn block_key(block: &Value) -> Option<&str> {
    block.get("_key").and_then(Value::as_str)
}

fn is_span(child: &Value) -> bool {
    child.get("_type").and_then(Value::as_str) == Some("span")
}

fn block_plain_text(block: &Value) -> String {
    let Some(Value::Array(children)) = block.get("children") else {
        return String::new();
    };
    let mut out = String::new();
    for child in children {
        if is_span(child)
            && let Some(text) = child.get("text").and_then(Value::as_str)
        {
            out.push_str(text);
        }
    }
    out
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Converts a UTF-16 code-unit offset into a UTF-8 byte index in `text`,
/// returning an error if out of bounds or inside a surrogate pair.
fn utf16_offset_to_byte_index(
    text: &str,
    utf16_offset: usize,
    block_key: &str,
) -> Result<usize, CommentError> {
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_pos == utf16_offset {
            return Ok(byte_idx);
        }
        let step = ch.len_utf16();
        if u16_pos + step > utf16_offset {
            return Err(CommentError::InvalidAnchor(format!(
                "offset {utf16_offset} splits a UTF-16 surrogate pair in block {block_key:?}"
            )));
        }
        u16_pos += step;
    }
    if u16_pos == utf16_offset {
        return Ok(text.len());
    }
    Err(CommentError::InvalidAnchor(format!(
        "offset {utf16_offset} out of bounds for block {block_key:?} (length {u16_pos})"
    )))
}

fn wrap_selection_utf16(
    plain: &str,
    sel_start: usize,
    sel_end: usize,
    block_key: &str,
) -> Result<String, CommentError> {
    let start_byte = utf16_offset_to_byte_index(plain, sel_start, block_key)?;
    let end_byte = utf16_offset_to_byte_index(plain, sel_end, block_key)?;
    let mut out = String::with_capacity(plain.len() + 6);
    out.push_str(&plain[..start_byte]);
    out.push(SELECTION_START_MARKER);
    out.push_str(&plain[start_byte..end_byte]);
    out.push(SELECTION_END_MARKER);
    out.push_str(&plain[end_byte..]);
    Ok(out)
}

/// Slices a Portable Text block's `children` to the selected UTF-16 range
/// `[sel_start, sel_end)`, keeping block metadata intact.
fn slice_block_snapshot(
    block: &Value,
    sel_start: usize,
    sel_end: usize,
    block_key: &str,
) -> Result<Value, CommentError> {
    let Value::Object(obj) = block else {
        return Ok(block.clone());
    };
    let Some(Value::Array(children)) = obj.get("children") else {
        return Ok(block.clone());
    };
    let mut sliced_children = Vec::new();
    let mut cursor = 0usize;
    for child in children {
        if !is_span(child) {
            if cursor >= sel_start && cursor <= sel_end {
                sliced_children.push(child.clone());
            }
            continue;
        }
        let Some(text) = child.get("text").and_then(Value::as_str) else {
            continue;
        };
        let len = utf16_len(text);
        let span_start = cursor;
        let span_end = cursor + len;
        cursor = span_end;

        let overlap_start = sel_start.max(span_start);
        let overlap_end = sel_end.min(span_end);
        let keep = overlap_start < overlap_end
            || (sel_start == sel_end && sel_start >= span_start && sel_start <= span_end);
        if keep {
            let local_start =
                utf16_offset_to_byte_index(text, overlap_start - span_start, block_key)?;
            let local_end = utf16_offset_to_byte_index(text, overlap_end - span_start, block_key)?;
            sliced_children.push(with_span_text(child, &text[local_start..local_end]));
        }
    }

    let mut out = Object::new();
    for (k, v) in obj.iter() {
        if k.as_str() == "children" {
            out.insert(
                "children",
                Value::Array(Array::from(sliced_children.clone())),
            );
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Ok(Value::Object(out))
}

fn with_span_text(span: &Value, text: &str) -> Value {
    let Value::Object(obj) = span else {
        return span.clone();
    };
    let mut out = Object::new();
    for (k, v) in obj.iter() {
        if k.as_str() == "text" {
            out.insert("text", Value::String(text.into()));
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

/// Recursively weakens every object carrying `_ref` by setting `_weak: true`
/// so content snapshots never block deletion of referenced documents
/// (mirrors Studio's `weakenReferencesInContentSnapshot.ts`).
fn weaken_references(value: &Value) -> Value {
    match value {
        Value::Array(items) => {
            let mapped: Vec<Value> = items.iter().map(weaken_references).collect();
            Value::Array(Array::from(mapped))
        }
        Value::Object(obj) => {
            let has_ref = obj.get("_ref").is_some();
            let mut out = Object::new();
            for (k, v) in obj.iter() {
                out.insert(k.clone(), weaken_references(v));
            }
            if has_ref {
                out.insert("_weak", Value::Bool(true));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}
