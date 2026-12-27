//! The tools: name, description, strict input schema and the API call that each one makes.
//!
//! Every input has `deny_unknown_fields`: an unknown field is refused, not ignored. Destructive
//! actions require `confirm` equal to the app name; without it the tool refuses. Over HTTP,
//! the refusal of a control action is also recorded in the audit trail (by the daemon, with the actor
//! of whoever asked).

use hephaestus_api::ControlAction;
use hephaestus_api::mcp::McpRefusal;
use hephaestus_api::tr;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::gateway::{ApiReply, ApiRequest, Gateway};

const MAX_APP_NAME: usize = 64;
const MAX_HOST: usize = 253;
const MAX_HEADER_NAME: usize = 64;
const DEFAULT_AUDIT_LIMIT: u32 = 50;
const MAX_AUDIT_LIMIT: u32 = 200;
const REFUSAL_PATH: &str = "/v1/mcp/refusals";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    ListApps,
    ShowApp,
    FleetStatus,
    AppHealth,
    ListEvents,
    DaemonStatus,
    StartApp,
    StopApp,
    RestartApp,
    ListAudit,
    VerifyAudit,
    Whoami,
    SetDomain,
    UnsetDomain,
    ProvisionDatabase,
    ShowDatabase,
    BackupDatabase,
    ListBackups,
    RestoreDatabase,
    RemoveApp,
    DeployFromRelease,
    ListRemoteReleases,
    EnvHistory,
    EnvDiff,
    EnvRollback,
    ScaleApp,
    ListHeaders,
    SetHeader,
    UnsetHeader,
    DeployStrategy,
    SetDeployStrategy,
    DeployOptions,
    SetDeployOptions,
    SetLimits,
    PlanConfig,
    ApplyConfig,
    ExportConfig,
    ListEnv,
    SetEnv,
    ListReleases,
    RollbackRelease,
    ReadLogs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Read,
    Write,
    Destructive,
}

pub const ALL: [Tool; 42] = [
    Tool::ListApps,
    Tool::ShowApp,
    Tool::FleetStatus,
    Tool::AppHealth,
    Tool::ListEvents,
    Tool::DaemonStatus,
    Tool::StartApp,
    Tool::StopApp,
    Tool::RestartApp,
    Tool::ListAudit,
    Tool::VerifyAudit,
    Tool::Whoami,
    Tool::SetDomain,
    Tool::UnsetDomain,
    Tool::ProvisionDatabase,
    Tool::ShowDatabase,
    Tool::BackupDatabase,
    Tool::ListBackups,
    Tool::RestoreDatabase,
    Tool::RemoveApp,
    Tool::DeployFromRelease,
    Tool::ListRemoteReleases,
    Tool::EnvHistory,
    Tool::EnvDiff,
    Tool::EnvRollback,
    Tool::ScaleApp,
    Tool::ListHeaders,
    Tool::SetHeader,
    Tool::UnsetHeader,
    Tool::DeployStrategy,
    Tool::SetDeployStrategy,
    Tool::DeployOptions,
    Tool::SetDeployOptions,
    Tool::SetLimits,
    Tool::PlanConfig,
    Tool::ApplyConfig,
    Tool::ExportConfig,
    Tool::ListEnv,
    Tool::SetEnv,
    Tool::ListReleases,
    Tool::RollbackRelease,
    Tool::ReadLogs,
];

