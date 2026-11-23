//! Testes do deploy puxado de uma fonte de releases, com uma fonte em memória no lugar do GitHub.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

use hephaestus_api::{ErrorCode, PullReleaseRequest};

use super::github::{
    GithubSource, ReleaseSource, RemoteAsset, RemoteRelease, Secret, parse_minisign_key,
};
use super::ops_tests::{Fixture, binary, fixture_full, operations, root, settings, sha_of, trail};
use crate::error::CoreError;

const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
const SIGNATURE_OF_TEST: &str = "untrusted comment: signature from minisign secret key
RUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=
trusted comment: timestamp:1633700835\tfile:test\tprehashed
wLMDjy9FLAuxZ3q4NlEvkgtyhrr0gtTu6KC4KBJdITbbOeAi1zBIYo0v4iTgt8jJpIidRJnp94ABQkJAgAooBQ==";

/// Releases e arquivos em memória; o endereço do asset é `<tag>/<nome>`.
#[derive(Default)]
struct FakeReleases {
    releases: Mutex<Vec<RemoteRelease>>,
    files: Mutex<HashMap<String, Vec<u8>>>,
}

impl FakeReleases {
    fn publish(&self, tag: &str, files: &[(&str, Vec<u8>)]) {
        let assets = files
            .iter()
            .map(|(name, bytes)| RemoteAsset {
                name: name.to_string(),
                size: bytes.len() as u64,
                url: format!("{tag}/{name}"),
            })
            .collect();
        for (name, bytes) in files {
            self.files
                .lock()
                .unwrap()
                .insert(format!("{tag}/{name}"), bytes.clone());
        }
        self.releases.lock().unwrap().insert(
            0,
            RemoteRelease {
                tag: tag.to_string(),
                published_at: Some("2026-11-01T10:00:00Z".to_string()),
                prerelease: false,
                assets,
            },
        );
    }
}

impl ReleaseSource for FakeReleases {
    fn list(&self, _: &GithubSource, limit: usize) -> Result<Vec<RemoteRelease>, CoreError> {
        Ok(self
            .releases
            .lock()
            .unwrap()
            .iter()
            .take(limit)
            .cloned()
            .collect())
    }

    fn resolve(&self, _: &GithubSource, tag: &str) -> Result<RemoteRelease, CoreError> {
        let releases = self.releases.lock().unwrap();
        let found = if tag == super::github::LATEST {
            releases.first()
        } else {
            releases.iter().find(|release| release.tag == tag)
        };
        found
            .cloned()
            .ok_or_else(|| CoreError::source(ErrorCode::ReleaseNotFound, "release não encontrada"))
    }

    fn download(
        &self,
        _: &GithubSource,
        asset: &RemoteAsset,
        max_bytes: u64,
        sink: &mut dyn Write,
    ) -> Result<(), CoreError> {
        let files = self.files.lock().unwrap();
        let bytes = files
            .get(&asset.url)
            .ok_or_else(|| CoreError::source(ErrorCode::ReleaseNotFound, "asset não encontrado"))?;
        if bytes.len() as u64 > max_bytes {
            return Err(CoreError::source(
                ErrorCode::PayloadTooLarge,
                "asset maior que o teto",
            ));
        }
        sink.write_all(bytes)
            .map_err(|e| CoreError::Unavailable(e.to_string()))
    }
}

struct Setup {
    fx: Fixture,
    releases: Arc<FakeReleases>,
}

fn setup_with(edit: impl FnOnce(&mut GithubSource), max_release_bytes: Option<u64>) -> Setup {
    let releases = Arc::new(FakeReleases::default());
    let mut github = GithubSource::new("acme/loja", "loja-{tag}-{arch}", None).unwrap();
    edit(&mut github);
    let mut settings = settings();
    if let Some(max) = max_release_bytes {
        settings.max_release_bytes = max;
    }
    settings.apps.get_mut("loja").unwrap().github = Some(github);
    let fx = fixture_full(settings, 8080, releases.clone());
    Setup { fx, releases }
}

fn setup() -> Setup {
    setup_with(|_| {}, None)
}

