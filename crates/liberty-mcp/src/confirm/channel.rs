//! How a client can be asked to confirm: by round trip (2026-07-28, which
//! forbids server-to-client requests), inline on its session, or not at
//! all.

use rmcp::RoleServer;
use rmcp::model::{ClientCapabilities, ProtocolVersion};
use rmcp::service::{ElicitationMode, RequestContext};

/// The way this call's client can be asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Channel {
    /// `InputRequiredResult`, answered by calling again.
    RoundTrip,
    /// `elicitation/create` on the session.
    Session,
    /// The client cannot elicit a form.
    Unavailable,
}

/// The channel of the call `context` carries.
pub(crate) fn channel(context: &RequestContext<RoleServer>) -> Channel {
    let stateless = context
        .protocol_version()
        .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28);
    if stateless {
        return if context
            .client_capabilities()
            .is_some_and(|c| elicits_forms(&c))
        {
            Channel::RoundTrip
        } else {
            Channel::Unavailable
        };
    }
    if context
        .peer
        .supported_elicitation_modes()
        .contains(&ElicitationMode::Form)
    {
        Channel::Session
    } else {
        Channel::Unavailable
    }
}

/// Form elicitation, stated or implied (neither mode named means form, as
/// rmcp's `supported_elicitation_modes` reads it).
fn elicits_forms(capabilities: &ClientCapabilities) -> bool {
    capabilities
        .elicitation
        .as_ref()
        .is_some_and(|e| e.form.is_some() || e.url.is_none())
}