impl Tool {
    pub fn parse(name: &str) -> Option<Self> {
        ALL.into_iter().find(|tool| tool.name() == name)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::ListApps => "list_apps",
            Self::ShowApp => "show_app",
            Self::FleetStatus => "fleet_status",
            Self::AppHealth => "app_health",
            Self::ListEvents => "list_events",
            Self::DaemonStatus => "daemon_status",
            Self::StartApp => "start_app",
            Self::StopApp => "stop_app",
            Self::RestartApp => "restart_app",
            Self::ListAudit => "list_audit",
            Self::VerifyAudit => "verify_audit",
            Self::Whoami => "whoami",
            Self::SetDomain => "set_domain",
            Self::UnsetDomain => "unset_domain",
            Self::PlanConfig => "plan_config",
            Self::ApplyConfig => "apply_config",
            Self::ExportConfig => "export_config",
            Self::ProvisionDatabase => "provision_database",
            Self::ShowDatabase => "show_database",
            Self::BackupDatabase => "backup_database",
            Self::ListBackups => "list_backups",
            Self::RestoreDatabase => "restore_database",
            Self::RemoveApp => "remove_app",
            Self::DeployFromRelease => "deploy_from_release",
            Self::ListRemoteReleases => "list_remote_releases",
            Self::EnvHistory => "env_history",
            Self::EnvDiff => "env_diff",
            Self::EnvRollback => "env_rollback",
            Self::ListEnv => "list_env",
            Self::SetEnv => "set_env",
            Self::ListReleases => "list_releases",
            Self::RollbackRelease => "rollback_release",
            Self::ReadLogs => "read_logs",
            Self::ScaleApp => "scale_app",
            Self::ListHeaders => "list_headers",
            Self::SetHeader => "set_header",
            Self::UnsetHeader => "unset_header",
            Self::DeployStrategy => "deploy_strategy",
            Self::SetDeployStrategy => "set_deploy_strategy",
            Self::DeployOptions => "deploy_options",
            Self::SetDeployOptions => "set_deploy_options",
            Self::SetLimits => "set_limits",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ListApps => tr(
                "Lists the apps that the caller can see, with state and current version.",
                "Lista as apps que o chamador pode ver, com estado e versão atual.",
            ),
            Self::ShowApp => tr(
                "Shows an app: port, limits, desired and observed state, current release.",
                "Mostra uma app: porta, limites, estado desejado e observado, release atual.",
            ),
            Self::FleetStatus => tr(
                "Summarizes the fleet: how many apps are running, stopped or failed, and the \
                 state of each one.",
                "Resume a frota: quantas apps rodam, pararam ou falharam, e o estado de cada uma.",
            ),
            Self::AppHealth => tr(
                "Availability of the app: current state, percentage over 24 h, 7 d and 30 d, \
                 hourly series and incidents.",
                "Disponibilidade da app: estado atual, porcentagem em 24 h, 7 d e 30 d, série \
                 por hora e incidentes.",
            ),
            Self::ListEvents => tr(
                "Event timeline (deploy, rollback, crash, out of memory, health, restarts), \
                 newest first; for one app or for all the ones you can read.",
                "Linha do tempo de eventos (deploy, rollback, queda, falta de memória, saúde, \
                 reinícios), do mais novo ao mais antigo; de uma app ou de todas as que você lê.",
            ),
            Self::DaemonStatus => tr(
                "Hephaestus itself: version, uptime, memory and CPU of the process and of the \
                 cgroup, peaks since startup and a warning above 80% of the limit.",
                "O próprio Hephaestus: versão, uptime, memória e CPU do processo e da cgroup, \
                 picos desde a subida e aviso acima de 80% do teto.",
            ),
            Self::StartApp => tr("Starts a stopped app.", "Inicia uma app parada."),
            Self::StopApp => tr(
                "Stops an app. Destructive: requires confirm equal to the app name.",
                "Para uma app. Destrutivo: exige confirm igual ao nome da app.",
            ),
            Self::RestartApp => tr(
                "Restarts an app. Destructive: requires confirm equal to the app name.",
                "Reinicia uma app. Destrutivo: exige confirm igual ao nome da app.",
            ),
            Self::ListAudit => tr(
                "Lists the audit trail, newest first, with optional filters applied to the page.",
                "Lista a trilha de auditoria, do mais novo ao mais antigo, com filtros opcionais \
                 aplicados à página.",
            ),
            Self::VerifyAudit => tr(
                "Checks the hash chain of the audit trail again and reports altered or removed \
                 records.",
                "Reconfere a cadeia de hash da trilha de auditoria e acusa registro alterado ou \
                 removido.",
            ),
            Self::Whoami => tr(
                "Shows the actor and the roles that this server acts with.",
                "Mostra o ator e os papéis com que este servidor age.",
            ),
            Self::SetDomain => tr(
                "Sets the public domain of an app.",
                "Define o domínio público de uma app.",
            ),
            Self::PlanConfig => tr(
                "Compares a hephaestus.toml (text) with the current state of an app, without \
                 changing anything. Returns the fields that differ, the ones that the API does \
                 not apply and the warnings.",
                "Compara um hephaestus.toml (texto) com o estado atual de uma app, sem mudar \
                 nada. Devolve os campos que diferem, os que a API não aplica e os avisos.",
            ),
            Self::ApplyConfig => tr(
                "Applies a hephaestus.toml in the safe order, step by step, with the permission \
                 of each operation. Never deploys a release. If the plan takes something offline \
                 (domain, instance, header), it requires confirm: true.",
                "Aplica um hephaestus.toml na ordem segura, passo a passo, com a permissão de \
                 cada operação. Nunca faz deploy de release. Se o plano tira algo do ar \
                 (domínio, instância, cabeçalho), exige confirm: true.",
            ),
            Self::ExportConfig => tr(
                "Returns the hephaestus.toml of the current state of an app (no secrets: env has \
                 names only).",
                "Devolve o hephaestus.toml do estado atual de uma app (sem segredos: env só nomes).",
            ),
            Self::UnsetDomain => tr(
                "Removes the domain of an app. Destructive: requires confirm equal to the app name.",
                "Remove o domínio de uma app. Destrutivo: exige confirm igual ao nome da app.",
            ),
            Self::ProvisionDatabase => tr(
                "Creates the app's Postgres database, if it does not exist yet. Never returns \
                 the password.",
                "Cria o banco Postgres da app, se ainda não existir. Nunca devolve a senha.",
            ),
            Self::ShowDatabase => tr(
                "Shows the app's database: name, role, size and last backup.",
                "Mostra o banco da app: nome, papel, tamanho e último backup.",
            ),
            Self::BackupDatabase => tr(
                "Takes a manual backup of the app's database.",
                "Faz um backup manual do banco da app.",
            ),
            Self::ListBackups => tr(
                "Lists the backups of the app's database, newest first.",
                "Lista os backups do banco da app, do mais novo ao mais antigo.",
            ),
            Self::RestoreDatabase => tr(
                "Restores the app's database from a backup, overwriting the current state (the \
                 daemon keeps a safety backup first). Destructive: requires confirm equal to the \
                 app name.",
                "Restaura o banco da app a partir de um backup, sobrescrevendo o estado atual (o \
                 daemon guarda um backup de segurança antes). Destrutivo: exige confirm igual ao \
                 nome da app.",
            ),
            Self::RemoveApp => tr(
                "Removes the app from the server: unit, route, releases, env, directories and \
                 user. The database stays, unless drop_database=true (final backup first). \
                 Destructive and irreversible: requires confirm equal to the app name.",
                "Remove a app do servidor: unit, rota, releases, env, diretórios e usuário. O \
                 banco fica, salvo drop_database=true (backup final antes). Destrutivo e \
                 irreversível: exige confirm igual ao nome da app.",
            ),
            Self::ScaleApp => tr(
                "Changes how many instances the app runs (1 to the daemon's limit). Scaling up \
                 waits for health before joining the load balancer; scaling down leaves the load \
                 balancer first and requires confirm equal to the app name.",
                "Muda quantas instâncias a app roda (1 ao teto do daemon). Subir espera a saúde \
                 antes de entrar no balanceador; reduzir tira do balanceador primeiro e exige \
                 confirm igual ao nome da app.",
            ),
            Self::ListHeaders => tr(
                "Lists the response headers that the route of each domain of the app sets or removes.",
                "Lista os cabeçalhos de resposta que a rota de cada domínio da app define ou remove.",
            ),
            Self::SetHeader => tr(
                "Sets a response header on a domain of the app (or, without `value`, removes the \
                 one that the app sends). Only names on the allowed list \
                 (Access-Control-Allow-*, Cache-Control, Content-Security-Policy, \
                 Permissions-Policy, Referrer-Policy, Strict-Transport-Security, \
                 X-Content-Type-Options, X-Frame-Options); the value is one ASCII line of up to \
                 1024 bytes.",
                "Define um cabeçalho de resposta num domínio da app (ou, sem `value`, remove o \
                 que a app enviar). Só nomes da lista permitida (Access-Control-Allow-*, \
                 Cache-Control, Content-Security-Policy, Permissions-Policy, Referrer-Policy, \
                 Strict-Transport-Security, X-Content-Type-Options, X-Frame-Options); valor em \
                 uma linha ASCII de até 1024 bytes.",
            ),
            Self::DeployStrategy => tr(
                "Shows the app's deploy strategy (blue_green or restart) and where it comes \
                 from: chosen, from the configuration file or default. `effective` and `reason` \
                 say what the next deploy really does today (a restart when a domain, a running \
                 release or memory is missing).",
                "Mostra a estratégia de deploy da app (blue_green ou restart) e de onde ela vem: \
                 escolhida, do arquivo de configuração ou padrão. `effective` e `reason` dizem o \
                 que o próximo deploy faz de fato hoje (reinício quando falta domínio, release \
                 em execução ou memória).",
            ),
            Self::SetDeployStrategy => tr(
                "Chooses the app's deploy strategy: `blue_green` starts the new release in the \
                 other slot (a/b) and only switches the Caddy route after the health check, then \
                 drains the old one with SIGTERM (also for restart, rollback and env set \
                 --restart; no error window; needs a domain, a single instance and memory for \
                 two versions, otherwise it goes on with a restart and says so; use `restart` \
                 for an app that does not tolerate two running instances); `restart` switches \
                 and restarts. Without `strategy`, goes back to the configuration file or the \
                 default.",
                "Escolhe a estratégia de deploy da app: `blue_green` sobe a release nova no \
                 outro slot (a/b) e só troca a rota do Caddy depois da saúde, depois drena a \
                 antiga com SIGTERM (vale também para restart, rollback e env set --restart; sem \
                 janela de erro; precisa de domínio, de uma instância e de memória para duas \
                 versões, senão segue pelo reinício e avisa; use `restart` em app que não tolera \
                 duas instâncias no ar); `restart` troca e reinicia. Sem `strategy`, volta ao \
                 arquivo de configuração ou ao padrão.",
            ),
            Self::DeployOptions => tr(
                "Shows the app's `health_url`, `drain_secs` and GitHub source and where each one \
                 comes from: chosen through the API (`chosen`) or from the daemon's \
                 configuration file (`config`).",
                "Mostra `health_url`, `drain_secs` e a fonte GitHub da app e de onde cada um \
                 vem: escolhido pela API (`chosen`) ou do arquivo de configuração do daemon \
                 (`config`).",
            ),
            Self::SetDeployOptions => tr(
                "Stores over the daemon's file the app's `health_url` (loopback; turns on \
                 automatic blue/green deploys), `drain_secs` (0 to 300) and/or GitHub source \
                 (`github`: repo, asset_pattern, checksums_name). A missing field does not \
                 change; `clear` deletes the choice and goes back to the file. Token, webhook \
                 secret and minisign key stay only in the file.",
                "Guarda por cima do arquivo do daemon a `health_url` (loopback; liga o deploy \
                 azul/verde automático), os `drain_secs` (0 a 300) e/ou a fonte GitHub \
                 (`github`: repo, asset_pattern, checksums_name) da app. Campo ausente não muda; \
                 `clear` apaga a escolha e volta ao arquivo. Token, segredo do webhook e chave \
                 minisign continuam só no arquivo.",
            ),
            Self::SetLimits => tr(
                "Changes the app's memory limit (`memory_max_mb`) and/or CPU quota \
                 (`cpu_quota_percent`): rewrites the unit and restarts the app. Admin only. \
                 Destructive: requires confirm equal to the app name.",
                "Muda o teto de memória (`memory_max_mb`) e/ou a quota de CPU \
                 (`cpu_quota_percent`) da app: reescreve a unit e reinicia a app. Só admin. \
                 Destrutivo: exige confirm igual ao nome da app.",
            ),
            Self::UnsetHeader => tr(
                "Drops the rule of a response header of the app's domain; the response goes out \
                 as the app sends it again.",
                "Tira a regra de um cabeçalho de resposta do domínio da app; a resposta volta a \
                 sair como a app a envia.",
            ),
            Self::DeployFromRelease => tr(
                "Deploys a release published on the app's GitHub (a tag or `latest`): the daemon \
                 downloads the asset, checks sha256 and signature, and follows the normal deploy \
                 flow with automatic rollback.",
                "Faz o deploy de uma release publicada no GitHub da app (tag ou `latest`): o \
                 daemon baixa o asset, confere sha256 e assinatura, e segue o fluxo normal de \
                 deploy com rollback automático.",
            ),
            Self::ListRemoteReleases => tr(
                "Lists the last releases published in the GitHub repository configured for the app.",
                "Lista as últimas releases publicadas no repositório GitHub configurado para a app.",
            ),
            Self::EnvHistory => tr(
                "Lists the versions of the app's env (instant, actor, interface, origin and the \
                 names added, removed and changed). Never returns values.",
                "Lista as versões do env da app (instante, ator, interface, origem e nomes \
                 adicionados, removidos e alterados). Nunca devolve valores.",
            ),
            Self::EnvDiff => tr(
                "Compares two versions of the app's env and returns only the names added, \
                 removed and changed; without `to`, compares with the latest one. Never returns \
                 values.",
                "Compara duas versões do env da app e devolve só os nomes adicionados, removidos \
                 e alterados; sem `to`, compara com a mais recente. Nunca devolve valores.",
            ),
            Self::EnvRollback => tr(
                "Takes the app's env back to a version of the history, writing a new version \
                 (the history is not rewritten). Replaces every variable. Destructive: requires \
                 confirm equal to the app name.",
                "Volta o env da app para uma versão do histórico, gravando uma versão nova (o \
                 histórico não é reescrito). Troca todas as variáveis. Destrutivo: exige confirm \
                 igual ao nome da app.",
            ),
            Self::ListEnv => tr(
                "Lists the names of the app's env variables. The value always comes out as `***`.",
                "Lista os nomes das variáveis de env da app. O valor sai sempre como `***`.",
            ),
            Self::SetEnv => tr(
                "Writes (`set`) and/or removes (`unset`) env variables of the app, with an \
                 optional `restart`. The values travel in the arguments of this call; the audit \
                 trail leaves them out. A key outside both fields stays as it is.",
                "Grava (`set`) e/ou remove (`unset`) variáveis de env da app, com `restart` \
                 opcional. Os valores viajam nos argumentos desta chamada; a trilha de auditoria \
                 os omite. Chave fora dos dois campos fica como está.",
            ),
            Self::ListReleases => tr(
                "Lists the installed releases of the app; the current one is marked.",
                "Lista as releases instaladas da app; a atual vem marcada.",
            ),
            Self::RollbackRelease => tr(
                "Takes the app back to the given release (`release`) or to the previous one, \
                 with the health check of the normal flow. Destructive: requires confirm equal \
                 to the app name.",
                "Volta a app para a release dada (`release`) ou para a anterior, com a checagem \
                 de saúde do fluxo normal. Destrutivo: exige confirm igual ao nome da app.",
            ),
            Self::ReadLogs => tr(
                "Last lines of the journal of the app's unit (`lines`, 1 to 1000, default 100; \
                 `since` as RFC 3339 or `90s`, `10m`, `2h`, `1d`). No following.",
                "Últimas linhas do journal da unit da app (`lines`, de 1 a 1000, padrão 100; \
                 `since` como RFC 3339 ou `90s`, `10m`, `2h`, `1d`). Sem acompanhamento.",
            ),
        }
    }

    pub const fn kind(self) -> Kind {
        match self {
            Self::ListApps
            | Self::ShowApp
            | Self::FleetStatus
            | Self::AppHealth
            | Self::ListEvents
            | Self::DaemonStatus
            | Self::ListAudit
            | Self::VerifyAudit
            | Self::Whoami
            | Self::ShowDatabase
            | Self::ListBackups
            | Self::ListRemoteReleases
            | Self::EnvHistory
            | Self::EnvDiff
            | Self::ListEnv
            | Self::ListReleases
            | Self::ReadLogs
            | Self::DeployStrategy
            | Self::DeployOptions
            | Self::ExportConfig
            | Self::PlanConfig
            | Self::ListHeaders => Kind::Read,
            Self::StartApp
            | Self::SetDomain
            | Self::ProvisionDatabase
            | Self::BackupDatabase
            | Self::ScaleApp
            | Self::SetHeader
            | Self::UnsetHeader
            | Self::SetDeployStrategy
            | Self::SetDeployOptions
            | Self::SetEnv
            | Self::DeployFromRelease => Kind::Write,
            Self::ApplyConfig => Kind::Destructive,
            Self::StopApp
            | Self::RestartApp
            | Self::UnsetDomain
            | Self::RestoreDatabase
            | Self::EnvRollback
            | Self::RollbackRelease
            | Self::SetLimits
            | Self::RemoveApp => Kind::Destructive,
        }
    }

    pub fn input_schema(self) -> Map<String, Value> {
        match self {
            Self::ListApps | Self::FleetStatus | Self::VerifyAudit | Self::Whoami => {
                schema_of::<NoArgs>()
            }
            Self::ShowApp
            | Self::StartApp
            | Self::ProvisionDatabase
            | Self::ShowDatabase
            | Self::BackupDatabase
            | Self::ListBackups
            | Self::ListRemoteReleases
            | Self::EnvHistory
            | Self::ListEnv
            | Self::ListReleases
            | Self::DeployStrategy
            | Self::DeployOptions
            | Self::ExportConfig
            | Self::ListHeaders => schema_of::<AppArgs>(),
            Self::SetEnv => schema_of::<SetEnvArgs>(),
            Self::RollbackRelease => schema_of::<RollbackReleaseArgs>(),
            Self::ReadLogs => schema_of::<LogsArgs>(),
            Self::PlanConfig => schema_of::<PlanConfigArgs>(),
            Self::ApplyConfig => schema_of::<ApplyConfigArgs>(),
            Self::EnvDiff => schema_of::<EnvDiffArgs>(),
            Self::EnvRollback => schema_of::<EnvRollbackArgs>(),
            Self::AppHealth => schema_of::<HealthArgs>(),
            Self::ListEvents => schema_of::<EventsArgs>(),
            Self::DaemonStatus => schema_of::<DaemonArgs>(),
            Self::StopApp | Self::RestartApp | Self::UnsetDomain => schema_of::<ConfirmedAppArgs>(),
            Self::SetDomain => schema_of::<DomainArgs>(),
            Self::RestoreDatabase => schema_of::<RestoreArgs>(),
            Self::RemoveApp => schema_of::<RemoveArgs>(),
            Self::ScaleApp => schema_of::<ScaleArgs>(),
            Self::SetHeader => schema_of::<SetHeaderArgs>(),
            Self::SetDeployStrategy => schema_of::<SetStrategyArgs>(),
            Self::SetDeployOptions => schema_of::<SetDeployOptionsArgs>(),
            Self::SetLimits => schema_of::<SetLimitsArgs>(),
            Self::UnsetHeader => schema_of::<UnsetHeaderArgs>(),
            Self::DeployFromRelease => schema_of::<DeployReleaseArgs>(),
            Self::ListAudit => schema_of::<AuditArgs>(),
        }
    }
}

