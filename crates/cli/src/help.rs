//! `--help` in the chosen language. clap takes the texts from the doc comments, in English; here is
//! the Portuguese version of each one. The words that clap itself writes ("Usage", "Options") stay
//! in English.

use clap::{Command, CommandFactory};
use hephaestus_api::Lang;

use crate::cli::Cli;

pub const LANG_VARIABLE: &str = "HEPHAESTUS_LANG";

/// The language is needed before the parsing, because `--help` and the errors come out of it. An
/// invalid `--lang` is refused by clap; an invalid variable counts as absent.
pub fn chosen_lang(args: &[String], variable: Option<&str>) -> Lang {
    let mut flag = None;
    for (index, arg) in args.iter().enumerate() {
        if arg == "--" {
            break;
        }
        if arg == "--lang" {
            flag = args.get(index + 1).map(String::as_str);
        } else if let Some(value) = arg.strip_prefix("--lang=") {
            flag = Some(value);
        }
    }
    flag.or(variable)
        .and_then(|text| text.parse().ok())
        .unwrap_or_default()
}

pub fn command(lang: Lang) -> Command {
    match lang {
        Lang::En => Cli::command(),
        Lang::PtBr => translated(Cli::command()),
    }
}

fn portuguese(text: &str) -> Option<&'static str> {
    HELP.iter().find(|(en, _)| *en == text).map(|(_, pt)| *pt)
}

fn translated(command: Command) -> Command {
    let about = command
        .get_about()
        .and_then(|text| portuguese(&text.to_string()));
    let command = match about {
        Some(text) => command.about(text),
        None => command,
    };
    command
        .mut_args(|arg| {
            let help = arg
                .get_help()
                .and_then(|text| portuguese(&text.to_string()));
            match help {
                Some(text) => arg.help(text),
                None => arg,
            }
        })
        .mut_subcommands(translated)
}

