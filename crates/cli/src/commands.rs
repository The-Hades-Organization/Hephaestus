//! Command execution: builds the request, calls the daemon and prints the result.
//!
//! Each command writes to `out`; with `--json` one JSON object comes out per command (one per line
//! in `logs -f` and `audit export`), with the API types as they are on the wire.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use hephaestus_api::tr;
use hephaestus_api::{
    AppList, AppView, ApplyReport, AuditPage, AvailabilityRange, AvailabilityReport, BackupList,
    BackupView, ControlAction, CreateAppRequest, DaemonStatus, DatabaseView, DeployOption,
    DeployOptionsRequest, DeployOptionsView, DeployOutcome, DeployReport, DeployStrategy,
    DeployStrategyRequest, DeployStrategyView, DomainList, DomainRequest, EffectView, EnvChange,
    EnvDiffView, EnvHistoryView, EnvRollbackRequest, EnvRollbackView, EnvView, EventKind,
    EventPage, ExportView, GithubOptions, GrantChange, GrantList, GrantSubject, GrantTarget,
    GrantView, HEADER_ARCH, HEADER_SHA256, HEADER_VERSION, HeaderList, HeaderRequest, Health,
    LimitsRequest, LogLine, LogPage, PlanReport, PullReleaseRequest, ReleaseList,
    RemoteReleaseList, RemoveAppReport, RemoveAppRequest, RestoreRequest, RestoreView,
    RollbackRequest, ScaleRequest, StepStatus, VerifyReport, WhoAmI,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::cli::{
    AddGrantArgs, AppsCommand, AuditCommand, AuditFilterArgs, Cli, Command, CreateArgs, DbCommand,
    DeployArgs, DeployOptionsArgs, DomainCommand, EnvCommand, EnvImportArgs, EnvRollbackArgs,
    EnvSetArgs, EnvUnsetArgs, EventsArgs, ExportFormat, GrantsAdd, GrantsCommand, GrantsRemove,
    HeaderCommand, HealthArgs, LogsArgs, PeersCommand, RemoveArgs, RestoreArgs, RollbackArgs,
};
use crate::client::Client;
use crate::error::CliError;
use crate::render;
use crate::trail::{self, Bounds, Filter};

/// Size cap of the configuration file that `plan` and `apply` read; the daemon checks its own.
const MAX_CONFIG_BYTES: u64 = 64 * 1024;

/// Cap on what `env set --stdin` reads: an env file fits with room to spare, a whole disk does not.
const MAX_STDIN_BYTES: u64 = 1024 * 1024;

pub fn run(cli: &Cli, out: &mut dyn Write) -> Result<(), CliError> {
    if let Command::Peers(command) = &cli.command {
        return peers(
            cli,
            command,
            &mut Printer {
                json: cli.json,
                out,
            },
        );
    }
    let client = match &cli.host {
        None => Client::new(&cli.socket),
        Some(name) => Client::for_peer(peer_client(cli, name)?),
    };
    let mut printer = Printer {
        json: cli.json,
        out,
    };
    match &cli.command {
        Command::Daemon { .. } | Command::Version | Command::Mcp | Command::Peers(_) => {
            Err(CliError::Usage(
                tr(
                    "daemon, version and mcp do not go through here",
                    "daemon, version e mcp não passam por aqui",
                )
                .to_string(),
            ))
        }
        Command::Status => status(&client, &mut printer),
        Command::Whoami => {
            let me: WhoAmI = client.get("/v1/whoami")?;
            printer.show(&me, &render::whoami(&me))
        }
        Command::Apps(command) => apps(&client, command, &mut printer),
        Command::Start { app } => control(&client, app, ControlAction::Start, &mut printer),
        Command::Stop { app } => control(&client, app, ControlAction::Stop, &mut printer),
        Command::Restart { app } => control(&client, app, ControlAction::Restart, &mut printer),
        Command::Deploy(args) => deploy(&client, args, &mut printer),
        Command::Rollback(args) => rollback(&client, args, &mut printer),
        Command::DeployStrategy { app, strategy } => {
            deploy_strategy(&client, app, strategy.as_deref(), &mut printer)
        }
        Command::DeployOptions(args) => deploy_options(&client, args, &mut printer),
        Command::Releases { app, remote } => releases(&client, app, *remote, &mut printer),
        Command::Env(command) => env(&client, command, &mut printer),
        Command::Domain(command) => domain(&client, command, &mut printer),
        Command::Db(command) => db(&client, command, &mut printer),
        Command::Plan { file } => plan(&client, file, &mut printer),
        Command::Apply { file, yes } => apply(&client, file, *yes, &mut printer),
        Command::Export { app } => export_config(&client, app, &mut printer),
        Command::Logs(args) => logs(&client, args, &mut printer),
        Command::Health(args) => health(&client, args, &mut printer),
        Command::Events(args) => events(&client, args, &mut printer),
        Command::Audit(command) => audit(&client, command, &mut printer),
        Command::Grants(command) => grants(&client, command, &mut printer),
    }
}

/// The config's `[[peers]]`, already validated by the same code that validates them at daemon startup.
fn load_peers(cli: &Cli) -> Result<hephaestus_peer::Peers, CliError> {
    let config = hephaestus_daemon::config::Config::load(&cli.peers_config).map_err(|error| {
        CliError::Usage(tr!(
            "could not read {}: {error}",
            "não consegui ler {}: {error}",
            cli.peers_config.display()
        ))
    })?;
    hephaestus_peer::Peers::new(config.peers).map_err(CliError::from)
}

/// User who acts, for the peer's trail (`peer:<host>/<user>`); `interface` is `cli` or `mcp`.
fn origin_user_of(interface: &str) -> String {
    std::env::var("USER")
        .ok()
        .filter(|user| !user.is_empty())
        .map_or_else(
            || interface.to_string(),
            |user| label_safe(&format!("{interface}-{user}")),
        )
}

/// The peer only accepts an actor label with letters, digits, `.`, `_` and `-` (up to 64): the rest
/// becomes `_`.
fn label_safe(text: &str) -> String {
    text.chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn origin_user() -> String {
    origin_user_of("cli")
}

/// Peers that `hephaestus mcp` offers in the `host` argument. Without a config file or without `[[peers]]`
/// the server goes on with only the local host; a config that exists and does not load is an error.
pub fn mcp_peers(cli: &Cli) -> Result<Option<std::sync::Arc<hephaestus_mcp::PeerHosts>>, CliError> {
    if !cli.peers_config.exists() {
        return Ok(None);
    }
    let peers = load_peers(cli)?;
    if peers.is_empty() {
        return Ok(None);
    }
    Ok(Some(std::sync::Arc::new(hephaestus_mcp::PeerHosts::new(
        peers,
        origin_user_of("mcp"),
    ))))
}

fn peer_client(cli: &Cli, name: &str) -> Result<hephaestus_peer::PeerClient, CliError> {
    let peers = load_peers(cli)?;
    let config = peers
        .get(name)
        .ok_or_else(|| CliError::Usage(tr!("unknown peer: {name}", "par desconhecido: {name}")))?;
    hephaestus_peer::PeerClient::new(config, &origin_user()).map_err(CliError::from)
}

fn peers(cli: &Cli, command: &PeersCommand, printer: &mut Printer<'_>) -> Result<(), CliError> {
    let peers = load_peers(cli)?;
    match command {
        PeersCommand::List => {
            let rows: Vec<serde_json::Value> = peers
                .iter()
                .map(|peer| {
                    serde_json::json!({
                        "name": peer.name,
                        "url": peer.url,
                        "timeout_secs": peer.timeout_secs,
                        "pinned": peer.ca_file.is_some(),
                    })
                })
                .collect();
            let text = if rows.is_empty() {
                tr("no peers configured\n", "nenhum par configurado\n").to_string()
            } else {
                peers
                    .iter()
                    .map(|peer| format!("{}  {}\n", peer.name, peer.url))
                    .collect()
            };
            printer.show(&serde_json::json!({ "peers": rows }), &text)
        }
        PeersCommand::Status => {
            let user = origin_user();
            let statuses: Vec<hephaestus_peer::PeerStatus> = peers
                .iter()
                .map(|peer| match hephaestus_peer::PeerClient::new(peer, &user) {
                    Ok(client) => client.probe(),
                    Err(error) => hephaestus_peer::PeerStatus {
                        name: peer.name.clone(),
                        reachable: false,
                        latency_ms: 0,
                        version: None,
                        error: Some(error.short()),
                    },
                })
                .collect();
            let text: String = statuses
                .iter()
                .map(|status| {
                    if status.reachable {
                        format!(
                            "{}  ok  {} ms  {}\n",
                            status.name,
                            status.latency_ms,
                            status.version.as_deref().unwrap_or("?")
                        )
                    } else {
                        tr!(
                            "{}  down  {}\n",
                            "{}  fora do ar  {}\n",
                            status.name,
                            status
                                .error
                                .as_deref()
                                .unwrap_or(tr("no detail", "sem detalhe"))
                        )
                    }
                })
                .collect();
            printer.show(&serde_json::json!({ "peers": statuses }), &text)?;
            let down = statuses.iter().filter(|status| !status.reachable).count();
            if down > 0 {
                return Err(CliError::Unreachable(tr!(
                    "{down} peer(s) down",
                    "{down} par(es) fora do ar"
                )));
            }
            Ok(())
        }
    }
}

struct Printer<'a> {
    json: bool,
    out: &'a mut dyn Write,
}

impl Printer<'_> {
    /// One value: compact JSON with `--json`, the human text without it.
    fn show(&mut self, value: &impl Serialize, text: &str) -> Result<(), CliError> {
        if self.json {
            let line = serde_json::to_string(value).map_err(|error| {
                CliError::Protocol(tr!(
                    "could not build the output: {error}",
                    "não consegui montar a saída: {error}"
                ))
            })?;
            self.line(&line)
        } else {
            self.line(text.trim_end_matches('\n'))
        }
    }

    fn line(&mut self, text: &str) -> Result<(), CliError> {
        writeln!(self.out, "{text}")
            .and_then(|()| self.out.flush())
            .map_err(|error| {
                CliError::Protocol(tr!(
                    "could not write the output: {error}",
                    "não consegui escrever a saída: {error}"
                ))
            })
    }
}