fn schema_of<T: JsonSchema>() -> Map<String, Value> {
    let mut schema = match serde_json::to_value(schemars::schema_for!(T)) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    schema.remove("$schema");
    schema.remove("title");
    if hephaestus_api::lang() == hephaestus_api::Lang::PtBr {
        schema.values_mut().for_each(translate_descriptions);
        translate(&mut schema);
    }
    schema
}

/// The descriptions come from the doc comments of the arguments, in English.
fn translate_descriptions(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.values_mut().for_each(translate_descriptions);
            translate(map);
        }
        Value::Array(items) => items.iter_mut().for_each(translate_descriptions),
        _ => {}
    }
}

fn translate(schema: &mut Map<String, Value>) {
    if let Some(Value::String(text)) = schema.get_mut("description")
        && let Some((_, pt)) = ARGUMENT_TEXTS.iter().find(|(en, _)| en == text)
    {
        *text = (*pt).to_string();
    }
}

const ARGUMENT_TEXTS: &[(&str, &str)] = &[
    (
        "This tool takes no arguments.",
        "Esta ferramenta não recebe argumentos.",
    ),
    ("Name of the app.", "Nome da app."),
    (
        "Window of the series and of the incidents: `24h` (default), `7d` or `30d`.",
        "Janela da série e dos incidentes: `24h` (padrão), `7d` ou `30d`.",
    ),
    (
        "Name of the app; without it, the feed of every app that the caller can read.",
        "Nome da app; sem ele, o feed de todas as apps que o chamador lê.",
    ),
    (
        "Since when: RFC 3339 instant in UTC (`2026-01-02T03:04:05Z`) or window (`90s`, `10m`, `2h`, `1d`).",
        "Desde quando: instante RFC 3339 em UTC (`2026-01-02T03:04:05Z`) ou janela (`90s`, `10m`, `2h`, `1d`).",
    ),
    (
        "Only these types: deploy, deploy_failed, rollback, start, stop, restart, crash, oom_kill, health_down, health_up, env_changed, restart_burst, deploy_staged, deploy_switched, deploy_drained.",
        "Só estes tipos: deploy, deploy_failed, rollback, start, stop, restart, crash, oom_kill, health_down, health_up, env_changed, restart_burst, deploy_staged, deploy_switched, deploy_drained.",
    ),
    (
        "How many events (1 to 200; default 50).",
        "Quantos eventos (1 a 200; padrão 50).",
    ),
    (
        "Next page: the `next_before_id` of the previous answer.",
        "Página seguinte: o `next_before_id` da resposta anterior.",
    ),
    (
        "Window of the series: `1h` (default), `24h` or `7d`.",
        "Janela da série: `1h` (padrão), `24h` ou `7d`.",
    ),
    (
        "Confirmation: repeat the app name here. Without it the action is refused.",
        "Confirmação: repita aqui o nome da app. Sem ela a ação é recusada.",
    ),
    (
        "Public domain, such as `blog.example.com`.",
        "Domínio público, como `blog.exemplo.com`.",
    ),
    (
        "Id of a backup from `list_backups`.",
        "Id de um backup de `list_backups`.",
    ),
    (
        "Confirmation: repeat the app name here. Without it the restore is refused.",
        "Confirmação: repita aqui o nome da app. Sem ela a restauração é recusada.",
    ),
    (
        "Version to compare from, from `env_history`.",
        "Versão de origem, de `env_history`.",
    ),
    (
        "Version to compare to; without it, the latest.",
        "Versão de destino; sem ela, a mais recente.",
    ),
    (
        "Version from `env_history` to go back to.",
        "Versão de `env_history` para a qual voltar.",
    ),
    (
        "Confirmation: repeat the app name here. Without it the rollback is refused.",
        "Confirmação: repita aqui o nome da app. Sem ela o rollback é recusado.",
    ),
    (
        "Restarts the app after writing.",
        "Reinicia a app depois de gravar.",
    ),
    (
        "Confirmation: repeat the app name here. Without it the removal is refused.",
        "Confirmação: repita aqui o nome da app. Sem ela a remoção é recusada.",
    ),
    (
        "Also removes the app's database and role, after a final backup. Default: the database stays.",
        "Também remove o banco e o papel da app, depois de um backup final. Padrão: o banco fica.",
    ),
    (
        "Content of the hephaestus.toml (one app per file).",
        "Conteúdo do hephaestus.toml (um app por arquivo).",
    ),
    (
        "`true` confirms that the plan may take something offline (domain, instance, header).",
        "`true` confirma que o plano pode tirar algo do ar (domínio, instância, cabeçalho).",
    ),
    (
        "How many instances the app must have.",
        "Quantas instâncias a app deve ter.",
    ),
    (
        "Repeat the app name; required to reduce the number of instances (the daemon checks it).",
        "Repita o nome da app; obrigatório para reduzir o número de instâncias (o daemon confere).",
    ),
    (
        "`blue_green` or `restart`; without it, goes back to the config file or to the default.",
        "`blue_green` ou `restart`; sem ele, volta ao arquivo de configuração ou ao padrão.",
    ),
    (
        "Health URL on loopback (`http://127.0.0.1:<port>/...`).",
        "URL de saúde em loopback (`http://127.0.0.1:<porta>/...`).",
    ),
    (
        "Seconds to drain the old release (0 to 300).",
        "Segundos de drenagem da release antiga (0 a 300).",
    ),
    (
        "GitHub source: `repo` (`owner/name`), `asset_pattern` and, optionally, `checksums_name`.",
        "Fonte GitHub: `repo` (`dono/nome`), `asset_pattern` e, opcional, `checksums_name`.",
    ),
    (
        "Fields to delete, going back to the daemon's file.",
        "Campos a apagar, voltando ao arquivo do daemon.",
    ),
    (
        "Variables to write or replace (name to value).",
        "Variáveis a gravar ou trocar (nome para valor).",
    ),
    ("Names to remove.", "Nomes a remover."),
    (
        "Release to go back to; without it, the previous one.",
        "Release para a qual voltar; ausente volta para a anterior.",
    ),
    (
        "Repeat the app name; required.",
        "Repita o nome da app; obrigatório.",
    ),
    (
        "How many lines, from 1 to 1000 (default 100).",
        "Quantas linhas, de 1 a 1000 (padrão 100).",
    ),
    (
        "RFC 3339 or duration (`90s`, `10m`, `2h`, `1d`).",
        "RFC 3339 ou duração (`90s`, `10m`, `2h`, `1d`).",
    ),
    ("Memory limit in MB.", "Teto de memória em MB."),
    (
        "CPU quota as a percentage of one core.",
        "Quota de CPU em porcentagem de um núcleo.",
    ),
    (
        "Repeat the app name; required (it restarts the app).",
        "Repita o nome da app; obrigatório (reinicia a app).",
    ),
    (
        "Domain of the app (primary or alias) that the header applies to.",
        "Domínio da app (principal ou alias) a que o cabeçalho se aplica.",
    ),
    (
        "Name of the response header, such as `Access-Control-Allow-Origin`.",
        "Nome do cabeçalho de resposta, como `Access-Control-Allow-Origin`.",
    ),
    (
        "Value to set; without it, the header is removed from the response.",
        "Valor a definir; sem ele, o cabeçalho é removido da resposta.",
    ),
    (
        "Domain of the app that the rule belongs to.",
        "Domínio da app a que a regra pertence.",
    ),
    (
        "Name of the response header.",
        "Nome do cabeçalho de resposta.",
    ),
    (
        "Tag of the release, or `latest` (default) for the latest published one.",
        "Tag da release, ou `latest` (padrão) para a mais recente publicada.",
    ),
    (
        "Records per page, from 1 to 200. Default 50.",
        "Registros por página, de 1 a 200. Padrão 50.",
    ),
    (
        "Returns only records with an id lower than this one (next page).",
        "Devolve só registros com id menor que este (próxima página).",
    ),
    (
        "Filters by exact actor, such as `mcp:agent` or `cli:root`.",
        "Filtra por ator exato, como `mcp:agente` ou `cli:root`.",
    ),
    (
        "Filters by operation, such as `app.stop`.",
        "Filtra por operação, como `app.stop`.",
    ),
    (
        "Filters by result: `applied`, `rejected`, `allowed` or `denied`.",
        "Filtra por resultado: `applied`, `rejected`, `allowed` ou `denied`.",
    ),
];

