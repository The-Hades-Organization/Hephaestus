//! GitHub release source: per-app configuration, choice of the asset, check of the checksums and of
//! the minisign signature, and the webhook's HMAC signature. Only pure rules and the
//! [`ReleaseSource`] port live here; the HTTPS client is in the daemon, which is the one that knows
//! how to talk to the network.

use std::collections::HashMap;
use std::fmt;
use std::io::Write;

use hephaestus_api::ErrorCode;
use hephaestus_api::tr;
use hmac::{Hmac, KeyInit, Mac};
use minisign_verify::{PublicKey, Signature};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use super::upload::hex;
use crate::app::Arch;
use crate::error::CoreError;

pub const DEFAULT_CHECKSUMS_NAME: &str = "SHA256SUMS";
pub const SIGNATURE_SUFFIX: &str = ".minisig";
/// Outgoing hosts allowed for talking to GitHub; a redirect is only valid to them.
pub const ALLOWED_HOSTS: [&str; 4] = [
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
/// Size cap of the checksums file and of the signature: small text, read whole into memory.
pub const CHECKSUMS_MAX_BYTES: u64 = 1024 * 1024;
pub const SIGNATURE_MAX_BYTES: u64 = 4 * 1024;
/// How many releases the listing brings.
pub const REMOTE_LIST_LIMIT: usize = 10;
const REPO_PART_MAX: usize = 100;
const ASSET_PATTERN_MAX: usize = 200;
const CHECKSUM_LINES_MAX: usize = 2000;
const WEBHOOK_SIGNATURE_PREFIX: &str = "sha256=";
pub const LATEST: &str = "latest";

/// Secret value: never appears in `Debug`, log or audit.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// `owner/name` with the characters GitHub accepts: it becomes part of a URL path.
pub fn valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    let part_ok = |part: &str| {
        !part.is_empty()
            && part.len() <= REPO_PART_MAX
            && !part.starts_with('.')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    part_ok(owner) && part_ok(name)
}

/// The source declared for an app, already validated and with the secrets read from the files.
#[derive(Debug, Clone)]
pub struct GithubSource {
    pub repo: String,
    pub asset_pattern: String,
    pub checksums_name: String,
    pub minisign_key: Option<PublicKey>,
    pub token: Option<Secret>,
    pub webhook_secret: Option<Secret>,
    /// Also accepts a `workflow_run` completed successfully, besides a published `release`.
    pub webhook_workflow_run: bool,
}

impl GithubSource {
    pub fn new(
        repo: &str,
        asset_pattern: &str,
        checksums_name: Option<&str>,
    ) -> Result<Self, CoreError> {
        if !valid_repo(repo) {
            return Err(CoreError::invalid(tr(
                "repo must be owner/name",
                "repo deve ser dono/nome",
            )));
        }
        validate_pattern(asset_pattern)?;
        let checksums_name = checksums_name.unwrap_or(DEFAULT_CHECKSUMS_NAME);
        if !plain_file_name(checksums_name) {
            return Err(CoreError::invalid(tr(
                "invalid checksums file name",
                "nome do arquivo de checksums inválido",
            )));
        }
        Ok(Self {
            repo: repo.to_string(),
            asset_pattern: asset_pattern.to_string(),
            checksums_name: checksums_name.to_string(),
            minisign_key: None,
            token: None,
            webhook_secret: None,
            webhook_workflow_run: false,
        })
    }

    /// The asset of this release for this architecture, following the app's pattern.
    pub fn asset_name(&self, tag: &str, arch: Arch) -> String {
        render_pattern(&self.asset_pattern, tag, arch)
    }
}

fn plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= ASSET_PATTERN_MAX
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
}

const PLACEHOLDERS: [&str; 3] = ["{arch}", "{target}", "{tag}"];

fn validate_pattern(pattern: &str) -> Result<(), CoreError> {
    let invalid = || CoreError::invalid(tr("invalid asset_pattern", "asset_pattern inválido"));
    let mut rest = pattern.to_string();
    for placeholder in PLACEHOLDERS {
        rest = rest.replace(placeholder, "x");
    }
    if rest.contains(['{', '}']) || !plain_file_name(&rest) {
        return Err(invalid());
    }
    Ok(())
}

fn render_pattern(pattern: &str, tag: &str, arch: Arch) -> String {
    let target = match arch {
        Arch::X86_64 => "x86_64-unknown-linux-musl",
        Arch::Aarch64 => "aarch64-unknown-linux-musl",
    };
    pattern
        .replace("{arch}", arch.as_str())
        .replace("{target}", target)
        .replace("{tag}", tag)
}

