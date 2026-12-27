//! Hephaestus authorization through Strig: catalog, roles, grants and governance.
//!
//! The access decision always comes from Strig's `Engine`, evaluated before the resource is loaded. Grants
//! and roles change only through Strig's `Governance` (`docs/decisions.md`). Every change goes to the single
//! trail (`audit`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use hephaestus_api::tr;
use hephaestus_api::{
    EffectView, GrantChange, GrantList, GrantSubject, GrantTarget, GrantView, RoleAssignmentView,
};
use rusqlite::params;
use strig::{
    Attributes, AuditOutcome, Auditor, Catalog, CatalogConformance, Context, Decision, Effect,
    Engine, Explanation, Governance, Grant, Invariant, MostSpecific, Mutation, NoLockout,
    PermissionDef, Proposal, Reason, Request, RequirePermission, Resource, RoleAssignment,
    RoleChange, RoleGraph, Subject, SubjectMatcher, TargetSelector, Violation,
};

use crate::Clock;
use crate::actor::{Actor, Caller};
use crate::audit::unscoped_role;
use crate::error::CoreError;
use crate::store::Db;

pub const PERM_APP_READ: &str = "app.read";
pub const PERM_APP_MANAGE: &str = "app.manage";
pub const PERM_APP_SCALE: &str = "app.scale";
pub const PERM_APP_LIMITS: &str = "app.limits";
pub const PERM_APP_DEPLOY: &str = "app.deploy";
pub const PERM_APP_ENV: &str = "app.env";
pub const PERM_APP_LOGS: &str = "app.logs";
pub const PERM_APP_CREATE: &str = "app.create";
pub const PERM_AUDIT_READ: &str = "audit.read";
pub const PERM_AUDIT_VERIFY: &str = "audit.verify";
pub const PERM_SYSTEM_READ: &str = "system.read";
pub const PERM_GRANTS_READ: &str = "system.grants.read";
pub const PERM_GRANTS_MANAGE: &str = "system.grants.manage";

pub const ROLE_ADMIN: &str = "admin";
pub const ROLE_OPERATOR: &str = "operator";
pub const ROLE_READER: &str = "reader";
pub const ROLES: [&str; 3] = [ROLE_ADMIN, ROLE_OPERATOR, ROLE_READER];

/// Names that the roles had up to 0.2, still accepted as input. The store renames the saved ones
/// (migration 18); the audit trail keeps the names of its time.
const FORMER_ROLES: [(&str, &str); 2] = [("operador", ROLE_OPERATOR), ("leitor", ROLE_READER)];

/// The current name of a role given by its current or former name.
fn role_named(name: &str) -> Result<&'static str, CoreError> {
    let former = FORMER_ROLES.iter().find(|(old, _)| *old == name);
    former
        .map(|(_, current)| *current)
        .or_else(|| ROLES.into_iter().find(|role| *role == name))
        .ok_or_else(|| CoreError::invalid(tr("unknown role", "papel desconhecido")))
}

/// The current id of an initial grant given by the id it had up to 0.2 (`seed-leitor-app.read`).
fn renamed_seed(id: &str) -> Option<String> {
    let rest = id.strip_prefix("seed-")?;
    FORMER_ROLES.iter().find_map(|(old, current)| {
        let permission = rest.strip_prefix(old)?.strip_prefix('-')?;
        Some(format!("seed-{current}-{permission}"))
    })
}

/// Who starts as `admin` on the first startup: the local root, identified by `SO_PEERCRED`.
pub const BOOTSTRAP_ADMIN: &str = "cli:root";

const KIND_APP: &str = "app";
const KIND_AUDIT: &str = "audit";
const KIND_SYSTEM: &str = "system";
const AUDIT_LOG_ID: &str = "log";
const SYSTEM_ID: &str = "hephaestus";
const META_BOOTSTRAPPED: &str = "bootstrapped";
/// Revision of the seed grants already stored. An installation older than this key is at revision 1.
const META_SEED_REVISION: &str = "seed_revision";
/// Current revision of the seed grants; `SEEDS` says what each revision added.
pub const SEED_REVISION: u32 = 4;
const GRANT_ID_MAX: usize = 64;

pub fn app_resource(name: &str) -> Resource {
    Resource::new(KIND_APP, name)
}

pub fn global_resource() -> Resource {
    Resource::global()
}

pub fn audit_resource() -> Resource {
    Resource::new(KIND_AUDIT, AUDIT_LOG_ID)
}

pub fn system_resource() -> Resource {
    Resource::new(KIND_SYSTEM, SYSTEM_ID)
}

/// Permission catalog, validated at startup.
pub fn catalog() -> Result<Catalog, CoreError> {
    let app = |key: &str| PermissionDef::new(key).targets([KIND_APP]);
    Catalog::builder()
        .target_kinds([KIND_APP, KIND_AUDIT, KIND_SYSTEM])
        .permission(app(PERM_APP_MANAGE))
        .permission(app(PERM_APP_READ).implied_by([PERM_APP_MANAGE]))
        .permission(app(PERM_APP_SCALE))
        .permission(app(PERM_APP_LIMITS))
        .permission(app(PERM_APP_DEPLOY))
        .permission(app(PERM_APP_ENV))
        .permission(app(PERM_APP_LOGS))
        .permission(PermissionDef::new(PERM_APP_CREATE).targets([KIND_SYSTEM]))
        .permission(PermissionDef::new(PERM_AUDIT_READ).targets([KIND_AUDIT]))
        .permission(PermissionDef::new(PERM_AUDIT_VERIFY).targets([KIND_AUDIT]))
        .permission(PermissionDef::new(PERM_SYSTEM_READ).targets([KIND_SYSTEM]))
        .permission(PermissionDef::new(PERM_GRANTS_READ).targets([KIND_SYSTEM]))
        .permission(PermissionDef::new(PERM_GRANTS_MANAGE).targets([KIND_SYSTEM]))
        .build()
        .map_err(|errors| {
            CoreError::Internal(tr!(
                "invalid permission catalog: {errors}",
                "catálogo de permissões inválido: {errors}"
            ))
        })
}

fn role_graph() -> Result<RoleGraph, CoreError> {
    RoleGraph::builder()
        .inherit(ROLE_OPERATOR, ROLE_READER)
        .inherit(ROLE_ADMIN, ROLE_OPERATOR)
        .build()
        .map_err(|error| {
            CoreError::Internal(tr!(
                "invalid role graph: {error}",
                "grafo de papéis inválido: {error}"
            ))
        })
}

