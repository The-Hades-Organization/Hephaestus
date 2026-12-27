//! Senha do papel do app e a URL de conexão. A senha nunca vai para log, auditoria nem resposta.

use std::fmt;
use std::io::Read;
use std::path::Path;

use crate::error::CoreError;
use hephaestus_api::tr;

const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
pub const PASSWORD_LEN: usize = 32;
/// Maior múltiplo de 62 abaixo de 256: bytes a partir daqui são descartados para o sorteio não
/// favorecer os primeiros símbolos do alfabeto.
const REJECT_FROM: u8 = 248;
const URANDOM: &str = "/dev/urandom";

/// Fonte de bytes aleatórios, injetável para os testes serem determinísticos.
pub trait RandomSource: Send + Sync {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CoreError>;
}

/// `/dev/urandom` do kernel.
pub struct OsRandom;

impl RandomSource for OsRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CoreError> {
        std::fs::File::open(URANDOM)
            .and_then(|mut file| file.read_exact(buf))
            .map_err(|error| {
                CoreError::Internal(tr!(
                    "no randomness from the system: {error}",
                    "sem aleatoriedade do sistema: {error}"
                ))
            })
    }
}

/// Senha gerada. Só letras e dígitos: entra em SQL e em URL sem escape.
pub struct Password(String);

impl Password {
    pub fn generate(random: &dyn RandomSource) -> Result<Self, CoreError> {
        let mut text = String::with_capacity(PASSWORD_LEN);
        let mut pool = [0u8; PASSWORD_LEN * 2];
        while text.len() < PASSWORD_LEN {
            random.fill(&mut pool)?;
            for byte in pool.iter().copied().filter(|b| *b < REJECT_FROM) {
                if text.len() == PASSWORD_LEN {
                    break;
                }
                text.push(char::from(ALPHABET[usize::from(byte) % ALPHABET.len()]));
            }
        }
        Ok(Self(text))
    }

    /// O texto da senha. Quem chama é responsável por não o registrar.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(***)")
    }
}

/// Troca a senha por `***` num texto (saída de erro de `psql`, que pode ecoar o comando).
pub fn scrub(text: &str, password: &Password) -> String {
    text.replace(password.expose(), "***")
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `DATABASE_URL` do app, pelo socket local do Postgres. O diretório do socket vai codificado na
/// autoridade (`@%2Fvar%2Frun%2Fpostgresql/`): clientes que ignoram parâmetros da query (tokio_postgres,
/// por exemplo) iriam por TCP em `localhost`, que pode ser outro servidor.
pub fn database_url(role: &str, password: &Password, database: &str, socket_dir: &Path) -> String {
    format!(
        "postgresql://{}:{}@{}/{}",
        percent_encode(role),
        percent_encode(password.expose()),
        percent_encode(&socket_dir.to_string_lossy()),
        percent_encode(database),
    )
}

/// Converte a forma antiga (`@localhost/<banco>?host=<socket>`) para a atual, mantendo usuário e senha.
/// `None` se a URL já está na forma atual ou não é a forma antiga.
pub fn upgrade_legacy_url(url: &str) -> Option<String> {
    let (userinfo, rest) = url
        .strip_prefix("postgresql://")?
        .split_once("@localhost/")?;
    let (database, query) = rest.split_once('?')?;
    let socket = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("host="))?;
    Some(format!("postgresql://{userinfo}@{socket}/{database}"))
}

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;

    use super::*;

    /// Bytes de uma sequência fixa, repetida.
    pub struct CountingRandom(pub Mutex<u8>);

    impl Default for CountingRandom {
        fn default() -> Self {
            Self::new()
        }
    }

    impl CountingRandom {
        pub fn new() -> Self {
            Self(Mutex::new(0))
        }
    }

    impl RandomSource for CountingRandom {
        fn fill(&self, buf: &mut [u8]) -> Result<(), CoreError> {
            let mut next = self.0.lock().unwrap();
            for byte in buf {
                *byte = *next;
                *next = next.wrapping_add(7);
            }
            Ok(())
        }
    }

    /// Alterna um byte descartável (255) com o byte 3.
    struct Alternating;

    impl RandomSource for Alternating {
        fn fill(&self, buf: &mut [u8]) -> Result<(), CoreError> {
            for (index, byte) in buf.iter_mut().enumerate() {
                *byte = if index % 2 == 0 { 255 } else { 3 };
            }
            Ok(())
        }
    }

    #[test]
    fn password_has_the_fixed_length_and_only_letters_and_digits() {
        let password = Password::generate(&CountingRandom::new()).unwrap();
        assert_eq!(password.expose().len(), PASSWORD_LEN);
        assert!(password.expose().bytes().all(|b| b.is_ascii_alphanumeric()));
    }

    #[test]
    fn bytes_in_the_biased_tail_are_discarded() {
        let password = Password::generate(&Alternating).unwrap();
        assert_eq!(password.expose(), "D".repeat(PASSWORD_LEN));
    }

    #[test]
    fn debug_and_scrub_never_show_the_password() {
        let password = Password::generate(&CountingRandom::new()).unwrap();
        assert!(!format!("{password:?}").contains(password.expose()));
        let echoed = format!("ERROR: syntax near '{}'", password.expose());
        assert!(!scrub(&echoed, &password).contains(password.expose()));
    }

    #[test]
    fn url_goes_through_the_local_socket_and_encodes_the_parts() {
        let password = Password::generate(&CountingRandom::new()).unwrap();
        let url = database_url(
            "app_loja",
            &password,
            "app_loja",
            Path::new("/var/run/postgresql"),
        );
        assert!(url.starts_with("postgresql://app_loja:"));
        assert!(url.ends_with("@%2Fvar%2Frun%2Fpostgresql/app_loja"));
        assert!(!url.contains('?'));
        assert!(url.contains(password.expose()));
    }

    #[test]
    fn legacy_url_is_upgraded_keeping_credentials() {
        let legacy =
            "postgresql://app_loja:s3nha@localhost/app_loja?host=%2Fvar%2Frun%2Fpostgresql";
        assert_eq!(
            upgrade_legacy_url(legacy).as_deref(),
            Some("postgresql://app_loja:s3nha@%2Fvar%2Frun%2Fpostgresql/app_loja")
        );
    }

    #[test]
    fn current_or_foreign_url_is_not_upgraded() {
        assert_eq!(
            upgrade_legacy_url("postgresql://u:p@%2Fvar%2Frun%2Fpostgresql/db"),
            None
        );
        assert_eq!(upgrade_legacy_url("postgres://app@localhost/loja"), None);
        assert_eq!(upgrade_legacy_url("postgresql://u:p@localhost/db"), None);
    }
}
