//! Chave do histórico de env e a criptografia das versões.
//!
//! Escolha: `chacha20poly1305` (RustCrypto), cifra XChaCha20-Poly1305. É pequena (sem `std`, sem
//! `aes`), tem revisão externa publicada (NCC Group, 2020), roda em tempo constante sem depender de
//! instrução de CPU e o nonce de 192 bits é sorteado por versão sem risco prático de colisão (com
//! AES-GCM, o nonce de 96 bits pede contador ou conta de colisões).
//!
//! O arquivo da chave guarda 32 bytes aleatórios em hexadecimal (0600). Dele saem duas subchaves
//! por HMAC-SHA256 com rótulos distintos: uma para a AEAD e outra para as impressões dos valores
//! (o que decide "alterada" sem guardar nem mostrar o valor). A chave nunca sai pela API, pelo log
//! nem pela auditoria: o `Debug` dela não imprime nada.

use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::error::CoreError;
use hephaestus_api::tr;

pub(crate) const MASTER_BYTES: usize = 32;
pub const NONCE_BYTES: usize = 24;
const FINGERPRINT_BYTES: usize = 16;
/// Modo do arquivo da chave: só o dono do daemon lê.
pub const KEY_FILE_MODE: u32 = 0o600;
const AEAD_LABEL: &[u8] = b"hephaestus/env-history/aead/v1";
const FINGERPRINT_LABEL: &[u8] = b"hephaestus/env-history/fingerprint/v1";

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone)]
pub struct EnvHistoryKey {
    aead: [u8; MASTER_BYTES],
    fingerprint: [u8; MASTER_BYTES],
}

impl fmt::Debug for EnvHistoryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(tr("EnvHistoryKey(<hidden>)", "EnvHistoryKey(<oculta>)"))
    }
}