const HELP: &[(&str, &str)] = &[
    (
        "Manages Rust apps on a small VPS",
        "Gerencia apps Rust numa VPS pequena",
    ),
    ("Unix socket of the daemon", "Socket unix do daemon"),
    (
        "Machine output: one JSON object per command (one per line in `logs -f`)",
        "Saída de máquina: um objeto JSON por comando (um por linha em `logs -f`)",
    ),
    (
        "Talks to the daemon of a peer (`[[peers]]` in the config) instead of the one on this host",
        "Fala com o daemon de um par (`[[peers]]` do config) em vez do deste host",
    ),
    (
        "Config that the `[[peers]]` come from",
        "Config de onde saem os `[[peers]]`",
    ),
    (
        "Runs the daemon and returns only when it ends",
        "Sobe o daemon e só volta quando ele termina",
    ),
    ("Shows the version of the CLI", "Mostra a versão da CLI"),
    (
        "Serves MCP on stdin/stdout, talking to the daemon over the unix socket",
        "Serve o MCP em stdin/stdout, falando com o daemon pelo socket unix",
    ),
    (
        "Health of the daemon and identity of the caller",
        "Saúde do daemon e identidade de quem pergunta",
    ),
    (
        "Who the daemon sees in you: actor, interface and roles",
        "Quem o daemon enxerga em você: ator, interface e papéis",
    ),
    ("Lists, shows and creates apps", "Lista, mostra e cria apps"),
    ("Starts an app", "Liga um app"),
    ("Stops an app", "Desliga um app"),
    ("Restarts an app", "Reinicia um app"),
    (
        "Activates a release: sends a binary, or pulls a release from GitHub with `--from-release`",
        "Ativa uma release: envia um binário, ou puxa uma release do GitHub com `--from-release`",
    ),
    (
        "Goes back to a previous release",
        "Volta para uma release anterior",
    ),
    (
        "Deploy strategy of the app: without a value, shows it; `blue_green` or `restart` chooses it; `default` goes back to the config file or to the default",
        "Estratégia de deploy do app: sem valor, mostra; `blue_green` ou `restart` escolhe; `default` volta ao arquivo de configuração ou ao padrão",
    ),
    (
        "`blue_green`, `restart` or `default`",
        "`blue_green`, `restart` ou `default`",
    ),
    (
        "Deploy options of the app (`health_url`, `drain_secs`, GitHub source): without a flag, shows them; with a flag, stores the choice on top of the daemon's file",
        "Opções de deploy do app (`health_url`, `drain_secs`, fonte GitHub): sem flag, mostra; com flag, guarda por cima do arquivo do daemon",
    ),
    (
        "Installed releases of an app; with `--remote`, the ones published in its GitHub source",
        "Releases instaladas de um app; com `--remote`, as publicadas na fonte GitHub dele",
    ),
    (
        "Lists the releases of the GitHub source instead of the installed ones",
        "Lista as releases da fonte GitHub em vez das instaladas",
    ),
    (
        "Environment variables of an app",
        "Variáveis de ambiente de um app",
    ),
    ("Public domain of an app", "Domínio público de um app"),
    (
        "Managed Postgres database of an app",
        "Banco Postgres gerenciado de um app",
    ),
    (
        "Compares a hephaestus.toml with the current state, without changing anything. Exits with 0 when nothing differs and with 2 when something does; errors use the other exit codes",
        "Compara um hephaestus.toml com o estado atual, sem mudar nada. Sai com 0 sem diferença e com 2 quando há; erros usam os outros códigos de saída",
    ),
    (
        "`hephaestus.toml` file (one app per file)",
        "Arquivo `hephaestus.toml` (um app por arquivo)",
    ),
    (
        "Applies a hephaestus.toml in the safe order. Stopping halfway keeps what was applied; running again converges. Never deploys a release",
        "Aplica um hephaestus.toml na ordem segura. Parar no meio deixa o que já foi aplicado; rodar de novo converge. Nunca faz deploy de release",
    ),
    (
        "Confirms that the plan may take something offline (domain, instance, header)",
        "Confirma que o plano pode tirar algo do ar (domínio, instância, cabeçalho)",
    ),
    (
        "Prints the hephaestus.toml of the current state of an app",
        "Imprime o hephaestus.toml do estado atual de um app",
    ),
    (
        "Logs of an app, from the journal of its unit",
        "Logs de um app, do journal da unit dele",
    ),
    (
        "Availability of an app: state, percentages, incidents",
        "Disponibilidade de um app: estado, porcentagens, incidentes",
    ),
    (
        "Timeline of events: deploys, crashes, restarts, health",
        "Linha do tempo de eventos: deploys, quedas, reinícios, saúde",
    ),
    ("Audit trail", "Trilha de auditoria"),
    ("Permissions and roles", "Permissões e papéis"),
    (
        "Configured peers: other hosts that this CLI, the panel and MCP query",
        "Pares configurados: outros hosts que esta CLI, o painel e o MCP consultam",
    ),
    (
        "Lists the peers in the config (without the token)",
        "Lista os pares do config (sem o token)",
    ),
    (
        "Probes each peer: reachable, latency and version",
        "Sonda cada par: alcançável, latência e versão",
    ),
    (
        "ELF binary (x86_64 or aarch64 Linux)",
        "Binário ELF (x86_64 ou aarch64 Linux)",
    ),
    ("Version of the release", "Versão da release"),
    (
        "Pulls from the app's GitHub source: a tag, or `latest`",
        "Puxa da fonte GitHub da app: uma tag, ou `latest`",
    ),
    (
        "Target release; without it, the previous one",
        "Release de destino; sem ela, a anterior",
    ),
    (
        "Lists the apps that you can see",
        "Lista os apps que você pode ver",
    ),
    ("Shows an app", "Mostra um app"),
    ("Creates an app", "Cria um app"),
    (
        "Removes an app: unit, route, releases, env, directories and user. The database stays, unless `--drop-database`",
        "Remove um app: unit, rota, releases, env, diretórios e usuário. O banco fica, salvo `--drop-database`",
    ),
    (
        "Changes how many instances the app runs. Scaling up waits for health before joining the load balancer; scaling down leaves the load balancer first and requires `--confirm` with the app's name",
        "Muda quantas instâncias o app roda. Subir espera a saúde antes de entrar no balanceador; reduzir tira do balanceador primeiro e exige `--confirm` com o nome do app",
    ),
    (
        "Changes the memory and CPU limits of the app: rewrites the unit and restarts the app. Admin only",
        "Muda os limites de memória e CPU do app: reescreve a unit e reinicia o app. Só admin",
    ),
    (
        "Memory limit (`MemoryMax`) in MB",
        "Teto de memória (`MemoryMax`) em MB",
    ),
    (
        "CPU quota (`CPUQuota`) as a percentage of one core",
        "Quota de CPU (`CPUQuota`) em porcentagem de um núcleo",
    ),
    (
        "Health URL on loopback; with it, deploys become blue/green",
        "URL de saúde em loopback; com ela o deploy passa a ser azul/verde",
    ),
    (
        "Seconds to drain the old release (0 to 300)",
        "Segundos de drenagem da release antiga (0 a 300)",
    ),
    (
        "Repository of the GitHub source (`owner/name`); requires `--asset-pattern`",
        "Repositório da fonte GitHub (`dono/nome`); exige `--asset-pattern`",
    ),
    (
        "Pattern of the release asset for this machine",
        "Padrão do asset da release para esta máquina",
    ),
    (
        "Name of the checksums file (default `checksums.txt`)",
        "Nome do arquivo de checksums (padrão `checksums.txt`)",
    ),
    (
        "Deletes the stored choice and goes back to the daemon's file (`health_url`, `drain_secs`, `github`)",
        "Apaga a escolha guardada e volta ao arquivo do daemon (`health_url`, `drain_secs`, `github`)",
    ),
    (
        "How many instances the app must have (from 1 to the daemon's limit)",
        "Quantas instâncias o app deve ter (de 1 ao teto do daemon)",
    ),
    (
        "Repeat the app's name; required to reduce the number of instances",
        "Repita o nome do app; obrigatório para reduzir o número de instâncias",
    ),
    (
        "Repeat the app's name to confirm the removal",
        "Repita o nome do app para confirmar a remoção",
    ),
    (
        "Also removes the app's database and role, after a final backup",
        "Também remove o banco e o papel do app, depois de um backup final",
    ),
    (
        "Port where the app listens on 127.0.0.1",
        "Porta em que o app escuta em 127.0.0.1",
    ),
    (
        "Memory limit of the cgroup, in MB",
        "Teto de memória do cgroup, em MB",
    ),
    (
        "CPU limit in % of one core",
        "Teto de CPU em % de um núcleo",
    ),
    (
        "Runs the process with `data/` as the working directory (creates `data/files` and `data/logs`)",
        "Roda o processo com `data/` como diretório de trabalho (cria `data/files` e `data/logs`)",
    ),
    (
        "Linux user of the app; default `hph-<name>`",
        "Usuário Linux do app; padrão `hph-<nome>`",
    ),
    (
        "Lists the names of the variables; the values never leave through the API",
        "Lista os nomes das variáveis; os valores nunca saem pela API",
    ),
    (
        "Writes variables. Values on the command line show up in `ps`: prefer `--stdin`",
        "Grava variáveis. Valores na linha de comando aparecem no `ps`: prefira `--stdin`",
    ),
    ("Removes variables", "Remove variáveis"),
    (
        "Writes the variables of a `.env` file. The values do not appear in the output or in the errors",
        "Grava as variáveis de um arquivo `.env`. Os valores não aparecem na saída nem nos erros",
    ),
    (
        "Versions of the app's env: when, who, through which interface and which names changed (never values)",
        "Versões do env do app: quando, quem, por qual interface e quais nomes mudaram (nunca valores)",
    ),
    (
        "Names that differ between two versions; without the second one, compares with the latest",
        "Nomes que diferem entre duas versões; sem a segunda, compara com a mais recente",
    ),
    (
        "Takes the env back to a version. Writes a new version; the history is not rewritten",
        "Volta o env para uma versão. Grava uma versão nova; o histórico não é reescrito",
    ),
    (
        "Version number from `env history`",
        "Número da versão de `env history`",
    ),
    (
        "Repeat the app's name to confirm that every variable will be replaced",
        "Repita o nome do app para confirmar que todas as variáveis serão trocadas",
    ),
    (
        "Restarts the app after writing",
        "Reinicia o app depois de gravar",
    ),
    (
        "`.env` file (`NAME=value`, single or double quotes, `#` for comments)",
        "Arquivo `.env` (`NOME=valor`, aspas simples ou duplas, `#` de comentário)",
    ),
    ("`NAME=value` pairs", "Pares `NOME=valor`"),
    (
        "Reads `NAME=value` pairs, one per line, from standard input",
        "Lê pares `NOME=valor`, um por linha, da entrada padrão",
    ),
    (
        "Lists the domains with the state of each one's TLS certificate; without an app, those of all apps",
        "Lista os domínios com o estado do certificado TLS de cada um; sem app, os de todos",
    ),
    ("Sets the app's domain", "Define o domínio do app"),
    (
        "Removes the app's domain, and its aliases with it",
        "Remove o domínio do app, e os aliases junto",
    ),
    (
        "Adds an alias: another host for the same app (requires the primary domain)",
        "Acrescenta um alias: outro host para o mesmo app (exige o domínio principal)",
    ),
    ("Removes an alias", "Remove um alias"),
    (
        "Response headers of one of the app's domains (primary or alias)",
        "Cabeçalhos de resposta de um domínio do app (principal ou alias)",
    ),
    (
        "Sets a header in the domain's response (only names on the allowed list)",
        "Define um cabeçalho na resposta do domínio (só nomes da lista permitida)",
    ),
    (
        "Removes the header from the response that the app returns",
        "Manda remover o cabeçalho da resposta que o app devolve",
    ),
    (
        "Drops the header's rule: the header comes from the app again",
        "Tira a regra do cabeçalho: ele volta a vir do app",
    ),
    (
        "Lists the app's configured headers",
        "Lista os cabeçalhos configurados do app",
    ),
    (
        "Creates the app's database (does nothing if it already exists)",
        "Cria o banco do app (não faz nada se já existir)",
    ),
    ("Shows the app's database", "Mostra o banco do app"),
    ("Takes a backup now", "Faz um backup agora"),
    (
        "Lists the backups, newest first",
        "Lista os backups, do mais novo para o mais antigo",
    ),
    (
        "Restores a backup, overwriting the current database",
        "Restaura um backup, sobrescrevendo o banco atual",
    ),
    (
        "Id of a backup from `db backups`",
        "Id de um backup de `db backups`",
    ),
    (
        "Repeat the app's name to confirm that the database will be overwritten",
        "Repita o nome do app para confirmar que o banco será sobrescrito",
    ),
    (
        "Window of the series and of the incidents: `24h`, `7d` or `30d`",
        "Janela da série e dos incidentes: `24h`, `7d` ou `30d`",
    ),
    (
        "App; without it, the events of every app that you can read",
        "App; sem ele, os eventos de todos os apps que você pode ler",
    ),
    (
        "Since when: RFC 3339 instant or window (`90s`, `10m`, `2h`, `1d`)",
        "Desde quando: instante RFC 3339 ou janela (`90s`, `10m`, `2h`, `1d`)",
    ),
    (
        "Only these types (repeat or separate with commas): `deploy`, `crash`, `oom_kill`…",
        "Só estes tipos (repita ou separe por vírgula): `deploy`, `crash`, `oom_kill`…",
    ),
    (
        "How many events to bring (1 to 200)",
        "Quantos eventos trazer (1 a 200)",
    ),
    (
        "How many of the last lines to bring",
        "Quantas linhas finais trazer",
    ),
    (
        "Follows until you quit (Ctrl+C)",
        "Acompanha até você sair (Ctrl+C)",
    ),
    (
        "Records of the trail, newest first",
        "Registros da trilha, do mais novo para o mais antigo",
    ),
    (
        "Exports the trail in chronological order",
        "Exporta a trilha em ordem cronológica",
    ),
    (
        "Checks the trail's hash chain",
        "Confere a cadeia de hashes da trilha",
    ),
    ("Only records of this app", "Só registros desse app"),
    (
        "Only records of this actor (`cli:alice`)",
        "Só registros desse ator (`cli:alice`)",
    ),
    (
        "Only records of this operation (`app.create`)",
        "Só registros dessa operação (`app.create`)",
    ),
    (
        "From: RFC 3339 instant or window (`2h`, `7d`)",
        "A partir de: instante RFC 3339 ou janela (`2h`, `7d`)",
    ),
    (
        "Until: RFC 3339 instant or window",
        "Até: instante RFC 3339 ou janela",
    ),
    ("How many records to show", "Quantos registros mostrar"),
    ("Grants and assigned roles", "Grants e papéis atribuídos"),
    (
        "Adds a grant or assigns a role",
        "Acrescenta um grant ou atribui um papel",
    ),
    (
        "Removes a grant or revokes a role",
        "Remove um grant ou revoga um papel",
    ),
    (
        "`ID` (letters, digits, `.`, `_`, `-`), `SUBJECT` (`user:<actor>`, `role:<role>` or `any`)",
        "`ID` (letras, dígitos, `.`, `_`, `-`), `SUBJECT` (`user:<ator>`, `role:<papel>` ou `any`)",
    ),
    ("Assigns the role to the actor", "Atribui o papel ao ator"),
    (
        "Where it applies: `global`, `app`, `app:<name>` or `<type>:<id>`",
        "Onde vale: `global`, `app`, `app:<nome>` ou `<tipo>:<id>`",
    ),
    ("Denies instead of allowing", "Nega em vez de permitir"),
    (
        "Language of the texts: `en` or `pt-BR`. Without it, `HEPHAESTUS_LANG`, then English",
        "Idioma dos textos: `en` ou `pt-BR`. Sem ela, `HEPHAESTUS_LANG`, depois inglês",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    /// Every text of the tree, with the path of its command.
    fn texts(command: &Command, path: &str, found: &mut Vec<(String, String)>) {
        let path = format!("{path} {}", command.get_name());
        assert!(command.get_long_about().is_none(), "{path}: one paragraph");
        found.extend(command.get_about().map(|t| (path.clone(), t.to_string())));
        for arg in command.get_arguments() {
            assert!(arg.get_long_help().is_none(), "{path}: one paragraph");
            found.extend(arg.get_help().map(|t| (path.clone(), t.to_string())));
        }
        for sub in command.get_subcommands() {
            texts(sub, &path, found);
        }
    }

    #[test]
    fn every_help_text_has_a_portuguese_version() {
        let mut found = Vec::new();
        texts(&Cli::command(), "", &mut found);
        assert!(found.len() > 100, "{}", found.len());
        for (path, text) in found {
            assert!(portuguese(&text).is_some(), "{path}: {text}");
        }
    }

    #[test]
    fn the_help_follows_the_language() {
        let help = |lang| command(lang).render_long_help().to_string();
        assert!(help(Lang::En).contains("Audit trail"));
        assert!(help(Lang::PtBr).contains("Trilha de auditoria"));
        assert!(!help(Lang::PtBr).contains("Audit trail"));
    }

    #[test]
    fn the_flag_wins_over_the_variable_and_english_is_the_default() {
        assert_eq!(chosen_lang(&args(&["status"]), None), Lang::En);
        assert_eq!(chosen_lang(&args(&["status"]), Some("pt-BR")), Lang::PtBr);
        assert_eq!(chosen_lang(&args(&["status"]), Some("klingon")), Lang::En);
        for list in [
            &["--lang", "pt-BR", "status"][..],
            &["status", "--lang=pt-br"],
        ] {
            assert_eq!(chosen_lang(&args(list), None), Lang::PtBr, "{list:?}");
        }
        assert_eq!(
            chosen_lang(&args(&["--lang", "en", "status"]), Some("pt-BR")),
            Lang::En
        );
        assert_eq!(
            chosen_lang(&args(&["x", "--", "--lang=pt"]), None),
            Lang::En
        );
    }
}
