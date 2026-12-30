//! PlaceholderAPI expansion exposing combat-tag state as `%combatlog_*%`.

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use sunrise_papi::sdk_plugin::PapiService;
use sunrise_papi::{Expansion, ExpansionType, PapiConfig, PlaceholderContext, RegistrationContext};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::prelude::ServerContext;

use crate::engine::remaining_seconds;
use crate::sdk_plugin::CombatLogService;

pub const EXPANSION_IDENTIFIER: &str = "combatlog";

static PLACEHOLDERS: LazyLock<Vec<String>> = LazyLock::new(|| {
    [
        "tagged",
        "time",
        "remaining",
        "opponent",
        "status",
        "count",
        "offenses",
        "kills",
        "blocked",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
});

/// Resolves a `%combatlog_<params>%` placeholder against the live service.
#[must_use]
pub fn resolve_combatlog_placeholder(
    service: &CombatLogService,
    player: Option<PlayerId>,
    params: &str,
) -> Option<String> {
    let params = params.trim().to_ascii_lowercase();
    match params.as_str() {
        "tagged" => Some(
            player
                .is_some_and(|player| service.is_tagged(player))
                .to_string(),
        ),
        "time" | "remaining" | "time_remaining" => Some(
            player
                .and_then(|player| service.remaining_ms(player))
                .map(remaining_seconds)
                .unwrap_or(0)
                .to_string(),
        ),
        "opponent" => Some(
            player
                .and_then(|player| {
                    service
                        .active_tags()
                        .into_iter()
                        .find(|tag| tag.player == player)
                })
                .map(|tag| tag.opponent_name)
                .unwrap_or_default(),
        ),
        "status" => Some(
            if player.is_some_and(|player| service.is_tagged(player)) {
                "tagged"
            } else {
                "idle"
            }
            .to_owned(),
        ),
        "count" | "tagged_count" => Some(service.active_tags().len().to_string()),
        "offenses" => Some(service.status().offenses_total.to_string()),
        "kills" => Some(service.status().kills_total.to_string()),
        "blocked" => Some(service.status().blocked_actions_total.to_string()),
        _ => None,
    }
}

/// PAPI expansion adapter for [`resolve_combatlog_placeholder`].
pub struct CombatLogExpansion {
    service: Arc<CombatLogService>,
}

impl CombatLogExpansion {
    #[must_use]
    pub fn new(service: Arc<CombatLogService>) -> Self {
        Self { service }
    }
}

impl Expansion for CombatLogExpansion {
    fn identifier(&self) -> &str {
        EXPANSION_IDENTIFIER
    }

    fn author(&self) -> &str {
        "darkliro"
    }

    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    fn name(&self) -> &str {
        "Sunrise CombatLog"
    }

    fn placeholders(&self) -> &[String] {
        &PLACEHOLDERS
    }

    fn on_request(&self, context: &PlaceholderContext<'_>, params: &str) -> Option<String> {
        let player = context.player.map(|player| PlayerId::new(player.id));
        resolve_combatlog_placeholder(&self.service, player, params)
    }
}

/// Registers the expansion into an already-created PAPI service.
pub fn register_papi_expansion(
    papi: &PapiService,
    service: Arc<CombatLogService>,
) -> Result<bool, sunrise_papi::PapiError> {
    if papi.registry().is_registered(EXPANSION_IDENTIFIER) {
        return Ok(true);
    }
    let mut config: PapiConfig = (*papi.config()).clone();
    let enabled = BTreeSet::new();
    let context = RegistrationContext {
        enabled_plugins: &enabled,
        server_version: env!("CARGO_PKG_VERSION"),
    };
    papi.registry().register(
        Arc::new(CombatLogExpansion::new(service)),
        ExpansionType::External,
        &context,
        &mut config,
    )
}

/// Registers the expansion when `sunrise-papi` is present in the host.
pub fn install_papi_expansion(
    server: &mut dyn ServerContext,
    service: Arc<CombatLogService>,
) -> bool {
    let Some(papi) = server.services().get::<Arc<PapiService>>() else {
        return false;
    };
    register_papi_expansion(&papi, service).unwrap_or(false)
}

/// Removes the expansion from `sunrise-papi` when present.
pub fn unregister_papi_expansion(server: &mut dyn ServerContext) -> bool {
    let Some(papi) = server.services().get::<Arc<PapiService>>() else {
        return false;
    };
    papi.registry().unregister(EXPANSION_IDENTIFIER)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use sunrise_papi::{PlayerSnapshot, ServerSnapshot};

    use super::*;
    use crate::config::CombatLogConfig;

    #[test]
    fn placeholder_resolver_reports_tag_state_and_time() {
        let now = Arc::new(AtomicU64::new(100_000));
        let clock_now = Arc::clone(&now);
        let clock: Arc<dyn Fn() -> u64 + Send + Sync> =
            Arc::new(move || clock_now.load(Ordering::SeqCst));
        let service = Arc::new(CombatLogService::with_clock(
            CombatLogConfig::default(),
            clock,
        ));
        let alice = PlayerId::new(1);
        let bob = PlayerId::new(2);
        assert_eq!(
            resolve_combatlog_placeholder(&service, Some(alice), "tagged").as_deref(),
            Some("false")
        );
        service.tag_pair(alice, "Alice", bob, "Bob");
        now.store(103_000, Ordering::SeqCst);
        assert_eq!(
            resolve_combatlog_placeholder(&service, Some(alice), "tagged").as_deref(),
            Some("true")
        );
        assert_eq!(
            resolve_combatlog_placeholder(&service, Some(alice), "time").as_deref(),
            Some("12")
        );
        assert_eq!(
            resolve_combatlog_placeholder(&service, Some(alice), "opponent").as_deref(),
            Some("Bob")
        );
        assert_eq!(
            resolve_combatlog_placeholder(&service, Some(alice), "status").as_deref(),
            Some("tagged")
        );
        assert_eq!(
            resolve_combatlog_placeholder(&service, Some(alice), "nope"),
            None
        );
    }

    #[test]
    fn expansion_registers_and_resolves_through_papi() {
        let service = Arc::new(CombatLogService::new(CombatLogConfig::default()));
        let papi = PapiService::new();
        assert!(register_papi_expansion(&papi, Arc::clone(&service)).unwrap());
        assert!(papi.registry().is_registered(EXPANSION_IDENTIFIER));
        assert!(papi.registry().unregister(EXPANSION_IDENTIFIER));
        assert!(!papi.registry().is_registered(EXPANSION_IDENTIFIER));

        assert!(register_papi_expansion(&papi, Arc::clone(&service)).unwrap());
        let snapshot = PlayerSnapshot {
            id: 99,
            ..PlayerSnapshot::default()
        };
        let rendered = papi.resolve(
            &ServerSnapshot::default(),
            Some(&snapshot),
            "%combatlog_tagged%",
        );
        assert_eq!(rendered, "false");
    }
}