fn derive(master: &[u8; MASTER_BYTES], label: &[u8]) -> Result<[u8; MASTER_BYTES], CoreError> {
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(master).map_err(|_| {
        CoreError::Internal(
            tr(
                "history key with an invalid size",
                "chave do histórico com tamanho inválido",
            )
            .to_string(),
        )
    })?;
    mac.update(label);
    Ok(mac.finalize().into_bytes().into())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn unhex(text: &str) -> Option<[u8; MASTER_BYTES]> {
    if text.len() != MASTER_BYTES * 2 || !text.is_ascii() {
        return None;
    }
    let mut out = [0_u8; MASTER_BYTES];
    for (slot, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

fn random<const N: usize>() -> Result<[u8; N], CoreError> {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).map_err(|_| {
        CoreError::Internal(
            tr(
                "no source of randomness in the system",
                "sem fonte de aleatoriedade do sistema",
            )
            .to_string(),
        )
    })?;
    Ok(bytes)
}

fn aad(app: &str, version: u32) -> Vec<u8> {
    format!("hephaestus-env\0{app}\0{version}").into_bytes()
}

impl EnvHistoryKey {
    pub fn from_master(master: &[u8; MASTER_BYTES]) -> Result<Self, CoreError> {
        Ok(Self {
            aead: derive(master, AEAD_LABEL)?,
            fingerprint: derive(master, FINGERPRINT_LABEL)?,
        })
    }

    /// Lê a chave do arquivo; se não existe, cria com 32 bytes aleatórios (0600, sem sobrescrever).
    /// Arquivo com permissão aberta, de outro dono ou mal formado derruba a subida: a chave
    /// não é refeita em silêncio, porque isso tornaria o histórico antigo ilegível sem aviso.
    pub fn load_or_create(path: &Path) -> Result<Self, CoreError> {
        match fs::symlink_metadata(path) {
            Ok(_) => Self::load(path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Self::create(path)?;
                Self::load(path)
            }
            Err(error) => Err(key_error(path, &error.to_string())),
        }
    }

    fn create(path: &Path) -> Result<(), CoreError> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let master = random::<MASTER_BYTES>()?;
        // Escreve num temporário e publica com link físico, que falha se o destino já existe: o
        // arquivo da chave nunca aparece vazio nem pela metade, e duas subidas não se sobrescrevem.
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(KEY_FILE_MODE)
            .open(&tmp)
            .map_err(|error| key_error(path, &error.to_string()))?;
        file.write_all(format!("{}\n", hex(&master)).as_bytes())?;
        file.sync_all()?;
        let linked = fs::hard_link(&tmp, path);
        fs::remove_file(&tmp).ok(); // o temporário só serviu de ponte; sobrar um não abre a chave
        match linked {
            Ok(()) => tracing::info!(path = %path.display(), "env history key created"),
            // Outra subida publicou antes: usa a dela.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(key_error(path, &error.to_string())),
        }
        Ok(())
    }

    fn load(path: &Path) -> Result<Self, CoreError> {
        let meta = fs::symlink_metadata(path).map_err(|e| key_error(path, &e.to_string()))?;
        if !meta.file_type().is_file() {
            return Err(key_error(
                path,
                tr("not a regular file", "não é um arquivo comum"),
            ));
        }
        if meta.mode() & 0o077 != 0 {
            return Err(key_error(
                path,
                tr(
                    "permissions too open: use chmod 600 (group and others cannot read it)",
                    "permissão aberta demais: use chmod 600 (grupo e outros não podem ler)",
                ),
            ));
        }
        let mut text = String::new();
        fs::File::open(path)
            .and_then(|file| file.take(MASTER_BYTES as u64 * 4).read_to_string(&mut text))
            .map_err(|e| key_error(path, &e.to_string()))?;
        let master = unhex(text.trim()).ok_or_else(|| {
            key_error(
                path,
                tr(
                    "expected 64 hexadecimal characters",
                    "esperava 64 caracteres hexadecimais",
                ),
            )
        })?;
        Self::from_master(&master)
    }

    /// Cifra com nonce novo; o app e a versão entram como dado associado, então uma linha trocada
    /// de lugar não decifra.
    pub fn seal(
        &self,
        app: &str,
        version: u32,
        plaintext: &[u8],
    ) -> Result<([u8; NONCE_BYTES], Vec<u8>), CoreError> {
        let nonce = random::<NONCE_BYTES>()?;
        let cipher = XChaCha20Poly1305::new(&Key::from(self.aead));
        let sealed = cipher
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: &aad(app, version),
                },
            )
            .map_err(|_| {
                CoreError::Internal(
                    tr(
                        "could not encrypt the env version",
                        "falha ao cifrar a versão do env",
                    )
                    .to_string(),
                )
            })?;
        Ok((nonce, sealed))
    }

    pub fn open(
        &self,
        app: &str,
        version: u32,
        nonce: &[u8],
        sealed: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        let nonce = <[u8; NONCE_BYTES]>::try_from(nonce).map_err(|_| {
            CoreError::Internal(
                tr("invalid history nonce", "nonce do histórico inválido").to_string(),
            )
        })?;
        let cipher = XChaCha20Poly1305::new(&Key::from(self.aead));
        cipher
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: sealed,
                    aad: &aad(app, version),
                },
            )
            .map_err(|_| {
                CoreError::Conflict(
                    tr("could not decrypt this version: the history key changed or the data was altered", "não consegui decifrar esta versão: a chave do histórico mudou ou o dado foi alterado")
                        .to_string(),
                )
            })
    }

    /// Impressão do valor de uma variável: HMAC com a subchave, ligado ao app e ao nome. Serve só
    /// para dizer "mudou ou não"; sem a chave, não dá para testar palpites de valor contra ela.
    pub fn fingerprint(&self, app: &str, name: &str, value: &str) -> Result<String, CoreError> {
        let mut mac = <HmacSha256 as KeyInit>::new_from_slice(&self.fingerprint).map_err(|_| {
            CoreError::Internal(
                tr("invalid history key", "chave do histórico inválida").to_string(),
            )
        })?;
        for part in [app, name, value] {
            mac.update(&(part.len() as u64).to_be_bytes());
            mac.update(part.as_bytes());
        }
        Ok(hex(&mac.finalize().into_bytes()[..FINGERPRINT_BYTES]))
    }
}