pub fn build_engine() -> Result<Engine, CoreError> {
    Engine::builder(catalog()?)
        .roles(role_graph()?)
        // The default in Strig 1.0 is `DenyOverrides`; here the grant closest to the resource decides.
        .strategy(MostSpecific)
        .build()
        .map_err(|error| {
            CoreError::Internal(tr!(
                "invalid authorization engine: {error}",
                "motor de autorização inválido: {error}"
            ))
        })
}

/// Replaces the result of an engine decision with that of one of Hephaestus's own rules (`name`), so that the
/// trail records who decided. Only `effect` and `reason` count: the engine's grants had no weight.
pub(crate) fn override_decision(mut base: Decision, effect: Effect, name: &str) -> Decision {
    base.effect = effect;
    base.reason = Reason::Override {
        name: name.to_string(),
    };
    base.matched.clear();
    base.warnings.clear();
    base
}

/// Seed grants with the revision in which each group appeared. Roles inherit: the operator has what the
/// reader has.
const SEEDS: [(u32, &str, &[&str]); 6] = [
    (1, ROLE_READER, &[PERM_APP_READ, PERM_AUDIT_READ]),
    (
        1,
        ROLE_OPERATOR,
        &[PERM_APP_MANAGE, PERM_APP_DEPLOY, PERM_APP_LOGS],
    ),
    (
        1,
        ROLE_ADMIN,
        &[
            PERM_APP_ENV,
            PERM_APP_CREATE,
            PERM_AUDIT_VERIFY,
            PERM_GRANTS_READ,
            PERM_GRANTS_MANAGE,
        ],
    ),
    (2, ROLE_READER, &[PERM_SYSTEM_READ]),
    (3, ROLE_OPERATOR, &[PERM_APP_SCALE]),
    (4, ROLE_ADMIN, &[PERM_APP_LIMITS]),
];

/// All seed grants, stored at bootstrap.
pub fn seed_grants() -> Vec<Grant> {
    seed_grants_after(0)
}

/// Only the grants created after the given revision: what an old installation does not have yet.
pub fn seed_grants_after(revision: u32) -> Vec<Grant> {
    let seeds = SEEDS.iter().filter(|(since, ..)| *since > revision);
    seeds
        .flat_map(|(_, role, permissions)| {
            permissions.iter().map(move |permission| {
                Grant::allow(
                    format!("seed-{role}-{permission}"),
                    SubjectMatcher::role(*role),
                    *permission,
                    TargetSelector::global(),
                )
            })
        })
        .collect()
}

/// Subject and grants loaded once per request (no query per item).
pub struct Access {
    engine: Arc<Engine>,
    subject: Subject,
    roles: Vec<String>,
    grants: Vec<Grant>,
}

impl Access {
    pub fn explain(&self, permission: &str, resource: &Resource) -> Explanation {
        let ctx = Context::new(&self.grants);
        self.engine
            .explain(&ctx, &Request::new(&self.subject, permission, resource))
    }

    pub fn allows(&self, permission: &str, resource: &Resource) -> bool {
        let ctx = Context::new(&self.grants);
        self.engine
            .check(&ctx, &Request::new(&self.subject, permission, resource))
    }

    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    /// Roles assigned directly to the actor.
    pub fn roles(&self) -> &[String] {
        &self.roles
    }
}

pub struct Authz {
    db: Db,
    engine: Arc<Engine>,
    auditor: Arc<Auditor>,
    clock: Clock,
    /// Serializes load, decide and store, so that two simultaneous changes do not lose one another.
    change_lock: Mutex<()>,
}

fn json_error(error: serde_json::Error) -> CoreError {
    CoreError::Internal(tr!(
        "unreadable grant in the database: {error}",
        "grant ilegível no banco: {error}"
    ))
}

fn now_ms(clock: &Clock) -> Result<i64, CoreError> {
    i64::try_from(clock()).map_err(|_| {
        CoreError::Internal(tr("clock out of range", "relógio fora da faixa").to_string())
    })
}

impl Authz {
    pub fn new(db: Db, auditor: Arc<Auditor>, clock: Clock) -> Result<Self, CoreError> {
        Ok(Self {
            db,
            engine: Arc::new(build_engine()?),
            auditor,
            clock,
            change_lock: Mutex::new(()),
        })
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Creates the seed grants and the local admin on the first startup. Later startups only grant, once, the
    /// grants created after the stored revision (old installation: revision 1).
    pub fn bootstrap(&self) -> Result<(), CoreError> {
        let _guard = self.lock_changes();
        let done = self.meta(META_BOOTSTRAPPED)?.is_some();
        if done {
            let stored = self
                .meta(META_SEED_REVISION)?
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(1);
            if stored < SEED_REVISION {
                self.apply_seeds(stored)?;
                self.set_meta(META_SEED_REVISION, &SEED_REVISION.to_string())?;
            }
            return Ok(());
        }
        self.apply_seeds(0)?;
        let system = Subject::user(Actor::System.to_string());
        let meta = Attributes::new();
        let change = unscoped_role(BOOTSTRAP_ADMIN, ROLE_ADMIN)?;
        self.record_role(&system, true, &change, AuditOutcome::Applied, &meta)?;
        self.insert_assignment(BOOTSTRAP_ADMIN, ROLE_ADMIN)?;
        self.set_meta(META_SEED_REVISION, &SEED_REVISION.to_string())?;
        self.set_meta(META_BOOTSTRAPPED, "1")
    }

    fn meta(&self, key: &str) -> Result<Option<String>, CoreError> {
        self.db.with(|conn| {
            Ok(rusqlite::OptionalExtension::optional(conn.query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            ))?)
        })
    }

