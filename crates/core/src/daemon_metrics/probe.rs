//! Reading of the process itself (`/proc/self`) and of the cgroup it runs in. Everything is optional: an
//! unreadable source (kernel without `memory.peak`, no cgroup v2, `/proc` missing) becomes `None` and the
//! sample goes on with what there is.

use std::path::PathBuf;

use crate::systemd::read_small;

/// Linux `USER_HZ`: `/proc/<pid>/stat` counts CPU in hundredths of a second on every userspace architecture
/// (`man 5 proc`, fields `utime` and `stime`).
const USEC_PER_CLOCK_TICK: u64 = 10_000;
const BYTES_PER_KIB: u64 = 1_024;
const STAT_UTIME_FIELD: usize = 14;
const STAT_STIME_FIELD: usize = 15;
/// Content of `memory.max` when the cgroup has no limit.
const NO_LIMIT: &str = "max";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessReading {
    pub rss_bytes: Option<u64>,
    pub cpu_usage_usec: Option<u64>,
    pub threads: Option<u64>,
    pub open_fds: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CgroupReading {
    pub memory_bytes: Option<u64>,
    pub peak_bytes: Option<u64>,
    pub swap_bytes: Option<u64>,
    pub limit_bytes: Option<u64>,
}

/// Where to read. The paths come as parameters so that the test can build a fake tree.
#[derive(Debug, Clone)]
pub struct SelfProbe {
    proc_self: PathBuf,
    cgroup_root: PathBuf,
}

impl SelfProbe {
    pub fn new(proc_self: PathBuf, cgroup_root: PathBuf) -> Self {
        Self {
            proc_self,
            cgroup_root,
        }
    }

    /// The current process, in the daemon's configured cgroup root.
    pub fn system(cgroup_root: PathBuf) -> Self {
        Self::new(PathBuf::from("/proc/self"), cgroup_root)
    }

    pub fn process(&self) -> ProcessReading {
        let status = read_small(&self.proc_self.join("status"));
        ProcessReading {
            rss_bytes: status
                .as_deref()
                .and_then(|text| status_field(text, "VmRSS:"))
                .map(|kib| kib * BYTES_PER_KIB),
            threads: status
                .as_deref()
                .and_then(|text| status_field(text, "Threads:")),
            cpu_usage_usec: read_small(&self.proc_self.join("stat"))
                .as_deref()
                .and_then(parse_cpu_usec),
            open_fds: self.count_fds(),
        }
    }

    pub fn cgroup(&self) -> CgroupReading {
        let Some(dir) = self.own_cgroup_dir() else {
            return CgroupReading::default();
        };
        let number = |name: &str| {
            read_small(&dir.join(name)).and_then(|text| text.trim().parse::<u64>().ok())
        };
        CgroupReading {
            memory_bytes: number("memory.current"),
            peak_bytes: number("memory.peak"),
            swap_bytes: number("memory.swap.current"),
            limit_bytes: read_small(&dir.join("memory.max")).and_then(|t| parse_limit(&t)),
        }
    }

    fn own_cgroup_dir(&self) -> Option<PathBuf> {
        let text = read_small(&self.proc_self.join("cgroup"))?;
        let relative = own_cgroup_path(&text)?;
        Some(self.cgroup_root.join(relative.trim_start_matches('/')))
    }

    fn count_fds(&self) -> Option<u64> {
        let entries = std::fs::read_dir(self.proc_self.join("fd")).ok()?;
        let count = u64::try_from(entries.count()).ok()?;
        // The listing itself keeps one descriptor open while it counts.
        Some(count.saturating_sub(1))
    }
}

/// Numeric value of a `Field:   123 kB` line of `/proc/<pid>/status` (the unit, if any, is left to the
/// caller).
fn status_field(status: &str, name: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse().ok())
}

/// `utime + stime` of `/proc/<pid>/stat`, in microseconds. The command name comes in parentheses and can have
/// spaces: the fields count from the last `)`.
fn parse_cpu_usec(stat: &str) -> Option<u64> {
    let after_comm = stat.get(stat.rfind(')')? + 1..)?;
    // Field 3 (`state`) is the first after the `)`; `utime` and `stime` are fields 14 and 15 of the file.
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    let field = |index: usize| -> Option<u64> { fields.get(index.checked_sub(3)?)?.parse().ok() };
    let ticks = field(STAT_UTIME_FIELD)?.checked_add(field(STAT_STIME_FIELD)?)?;
    ticks.checked_mul(USEC_PER_CLOCK_TICK)
}