/// minisign public key: the contents of a `.pub` (with or without the comment) or just the base64.
pub fn parse_minisign_key(text: &str) -> Result<PublicKey, CoreError> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("untrusted comment:"))
        .ok_or_else(|| CoreError::invalid(tr("empty minisign key", "chave minisign vazia")))?;
    PublicKey::from_base64(line)
        .map_err(|_| CoreError::invalid(tr("invalid minisign key", "chave minisign inválida")))
}

/// Checks the minisign signature of the checksums file. Any failure is `signature_invalid`.
pub fn verify_signature(key: &PublicKey, data: &[u8], signature: &str) -> Result<(), CoreError> {
    let refuse = || {
        CoreError::source(
            ErrorCode::SignatureInvalid,
            tr("invalid minisign signature", "assinatura minisign inválida"),
        )
    };
    let signature = Signature::decode(signature).map_err(|_| refuse())?;
    key.verify(data, &signature, false).map_err(|_| refuse())
}

/// `<sha256>  <file>` (or `<sha256> *<file>`) lines of the `SHA256SUMS`.
pub fn parse_checksums(text: &str) -> Result<HashMap<String, String>, CoreError> {
    let malformed = || {
        CoreError::source(
            ErrorCode::ChecksumMismatch,
            tr(
                "malformed checksums file",
                "arquivo de checksums malformado",
            ),
        )
    };
    let mut sums = HashMap::new();
    for (index, line) in text.lines().enumerate() {
        if index >= CHECKSUM_LINES_MAX {
            return Err(malformed());
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (digest, name) = line.split_once(char::is_whitespace).ok_or_else(malformed)?;
        let name = name.trim_start().trim_start_matches('*');
        let digest = digest.to_ascii_lowercase();
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) || name.is_empty() {
            return Err(malformed());
        }
        sums.insert(name.to_string(), digest);
    }
    Ok(sums)
}

/// The sha256 expected for the asset; no line for it, or a different value, is a mismatch.
pub fn check_asset_sum(
    sums: &HashMap<String, String>,
    asset: &str,
    actual: &str,
) -> Result<(), CoreError> {
    let expected = sums.get(asset).ok_or_else(|| {
        CoreError::source(
            ErrorCode::ChecksumMismatch,
            tr(
                "the checksums file does not list the asset",
                "o arquivo de checksums não lista o asset",
            ),
        )
    })?;
    if bool::from(expected.as_bytes().ct_eq(actual.as_bytes())) {
        Ok(())
    } else {
        Err(CoreError::source(
            ErrorCode::ChecksumMismatch,
            tr(
                "the asset's sha256 differs from the checksums file",
                "sha256 do asset diverge do arquivo de checksums",
            ),
        ))
    }
}

/// Checks `X-Hub-Signature-256` (`sha256=<hex>`) over the body, in constant time.
pub fn webhook_signature_valid(secret: &Secret, body: &[u8], header: &str) -> bool {
    let Some(given) = header.strip_prefix(WEBHOOK_SIGNATURE_PREFIX) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.expose().as_bytes()) else {
        return false;
    };
    mac.update(body);
    let expected = hex(&mac.finalize().into_bytes());
    bool::from(
        expected
            .as_bytes()
            .ct_eq(given.to_ascii_lowercase().as_bytes()),
    )
}

/// A release at the source, with the assets it published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRelease {
    pub tag: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub assets: Vec<RemoteAsset>,
}

/// `url` is the asset's download address, which the client only follows if the host is allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAsset {
    pub name: String,
    pub size: u64,
    pub url: String,
}

impl RemoteRelease {
    pub fn asset(&self, name: &str) -> Option<&RemoteAsset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

/// Port to the release source. The real implementation speaks HTTPS with GitHub; the tests use an
/// in-memory source. Every call has a timeout, and the download stops at the cap without going over it.
pub trait ReleaseSource: Send + Sync {
    /// The latest published releases (no drafts), newest first.
    fn list(&self, source: &GithubSource, limit: usize) -> Result<Vec<RemoteRelease>, CoreError>;
    /// The release of a tag, or the most recent one with [`LATEST`].
    fn resolve(&self, source: &GithubSource, tag: &str) -> Result<RemoteRelease, CoreError>;
    /// Downloads the asset to `sink`; more than `max_bytes` is `payload_too_large`.
    fn download(
        &self,
        source: &GithubSource,
        asset: &RemoteAsset,
        max_bytes: u64,
        sink: &mut dyn Write,
    ) -> Result<(), CoreError>;
}

/// Source that never finds anything: the default for those who do not configure the network (tests
/// of other areas).
pub struct NoReleaseSource;

impl ReleaseSource for NoReleaseSource {
    fn list(&self, _: &GithubSource, _: usize) -> Result<Vec<RemoteRelease>, CoreError> {
        Ok(Vec::new())
    }