/// A value that becomes a path or query segment without escaping from it.
fn encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn app_path(app: &str, tail: &str) -> String {
    format!("/v1/apps/{}{tail}", encode(app))
}

fn read_config(file: &Path) -> Result<String, CliError> {
    let shown = file.display();
    let handle = File::open(file).map_err(|error| {
        CliError::File(tr!(
            "could not open {shown}: {error}",
            "não consegui abrir {shown}: {error}"
        ))
    })?;
    let mut text = String::new();
    handle
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|error| {
            CliError::File(tr!(
                "could not read {shown}: {error}",
                "não consegui ler {shown}: {error}"
            ))
        })?;
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(CliError::File(tr!(
            "{shown} is over {MAX_CONFIG_BYTES} bytes",
            "{shown} passa de {MAX_CONFIG_BYTES} bytes"
        )));
    }
    Ok(text)
}

fn plan(client: &Client, file: &Path, printer: &mut Printer<'_>) -> Result<(), CliError> {
    let text = read_config(file)?;
    let report: PlanReport = client.post_text("/v1/declarative/plan", &text)?;
    printer.show(&report, &render::plan_report(&report))?;
    if report.has_changes() {
        return Err(CliError::PlanDiffers);
    }
    Ok(())
}

fn apply(
    client: &Client,
    file: &Path,
    confirmed: bool,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    let text = read_config(file)?;
    let path = if confirmed {
        "/v1/declarative/apply?confirm=true"
    } else {
        "/v1/declarative/apply"
    };
    let report: ApplyReport = client.post_text(path, &text)?;
    printer.show(&report, &render::apply_report(&report))?;
    let failed = report
        .steps
        .iter()
        .filter(|step| step.status == StepStatus::Failed)
        .count();
    if report.audit_failed {
        return Err(CliError::ApplyIncomplete(
            tr(
                "the steps were applied, but the audit record of the apply was not written",
                "os passos foram aplicados, mas a auditoria do apply não foi gravada",
            )
            .to_string(),
        ));
    }
    if failed > 0 {
        return Err(CliError::ApplyIncomplete(
            tr(
                "the apply stopped at a step that failed; run it again after fixing the cause",
                "o apply parou num passo que falhou; rode de novo depois de corrigir",
            )
            .to_string(),
        ));
    }
    if !report.complete {
        return Err(CliError::ApplySkipped(
            tr(
                "the apply skipped a field that does not apply to an existing app; see the \
             skipped steps",
                "o apply pulou campo que não se aplica a um app existente; veja os passos pulados",
            )
            .to_string(),
        ));
    }
    Ok(())
}

