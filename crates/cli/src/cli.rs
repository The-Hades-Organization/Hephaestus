//! Definição dos argumentos da CLI (clap). Nenhuma regra aqui: só a forma dos comandos.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use hephaestus_daemon::config::DEFAULT_CONFIG_PATH;

pub const DEFAULT_SOCKET: &str = "/run/hephaestus/api.sock";

#[derive(Debug, Parser)]
#[command(name = "hephaestus", about = "Gerencia apps Rust numa VPS pequena")]
pub struct Cli {
    /// Socket unix do daemon.
    #[arg(long, global = true, default_value = DEFAULT_SOCKET)]
    pub socket: PathBuf,
    /// Saída de máquina: um objeto JSON por comando (um por linha em `logs -f`).
    #[arg(long, global = true)]
    pub json: bool,
    /// Fala com o daemon de um par (`[[peers]]` do config) em vez do deste host.
    #[arg(long, global = true, value_name = "PAR")]
    pub host: Option<String>,
    /// Config de onde saem os `[[peers]]`.
    #[arg(long, global = true, default_value = DEFAULT_CONFIG_PATH)]
    pub peers_config: PathBuf,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Sobe o daemon e só volta quando ele termina.
    Daemon {
        #[arg(long, default_value = DEFAULT_CONFIG_PATH)]
        config: PathBuf,
    },
    /// Mostra a versão da CLI.
    Version,
    /// Serve o MCP em stdin/stdout, falando com o daemon pelo socket unix.
    Mcp,
    /// Saúde do daemon e identidade de quem pergunta.
    Status,
    /// Quem o daemon enxerga em você: ator, interface e papéis.
    Whoami,
    /// Lista, mostra e cria apps.
    #[command(subcommand)]
    Apps(AppsCommand),
    /// Liga um app.
    Start { app: String },
    /// Desliga um app.
    Stop { app: String },
    /// Reinicia um app.
    Restart { app: String },
    /// Ativa uma release: envia um binário, ou puxa uma release do GitHub com `--from-release`.
    Deploy(DeployArgs),
    /// Volta para uma release anterior.
    Rollback(RollbackArgs),
    /// Estratégia de deploy do app: sem valor, mostra; `blue_green` ou `restart` escolhe;
    /// `default` volta ao arquivo de configuração ou ao padrão.
    DeployStrategy {
        app: String,
        /// `blue_green`, `restart` ou `default`.
        #[arg(value_parser = ["blue_green", "restart", "default"])]
        strategy: Option<String>,
    },
    /// Opções de deploy do app (`health_url`, `drain_secs`, fonte GitHub): sem flag, mostra; com
    /// flag, guarda por cima do arquivo do daemon.
    DeployOptions(DeployOptionsArgs),
    /// Releases instaladas de um app; com `--remote`, as publicadas na fonte GitHub dele.
    Releases {
        app: String,
        /// Lista as releases da fonte GitHub em vez das instaladas.
        #[arg(long)]
        remote: bool,
    },
    /// Variáveis de ambiente de um app.
    #[command(subcommand)]
    Env(EnvCommand),
    /// Domínio público de um app.
    #[command(subcommand)]
    Domain(DomainCommand),
    /// Banco Postgres gerenciado de um app.
    #[command(subcommand)]
    Db(DbCommand),
    /// Compara um hephaestus.toml com o estado atual, sem mudar nada. Sai com 0 sem diferença e
    /// com 2 quando há; erros usam os outros códigos de saída.
    Plan {
        /// Arquivo `hephaestus.toml` (um app por arquivo).
        file: PathBuf,
    },
    /// Aplica um hephaestus.toml na ordem segura. Parar no meio deixa o que já foi aplicado;
    /// rodar de novo converge. Nunca faz deploy de release.
    Apply {
        file: PathBuf,
        /// Confirma que o plano pode tirar algo do ar (domínio, instância, cabeçalho).
        #[arg(long)]
        yes: bool,
    },
    /// Imprime o hephaestus.toml do estado atual de um app.
    Export { app: String },
    /// Logs de um app, do journal da unit dele.
    Logs(LogsArgs),
    /// Disponibilidade de um app: estado, porcentagens, incidentes.
    Health(HealthArgs),
    /// Linha do tempo de eventos: deploys, quedas, reinícios, saúde.
    Events(EventsArgs),
    /// Trilha de auditoria.
    #[command(subcommand)]
    Audit(AuditCommand),
    /// Permissões e papéis.
    #[command(subcommand)]
    Grants(GrantsCommand),
    /// Pares configurados: outros hosts que esta CLI, o painel e o MCP consultam.
    #[command(subcommand)]
    Peers(PeersCommand),
}

