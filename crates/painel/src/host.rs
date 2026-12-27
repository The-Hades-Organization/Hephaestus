//! The host in the header: name, RAM and root disk. Everything is read on the spot, without cache,
//! and any reading that fails is just left out of the text.

use hephaestus_api::tr;
use std::path::Path;

const MB: u64 = 1024 * 1024;
const GB: u64 = 1024 * MB;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostInfo {
    pub name: String,
    /// `(in use, total)` in MB.
    pub ram_mb: Option<(u64, u64)>,
    /// `(in use, total)` in GB.
    pub disk_gb: Option<(u64, u64)>,
}

impl HostInfo {
    pub fn read() -> Self {
        Self {
            name: read_name(),
            ram_mb: std::fs::read_to_string("/proc/meminfo")
                .ok()
                .and_then(|text| parse_meminfo(&text)),
            disk_gb: disk_usage(Path::new("/")),
        }
    }

    /// Header line on desktop: `vps-b · RAM 412/957 MB · disk 18/45 GB`.
    pub fn line(&self) -> String {
        let mut parts = vec![self.name.clone()];
        if let Some((used, total)) = self.ram_mb {
            parts.push(format!("RAM {used}/{total} MB"));
        }
        if let Some((used, total)) = self.disk_gb {
            parts.push(tr!("disk {used}/{total} GB", "disco {used}/{total} GB"));
        }
        parts.join(" · ")
    }

    pub fn ram_text(&self) -> String {
        self.ram_mb.map_or_else(String::new, |(used, total)| {
            format!("RAM {used}/{total} MB")
        })
    }
}

/// Uptime of the host, in seconds (`/proc/uptime`).
pub fn uptime_secs() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    let seconds: f64 = text.split_whitespace().next()?.parse().ok()?;
    Some(seconds as u64)
}

/// Resident memory of the process itself, in MB (`VmRSS` of `/proc/self/status`).
pub fn own_rss_mb() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb: u64 = text
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(kb / 1024)
}

/// `7 d 3 h`, `3 h 12 min` or `12 min`: two units at most, the largest first.
pub fn duration_text(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    if days > 0 && hours == 0 {
        format!("{days} d")
    } else if days > 0 {
        format!("{days} d {hours} h")
    } else if hours > 0 && minutes == 0 {
        format!("{hours} h")
    } else if hours > 0 {
        format!("{hours} h {minutes} min")
    } else {
        format!("{minutes} min")
    }
}

fn read_name() -> String {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .map(|text| text.trim().to_string())
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| "host".to_string())
}

/// RAM in use = `MemTotal - MemAvailable`, in MB.
pub fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
    };
    let total = field("MemTotal")? * 1024;
    let available = field("MemAvailable")? * 1024;
    Some((total.saturating_sub(available) / MB, total / MB))
}

fn disk_usage(path: &Path) -> Option<(u64, u64)> {
    let stat = rustix::fs::statvfs(path).ok()?;
    let total = stat.f_blocks.checked_mul(stat.f_frsize)?;
    let free = stat.f_bfree.checked_mul(stat.f_frsize)?;
    Some((total.saturating_sub(free) / GB, total / GB))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_gives_used_and_total_in_megabytes() {
        let text = "MemTotal:        980000 kB\nMemFree:  1 kB\nMemAvailable:    560000 kB\n";
        assert_eq!(parse_meminfo(text), Some((410, 957)));
        assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
    }

    #[test]
    fn durations_keep_the_two_largest_units() {
        assert_eq!(duration_text(7 * 86_400 + 3 * 3600 + 59), "7 d 3 h");
        assert_eq!(duration_text(3600 + 12 * 60), "1 h 12 min");
        assert_eq!(duration_text(90), "1 min");
        assert_eq!(duration_text(2 * 3600), "2 h");
        assert_eq!(duration_text(86_400), "1 d");
    }

    #[test]
    fn line_skips_what_could_not_be_read() {
        let host = HostInfo {
            name: "vps-b".into(),
            ram_mb: Some((412, 957)),
            disk_gb: None,
        };
        assert_eq!(host.line(), "vps-b · RAM 412/957 MB");
        assert_eq!(host.ram_text(), "RAM 412/957 MB");
    }

    #[test]
    fn the_real_host_is_readable() {
        let host = HostInfo::read();
        assert!(!host.name.is_empty());
        assert!(host.disk_gb.is_some());
    }
}
