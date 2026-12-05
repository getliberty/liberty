//! [`execute`]: turn the asset's bytes into the response body of a
//! [`Prepared`] request; [`transform`] does probe, prepare and execute in one call.

use bytes::Bytes;

use super::pixels::{decode, render};
use super::prepare::{Action, Prepared, prepare};
use super::write::encode;
use super::{AssetMeta, ExecError, ExecOptions};
use crate::params::TransformParams;

/// Produces the body of `prepared` from the asset's stored bytes: for
/// passthrough the stored bytes themselves (no copy).
pub fn execute(source: &Bytes, prepared: &Prepared) -> Result<Bytes, ExecError> {
    match &prepared.action {
        Action::Passthrough => Ok(source.clone()),
        Action::Describe(json) => Ok(json.clone()),
        Action::Render {
            plan,
            format,
            quality,
            shrink,
            still: _,
            peak_bytes: _,
        } => {
            let decoded = decode(
                source,
                prepared.source_format,
                *shrink,
                prepared.options.max_input_pixels,
            )?;
            let rendered = render(decoded, plan, format.supports_alpha())?;
            let mut bytes = encode(&rendered.image, *format, *quality, rendered.icc.as_deref())?;
            // Exact size: caches weigh an output by its length, so spare
            // capacity would be held without being counted.
            bytes.shrink_to_fit();
            Ok(Bytes::from(bytes))
        }
    }
}

/// Probes, prepares and executes in one call (tests, tools, benchmarks):
/// the decision and the body.
pub fn transform(
    source: &Bytes,
    params: &TransformParams,
    accept: Option<&str>,
    options: &ExecOptions,
) -> Result<(Prepared, Bytes), ExecError> {
    let meta = AssetMeta::probe(source)?;
    let prepared = prepare(params, &meta, accept, options)?;
    let body = execute(source, &prepared)?;
    Ok((prepared, body))
}
