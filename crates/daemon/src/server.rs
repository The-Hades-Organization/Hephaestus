//! Listeners: unix socket (identity by `SO_PEERCRED`) and HTTP on loopback only. Each one has an
//! owner and ends with the shutdown of the process.

use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::Path;

use axum::Router;
use axum::extract::connect_info::Connected;
use axum::serve::IncomingStream;
use rustix::fs::XattrFlags;
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::watch;

use crate::DaemonError;
use crate::auth::PeerUid;
use hephaestus_api::tr;

const SOCKET_MODE: u32 = 0o600;
const SOCKET_DIR_MODE: u32 = 0o755;
const ROOT_UID: u32 = 0;
const ACL_XATTR: &str = "system.posix_acl_access";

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

/// POSIX access list in the format of `system.posix_acl_access`: read and write for the owner and for each uid, and
/// nothing for the group and the others. Connecting to a socket takes write permission on it.
fn socket_acl(uids: &BTreeSet<u32>) -> Vec<u8> {
    const VERSION: u32 = 2;
    const USER_OBJ: u16 = 0x01;
    const USER: u16 = 0x02;
    const GROUP_OBJ: u16 = 0x04;
    const MASK: u16 = 0x10;
    const OTHER: u16 = 0x20;
    const NONE: u16 = 0;
    const READ_WRITE: u16 = 6;
    const NO_ID: u32 = u32::MAX;
    let users = uids.iter().map(|uid| (USER, READ_WRITE, *uid));
    // The kernel wants this order, and the users sorted by uid.
    let entries = std::iter::once((USER_OBJ, READ_WRITE, NO_ID))
        .chain(users)
        .chain([
            (GROUP_OBJ, NONE, NO_ID),
            (MASK, READ_WRITE, NO_ID),
            (OTHER, NONE, NO_ID),
        ]);
    let mut out = VERSION.to_le_bytes().to_vec();
    for (tag, permission, id) in entries {
        out.extend(tag.to_le_bytes());
        out.extend(permission.to_le_bytes());
        out.extend(id.to_le_bytes());
    }
    out
}

/// Whether only root or the owner of the socket can replace what is in its directory.
fn directory_is_protected(path: &Path, owner: u32) -> bool {
    const WRITABLE_BY_OTHERS: u32 = 0o022;
    const STICKY: u32 = 0o1000;
    let Some(Ok(parent)) = path.parent().map(std::fs::metadata) else {
        return false;
    };
    let mode = parent.permissions().mode();
    [ROOT_UID, owner].contains(&parent.uid())
        && (mode & WRITABLE_BY_OTHERS == 0 || mode & STICKY != 0)
}

/// Lets the listed users open the socket, which is already 0600: one call adds exactly them, so nobody else can open
/// it at any moment. With only root on the list nothing is touched. On a failure (a file system without access
/// lists) the socket stays with root and the journal says so.
fn admit_listed_users(path: &Path, allowed_uids: &[u32]) {
    let owner = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.uid(),
        Err(error) => {
            tracing::warn!(socket = %path.display(), %error, "could not inspect the socket; only root can open it");
            return;
        }
    };
    let uids: BTreeSet<u32> = allowed_uids
        .iter()
        .copied()
        .filter(|uid| *uid != ROOT_UID && *uid != owner)
        .collect();
    if uids.is_empty() {
        return;
    }
    if !directory_is_protected(path, owner) {
        tracing::warn!(
            socket = %path.display(),
            ?uids,
            "socket_allowed_uids: the directory of the socket has to belong to root, without write permission for others; only root can open the socket"
        );
        return;
    }
    match rustix::fs::lsetxattr(path, ACL_XATTR, &socket_acl(&uids), XattrFlags::empty()) {
        Ok(()) => {
            tracing::info!(socket = %path.display(), ?uids, "the listed users can open the socket");
        }
        Err(error) => tracing::warn!(
            socket = %path.display(),
            ?uids,
            %error,
            "socket_allowed_uids: could not give the listed users access to the socket; only root can open it"
        ),
    }
}

