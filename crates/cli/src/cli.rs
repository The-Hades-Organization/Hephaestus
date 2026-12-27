//! Arguments of the CLI (clap). No rules here: only the shape of the commands.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use hephaestus_api::Lang;
use hephaestus_daemon::config::DEFAULT_CONFIG_PATH;

pub const DEFAULT_SOCKET: &str = "/run/hephaestus/api.sock";

#[derive(Debug, Parser)]
#[command(
    name = "hephaestus",
    version,
    about = "Manages Rust apps on a small VPS"
)]
pub struct Cli {
    /// Unix socket of the daemon.
    #[arg(long, global = true, default_value = DEFAULT_SOCKET)]
    pub socket: PathBuf,
    /// Machine output: one JSON object per command (one per line in `logs -f`).
    #[arg(long, global = true)]
    pub json: bool,
    /// Talks to the daemon of a peer (`[[peers]]` in the config) instead of the one on this host.
    #[arg(long, global = true, value_name = "PEER")]
    pub host: Option<String>,
    /// Config that the `[[peers]]` come from.
    #[arg(long, global = true, default_value = DEFAULT_CONFIG_PATH)]
    pub peers_config: PathBuf,
    /// Language of the texts: `en` or `pt-BR`. Without it, `HEPHAESTUS_LANG`, then English.
    #[arg(long, global = true)]
    pub lang: Option<Lang>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Runs the daemon and returns only when it ends.
    Daemon {
        #[arg(long, default_value = DEFAULT_CONFIG_PATH)]
        config: PathBuf,
    },
    /// Shows the version of the CLI.
    Version,
    /// Serves MCP on stdin/stdout, talking to the daemon over the unix socket.
    Mcp,
    /// Health of the daemon and identity of the caller.
    Status,
    /// Who the daemon sees in you: actor, interface and roles.
    Whoami,
    /// Lists, shows and creates apps.
    #[command(subcommand)]
    Apps(AppsCommand),
    /// Starts an app.
    Start { app: String },
    /// Stops an app.
    Stop { app: String },
    /// Restarts an app.
    Restart { app: String },
    /// Activates a release: sends a binary, or pulls a release from GitHub with `--from-release`.
    Deploy(DeployArgs),
    /// Goes back to a previous release.
    Rollback(RollbackArgs),
    /// Deploy strategy of the app: without a value, shows it; `blue_green` or `restart` chooses it;
    /// `default` goes back to the config file or to the default.
    DeployStrategy {
        app: String,
        /// `blue_green`, `restart` or `default`.
        #[arg(value_parser = ["blue_green", "restart", "default"])]
        strategy: Option<String>,
    },
    /// Deploy options of the app (`health_url`, `drain_secs`, GitHub source): without a flag, shows
    /// them; with a flag, stores the choice on top of the daemon's file.
    DeployOptions(DeployOptionsArgs),
    /// Installed releases of an app; with `--remote`, the ones published in its GitHub source.
    Releases {
        app: String,
        /// Lists the releases of the GitHub source instead of the installed ones.
        #[arg(long)]
        remote: bool,
    },
    /// Environment variables of an app.
    #[command(subcommand)]
    Env(EnvCommand),
    /// Public domain of an app.
    #[command(subcommand)]
    Domain(DomainCommand),
    /// Managed Postgres database of an app.
    #[command(subcommand)]
    Db(DbCommand),
    /// Compares a hephaestus.toml with the current state, without changing anything. Exits with 0
    /// when nothing differs and with 2 when something does; errors use the other exit codes.
    Plan {
        /// `hephaestus.toml` file (one app per file).
        file: PathBuf,
    },
    /// Applies a hephaestus.toml in the safe order. Stopping halfway keeps what was applied;
    /// running again converges. Never deploys a release.
    Apply {
        file: PathBuf,
        /// Confirms that the plan may take something offline (domain, instance, header).
        #[arg(long)]
        yes: bool,
    },
    /// Prints the hephaestus.toml of the current state of an app.
    Export { app: String },
    /// Logs of an app, from the journal of its unit.
    Logs(LogsArgs),
    /// Availability of an app: state, percentages, incidents.
    Health(HealthArgs),
    /// Timeline of events: deploys, crashes, restarts, health.
    Events(EventsArgs),
    /// Audit trail.
    #[command(subcommand)]
    Audit(AuditCommand),
    /// Permissions and roles.
    #[command(subcommand)]
    Grants(GrantsCommand),
    /// Configured peers: other hosts that this CLI, the panel and MCP query.
    #[command(subcommand)]
    Peers(PeersCommand),
}

