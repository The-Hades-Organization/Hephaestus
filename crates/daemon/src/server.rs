//! Listeners: unix socket (identity by `SO_PEERCRED`) and HTTP on loopback only. Each one has an
//! owner and ends with the shutdown of the process.

use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;

use axum::Router;
use axum::extract::connect_info::Connected;
use axum::serve::IncomingStream;
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::watch;

use crate::DaemonError;
use crate::auth::PeerUid;
use hephaestus_api::tr;

const SOCKET_MODE: u32 = 0o600;
const SOCKET_DIR_MODE: u32 = 0o755;

impl Connected<IncomingStream<'_, UnixListener>> for PeerUid {
    fn connect_info(stream: IncomingStream<'_, UnixListener>) -> Self {
        // Without readable credentials, `None`: the authentication denies.
        Self(stream.io().peer_cred().ok().map(|cred| cred.uid()))
    }
}

pub fn bind_http(port: u16) -> Result<TcpListener, DaemonError> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = std::net::TcpListener::bind(address).map_err(|error| {
        DaemonError::Io(tr!(
            "could not open 127.0.0.1:{port}: {error} (port in use?)",
            "não consegui abrir 127.0.0.1:{port}: {error} (porta ocupada?)"
        ))
    })?;
    listener
        .set_nonblocking(true)
        .map_err(|error| DaemonError::Io(error.to_string()))?;
    TcpListener::from_std(listener).map_err(|error| DaemonError::Io(error.to_string()))
}

/// Removes only a stale socket (never another kind of file), opens the new one and sets the mode.
/// The uid check in the authentication covers the window between the `bind` and the `chmod`.
pub fn bind_unix(path: &Path) -> Result<UnixListener, DaemonError> {
    if let Some(parent) = path.parent() {
        // The mode is only set on a directory that the daemon created: a parent that already
        // existed (`/run`, `/tmp`) is not the daemon's to change.
        let created = !parent.exists();
        std::fs::create_dir_all(parent).map_err(|error| {
            io_error(
                tr("create the socket directory", "criar o diretório do socket"),
                parent,
                &error,
            )
        })?;
        if created {
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(SOCKET_DIR_MODE))
                .map_err(|error| {
                    io_error(
                        tr(
                            "adjust the socket directory",
                            "ajustar o diretório do socket",
                        ),
                        parent,
                        &error,
                    )
                })?;
        }
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            std::fs::remove_file(path).map_err(|error| {
                io_error(
                    tr("remove the old socket", "remover o socket antigo"),
                    path,
                    &error,
                )
            })?;
        }
        Ok(_) => {
            return Err(DaemonError::Io(tr!(
                "{} exists and is not a socket; remove it or change socket_path",
                "{} existe e não é um socket; remova-o ou mude socket_path",
                path.display()
            )));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(io_error(
                tr("inspect the socket", "inspecionar o socket"),
                path,
                &error,
            ));
        }
    }
    let listener = UnixListener::bind(path)
        .map_err(|error| io_error(tr("open the socket", "abrir o socket"), path, &error))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(SOCKET_MODE)).map_err(
        |error| {
            io_error(
                tr("set the socket mode", "fixar o modo do socket"),
                path,
                &error,
            )
        },
    )?;
    Ok(listener)
}

fn io_error(action: &str, path: &Path, error: &std::io::Error) -> DaemonError {
    DaemonError::Io(tr!(
        "could not {action} {}: {error}",
        "não consegui {action} {}: {error}",
        path.display()
    ))
}

async fn wait_for_shutdown(mut signal: watch::Receiver<bool>) {
    // If the sender is gone, the process is going down: ending is the right thing.
    if signal.wait_for(|stop| *stop).await.is_err() {
        tracing::debug!("shutdown channel closed");
    }
}

pub async fn serve_http(
    listener: TcpListener,
    router: Router,
    shutdown: watch::Receiver<bool>,
) -> Result<(), DaemonError> {
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(wait_for_shutdown(shutdown))
    .await
    .map_err(|error| DaemonError::Io(error.to_string()))
}

pub async fn serve_unix(
    listener: UnixListener,
    router: Router,
    shutdown: watch::Receiver<bool>,
) -> Result<(), DaemonError> {
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<PeerUid>(),
    )
    .with_graceful_shutdown(wait_for_shutdown(shutdown))
    .await
    .map_err(|error| DaemonError::Io(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("hph-sock-{}-{tag}", std::process::id()))
    }

    #[tokio::test]
    async fn bind_unix_replaces_stale_socket_and_sets_mode() {
        let path = temp_path("stale");
        std::fs::remove_file(&path).ok();
        drop(bind_unix(&path).unwrap());
        let listener = bind_unix(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, SOCKET_MODE);
        drop(listener);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn bind_unix_refuses_to_remove_a_regular_file() {
        let path = temp_path("regular");
        std::fs::write(&path, "x").unwrap();
        assert!(bind_unix(&path).is_err());
        assert!(path.exists());
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn bind_unix_leaves_an_existing_parent_directory_untouched() {
        let parent = std::env::temp_dir().join(format!("hph-sock-parent-{}", std::process::id()));
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        let listener = bind_unix(&parent.join("api.sock"));
        let mode = std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777;
        std::fs::remove_dir_all(&parent).ok();
        assert!(listener.is_ok());
        assert_eq!(mode, 0o700);
    }

    #[tokio::test]
    async fn bind_http_reports_an_occupied_port() {
        let first = bind_http(0).unwrap();
        let port = first.local_addr().unwrap().port();
        let error = bind_http(port).unwrap_err();
        assert!(error.to_string().contains("port in use"), "{error}");
    }
}