/// cgroup v2 path (`0::/system.slice/hephaestus.service`); cgroup v1 does not have the `0::` line.
fn own_cgroup_path(text: &str) -> Option<&str> {
    text.lines().find_map(|line| line.strip_prefix("0::"))
}

fn parse_limit(text: &str) -> Option<u64> {
    let text = text.trim();
    if text == NO_LIMIT {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = "Name:\thephaestus\nVmRSS:\t    4096 kB\nThreads:\t5\n";
    // pid (comm with a space) state ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime
    // stime
    const STAT: &str = "42 (hephaestus d) S 1 42 42 0 -1 4194304 100 0 0 0 150 50 0 0 20 0 5 0 1";

    #[test]
    fn status_fields_are_read_by_name() {
        assert_eq!(status_field(STATUS, "VmRSS:"), Some(4096));
        assert_eq!(status_field(STATUS, "Threads:"), Some(5));
        assert_eq!(status_field(STATUS, "VmSwap:"), None);
    }

    #[test]
    fn cpu_sums_user_and_system_ticks_even_with_spaces_in_the_command_name() {
        assert_eq!(parse_cpu_usec(STAT), Some(200 * USEC_PER_CLOCK_TICK));
    }

    #[test]
    fn cpu_of_a_truncated_stat_is_unknown() {
        assert_eq!(parse_cpu_usec("42 (x) S 1 2"), None);
        assert_eq!(parse_cpu_usec("sem parênteses"), None);
    }

    #[test]
    fn cgroup_v2_path_is_the_zero_line() {
        assert_eq!(
            own_cgroup_path("0::/system.slice/hephaestus.service\n"),
            Some("/system.slice/hephaestus.service")
        );
        assert_eq!(own_cgroup_path("12:memory:/x\n"), None);
    }

    #[test]
    fn limit_max_means_no_ceiling() {
        assert_eq!(parse_limit("max\n"), None);
        assert_eq!(parse_limit("67108864\n"), Some(67_108_864));
        assert_eq!(parse_limit("lixo"), None);
    }

    #[test]
    fn missing_sources_give_empty_readings() {
        let probe = SelfProbe::new("/nonexistent-proc".into(), "/nonexistent-cgroup".into());
        assert_eq!(probe.process(), ProcessReading::default());
        assert_eq!(probe.cgroup(), CgroupReading::default());
    }

    #[test]
    fn a_fake_tree_is_read_end_to_end() {
        let dir = std::env::temp_dir().join(format!("hph-probe-{}", std::process::id()));
        let (proc_self, cgroup) = (
            dir.join("proc"),
            dir.join("cg/system.slice/hephaestus.service"),
        );
        std::fs::create_dir_all(proc_self.join("fd")).unwrap();
        std::fs::create_dir_all(&cgroup).unwrap();
        for fd in ["0", "1", "2"] {
            std::fs::write(proc_self.join("fd").join(fd), "").unwrap();
        }
        std::fs::write(proc_self.join("status"), STATUS).unwrap();
        std::fs::write(proc_self.join("stat"), STAT).unwrap();
        std::fs::write(
            proc_self.join("cgroup"),
            "0::/system.slice/hephaestus.service\n",
        )
        .unwrap();
        for (name, text) in [
            ("memory.current", "4000000\n"),
            ("memory.peak", "60000000\n"),
            ("memory.swap.current", "0\n"),
            ("memory.max", "67108864\n"),
        ] {
            std::fs::write(cgroup.join(name), text).unwrap();
        }
        let probe = SelfProbe::new(proc_self, dir.join("cg"));
        let process = probe.process();
        assert_eq!(process.rss_bytes, Some(4096 * 1024));
        assert_eq!(process.threads, Some(5));
        assert_eq!(process.open_fds, Some(2));
        let cgroup = probe.cgroup();
        assert_eq!(cgroup.memory_bytes, Some(4_000_000));
        assert_eq!(cgroup.peak_bytes, Some(60_000_000));
        assert_eq!(cgroup.swap_bytes, Some(0));
        assert_eq!(cgroup.limit_bytes, Some(67_108_864));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
