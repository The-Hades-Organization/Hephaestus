//! Endereço de quem fez um pedido HTTP, para os limites por origem.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

/// Parte de um IPv6 que identifica a rede: quem tem uma máquina costuma ter o /64 inteiro.
const V6_NETWORK_SEGMENTS: usize = 4;

/// IP do cliente: o do socket; se o socket é loopback (o Caddy), o último valor de
/// `X-Forwarded-For`, que é o que o Caddy acrescenta. De fora do loopback o cabeçalho é ignorado.
/// Um IPv6 vira a sua rede /64: por endereço, uma máquina sozinha teria 2^64 cotas.
pub fn client_ip(socket: Option<SocketAddr>, forwarded: Option<&str>) -> Option<IpAddr> {
    let ip = socket?.ip();
    let forwarded = forwarded
        .filter(|_| ip.is_loopback())
        .and_then(|value| value.rsplit(',').next())
        .and_then(|last| last.trim().parse::<IpAddr>().ok());
    Some(network_of(forwarded.unwrap_or(ip)))
}

fn network_of(ip: IpAddr) -> IpAddr {
    let IpAddr::V6(v6) = ip.to_canonical() else {
        return ip.to_canonical();
    };
    if v6.is_loopback() {
        return ip;
    }
    let mut segments = v6.segments();
    segments[V6_NETWORK_SEGMENTS..].fill(0);
    IpAddr::V6(Ipv6Addr::from(segments))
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

    #[test]
    fn an_ipv6_counts_as_its_network_and_a_mapped_ipv4_as_itself() {
        let from = |text: &str| client_ip(Some(SocketAddr::new(text.parse().unwrap(), 1)), None);
        assert_eq!(from("2001:db8:1:2::1"), from("2001:db8:1:2:ffff::9"));
        assert_ne!(from("2001:db8:1:2::1"), from("2001:db8:1:3::1"));
        assert_eq!(from("::ffff:203.0.113.9"), from("203.0.113.9"));
        assert!(from("::1").unwrap().is_loopback());
    }
}
