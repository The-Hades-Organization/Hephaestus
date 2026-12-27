//! Deploy pulled from a release source (GitHub): resolves the release, downloads the asset and the checksums
//! file, checks sha256 and (if configured) the signature, and hands over to the same flow as the upload.

use std::io::Write;
use std::time::Instant;

use hephaestus_api::tr;
use hephaestus_api::{
    DeployReport, ErrorCode, PullReleaseRequest, RemoteReleaseList, RemoteReleaseView,
};
use strig::Explanation;

use super::DeployRuntime;
use super::github::{
    CHECKSUMS_MAX_BYTES, GithubSource, LATEST, REMOTE_LIST_LIMIT, RemoteRelease,
    SIGNATURE_MAX_BYTES, SIGNATURE_SUFFIX, check_asset_sum, parse_checksums, verify_signature,
};
use super::install::{INCOMING_DIR, ensure_incoming_dir};
use super::ops::UploadTicket;
use super::upload::{Received, UploadError, UploadSession};
use crate::actor::Caller;
use crate::app::{AppName, Sha256Hex, Version};
use crate::audit::Operation;
use crate::authz::PERM_APP_DEPLOY;
use crate::error::CoreError;
use crate::manager::Manager;

const PART_SUFFIX: &str = ".part";

/// Whether a release marked as a pre-release can be deployed: a person can ask for one, a webhook cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prereleases {
    Accept,
    Refuse,
}

/// Result of the download: what ended up on disk, with the asset name and the resolved tag.
struct Fetched {
    version: Version,
    received: Received,
    source: serde_json::Value,
}

/// `Write` over the upload session; remembers whether the cap was exceeded, to return the right code.
struct SessionSink {
    session: UploadSession,
    too_large: bool,
}

