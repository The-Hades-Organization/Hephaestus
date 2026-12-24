//! Endereço de quem fez um pedido HTTP, para os limites por origem.

use std::net::{IpAddr, SocketAddr};

/// IP do cliente: o do socket; se o socket é loopback (o Caddy), o último valor de
/// `X-Forwarded-For`, que é o que o Caddy acrescenta. De fora do loopback o cabeçalho é ignorado.
pub fn client_ip(socket: Option<SocketAddr>, forwarded: Option<&str>) -> Option<IpAddr> {
    let ip = socket?.ip();
    let forwarded = forwarded
        .filter(|_| ip.is_loopback())
        .and_then(|value| value.rsplit(',').next())
        .and_then(|last| last.trim().parse::<IpAddr>().ok());
    Some(forwarded.unwrap_or(ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_for_counts_only_from_loopback() {
        let loopback: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let outside: SocketAddr = "198.51.100.7:5000".parse().unwrap();
        let expect = |ip: &str| Some(ip.parse::<IpAddr>().unwrap());
        assert_eq!(
            client_ip(Some(loopback), Some("9.9.9.9, 203.0.113.9")),
            expect("203.0.113.9")
        );
        assert_eq!(
            client_ip(Some(outside), Some("203.0.113.9")),
            expect("198.51.100.7")
        );
        assert_eq!(client_ip(Some(loopback), Some("lixo")), expect("127.0.0.1"));
        assert_eq!(client_ip(None, Some("203.0.113.9")), None);
    }
}