#[derive(Debug, Subcommand)]
pub enum PeersCommand {
    /// Lista os pares do config (sem o token).
    List,
    /// Sonda cada par: alcançável, latência e versão.
    Status,
}

#[derive(Debug, Args)]
pub struct DeployArgs {
    pub app: String,
    /// Binário ELF (x86_64 ou aarch64 Linux).
    #[arg(required_unless_present = "from_release", requires = "version")]
    pub binary: Option<PathBuf>,
    /// Versão da release.
    #[arg(long, requires = "binary")]
    pub version: Option<String>,
    /// Puxa da fonte GitHub da app: uma tag, ou `latest`.
    #[arg(long, conflicts_with_all = ["binary", "version"])]
    pub from_release: Option<String>,
}

#[derive(Debug, Args)]
pub struct RollbackArgs {
    pub app: String,
    /// Release de destino; sem ela, a anterior.
    #[arg(long)]
    pub release: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum AppsCommand {
    /// Lista os apps que você pode ver.
    List,
    /// Mostra um app.
    Show { app: String },
    /// Cria um app.
    Create(CreateArgs),
    /// Remove um app: unit, rota, releases, env, diretórios e usuário. O banco fica, salvo `--drop-database`.
    Remove(RemoveArgs),
    /// Muda quantas instâncias o app roda. Subir espera a saúde antes de entrar no balanceador;
    /// reduzir tira do balanceador primeiro e exige `--confirm` com o nome do app.
    Scale(ScaleArgs),
    /// Muda os limites de memória e CPU do app: reescreve a unit e reinicia o app. Só admin.
    Limits(LimitsArgs),
}

#[derive(Debug, Args)]
pub struct LimitsArgs {
    pub app: String,
    /// Teto de memória (`MemoryMax`) em MB.
    #[arg(long)]
    pub memory_mb: Option<u32>,
    /// Quota de CPU (`CPUQuota`) em porcentagem de um núcleo.
    #[arg(long)]
    pub cpu_percent: Option<u32>,
}

/// Campos de `deploy-options` que `--clear` aceita.
const DEPLOY_OPTION_FIELDS: [&str; 3] = ["health_url", "drain_secs", "github"];

#[derive(Debug, Args)]
pub struct DeployOptionsArgs {
    pub app: String,
    /// URL de saúde em loopback; com ela o deploy passa a ser azul/verde.
    #[arg(long)]
    pub health_url: Option<String>,
    /// Segundos de drenagem da release antiga (0 a 300).
    #[arg(long)]
    pub drain_secs: Option<u64>,
    /// Repositório da fonte GitHub (`dono/nome`); exige `--asset-pattern`.
    #[arg(long, requires = "asset_pattern")]
    pub github_repo: Option<String>,
    /// Padrão do asset da release para esta máquina.
    #[arg(long, requires = "github_repo")]
    pub asset_pattern: Option<String>,
    /// Nome do arquivo de checksums (padrão `checksums.txt`).
    #[arg(long, requires = "github_repo")]
    pub checksums_name: Option<String>,
    /// Apaga a escolha guardada e volta ao arquivo do daemon (`health_url`, `drain_secs`, `github`).
    #[arg(long, value_parser = DEPLOY_OPTION_FIELDS)]
    pub clear: Vec<String>,
}

#[derive(Debug, Args)]
pub struct ScaleArgs {
    pub app: String,
    /// Quantas instâncias o app deve ter (de 1 ao teto do daemon).
    pub instances: u8,
    /// Repita o nome do app; obrigatório para reduzir o número de instâncias.
    #[arg(long)]
    pub confirm: Option<String>,
}

#[derive(Debug, Args)]
pub struct RemoveArgs {
    pub app: String,
    /// Repita o nome do app para confirmar a remoção.
    #[arg(long)]
    pub confirm: Option<String>,
    /// Também remove o banco e o papel do app, depois de um backup final.
    #[arg(long)]
    pub drop_database: bool,
}

#[derive(Debug, Args)]
pub struct CreateArgs {
    pub name: String,
    /// Porta em que o app escuta em 127.0.0.1.
    #[arg(long)]
    pub port: u16,
    /// Teto de memória do cgroup, em MB.
    #[arg(long, default_value_t = 128)]
    pub memory_mb: u32,
    /// Teto de CPU em % de um núcleo.
    #[arg(long, default_value_t = 50)]
    pub cpu_percent: u32,
    #[arg(long)]
    pub domain: Option<String>,
    /// Roda o processo com `data/` como diretório de trabalho (cria `data/files` e `data/logs`).
    #[arg(long)]
    pub workdir_data: bool,
    /// Usuário Linux do app; padrão `hph-<nome>`.
    #[arg(long)]
    pub linux_user: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum EnvCommand {
    /// Lista os nomes das variáveis; os valores nunca saem pela API.
    Get { app: String },
    /// Grava variáveis. Valores na linha de comando aparecem no `ps`: prefira `--stdin`.
    Set(EnvSetArgs),
    /// Remove variáveis.
    Unset(EnvUnsetArgs),
    /// Grava as variáveis de um arquivo `.env`. Os valores não aparecem na saída nem nos erros.
    Import(EnvImportArgs),
    /// Versões do env do app: quando, quem, por qual interface e quais nomes mudaram (nunca valores).
    History { app: String },
    /// Nomes que diferem entre duas versões; sem a segunda, compara com a mais recente.
    Diff {
        app: String,
        from: u32,
        to: Option<u32>,
    },
    /// Volta o env para uma versão. Grava uma versão nova; o histórico não é reescrito.
    Rollback(EnvRollbackArgs),
}

#[derive(Debug, Args)]
pub struct EnvRollbackArgs {
    pub app: String,
    /// Número da versão de `env history`.
    pub version: u32,
    /// Repita o nome do app para confirmar que todas as variáveis serão trocadas.
    #[arg(long)]
    pub confirm: Option<String>,
    /// Reinicia o app depois de gravar.
    #[arg(long)]
    pub restart: bool,
}

#[derive(Debug, Args)]
pub struct EnvImportArgs {
    pub app: String,
    /// Arquivo `.env` (`NOME=valor`, aspas simples ou duplas, `#` de comentário).
    pub file: std::path::PathBuf,
    /// Reinicia o app depois de gravar.
    #[arg(long)]
    pub restart: bool,
}

#[derive(Debug, Args)]
pub struct EnvSetArgs {
    pub app: String,
    /// Pares `NOME=valor`.
    pub pairs: Vec<String>,
    /// Lê pares `NOME=valor`, um por linha, da entrada padrão.
    #[arg(long)]
    pub stdin: bool,
    /// Reinicia o app depois de gravar.
    #[arg(long)]
    pub restart: bool,
}

#[derive(Debug, Args)]
pub struct EnvUnsetArgs {
    pub app: String,
    #[arg(required = true)]
    pub keys: Vec<String>,
    /// Reinicia o app depois de gravar.
    #[arg(long)]
    pub restart: bool,
}

#[derive(Debug, Subcommand)]
pub enum DomainCommand {
    /// Lista os domínios com o estado do certificado TLS de cada um; sem app, os de todos.
    List { app: Option<String> },
    /// Define o domínio do app.
    Set {
        app: String,
        #[arg(id = "domain_host", value_name = "HOST")]
        host: String,
    },
    /// Remove o domínio do app, e os aliases junto.
    Unset { app: String },
    /// Acrescenta um alias: outro host para o mesmo app (exige o domínio principal).
    AliasAdd {
        app: String,
        #[arg(id = "domain_host", value_name = "HOST")]
        host: String,
    },
    /// Remove um alias.
    AliasRemove {
        app: String,
        #[arg(id = "domain_host", value_name = "HOST")]
        host: String,
    },
    /// Cabeçalhos de resposta de um domínio do app (principal ou alias).
    #[command(subcommand)]
    Header(HeaderCommand),
}

#[derive(Debug, Subcommand)]
pub enum HeaderCommand {
    /// Define um cabeçalho na resposta do domínio (só nomes da lista permitida).
    Set {
        app: String,
        #[arg(id = "header_host", value_name = "HOST")]
        host: String,
        #[arg(value_name = "NOME")]
        name: String,
        #[arg(value_name = "VALOR")]
        value: String,
    },
    /// Manda remover o cabeçalho da resposta que o app devolve.
    Strip {
        app: String,
        #[arg(id = "header_host", value_name = "HOST")]
        host: String,
        #[arg(value_name = "NOME")]
        name: String,
    },
    /// Tira a regra do cabeçalho: ele volta a vir do app.
    Unset {
        app: String,
        #[arg(id = "header_host", value_name = "HOST")]
        host: String,
        #[arg(value_name = "NOME")]
        name: String,
    },
    /// Lista os cabeçalhos configurados do app.
    List { app: String },
}

#[derive(Debug, Subcommand)]
pub enum DbCommand {
    /// Cria o banco do app (não faz nada se já existir).
    Provision { app: String },
    /// Mostra o banco do app.
    Show { app: String },
    /// Faz um backup agora.
    Backup { app: String },
    /// Lista os backups, do mais novo para o mais antigo.
    Backups { app: String },
    /// Restaura um backup, sobrescrevendo o banco atual.
    Restore(RestoreArgs),
}

#[derive(Debug, Args)]
pub struct RestoreArgs {
    pub app: String,
    /// Id de um backup de `db backups`.
    pub backup: String,
    /// Repita o nome do app para confirmar que o banco será sobrescrito.
    #[arg(long)]
    pub confirm: Option<String>,
}

#[derive(Debug, Args)]
pub struct HealthArgs {
    pub app: String,
    /// Janela da série e dos incidentes: `24h`, `7d` ou `30d`.
    #[arg(long, default_value = "24h")]
    pub range: String,
}

#[derive(Debug, Args)]
pub struct EventsArgs {
    /// App; sem ele, os eventos de todos os apps que você pode ler.
    pub app: Option<String>,
    /// Desde quando: instante RFC 3339 ou janela (`90s`, `10m`, `2h`, `1d`).
    #[arg(long)]
    pub since: Option<String>,
    /// Só estes tipos (repita ou separe por vírgula): `deploy`, `crash`, `oom_kill`…
    #[arg(long = "type", value_delimiter = ',')]
    pub types: Vec<String>,
    /// Quantos eventos trazer (1 a 200).
    #[arg(short = 'n', long, default_value_t = 50)]
    pub limit: usize,
}

#[derive(Debug, Args)]
pub struct LogsArgs {
    pub app: String,
    /// Quantas linhas finais trazer.
    #[arg(short = 'n', long, default_value_t = 100)]
    pub lines: usize,
    /// Desde quando: instante RFC 3339 ou janela (`90s`, `10m`, `2h`, `1d`).
    #[arg(long)]
    pub since: Option<String>,
    /// Acompanha até você sair (Ctrl+C).
    #[arg(short = 'f', long)]
    pub follow: bool,
}

#[derive(Debug, Subcommand)]
pub enum AuditCommand {
    /// Registros da trilha, do mais novo para o mais antigo.
    List(AuditListArgs),
    /// Exporta a trilha em ordem cronológica.
    Export(AuditExportArgs),
    /// Confere a cadeia de hashes da trilha.
    Verify,
}

#[derive(Debug, Clone, Args)]
pub struct AuditFilterArgs {
    /// Só registros desse app.
    #[arg(long)]
    pub app: Option<String>,
    /// Só registros desse ator (`cli:alice`).
    #[arg(long)]
    pub actor: Option<String>,
    /// Só registros dessa operação (`app.create`).
    #[arg(long)]
    pub op: Option<String>,
    /// A partir de: instante RFC 3339 ou janela (`2h`, `7d`).
    #[arg(long)]
    pub since: Option<String>,
    /// Até: instante RFC 3339 ou janela.
    #[arg(long)]
    pub until: Option<String>,
}

#[derive(Debug, Args)]
pub struct AuditListArgs {
    #[command(flatten)]
    pub filter: AuditFilterArgs,
    /// Quantos registros mostrar.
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
    /// Grants e papéis atribuídos.
    List,
    /// Acrescenta um grant ou atribui um papel.
    #[command(subcommand)]
    Add(GrantsAdd),
    /// Remove um grant ou revoga um papel.
    #[command(subcommand)]
    Remove(GrantsRemove),
}

#[derive(Debug, Subcommand)]
pub enum GrantsAdd {
    /// `ID` (letras, dígitos, `.`, `_`, `-`), `SUBJECT` (`user:<ator>`, `role:<papel>` ou `any`).
    Grant(AddGrantArgs),
    /// Atribui o papel ao ator.
    Role { actor: String, role: String },
}

#[derive(Debug, Args)]
pub struct AddGrantArgs {
    pub id: String,
    pub subject: String,
    pub permission: String,
    /// Onde vale: `global`, `app`, `app:<nome>` ou `<tipo>:<id>`.
    #[arg(long, default_value = "global")]
    pub on: String,
    /// Nega em vez de permitir.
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
