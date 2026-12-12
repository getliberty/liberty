//! The CDN endpoint family's table. The `{*file}` segment holds
//! `<sha1>[-<w>x<h>].<ext>[/<vanity>]`; the whole path is parsed by
//! `liberty_core::CdnPath`, the one home of its syntax.

use crate::framework::EndpointSpec;

/// The CDN endpoint family.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[super::image::ENDPOINT, super::file::ENDPOINT];