impl Write for SessionSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.session.write(buf) {
            Ok(()) => Ok(buf.len()),
            Err(UploadError::TooLarge) => {
                self.too_large = true;
                Err(std::io::Error::other(tr("size limit", "teto de tamanho")))
            }
            Err(UploadError::Incomplete) => Err(std::io::Error::other(tr(
                "session closed",
                "sessão fechada",
            ))),
            Err(UploadError::Core(error)) => Err(std::io::Error::other(error.to_string())),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Manager {
    /// The source in effect: the one stored through the API, or the one in the file. The webhook compares the
    /// repository of a delivery with the same source.
    fn github_of(&self, name: &AppName) -> Result<GithubSource, CoreError> {
        self.deploy_config(name)?.github.ok_or_else(|| {
            CoreError::invalid(tr(
                "the app has no github source configured",
                "a app não tem fonte github configurada",
            ))
        })
    }

    /// The latest releases of the app's source, with the asset that fits this machine.
    pub fn list_remote_releases(
        &self,
        caller: &Caller,
        name: &str,
    ) -> Result<RemoteReleaseList, CoreError> {
        let (name, _) = self.guard_app(caller, name, PERM_APP_DEPLOY)?;
        self.load_app(&name)?;
        let runtime = self.deploy_runtime()?;
        let github = self.github_of(&name)?;
        let remote = runtime.releases.list(&github, REMOTE_LIST_LIMIT)?;
        let installed: Vec<String> = self
            .db
            .list_releases(&name)?
            .iter()
            .map(|release| release.version.to_string())
            .collect();
        let releases = remote
            .iter()
            .map(|release| {
                let wanted = github.asset_name(&release.tag, runtime.settings.host_arch);
                RemoteReleaseView {
                    tag: release.tag.clone(),
                    published_at: release.published_at.clone(),
                    prerelease: release.prerelease,
                    asset: release.asset(&wanted).map(|asset| asset.name.clone()),
                    installed: installed.contains(&release.tag),
                }
            })
            .collect();
        Ok(RemoteReleaseList {
            repo: github.repo,
            releases,
        })
    }

    pub fn pull_release(
        &self,
        caller: &Caller,
        name: &str,
        request: &PullReleaseRequest,
    ) -> Result<DeployReport, CoreError> {
        let (name, allowed) = self.guard_app(caller, name, PERM_APP_DEPLOY)?;
        self.pull_authorized(
            caller,
            &allowed.explanation,
            &name,
            &request.release,
            Prereleases::Accept,
        )
    }

    /// With the access already decided (Strig or the webhook's signature): downloads, checks and activates.
    pub(crate) fn pull_authorized(
        &self,
        caller: &Caller,
        explanation: &Explanation,
        name: &AppName,
        tag: &str,
        prereleases: Prereleases,
    ) -> Result<DeployReport, CoreError> {
        let started = Instant::now();
        let runtime = self.deploy_runtime()?.clone();
        self.load_app(name)?;
        let github = self.github_of(name)?;
        let guard = runtime.locks.acquire_queued(name, runtime.settings.queue)?;
        let layout = self.apps_root.layout(name)?;
        let fetched = self
            .fetch_release(&runtime, &github, name, tag, prereleases)
            .inspect_err(|error| {
                let params = serde_json::json!({
                    "app": name.as_str(),
                    "source": { "kind": "github", "repo": github.repo, "release": tag },
                });
                if let Err(audit) = self.record_operation(
                    caller,
                    explanation,
                    Operation::DeployRelease,
                    params,
                    started,
                    Err(error.code()),
                ) {
                    tracing::error!(error = %audit, "could not audit the refused deploy");
                }
            })?;
        let ticket = UploadTicket {
            app: name.clone(),
            version: fetched.version.clone(),
            sha256: Sha256Hex::parse(&fetched.received.sha256)?,
            arch: runtime.settings.host_arch,
            caller: caller.clone(),
            explanation: explanation.clone(),
            started,
            temp_path: incoming_path(&layout, &fetched.version)?,
            max_bytes: runtime.settings.max_release_bytes,
            _guard: guard,
            source: Some(fetched.source),
        };
        self.finish_release(ticket, &fetched.received)
    }

    fn fetch_release(
        &self,
        runtime: &DeployRuntime,
        github: &GithubSource,
        name: &AppName,
        tag: &str,
        prereleases: Prereleases,
    ) -> Result<Fetched, CoreError> {
        let layout = &self.apps_root.layout(name)?;
        if tag != LATEST {
            Version::parse(tag)?;
        }
        let release = runtime.releases.resolve(github, tag)?;
        if release.prerelease && prereleases == Prereleases::Refuse {
            return Err(CoreError::Conflict(
                tr(
                    "the webhook does not deploy a pre-release",
                    "o webhook não publica uma pre-release",
                )
                .to_string(),
            ));
        }
        let version = Version::parse(&release.tag)?;
        if layout.release_dir(&version)?.exists() {
            return Err(CoreError::Conflict(
                tr("version already published", "versão já publicada").to_string(),
            ));
        }
        let asset_name = github.asset_name(&release.tag, runtime.settings.host_arch);
        let missing = |what: &str, asset: &str| {
            CoreError::source(
                ErrorCode::ReleaseNotFound,
                tr!(
                    "the release does not publish {what} ({asset})",
                    "a release não publica {what} ({asset})"
                ),
            )
        };
        let asset = release
            .asset(&asset_name)
            .ok_or_else(|| missing(tr("the asset", "o asset"), &asset_name))?;
        let max = runtime.settings.max_release_bytes;
        if asset.size > max {
            return Err(CoreError::source(
                ErrorCode::PayloadTooLarge,
                tr(
                    "asset larger than the release limit",
                    "asset maior que o teto de release",
                ),
            ));
        }
        let sums = self.fetch_checksums(runtime, github, &release)?;
        let temp = incoming_path(layout, &version)?;
        ensure_incoming_dir(layout)?;
        let received = self.download_to(runtime, github, asset, max, &temp)?;
        if let Err(error) = check_asset_sum(&sums, &asset.name, &received.sha256) {
            remove_quiet(&temp);
            return Err(error);
        }
        let source = serde_json::json!({
            "kind": "github",
            "repo": github.repo,
            "release": release.tag,
            "asset": asset.name,
            "signed": github.minisign_key.is_some(),
        });
        tracing::info!(app = %name, tag = %release.tag, "release downloaded and checked");
        Ok(Fetched {
            version,
            received,
            source,
        })
    }

    /// Downloads the checksums file and, with a configured key, requires and checks its signature.
    fn fetch_checksums(
        &self,
        runtime: &DeployRuntime,
        github: &GithubSource,
        release: &RemoteRelease,
    ) -> Result<std::collections::HashMap<String, String>, CoreError> {
        let sums_asset = release.asset(&github.checksums_name).ok_or_else(|| {
            CoreError::source(
                ErrorCode::ChecksumMismatch,
                tr(
                    "the release does not publish the checksums file",
                    "a release não publica o arquivo de checksums",
                ),
            )
        })?;
        let bytes = download_small(runtime, github, sums_asset, CHECKSUMS_MAX_BYTES)?;
        if let Some(key) = &github.minisign_key {
            let signature_name = format!("{}{SIGNATURE_SUFFIX}", github.checksums_name);
            let signature = release.asset(&signature_name).ok_or_else(|| {
                CoreError::source(
                    ErrorCode::SignatureInvalid,
                    tr(
                        "the release does not publish the signature",
                        "a release não publica a assinatura",
                    ),
                )
            })?;
            let text = download_small(runtime, github, signature, SIGNATURE_MAX_BYTES)?;
            let text = String::from_utf8(text).map_err(|_| {
                CoreError::source(
                    ErrorCode::SignatureInvalid,
                    tr("invalid minisign signature", "assinatura minisign inválida"),
                )
            })?;
            verify_signature(key, &bytes, &text)?;
        }
        let text = String::from_utf8(bytes).map_err(|_| {
            CoreError::source(
                ErrorCode::ChecksumMismatch,
                tr(
                    "malformed checksums file",
                    "arquivo de checksums malformado",
                ),
            )
        })?;
        parse_checksums(&text)
    }

    fn download_to(
        &self,
        runtime: &DeployRuntime,
        github: &GithubSource,
        asset: &super::github::RemoteAsset,
        max: u64,
        temp: &std::path::Path,
    ) -> Result<Received, CoreError> {
        let session = UploadSession::create(temp, max).map_err(upload_error)?;
        let mut sink = SessionSink {
            session,
            too_large: false,
        };
        let result = runtime.releases.download(github, asset, max, &mut sink);
        if let Err(error) = result {
            let too_large = sink.too_large;
            drop(sink);
            remove_quiet(temp);
            return Err(if too_large {
                CoreError::source(
                    ErrorCode::PayloadTooLarge,
                    tr(
                        "asset larger than the release limit",
                        "asset maior que o teto de release",
                    ),
                )
            } else {
                error
            });
        }
        sink.session.finish().map_err(upload_error)
    }
}

fn download_small(
    runtime: &DeployRuntime,
    github: &GithubSource,
    asset: &super::github::RemoteAsset,
    max: u64,
) -> Result<Vec<u8>, CoreError> {
    let mut buffer = Vec::new();
    runtime.releases.download(github, asset, max, &mut buffer)?;
    Ok(buffer)
}

fn incoming_path(
    layout: &crate::layout::AppLayout,
    version: &Version,
) -> Result<std::path::PathBuf, CoreError> {
    Ok(layout
        .app_dir
        .join(INCOMING_DIR)
        .join(format!("{version}{PART_SUFFIX}")))
}

fn remove_quiet(path: &std::path::Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(error = %error, "could not delete the partial download");
    }
}

fn upload_error(error: UploadError) -> CoreError {
    match error {
        UploadError::TooLarge => CoreError::source(
            ErrorCode::PayloadTooLarge,
            tr(
                "asset larger than the release limit",
                "asset maior que o teto de release",
            ),
        ),
        UploadError::Incomplete => CoreError::source(
            ErrorCode::UpstreamUnavailable,
            tr("download interrupted", "download interrompido"),
        ),
        UploadError::Core(error) => error,
    }
}