/// Removes only a stale socket (never another kind of file), opens the new one, sets the mode and lets the users of
/// `socket_allowed_uids` in. Under the unit's umask the socket is born without write permission for anyone but its
/// owner, and the uid check in the authentication applies to every connection.
pub fn bind_unix(path: &Path, allowed_uids: &[u32]) -> Result<UnixListener, DaemonError> {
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
    admit_listed_users(path, allowed_uids);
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
        drop(bind_unix(&path, &[ROOT_UID]).unwrap());
        let listener = bind_unix(&path, &[ROOT_UID]).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, SOCKET_MODE);
        drop(listener);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn the_access_list_has_the_owner_the_listed_users_and_nobody_else() {
        let acl = socket_acl(&BTreeSet::from([1001, 1000]));
        assert_eq!(acl[..4], 2_u32.to_le_bytes());
        let entries: Vec<(u16, u16, u32)> = acl[4..]
            .chunks(8)
            .map(|entry| {
                (
                    u16::from_le_bytes([entry[0], entry[1]]),
                    u16::from_le_bytes([entry[2], entry[3]]),
                    u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]),
                )
            })
            .collect();
        assert_eq!(
            entries,
            [
                (0x01, 6, u32::MAX),
                (0x02, 6, 1000),
                (0x02, 6, 1001),
                (0x04, 0, u32::MAX),
                (0x10, 6, u32::MAX),
                (0x20, 0, u32::MAX),
            ]
        );
    }

    /// What `lgetxattr` reads, or `None` without an access list.
    fn acl_of(path: &Path) -> Option<Vec<u8>> {
        let mut buffer = [0_u8; 256];
        let length = rustix::fs::lgetxattr(path, ACL_XATTR, &mut buffer[..]).ok()?;
        Some(buffer[..length].to_vec())
    }

    #[tokio::test]
    async fn only_a_list_with_more_than_root_and_the_owner_changes_the_socket() {
        let path = temp_path("acl");
        std::fs::remove_file(&path).ok();
        let listener = bind_unix(&path, &[ROOT_UID]).unwrap();
        let owner = std::fs::metadata(&path).unwrap().uid();
        assert_eq!(acl_of(&path), None);
        drop(listener);
        let listener = bind_unix(&path, &[ROOT_UID, owner]).unwrap();
        assert_eq!(acl_of(&path), None);
        drop(listener);
        let other = owner + 1;
        let listener = bind_unix(&path, &[ROOT_UID, other, other]).unwrap();
        assert_eq!(
            acl_of(&path),
            Some(socket_acl(&BTreeSet::from([other]))),
            "the kernel took the list as it was written"
        );
        drop(listener);
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn in_a_directory_that_others_can_write_to_the_socket_stays_with_the_owner() {
        let parent = std::env::temp_dir().join(format!("hph-sock-open-{}", std::process::id()));
        std::fs::create_dir_all(&parent).unwrap();
        let path = parent.join("api.sock");
        let owner = std::fs::metadata(&parent).unwrap().uid();
        for (mode, listed) in [
            (0o777, false),
            (0o770, false),
            (0o755, true),
            (0o1777, true),
        ] {
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(mode)).unwrap();
            let listener = bind_unix(&path, &[ROOT_UID, owner + 1]).unwrap();
            assert_eq!(acl_of(&path).is_some(), listed, "{mode:o}");
            drop(listener);
        }
        std::fs::remove_dir_all(&parent).ok();
    }

    #[test]
    fn bind_unix_refuses_to_remove_a_regular_file() {
        let path = temp_path("regular");
        std::fs::write(&path, "x").unwrap();
        assert!(bind_unix(&path, &[ROOT_UID]).is_err());
        assert!(path.exists());
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn bind_unix_leaves_an_existing_parent_directory_untouched() {
        let parent = std::env::temp_dir().join(format!("hph-sock-parent-{}", std::process::id()));
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        let listener = bind_unix(&parent.join("api.sock"), &[ROOT_UID]);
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
