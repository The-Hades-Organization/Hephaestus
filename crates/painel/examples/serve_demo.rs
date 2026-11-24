//! Serve o painel em modo demonstração, sem systemd nem banco real, para capturar telas.
//! `cargo run -p hephaestus-painel --example serve_demo` e entre com `demo` / `demo-senha-1`.

use std::sync::Arc;
use std::time::Duration;

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, Salt};
use hephaestus_api::GrantChange;
use hephaestus_core::actor::{Actor, Caller};
use hephaestus_core::app::LinuxUser;
use hephaestus_core::host::UserProvisioner;
use hephaestus_core::layout::AppsRoot;
use hephaestus_core::manager::{Manager, ManagerDeps};
use hephaestus_core::store::Db;
use hephaestus_core::systemd::{ResourceUsage, ServiceManager, UnitStatus};
use hephaestus_core::{Clock, CoreError};
use hephaestus_painel::{ManagerOps, PanelConfig, PanelState, PanelUser};
use hephaestus_peer::PeerConfig;

const PASSWORD: &str = "demo-senha-1";
const SALT: &str = "c2FsdHNhbHRzYWx0cw";
const ADDRESS: &str = "127.0.0.1:8799";

struct IdleServices;

impl ServiceManager for IdleServices {
    fn install_unit(&self, _unit: &str, _contents: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn start(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn stop(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn restart(&self, _unit: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn status(&self, _unit: &str) -> Result<UnitStatus, CoreError> {
        Ok(UnitStatus {
            load_state: "loaded".into(),
            active_state: "inactive".into(),
            sub_state: String::new(),
        })
    }
    fn usage(&self, _unit: &str) -> ResourceUsage {
        ResourceUsage::default()
    }
}

struct NoUsers;

impl UserProvisioner for NoUsers {
    fn ensure_user(&self, _user: &LinuxUser) -> Result<(), CoreError> {
        Ok(())
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("hph-painel-demo-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let clock: Clock = Arc::new(|| 1_700_000_000_000);
    let manager = Arc::new(Manager::new(ManagerDeps {
        db: Db::open_in_memory(&clock)?,
        clock,
        apps_root: AppsRoot::open(&dir.join("apps"))?,
        services: Arc::new(IdleServices),
        users: Arc::new(NoUsers),
        reserved_ports: vec![8787],
    })?);
    let root = Caller {
        actor: Actor::cli("root")?,
        request_id: "demo".into(),
    };
    manager.change_grants(
        &root,
        &GrantChange::AssignRole {
            subject: "panel:demo".into(),
            role: "admin".into(),
        },
    )?;
    let salt = Salt::from_b64(SALT).map_err(|error| error.to_string())?;
    let hash = Argon2::default()
        .hash_password(PASSWORD.as_bytes(), salt)
        .map_err(|error| error.to_string())?
        .to_string();
    // `DEMO_PEERS=1` liga dois pares inalcançáveis, para ver o seletor de host e a tela Hosts.
    let peers = if std::env::var_os("DEMO_PEERS").is_some() {
        let token_file = dir.join("peer-token");
        std::fs::write(&token_file, "demo")?;
        std::fs::set_permissions(
            &token_file,
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )?;
        ["vps-b", "reserva"]
            .into_iter()
            .map(|name| PeerConfig {
                name: name.into(),
                url: "http://127.0.0.1:9".into(),
                token_file: token_file.clone(),
                timeout_secs: 1,
                ca_file: None,
            })
            .collect()
    } else {
        Vec::new()
    };
    let config = PanelConfig {
        peers,
        users: vec![PanelUser {
            name: "demo".into(),
            password_hash: hash,
        }],
        secure_cookie: false,
        session_ttl: Duration::from_secs(3_600),
        demo: true,
        ..PanelConfig::default()
    };
    let ops = Arc::new(ManagerOps::new(Arc::clone(&manager)));
    let state = PanelState::with_ops(manager, ops, config)?;
    let listener = tokio::net::TcpListener::bind(ADDRESS).await?;
    println!("painel de demonstração em http://{ADDRESS}");
    axum::serve(listener, hephaestus_painel::router(state)).await?;
    Ok(())
}
