//! Open connections on an instance's port, to measure the drain of the old release.
//!
//! The source is the kernel's socket table (`/proc/net/tcp` and `tcp6`): it does not depend on Caddy
//! exposing metrics (the server's `metrics` comes turned off), and it opens no process and spends no
//! memory beyond a small read. The cost is that it also counts the health probe, which lasts an instant.

use std::fs;
use std::io::Read;

/// `TCP_ESTABLISHED` state in the kernel table.
const TCP_ESTABLISHED: &str = "01";
/// Read cap of each table: 1 MiB covers thousands of sockets.
const TABLE_READ_CAP: u64 = 1024 * 1024;

/// How many connections are established on a local port. Behind a trait to test without a kernel.
pub trait ConnectionCounter: Send + Sync {
    /// `None` when it cannot be measured (no `/proc`, unreadable table).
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

/// Counts the `ESTABLISHED` lines whose local address ends in the port (`0100007F:1F90 ...`).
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
