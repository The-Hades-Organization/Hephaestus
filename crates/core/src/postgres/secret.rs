//! Password of the app's role and the connection URL. The password never goes to a log, audit record or
//! response.

use std::fmt;
use std::io::Read;
use std::path::Path;

use crate::error::CoreError;
use hephaestus_api::tr;

const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
pub const PASSWORD_LEN: usize = 32;
/// Largest multiple of 62 below 256: bytes from here on are discarded so that the draw does not favour the
/// first symbols of the alphabet.
const REJECT_FROM: u8 = 248;
const URANDOM: &str = "/dev/urandom";

/// Source of random bytes, injectable so that the tests are deterministic.
pub trait RandomSource: Send + Sync {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CoreError>;
}

/// The kernel's `/dev/urandom`.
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

/// Generated password. Only letters and digits: it goes into SQL and URLs without escaping.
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

    /// The text of the password. The caller is responsible for not logging it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(***)")
    }
}

/// Replaces the password with `***` in a text (error output of `psql`, which can echo the command).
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

/// The app's `DATABASE_URL`, through the local Postgres socket. The socket directory is encoded in the
/// authority (`@%2Fvar%2Frun%2Fpostgresql/`): clients that ignore query parameters (tokio_postgres, for
/// example) would go over TCP to `localhost`, which can be another server.
pub fn database_url(role: &str, password: &Password, database: &str, socket_dir: &Path) -> String {
    format!(
        "postgresql://{}:{}@{}/{}",
        percent_encode(role),
        percent_encode(password.expose()),
        percent_encode(&socket_dir.to_string_lossy()),
        percent_encode(database),
    )
}

/// `true` if the URL is one that this daemon writes, or wrote in the old form, for the app: the role and the database
/// have the app's `name`, and the host is the socket. The name has only `[a-z0-9_]`, so there is nothing to decode.
/// The env file can have the value in quotes.
pub fn is_managed_url(url: &str, name: &str) -> bool {
    let url = url.trim_matches(['"', '\'']);
    let address = url.split('?').next().unwrap_or_default();
    address
        .strip_prefix("postgresql://")
        .and_then(|rest| rest.split_once(':'))
        .filter(|(user, _)| *user == name)
        .and_then(|(_, rest)| rest.rsplit_once('/'))
        .is_some_and(|(host, database)| {
            database == name && (host.contains("@%2F") || host.ends_with("@localhost"))
        })
}

/// Converts the old form (`@localhost/<database>?host=<socket>`) to the current one, keeping user and
/// password. `None` if the URL is already in the current form or is not the old form.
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

    /// Bytes of a fixed, repeated sequence.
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

    /// Alternates a byte to be discarded (255) with the byte 3.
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
    fn only_the_urls_of_the_app_itself_are_managed() {
        for managed in [
            "postgresql://app_loja:pw@%2Fvar%2Frun%2Fpostgresql/app_loja",
            "\"postgresql://app_loja:pw@localhost/app_loja?host=%2Fvar%2Frun%2Fpostgresql\"",
        ] {
            assert!(is_managed_url(managed, "app_loja"), "{managed}");
        }
        for foreign in [
            "postgresql://app_loja:pw@localhost/other",
            "postgresql://app_loja:pw@db.example.com/app_loja",
            "postgresql://shop:pw@%2Fvar%2Frun%2Fpostgresql/app_loja",
            "mysql://app_loja:pw@localhost/app_loja",
            "",
        ] {
            assert!(!is_managed_url(foreign, "app_loja"), "{foreign}");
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
