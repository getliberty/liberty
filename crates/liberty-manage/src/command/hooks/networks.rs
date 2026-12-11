//! The instance's webhook network allowlist: `hook.allow_network` lets
//! webhooks reach a network that is not public, `hook.remove_network`
//! takes one back and `hook.list_networks` reads them. Offered on the
//! local `liberty` CLI only, to instance administrators: a stolen token
//! must not open the SSRF guard. A CIDR is parsed before any store call;
//! allowing a catch-all is refused (`/0`, or a network holding every IPv4
//! address in an IPv6 form: `NetworkPolicy`), while removing one is not, so
//! a catch-all stored before that check can be taken out. The audit row
//! names the network.

use futures_util::future::BoxFuture;
use ipnet::IpNet;
use liberty_store::ManageCatalog;

use super::answer::{NetworkAllowed, NetworkRemoved};
use super::{AllowNetwork, ListNetworks, RemoveNetwork};
use crate::audit::{Change, Fields, Subject};
use crate::catalog::Command as _;
use crate::error::{Result, ValidationError};
use crate::service::{Applied, Call, Handler, ManageTx, ReadCommand};
use crate::webhook::NetworkPolicy;

/// The network `cidr` names, truncated to its prefix as PostgreSQL stores
/// a `cidr`; refused when it is no CIDR.
fn network(cidr: &str) -> std::result::Result<IpNet, ValidationError> {
    let net: IpNet = cidr
        .trim()
        .parse()
        .map_err(|error| refused(format!("{error}: use CIDR notation such as 10.0.0.0/8")))?;
    Ok(net.trunc())
}

fn refused(reason: String) -> ValidationError {
    ValidationError::Field {
        field: "cidr",
        reason,
    }
}

/// The audited change to the network `net`.
fn fields(net: &IpNet) -> Fields {
    Fields::new().with("network", net)
}

impl AllowNetwork {
    /// The network, refused when it is no CIDR or a catch-all.
    fn network(&self) -> std::result::Result<IpNet, ValidationError> {
        let net = network(&self.cidr)?;
        NetworkPolicy::new([net]).map_err(|error| refused(error.to_string()))?;
        Ok(net)
    }
}

impl crate::service::Validate for AllowNetwork {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        self.network().map(drop)
    }
}

impl Handler for AllowNetwork {
    fn subject(&self) -> Subject {
        self.target().into()
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::created(fields(&self.network()?)))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<NetworkAllowed>>> {
        Box::pin(async move {
            let net = self.network()?;
            let cidr = net.to_string();
            let added =
                ManageCatalog::allow_webhook_network(tx.conn(), &cidr, call.actor_id).await?;
            Ok(Applied {
                output: NetworkAllowed { cidr, added },
                change: Change::created(fields(&net)),
            })
        })
    }
}

impl crate::service::Validate for RemoveNetwork {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        network(&self.cidr).map(drop)
    }
}

impl Handler for RemoveNetwork {
    fn subject(&self) -> Subject {
        self.target().into()
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::deleted(fields(&network(&self.cidr)?)))
    }

    fn apply<'a>(
        self,
        _call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<NetworkRemoved>>> {
        Box::pin(async move {
            let net = network(&self.cidr)?;
            let cidr = net.to_string();
            let removed = ManageCatalog::remove_webhook_network(tx.conn(), &cidr).await?;
            Ok(Applied {
                output: NetworkRemoved { cidr, removed },
                change: Change::deleted(fields(&net)),
            })
        })
    }
}

impl ReadCommand for ListNetworks {
    /// Every stored network, a catch-all stored before `hook.allow_network`
    /// refused one included, so it can be found and removed.
    async fn read(self, _call: &Call<'_>, tx: &mut ManageTx) -> Result<Vec<String>> {
        Ok(ManageCatalog::webhook_networks(tx.conn()).await?)
    }
}