    fn set_meta(&self, key: &str, value: &str) -> Result<(), CoreError> {
        self.db.with(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![key, value],
            )?;
            Ok(())
        })
    }

    /// Stores, through `Governance` with the `system` actor, the seed grants created after `after`.
    fn apply_seeds(&self, after: u32) -> Result<(), CoreError> {
        let system = Subject::user(Actor::System.to_string());
        let governance = Governance::new()
            .with(CatalogConformance)
            .audited(Arc::clone(&self.auditor));
        let meta = Attributes::new();
        for seed in seed_grants_after(after) {
            let current = self.load_grants()?;
            // An interrupted startup leaves some of the grants stored: a repeat skips those that already
            // exist.
            if current.iter().any(|grant| grant.id == seed.id) {
                continue;
            }
            let mutation = Mutation::Add(seed);
            match governance.apply_with(&self.engine, &system, &current, &mutation, None, &meta) {
                Ok(_) => self.persist(&mutation)?,
                Err(violations) => return Err(rejected(&violations)),
            }
        }
        Ok(())
    }

    /// Deletes the app's per-resource grants (`app:<name>`) one by one through `Governance` with the `system`
    /// actor, so that each removal is in the trail. A repeat does nothing, because no grant is left. Returns
    /// the removed ids.
    pub fn remove_app_grants(
        &self,
        app: &str,
        meta: &Attributes,
    ) -> Result<Vec<String>, CoreError> {
        let _guard = self.lock_changes();
        let system = Subject::user(Actor::System.to_string());
        let governance = Governance::new()
            .with(CatalogConformance)
            .audited(Arc::clone(&self.auditor));
        let mut removed = Vec::new();
        for grant in self.load_grants()? {
            if grant.target.kind != KIND_APP || grant.target.id.as_deref() != Some(app) {
                continue;
            }
            let mutation = Mutation::Remove {
                id: grant.id.clone(),
            };
            let current = self.load_grants()?;
            governance
                .apply_with(&self.engine, &system, &current, &mutation, None, meta)
                .map_err(|violations| rejected(&violations))?;
            self.persist(&mutation)?;
            removed.push(grant.id);
        }
        Ok(removed)
    }

    fn lock_changes(&self) -> std::sync::MutexGuard<'_, ()> {
        self.change_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Loads the actor's subject with its roles and all the grants, in two queries.
    pub fn access(&self, actor: &Actor) -> Result<Access, CoreError> {
        let id = actor.to_string();
        // The peer's role comes from the token and is fixed; SQLite has no row for `peer:`.
        let roles = match actor {
            Actor::Peer { role, .. } => vec![role.role_name().to_string()],
            _ => self.roles_of(&id)?,
        };
        let subject = roles.iter().fold(Subject::user(id), |subject, role| {
            subject.with_role(role.clone())
        });
        Ok(Access {
            engine: Arc::clone(&self.engine),
            subject,
            roles,
            grants: self.load_grants()?,
        })
    }

    fn roles_of(&self, subject: &str) -> Result<Vec<String>, CoreError> {
        self.db.with(|conn| {
            let mut statement =
                conn.prepare("SELECT role FROM role_assignments WHERE subject = ?1 ORDER BY role")?;
            let roles = statement
                .query_map(params![subject], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(roles)
        })
    }

    fn load_grants(&self) -> Result<Vec<Grant>, CoreError> {
        let texts = self.db.with(|conn| {
            let mut statement = conn.prepare("SELECT grant_json FROM grants ORDER BY rowid")?;
            let texts = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(texts)
        })?;
        texts
            .iter()
            .map(|text| serde_json::from_str(text).map_err(json_error))
            .collect()
    }

    fn all_assignments(&self) -> Result<Vec<(String, String)>, CoreError> {
        self.db.with(|conn| {
            let mut statement =
                conn.prepare("SELECT subject, role FROM role_assignments ORDER BY subject, role")?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    pub fn list(&self) -> Result<GrantList, CoreError> {
        let grants = self
            .load_grants()?
            .iter()
            .map(grant_view)
            .collect::<Result<Vec<_>, _>>()?;
        let assignments = self
            .all_assignments()?
            .into_iter()
            .map(|(subject, role)| RoleAssignmentView { subject, role })
            .collect();
        Ok(GrantList {
            grants,
            assignments,
        })
    }

    /// Applies a grant or role change, always through `Governance`.
    /// The route already checked that `caller` has `system.grants.manage`; the governance checks it again.
    pub fn change(
        &self,
        caller: &Caller,
        change: &GrantChange,
        meta: &Attributes,
    ) -> Result<(), CoreError> {
        let _guard = self.lock_changes();
        let access = self.access(&caller.actor)?;
        match change {
            GrantChange::AddGrant { grant } => {
                let mut grant = grant_from_view(grant)?;
                // Otherwise a script that repeats the old id would add a copy of the initial grant.
                if let Some(id) = renamed_seed(&grant.id) {
                    grant.id = id;
                }
                self.govern(&access, &Mutation::Add(grant), meta)
            }
            GrantChange::RemoveGrant { id } => {
                let exists = self.load_grants()?.iter().any(|grant| grant.id == *id);
                let id = renamed_seed(id)
                    .filter(|_| !exists)
                    .unwrap_or_else(|| id.clone());
                self.govern(&access, &Mutation::Remove { id }, meta)
            }
            GrantChange::AssignRole { subject, role } => {
                let mutation = self.role_mutation(subject, role, true)?;
                self.govern(&access, &mutation, meta)
            }
            GrantChange::RevokeRole { subject, role } => {
                let mutation = self.role_mutation(subject, role, false)?;
                self.govern(&access, &mutation, meta)
            }
            _ => Err(CoreError::invalid(tr(
                "unknown permission change",
                "mudança de permissão desconhecida",
            ))),
        }
    }

    /// Does the trail record any role change applied to `subject`? The trail is append-only, so it separates
    /// who never had a role from who had one and lost it.
    fn ever_had_a_role(&self, subject: &str) -> Result<bool, CoreError> {
        self.db.with(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM audit_log \
                 WHERE json_extract(record, '$.role.subject') = ?1 \
                   AND json_extract(record, '$.outcome') = 'applied')",
                params![subject],
                |row| row.get(0),
            )?)
        })
    }

    /// Gives `role` to `subject` through `Governance`, with the `system` actor (audited), only if the subject
    /// has no role and never had one: whoever had the last role revoked stays without access. Returns `true`
    /// when it assigned the role. The daemon uses it for the panel users created in the configuration file,
    /// who start without a role.
    pub fn ensure_first_role(&self, subject: &str, role: &str) -> Result<bool, CoreError> {
        let _guard = self.lock_changes();
        let mutation = self.role_mutation(subject, role, true)?;
        let id = Actor::parse(subject)?.to_string();
        if !self.roles_of(&id)?.is_empty() || self.ever_had_a_role(&id)? {
            return Ok(false);
        }
        let system = Subject::user(Actor::System.to_string());
        let current = self.load_grants()?;
        Governance::new()
            .with(CatalogConformance)
            .audited(Arc::clone(&self.auditor))
            .apply_with(
                &self.engine,
                &system,
                &current,
                &mutation,
                None,
                &Attributes::new(),
            )
            .map_err(|violations| rejected(&violations))?;
        self.persist(&mutation)?;
        Ok(true)
    }

    fn govern(
        &self,
        access: &Access,
        mutation: &Mutation,
        meta: &Attributes,
    ) -> Result<(), CoreError> {
        let current = self.load_grants()?;
        let governance = Governance::new()
            .with(CatalogConformance)
            .with(RequirePermission::new(
                PERM_GRANTS_MANAGE,
                system_resource(),
            ))
            .with(NoSelfRoleChange)
            .with(NoLockout::new(
                [PERM_GRANTS_MANAGE],
                self.members(&current)?,
                system_resource(),
            ))
            .audited(Arc::clone(&self.auditor));
        governance
            .apply_with(
                &self.engine,
                access.subject(),
                &current,
                mutation,
                None,
                meta,
            )
            .map_err(|violations| rejected(&violations))?;
        self.persist(mutation)
    }

    /// Every subject that the change can affect: those with an assigned role and those named in a grant.
    fn members(&self, grants: &[Grant]) -> Result<Vec<Subject>, CoreError> {
        let mut roles_by_subject: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (subject, role) in self.all_assignments()? {
            roles_by_subject.entry(subject).or_default().push(role);
        }
        for grant in grants {
            if let SubjectMatcher::User { id } = &grant.subject {
                roles_by_subject.entry(id.clone()).or_default();
            }
        }
        Ok(roles_by_subject
            .into_iter()
            .map(|(id, roles)| {
                roles
                    .into_iter()
                    .fold(Subject::user(id), Subject::with_role)
            })
            .collect())
    }

    fn persist(&self, mutation: &Mutation) -> Result<(), CoreError> {
        match mutation {
            Mutation::Add(grant) => {
                let json = serde_json::to_string(grant)?;
                let created = now_ms(&self.clock)?;
                self.db.with(|conn| {
                    conn.execute(
                        "INSERT INTO grants (id, grant_json, created_at_ms) VALUES (?1, ?2, ?3)",
                        params![grant.id, json, created],
                    )?;
                    Ok(())
                })
            }
            Mutation::Remove { id } => self.db.with(|conn| {
                conn.execute("DELETE FROM grants WHERE id = ?1", params![id])?;
                Ok(())
            }),
            Mutation::AssignRole { subject, role } => {
                self.insert_assignment(subject.id.as_deref().unwrap_or_default(), &role.role)
            }
            Mutation::RevokeRole { subject, role } => self.db.with(|conn| {
                conn.execute(
                    "DELETE FROM role_assignments WHERE subject = ?1 AND role = ?2",
                    params![subject.id.as_deref().unwrap_or_default(), role.role],
                )?;
                Ok(())
            }),
        }
    }

    fn insert_assignment(&self, subject: &str, role: &str) -> Result<(), CoreError> {
        self.db.with(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO role_assignments (subject, role) VALUES (?1, ?2)",
                params![subject, role],
            )?;
            Ok(())
        })
    }

    fn record_role(
        &self,
        actor: &Subject,
        assigned: bool,
        change: &RoleChange,
        outcome: AuditOutcome,
        meta: &Attributes,
    ) -> Result<(), CoreError> {
        self.auditor
            .role_change(actor, assigned, change, outcome, meta)
            .map(|_| ())
            .map_err(|error| {
                CoreError::Internal(tr!(
                    "could not audit the role change: {error}",
                    "falha ao auditar mudança de papel: {error}"
                ))
            })
    }

    /// Builds the role change: validates the target and the role and loads the target's current roles, which
    /// `Governance` checks (assigning a role twice or revoking a missing one is a violation).
    fn role_mutation(
        &self,
        subject: &str,
        role: &str,
        assign: bool,
    ) -> Result<Mutation, CoreError> {
        let role = role_named(role)?;
        let id = match Actor::parse(subject)? {
            Actor::System => {
                return Err(CoreError::invalid(tr(
                    "the system actor does not take a role",
                    "o ator system não recebe papel",
                )));
            }
            parsed => parsed.to_string(),
        };
        let current = self.roles_of(&id)?;
        if !assign && !current.iter().any(|assigned| assigned == role) {
            return Err(CoreError::NotFound);
        }
        let target = current
            .into_iter()
            .fold(Subject::user(id), Subject::with_role);
        let role = RoleAssignment::new(role);
        Ok(if assign {
            Mutation::AssignRole {
                subject: target,
                role,
            }
        } else {
            Mutation::RevokeRole {
                subject: target,
                role,
            }
        })
    }
}

