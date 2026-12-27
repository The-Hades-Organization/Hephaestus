//! Pure decision of the blue/green deploy: which strategy applies to the app and whether the deploy
//! can use it now. No I/O: the `Manager` gathers the facts (database, config, memory) and executes
//! the plan.

use hephaestus_api::tr;
use hephaestus_api::{DeployStrategy, StrategySource};

use crate::error::CoreError;
use crate::instances::InstanceLimits;

/// How many versions are up during the blue/green window.
const VERSIONS_IN_WINDOW: u8 = 2;

/// Effective strategy: the one chosen through the API, otherwise the one in the configuration file,
/// otherwise the default (blue/green when the app has `health_url`, because without health there is
/// no way to decide the switch).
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

/// What the deploy knows about the app and the machine when it decides.
pub struct PlanInput<'a> {
    pub chosen: Option<DeployStrategy>,
    pub configured: Option<DeployStrategy>,
    pub has_health_url: bool,
    /// The app has a domain and Caddy is configured: there is a route to switch.
    pub has_route: bool,
    pub instances: usize,
    /// There is already a current release and the app is meant to run: there is a live version to
    /// keep.
    pub has_live_release: bool,
    pub limits: &'a InstanceLimits,
    /// Memory reserved by the other apps, in MiB.
    pub other_apps_mb: u64,
    pub app_memory_mb: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    BlueGreen,
    /// `notice` explains why it was not blue/green when that matters to whoever asked.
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

    /// Why it was not blue/green, when that matters to whoever asked.
    pub fn into_notice(self) -> Option<String> {
        match self {
            Self::BlueGreen => None,
            Self::Restart { notice } => notice,
        }
    }
}

pub fn plan(input: &PlanInput<'_>) -> Plan {
    let (strategy, source) =
        effective_strategy(input.chosen, input.configured, input.has_health_url);
    match strategy {
        DeployStrategy::BlueGreen => plan_blue_green(input, source),
        // `Restart` and any mode that this daemon does not know: the usual path.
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
    match memory_shortfall(input) {
        None => Plan::BlueGreen,
        Some(reason) => Plan::Restart {
            notice: Some(tr!(
                "blue/green deploy refused: {reason}; went on with a restart. {}",
                "deploy azul/verde recusado: {reason}; seguiu pelo reinício. {}",
                ceiling_advice()
            )),
        },
    }
}

/// Why there is no memory for two versions, with the numbers.
fn memory_shortfall(input: &PlanInput<'_>) -> Option<String> {
    input
        .limits
        .check_memory(input.other_apps_mb, input.app_memory_mb, VERSIONS_IN_WINDOW)
        .err()
        .map(|error| match error {
            CoreError::Conflict(reason) => {
                tr!(
                    "with two versions running, {reason}",
                    "com duas versões no ar, {reason}"
                )
            }
            other => other.to_string(),
        })
}

fn ceiling_advice() -> &'static str {
    tr(
        "To deploy without downtime, raise that key in the daemon's config, if the machine has the memory, or lower the limits of the apps",
        "Para o deploy sem queda, aumente essa chave na config do daemon, se a máquina tiver a memória, ou baixe os limites dos apps",
    )
}

/// Warning for a declarative plan: blue/green is the strategy and nothing but the memory ceiling is in its way.
pub fn memory_warning(input: &PlanInput<'_>) -> Option<String> {
    let (strategy, _) = effective_strategy(input.chosen, input.configured, input.has_health_url);
    if strategy != DeployStrategy::BlueGreen || missing_precondition(input).is_some() {
        return None;
    }
    memory_shortfall(input).map(|reason| {
        tr!(
            "while this app is running, a deploy will be a restart, not blue/green: {reason}. {}",
            "com este app em execução, o deploy será um reinício, não azul/verde: {reason}. {}",
            ceiling_advice()
        )
    })
}

/// Why blue/green does not apply to the app today, when the effective strategy is blue/green.
/// `None`: the deploy will use it (or the effective strategy is already the restart).
pub fn blue_green_blocker(input: &PlanInput<'_>) -> Option<String> {
    let (strategy, _) = effective_strategy(input.chosen, input.configured, input.has_health_url);
    if strategy != DeployStrategy::BlueGreen {
        return None;
    }
    if let Some(missing) = missing_precondition(input) {
        return Some(missing.to_string());
    }
    memory_shortfall(input)
}

/// Blue/green applies to a single-instance app that is already served by a Caddy route.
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
    fn the_warning_of_a_plan_is_only_about_the_memory_of_a_blue_green_app() {
        let small = limits(150);
        let mut wanted = input(&small);
        let warning = memory_warning(&wanted).expect("no room for two versions");
        assert!(warning.contains("memory_ceiling_mb"), "{warning}");
        wanted.has_route = false;
        assert_eq!(memory_warning(&wanted), None);
        wanted.has_route = true;
        wanted.chosen = Some(DeployStrategy::Restart);
        assert_eq!(memory_warning(&wanted), None);
        let enough = limits(192);
        assert_eq!(memory_warning(&input(&enough)), None);
    }

    #[test]
    fn five_default_apps_do_not_leave_room_for_blue_green_under_the_default_ceiling() {
        let limits = InstanceLimits::default();
        let mut fifth = input(&limits);
        fifth.app_memory_mb = 128;
        fifth.other_apps_mb = 3 * 128;
        assert_eq!(plan(&fifth), Plan::BlueGreen);
        fifth.other_apps_mb = 4 * 128;
        let notice = plan(&fifth).into_notice().expect("the notice");
        assert!(
            notice.contains("768 MiB") && notice.contains("640 MiB"),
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
