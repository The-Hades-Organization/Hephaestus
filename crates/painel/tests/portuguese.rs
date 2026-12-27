//! The panel in Brazilian Portuguese. The language belongs to the process, so this test has its own
//! binary: the others run in English.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::Request;
use hephaestus_api::{Lang, set_lang};
use hephaestus_core::app::LinuxUser;
use hephaestus_core::host::UserProvisioner;
use hephaestus_core::layout::AppsRoot;
use hephaestus_core::manager::{Manager, ManagerDeps};
use hephaestus_core::store::Db;
use hephaestus_core::systemd::{ResourceUsage, ServiceManager, UnitStatus};
use hephaestus_core::{Clock, CoreError};
use hephaestus_painel::{PanelConfig, PanelState};
use tower::ServiceExt;

struct Nothing;

impl ServiceManager for Nothing {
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
        Err(CoreError::NotFound)
    }
    fn usage(&self, _unit: &str) -> ResourceUsage {
        ResourceUsage::default()
    }
}

impl UserProvisioner for Nothing {
    fn ensure_user(&self, _user: &LinuxUser) -> Result<(), CoreError> {
        Ok(())
    }
}

#[tokio::test]
async fn the_pages_follow_the_language_of_the_daemon() {
    let dir = std::env::temp_dir().join(format!("hph-painel-pt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let clock: Clock = Arc::new(|| 1_700_000_000_000);
    let manager = Manager::new(ManagerDeps {
        db: Db::open_in_memory(&clock).unwrap(),
        clock,
        apps_root: AppsRoot::open(&dir.join("apps")).unwrap(),
        services: Arc::new(Nothing),
        users: Arc::new(Nothing),
        reserved_ports: vec![8787],
    })
    .unwrap();
    let state = PanelState::new(Arc::new(manager), PanelConfig::default()).unwrap();
    let app = hephaestus_painel::router(state);
    for (lang, attribute, title) in [
        (
            Lang::En,
            "<html lang=\"en\">",
            "<h1 id=\"entrar\">Log in</h1>",
        ),
        (
            Lang::PtBr,
            "<html lang=\"pt-BR\">",
            "<h1 id=\"entrar\">Entrar</h1>",
        ),
    ] {
        set_lang(lang);
        let request = Request::get("/login").body(Body::empty()).unwrap();
        let reply = app.clone().oneshot(request).await.unwrap();
        let body = to_bytes(reply.into_body(), 1024 * 1024).await.unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains(attribute) && body.contains(title), "{body}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
