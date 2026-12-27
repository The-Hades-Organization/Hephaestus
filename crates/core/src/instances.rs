//! Pure rules for instances per app: count limit, port allocation and memory limit. No I/O: the `Manager`
//! queries the database and systemd and passes the values here.

use std::collections::HashSet;
use std::ops::RangeInclusive;

use crate::error::CoreError;
use hephaestus_api::tr;

/// Default limit of instances per app.
pub const DEFAULT_MAX_INSTANCES: u8 = 8;
/// Default range from which the daemon takes the ports of instances 1..; instance 0 keeps the port chosen
/// when the app was created.
pub const DEFAULT_PORT_RANGE: RangeInclusive<u16> = 20_000..=20_999;
/// Default limit for the sum of `MemoryMax` over all instances of all apps, in MiB. The reference VPS has 1
/// GB, and the daemon, Caddy and PostgreSQL get the rest.
pub const DEFAULT_MEMORY_CEILING_MB: u32 = 640;

/// Configurable limits of instances.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceLimits {
    pub max_instances: u8,
    pub port_range: RangeInclusive<u16>,
    pub memory_ceiling_mb: u32,
}

impl Default for InstanceLimits {
    fn default() -> Self {
        Self {
            max_instances: DEFAULT_MAX_INSTANCES,
            port_range: DEFAULT_PORT_RANGE,
            memory_ceiling_mb: DEFAULT_MEMORY_CEILING_MB,
        }
    }
}

impl InstanceLimits {
    /// `wanted` must be in `1..=max_instances`.
    pub fn check_count(&self, wanted: u8) -> Result<(), CoreError> {
        if (1..=self.max_instances).contains(&wanted) {
            Ok(())
        } else {
            Err(CoreError::invalid(tr!(
                "instances: 1 to {}",
                "instâncias: de 1 a {}",
                self.max_instances
            )))
        }
    }

    /// Refuses the change that would take the memory sum over the limit. `other_apps_mb` is what the other
    /// apps already reserve (instances × `MemoryMax`); `app_memory_mb` is the limit per instance of the app
    /// being scaled.
    pub fn check_memory(
        &self,
        other_apps_mb: u64,
        app_memory_mb: u32,
        wanted: u8,
    ) -> Result<(), CoreError> {
        let total = other_apps_mb + u64::from(app_memory_mb) * u64::from(wanted);
        if total <= u64::from(self.memory_ceiling_mb) {
            Ok(())
        } else {
            Err(CoreError::Conflict(tr!(
                "the memory limits of all apps would add up to {total} MiB, over the {} MiB of `[instances] memory_ceiling_mb`",
                "os limites de memória de todos os apps somariam {total} MiB, acima dos {} MiB de `[instances] memory_ceiling_mb`",
                self.memory_ceiling_mb
            )))
        }
    }

    /// Picks `count` free ports of the range, without repeating any in `used`, in ascending order.
    pub fn allocate_ports(&self, used: &[u16], count: usize) -> Result<Vec<u16>, CoreError> {
        let taken: HashSet<u16> = used.iter().copied().collect();
        let free: Vec<u16> = self
            .port_range
            .clone()
            .filter(|port| !taken.contains(port))
            .take(count)
            .collect();
        if free.len() == count {
            Ok(free)
        } else {
            Err(CoreError::Conflict(
                tr(
                    "no free ports in the instance range",
                    "sem portas livres na faixa de instâncias",
                )
                .to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> InstanceLimits {
        InstanceLimits {
            max_instances: 4,
            port_range: 20_000..=20_003,
            memory_ceiling_mb: 256,
        }
    }

    #[test]
    fn count_is_between_one_and_the_ceiling() {
        let limits = limits();
        assert!(limits.check_count(1).is_ok());
        assert!(limits.check_count(4).is_ok());
        assert!(limits.check_count(0).is_err());
        assert!(limits.check_count(5).is_err());
    }

    #[test]
    fn memory_over_the_ceiling_is_a_conflict() {
        let limits = limits();
        assert!(limits.check_memory(64, 64, 3).is_ok());
        let error = limits.check_memory(64, 64, 4).unwrap_err();
        assert!(matches!(error, CoreError::Conflict(_)), "{error:?}");
    }

    #[test]
    fn ports_skip_the_ones_in_use_and_run_out() {
        let limits = limits();
        assert_eq!(
            limits.allocate_ports(&[20_000, 20_002], 2).unwrap(),
            vec![20_001, 20_003]
        );
        assert!(limits.allocate_ports(&[20_000, 20_002], 3).is_err());
        assert_eq!(limits.allocate_ports(&[], 0).unwrap(), Vec::<u16>::new());
    }
}