/// Nobody assigns or revokes their own role. Strig's `NoSelfManagement` also refuses a grant change that
/// applies to the actor, and since `admin` inherits `operator` and `reader`, an admin could not change the
/// grants of those roles; so Hephaestus uses only the role part.
struct NoSelfRoleChange;

impl Invariant for NoSelfRoleChange {
    fn name(&self) -> &str {
        "no_self_role_change"
    }

    fn check(&self, _engine: &Engine, proposal: &Proposal<'_>) -> Result<(), Violation> {
        let target = match proposal.mutation {
            Mutation::AssignRole { subject, .. } | Mutation::RevokeRole { subject, .. } => subject,
            Mutation::Add(_) | Mutation::Remove { .. } => return Ok(()),
        };
        if target.id.is_some() && target.id == proposal.actor.id {
            Err(Violation::new(
                self.name(),
                tr(
                    "managing your own roles is not allowed",
                    "não é permitido gerenciar os próprios papéis",
                ),
            ))
        } else {
            Ok(())
        }
    }
}

fn rejected(violations: &[Violation]) -> CoreError {
    let text = violations
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    CoreError::GrantRejected(text)
}

fn grant_from_view(view: &GrantView) -> Result<Grant, CoreError> {
    let id_ok = !view.id.is_empty()
        && view.id.len() <= GRANT_ID_MAX
        && view
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !id_ok {
        return Err(CoreError::invalid(tr(
            "invalid grant id",
            "id de grant inválido",
        )));
    }
    let subject = match &view.subject {
        GrantSubject::User { id } => match Actor::parse(id)? {
            Actor::System => {
                return Err(CoreError::invalid(tr(
                    "the system actor does not take a grant",
                    "o ator system não recebe grant",
                )));
            }
            parsed => SubjectMatcher::user(parsed.to_string()),
        },
        GrantSubject::Role { id } => SubjectMatcher::role(role_named(id)?),
        GrantSubject::Any => SubjectMatcher::Any,
    };
    let target = match (view.target.kind.as_str(), &view.target.id) {
        (kind, None) if kind == strig::GLOBAL => TargetSelector::global(),
        (kind, _) if kind == strig::GLOBAL => {
            return Err(CoreError::invalid(tr(
                "a global target has no id",
                "alvo global não tem id",
            )));
        }
        (kind, None) => TargetSelector::kind(kind),
        (kind, Some(id)) => TargetSelector::exact(kind, id.clone()),
    };
    let effect = match view.effect {
        EffectView::Allow => Effect::Allow,
        EffectView::Deny => Effect::Deny,
    };
    Ok(Grant::new(
        view.id.clone(),
        effect,
        subject,
        view.permission.clone(),
        target,
    ))
}

