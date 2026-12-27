//! Decisão pura do deploy azul/verde: qual estratégia vale para o app e se o deploy pode usá-la
//! agora. Sem I/O: o `Manager` junta os fatos (banco, config, memória) e executa o plano.

use hephaestus_api::tr;
use hephaestus_api::{DeployStrategy, StrategySource};

use crate::error::CoreError;
use crate::instances::InstanceLimits;

/// Quantas versões ficam no ar durante a janela azul/verde.
const VERSIONS_IN_WINDOW: u8 = 2;

/// Estratégia efetiva: a escolhida pela API, senão a do arquivo de configuração, senão o padrão
/// (azul/verde quando o app tem `health_url`, porque sem saúde não há como decidir a troca).
pub fn effective_strategy(
    chosen: Option<DeployStrategy>,
    configured: Option<DeployStrategy>,
    has_health_url: bool,
) -> (DeployStrategy, StrategySource) {
    if let Some(strategy) = chosen {
        return (strategy, StrategySource::Chosen);
    }
    if let Some(strategy) = configured {
        return (strategy, StrategySource::Config);
    }
    let default = if has_health_url {
        DeployStrategy::BlueGreen
    } else {
        DeployStrategy::Restart
    };
    (default, StrategySource::Default)
}

/// O que o deploy sabe do app e da máquina na hora de decidir.
pub struct PlanInput<'a> {
    pub chosen: Option<DeployStrategy>,
    pub configured: Option<DeployStrategy>,
    pub has_health_url: bool,
    /// O app tem domínio e o Caddy está configurado: há uma rota para trocar.
    pub has_route: bool,
    pub instances: usize,
    /// Já existe uma release atual e o app está para rodar: há uma versão no ar para manter.
    pub has_live_release: bool,
    pub limits: &'a InstanceLimits,
    /// Memória reservada pelos outros apps, em MiB.
    pub other_apps_mb: u64,
    pub app_memory_mb: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    BlueGreen,
    /// `notice` explica por que não foi azul/verde quando isso importa para quem pediu.
    Restart {
        notice: Option<String>,
    },
}

impl Plan {
    pub const fn strategy(&self) -> DeployStrategy {
        match self {
            Self::BlueGreen => DeployStrategy::BlueGreen,
            Self::Restart { .. } => DeployStrategy::Restart,
        }
    }
}

pub fn plan(input: &PlanInput<'_>) -> Plan {
    let (strategy, source) =
        effective_strategy(input.chosen, input.configured, input.has_health_url);
    match strategy {
        DeployStrategy::BlueGreen => plan_blue_green(input, source),
        // `Restart` e qualquer modo que este daemon não conheça: o caminho de sempre.
        _ => Plan::Restart { notice: None },
    }
}

fn plan_blue_green(input: &PlanInput<'_>, source: StrategySource) -> Plan {
    let explicit = source != StrategySource::Default;
    if let Some(missing) = missing_precondition(input) {
        let notice = explicit.then(|| {
            tr!(
                "blue/green deploy unavailable: {missing}; went on with a restart",
                "deploy azul/verde indisponível: {missing}; seguiu pelo reinício"
            )
        });
        return Plan::Restart { notice };
    }
    match input
        .limits
        .check_memory(input.other_apps_mb, input.app_memory_mb, VERSIONS_IN_WINDOW)
    {
        Ok(()) => Plan::BlueGreen,
        Err(CoreError::Conflict(reason)) => Plan::Restart {
            notice: Some(tr!(
                "blue/green deploy refused: two versions running, {reason}; went on with a restart",
                "deploy azul/verde recusado: duas versões no ar, {reason}; seguiu pelo reinício"
            )),
        },
        Err(other) => Plan::Restart {
            notice: Some(tr!(
                "blue/green deploy refused: {other}; went on with a restart",
                "deploy azul/verde recusado: {other}; seguiu pelo reinício"
            )),
        },
    }
}

/// Por que o azul/verde não vale hoje para o app, quando a estratégia efetiva é azul/verde.
/// `None`: o deploy vai usá-lo (ou a estratégia efetiva já é o reinício).
pub fn blue_green_blocker(input: &PlanInput<'_>) -> Option<String> {
    let (strategy, _) = effective_strategy(input.chosen, input.configured, input.has_health_url);
    if strategy != DeployStrategy::BlueGreen {
        return None;
    }
    if let Some(missing) = missing_precondition(input) {
        return Some(missing.to_string());
    }
    input
        .limits
        .check_memory(input.other_apps_mb, input.app_memory_mb, VERSIONS_IN_WINDOW)
        .err()
        .map(|error| match error {
            CoreError::Conflict(reason) => tr!(
                "two versions running, {reason}",
                "duas versões no ar, {reason}"
            ),
            other => other.to_string(),
        })
}

