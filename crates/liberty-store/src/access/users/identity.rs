//! Exact external identity bindings (migration 0107). Human review: account
//! ownership, disable races and explicit provisioning. No token handling here.

use liberty_core::UserId;
use url::Url;

use super::{AccessError, StoreError, Users, decode, is_unique_violation};

/// An exact issuer/subject key. Construction validates syntax only. A caller
/// must verify the provider's proof before resolving the associated account.
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalIdentity {
    issuer: String,
    subject: String,
}

/// Invalid external identity input. No claim data is included in diagnostics.
#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
pub enum IdentityError {
    /// Issuers must use an exact, bounded HTTPS URL.
    #[error(
        "use a canonical HTTPS issuer URL (up to 1024 bytes) without credentials, query or fragment"
    )]
    Issuer,
    /// Subjects are opaque, case-sensitive `OpenID` Connect identifiers.
    #[error("use a subject of 1–255 printable ASCII characters without surrounding spaces")]
    Subject,
}

impl From<url::ParseError> for IdentityError {
    fn from(_: url::ParseError) -> Self {
        Self::Issuer
    }
}

impl ExternalIdentity {
    /// Borrow the validated key for access queries without exposing a constructor.
    pub(in crate::access) fn parts(&self) -> (&str, &str) {
        (&self.issuer, &self.subject)
    }

    /// Keep a host-only issuer with or without its root slash distinct.
    /// Reject changes made by URL parsing instead of normalizing a claim.
    pub fn validate_issuer(issuer: &str) -> Result<(), IdentityError> {
        if issuer.len() > 1024 {
            return Err(IdentityError::Issuer);
        }
        let url = Url::parse(issuer)?;
        let bare = url.path() == "/" && url.as_str().strip_suffix('/') == Some(issuer);
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !(bare || url.as_str() == issuer)
        {
            return Err(IdentityError::Issuer);
        }
        Ok(())
    }

    /// Validate the exact issuer and subject without consulting e-mail or profile data.
    pub fn new(issuer: &str, subject: &str) -> Result<Self, IdentityError> {
        Self::validate_issuer(issuer)?;
        if !(1..=255).contains(&subject.len())
            || subject.trim() != subject
            || !subject.bytes().all(|b| matches!(b, b' '..=b'~'))
        {
            return Err(IdentityError::Subject);
        }
        Ok(Self {
            issuer: issuer.to_owned(),
            subject: subject.to_owned(),
        })
    }
}

impl Users<'_> {
    /// Read only the active user id for a verified external identity.
    /// Neither a missing link nor a disabled user authenticates.
    pub async fn active_by_identity(
        &self,
        identity: &ExternalIdentity,
    ) -> Result<Option<UserId>, StoreError> {
        let row = sqlx::query_scalar!(
            "SELECT u.user_id FROM public.user_identities i
             JOIN public.users u USING (user_id)
             WHERE i.issuer = $1 AND i.subject = $2 AND u.disabled_at IS NULL",
            identity.issuer,
            identity.subject,
        )
        .fetch_optional(self.pool)
        .await?;
        row.map(|id| decode("users.user_id", id)).transpose()
    }

    /// Link an existing active user. Locking the account serializes against
    /// disable. The two unique indexes arbitrate simultaneous assignments.
    /// Only a repeat of the exact same triple succeeds without unlinking.
    pub async fn link_identity(
        &self,
        user: &UserId,
        identity: &ExternalIdentity,
    ) -> Result<(), AccessError> {
        let result = sqlx::query!(
            r#"WITH active AS (
                 SELECT user_id FROM public.users
                 WHERE user_id = $1 AND disabled_at IS NULL FOR UPDATE
               ), linked AS (
                 INSERT INTO public.user_identities AS i (user_id, issuer, subject)
                 SELECT user_id, $2, $3 FROM active
                 ON CONFLICT (user_id, issuer) DO UPDATE SET subject = i.subject
                   WHERE i.subject = EXCLUDED.subject
                 RETURNING user_id
               )
               SELECT EXISTS(SELECT FROM active) AS "active!",
                      EXISTS(SELECT FROM linked) AS "linked!""#,
            user.as_str(),
            identity.issuer,
            identity.subject,
        )
        .fetch_one(self.pool)
        .await;
        match result {
            Err(error) if is_unique_violation(&error) => Err(AccessError::IdentityConflict),
            Err(error) => Err(error.into()),
            Ok(row) if !row.active => Err(AccessError::UserNotFound(user.clone())),
            Ok(row) if !row.linked => Err(AccessError::IdentityConflict),
            Ok(_) => Ok(()),
        }
    }

    /// Remove only the specified binding, including on disabled accounts.
    /// Existing local sessions have their own revocation lifecycle.
    pub async fn unlink_identity(
        &self,
        user: &UserId,
        identity: &ExternalIdentity,
    ) -> Result<(), AccessError> {
        let removed = sqlx::query!(
            "DELETE FROM public.user_identities
             WHERE user_id = $1 AND issuer = $2 AND subject = $3",
            user.as_str(),
            identity.issuer,
            identity.subject,
        )
        .execute(self.pool)
        .await?;
        if removed.rows_affected() == 0 {
            return Err(AccessError::IdentityNotFound);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_https_issuers_only() {
        for invalid in [
            "http://id.example",
            "https://id.example?query",
            "https://id.example#fragment",
            "https://user@id.example",
            "https://id.example/a/../b",
            "https://ID.example",
            "https://id.example:443",
            " https://id.example",
        ] {
            assert_eq!(
                ExternalIdentity::validate_issuer(invalid),
                Err(IdentityError::Issuer)
            );
        }
        for issuer in [
            "https://id.example",
            "https://id.example/",
            "https://id.example:444/path",
        ] {
            ExternalIdentity::validate_issuer(issuer).unwrap();
        }
    }

    #[test]
    fn bounded_opaque_subjects() {
        let issuer = "https://id.example";
        for subject in [
            "",
            " subject",
            "subject ",
            "é",
            "a\0b",
            "a\nb",
            &"a".repeat(256),
        ] {
            assert!(matches!(
                ExternalIdentity::new(issuer, subject),
                Err(IdentityError::Subject)
            ));
        }
        ExternalIdentity::new(issuer, &"a".repeat(255)).unwrap();
    }
}
