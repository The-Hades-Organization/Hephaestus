use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectView {
    Allow,
    Deny,
}

/// Who the grant applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GrantSubject {
    /// An actor by its full id (`cli:alice`).
    User {
        id: String,
    },
    Role {
        id: String,
    },
    Any,
}

/// Where the grant is anchored: `global`, or a kind (`app`) with or without an id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantTarget {
    pub kind: String,
    #[serde(default)]
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantView {
    pub id: String,
    pub subject: GrantSubject,
    pub permission: String,
    pub target: GrantTarget,
    pub effect: EffectView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleAssignmentView {
    pub subject: String,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantList {
    pub grants: Vec<GrantView>,
    pub assignments: Vec<RoleAssignmentView>,
}

/// Grant or role change. Every change goes through Strig's governance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum GrantChange {
    AddGrant {
        #[serde(deserialize_with = "ClosedGrant::deserialize")]
        grant: GrantView,
    },
    RemoveGrant {
        id: String,
    },
    AssignRole {
        subject: String,
        role: String,
    },
    RevokeRole {
        subject: String,
        role: String,
    },
}

/// [`GrantView`] in a request. The type itself stays open, because it is also part of an answer, where a client accepts
/// the fields of a newer version.
#[derive(Deserialize)]
#[serde(remote = "GrantView", deny_unknown_fields)]
struct ClosedGrant {
    id: String,
    #[serde(with = "ClosedSubject")]
    subject: GrantSubject,
    permission: String,
    #[serde(with = "ClosedTarget")]
    target: GrantTarget,
    effect: EffectView,
}

#[derive(Deserialize)]
#[serde(
    remote = "GrantSubject",
    tag = "kind",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum ClosedSubject {
    User {
        id: String,
    },
    Role {
        id: String,
    },
    /// With braces: serde does not look at the other fields of a unit variant.
    Any {},
}

#[derive(Deserialize)]
#[serde(remote = "GrantTarget", deny_unknown_fields)]
struct ClosedTarget {
    kind: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhoAmI {
    pub actor: String,
    pub interface: String,
    pub roles: Vec<String>,
}