/// Azul/verde vale para um app de uma instância que já serve por uma rota do Caddy.
fn missing_precondition(input: &PlanInput<'_>) -> Option<&'static str> {
    if input.instances != 1 {
        return Some(tr(
            "the app has more than one instance (the restart is already one at a time)",
            "o app tem mais de uma instância (o reinício já é em sequência)",
        ));
    }
    if !input.has_route {
        return Some(tr(
            "the app has no domain in Caddy",
            "o app não tem domínio no Caddy",
        ));
    }
    if !input.has_live_release {
        return Some(tr(
            "there is no running release to keep up",
            "não há release em execução para manter no ar",
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(ceiling: u32) -> InstanceLimits {
        InstanceLimits {
            memory_ceiling_mb: ceiling,
            ..InstanceLimits::default()
        }
    }

    #[test]
    fn the_blocker_names_why_the_default_blue_green_falls_back_to_restart() {
        let limits = limits(1024);
        let mut input = input(&limits);
        assert_eq!(blue_green_blocker(&input), None);
        input.has_route = false;
        assert_eq!(
            blue_green_blocker(&input).as_deref(),
            Some("the app has no domain in Caddy")
        );
        input.has_health_url = false;
        assert_eq!(blue_green_blocker(&input), None, "o padrão já é o reinício");
    }

    fn input(limits: &InstanceLimits) -> PlanInput<'_> {
        PlanInput {
            chosen: None,
            configured: None,
            has_health_url: true,
            has_route: true,
            instances: 1,
            has_live_release: true,
            limits,
            other_apps_mb: 64,
            app_memory_mb: 64,
        }
    }

    #[test]
    fn the_choice_wins_over_the_config_and_the_default() {
        let (strategy, source) = effective_strategy(
            Some(DeployStrategy::Restart),
            Some(DeployStrategy::BlueGreen),
            true,
        );
        assert_eq!(strategy, DeployStrategy::Restart);
        assert_eq!(source, StrategySource::Chosen);
    }

    #[test]
    fn the_config_wins_over_the_default() {
        let (strategy, source) = effective_strategy(None, Some(DeployStrategy::BlueGreen), false);
        assert_eq!(strategy, DeployStrategy::BlueGreen);
        assert_eq!(source, StrategySource::Config);
    }

    #[test]
    fn the_default_is_blue_green_only_with_a_health_url() {
        assert_eq!(
            effective_strategy(None, None, true),
            (DeployStrategy::BlueGreen, StrategySource::Default)
        );
        assert_eq!(
            effective_strategy(None, None, false),
            (DeployStrategy::Restart, StrategySource::Default)
        );
    }

    #[test]
    fn a_ready_app_with_room_in_memory_goes_blue_green() {
        let limits = limits(640);
        assert_eq!(plan(&input(&limits)), Plan::BlueGreen);
    }

    #[test]
    fn restart_never_carries_a_notice() {
        let limits = limits(640);
        let mut wanted = input(&limits);
        wanted.chosen = Some(DeployStrategy::Restart);
        assert_eq!(plan(&wanted), Plan::Restart { notice: None });
    }

    #[test]
    fn two_versions_over_the_memory_ceiling_fall_back_with_the_numbers() {
        let limits = limits(150);
        let Plan::Restart { notice } = plan(&input(&limits)) else {
            panic!("devia cair no reinício");
        };
        let notice = notice.expect("a memória é sempre avisada");
        assert!(
            notice.contains("192 MiB") && notice.contains("150 MiB"),
            "{notice}"
        );
    }

    #[test]
    fn memory_exactly_at_the_ceiling_still_fits() {
        let limits = limits(192);
        assert_eq!(plan(&input(&limits)), Plan::BlueGreen);
    }

    #[test]
    fn a_missing_precondition_is_silent_for_the_default_and_noticed_when_asked() {
        let limits = limits(640);
        let mut without_route = input(&limits);
        without_route.has_route = false;
        assert_eq!(plan(&without_route), Plan::Restart { notice: None });

        without_route.chosen = Some(DeployStrategy::BlueGreen);
        let Plan::Restart { notice } = plan(&without_route) else {
            panic!("devia cair no reinício");
        };
        assert!(notice.unwrap().contains("domain"));
    }

    #[test]
    fn several_instances_or_a_first_deploy_use_restart() {
        let limits = limits(640);
        let mut several = input(&limits);
        several.instances = 2;
        assert_eq!(plan(&several), Plan::Restart { notice: None });
        let mut first = input(&limits);
        first.has_live_release = false;
        assert_eq!(plan(&first), Plan::Restart { notice: None });
    }
}
