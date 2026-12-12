//! The history endpoints including
//! release activity events (`/events/releases/{id}`).

use super::{documents, events, release_events, transactions};
use crate::framework::EndpointSpec;

/// The history endpoint family.
pub(crate) const ENDPOINTS: &[EndpointSpec] = &[
    transactions::ALL,
    transactions::BY_IDS,
    documents::ENDPOINT,
    events::ENDPOINT,
    release_events::ENDPOINT,
];
