//! Argon2id parameter validation, PHC hashing, and constant-time verification
//! (decision `2026-12-09-m5-dependencies`, M5 Tasks F0b and A1).
//! Human review: auth.

use argon2::password_hash::{
    Error as PhcError, PasswordHash as ParsedPhc, PasswordHasher as _, PasswordVerifier as _,
    SaltString,
};
use argon2::{Algorithm, Argon2, Params, Version};
use liberty_core::AuthLimits;
use zeroize::Zeroize as _;

use super::{Password, PasswordError, PasswordHash, Verified};

/// Random salt length for newly hashed passwords (128 bits, PHC standard).
const SALT_BYTES: usize = 16;

/// Validates `limits`' Argon2id cost parameters (`argon2_m_kib`, `argon2_t`,
/// `argon2_p`) against the OWASP minimums ([`AuthLimits::MIN_ARGON2_M_KIB`],
/// [`AuthLimits::MIN_ARGON2_T`], [`AuthLimits::MIN_ARGON2_P`]) and builds
/// [`argon2::Params`].
pub fn validate_params(limits: &AuthLimits) -> Result<Params, PasswordError> {
    if limits.argon2_m_kib < AuthLimits::MIN_ARGON2_M_KIB {
        return Err(PasswordError::InvalidParams(format!(
            "argon2_m_kib ({}) is below OWASP minimum {}",
            limits.argon2_m_kib,
            AuthLimits::MIN_ARGON2_M_KIB,
        )));
    }
    if limits.argon2_t < AuthLimits::MIN_ARGON2_T {
        return Err(PasswordError::InvalidParams(format!(
            "argon2_t ({}) is below OWASP minimum {}",
            limits.argon2_t,
            AuthLimits::MIN_ARGON2_T,
        )));
    }
    if limits.argon2_p < AuthLimits::MIN_ARGON2_P {
        return Err(PasswordError::InvalidParams(format!(
            "argon2_p ({}) is below OWASP minimum {}",
            limits.argon2_p,
            AuthLimits::MIN_ARGON2_P,
        )));
    }
    Params::new(limits.argon2_m_kib, limits.argon2_t, limits.argon2_p, None)
        .map_err(|error| PasswordError::InvalidParams(error.to_string()))
}

/// Hashes `password` with Argon2id v0x13 and a fresh 128-bit OS-CSPRNG salt
/// using `limits`, returning a PHC-encoded [`PasswordHash`].
///
/// CPU- and memory-intensive: call from a blocking thread (or through
/// [`PasswordVerifier::hash`](super::PasswordVerifier::hash)) in async code.
pub fn hash_password(
    password: &Password,
    limits: &AuthLimits,
) -> Result<PasswordHash, PasswordError> {
    let params = validate_params(limits)?;
    let mut salt_bytes: [u8; SALT_BYTES] = rand::random();
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|error| PasswordError::HashFailed(error.to_string()));
    salt_bytes.zeroize();
    let salt = salt?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let phc = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|error| PasswordError::HashFailed(error.to_string()))?
        .to_string();
    PasswordHash::new(phc)
}

/// Verifies `password` against `hash` in constant time and compares the
/// stored hash's algorithm, version, and cost parameters against `limits`.
///
/// Returns [`Verified::Match`] when the password matches with current
/// parameters, [`Verified::MatchNeedsRehash`] when the password matches but
/// the hash's algorithm, version or cost parameters differ from `limits`, and
/// [`Verified::Mismatch`] on a wrong password. Malformed PHC strings return
/// [`PasswordError::InvalidHash`].
pub fn verify_password(
    password: &Password,
    hash: &PasswordHash,
    limits: &AuthLimits,
) -> Result<Verified, PasswordError> {
    let target = validate_params(limits)?;
    let parsed = ParsedPhc::new(hash.as_str())
        .map_err(|error| PasswordError::InvalidHash(error.to_string()))?;
    match Argon2::default().verify_password(password.as_bytes(), &parsed) {
        Ok(()) => {
            if hash_matches_policy(&parsed, &target)? {
                Ok(Verified::Match)
            } else {
                Ok(Verified::MatchNeedsRehash)
            }
        }
        Err(PhcError::Password) => Ok(Verified::Mismatch),
        Err(other) => Err(PasswordError::InvalidHash(other.to_string())),
    }
}

