//! Tipos do banco gerenciado: um banco e um papel por app, com backup e restore.

use serde::{Deserialize, Serialize};

/// Como o backup nasceu. Entra no id do backup e na listagem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum BackupKind {
    /// Disparado pelo agendador do daemon.
    Scheduled,
    /// Disparado por `POST .../database/backups`.
    Manual,
    /// Dump de segurança feito antes de um restore.
    PreRestore,
}

impl BackupKind {
    pub const ALL: [Self; 3] = [Self::Scheduled, Self::Manual, Self::PreRestore];

    /// Forma textual estável: a do fio e a do nome do arquivo de backup.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Manual => "manual",
            Self::PreRestore => "pre-restore",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupView {
    pub id: String,
    pub kind: BackupKind,
    /// Instante do backup, ISO 8601 em UTC.
    pub created_at: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupList {
    /// Do mais novo para o mais antigo.
    pub backups: Vec<BackupView>,
}

/// O banco de um app. Nunca leva a senha.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseView {
    pub name: String,
    pub role: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub last_backup: Option<BackupView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreRequest {
    /// Id de um backup da listagem.
    pub backup: String,
    /// Tem de ser o nome da app: o restore sobrescreve o banco.
    pub confirm: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreView {
    pub restored_backup: String,
    /// Dump do estado anterior, feito antes de restaurar.
    pub safety_backup: String,
    /// `true` se a app subiu e respondeu depois do restore, ou se estava parada e continua parada.
    pub healthy: bool,
}
