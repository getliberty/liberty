//! The networks webhooks may reach although they are not public
//! (`webhook_network_allowlist`): an instance setting, so these statements
//! take no tenant scope; only instance administrators reach them
//! (`hook.allow_network`, `hook.remove_network`, `hook.list_networks`, the
//! local CLI). Networks travel as CIDR text,
//! which `liberty_manage::webhook::NetworkPolicy` parses.

use sqlx::PgConnection;

use crate::error::StoreError;
use crate::manage::scope::ManageCatalog;

impl ManageCatalog {
    /// Every allowed network, as PostgreSQL prints a `cidr`, in address
    /// order.
    pub async fn webhook_networks(conn: &mut PgConnection) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT cidr::text AS "cidr!" FROM public.webhook_network_allowlist ORDER BY cidr"#
        )
        .fetch_all(conn)
        .await?)
    }

    /// Allows network `cidr` (CIDR text) for webhooks, recording
    /// `added_by`; whether it was new (allowing a listed network again
    /// changes nothing).
    pub async fn allow_webhook_network(
        conn: &mut PgConnection,
        cidr: &str,
        added_by: &str,
    ) -> Result<bool, StoreError> {
        let added = sqlx::query!(
            "INSERT INTO public.webhook_network_allowlist (cidr, added_by)
             VALUES ($1::text::cidr, $2) ON CONFLICT (cidr) DO NOTHING",
            cidr,
            added_by,
        )
        .execute(conn)
        .await?;
        Ok(added.rows_affected() == 1)
    }

    /// Takes network `cidr` (CIDR text) out of the allowlist; whether it
    /// was there.
    pub async fn remove_webhook_network(
        conn: &mut PgConnection,
        cidr: &str,
    ) -> Result<bool, StoreError> {
        let removed = sqlx::query!(
            "DELETE FROM public.webhook_network_allowlist WHERE cidr = $1::text::cidr",
            cidr,
        )
        .execute(conn)
        .await?;
        Ok(removed.rows_affected() == 1)
    }
}