/// Whether `parsed` already uses Argon2id v0x13 with `target`'s exact
/// memory, time, parallelism, output digest length, and at least 128-bit salt.
fn hash_matches_policy(parsed: &ParsedPhc<'_>, target: &Params) -> Result<bool, PasswordError> {
    if parsed.algorithm != Algorithm::Argon2id.ident() {
        return Ok(false);
    }
    if parsed.version != Some(u32::from(Version::V0x13)) {
        return Ok(false);
    }
    let expected_len = target.output_len().unwrap_or(Params::DEFAULT_OUTPUT_LEN);
    if parsed.hash.is_none_or(|h| h.len() != expected_len) {
        return Ok(false);
    }
    let Some(salt) = parsed.salt else {
        return Ok(false);
    };
    let mut salt_buf = [0_u8; 64];
    let salt_len = salt
        .decode_b64(&mut salt_buf)
        .map_err(|error| PasswordError::InvalidHash(error.to_string()))?
        .len();
    salt_buf.zeroize();
    if salt_len < SALT_BYTES {
        return Ok(false);
    }
    let stored =
        Params::try_from(parsed).map_err(|error| PasswordError::InvalidHash(error.to_string()))?;
    Ok(stored.m_cost() == target.m_cost()
        && stored.t_cost() == target.t_cost()
        && stored.p_cost() == target.p_cost())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_auth_limits_build_valid_owasp_argon2_params() {
        let params = validate_params(&AuthLimits::DEFAULT).unwrap();
        assert_eq!(params.m_cost(), 19_456);
        assert_eq!(params.t_cost(), 2);
        assert_eq!(params.p_cost(), 1);
    }

    #[test]
    fn below_owasp_minimum_and_zero_argon2_limits_are_rejected() {
        for (m_kib, t, p) in [
            (0, 2, 1),
            (8, 2, 1),
            (19_456, 0, 1),
            (19_456, 1, 1),
            (19_456, 2, 0),
        ] {
            let bad = AuthLimits {
                argon2_m_kib: m_kib,
                argon2_t: t,
                argon2_p: p,
                ..AuthLimits::DEFAULT
            };
            assert!(
                matches!(validate_params(&bad), Err(PasswordError::InvalidParams(_))),
                "({m_kib}, {t}, {p}) must be rejected"
            );
        }
    }

    #[test]
    fn hash_and_verify_validate_params_and_reject_corrupt_phc() {
        let pw = Password::new("passphrase").unwrap();
        let bad = AuthLimits {
            argon2_t: 0,
            ..AuthLimits::DEFAULT
        };
        assert!(matches!(
            hash_password(&pw, &bad),
            Err(PasswordError::InvalidParams(_))
        ));
        let corrupt = PasswordHash::new("not-a-phc-string").unwrap();
        assert!(matches!(
            verify_password(&pw, &corrupt, &bad),
            Err(PasswordError::InvalidParams(_))
        ));
        assert!(matches!(
            verify_password(&pw, &corrupt, &AuthLimits::DEFAULT),
            Err(PasswordError::InvalidHash(_))
        ));
    }

    #[test]
    fn legacy_argon2i_hash_verifies_as_needs_rehash() {
        let pw = Password::new("legacy-secret").unwrap();
        let salt = SaltString::encode_b64(&[7_u8; 16]).unwrap();
        let legacy_params = Params::new(19_456, 2, 1, None).unwrap();
        let phc = Argon2::new(Algorithm::Argon2i, Version::V0x13, legacy_params)
            .hash_password(pw.as_bytes(), &salt)
            .unwrap()
            .to_string();
        let hash = PasswordHash::new(phc).unwrap();
        assert_eq!(
            verify_password(&pw, &hash, &AuthLimits::DEFAULT).unwrap(),
            Verified::MatchNeedsRehash
        );
    }

    #[test]
    fn short_output_or_short_salt_verifies_as_needs_rehash() {
        let pw = Password::new("migrated-secret").unwrap();

        // Short 16-byte output digest (below default 32 bytes) must trigger rehash.
        let full_salt = SaltString::encode_b64(&[9_u8; 16]).unwrap();
        let short_out_params = Params::new(19_456, 2, 1, Some(16)).unwrap();
        let short_out_phc = Argon2::new(Algorithm::Argon2id, Version::V0x13, short_out_params)
            .hash_password(pw.as_bytes(), &full_salt)
            .unwrap()
            .to_string();
        assert_eq!(
            verify_password(
                &pw,
                &PasswordHash::new(short_out_phc).unwrap(),
                &AuthLimits::DEFAULT
            )
            .unwrap(),
            Verified::MatchNeedsRehash
        );

        // Short 8-byte salt (below 16-byte minimum) must also trigger rehash.
        let short_salt = SaltString::encode_b64(&[5_u8; 8]).unwrap();
        let default_params = Params::new(19_456, 2, 1, None).unwrap();
        let short_salt_phc = Argon2::new(Algorithm::Argon2id, Version::V0x13, default_params)
            .hash_password(pw.as_bytes(), &short_salt)
            .unwrap()
            .to_string();
        assert_eq!(
            verify_password(
                &pw,
                &PasswordHash::new(short_salt_phc).unwrap(),
                &AuthLimits::DEFAULT
            )
            .unwrap(),
            Verified::MatchNeedsRehash
        );
    }
}
