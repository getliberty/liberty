//! Import provenance in [`liberty_assets::UploadService`] (M6 Task A1):
//! exact id verification, zero image decodes (Q10), exported field
//! preservation with server-owned field protection, idempotent re-imports,
//! and real store timestamp preservation (Q4).

mod decode;
mod fields;
mod id;
mod store;

use liberty_assets::{AssetProvenance, UploadKind, UploadRequest};
use liberty_value::{Object, Value};
use liberty_wire::UploadParams;

fn parse_object(json: &str) -> Object {
    let value = Value::from_slice(json.as_bytes()).expect("valid JSON");
    match value {
        Value::Object(object) => object,
        other => panic!("expected JSON object, got {other:?}"),
    }
}

fn image_with_provenance(provenance: AssetProvenance) -> UploadRequest {
    UploadRequest {
        kind: UploadKind::Image,
        declared_type: None,
        params: UploadParams::default(),
        provenance: Some(provenance),
    }
}

fn file_with_provenance(
    declared: Option<&str>,
    params: UploadParams,
    provenance: AssetProvenance,
) -> UploadRequest {
    UploadRequest {
        kind: UploadKind::File,
        declared_type: declared.map(|t| t.parse().expect("MIME type")),
        params,
        provenance: Some(provenance),
    }
}
