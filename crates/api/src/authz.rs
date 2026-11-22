use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectView {
    Allow,
    Deny,
}

/// A quem o grant vale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GrantSubject {
    /// Um ator pelo id completo (`cli:alice`).
    User {
        id: String,
    },
    Role {
        id: String,
    },
    Any,
}

/// Onde o grant se ancora: `global`, ou um tipo (`app`) com ou sem id.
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

/// Mudança de grant ou de papel. Toda mudança passa pela governança do Themis.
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
