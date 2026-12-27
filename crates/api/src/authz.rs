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
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum GrantChange {
    AddGrant { grant: GrantView },
    RemoveGrant { id: String },
    AssignRole { subject: String, role: String },
    RevokeRole { subject: String, role: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhoAmI {
    pub actor: String,
    pub interface: String,
    pub roles: Vec<String>,
}
