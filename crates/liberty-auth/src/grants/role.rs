//! Role definitions, validated role names, permission sets and grant specs. Human review: grants.

use std::fmt;
use std::str::FromStr;

use liberty_core::UnknownPermission;
use liberty_store::{AddonProfile, StoredGrant, StoredRole};

use super::Permission;
use super::builtin::addon_grants_for_role;

/// Maximum byte length of a role name (`public.roles.role_name`, a B-tree
/// primary key column, well below PostgreSQL's 2,704-byte index entry cap).
pub const MAX_ROLE_NAME_BYTES: usize = 64;

/// Why a candidate role name was rejected by [`RoleName::new`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RoleNameError {
    /// The role name was empty.
    #[error("role name must not be empty")]
    Empty,
    /// The role name exceeded [`MAX_ROLE_NAME_BYTES`].
    #[error("role name is {len} bytes long; at most {max} bytes are allowed")]
    TooLong {
        /// Actual byte length.
        len: usize,
        /// Maximum allowed byte length.
        max: usize,
    },
    /// The role name contained characters outside `[A-Za-z0-9_-]`.
    #[error("role name {0:?} must contain only ASCII letters, digits, '-' or '_'")]
    InvalidCharacters(String),
}

/// A validated role name (`public.roles.role_name`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RoleName(String);

impl RoleName {
    /// Validates and wraps a role name: non-empty, at most
    /// [`MAX_ROLE_NAME_BYTES`] bytes, and composed solely of ASCII letters,
    /// digits, `-` or `_` (no whitespace, control characters or `.`).
    pub fn new(name: impl Into<String>) -> Result<Self, RoleNameError> {
        let name = name.into();
        if name.is_empty() {
            return Err(RoleNameError::Empty);
        }
        if name.len() > MAX_ROLE_NAME_BYTES {
            return Err(RoleNameError::TooLong {
                len: name.len(),
                max: MAX_ROLE_NAME_BYTES,
            });
        }
        if !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err(RoleNameError::InvalidCharacters(name));
        }
        Ok(Self(name))
    }

    /// Constructs a validated built-in role name from a compile-time constant.
    pub(crate) fn from_builtin_static(name: &'static str) -> Self {
        Self(name.to_owned())
    }

    /// The role name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RoleName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for RoleName {
    type Err = RoleNameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

/// A compact set of document [`Permission`]s attached to one [`GrantSpec`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PermissionSet(u8);

impl PermissionSet {
    /// The empty permission set.
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Every document permission ([`Permission::ALL`]).
    pub const fn all() -> Self {
        Self(0b0001_1111)
    }

    /// Builds a set from a slice of permissions.
    pub fn from_slice(permissions: &[Permission]) -> Self {
        let mut set = Self::empty();
        for &permission in permissions {
            set.insert(permission);
        }
        set
    }

    /// Parses wire permission names (e.g. `["read", "editHistory"]`) into a set.
    pub fn from_names(names: &[String]) -> Result<Self, GrantError> {
        let mut set = Self::empty();
        for name in names {
            set.insert(name.parse()?);
        }
        Ok(set)
    }

    /// Adds `permission` to the set.
    pub fn insert(&mut self, permission: Permission) {
        self.0 |= Self::bit(permission);
    }

    /// Whether `permission` is in the set.
    pub const fn contains(self, permission: Permission) -> bool {
        (self.0 & Self::bit(permission)) != 0
    }

    /// Whether the set holds no permissions.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Iterates the contained permissions in Sanity's wire order
    /// ([`Permission::ALL`]).
    pub fn iter(self) -> impl Iterator<Item = Permission> {
        Permission::ALL
            .iter()
            .copied()
            .filter(move |&permission| self.contains(permission))
    }

    const fn bit(permission: Permission) -> u8 {
        match permission {
            Permission::Read => 1 << 0,
            Permission::Create => 1 << 1,
            Permission::Update => 1 << 2,
            Permission::History => 1 << 3,
            Permission::EditHistory => 1 << 4,
        }
    }
}

/// One declarative grant rule: a GROQ filter expression and the permissions
/// it grants on matching documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSpec {
    /// GROQ boolean filter expression (e.g. `_id in path("**")`).
    pub filter: String,
    /// Permissions allowed on documents matching `filter`.
    pub permissions: PermissionSet,
}

impl GrantSpec {
    /// Converts a decoded store grant row into a typed [`GrantSpec`].
    pub fn from_stored(stored: &StoredGrant) -> Result<Self, GrantError> {
        Ok(Self {
            filter: stored.filter.clone(),
            permissions: PermissionSet::from_names(&stored.permissions)?,
        })
    }