fn export_config(client: &Client, app: &str, printer: &mut Printer<'_>) -> Result<(), CliError> {
    let view: ExportView = client.get(&app_path(app, "/export"))?;
    printer.show(&view, &view.toml)
}

fn status(client: &Client, printer: &mut Printer<'_>) -> Result<(), CliError> {
    #[derive(Serialize)]
    struct Status {
        health: Health,
        whoami: WhoAmI,
        #[serde(skip_serializing_if = "Option::is_none")]
        daemon: Option<DaemonStatus>,
    }
    let status = Status {
        health: client.get("/v1/health")?,
        whoami: client.get("/v1/whoami")?,
        // Without `system.read` the daemon answers 403: the block goes away, the rest of the status goes on.
        daemon: match client.get::<DaemonStatus>("/v1/daemon?range=1h") {
            Ok(daemon) => Some(daemon),
            Err(CliError::Server { status: 403, .. }) => None,
            Err(error) => return Err(error),
        },
    };
    let text = render::status(&status.health, &status.whoami, status.daemon.as_ref());
    printer.show(&status, &text)
}

fn apps(client: &Client, command: &AppsCommand, printer: &mut Printer<'_>) -> Result<(), CliError> {
    match command {
        AppsCommand::List => {
            let list: AppList = client.get("/v1/apps")?;
            printer.show(&list, &render::app_table(&list.apps))
        }
        AppsCommand::Show { app } => {
            let view: AppView = client.get(&app_path(app, ""))?;
            printer.show(&view, &render::app_detail(&view))
        }
        AppsCommand::Create(args) => {
            let view: AppView = client.send_json("POST", "/v1/apps", &create_request(args))?;
            printer.show(&view, &render::app_detail(&view))
        }
        AppsCommand::Remove(args) => {
            let request = remove_request(args)?;
            let report: RemoveAppReport =
                client.send_json_slow("DELETE", &app_path(&args.app, ""), &request)?;
            printer.show(&report, &render::remove_report(&report))
        }
        AppsCommand::Scale(args) => {
            let request = ScaleRequest {
                instances: args.instances,
                confirm: args.confirm.clone(),
            };
            let view: AppView =
                client.send_json_slow("POST", &app_path(&args.app, "/scale"), &request)?;
            printer.show(&view, &render::app_detail(&view))
        }
        AppsCommand::Limits(args) => {
            let request = LimitsRequest {
                memory_max_mb: args.memory_mb,
                cpu_quota_percent: args.cpu_percent,
            };
            if request.memory_max_mb.is_none() && request.cpu_quota_percent.is_none() {
                return Err(CliError::Usage(
                    tr(
                        "pass --memory-mb, --cpu-percent or both",
                        "informe --memory-mb, --cpu-percent ou os dois",
                    )
                    .to_string(),
                ));
            }
            let view: AppView =
                client.send_json_slow("PUT", &app_path(&args.app, "/limits"), &request)?;
            printer.show(&view, &render::app_detail(&view))
        }
    }
}

/// Without a change flag, it reads; with one, it writes only what was asked.
fn deploy_options(
    client: &Client,
    args: &DeployOptionsArgs,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    let path = app_path(&args.app, "/deploy-options");
    let request = deploy_options_request(args)?;
    let view: DeployOptionsView = if request == DeployOptionsRequest::default() {
        client.get(&path)?
    } else {
        client.send_json("PUT", &path, &request)?
    };
    printer.show(&view, &render::deploy_options_view(&view))
}