/// This tool takes no arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AppArgs {
    /// Name of the app.
    app: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HealthArgs {
    /// Name of the app.
    app: String,
    /// Window of the series and of the incidents: `24h` (default), `7d` or `30d`.
    #[serde(default)]
    range: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EventsArgs {
    /// Name of the app; without it, the feed of every app that the caller can read.
    #[serde(default)]
    app: Option<String>,
    /// Since when: RFC 3339 instant in UTC (`2026-01-02T03:04:05Z`) or window (`90s`, `10m`, `2h`, `1d`).
    #[serde(default)]
    since: Option<String>,
    /// Only these types: deploy, deploy_failed, rollback, start, stop, restart, crash, oom_kill, health_down, health_up, env_changed, restart_burst, deploy_staged, deploy_switched, deploy_drained.
    #[serde(default)]
    types: Vec<String>,
    /// How many events (1 to 200; default 50).
    #[serde(default)]
    limit: Option<usize>,
    /// Next page: the `next_before_id` of the previous answer.
    #[serde(default)]
    before_id: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DaemonArgs {
    /// Window of the series: `1h` (default), `24h` or `7d`.
    #[serde(default)]
    range: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ConfirmedAppArgs {
    /// Name of the app.
    app: String,
    /// Confirmation: repeat the app name here. Without it the action is refused.
    #[serde(default)]
    confirm: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DomainArgs {
    /// Name of the app.
    app: String,
    /// Public domain, such as `blog.example.com`.
    domain: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RestoreArgs {
    /// Name of the app.
    app: String,
    /// Id of a backup from `list_backups`.
    backup: String,
    /// Confirmation: repeat the app name here. Without it the restore is refused.
    #[serde(default)]
    confirm: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EnvDiffArgs {
    /// Name of the app.
    app: String,
    /// Version to compare from, from `env_history`.
    from: u32,
    /// Version to compare to; without it, the latest.
    #[serde(default)]
    to: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EnvRollbackArgs {
    /// Name of the app.
    app: String,
    /// Version from `env_history` to go back to.
    version: u32,
    /// Confirmation: repeat the app name here. Without it the rollback is refused.
    #[serde(default)]
    confirm: Option<String>,
    /// Restarts the app after writing.
    #[serde(default)]
    restart: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RemoveArgs {
    /// Name of the app.
    app: String,
    /// Confirmation: repeat the app name here. Without it the removal is refused.
    #[serde(default)]
    confirm: Option<String>,
    /// Also removes the app's database and role, after a final backup. Default: the database stays.
    #[serde(default)]
    drop_database: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlanConfigArgs {
    /// Content of the hephaestus.toml (one app per file).
    config: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ApplyConfigArgs {
    /// Content of the hephaestus.toml (one app per file).
    config: String,
    /// `true` confirms that the plan may take something offline (domain, instance, header).
    #[serde(default)]
    confirm: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScaleArgs {
    /// Name of the app.
    app: String,
    /// How many instances the app must have.
    instances: u8,
    /// Repeat the app name; required to reduce the number of instances (the daemon checks it).
    #[serde(default)]
    confirm: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetStrategyArgs {
    /// Name of the app.
    app: String,
    /// `blue_green` or `restart`; without it, goes back to the config file or to the default.
    #[serde(default)]
    strategy: Option<StrategyChoice>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetDeployOptionsArgs {
    /// Name of the app.
    app: String,
    /// Health URL on loopback (`http://127.0.0.1:<port>/...`).
    #[serde(default)]
    health_url: Option<String>,
    /// Seconds to drain the old release (0 to 300).
    #[serde(default)]
    drain_secs: Option<u64>,
    /// GitHub source: `repo` (`owner/name`), `asset_pattern` and, optionally, `checksums_name`.
    #[serde(default)]
    github: Option<GithubChoice>,
    /// Fields to delete, going back to the daemon's file.
    #[serde(default)]
    clear: Vec<ClearableOption>,
}

#[derive(Debug, Deserialize, JsonSchema, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct GithubChoice {
    repo: String,
    asset_pattern: String,
    #[serde(default)]
    checksums_name: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ClearableOption {
    HealthUrl,
    DrainSecs,
    Github,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetEnvArgs {
    /// Name of the app.
    app: String,
    /// Variables to write or replace (name to value).
    #[serde(default)]
    set: std::collections::BTreeMap<String, String>,
    /// Names to remove.
    #[serde(default)]
    unset: Vec<String>,
    /// Restarts the app after writing.
    #[serde(default)]
    restart: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RollbackReleaseArgs {
    /// Name of the app.
    app: String,
    /// Release to go back to; without it, the previous one.
    #[serde(default)]
    release: Option<String>,
    /// Repeat the app name; required.
    #[serde(default)]
    confirm: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LogsArgs {
    /// Name of the app.
    app: String,
    /// How many lines, from 1 to 1000 (default 100).
    #[serde(default)]
    lines: Option<u32>,
    /// RFC 3339 or duration (`90s`, `10m`, `2h`, `1d`).
    #[serde(default)]
    since: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetLimitsArgs {
    /// Name of the app.
    app: String,
    /// Memory limit in MB.
    #[serde(default)]
    memory_max_mb: Option<u32>,
    /// CPU quota as a percentage of one core.
    #[serde(default)]
    cpu_quota_percent: Option<u32>,
    /// Repeat the app name; required (it restarts the app).
    #[serde(default)]
    confirm: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum StrategyChoice {
    BlueGreen,
    Restart,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetHeaderArgs {
    /// Name of the app.
    app: String,
    /// Domain of the app (primary or alias) that the header applies to.
    domain: String,
    /// Name of the response header, such as `Access-Control-Allow-Origin`.
    name: String,
    /// Value to set; without it, the header is removed from the response.
    #[serde(default)]
    value: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UnsetHeaderArgs {
    /// Name of the app.
    app: String,
    /// Domain of the app that the rule belongs to.
    domain: String,
    /// Name of the response header.
    name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeployReleaseArgs {
    /// Name of the app.
    app: String,
    /// Tag of the release, or `latest` (default) for the latest published one.
    #[serde(default)]
    release: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AuditArgs {
    /// Records per page, from 1 to 200. Default 50.
    #[serde(default)]
    #[schemars(range(min = 1, max = 200))]
    limit: Option<u32>,
    /// Returns only records with an id lower than this one (next page).
    #[serde(default)]
    before_id: Option<i64>,
    /// Filters by exact actor, such as `mcp:agent` or `cli:root`.
    #[serde(default)]
    actor: Option<String>,
    /// Filters by operation, such as `app.stop`.
    #[serde(default)]
    operation: Option<String>,
    /// Filters by result: `applied`, `rejected`, `allowed` or `denied`.
    #[serde(default)]
    outcome: Option<String>,
}

/// Failure of a tool, with text for the agent. It is not a protocol failure.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// Arguments that do not fit the schema.
    BadArguments(String),
    /// The tool ran and did not succeed.
    Failed(String),
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, Failure> {
    serde_json::from_value(args).map_err(|error| Failure::BadArguments(error.to_string()))
}

/// The app name becomes a path segment: only a closed set of characters passes, so that `/`, `?`,
/// `#` and `..` never reach the URL.
pub fn valid_app_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_APP_NAME
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The domain becomes a path segment: only letters, digits, `.` and `-`.
fn checked_host(host: &str) -> Result<&str, Failure> {
    let valid = !host.is_empty()
        && host.len() <= MAX_HOST
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    if valid {
        Ok(host)
    } else {
        Err(Failure::BadArguments(
            tr(
                "domain must have 1 to 253 characters among letters, digits, '.' and '-'",
                "domain deve ter de 1 a 253 caracteres entre letras, números, '.' e '-'",
            )
            .to_string(),
        ))
    }
}

/// The header name becomes a path segment: only letters, digits and `-`. The allowed list is
/// checked by the daemon.
fn checked_header_name(name: &str) -> Result<&str, Failure> {
    let valid = !name.is_empty()
        && name.len() <= MAX_HEADER_NAME
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if valid {
        Ok(name)
    } else {
        Err(Failure::BadArguments(
            tr(
                "name must have 1 to 64 characters among letters, digits and '-'",
                "name deve ter de 1 a 64 caracteres entre letras, números e '-'",
            )
            .to_string(),
        ))
    }
}

fn checked_app(name: &str) -> Result<&str, Failure> {
    if valid_app_name(name) {
        Ok(name)
    } else {
        Err(Failure::BadArguments(
            tr(
                "app must have 1 to 64 characters among letters, digits, '-' and '_'",
                "app deve ter de 1 a 64 caracteres entre letras, números, '-' e '_'",
            )
            .to_string(),
        ))
    }
}

pub async fn run<G: Gateway>(
    gateway: &G,
    origin: Option<&http::request::Parts>,
    tool: Tool,
    args: Value,
) -> Result<Value, Failure> {
    match tool {
        Tool::ListApps => {
            parse_args::<NoArgs>(args)?;
            fetch(gateway, origin, ApiRequest::get("/v1/apps")).await
        }
        Tool::ShowApp => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            fetch(gateway, origin, ApiRequest::get(format!("/v1/apps/{app}"))).await
        }
        Tool::FleetStatus => {
            parse_args::<NoArgs>(args)?;
            let apps = fetch(gateway, origin, ApiRequest::get("/v1/apps")).await?;
            Ok(summarize_fleet(&apps))
        }
        Tool::AppHealth => {
            let args: HealthArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let range = match args.range.as_deref() {
                None => "24h",
                Some(range @ ("24h" | "7d" | "30d")) => range,
                Some(_) => {
                    return Err(Failure::BadArguments(
                        tr(
                            "range must be 24h, 7d or 30d",
                            "range deve ser 24h, 7d ou 30d",
                        )
                        .to_string(),
                    ));
                }
            };
            let request = ApiRequest::get(format!("/v1/apps/{app}/availability?range={range}"));
            fetch(gateway, origin, request).await
        }
        Tool::ListEvents => {
            let args: EventsArgs = parse_args(args)?;
            list_events(gateway, origin, args).await
        }
        Tool::DaemonStatus => {
            let args: DaemonArgs = parse_args(args)?;
            let range = match args.range.as_deref() {
                None => "1h",
                Some(range @ ("1h" | "24h" | "7d")) => range,
                Some(_) => {
                    return Err(Failure::BadArguments(
                        tr(
                            "range must be 1h, 24h or 7d",
                            "range deve ser 1h, 24h ou 7d",
                        )
                        .to_string(),
                    ));
                }
            };
            fetch(
                gateway,
                origin,
                ApiRequest::get(format!("/v1/daemon?range={range}")),
            )
            .await
        }
        Tool::StartApp => {
            let args: AppArgs = parse_args(args)?;
            control(gateway, origin, &args.app, "start").await
        }
        Tool::StopApp | Tool::RestartApp => {
            let args: ConfirmedAppArgs = parse_args(args)?;
            let (verb, action) = if tool == Tool::StopApp {
                ("stop", ControlAction::Stop)
            } else {
                ("restart", ControlAction::Restart)
            };
            confirmed_control(gateway, origin, args, verb, action).await
        }
        Tool::ListAudit => {
            let args: AuditArgs = parse_args(args)?;
            list_audit(gateway, origin, args).await
        }
        Tool::VerifyAudit => {
            parse_args::<NoArgs>(args)?;
            fetch(gateway, origin, ApiRequest::get("/v1/audit/verify")).await
        }
        Tool::Whoami => {
            parse_args::<NoArgs>(args)?;
            fetch(gateway, origin, ApiRequest::get("/v1/whoami")).await
        }
        Tool::SetDomain => {
            let args: DomainArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::put(
                format!("/v1/apps/{app}/domain"),
                Some(json!({ "domain": args.domain })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::UnsetDomain => {
            let args: ConfirmedAppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            require_confirm(app, args.confirm.as_deref(), "unset_domain")?;
            let request = ApiRequest::delete(format!("/v1/apps/{app}/domain"));
            fetch(gateway, origin, request).await
        }
        Tool::ProvisionDatabase => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::post(format!("/v1/apps/{app}/database"), None);
            fetch(gateway, origin, request).await
        }
        Tool::ShowDatabase => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::get(format!("/v1/apps/{app}/database"));
            fetch(gateway, origin, request).await
        }
        Tool::BackupDatabase => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::post(format!("/v1/apps/{app}/database/backups"), None);
            fetch(gateway, origin, request).await
        }
        Tool::ListBackups => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::get(format!("/v1/apps/{app}/database/backups"));
            fetch(gateway, origin, request).await
        }
        Tool::RestoreDatabase => {
            let args: RestoreArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            require_confirm(app, args.confirm.as_deref(), "restore_database")?;
            let request = ApiRequest::post(
                format!("/v1/apps/{app}/database/restore"),
                Some(json!({ "backup": args.backup, "confirm": app })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::RemoveApp => {
            let args: RemoveArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            require_confirm(app, args.confirm.as_deref(), "remove_app")?;
            let request = ApiRequest::delete_with(
                format!("/v1/apps/{app}"),
                Some(json!({ "confirm": app, "drop_database": args.drop_database })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::ScaleApp => {
            let args: ScaleArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::post(
                format!("/v1/apps/{app}/scale"),
                Some(json!({ "instances": args.instances, "confirm": args.confirm })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::DeployStrategy => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::get(format!("/v1/apps/{app}/deploy-strategy"));
            fetch(gateway, origin, request).await
        }
        Tool::SetDeployStrategy => {
            let args: SetStrategyArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::put(
                format!("/v1/apps/{app}/deploy-strategy"),
                Some(json!({ "strategy": args.strategy })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::DeployOptions => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::get(format!("/v1/apps/{app}/deploy-options"));
            fetch(gateway, origin, request).await
        }
        Tool::SetDeployOptions => {
            let args: SetDeployOptionsArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::put(
                format!("/v1/apps/{app}/deploy-options"),
                Some(json!({
                    "health_url": args.health_url,
                    "drain_secs": args.drain_secs,
                    "github": args.github,
                    "clear": args.clear,
                })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::SetLimits => {
            let args: SetLimitsArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            require_confirm(app, args.confirm.as_deref(), "set_limits")?;
            let request = ApiRequest::put(
                format!("/v1/apps/{app}/limits"),
                Some(json!({
                    "memory_max_mb": args.memory_max_mb,
                    "cpu_quota_percent": args.cpu_quota_percent,
                })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::ListHeaders => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::get(format!("/v1/apps/{app}/headers"));
            fetch(gateway, origin, request).await
        }
        Tool::SetHeader => {
            let args: SetHeaderArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let host = checked_host(&args.domain)?;
            let name = checked_header_name(&args.name)?;
            let request = ApiRequest::put(
                format!("/v1/apps/{app}/headers"),
                Some(json!({ "host": host, "name": name, "value": args.value })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::UnsetHeader => {
            let args: UnsetHeaderArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let host = checked_host(&args.domain)?;
            let name = checked_header_name(&args.name)?;
            let request = ApiRequest::delete(format!("/v1/apps/{app}/headers/{host}/{name}"));
            fetch(gateway, origin, request).await
        }
        Tool::DeployFromRelease => {
            let args: DeployReleaseArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let release = args.release.unwrap_or_else(|| "latest".to_string());
            let request = ApiRequest::post(
                format!("/v1/apps/{app}/releases/pull"),
                Some(json!({ "release": release })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::ListRemoteReleases => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::get(format!("/v1/apps/{app}/releases/remote"));
            fetch(gateway, origin, request).await
        }
        Tool::EnvHistory => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::get(format!("/v1/apps/{app}/env/history"));
            fetch(gateway, origin, request).await
        }
        Tool::EnvDiff => {
            let args: EnvDiffArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let path = match args.to {
                Some(to) => format!("/v1/apps/{app}/env/diff?from={}&to={to}", args.from),
                None => format!("/v1/apps/{app}/env/diff?from={}", args.from),
            };
            fetch(gateway, origin, ApiRequest::get(path)).await
        }
        Tool::ListEnv => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            fetch(
                gateway,
                origin,
                ApiRequest::get(format!("/v1/apps/{app}/env")),
            )
            .await
        }
        Tool::SetEnv => {
            let args: SetEnvArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            if args.set.is_empty() && args.unset.is_empty() {
                return Err(Failure::BadArguments(
                    tr(
                        "pass at least one variable in set or unset",
                        "informe ao menos uma variável em set ou unset",
                    )
                    .to_string(),
                ));
            }
            let request = ApiRequest::put(
                format!("/v1/apps/{app}/env"),
                Some(json!({ "set": args.set, "unset": args.unset, "restart": args.restart })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::ListReleases => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let request = ApiRequest::get(format!("/v1/apps/{app}/releases"));
            fetch(gateway, origin, request).await
        }
        Tool::RollbackRelease => {
            let args: RollbackReleaseArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            require_confirm(app, args.confirm.as_deref(), "rollback_release")?;
            let request = ApiRequest::post(
                format!("/v1/apps/{app}/rollback"),
                Some(json!({ "release": args.release })),
            );
            fetch(gateway, origin, request).await
        }
        Tool::ReadLogs => {
            let args: LogsArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            let mut path = format!("/v1/apps/{app}/logs");
            let mut query = Vec::new();
            if let Some(lines) = args.lines {
                query.push(format!("lines={lines}"));
            }
            if let Some(since) = &args.since {
                if !plain_query_value(since) {
                    return Err(Failure::BadArguments(
                        tr("since has an invalid value", "since com valor inválido").to_string(),
                    ));
                }
                query.push(format!("since={since}"));
            }
            if !query.is_empty() {
                path.push('?');
                path.push_str(&query.join("&"));
            }
            fetch(gateway, origin, ApiRequest::get(path)).await
        }
        Tool::PlanConfig => {
            let args: PlanConfigArgs = parse_args(args)?;
            let request = ApiRequest::post_text("/v1/declarative/plan", args.config);
            fetch(gateway, origin, request).await
        }
        Tool::ApplyConfig => {
            let args: ApplyConfigArgs = parse_args(args)?;
            let path = if args.confirm {
                "/v1/declarative/apply?confirm=true"
            } else {
                "/v1/declarative/apply"
            };
            fetch(gateway, origin, ApiRequest::post_text(path, args.config)).await
        }
        Tool::ExportConfig => {
            let args: AppArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            fetch(
                gateway,
                origin,
                ApiRequest::get(format!("/v1/apps/{app}/export")),
            )
            .await
        }
        Tool::EnvRollback => {
            let args: EnvRollbackArgs = parse_args(args)?;
            let app = checked_app(&args.app)?;
            require_confirm(app, args.confirm.as_deref(), "env_rollback")?;
            let request = ApiRequest::post(
                format!("/v1/apps/{app}/env/rollback"),
                Some(json!({ "version": args.version, "confirm": app, "restart": args.restart })),
            );
            fetch(gateway, origin, request).await
        }
    }
}

async fn fetch<G: Gateway>(
    gateway: &G,
    origin: Option<&http::request::Parts>,
    request: ApiRequest,
) -> Result<Value, Failure> {
    let reply = gateway
        .call(origin, request)
        .await
        .map_err(Failure::Failed)?;
    into_result(reply)
}

fn into_result(reply: ApiReply) -> Result<Value, Failure> {
    if (200..300).contains(&reply.status) {
        return Ok(reply.body);
    }
    Err(Failure::Failed(describe_error(&reply)))
}

/// `code: message`, from the API error body; the stable code comes first so the agent can branch on
/// it.
fn describe_error(reply: &ApiReply) -> String {
    let code = reply.body.get("code").and_then(Value::as_str);
    let message = reply.body.get("message").and_then(Value::as_str);
    match (code, message) {
        (Some(code), Some(message)) => format!("{code}: {message}"),
        _ => tr!(
            "the daemon answered {}",
            "o daemon respondeu {}",
            reply.status
        ),
    }
}

async fn control<G: Gateway>(
    gateway: &G,
    origin: Option<&http::request::Parts>,
    app: &str,
    verb: &str,
) -> Result<Value, Failure> {
    let app = checked_app(app)?;
    let request = ApiRequest::post(format!("/v1/apps/{app}/{verb}"), None);
    fetch(gateway, origin, request).await
}

/// Local refusal of a destructive action without `confirm`. The daemon's refusal endpoint only
/// knows the control actions (`ControlAction`), so these refusals do not go into the trail.
fn require_confirm(app: &str, confirm: Option<&str>, tool: &str) -> Result<(), Failure> {
    if confirm == Some(app) {
        return Ok(());
    }
    Err(Failure::Failed(tr!(
        "refused: {tool} is destructive and requires confirm equal to the app name. Send \
         it again with confirm: \"{app}\".",
        "recusado: {tool} é destrutivo e exige confirm igual ao nome da app. Reenvie com \
         confirm: \"{app}\"."
    )))
}

async fn confirmed_control<G: Gateway>(
    gateway: &G,
    origin: Option<&http::request::Parts>,
    args: ConfirmedAppArgs,
    verb: &str,
    action: ControlAction,
) -> Result<Value, Failure> {
    let app = checked_app(&args.app)?;
    if args.confirm.as_deref() == Some(app) {
        return control(gateway, origin, app, verb).await;
    }
    // Only the HTTP transport has an origin. Over stdio the actor is the user of the socket, for whom
    // the daemon does not record refusals: this one stays here.
    if origin.is_none() {
        return Err(control_refused(app, verb));
    }
    let refusal = McpRefusal {
        app: app.to_string(),
        action,
    };
    let body = serde_json::to_value(&refusal).map_err(|_| {
        Failure::Failed(tr("could not build the refusal", "falha ao montar a recusa").to_string())
    })?;
    // Only a refusal recorded in the trail reaches the agent as a refusal; if the app is not
    // visible or the audit failed, the agent gets the real API error.
    fetch(gateway, origin, ApiRequest::post(REFUSAL_PATH, Some(body))).await?;
    Err(control_refused(app, verb))
}

fn control_refused(app: &str, verb: &str) -> Failure {
    Failure::Failed(tr!(
        "refused: {verb} is destructive and requires confirm equal to the app name. Send \
         it again with confirm: \"{app}\".",
        "recusado: {verb} é destrutivo e exige confirm igual ao nome da app. Reenvie com \
         confirm: \"{app}\"."
    ))
}

/// A query value with only characters that need no escaping (no `+`, `&`, `#`, space).
fn plain_query_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b':'))
}

async fn list_events<G: Gateway>(
    gateway: &G,
    origin: Option<&http::request::Parts>,
    args: EventsArgs,
) -> Result<Value, Failure> {
    let limit = args.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(Failure::BadArguments(
            tr(
                "limit must be between 1 and 200",
                "limit deve estar entre 1 e 200",
            )
            .to_string(),
        ));
    }
    let mut path = match args.app.as_deref() {
        Some(app) => format!("/v1/apps/{}/events?limit={limit}", checked_app(app)?),
        None => format!("/v1/events?limit={limit}"),
    };
    if let Some(since) = &args.since {
        if !plain_query_value(since) {
            return Err(Failure::BadArguments(
                tr(
                    "since must be a window (10m, 2h, 1d) or an RFC 3339 instant in UTC",
                    "since deve ser uma janela (10m, 2h, 1d) ou um instante RFC 3339 em UTC",
                )
                .to_string(),
            ));
        }
        path.push_str(&format!("&since={since}"));
    }
    if !args.types.is_empty() {
        if !args.types.iter().all(|t| plain_query_value(t)) {
            return Err(Failure::BadArguments(
                tr("types has an invalid value", "types com valor inválido").to_string(),
            ));
        }
        path.push_str(&format!("&types={}", args.types.join(",")));
    }
    if let Some(before) = args.before_id {
        path.push_str(&format!("&before_id={before}"));
    }
    fetch(gateway, origin, ApiRequest::get(path)).await
}

async fn list_audit<G: Gateway>(
    gateway: &G,
    origin: Option<&http::request::Parts>,
    args: AuditArgs,
) -> Result<Value, Failure> {
    let limit = args.limit.unwrap_or(DEFAULT_AUDIT_LIMIT);
    if !(1..=MAX_AUDIT_LIMIT).contains(&limit) {
        return Err(Failure::BadArguments(tr!(
            "limit must be between 1 and {MAX_AUDIT_LIMIT}",
            "limit deve estar entre 1 e {MAX_AUDIT_LIMIT}"
        )));
    }
    let mut path = format!("/v1/audit?limit={limit}");
    if let Some(before) = args.before_id {
        path.push_str(&format!("&before_id={before}"));
    }
    for (name, value) in [
        ("actor", &args.actor),
        ("operation", &args.operation),
        ("outcome", &args.outcome),
    ] {
        if let Some(value) = value {
            if !plain_query_value(value) {
                return Err(Failure::BadArguments(tr!(
                    "{name} has an invalid value",
                    "{name} com valor inválido"
                )));
            }
            path.push_str(&format!("&{name}={value}"));
        }
    }
    fetch(gateway, origin, ApiRequest::get(path)).await
}

fn summarize_fleet(apps: &Value) -> Value {
    let list = apps
        .get("apps")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let count = |state: &str| {
        list.iter()
            .filter(|app| app.get("observed_state").and_then(Value::as_str) == Some(state))
            .count()
    };
    let summary: Vec<Value> = list
        .iter()
        .map(|app| {
            json!({
                "name": app.get("name"),
                "desired_state": app.get("desired_state"),
                "observed_state": app.get("observed_state"),
                "current_release": app.get("current_release"),
                "memory_bytes": app.get("memory_bytes"),
            })
        })
        .collect();
    json!({
        "total": list.len(),
        "running": count("running"),
        "stopped": count("stopped"),
        "failed": count("failed"),
        "apps": summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_names_cannot_escape_the_path() {
        assert!(valid_app_name("minha-app_2"));
        for bad in ["", "a/b", "..", "a?x=1", "a#b", "a b", &"x".repeat(65)] {
            assert!(!valid_app_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn hosts_and_header_names_cannot_escape_the_path() {
        assert!(checked_host("media.exemplo.com").is_ok());
        assert!(checked_header_name("Access-Control-Allow-Origin").is_ok());
        for bad in ["", "a/b", "..x/", "a?x=1", "a#b", "a b", &"x".repeat(254)] {
            assert!(checked_host(bad).is_err(), "{bad:?}");
        }
        for bad in ["", "a/b", "a.b", "a:b", "a b", &"x".repeat(65)] {
            assert!(checked_header_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn every_tool_round_trips_by_name() {
        for tool in ALL {
            assert_eq!(Tool::parse(tool.name()), Some(tool));
        }
        assert_eq!(Tool::parse("rm_rf"), None);
    }

    #[test]
    fn fleet_summary_counts_states() {
        let apps = json!({"apps": [
            {"name": "a", "observed_state": "running"},
            {"name": "b", "observed_state": "failed"},
            {"name": "c", "observed_state": "stopped"},
        ]});
        let summary = summarize_fleet(&apps);
        assert_eq!(summary["total"], 3);
        assert_eq!(summary["running"], 1);
        assert_eq!(summary["failed"], 1);
    }

    fn descriptions(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(text)) = map.get("description") {
                    found.push(text.clone());
                }
                map.values().for_each(|value| descriptions(value, found));
            }
            Value::Array(items) => items.iter().for_each(|value| descriptions(value, found)),
            _ => {}
        }
    }

    #[test]
    fn every_argument_has_a_description_in_portuguese() {
        let mut found = Vec::new();
        for tool in ALL {
            descriptions(&Value::Object(tool.input_schema()), &mut found);
        }
        assert!(found.len() > 50, "{}", found.len());
        for text in found {
            assert!(
                ARGUMENT_TEXTS.iter().any(|(en, _)| *en == text),
                "no translation: {text}"
            );
        }
        let mut schema = Value::Object(Tool::ListEvents.input_schema());
        translate_descriptions(&mut schema);
        assert_eq!(
            schema["properties"]["limit"]["description"],
            "Quantos eventos (1 a 200; padrão 50)."
        );
    }
}