/// O texto do erro nomeia o arquivo e o conserto, nunca o conteúdo.
fn key_error(path: &Path, reason: &str) -> CoreError {
    CoreError::Internal(tr!(
        "env history key ({}): {reason}",
        "chave do histórico de env ({}): {reason}",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn key() -> EnvHistoryKey {
        EnvHistoryKey::from_master(&[7; MASTER_BYTES]).unwrap()
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("hph-envkey-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn seal_then_open_round_trips() {
        let (nonce, sealed) = key().seal("loja", 3, b"A=1\n").unwrap();
        assert_eq!(key().open("loja", 3, &nonce, &sealed).unwrap(), b"A=1\n");
    }

    #[test]
    fn each_seal_uses_a_fresh_nonce_and_hides_the_plaintext() {
        let (n1, c1) = key().seal("loja", 1, b"SEGREDO=abc").unwrap();
        let (n2, c2) = key().seal("loja", 1, b"SEGREDO=abc").unwrap();
        assert_ne!(n1, n2);
        assert_ne!(c1, c2);
        assert!(!String::from_utf8_lossy(&c1).contains("SEGREDO"));
    }

    #[test]
    fn a_row_moved_to_another_app_or_version_does_not_open() {
        let (nonce, sealed) = key().seal("loja", 3, b"A=1\n").unwrap();
        assert!(key().open("blog", 3, &nonce, &sealed).is_err());
        assert!(key().open("loja", 4, &nonce, &sealed).is_err());
    }

    #[test]
    fn tampered_ciphertext_and_wrong_key_do_not_open() {
        let (nonce, mut sealed) = key().seal("loja", 1, b"A=1\n").unwrap();
        let other = EnvHistoryKey::from_master(&[8; MASTER_BYTES]).unwrap();
        assert!(other.open("loja", 1, &nonce, &sealed).is_err());
        sealed[0] ^= 1;
        assert!(key().open("loja", 1, &nonce, &sealed).is_err());
        assert!(key().open("loja", 1, &nonce[..5], &sealed).is_err());
    }

    #[test]
    fn fingerprints_follow_the_value_and_are_bound_to_app_and_name() {
        let k = key();
        let base = k.fingerprint("loja", "A", "1").unwrap();
        assert_eq!(base, k.fingerprint("loja", "A", "1").unwrap());
        assert_ne!(base, k.fingerprint("loja", "A", "2").unwrap());
        assert_ne!(base, k.fingerprint("loja", "B", "1").unwrap());
        assert_ne!(base, k.fingerprint("blog", "A", "1").unwrap());
        // Sem ambiguidade de fronteira entre os campos.
        assert_ne!(
            k.fingerprint("a", "bc", "d").unwrap(),
            k.fingerprint("ab", "c", "d").unwrap()
        );
    }

    #[test]
    fn debug_never_prints_key_material() {
        assert_eq!(format!("{:?}", key()), "EnvHistoryKey(<hidden>)");
    }

    #[test]
    fn first_start_creates_a_0600_key_and_later_starts_reuse_it() {
        let dir = temp_dir("create");
        let path = dir.join("sub").join("env-history.key");
        let first = EnvHistoryKey::load_or_create(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, KEY_FILE_MODE);
        let (nonce, sealed) = first.seal("loja", 1, b"A=1\n").unwrap();
        let second = EnvHistoryKey::load_or_create(&path).unwrap();
        assert_eq!(second.open("loja", 1, &nonce, &sealed).unwrap(), b"A=1\n");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn loose_permissions_malformed_content_and_symlinks_stop_the_start() {
        let dir = temp_dir("bad");
        let path = dir.join("k");
        fs::write(&path, format!("{}\n", "ab".repeat(32))).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(EnvHistoryKey::load_or_create(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(EnvHistoryKey::load_or_create(&path).is_ok());
        fs::write(&path, "curto\n").unwrap();
        assert!(EnvHistoryKey::load_or_create(&path).is_err());
        let link = dir.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(EnvHistoryKey::load_or_create(&link).is_err());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn errors_name_the_file_and_never_its_content() {
        let dir = temp_dir("msg");
        let path = dir.join("k");
        fs::write(&path, "segredo-no-arquivo\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let text = EnvHistoryKey::load_or_create(&path)
            .unwrap_err()
            .to_string();
        assert!(text.contains("k"), "{text}");
        assert!(!text.contains("segredo-no-arquivo"), "{text}");
        fs::remove_dir_all(&dir).ok();
    }
}