fn grant_view(grant: &Grant) -> Result<GrantView, CoreError> {
    let subject = match &grant.subject {
        SubjectMatcher::User { id } => GrantSubject::User { id: id.clone() },
        SubjectMatcher::Role { id } => GrantSubject::Role { id: id.clone() },
        SubjectMatcher::Any => GrantSubject::Any,
        SubjectMatcher::Principal { .. } | SubjectMatcher::Relation { .. } => {
            return Err(CoreError::Internal(
                tr(
                    "grant with a subject that the API does not expose",
                    "grant com sujeito que a API não expõe",
                )
                .to_string(),
            ));
        }
    };
    Ok(GrantView {
        id: grant.id.clone(),
        subject,
        permission: grant.permission.clone(),
        target: GrantTarget {
            kind: grant.target.kind.clone(),
            id: grant.target.id.clone(),
        },
        effect: match grant.effect {
            Effect::Allow => EffectView::Allow,
            Effect::Deny => EffectView::Deny,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{new_auditor, verify};
    use crate::store::tests::{fixed_clock, memory_db};

    fn setup() -> Authz {
        let db = memory_db();
        let clock = fixed_clock();
        let auditor = Arc::new(new_auditor(&db, &clock).unwrap());
        let authz = Authz::new(db, auditor, clock).unwrap();
        authz.bootstrap().unwrap();
        authz
    }

    fn caller(actor: &str) -> Caller {
        Caller {
            actor: Actor::parse(actor).unwrap(),
            request_id: "req".to_string(),
        }
    }

    fn assign(authz: &Authz, subject: &str, role: &str) {
        authz
            .change(
                &caller(BOOTSTRAP_ADMIN),
                &GrantChange::AssignRole {
                    subject: subject.to_string(),
                    role: role.to_string(),
                },
                &Attributes::new(),
            )
            .unwrap();
    }

    fn can(authz: &Authz, actor: &str, permission: &str, resource: &Resource) -> bool {
        authz
            .access(&Actor::parse(actor).unwrap())
            .unwrap()
            .allows(permission, resource)
    }

    #[test]
    fn catalog_builds_and_every_seed_conforms_to_it() {
        let engine = build_engine().unwrap();
        for seed in seed_grants() {
            engine.validate_grant(&seed).unwrap();
        }
    }

    #[test]
    fn bootstrap_makes_root_admin_and_is_idempotent() {
        let authz = setup();
        authz.bootstrap().unwrap();
        let list = authz.list().unwrap();
        assert_eq!(list.grants.len(), seed_grants().len());
        assert_eq!(list.assignments.len(), 1);
        assert!(can(
            &authz,
            BOOTSTRAP_ADMIN,
            PERM_GRANTS_MANAGE,
            &system_resource()
        ));
        assert!(can(
            &authz,
            BOOTSTRAP_ADMIN,
            PERM_APP_ENV,
            &app_resource("loja")
        ));
    }

    #[test]
    fn reader_inherits_system_read_through_operator_and_admin() {
        let authz = setup();
        authz.bootstrap().unwrap();
        for (actor, role) in [("cli:leitora", ROLE_READER), ("cli:op", ROLE_OPERATOR)] {
            assign(&authz, actor, role);
            assert!(
                can(&authz, actor, PERM_SYSTEM_READ, &system_resource()),
                "{role}"
            );
        }
        assert!(can(
            &authz,
            BOOTSTRAP_ADMIN,
            PERM_SYSTEM_READ,
            &system_resource()
        ));
        assert!(!can(
            &authz,
            "cli:ninguem",
            PERM_SYSTEM_READ,
            &system_resource()
        ));
    }

    #[test]
    fn an_installation_from_before_system_read_gets_it_once_on_the_next_boot() {
        let authz = setup();
        authz.bootstrap().unwrap();
        assign(&authz, "cli:leitora", ROLE_READER);
        // Simulates the old installation: without the new grant and without the revision key.
        authz
            .db
            .with(|conn| {
                conn.execute(
                    "DELETE FROM grants WHERE id = ?1",
                    params![format!("seed-{ROLE_READER}-{PERM_SYSTEM_READ}")],
                )?;
                conn.execute(
                    "DELETE FROM meta WHERE key = ?1",
                    params![META_SEED_REVISION],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(!can(
            &authz,
            "cli:leitora",
            PERM_SYSTEM_READ,
            &system_resource()
        ));
        authz.bootstrap().unwrap();
        assert!(can(
            &authz,
            "cli:leitora",
            PERM_SYSTEM_READ,
            &system_resource()
        ));
        let count = authz.list().unwrap().grants.len();
        authz.bootstrap().unwrap();
        assert_eq!(authz.list().unwrap().grants.len(), count);
    }

    #[test]
    fn given_the_seeds_when_limits_are_asked_then_only_the_admin_holds_app_limits() {
        let authz = setup();
        assign(&authz, "cli:op", ROLE_OPERATOR);
        assign(&authz, "cli:ana", ROLE_READER);
        assign(&authz, "cli:adm", ROLE_ADMIN);
        let app = app_resource("loja");
        assert!(can(&authz, "cli:adm", PERM_APP_LIMITS, &app));
        assert!(!can(&authz, "cli:op", PERM_APP_LIMITS, &app));
        assert!(!can(&authz, "cli:ana", PERM_APP_LIMITS, &app));
    }

    #[test]
    fn given_an_installation_before_app_limits_when_booted_then_the_admin_gets_it_once() {
        let authz = setup();
        authz.bootstrap().unwrap();
        assign(&authz, "cli:adm", ROLE_ADMIN);
        let seed_id = format!("seed-{ROLE_ADMIN}-{PERM_APP_LIMITS}");
        authz
            .db
            .with(|conn| {
                conn.execute("DELETE FROM grants WHERE id = ?1", params![seed_id])?;
                conn.execute(
                    "UPDATE meta SET value = '3' WHERE key = ?1",
                    params![META_SEED_REVISION],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(!can(
            &authz,
            "cli:adm",
            PERM_APP_LIMITS,
            &app_resource("loja")
        ));
        authz.bootstrap().unwrap();
        assert!(can(
            &authz,
            "cli:adm",
            PERM_APP_LIMITS,
            &app_resource("loja")
        ));
        let count = authz.list().unwrap().grants.len();
        authz.bootstrap().unwrap();
        assert_eq!(authz.list().unwrap().grants.len(), count);
    }

    #[test]
    fn a_seed_removed_on_purpose_does_not_come_back_once_the_revision_is_current() {
        let authz = setup();
        authz.bootstrap().unwrap();
        authz
            .db
            .with(|conn| {
                conn.execute(
                    "DELETE FROM grants WHERE id = ?1",
                    params![format!("seed-{ROLE_READER}-{PERM_SYSTEM_READ}")],
                )?;
                Ok(())
            })
            .unwrap();
        authz.bootstrap().unwrap();
        assign(&authz, "cli:leitora", ROLE_READER);
        assert!(!can(
            &authz,
            "cli:leitora",
            PERM_SYSTEM_READ,
            &system_resource()
        ));
    }

    #[test]
    fn actor_without_roles_is_denied_everything() {
        let authz = setup();
        for permission in [PERM_APP_READ, PERM_APP_MANAGE, PERM_APP_ENV] {
            assert!(!can(
                &authz,
                "cli:ninguem",
                permission,
                &app_resource("loja")
            ));
        }
        assert!(!can(
            &authz,
            "cli:ninguem",
            PERM_AUDIT_READ,
            &audit_resource()
        ));
    }

    #[test]
    fn reader_reads_but_does_not_manage() {
        let authz = setup();
        assign(&authz, "cli:ana", ROLE_READER);
        assert!(can(&authz, "cli:ana", PERM_APP_READ, &app_resource("loja")));
        assert!(can(&authz, "cli:ana", PERM_AUDIT_READ, &audit_resource()));
        assert!(!can(
            &authz,
            "cli:ana",
            PERM_APP_MANAGE,
            &app_resource("loja")
        ));
    }

    #[test]
    fn operator_manages_deploys_and_reads_logs_but_has_no_env_or_grants() {
        let authz = setup();
        assign(&authz, "cli:op", ROLE_OPERATOR);
        let app = app_resource("loja");
        for permission in [
            PERM_APP_MANAGE,
            PERM_APP_DEPLOY,
            PERM_APP_LOGS,
            PERM_APP_READ,
        ] {
            assert!(can(&authz, "cli:op", permission, &app), "{permission}");
        }
        assert!(!can(&authz, "cli:op", PERM_APP_ENV, &app));
        assert!(!can(
            &authz,
            "cli:op",
            PERM_GRANTS_MANAGE,
            &system_resource()
        ));
        assert!(!can(&authz, "cli:op", PERM_APP_CREATE, &system_resource()));
    }

    #[test]
    fn operator_cannot_change_grants() {
        let authz = setup();
        assign(&authz, "cli:op", ROLE_OPERATOR);
        let change = GrantChange::RemoveGrant {
            id: "seed-reader-app.read".to_string(),
        };
        let error = authz
            .change(&caller("cli:op"), &change, &Attributes::new())
            .unwrap_err();
        assert!(matches!(error, CoreError::GrantRejected(_)), "{error:?}");
        assert_eq!(authz.list().unwrap().grants.len(), seed_grants().len());
    }

    #[test]
    fn the_former_role_names_are_still_accepted() {
        let authz = setup();
        assign(&authz, "cli:adm", ROLE_ADMIN);
        let change = |change: &GrantChange| {
            authz
                .change(&caller("cli:adm"), change, &Attributes::new())
                .unwrap();
        };
        change(&GrantChange::AssignRole {
            subject: "cli:ana".to_string(),
            role: "leitor".to_string(),
        });
        assert_eq!(authz.roles_of("cli:ana").unwrap(), [ROLE_READER]);
        change(&GrantChange::RevokeRole {
            subject: "cli:ana".to_string(),
            role: "leitor".to_string(),
        });
        assert!(authz.roles_of("cli:ana").unwrap().is_empty());

        change(&GrantChange::AddGrant {
            grant: GrantView {
                id: "g1".to_string(),
                subject: GrantSubject::Role {
                    id: "operador".to_string(),
                },
                permission: PERM_APP_ENV.to_string(),
                target: GrantTarget {
                    kind: strig::GLOBAL.to_string(),
                    id: None,
                },
                effect: EffectView::Allow,
            },
        });
        assign(&authz, "cli:op", ROLE_OPERATOR);
        assert!(can(&authz, "cli:op", PERM_APP_ENV, &app_resource("loja")));

        let repeated = GrantChange::AddGrant {
            grant: GrantView {
                id: "seed-leitor-system.read".to_string(),
                subject: GrantSubject::Role {
                    id: "leitor".to_string(),
                },
                permission: PERM_SYSTEM_READ.to_string(),
                target: GrantTarget {
                    kind: strig::GLOBAL.to_string(),
                    id: None,
                },
                effect: EffectView::Allow,
            },
        };
        let refused = authz.change(&caller("cli:adm"), &repeated, &Attributes::new());
        assert!(refused.is_err(), "the grant exists under its new id");

        change(&GrantChange::RemoveGrant {
            id: "seed-leitor-system.read".to_string(),
        });
        let grants = authz.list().unwrap().grants;
        assert!(!grants.iter().any(|g| g.id == "seed-reader-system.read"));
    }

    #[test]
    fn last_admin_cannot_lose_the_role_not_even_by_themselves() {
        let authz = setup();
        let revoke = GrantChange::RevokeRole {
            subject: BOOTSTRAP_ADMIN.to_string(),
            role: ROLE_ADMIN.to_string(),
        };
        let error = authz
            .change(&caller(BOOTSTRAP_ADMIN), &revoke, &Attributes::new())
            .unwrap_err();
        assert!(matches!(error, CoreError::GrantRejected(_)), "{error:?}");
        assert!(can(
            &authz,
            BOOTSTRAP_ADMIN,
            PERM_GRANTS_MANAGE,
            &system_resource()
        ));
        let rejected_logged = crate::audit::page(&authz.db, None, 10)
            .unwrap()
            .entries
            .iter()
            .any(|entry| entry.action == "role_revoke" && entry.outcome == "rejected");
        assert!(rejected_logged);
    }

    #[test]
    fn an_admin_is_removed_by_another_admin_but_never_by_themselves() {
        let authz = setup();
        assign(&authz, "cli:ana", ROLE_ADMIN);
        let revoke = GrantChange::RevokeRole {
            subject: BOOTSTRAP_ADMIN.to_string(),
            role: ROLE_ADMIN.to_string(),
        };
        let error = authz
            .change(&caller(BOOTSTRAP_ADMIN), &revoke, &Attributes::new())
            .unwrap_err();
        assert!(matches!(error, CoreError::GrantRejected(_)), "{error:?}");
        authz
            .change(&caller("cli:ana"), &revoke, &Attributes::new())
            .unwrap();
        assert!(!can(
            &authz,
            BOOTSTRAP_ADMIN,
            PERM_GRANTS_MANAGE,
            &system_resource()
        ));
        assert!(can(
            &authz,
            "cli:ana",
            PERM_GRANTS_MANAGE,
            &system_resource()
        ));
    }

    #[test]
    fn revoking_a_role_nobody_holds_is_not_found() {
        let authz = setup();
        let revoke = GrantChange::RevokeRole {
            subject: "cli:ana".to_string(),
            role: ROLE_READER.to_string(),
        };
        let error = authz
            .change(&caller(BOOTSTRAP_ADMIN), &revoke, &Attributes::new())
            .unwrap_err();
        assert!(matches!(error, CoreError::NotFound));
    }

    #[test]
    fn role_requests_reject_unknown_role_and_system_subject() {
        let authz = setup();
        for (subject, role) in [
            ("cli:ana", "chefe"),
            ("system", ROLE_ADMIN),
            ("alguem", ROLE_ADMIN),
        ] {
            let change = GrantChange::AssignRole {
                subject: subject.to_string(),
                role: role.to_string(),
            };
            let error = authz
                .change(&caller(BOOTSTRAP_ADMIN), &change, &Attributes::new())
                .unwrap_err();
            assert!(
                matches!(error, CoreError::Invalid(_)),
                "{subject}/{role}: {error:?}"
            );
        }
    }

    #[test]
    fn removing_the_seed_that_keeps_grant_management_is_refused() {
        let authz = setup();
        let change = GrantChange::RemoveGrant {
            id: format!("seed-{ROLE_ADMIN}-{PERM_GRANTS_MANAGE}"),
        };
        let error = authz
            .change(&caller(BOOTSTRAP_ADMIN), &change, &Attributes::new())
            .unwrap_err();
        assert!(matches!(error, CoreError::GrantRejected(_)), "{error:?}");
        assert!(can(
            &authz,
            BOOTSTRAP_ADMIN,
            PERM_GRANTS_MANAGE,
            &system_resource()
        ));
    }

    #[test]
    fn granted_user_can_act_only_on_the_granted_app() {
        let authz = setup();
        let grant = GrantView {
            id: "bob-loja".to_string(),
            subject: GrantSubject::User {
                id: "cli:bob".to_string(),
            },
            permission: PERM_APP_MANAGE.to_string(),
            target: GrantTarget {
                kind: "app".to_string(),
                id: Some("loja".to_string()),
            },
            effect: EffectView::Allow,
        };
        authz
            .change(
                &caller(BOOTSTRAP_ADMIN),
                &GrantChange::AddGrant { grant },
                &Attributes::new(),
            )
            .unwrap();
        assert!(can(
            &authz,
            "cli:bob",
            PERM_APP_MANAGE,
            &app_resource("loja")
        ));
        assert!(can(&authz, "cli:bob", PERM_APP_READ, &app_resource("loja")));
        assert!(!can(
            &authz,
            "cli:bob",
            PERM_APP_MANAGE,
            &app_resource("outra")
        ));
    }

    #[test]
    fn a_grant_on_the_app_decides_over_a_wider_deny_and_only_there() {
        let authz = setup();
        let grant = |id: &str, target: GrantTarget, effect| GrantChange::AddGrant {
            grant: GrantView {
                id: id.to_string(),
                subject: GrantSubject::User {
                    id: "cli:bob".to_string(),
                },
                permission: PERM_APP_READ.to_string(),
                target,
                effect,
            },
        };
        let everywhere = GrantTarget {
            kind: "global".to_string(),
            id: None,
        };
        let only_loja = GrantTarget {
            kind: "app".to_string(),
            id: Some("loja".to_string()),
        };
        for change in [
            grant("bob-nega-tudo", everywhere, EffectView::Deny),
            grant("bob-loja", only_loja, EffectView::Allow),
        ] {
            authz
                .change(&caller(BOOTSTRAP_ADMIN), &change, &Attributes::new())
                .unwrap();
        }
        assert!(can(&authz, "cli:bob", PERM_APP_READ, &app_resource("loja")));
        assert!(!can(
            &authz,
            "cli:bob",
            PERM_APP_READ,
            &app_resource("outra")
        ));
    }

    /// What each role can do, permission by permission, whichever name the role was given by. A change of
    /// this table, by Hephaestus or by a new version of Strig, changes who can do what on every host.
    #[test]
    fn each_role_holds_exactly_these_permissions() {
        let authz = setup();
        for (actor, role) in [
            ("cli:reader", ROLE_READER),
            ("cli:former-reader", "leitor"),
            ("cli:operator", ROLE_OPERATOR),
            ("cli:former-operator", "operador"),
            ("cli:admin", ROLE_ADMIN),
        ] {
            assign(&authz, actor, role);
        }
        let app = app_resource("loja");
        let (audit, system) = (audit_resource(), system_resource());
        // permission, resource, reader, operator, admin
        let table = [
            (PERM_APP_READ, &app, true, true, true),
            (PERM_APP_MANAGE, &app, false, true, true),
            (PERM_APP_SCALE, &app, false, true, true),
            (PERM_APP_DEPLOY, &app, false, true, true),
            (PERM_APP_LOGS, &app, false, true, true),
            (PERM_APP_LIMITS, &app, false, false, true),
            (PERM_APP_ENV, &app, false, false, true),
            (PERM_APP_CREATE, &system, false, false, true),
            (PERM_AUDIT_READ, &audit, true, true, true),
            (PERM_AUDIT_VERIFY, &audit, false, false, true),
            (PERM_SYSTEM_READ, &system, true, true, true),
            (PERM_GRANTS_READ, &system, false, false, true),
            (PERM_GRANTS_MANAGE, &system, false, false, true),
        ];
        for (permission, resource, reader, operator, admin) in table {
            for (actor, expected) in [
                ("cli:reader", reader),
                ("cli:former-reader", reader),
                ("cli:operator", operator),
                ("cli:former-operator", operator),
                ("cli:admin", admin),
                ("cli:nobody", false),
            ] {
                assert_eq!(
                    can(&authz, actor, permission, resource),
                    expected,
                    "{actor} {permission}"
                );
            }
        }
    }

    #[test]
    fn a_deny_wins_at_the_same_distance_and_against_a_wider_allow() {
        let authz = setup();
        assign(&authz, "cli:op", ROLE_OPERATOR);
        assign(&authz, "cli:other", ROLE_OPERATOR);
        let add = |id: &str, subject: GrantSubject, app: Option<&str>, effect: EffectView| {
            let grant = GrantView {
                id: id.to_string(),
                subject,
                permission: PERM_APP_DEPLOY.to_string(),
                target: GrantTarget {
                    kind: if app.is_some() { "app" } else { strig::GLOBAL }.to_string(),
                    id: app.map(str::to_string),
                },
                effect,
            };
            let change = GrantChange::AddGrant { grant };
            authz
                .change(&caller(BOOTSTRAP_ADMIN), &change, &Attributes::new())
                .unwrap();
        };
        let user = |id: &str| GrantSubject::User { id: id.to_string() };
        let deploys =
            |actor: &str, app: &str| can(&authz, actor, PERM_APP_DEPLOY, &app_resource(app));

        // The role allows it everywhere: a deny on one app takes that app only.
        add("d1", user("cli:op"), Some("loja"), EffectView::Deny);
        assert!(!deploys("cli:op", "loja"));
        assert!(deploys("cli:op", "blog"));
        assert!(deploys("cli:other", "loja"));
        // On the same app, an allow does not undo the deny.
        add("a1", user("cli:op"), Some("loja"), EffectView::Allow);
        assert!(!deploys("cli:op", "loja"));
        // At the global level the deny also wins over the allow of the role, and only for that user.
        add("d2", user("cli:op"), None, EffectView::Deny);
        assert!(!deploys("cli:op", "blog"));
        assert!(deploys("cli:other", "blog"));
        // A deny on the role, by its former name, reaches whoever has it.
        let former = GrantSubject::Role {
            id: "operador".to_string(),
        };
        add("d3", former, Some("blog"), EffectView::Deny);
        assert!(!deploys("cli:other", "blog"));
    }

    #[test]
    fn grant_with_unknown_permission_or_bad_id_is_refused() {
        let authz = setup();
        let base = GrantView {
            id: "x".to_string(),
            subject: GrantSubject::Any,
            permission: PERM_APP_READ.to_string(),
            target: GrantTarget {
                kind: "global".to_string(),
                id: None,
            },
            effect: EffectView::Allow,
        };
        let unknown = GrantView {
            permission: "app.inventada".to_string(),
            ..base.clone()
        };
        let error = authz
            .change(
                &caller(BOOTSTRAP_ADMIN),
                &GrantChange::AddGrant { grant: unknown },
                &Attributes::new(),
            )
            .unwrap_err();
        assert!(matches!(error, CoreError::GrantRejected(_)), "{error:?}");
        let bad_id = GrantView {
            id: "tem espaço".to_string(),
            ..base
        };
        let error = authz
            .change(
                &caller(BOOTSTRAP_ADMIN),
                &GrantChange::AddGrant { grant: bad_id },
                &Attributes::new(),
            )
            .unwrap_err();
        assert!(matches!(error, CoreError::Invalid(_)), "{error:?}");
    }

    #[test]
    fn duplicate_grant_id_is_rejected() {
        let authz = setup();
        let seed = grant_view(&seed_grants()[0]).unwrap();
        let error = authz
            .change(
                &caller(BOOTSTRAP_ADMIN),
                &GrantChange::AddGrant { grant: seed },
                &Attributes::new(),
            )
            .unwrap_err();
        assert!(matches!(error, CoreError::GrantRejected(_)), "{error:?}");
    }

    #[test]
    fn every_change_lands_in_one_verifiable_trail() {
        let authz = setup();
        assign(&authz, "cli:ana", ROLE_READER);
        let report = verify(&authz.db).unwrap();
        assert!(report.ok, "{report:?}");
        assert!(report.checked as usize > seed_grants().len());
    }

    #[test]
    fn first_role_goes_to_a_user_without_one_once_and_is_audited_as_system() {
        let authz = setup();
        let before = verify(&authz.db).unwrap().checked;
        assert!(authz.ensure_first_role("panel:ana", ROLE_ADMIN).unwrap());
        assert!(!authz.ensure_first_role("panel:ana", ROLE_ADMIN).unwrap());
        assert_eq!(authz.roles_of("panel:ana").unwrap(), vec![ROLE_ADMIN]);
        assert!(can(
            &authz,
            "panel:ana",
            PERM_GRANTS_MANAGE,
            &system_resource()
        ));
        let report = verify(&authz.db).unwrap();
        assert!(report.ok && report.checked > before, "{report:?}");
        let page = crate::audit::page(&authz.db, None, 5).unwrap();
        assert!(
            page.entries.iter().any(|e| e.actor == "system"),
            "{:?}",
            page.entries
        );
    }

    #[test]
    fn first_role_leaves_a_user_who_already_has_one_alone() {
        let authz = setup();
        assign(&authz, "panel:leo", ROLE_READER);
        assert!(!authz.ensure_first_role("panel:leo", ROLE_ADMIN).unwrap());
        assert_eq!(authz.roles_of("panel:leo").unwrap(), vec![ROLE_READER]);
    }

    #[test]
    fn first_role_never_comes_back_to_a_user_whose_last_role_was_revoked() {
        for role in [ROLE_READER, ROLE_ADMIN] {
            let authz = setup();
            assign(&authz, "panel:vitima", role);
            let revoke = GrantChange::RevokeRole {
                subject: "panel:vitima".into(),
                role: role.into(),
            };
            authz
                .change(&caller("cli:root"), &revoke, &Attributes::new())
                .unwrap();
            assert!(!authz.ensure_first_role("panel:vitima", ROLE_ADMIN).unwrap());
            assert!(authz.roles_of("panel:vitima").unwrap().is_empty());
        }
    }
}