#[derive(Debug, Subcommand)]
pub enum PeersCommand {
    /// Lists the peers in the config (without the token).
    List,
    /// Probes each peer: reachable, latency and version.
    Status,
}

#[derive(Debug, Args)]
pub struct DeployArgs {
    pub app: String,
    /// ELF binary (x86_64 or aarch64 Linux).
    #[arg(required_unless_present = "from_release", requires = "version")]
    pub binary: Option<PathBuf>,
    /// Version of the release.
    #[arg(long, requires = "binary")]
    pub version: Option<String>,
    /// Pulls from the app's GitHub source: a tag, or `latest`.
    #[arg(long, conflicts_with_all = ["binary", "version"])]
    pub from_release: Option<String>,
}

#[derive(Debug, Args)]
pub struct RollbackArgs {
    pub app: String,
    /// Target release; without it, the previous one.
    #[arg(long)]
    pub release: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum AppsCommand {
    /// Lists the apps that you can see.
    List,
    /// Shows an app.
    Show { app: String },
    /// Creates an app.
    Create(CreateArgs),
    /// Removes an app: unit, route, releases, env, directories and user. The database stays, unless
    /// `--drop-database`.
    Remove(RemoveArgs),
    /// Changes how many instances the app runs. Scaling up waits for health before joining the load
    /// balancer; scaling down leaves the load balancer first and requires `--confirm` with the
    /// app's name.
    Scale(ScaleArgs),
    /// Changes the memory and CPU limits of the app: rewrites the unit and restarts the app. Admin
    /// only.
    Limits(LimitsArgs),
}

#[derive(Debug, Args)]
pub struct LimitsArgs {
    pub app: String,
    /// Memory limit (`MemoryMax`) in MB.
    #[arg(long)]
    pub memory_mb: Option<u32>,
    /// CPU quota (`CPUQuota`) as a percentage of one core.
    #[arg(long)]
    pub cpu_percent: Option<u32>,
}

/// Fields of `deploy-options` that `--clear` accepts.
const DEPLOY_OPTION_FIELDS: [&str; 3] = ["health_url", "drain_secs", "github"];

#[derive(Debug, Args)]
pub struct DeployOptionsArgs {
    pub app: String,
    /// Health URL on loopback; with it, deploys become blue/green.
    #[arg(long)]
    pub health_url: Option<String>,
    /// Seconds to drain the old release (0 to 300).
    #[arg(long)]
    pub drain_secs: Option<u64>,
    /// Repository of the GitHub source (`owner/name`); requires `--asset-pattern`.
    #[arg(long, requires = "asset_pattern")]
    pub github_repo: Option<String>,
    /// Pattern of the release asset for this machine.
    #[arg(long, requires = "github_repo")]
    pub asset_pattern: Option<String>,
    /// Name of the checksums file (default `checksums.txt`).
    #[arg(long, requires = "github_repo")]
    pub checksums_name: Option<String>,
    /// Deletes the stored choice and goes back to the daemon's file (`health_url`, `drain_secs`,
    /// `github`).
    #[arg(long, value_parser = DEPLOY_OPTION_FIELDS)]
    pub clear: Vec<String>,
}

#[derive(Debug, Args)]
pub struct ScaleArgs {
    pub app: String,
    /// How many instances the app must have (from 1 to the daemon's limit).
    pub instances: u8,
    /// Repeat the app's name; required to reduce the number of instances.
    #[arg(long)]
    pub confirm: Option<String>,
}

#[derive(Debug, Args)]
pub struct RemoveArgs {
    pub app: String,
    /// Repeat the app's name to confirm the removal.
    #[arg(long)]
    pub confirm: Option<String>,
    /// Also removes the app's database and role, after a final backup.
    #[arg(long)]
    pub drop_database: bool,
}

#[derive(Debug, Args)]
pub struct CreateArgs {
    pub name: String,
    /// Port where the app listens on 127.0.0.1.
    #[arg(long)]
    pub port: u16,
    /// Memory limit of the cgroup, in MB.
    #[arg(long, default_value_t = 128)]
    pub memory_mb: u32,
    /// CPU limit in % of one core.
    #[arg(long, default_value_t = 50)]
    pub cpu_percent: u32,
    #[arg(long)]
    pub domain: Option<String>,
    /// Runs the process with `data/` as the working directory (creates `data/files` and
    /// `data/logs`).
    #[arg(long)]
    pub workdir_data: bool,
    /// Linux user of the app; default `hph-<name>`.
    #[arg(long)]
    pub linux_user: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum EnvCommand {
    /// Lists the names of the variables; the values never leave through the API.
    Get { app: String },
    /// Writes variables. Values on the command line show up in `ps`: prefer `--stdin`.
    Set(EnvSetArgs),
    /// Removes variables.
    Unset(EnvUnsetArgs),
    /// Writes the variables of a `.env` file. The values do not appear in the output or in the
    /// errors.
    Import(EnvImportArgs),
    /// Versions of the app's env: when, who, through which interface and which names changed (never
    /// values).
    History { app: String },
    /// Names that differ between two versions; without the second one, compares with the latest.
    Diff {
        app: String,
        from: u32,
        to: Option<u32>,
    },
    /// Takes the env back to a version. Writes a new version; the history is not rewritten.
    Rollback(EnvRollbackArgs),
}

#[derive(Debug, Args)]
pub struct EnvRollbackArgs {
    pub app: String,
    /// Version number from `env history`.
    pub version: u32,
    /// Repeat the app's name to confirm that every variable will be replaced.
    #[arg(long)]
    pub confirm: Option<String>,
    /// Restarts the app after writing.
    #[arg(long)]
    pub restart: bool,
}

#[derive(Debug, Args)]
pub struct EnvImportArgs {
    pub app: String,
    /// `.env` file (`NAME=value`, single or double quotes, `#` for comments).
    pub file: std::path::PathBuf,
    /// Restarts the app after writing.
    #[arg(long)]
    pub restart: bool,
}

#[derive(Debug, Args)]
pub struct EnvSetArgs {
    pub app: String,
    /// `NAME=value` pairs.
    pub pairs: Vec<String>,
    /// Reads `NAME=value` pairs, one per line, from standard input.
    #[arg(long)]
    pub stdin: bool,
    /// Restarts the app after writing.
    #[arg(long)]
    pub restart: bool,
}

#[derive(Debug, Args)]
pub struct EnvUnsetArgs {
    pub app: String,
    #[arg(required = true)]
    pub keys: Vec<String>,
    /// Restarts the app after writing.
    #[arg(long)]
    pub restart: bool,
}

#[derive(Debug, Subcommand)]
pub enum DomainCommand {
    /// Lists the domains with the state of each one's TLS certificate; without an app, those of all
    /// apps.
    List { app: Option<String> },
    /// Sets the app's domain.
    Set {
        app: String,
        #[arg(id = "domain_host", value_name = "HOST")]
        host: String,
    },
    /// Removes the app's domain, and its aliases with it.
    Unset { app: String },
    /// Adds an alias: another host for the same app (requires the primary domain).
    AliasAdd {
        app: String,
        #[arg(id = "domain_host", value_name = "HOST")]
        host: String,
    },
    /// Removes an alias.
    AliasRemove {
        app: String,
        #[arg(id = "domain_host", value_name = "HOST")]
        host: String,
    },
    /// Response headers of one of the app's domains (primary or alias).
    #[command(subcommand)]
    Header(HeaderCommand),
}

#[derive(Debug, Subcommand)]
pub enum HeaderCommand {
    /// Sets a header in the domain's response (only names on the allowed list).
    Set {
        app: String,
        #[arg(id = "header_host", value_name = "HOST")]
        host: String,
        #[arg(value_name = "NAME")]
        name: String,
        #[arg(value_name = "VALUE")]
        value: String,
    },
    /// Removes the header from the response that the app returns.
    Strip {
        app: String,
        #[arg(id = "header_host", value_name = "HOST")]
        host: String,
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Drops the header's rule: the header comes from the app again.
    Unset {
        app: String,
        #[arg(id = "header_host", value_name = "HOST")]
        host: String,
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Lists the app's configured headers.
    List { app: String },
}

#[derive(Debug, Subcommand)]
pub enum DbCommand {
    /// Creates the app's database (does nothing if it already exists).
    Provision { app: String },
    /// Shows the app's database.
    Show { app: String },
    /// Takes a backup now.
    Backup { app: String },
    /// Lists the backups, newest first.
    Backups { app: String },
    /// Restores a backup, overwriting the current database.
    Restore(RestoreArgs),
}

#[derive(Debug, Args)]
pub struct RestoreArgs {
    pub app: String,
    /// Id of a backup from `db backups`.
    pub backup: String,
    /// Repeat the app's name to confirm that the database will be overwritten.
    #[arg(long)]
    pub confirm: Option<String>,
}

#[derive(Debug, Args)]
pub struct HealthArgs {
    pub app: String,
    /// Window of the series and of the incidents: `24h`, `7d` or `30d`.
    #[arg(long, default_value = "24h")]
    pub range: String,
}

#[derive(Debug, Args)]
pub struct EventsArgs {
    /// App; without it, the events of every app that you can read.
    pub app: Option<String>,
    /// Since when: RFC 3339 instant or window (`90s`, `10m`, `2h`, `1d`).
    #[arg(long)]
    pub since: Option<String>,
    /// Only these types (repeat or separate with commas): `deploy`, `crash`, `oom_kill`…
    #[arg(long = "type", value_delimiter = ',')]
    pub types: Vec<String>,
    /// How many events to bring (1 to 200).
    #[arg(short = 'n', long, default_value_t = 50)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct LogsArgs {
    pub app: String,
    /// How many of the last lines to bring.
    #[arg(short = 'n', long, default_value_t = 100)]
    pub lines: usize,
    /// Since when: RFC 3339 instant or window (`90s`, `10m`, `2h`, `1d`).
    #[arg(long)]
    pub since: Option<String>,
    /// Follows until you quit (Ctrl+C).
    #[arg(short = 'f', long)]
    pub follow: bool,
}

#[derive(Debug, Subcommand)]
pub enum AuditCommand {
    /// Records of the trail, newest first.
    List(AuditListArgs),
    /// Exports the trail in chronological order.
    Export(AuditExportArgs),
    /// Checks the trail's hash chain.
    Verify,
}

#[derive(Debug, Clone, Args)]
pub struct AuditFilterArgs {
    /// Only records of this app.
    #[arg(long)]
    pub app: Option<String>,
    /// Only records of this actor (`cli:alice`).
    #[arg(long)]
    pub actor: Option<String>,
    /// Only records of this operation (`app.create`).
    #[arg(long)]
    pub op: Option<String>,
    /// From: RFC 3339 instant or window (`2h`, `7d`).
    #[arg(long)]
    pub since: Option<String>,
    /// Until: RFC 3339 instant or window.
    #[arg(long)]
    pub until: Option<String>,
}

#[derive(Debug, Args)]
pub struct AuditListArgs {
    #[command(flatten)]
    pub filter: AuditFilterArgs,
    /// How many records to show.
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct AuditExportArgs {
    #[arg(long, value_enum)]
    pub format: ExportFormat,
    #[command(flatten)]
    pub filter: AuditFilterArgs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExportFormat {
    Jsonl,
    Csv,
}

#[derive(Debug, Subcommand)]
pub enum GrantsCommand {
    /// Grants and assigned roles.
    List,
    /// Adds a grant or assigns a role.
    #[command(subcommand)]
    Add(GrantsAdd),
    /// Removes a grant or revokes a role.
    #[command(subcommand)]
    Remove(GrantsRemove),
}

#[derive(Debug, Subcommand)]
pub enum GrantsAdd {
    /// `ID` (letters, digits, `.`, `_`, `-`), `SUBJECT` (`user:<actor>`, `role:<role>` or `any`).
    Grant(AddGrantArgs),
    /// Assigns the role to the actor.
    Role { actor: String, role: String },
}

#[derive(Debug, Args)]
pub struct AddGrantArgs {
    pub id: String,
    pub subject: String,
    pub permission: String,
    /// Where it applies: `global`, `app`, `app:<name>` or `<type>:<id>`.
    #[arg(long, default_value = "global")]
    pub on: String,
    /// Denies instead of allowing.
    #[arg(long)]
    pub deny: bool,
}

#[derive(Debug, Subcommand)]
pub enum GrantsRemove {
    Grant { id: String },
    Role { actor: String, role: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("hephaestus").chain(args.iter().copied()))
    }

    #[test]
    fn deploy_strategy_takes_an_app_and_an_optional_known_value() {
        let cli = parse(&["deploy-strategy", "loja"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::DeployStrategy { ref app, strategy: None } if app == "loja"
        ));
        for value in ["blue_green", "restart", "default"] {
            let cli = parse(&["deploy-strategy", "loja", value]).unwrap();
            assert!(matches!(
                cli.command,
                Command::DeployStrategy { strategy: Some(ref s), .. } if s == value
            ));
        }
        assert!(parse(&["deploy-strategy", "loja", "canario"]).is_err());
        assert!(parse(&["deploy-strategy"]).is_err());
    }

    #[test]
    fn events_take_an_optional_app_since_and_types() {
        let cli = parse(&["events"]).unwrap();
        assert!(matches!(cli.command, Command::Events(ref a) if a.app.is_none() && a.limit == 50));
        let cli = parse(&[
            "events",
            "loja",
            "--since",
            "24h",
            "--type",
            "crash,oom_kill",
        ])
        .unwrap();
        match cli.command {
            Command::Events(args) => {
                assert_eq!(args.app.as_deref(), Some("loja"));
                assert_eq!(args.since.as_deref(), Some("24h"));
                assert_eq!(args.types, ["crash", "oom_kill"]);
            }
            other => panic!("comando inesperado: {other:?}"),
        }
    }

    #[test]
    fn health_takes_an_app_and_an_optional_range() {
        let cli = parse(&["health", "loja"]).unwrap();
        assert!(matches!(cli.command, Command::Health(ref args) if args.app == "loja"));
        assert!(
            matches!(parse(&["health", "loja", "--range", "7d"]).unwrap().command, Command::Health(ref args) if args.range == "7d")
        );
        assert!(parse(&["health"]).is_err());
    }

    #[test]
    fn json_and_socket_are_global_flags() {
        let cli = parse(&["apps", "list", "--json", "--socket", "/tmp/x.sock"]).unwrap();
        assert!(cli.json);
        assert_eq!(cli.socket, PathBuf::from("/tmp/x.sock"));
        let cli = parse(&["--json", "status"]).unwrap();
        assert!(cli.json);
    }

    #[test]
    fn socket_defaults_to_the_runtime_path() {
        let cli = parse(&["status"]).unwrap();
        assert!(!cli.json);
        assert_eq!(cli.socket, PathBuf::from(DEFAULT_SOCKET));
    }

    #[test]
    fn logs_take_lines_since_and_follow() {
        let cli = parse(&["logs", "blog", "-n", "20", "--since", "10m", "-f"]).unwrap();
        let Command::Logs(args) = cli.command else {
            panic!("esperava logs");
        };
        assert_eq!(args.app, "blog");
        assert_eq!(args.lines, 20);
        assert_eq!(args.since.as_deref(), Some("10m"));
        assert!(args.follow);
    }

    #[test]
    fn env_unset_needs_at_least_one_key() {
        assert!(parse(&["env", "unset", "blog"]).is_err());
        assert!(parse(&["env", "unset", "blog", "A", "B", "--restart"]).is_ok());
    }

    #[test]
    fn audit_export_requires_a_known_format() {
        assert!(parse(&["audit", "export"]).is_err());
        assert!(parse(&["audit", "export", "--format", "xml"]).is_err());
        let cli = parse(&["audit", "export", "--format", "csv", "--app", "blog"]).unwrap();
        let Command::Audit(AuditCommand::Export(args)) = cli.command else {
            panic!("esperava audit export");
        };
        assert_eq!(args.format, ExportFormat::Csv);
        assert_eq!(args.filter.app.as_deref(), Some("blog"));
    }

    #[test]
    fn audit_list_takes_every_filter() {
        let cli = parse(&[
            "audit",
            "list",
            "--app",
            "a",
            "--actor",
            "cli:x",
            "--op",
            "app.create",
            "--since",
            "2h",
            "--until",
            "2026-01-01T00:00:00Z",
            "--limit",
            "5",
        ])
        .unwrap();
        let Command::Audit(AuditCommand::List(args)) = cli.command else {
            panic!("esperava audit list");
        };
        assert_eq!(args.limit, 5);
        assert_eq!(args.filter.op.as_deref(), Some("app.create"));
        assert_eq!(args.filter.until.as_deref(), Some("2026-01-01T00:00:00Z"));
    }

    #[test]
    fn grants_add_and_remove_have_grant_and_role_forms() {
        let cli = parse(&[
            "grants",
            "add",
            "grant",
            "g1",
            "role:operator",
            "app.manage",
            "--on",
            "app:blog",
            "--deny",
        ])
        .unwrap();
        let Command::Grants(GrantsCommand::Add(GrantsAdd::Grant(args))) = cli.command else {
            panic!("esperava grants add grant");
        };
        assert_eq!(args.on, "app:blog");
        assert!(args.deny);
        assert!(parse(&["grants", "add", "role", "cli:alice", "operator"]).is_ok());
        assert!(parse(&["grants", "remove", "grant", "g1"]).is_ok());
        assert!(parse(&["grants", "remove", "role", "cli:alice", "operator"]).is_ok());
    }

    #[test]
    fn domain_set_takes_app_and_host_and_unset_only_the_app() {
        let cli = parse(&["domain", "set", "blog", "blog.exemplo.com"]).unwrap();
        let Command::Domain(DomainCommand::Set { app, host }) = cli.command else {
            panic!("esperava domain set");
        };
        assert_eq!((app.as_str(), host.as_str()), ("blog", "blog.exemplo.com"));
        assert!(parse(&["domain", "set", "blog"]).is_err());
        assert!(parse(&["domain", "unset", "blog"]).is_ok());
        assert!(parse(&["domain", "unset"]).is_err());
        assert!(parse(&["domain", "list"]).is_ok());
        assert!(parse(&["domain", "list", "blog"]).is_ok());
    }

    #[test]
    fn domain_header_subcommands_take_app_host_name_and_value() {
        let cli = parse(&[
            "domain",
            "header",
            "set",
            "media",
            "m.exemplo.com",
            "Cache-Control",
            "no-store",
        ])
        .unwrap();
        let Command::Domain(DomainCommand::Header(HeaderCommand::Set { name, value, .. })) =
            cli.command
        else {
            panic!("esperava domain header set");
        };
        assert_eq!(
            (name.as_str(), value.as_str()),
            ("Cache-Control", "no-store")
        );
        assert!(parse(&["domain", "header", "set", "media", "m.exemplo.com", "X"]).is_err());
        assert!(
            parse(&[
                "domain",
                "header",
                "strip",
                "media",
                "m.exemplo.com",
                "X-Frame-Options"
            ])
            .is_ok()
        );
        assert!(
            parse(&[
                "domain",
                "header",
                "unset",
                "media",
                "m.exemplo.com",
                "X-Frame-Options"
            ])
            .is_ok()
        );
        assert!(parse(&["domain", "header", "list", "media"]).is_ok());
    }

    #[test]
    fn env_history_subcommands_take_app_and_versions() {
        assert!(parse(&["env", "history", "blog"]).is_ok());
        assert!(parse(&["env", "diff", "blog", "2"]).is_ok());
        assert!(parse(&["env", "diff", "blog", "2", "4"]).is_ok());
        assert!(parse(&["env", "diff", "blog"]).is_err());
        let cli = parse(&[
            "env",
            "rollback",
            "blog",
            "3",
            "--confirm",
            "blog",
            "--restart",
        ])
        .unwrap();
        let Command::Env(EnvCommand::Rollback(args)) = cli.command else {
            panic!("esperava env rollback");
        };
        assert_eq!((args.version, args.restart), (3, true));
        assert_eq!(args.confirm.as_deref(), Some("blog"));
    }

    #[test]
    fn db_subcommands_take_the_app() {
        for verb in ["provision", "show", "backup", "backups"] {
            assert!(parse(&["db", verb, "blog"]).is_ok(), "{verb}");
            assert!(parse(&["db", verb]).is_err(), "{verb}");
        }
    }

    #[test]
    fn apps_remove_takes_confirm_and_an_optional_drop_database() {
        assert!(parse(&["apps", "remove"]).is_err());
        let cli = parse(&[
            "apps",
            "remove",
            "blog",
            "--confirm",
            "blog",
            "--drop-database",
        ])
        .unwrap();
        let Command::Apps(AppsCommand::Remove(args)) = cli.command else {
            panic!("esperava apps remove");
        };
        assert_eq!(args.confirm.as_deref(), Some("blog"));
        assert!(args.drop_database);
        let cli = parse(&["apps", "remove", "blog"]).unwrap();
        let Command::Apps(AppsCommand::Remove(args)) = cli.command else {
            panic!("esperava apps remove");
        };
        assert!(args.confirm.is_none() && !args.drop_database);
    }

    #[test]
    fn db_restore_takes_backup_and_an_optional_confirm() {
        assert!(parse(&["db", "restore", "blog"]).is_err());
        let cli = parse(&["db", "restore", "blog", "b1", "--confirm", "blog"]).unwrap();
        let Command::Db(DbCommand::Restore(args)) = cli.command else {
            panic!("esperava db restore");
        };
        assert_eq!(args.confirm.as_deref(), Some("blog"));
        let cli = parse(&["db", "restore", "blog", "b1"]).unwrap();
        let Command::Db(DbCommand::Restore(args)) = cli.command else {
            panic!("esperava db restore");
        };
        assert_eq!(args.confirm, None);
    }

    #[test]
    fn create_needs_a_port() {
        assert!(parse(&["apps", "create", "blog"]).is_err());
        let cli = parse(&["apps", "create", "blog", "--port", "8080"]).unwrap();
        let Command::Apps(AppsCommand::Create(args)) = cli.command else {
            panic!("esperava apps create");
        };
        assert_eq!((args.memory_mb, args.cpu_percent), (128, 50));
    }

    #[test]
    fn apps_scale_takes_app_count_and_optional_confirm() {
        let cli = parse(&["apps", "scale", "loja", "3", "--confirm", "loja"]).unwrap();
        let Command::Apps(AppsCommand::Scale(args)) = cli.command else {
            panic!("esperava apps scale");
        };
        assert_eq!((args.app.as_str(), args.instances), ("loja", 3));
        assert_eq!(args.confirm.as_deref(), Some("loja"));
        assert!(parse(&["apps", "scale", "loja"]).is_err());
        assert!(parse(&["apps", "scale", "loja", "300"]).is_err());
    }
}