    fn resolve(&self, _: &GithubSource, _: &str) -> Result<RemoteRelease, CoreError> {
        Err(CoreError::source(
            ErrorCode::ReleaseNotFound,
            tr("release not found", "release não encontrada"),
        ))
    }

    fn download(
        &self,
        _: &GithubSource,
        _: &RemoteAsset,
        _: u64,
        _: &mut dyn Write,
    ) -> Result<(), CoreError> {
        Err(CoreError::source(
            ErrorCode::ReleaseNotFound,
            tr("asset not found", "asset não encontrado"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUM_A: &str = "a3f5c1e2d4b6879012345678901234567890abcdefabcdefabcdefabcdefabcd";

    fn source() -> GithubSource {
        GithubSource::new("acme/loja", "loja-{tag}-{arch}", None).unwrap()
    }

    #[test]
    fn repo_names_are_contained() {
        for ok in ["acme/loja", "a-b/c.d_e"] {
            assert!(valid_repo(ok), "{ok}");
        }
        for bad in [
            "", "acme", "acme/", "/loja", "a/b/c", "../x", "a/..", ".a/b", "a b/c",
        ] {
            assert!(!valid_repo(bad), "{bad}");
        }
    }

    #[test]
    fn the_pattern_expands_arch_target_and_tag() {
        let pattern = GithubSource::new("acme/loja", "loja-{tag}-{target}", None).unwrap();
        assert_eq!(
            pattern.asset_name("v1.2.0", Arch::Aarch64),
            "loja-v1.2.0-aarch64-unknown-linux-musl"
        );
        assert_eq!(source().asset_name("v1", Arch::X86_64), "loja-v1-x86_64");
    }

    #[test]
    fn a_bad_pattern_or_checksum_name_is_refused() {
        for bad in ["", "a/b", "{os}-x", "../x", ".hidden", "a{arch"] {
            assert!(GithubSource::new("a/b", bad, None).is_err(), "{bad}");
        }
        assert!(GithubSource::new("a/b", "x", Some("../SUMS")).is_err());
    }

    #[test]
    fn checksums_accept_both_marks_and_refuse_garbage() {
        let text = format!(
            "# nota\n{SUM_A}  loja-x86_64\n{} *outro\n\n",
            SUM_A.to_uppercase()
        );
        let sums = parse_checksums(&text).unwrap();
        assert_eq!(sums["loja-x86_64"], SUM_A);
        assert_eq!(sums["outro"], SUM_A);
        for bad in ["abc  x", SUM_A, &format!("{}z  x", &SUM_A[1..])] {
            let error = parse_checksums(bad).unwrap_err();
            assert_eq!(error.code(), ErrorCode::ChecksumMismatch, "{bad}");
        }
    }

    #[test]
    fn a_missing_or_different_sum_is_a_mismatch() {
        let sums = parse_checksums(&format!("{SUM_A}  loja-x86_64\n")).unwrap();
        assert!(check_asset_sum(&sums, "loja-x86_64", SUM_A).is_ok());
        for (asset, actual) in [
            ("loja-x86_64", "0".repeat(64)),
            ("ausente", SUM_A.to_string()),
        ] {
            let error = check_asset_sum(&sums, asset, &actual).unwrap_err();
            assert_eq!(error.code(), ErrorCode::ChecksumMismatch);
        }
    }

    #[test]
    fn the_webhook_signature_needs_the_exact_hmac() {
        let secret = Secret::new("segredo".to_string());
        let body = br#"{"action":"published"}"#;
        let mut mac = Hmac::<Sha256>::new_from_slice(b"segredo").unwrap();
        mac.update(body);
        let good = format!("sha256={}", hex(&mac.finalize().into_bytes()));
        assert!(webhook_signature_valid(&secret, body, &good));
        assert!(!webhook_signature_valid(&secret, b"outro corpo", &good));
        assert!(!webhook_signature_valid(&secret, body, &good[7..]));
        assert!(!webhook_signature_valid(&secret, body, "sha256="));
        let other = Secret::new("outro".to_string());
        assert!(!webhook_signature_valid(&other, body, &good));
    }

    #[test]
    fn secrets_never_print() {
        let mut source = source();
        source.token = Some(Secret::new("ghp_segredo".to_string()));
        assert!(!format!("{source:?}").contains("ghp_segredo"));
    }

    #[test]
    fn a_minisign_key_line_is_required() {
        assert!(parse_minisign_key("").is_err());
        assert!(parse_minisign_key("untrusted comment: x\n").is_err());
        assert!(parse_minisign_key("não é base64!").is_err());
    }
}
