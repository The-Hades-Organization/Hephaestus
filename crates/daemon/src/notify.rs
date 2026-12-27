//! Protocolo `sd_notify` sem crate: um datagrama de texto para o socket de `$NOTIFY_SOCKET`.
//!
//! Com `Type=notify` o systemd só considera a unit pronta depois de `READY=1`, e com
//! `WatchdogSec=` mata e reinicia o daemon que parar de mandar `WATCHDOG=1`. A tarefa do watchdog
//! roda no mesmo runtime que atende as requisições: se o laço de eventos travar, ela não manda.
//! Fora do systemd (`NOTIFY_SOCKET` ausente) tudo aqui é no-op.

use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::watch;

/// Para onde os avisos vão.
#[derive(Debug, Clone)]
enum Target {
    Path(PathBuf),
    /// Socket abstrato (`@nome` em `$NOTIFY_SOCKET`).
    Abstract(Vec<u8>),
}

#[derive(Debug, Clone, Default)]
pub struct Notifier {
    target: Option<Target>,
}

impl Notifier {
    /// Lê `$NOTIFY_SOCKET`.
    pub fn from_env() -> Self {
        Self::from_socket(std::env::var("NOTIFY_SOCKET").ok().as_deref())
    }

    /// `/caminho` é um socket de arquivo e `@nome` um abstrato; vazio ou outra coisa, nenhum.
    pub fn from_socket(value: Option<&str>) -> Self {
        let target = match value {
            Some(text) if text.starts_with('/') => Some(Target::Path(PathBuf::from(text))),
            Some(text) if text.len() > 1 && text.starts_with('@') => {
                Some(Target::Abstract(text.as_bytes()[1..].to_vec()))
            }
            _ => None,
        };
        Self { target }
    }

    pub fn is_enabled(&self) -> bool {
        self.target.is_some()
    }

    /// Manda um estado (`READY=1`, `WATCHDOG=1`, `STOPPING=1`). Sem socket configurado, não faz nada.
    pub fn send(&self, state: &str) -> io::Result<()> {
        let Some(target) = &self.target else {
            return Ok(());
        };
        let socket = UnixDatagram::unbound()?;
        // Nunca bloqueia o laço de eventos: se o buffer do systemd estiver cheio, perde este aviso.
        socket.set_nonblocking(true)?;
        match target {
            Target::Path(path) => socket.send_to(state.as_bytes(), path).map(|_| ()),
            Target::Abstract(name) => {
                let addr = SocketAddr::from_abstract_name(name)?;
                socket.send_to_addr(state.as_bytes(), &addr).map(|_| ())
            }
        }
    }

    /// Como `send`, mas a falha vira log: avisar o systemd nunca derruba o daemon.
    pub fn send_logged(&self, state: &str) {
        if let Err(error) = self.send(state) {
            tracing::warn!(state, error = %error, "could not notify systemd");
        }
    }
}

/// Metade de `WATCHDOG_USEC`, como o `sd_watchdog_enabled(3)` recomenda. `WATCHDOG_PID`, se
/// presente, precisa ser deste processo. Sem o prazo (ou zero), o watchdog está desligado.
pub fn watchdog_interval(usec: Option<&str>, pid: Option<&str>, own_pid: u32) -> Option<Duration> {
    if let Some(pid) = pid
        && pid.trim().parse::<u32>().ok() != Some(own_pid)
    {
        return None;
    }
    let usec: u64 = usec?.trim().parse().ok().filter(|usec| *usec > 0)?;
    Some(Duration::from_micros(usec / 2))
}

pub fn watchdog_interval_from_env() -> Option<Duration> {
    watchdog_interval(
        std::env::var("WATCHDOG_USEC").ok().as_deref(),
        std::env::var("WATCHDOG_PID").ok().as_deref(),
        std::process::id(),
    )
}

/// Manda `WATCHDOG=1` a cada `interval` até `stopped` virar `true`.
pub async fn watchdog(notifier: Notifier, interval: Duration, mut stopped: watch::Receiver<bool>) {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = ticker.tick() => notifier.send_logged("WATCHDOG=1"),
            _ = stopped.changed() => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_socket(name: &str) -> (PathBuf, UnixDatagram) {
        let dir = std::env::temp_dir().join(format!("hph-notify-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notify.sock");
        let listener = UnixDatagram::bind(&path).unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        (path, listener)
    }

    fn receive(listener: &UnixDatagram) -> String {
        let mut buffer = [0_u8; 64];
        let size = listener.recv(&mut buffer).unwrap();
        String::from_utf8_lossy(&buffer[..size]).into_owned()
    }

    #[test]
    fn without_a_socket_everything_is_a_no_op() {
        for value in [None, Some(""), Some("@"), Some("relativo")] {
            let notifier = Notifier::from_socket(value);
            assert!(!notifier.is_enabled());
            notifier.send("READY=1").unwrap();
        }
    }

    #[test]
    fn a_path_socket_receives_the_state() {
        let (path, listener) = temp_socket("path");
        let notifier = Notifier::from_socket(path.to_str());
        assert!(notifier.is_enabled());
        notifier.send("READY=1").unwrap();
        assert_eq!(receive(&listener), "READY=1");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_abstract_socket_receives_the_state() {
        let name = format!("hph-notify-abstract-{}", std::process::id());
        let addr = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let listener = UnixDatagram::bind_addr(&addr).unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let notifier = Notifier::from_socket(Some(&format!("@{name}")));
        notifier.send("STOPPING=1").unwrap();
        assert_eq!(receive(&listener), "STOPPING=1");
    }

    #[test]
    fn a_missing_listener_is_an_error_the_caller_can_log() {
        let notifier = Notifier::from_socket(Some("/nao/existe/notify.sock"));
        assert!(notifier.send("READY=1").is_err());
        notifier.send_logged("READY=1");
    }

    #[test]
    fn the_interval_is_half_the_deadline_and_respects_the_pid() {
        let secs = |d: Option<Duration>| d.map(|d| d.as_secs());
        assert_eq!(secs(watchdog_interval(Some("30000000"), None, 7)), Some(15));
        assert_eq!(
            secs(watchdog_interval(Some("30000000"), Some("7"), 7)),
            Some(15)
        );
        assert_eq!(watchdog_interval(Some("30000000"), Some("8"), 7), None);
        assert_eq!(watchdog_interval(Some("0"), None, 7), None);
        assert_eq!(watchdog_interval(Some("lixo"), None, 7), None);
        assert_eq!(watchdog_interval(None, None, 7), None);
    }

    #[tokio::test(start_paused = true)]
    async fn the_watchdog_pings_on_its_interval_and_stops_on_shutdown() {
        let (path, listener) = temp_socket("dog");
        listener.set_nonblocking(true).unwrap();
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(watchdog(
            Notifier::from_socket(path.to_str()),
            Duration::from_secs(10),
            stopped,
        ));
        // O primeiro tick sai na hora; depois um por intervalo.
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
        let mut pings = 0;
        let mut buffer = [0_u8; 16];
        while let Ok(size) = listener.recv(&mut buffer) {
            assert_eq!(&buffer[..size], b"WATCHDOG=1");
            pings += 1;
        }
        assert!(pings >= 3, "{pings}");
        stop.send(true).unwrap();
        task.await.unwrap();
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
