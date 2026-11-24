//! Conexões abertas na porta de uma instância, para medir a drenagem da release antiga.
//!
//! A fonte é a tabela de sockets do kernel (`/proc/net/tcp` e `tcp6`): não depende de o Caddy
//! expor métricas (o `metrics` do servidor vem desligado), não abre processo nem gasta memória
//! além de uma leitura pequena. O custo é contar também a sonda de saúde, que dura um instante.

use std::fs;
use std::io::Read;

/// Estado `TCP_ESTABLISHED` na tabela do kernel.
const TCP_ESTABLISHED: &str = "01";
/// Teto de leitura de cada tabela: 1 MiB cobre milhares de sockets.
const TABLE_READ_CAP: u64 = 1024 * 1024;

/// Quantas conexões estão estabelecidas numa porta local. Atrás de trait para testar sem kernel.
pub trait ConnectionCounter: Send + Sync {
    /// `None` quando não dá para medir (sem `/proc`, tabela ilegível).
    fn established(&self, port: u16) -> Option<u32>;
}

pub struct ProcNetCounter;

impl ConnectionCounter for ProcNetCounter {
    fn established(&self, port: u16) -> Option<u32> {
        let tables = ["/proc/net/tcp", "/proc/net/tcp6"];
        let mut total = 0;
        let mut readable = false;
        for path in tables {
            if let Some(text) = read_capped(path) {
                readable = true;
                total += count_established(&text, port);
            }
        }
        readable.then_some(total)
    }
}

fn read_capped(path: &str) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(TABLE_READ_CAP)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// Conta as linhas `ESTABLISHED` cujo endereço local termina na porta (`0100007F:1F90 ...`).
pub fn count_established(table: &str, port: u16) -> u32 {
    let wanted = format!(":{port:04X}");
    let count = table
        .lines()
        .skip(1)
        .filter(|line| {
            let mut fields = line.split_whitespace().skip(1);
            let local = fields.next().unwrap_or_default();
            let state = fields.nth(1).unwrap_or_default();
            local.ends_with(&wanted) && state == TCP_ESTABLISHED
        })
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "  sl  local_address rem_address   st tx_queue rx_queue\n\
        0: 0100007F:1F90 0100007F:D2F0 01 00000000:00000000 00:00000000 00000000\n\
        1: 0100007F:1F90 0100007F:D2F2 01 00000000:00000000 00:00000000 00000000\n\
        2: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000\n\
        3: 0100007F:1F91 0100007F:D2F4 01 00000000:00000000 00:00000000 00000000\n\
        4: 0100007F:D2F0 0100007F:1F90 01 00000000:00000000 00:00000000 00000000\n";

    #[test]
    fn counts_only_established_sockets_on_the_local_port() {
        assert_eq!(count_established(TABLE, 0x1F90), 2);
        assert_eq!(count_established(TABLE, 0x1F91), 1);
    }

    #[test]
    fn a_port_with_no_sockets_counts_zero() {
        assert_eq!(count_established(TABLE, 9999), 0);
        assert_eq!(count_established("", 0x1F90), 0);
    }
}