    /// Converts this grant spec into a store-serializable [`StoredGrant`].
    pub fn to_stored(&self) -> StoredGrant {
        StoredGrant {
            filter: self.filter.clone(),
            permissions: self
                .permissions
                .iter()
                .map(|permission| permission.as_str().to_owned())
                .collect(),
        }
    }
}

/// A role's name, human-readable title, and declarative grant rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleDefinition {
    /// Role identifier (`roles.role_name`).
    pub name: RoleName,
    /// Human-readable title (`roles.title`).
    pub title: String,
    /// Grant rules belonging to this role.
    pub grants: Vec<GrantSpec>,
}

impl RoleDefinition {
    /// Converts a [`StoredRole`] read from `public.roles` into a validated
    /// [`RoleDefinition`].
    pub fn from_stored(stored: &StoredRole) -> Result<Self, GrantError> {
        let name = RoleName::new(&stored.name)?;
        let grants = stored
            .grants
            .iter()
            .map(GrantSpec::from_stored)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            name,
            title: stored.title.clone(),
            grants,
        })
    }

    /// Returns a copy of this role definition with any additional grants
    /// layered for `profile` (e.g. `viewer` comment creation/updates on a
    /// [`AddonProfile::Comments`] dataset).
    #[must_use]
    pub fn with_addon(&self, profile: AddonProfile) -> Self {
        let mut grants = self.grants.clone();
        grants.extend(addon_grants_for_role(self.name.as_str(), profile));
        Self {
            name: self.name.clone(),
            title: self.title.clone(),
            grants,
        }
    }

    /// Converts all grant specs into [`StoredGrant`] rows for persistence.
    pub fn to_stored_grants(&self) -> Vec<StoredGrant> {
        self.grants.iter().map(GrantSpec::to_stored).collect()
    }
}

/// Why parsing, looking up, compiling or evaluating a role's grants failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GrantError {
    /// A role name failed validation.
    #[error("invalid role name: {0}")]
    InvalidRoleName(#[from] RoleNameError),
    /// No built-in role exists with that name.
    #[error("unknown built-in role {0:?}")]
    UnknownBuiltinRole(String),
    /// A grant listed an unknown permission name.
    #[error("unknown permission {:?}", .0.0)]
    UnknownPermission(#[from] UnknownPermission),
    /// A grant's GROQ filter failed to parse, validate or lower.
    #[error("invalid grant filter {filter:?}: {reason}")]
    InvalidFilter {
        /// The rejected GROQ filter text.
        filter: String,
        /// Why compilation rejected it.
        reason: String,
    },
    /// Evaluating a compiled grant filter failed.
    #[error("grant filter {filter:?} evaluation failed: {reason}")]
    Evaluate {
        /// The grant filter text.
        filter: String,
        /// Why evaluation failed.
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_name_enforces_bounds_and_charset() {
        assert_eq!(RoleName::new(""), Err(RoleNameError::Empty));
        let max_valid = "a".repeat(MAX_ROLE_NAME_BYTES);
        assert_eq!(
            RoleName::new(max_valid.clone()).unwrap().as_str(),
            max_valid
        );
        let too_long = "a".repeat(MAX_ROLE_NAME_BYTES + 1);
        assert_eq!(
            RoleName::new(too_long),
            Err(RoleNameError::TooLong {
                len: MAX_ROLE_NAME_BYTES + 1,
                max: MAX_ROLE_NAME_BYTES,
            })
        );
        for bad in [
            "has space",
            "has.dot",
            "ctrl\nchar",
            "tab\there",
            "café",
            "a/b",
        ] {
            assert_eq!(
                RoleName::new(bad),
                Err(RoleNameError::InvalidCharacters(bad.to_owned())),
                "{bad:?}"
            );
        }
        assert_eq!(
            "content_reviewer-1".parse::<RoleName>().unwrap().as_str(),
            "content_reviewer-1"
        );
    }

    #[test]
    fn permission_set_round_trips_in_wire_order() {
        let set = PermissionSet::from_slice(&[Permission::Update, Permission::Read]);
        assert!(set.contains(Permission::Read));
        assert!(set.contains(Permission::Update));
        assert!(!set.contains(Permission::Create));
        let listed: Vec<_> = set.iter().collect();
        assert_eq!(listed, [Permission::Read, Permission::Update]);
        assert_eq!(PermissionSet::all().iter().count(), Permission::ALL.len());
        assert!(PermissionSet::empty().is_empty());
    }
}