fn signed(github: &mut GithubSource) {
    github.minisign_key = Some(parse_minisign_key(KEY).unwrap());
}

fn sums_for(name: &str, bytes: &[u8]) -> Vec<u8> {
    format!("{}  {name}\n", sha_of(bytes)).into_bytes()
}

/// Publica uma release completa: binário e `SHA256SUMS`.
fn publish_good(setup: &Setup, tag: &str) {
    let bytes = binary(tag);
    let name = format!("loja-{tag}-x86_64");
    setup.releases.publish(
        tag,
        &[
            (&name, bytes.clone()),
            ("SHA256SUMS", sums_for(&name, &bytes)),
        ],
    );
}

fn pull(setup: &Setup, tag: &str) -> Result<hephaestus_api::DeployReport, CoreError> {
    setup.fx.manager.pull_release(
        &root(),
        "loja",
        &PullReleaseRequest {
            release: tag.to_string(),
        },
    )
}

fn code_of(result: Result<hephaestus_api::DeployReport, CoreError>) -> ErrorCode {
    result.expect_err("devia recusar").code()
}

#[test]
fn a_good_release_is_downloaded_verified_and_activated() {
    let s = setup();
    publish_good(&s, "v1.0.0");
    let report = pull(&s, "v1.0.0").unwrap();
    assert_eq!(report.release.version, "v1.0.0");
    assert!(operations(&s.fx).iter().any(|op| op == "deploy.release"));
}

#[test]
fn latest_resolves_to_the_newest_release() {
    let s = setup();
    publish_good(&s, "v1.0.0");
    publish_good(&s, "v1.1.0");
    assert_eq!(pull(&s, "latest").unwrap().release.version, "v1.1.0");
}

#[test]
fn a_diverging_sha_is_refused_and_nothing_is_installed() {
    let s = setup();
    let name = "loja-v1.0.0-x86_64";
    s.releases.publish(
        "v1.0.0",
        &[
            (name, binary("v1.0.0")),
            ("SHA256SUMS", sums_for(name, b"outro conteudo")),
        ],
    );
    assert_eq!(code_of(pull(&s, "v1.0.0")), ErrorCode::ChecksumMismatch);
    assert!(
        s.fx.manager
            .list_releases(&root(), "loja")
            .unwrap()
            .releases
            .is_empty()
    );
}

#[test]
fn a_missing_asset_is_release_not_found() {
    let s = setup();
    s.releases
        .publish("v1.0.0", &[("SHA256SUMS", b"".to_vec())]);
    assert_eq!(code_of(pull(&s, "v1.0.0")), ErrorCode::ReleaseNotFound);
}

#[test]
fn an_unknown_tag_is_release_not_found() {
    let s = setup();
    assert_eq!(code_of(pull(&s, "v9.9.9")), ErrorCode::ReleaseNotFound);
}

#[test]
fn a_missing_checksums_file_is_refused() {
    let s = setup();
    s.releases
        .publish("v1.0.0", &[("loja-v1.0.0-x86_64", binary("v1.0.0"))]);
    assert_eq!(code_of(pull(&s, "v1.0.0")), ErrorCode::ChecksumMismatch);
}

#[test]
fn an_asset_above_the_ceiling_is_refused() {
    let s = setup_with(|_| {}, Some(16));
    publish_good(&s, "v1.0.0");
    assert_eq!(code_of(pull(&s, "v1.0.0")), ErrorCode::PayloadTooLarge);
}

#[test]
fn an_already_published_version_is_a_conflict() {
    let s = setup();
    publish_good(&s, "v1.0.0");
    pull(&s, "v1.0.0").unwrap();
    let error = pull(&s, "v1.0.0").unwrap_err();
    assert!(matches!(error, CoreError::Conflict(_)), "{error:?}");
}

#[test]
fn a_configured_key_demands_the_signature() {
    let s = setup_with(signed, None);
    publish_good(&s, "v1.0.0");
    assert_eq!(code_of(pull(&s, "v1.0.0")), ErrorCode::SignatureInvalid);
}