fn deploy_options_request(args: &DeployOptionsArgs) -> Result<DeployOptionsRequest, CliError> {
    let github = match (&args.github_repo, &args.asset_pattern) {
        (Some(repo), Some(pattern)) => Some(GithubOptions {
            repo: repo.clone(),
            asset_pattern: pattern.clone(),
            checksums_name: args.checksums_name.clone(),
        }),
        _ => None,
    };
    let clear = args
        .clear
        .iter()
        .map(|field| {
            DeployOption::parse(field).ok_or_else(|| {
                CliError::Usage(tr!(
                    "--clear does not take `{field}`",
                    "--clear não aceita `{field}`"
                ))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(DeployOptionsRequest {
        health_url: args.health_url.clone(),
        drain_secs: args.drain_secs,
        github,
        clear,
    })
}

/// The removal is destructive: without a `--confirm` equal to the app's name, it does not even
/// reach the daemon.
fn remove_request(args: &RemoveArgs) -> Result<RemoveAppRequest, CliError> {
    if args.confirm.as_deref() != Some(args.app.as_str()) {
        return Err(CliError::ConfirmationRefused(tr!(
            "removing {app} deletes the app from the server: repeat the name with --confirm {app}",
            "remover {app} apaga o app do servidor: repita o nome com --confirm {app}",
            app = args.app
        )));
    }
    Ok(RemoveAppRequest {
        confirm: args.app.clone(),
        drop_database: args.drop_database,
    })
}

fn create_request(args: &CreateArgs) -> CreateAppRequest {
    CreateAppRequest {
        name: args.name.clone(),
        port: args.port,
        linux_user: args.linux_user.clone(),
        memory_max_mb: args.memory_mb,
        cpu_quota_percent: args.cpu_percent,
        domain: args.domain.clone(),
        workdir_data: args.workdir_data,
    }
}

fn control(
    client: &Client,
    app: &str,
    action: ControlAction,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    let verb = match action {
        ControlAction::Start => "start",
        ControlAction::Stop => "stop",
        ControlAction::Restart => "restart",
        _ => {
            return Err(CliError::Usage(
                tr("unknown action", "ação desconhecida").to_string(),
            ));
        }
    };
    let view: AppView = client.post_slow(&app_path(app, &format!("/{verb}")))?;
    printer.show(&view, &render::app_detail(&view))
}

fn deploy(client: &Client, args: &DeployArgs, printer: &mut Printer<'_>) -> Result<(), CliError> {
    if let Some(release) = &args.from_release {
        let request = PullReleaseRequest {
            release: release.clone(),
        };
        let report: DeployReport =
            client.send_json_slow("POST", &app_path(&args.app, "/releases/pull"), &request)?;
        return show_deploy(&report, printer);
    }
    let (Some(binary), Some(version)) = (&args.binary, &args.version) else {
        return Err(CliError::Usage(
            tr(
                "pass the binary and --version, or --from-release",
                "informe o binário e --version, ou --from-release",
            )
            .to_string(),
        ));
    };
    let (sha256, arch, size) = inspect_binary(binary)?;
    let mut file = File::open(binary).map_err(|error| file_error(binary, &error))?;
    let report: DeployReport = client.upload(
        &app_path(&args.app, "/releases"),
        &[
            (HEADER_VERSION, version),
            (HEADER_SHA256, &sha256),
            (HEADER_ARCH, arch),
        ],
        &mut file,
        size,
    )?;
    show_deploy(&report, printer)
}

fn rollback(
    client: &Client,
    args: &RollbackArgs,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    let request = RollbackRequest {
        release: args.release.clone(),
    };
    let report: DeployReport =
        client.send_json_slow("POST", &app_path(&args.app, "/rollback"), &request)?;
    show_deploy(&report, printer)
}

fn deploy_strategy(
    client: &Client,
    app: &str,
    chosen: Option<&str>,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    let path = app_path(app, "/deploy-strategy");
    let view: DeployStrategyView = match chosen {
        None => client.get(&path)?,
        Some(text) => {
            let strategy = match text {
                "default" => None,
                other => Some(DeployStrategy::parse(other).ok_or_else(|| {
                    CliError::Usage(
                        tr(
                            "strategy: blue_green, restart or default",
                            "estratégia: blue_green, restart ou default",
                        )
                        .to_string(),
                    )
                })?),
            };
            client.send_json("PUT", &path, &DeployStrategyRequest { strategy })?
        }
    };
    printer.show(&view, &render::strategy_view(&view))
}

/// Shows the report and, if the requested release did not become active, exits with an error:
/// scripts and CI must not read an automatic rollback as success.
fn show_deploy(report: &DeployReport, printer: &mut Printer<'_>) -> Result<(), CliError> {
    printer.show(report, &render::deploy_report(report))?;
    if report.outcome == DeployOutcome::Activated {
        return Ok(());
    }
    Err(CliError::DeployFailed(
        report.reason.clone().unwrap_or_else(|| {
            tr(
                "the requested release did not become active",
                "a release pedida não ficou ativa",
            )
            .to_string()
        }),
    ))
}

fn releases(
    client: &Client,
    app: &str,
    remote: bool,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    if remote {
        let list: RemoteReleaseList = client.get(&app_path(app, "/releases/remote"))?;
        return printer.show(&list, &render::remote_release_table(&list));
    }
    let list: ReleaseList = client.get(&app_path(app, "/releases"))?;
    printer.show(&list, &render::release_table(&list.releases))
}

fn file_error(path: &Path, error: &std::io::Error) -> CliError {
    CliError::Usage(tr!(
        "could not read {}: {error}",
        "não consegui ler {}: {error}",
        path.display()
    ))
}

/// sha256, architecture (from the ELF header, not from the local machine) and size of the binary.
fn inspect_binary(path: &Path) -> Result<(String, &'static str, u64), CliError> {
    let mut file = File::open(path).map_err(|error| file_error(path, &error))?;
    let metadata = file.metadata().map_err(|error| file_error(path, &error))?;
    if !metadata.is_file() {
        return Err(CliError::Usage(tr!(
            "{} is not a file",
            "{} não é um arquivo",
            path.display()
        )));
    }
    let mut header = [0_u8; 20];
    file.read_exact(&mut header).map_err(|_| {
        CliError::Usage(tr!(
            "{} is not an ELF binary",
            "{} não é um binário ELF",
            path.display()
        ))
    })?;
    let arch = elf_arch(&header).ok_or_else(|| {
        CliError::Usage(tr!(
            "{} is not a Linux ELF for x86_64 or aarch64",
            "{} não é um ELF Linux de x86_64 ou aarch64",
            path.display()
        ))
    })?;
    let mut hasher = Sha256::new();
    hasher.update(header);
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|error| file_error(path, &error))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let sha256 = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((sha256, arch, metadata.len()))
}

/// `e_machine` of the little-endian ELF64 header.
fn elf_arch(header: &[u8; 20]) -> Option<&'static str> {
    if &header[..4] != b"\x7fELF" || header[4] != 2 || header[5] != 1 {
        return None;
    }
    match u16::from_le_bytes([header[18], header[19]]) {
        0x3E => Some("x86_64"),
        0xB7 => Some("aarch64"),
        _ => None,
    }
}

fn env(client: &Client, command: &EnvCommand, printer: &mut Printer<'_>) -> Result<(), CliError> {
    match command {
        EnvCommand::Get { app } => {
            let view: EnvView = client.get(&app_path(app, "/env"))?;
            printer.show(&view, &render::env_view(&view))
        }
        EnvCommand::Set(args) => {
            let change = env_set_change(args, &mut std::io::stdin().lock())?;
            send_env_change(client, &args.app, &change, printer)
        }
        EnvCommand::Unset(args) => {
            send_env_change(client, &args.app, &env_unset_change(args), printer)
        }
        EnvCommand::Import(args) => env_import(client, args, printer),
        EnvCommand::History { app } => {
            let view: EnvHistoryView = client.get(&app_path(app, "/env/history"))?;
            printer.show(&view, &render::env_history(&view))
        }
        EnvCommand::Diff { app, from, to } => {
            let tail = match to {
                Some(to) => format!("/env/diff?from={from}&to={to}"),
                None => format!("/env/diff?from={from}"),
            };
            let view: EnvDiffView = client.get(&app_path(app, &tail))?;
            printer.show(&view, &render::env_diff(&view))
        }
        EnvCommand::Rollback(args) => {
            let request = env_rollback_request(args)?;
            let view: EnvRollbackView =
                client.send_json("POST", &app_path(&args.app, "/env/rollback"), &request)?;
            printer.show(&view, &render::env_rollback(&view))
        }
    }
}

/// The rollback replaces all the variables: without a `--confirm` equal to the app's name, it does
/// not even reach the daemon.
fn env_rollback_request(args: &EnvRollbackArgs) -> Result<EnvRollbackRequest, CliError> {
    if args.confirm.as_deref() != Some(args.app.as_str()) {
        return Err(CliError::ConfirmationRefused(tr!(
            "the rollback replaces every variable of {app}: repeat the name with --confirm {app}",
            "o rollback troca todas as variáveis de {app}: repita o nome com --confirm {app}",
            app = args.app
        )));
    }
    Ok(EnvRollbackRequest {
        version: args.version,
        confirm: args.app.clone(),
        restart: args.restart,
    })
}

fn send_env_change(
    client: &Client,
    app: &str,
    change: &EnvChange,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    let view: EnvView = client.send_json("PUT", &app_path(app, "/env"), change)?;
    printer.show(&view, &render::env_view(&view))
}

fn env_set_change(args: &EnvSetArgs, stdin: &mut impl Read) -> Result<EnvChange, CliError> {
    let mut set = BTreeMap::new();
    for pair in &args.pairs {
        let (key, value) = split_pair(pair)?;
        set.insert(key, value);
    }
    if args.stdin {
        let mut text = String::new();
        let read = stdin
            .take(MAX_STDIN_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|error| {
                CliError::Usage(tr!(
                    "could not read standard input: {error}",
                    "não consegui ler a entrada padrão: {error}"
                ))
            })?;
        if read as u64 > MAX_STDIN_BYTES {
            return Err(CliError::Usage(tr!(
                "standard input is over {MAX_STDIN_BYTES} bytes",
                "a entrada padrão passa de {MAX_STDIN_BYTES} bytes"
            )));
        }
        for line in text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let (key, value) = split_pair(line)?;
            set.insert(key, value);
        }
    }
    if set.is_empty() {
        return Err(CliError::Usage(
            tr(
                "nothing to write: pass NAME=value or --stdin",
                "nada para gravar: passe NOME=valor ou --stdin",
            )
            .to_string(),
        ));
    }
    Ok(EnvChange {
        set,
        unset: Vec::new(),
        restart: args.restart,
        import: false,
    })
}

/// Variables per request: below the daemon's cap on changes.
const IMPORT_CHUNK: usize = 100;

fn env_import(
    client: &Client,
    args: &EnvImportArgs,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    let text = read_import_file(&args.file)?;
    let vars = crate::dotenv::parse(&text).map_err(|error| {
        CliError::Usage(tr!(
            "{}, line {}: {}",
            "{}, linha {}: {}",
            args.file.display(),
            error.line,
            error.reason.text()
        ))
    })?;
    if vars.is_empty() {
        return Err(CliError::Usage(tr!(
            "{} has no variables",
            "{} não tem nenhuma variável",
            args.file.display()
        )));
    }
    let entries: Vec<(String, String)> = vars.into_iter().collect();
    let chunks = entries.chunks(IMPORT_CHUNK).collect::<Vec<_>>();
    let last = chunks.len() - 1;
    let mut view = None;
    for (index, chunk) in chunks.into_iter().enumerate() {
        let change = EnvChange {
            set: chunk.iter().cloned().collect(),
            unset: Vec::new(),
            restart: args.restart && index == last,
            import: true,
        };
        view = Some(client.send_json::<EnvView>("PUT", &app_path(&args.app, "/env"), &change)?);
    }
    match view {
        Some(view) => printer.show(&view, &render::env_view(&view)),
        None => Ok(()),
    }
}

fn read_import_file(path: &std::path::Path) -> Result<String, CliError> {
    let unreadable = |error: std::io::Error| {
        CliError::Usage(tr!(
            "could not read {}: {}",
            "não consegui ler {}: {}",
            path.display(),
            error.kind()
        ))
    };
    let mut text = String::new();
    std::fs::File::open(path)
        .map_err(unreadable)?
        .take(MAX_STDIN_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(unreadable)?;
    if text.len() as u64 > MAX_STDIN_BYTES {
        return Err(CliError::Usage(tr!(
            "{} is over {MAX_STDIN_BYTES} bytes",
            "{} passa de {MAX_STDIN_BYTES} bytes",
            path.display()
        )));
    }
    Ok(text)
}

fn split_pair(pair: &str) -> Result<(String, String), CliError> {
    pair.split_once('=')
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .ok_or_else(|| {
            CliError::Usage(
                tr(
                    "pair without `=`: the format is NAME=value",
                    "par sem `=`: o formato é NOME=valor",
                )
                .to_string(),
            )
        })
}

fn env_unset_change(args: &EnvUnsetArgs) -> EnvChange {
    EnvChange {
        set: BTreeMap::new(),
        unset: args.keys.clone(),
        restart: args.restart,
        import: false,
    }
}

fn domain(
    client: &Client,
    command: &DomainCommand,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    let view: AppView = match command {
        DomainCommand::List { app } => {
            let list: DomainList = match app {
                Some(app) => client.get(&app_path(app, "/domains"))?,
                None => client.get("/v1/domains")?,
            };
            return printer.show(&list, &render::domain_list(&list));
        }
        DomainCommand::Set { app, host } => {
            let request = DomainRequest {
                domain: host.clone(),
            };
            client.send_json("PUT", &app_path(app, "/domain"), &request)?
        }
        DomainCommand::Unset { app } => client.delete(&app_path(app, "/domain"))?,
        DomainCommand::AliasAdd { app, host } => {
            let request = DomainRequest {
                domain: host.clone(),
            };
            client.send_json("POST", &app_path(app, "/aliases"), &request)?
        }
        DomainCommand::AliasRemove { app, host } => {
            client.delete(&app_path(app, &format!("/aliases/{}", encode(host))))?
        }
        DomainCommand::Header(command) => return header(client, command, printer),
    };
    printer.show(&view, &render::app_detail(&view))
}

fn header(
    client: &Client,
    command: &HeaderCommand,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    let list: HeaderList = match command {
        HeaderCommand::Set {
            app,
            host,
            name,
            value,
        } => put_header(client, app, host, name, Some(value))?,
        HeaderCommand::Strip { app, host, name } => put_header(client, app, host, name, None)?,
        HeaderCommand::Unset { app, host, name } => client.delete(&app_path(
            app,
            &format!("/headers/{}/{}", encode(host), encode(name)),
        ))?,
        HeaderCommand::List { app } => client.get(&app_path(app, "/headers"))?,
    };
    printer.show(&list, &render::header_list(&list))
}

fn put_header(
    client: &Client,
    app: &str,
    host: &str,
    name: &str,
    value: Option<&String>,
) -> Result<HeaderList, CliError> {
    let request = HeaderRequest {
        host: host.to_string(),
        name: name.to_string(),
        value: value.cloned(),
    };
    client.send_json("PUT", &app_path(app, "/headers"), &request)
}

fn db(client: &Client, command: &DbCommand, printer: &mut Printer<'_>) -> Result<(), CliError> {
    match command {
        DbCommand::Provision { app } => {
            let view: DatabaseView = client.post_slow(&app_path(app, "/database"))?;
            printer.show(&view, &render::database_view(&view))
        }
        DbCommand::Show { app } => {
            let view: DatabaseView = client.get(&app_path(app, "/database"))?;
            printer.show(&view, &render::database_view(&view))
        }
        DbCommand::Backup { app } => {
            let backup: BackupView = client.post_slow(&app_path(app, "/database/backups"))?;
            printer.show(&backup, &render::backup_view(&backup))
        }
        DbCommand::Backups { app } => {
            let list: BackupList = client.get(&app_path(app, "/database/backups"))?;
            printer.show(&list, &render::backup_table(&list.backups))
        }
        DbCommand::Restore(args) => {
            let request = restore_request(args)?;
            let view: RestoreView = client.send_json_slow(
                "POST",
                &app_path(&args.app, "/database/restore"),
                &request,
            )?;
            printer.show(&view, &render::restore_view(&view))
        }
    }
}

/// The restore overwrites the database: without a `--confirm` equal to the app's name, it does not
/// even reach the daemon.
fn restore_request(args: &RestoreArgs) -> Result<RestoreRequest, CliError> {
    if args.confirm.as_deref() != Some(args.app.as_str()) {
        return Err(CliError::ConfirmationRefused(tr!(
            "the restore overwrites the database of {app}: repeat the name with --confirm {app}",
            "restore sobrescreve o banco de {app}: repita o nome com --confirm {app}",
            app = args.app
        )));
    }
    Ok(RestoreRequest {
        backup: args.backup.clone(),
        confirm: args.app.clone(),
    })
}

fn health(client: &Client, args: &HealthArgs, printer: &mut Printer<'_>) -> Result<(), CliError> {
    if AvailabilityRange::parse(&args.range).is_none() {
        return Err(CliError::Usage(
            tr(
                "--range must be 24h, 7d or 30d",
                "--range deve ser 24h, 7d ou 30d",
            )
            .to_string(),
        ));
    }
    let report: AvailabilityReport = client.get(&app_path(
        &args.app,
        &format!("/availability?range={}", args.range),
    ))?;
    printer.show(&report, &render::availability(&report))
}

fn events(client: &Client, args: &EventsArgs, printer: &mut Printer<'_>) -> Result<(), CliError> {
    for kind in &args.types {
        if EventKind::parse(kind).is_none() {
            let known: Vec<&str> = EventKind::ALL.iter().map(|k| k.as_str()).collect();
            return Err(CliError::Usage(tr!(
                "unknown --type: {kind} (use {})",
                "--type desconhecido: {kind} (use {})",
                known.join(", ")
            )));
        }
    }
    let mut query = format!("limit={}", args.limit);
    if let Some(since) = &args.since {
        query.push_str(&format!("&since={}", encode(since)));
    }
    if !args.types.is_empty() {
        query.push_str(&format!("&types={}", encode(&args.types.join(","))));
    }
    let path = match &args.app {
        Some(app) => app_path(app, &format!("/events?{query}")),
        None => format!("/v1/events?{query}"),
    };
    let page: EventPage = client.get(&path)?;
    printer.show(&page, &render::events(&page, args.app.is_none()))
}

fn logs(client: &Client, args: &LogsArgs, printer: &mut Printer<'_>) -> Result<(), CliError> {
    let mut query = format!("lines={}", args.lines);
    if let Some(since) = &args.since {
        query.push_str(&format!("&since={}", encode(since)));
    }
    if !args.follow {
        let page: LogPage = client.get_logs(&app_path(&args.app, &format!("/logs?{query}")))?;
        let text: String = page
            .lines
            .iter()
            .map(render::log_line)
            .collect::<Vec<_>>()
            .join("\n");
        return if printer.json {
            printer.show(&page, &text)
        } else if text.is_empty() {
            Ok(())
        } else {
            printer.line(&text)
        };
    }
    let mut failure = None;
    client.stream_events(
        &app_path(&args.app, &format!("/logs?{query}&follow=true")),
        |data| match follow_line(data, printer) {
            Ok(()) => true,
            Err(error) => {
                failure = Some(error);
                false
            }
        },
    )?;
    match failure {
        Some(error) => Err(error),
        None => {
            // Ctrl+C ends the process, so only the daemon gets here.
            eprintln!(
                "{}",
                hephaestus_api::tr(
                    "the daemon ended the log stream",
                    "o daemon encerrou o fluxo de logs"
                )
            );
            Ok(())
        }
    }
}

fn follow_line(data: &str, printer: &mut Printer<'_>) -> Result<(), CliError> {
    let line: LogLine = serde_json::from_str(data).map_err(|error| {
        CliError::Protocol(tr!(
            "invalid log event: {error}",
            "evento de log inválido: {error}"
        ))
    })?;
    printer.show(&line, &render::log_line(&line))
}

fn audit(
    client: &Client,
    command: &AuditCommand,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    match command {
        AuditCommand::List(args) => {
            if args.limit == 0 {
                return Err(CliError::Usage(
                    tr(
                        "--limit must be at least 1",
                        "--limit precisa ser ao menos 1",
                    )
                    .to_string(),
                ));
            }
            let filter = filter_of(&args.filter)?;
            let entries = collect_trail(client, &filter, Some(args.limit))?;
            printer.show(&entries, &render::audit_table(&entries))
        }
        AuditCommand::Export(args) => {
            let filter = filter_of(&args.filter)?;
            let mut entries = collect_trail(client, &filter, None)?;
            entries.reverse();
            export(&entries, args.format, printer)
        }
        AuditCommand::Verify => {
            let report: VerifyReport = client.get("/v1/audit/verify")?;
            printer.show(&report, &render::verify(&report))?;
            if report.ok {
                Ok(())
            } else {
                Err(CliError::TrailInvalid(render::verify(&report)))
            }
        }
    }
}

fn filter_of(args: &AuditFilterArgs) -> Result<Filter, CliError> {
    let bounds = Bounds {
        since: args.since.as_deref(),
        until: args.until.as_deref(),
    };
    Filter::build(
        args.app.clone(),
        args.actor.clone(),
        args.op.clone(),
        &bounds,
        OffsetDateTime::now_utc(),
    )
}

/// Reads the trail from newest to oldest, applying the filter, up to `limit` records or the end of
/// the range. Going over [`trail::MAX_PAGES`] pages is an error.
fn collect_trail(
    client: &Client,
    filter: &Filter,
    limit: Option<usize>,
) -> Result<Vec<hephaestus_api::AuditEntryView>, CliError> {
    let mut found = Vec::new();
    let mut before = None;
    for _ in 0..trail::MAX_PAGES {
        let path = match before {
            None => format!("/v1/audit?limit={}", trail::PAGE_SIZE),
            Some(id) => format!("/v1/audit?limit={}&before_id={id}", trail::PAGE_SIZE),
        };
        let page: AuditPage = client.get(&path)?;
        for entry in page.entries {
            if filter.is_before_range(&entry)? {
                return Ok(found);
            }
            if filter.matches(&entry)? {
                found.push(entry);
                if limit.is_some_and(|limit| found.len() >= limit) {
                    return Ok(found);
                }
            }
        }
        match page.next_before_id {
            Some(id) => before = Some(id),
            None => return Ok(found),
        }
    }
    Err(CliError::Usage(tr!(
        "the trail is over {} pages; narrow it with --since or --app",
        "a trilha passa de {} páginas; estreite com --since ou --app",
        trail::MAX_PAGES
    )))
}

fn export(
    entries: &[hephaestus_api::AuditEntryView],
    format: ExportFormat,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    match format {
        ExportFormat::Csv => {
            printer.line(trail::CSV_HEADER)?;
            entries
                .iter()
                .try_for_each(|entry| printer.line(&trail::csv_row(entry)))
        }
        ExportFormat::Jsonl => entries.iter().try_for_each(|entry| {
            let line = serde_json::to_string(entry).map_err(|error| {
                CliError::Protocol(tr!(
                    "could not build the output: {error}",
                    "não consegui montar a saída: {error}"
                ))
            })?;
            printer.line(&line)
        }),
    }
}

fn grants(
    client: &Client,
    command: &GrantsCommand,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    match command {
        GrantsCommand::List => {
            let list: GrantList = client.get("/v1/grants")?;
            printer.show(&list, &render::grants(&list))
        }
        GrantsCommand::Add(GrantsAdd::Grant(args)) => change_grants(
            client,
            &GrantChange::AddGrant {
                grant: grant_of(args)?,
            },
            printer,
        ),
        GrantsCommand::Add(GrantsAdd::Role { actor, role }) => change_grants(
            client,
            &GrantChange::AssignRole {
                subject: actor.clone(),
                role: role.clone(),
            },
            printer,
        ),
        GrantsCommand::Remove(GrantsRemove::Grant { id }) => change_grants(
            client,
            &GrantChange::RemoveGrant { id: id.clone() },
            printer,
        ),
        GrantsCommand::Remove(GrantsRemove::Role { actor, role }) => change_grants(
            client,
            &GrantChange::RevokeRole {
                subject: actor.clone(),
                role: role.clone(),
            },
            printer,
        ),
    }
}

fn change_grants(
    client: &Client,
    change: &GrantChange,
    printer: &mut Printer<'_>,
) -> Result<(), CliError> {
    client.send_json_empty("POST", "/v1/grants", change)?;
    printer.show(change, "ok")
}

fn grant_of(args: &AddGrantArgs) -> Result<GrantView, CliError> {
    Ok(GrantView {
        id: args.id.clone(),
        subject: parse_subject(&args.subject)?,
        permission: args.permission.clone(),
        target: parse_target(&args.on)?,
        effect: if args.deny {
            EffectView::Deny
        } else {
            EffectView::Allow
        },
    })
}

fn parse_subject(text: &str) -> Result<GrantSubject, CliError> {
    match text.split_once(':') {
        None if text == "any" => Ok(GrantSubject::Any),
        Some(("user", id)) if !id.is_empty() => Ok(GrantSubject::User { id: id.to_string() }),
        Some(("role", id)) if !id.is_empty() => Ok(GrantSubject::Role { id: id.to_string() }),
        _ => Err(CliError::Usage(tr!(
            "invalid subject: {text:?}. Use user:<actor>, role:<role> or any",
            "sujeito inválido: {text:?}. Use user:<ator>, role:<papel> ou any"
        ))),
    }
}

fn parse_target(text: &str) -> Result<GrantTarget, CliError> {
    match text.split_once(':') {
        None if !text.is_empty() => Ok(GrantTarget {
            kind: text.to_string(),
            id: None,
        }),
        Some((kind, id)) if !kind.is_empty() && !id.is_empty() => Ok(GrantTarget {
            kind: kind.to_string(),
            id: Some(id.to_string()),
        }),
        _ => Err(CliError::Usage(tr!(
            "invalid target: {text:?}. Use global, app, app:<name> or <kind>:<id>",
            "alvo inválido: {text:?}. Use global, app, app:<nome> ou <tipo>:<id>"
        ))),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn label_safe_keeps_only_what_the_peer_accepts() {
        assert_eq!(super::label_safe("cli-ana.b_c"), "cli-ana.b_c");
        assert_eq!(super::label_safe("cli-a:b c/d"), "cli-a_b_c_d");
        assert_eq!(super::label_safe(&"x".repeat(100)).len(), 64);
    }

    use std::io::Cursor;

    use super::*;

    fn set_args(pairs: &[&str], stdin: bool) -> EnvSetArgs {
        EnvSetArgs {
            app: "blog".to_string(),
            pairs: pairs.iter().map(ToString::to_string).collect(),
            stdin,
            restart: false,
        }
    }

    fn restore_args(confirm: Option<&str>) -> RestoreArgs {
        RestoreArgs {
            app: "blog".to_string(),
            backup: "b1".to_string(),
            confirm: confirm.map(str::to_string),
        }
    }

    #[test]
    fn remove_without_a_matching_confirm_is_refused_locally() {
        for confirm in [None, Some("outra"), Some("")] {
            let args = RemoveArgs {
                app: "blog".to_string(),
                confirm: confirm.map(str::to_string),
                drop_database: true,
            };
            let error = remove_request(&args).unwrap_err();
            assert!(
                matches!(error, CliError::ConfirmationRefused(_)),
                "{confirm:?}"
            );
        }
    }

    #[test]
    fn remove_with_the_app_name_builds_the_request() {
        let args = RemoveArgs {
            app: "blog".to_string(),
            confirm: Some("blog".to_string()),
            drop_database: true,
        };
        let request = remove_request(&args).unwrap();
        assert_eq!(request.confirm, "blog");
        assert!(request.drop_database);
    }

    #[test]
    fn restore_without_a_matching_confirm_is_refused_locally() {
        for confirm in [None, Some("outra"), Some("")] {
            let error = restore_request(&restore_args(confirm)).unwrap_err();
            assert!(
                matches!(error, CliError::ConfirmationRefused(_)),
                "{confirm:?}"
            );
        }
    }

    #[test]
    fn restore_with_the_app_name_builds_the_request() {
        let request = restore_request(&restore_args(Some("blog"))).unwrap();
        assert_eq!(
            (request.backup.as_str(), request.confirm.as_str()),
            ("b1", "blog")
        );
    }

    fn env_rollback_args(confirm: Option<&str>) -> EnvRollbackArgs {
        EnvRollbackArgs {
            app: "blog".to_string(),
            version: 3,
            confirm: confirm.map(str::to_string),
            restart: true,
        }
    }

    #[test]
    fn env_rollback_without_a_matching_confirm_is_refused_locally() {
        for confirm in [None, Some("outra"), Some("")] {
            let error = env_rollback_request(&env_rollback_args(confirm)).unwrap_err();
            assert!(
                matches!(error, CliError::ConfirmationRefused(_)),
                "{confirm:?}"
            );
        }
    }

    #[test]
    fn env_rollback_with_the_app_name_builds_the_request() {
        let request = env_rollback_request(&env_rollback_args(Some("blog"))).unwrap();
        assert_eq!(
            (request.version, request.confirm.as_str(), request.restart),
            (3, "blog", true)
        );
    }

    #[test]
    fn encode_escapes_everything_outside_the_unreserved_set() {
        assert_eq!(encode("blog-1.x_y~"), "blog-1.x_y~");
        assert_eq!(encode("../a b?c"), "..%2Fa%20b%3Fc");
        assert_eq!(
            encode("2026-01-01T00:00:00+02:00"),
            "2026-01-01T00%3A00%3A00%2B02%3A00"
        );
        assert_eq!(app_path("a/b", "/env"), "/v1/apps/a%2Fb/env");
    }

    #[test]
    fn env_set_keeps_equals_signs_inside_the_value() {
        let change = env_set_change(
            &set_args(&["URL=postgres://u:p@h/db?a=b"], false),
            &mut Cursor::new(Vec::new()),
        )
        .unwrap();
        assert_eq!(change.set["URL"], "postgres://u:p@h/db?a=b");
        assert!(change.unset.is_empty());
    }

    #[test]
    fn env_set_reads_pairs_from_stdin_and_skips_blank_lines() {
        let mut stdin = Cursor::new(b"A=1\n\nB=dois\n".to_vec());
        let change = env_set_change(&set_args(&["C=3"], true), &mut stdin).unwrap();
        assert_eq!(change.set.len(), 3);
        assert_eq!(change.set["B"], "dois");
    }

    #[test]
    fn env_set_rejects_a_pair_without_equals_and_an_empty_change() {
        let empty = || Cursor::new(Vec::new());
        assert!(matches!(
            env_set_change(&set_args(&["SEMIGUAL"], false), &mut empty()),
            Err(CliError::Usage(_))
        ));
        assert!(matches!(
            env_set_change(&set_args(&[], false), &mut empty()),
            Err(CliError::Usage(_))
        ));
        assert!(matches!(
            env_set_change(&set_args(&[], true), &mut empty()),
            Err(CliError::Usage(_))
        ));
    }

    #[test]
    fn env_set_refuses_stdin_over_the_cap() {
        let big = vec![b'A'; usize::try_from(MAX_STDIN_BYTES).unwrap() + 10];
        let error = env_set_change(&set_args(&[], true), &mut Cursor::new(big)).unwrap_err();
        assert!(matches!(error, CliError::Usage(_)));
    }

    #[test]
    fn subject_forms() {
        assert_eq!(parse_subject("any").unwrap(), GrantSubject::Any);
        assert_eq!(
            parse_subject("user:cli:alice").unwrap(),
            GrantSubject::User {
                id: "cli:alice".into()
            }
        );
        assert_eq!(
            parse_subject("role:operator").unwrap(),
            GrantSubject::Role {
                id: "operator".into()
            }
        );
        for bad in ["", "user:", "role:", "alice", "group:x", "any:x"] {
            assert!(
                matches!(parse_subject(bad), Err(CliError::Usage(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn target_forms() {
        assert_eq!(
            parse_target("global").unwrap(),
            GrantTarget {
                kind: "global".into(),
                id: None
            }
        );
        assert_eq!(
            parse_target("app:blog").unwrap(),
            GrantTarget {
                kind: "app".into(),
                id: Some("blog".into())
            }
        );
        for bad in ["", ":x", "app:"] {
            assert!(
                matches!(parse_target(bad), Err(CliError::Usage(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn deny_flag_picks_the_effect() {
        let args = AddGrantArgs {
            id: "g".into(),
            subject: "any".into(),
            permission: "app.read".into(),
            on: "global".into(),
            deny: true,
        };
        assert_eq!(grant_of(&args).unwrap().effect, EffectView::Deny);
    }

    fn elf(machine: u16) -> [u8; 20] {
        let mut header = [0_u8; 20];
        header[..4].copy_from_slice(b"\x7fELF");
        header[4] = 2;
        header[5] = 1;
        header[18..20].copy_from_slice(&machine.to_le_bytes());
        header
    }

    #[test]
    fn elf_arch_reads_the_machine_field() {
        assert_eq!(elf_arch(&elf(0x3E)), Some("x86_64"));
        assert_eq!(elf_arch(&elf(0xB7)), Some("aarch64"));
        assert_eq!(elf_arch(&elf(0x03)), None);
        assert_eq!(elf_arch(&[0_u8; 20]), None);
    }

    #[test]
    fn inspect_binary_hashes_and_rejects_non_elf() {
        let dir = std::env::temp_dir().join(format!("hph-cli-bin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("app");
        let mut bytes = elf(0xB7).to_vec();
        bytes.extend_from_slice(b"corpo");
        std::fs::write(&good, &bytes).unwrap();
        let (sha, arch, size) = inspect_binary(&good).unwrap();
        assert_eq!(arch, "aarch64");
        assert_eq!(size, bytes.len() as u64);
        let expected: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(sha, expected);
        let bad = dir.join("texto");
        std::fs::write(&bad, b"nao sou elf, mas tenho mais de vinte bytes").unwrap();
        assert!(matches!(inspect_binary(&bad), Err(CliError::Usage(_))));
        assert!(matches!(inspect_binary(&dir), Err(CliError::Usage(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
