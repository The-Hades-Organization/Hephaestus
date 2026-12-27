//! Regras puras de instâncias por app: teto de quantidade, alocação de portas e teto de memória.
//! Sem I/O: o `Manager` consulta o banco e o systemd e passa os valores para cá.

use std::collections::HashSet;
use std::ops::RangeInclusive;

use crate::error::CoreError;
use hephaestus_api::tr;

/// Teto padrão de instâncias por app.
pub const DEFAULT_MAX_INSTANCES: u8 = 8;
/// Faixa padrão de onde o daemon tira as portas das instâncias 1..; a instância 0 mantém a porta
/// escolhida na criação do app.
pub const DEFAULT_PORT_RANGE: RangeInclusive<u16> = 20_000..=20_999;
/// Teto padrão da soma de `MemoryMax` de todas as instâncias de todos os apps, em MiB. A VPS de
/// referência tem 1 GB, e o daemon, o Caddy e o PostgreSQL ficam com o resto.
pub const DEFAULT_MEMORY_CEILING_MB: u32 = 640;

/// Limites configuráveis de instâncias.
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
    /// `n` precisa estar em `1..=max_instances`.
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

    /// Recusa a mudança que faria a soma de memória passar do teto. `other_apps_mb` é o que os
    /// outros apps já reservam (instâncias × `MemoryMax`); `app_memory_mb` é o limite por
    /// instância do app que escala.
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
                "the total reserved memory ({total} MiB) would go over the limit of {} MiB",
                "memória total reservada ({total} MiB) passaria do teto de {} MiB",
                self.memory_ceiling_mb
            )))
        }
    }

    /// Escolhe `count` portas livres da faixa, sem repetir nenhuma das `used`, em ordem crescente.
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