#[test]
fn a_wrong_signature_is_refused() {
    let s = setup_with(signed, None);
    let bytes = binary("v1.0.0");
    let name = "loja-v1.0.0-x86_64";
    s.releases.publish(
        "v1.0.0",
        &[
            (name, bytes.clone()),
            ("SHA256SUMS", sums_for(name, &bytes)),
            ("SHA256SUMS.minisig", SIGNATURE_OF_TEST.as_bytes().to_vec()),
        ],
    );
    assert_eq!(code_of(pull(&s, "v1.0.0")), ErrorCode::SignatureInvalid);
}

#[test]
fn a_valid_signature_passes_to_the_checksum_step() {
    let s = setup_with(signed, None);
    // O vetor da biblioteca assina exatamente `test`: passa na assinatura e só então falha como
    // checksum malformado, o que prova que a assinatura é conferida antes do conteúdo.
    s.releases.publish(
        "v1.0.0",
        &[
            ("loja-v1.0.0-x86_64", binary("v1.0.0")),
            ("SHA256SUMS", b"test".to_vec()),
            ("SHA256SUMS.minisig", SIGNATURE_OF_TEST.as_bytes().to_vec()),
        ],
    );
    assert_eq!(code_of(pull(&s, "v1.0.0")), ErrorCode::ChecksumMismatch);
}

#[test]
fn the_remote_list_marks_installed_and_missing_assets() {
    let s = setup();
    publish_good(&s, "v1.0.0");
    s.releases
        .publish("v1.1.0", &[("SHA256SUMS", b"".to_vec())]);
    pull(&s, "v1.0.0").unwrap();
    let list = s.fx.manager.list_remote_releases(&root(), "loja").unwrap();
    assert_eq!(list.repo, "acme/loja");
    let by_tag = |tag: &str| list.releases.iter().find(|r| r.tag == tag).unwrap();
    assert!(by_tag("v1.0.0").installed);
    assert_eq!(
        by_tag("v1.0.0").asset.as_deref(),
        Some("loja-v1.0.0-x86_64")
    );
    assert!(!by_tag("v1.1.0").installed);
    assert_eq!(by_tag("v1.1.0").asset, None);
}

#[test]
fn a_malformed_tag_is_refused() {
    let s = setup();
    let error = pull(&s, "nao-e-versao!").unwrap_err();
    assert!(matches!(error, CoreError::Invalid(_)), "{error:?}");
}

fn hook_setup() -> Setup {
    setup_with(
        |github| github.webhook_secret = Some(Secret::new("segredo".to_string())),
        None,
    )
}

#[test]
fn a_webhook_delivery_deploys_under_the_github_actor() {
    let s = hook_setup();
    assert!(s.fx.manager.has_webhooks());
    publish_good(&s, "v1.0.0");
    let report =
        s.fx.manager
            .pull_from_hook("loja", "delivery-1", "v1.0.0")
            .unwrap();
    assert_eq!(report.release.version, "v1.0.0");
    assert!(trail(&s.fx).iter().any(|entry| {
        entry.actor == "github:acme/loja" && entry.operation.as_deref() == Some("deploy.release")
    }));
}

#[test]
fn an_app_without_a_secret_has_no_webhook() {
    let s = setup();
    assert!(!s.fx.manager.has_webhooks());
    assert!(s.fx.manager.webhook_config("loja").is_none());
}

#[test]
fn a_delivery_is_deduplicated_but_a_failed_one_can_be_retried() {
    use super::hooks::Delivery;
    let s = hook_setup();
    let manager = &s.fx.manager;
    assert_eq!(
        manager.begin_delivery("loja", "d1").unwrap(),
        Delivery::Fresh
    );
    assert_eq!(
        manager.begin_delivery("loja", "d1").unwrap(),
        Delivery::Duplicate
    );
    manager.finish_delivery("d1", false).unwrap();
    assert_eq!(
        manager.begin_delivery("loja", "d1").unwrap(),
        Delivery::Fresh
    );
    manager.finish_delivery("d1", true).unwrap();
    assert_eq!(
        manager.begin_delivery("loja", "d1").unwrap(),
        Delivery::Duplicate
    );
}
