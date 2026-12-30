#![forbid(unsafe_code)]
//! `sunrise-combatlog`: PvP combat tagging with anti-log penalties and restrictions.

pub mod config;
pub mod engine;
pub mod placeholders;
pub mod sdk_plugin;
pub mod storage;

use std::sync::Arc;

use sunrise_plugin_sdk::admin_panel::PanelDescriptor;
use sunrise_plugin_sdk::folia::FoliaTaskId;
use sunrise_plugin_sdk::plugin::PluginMeta;
use sunrise_plugin_sdk::prelude::{Plugin, PluginContext, SdkResult};

pub struct CombatLogPlugin {
    meta: PluginMeta,
    service: Arc<CombatLogService>,
    tick_task: Option<FoliaTaskId>,
}

pub use config::{
    CONFIG_PATH, CombatLogConfig, CombatLogPenalty, CommandFilterMode,
    DEFAULT_TAG_DURATION_SECONDS, MAX_TAG_DURATION_SECONDS, ZoneConfig, ZoneKind, load_config,
    save_config,
};
pub use engine::{
    COMBATLOG_PREFIX, blocked_command, command_token, filtered_command, remaining_seconds,
};
pub type CombatTagService = CombatLogService;
pub type SunriseCombatLogPlugin = CombatLogPlugin;

pub use placeholders::{
    CombatLogExpansion, EXPANSION_IDENTIFIER, install_papi_expansion,
    resolve_combatlog_placeholder, unregister_papi_expansion,
};
pub use sdk_plugin::{
    ADMIN_PERMISSION, COMMAND_COMBATLOG, CombatLogOffense, CombatLogService, CombatLogStatus,
    CombatTag, CooldownKind, KillCredit, PLUGIN_NAME, plugin_meta, record_audit, register_commands,
    system_clock_millis,
};

impl CombatLogPlugin {
    #[must_use]
    pub fn new() -> Self {
        Self {
            meta: plugin_meta(),
            service: Arc::new(CombatLogService::new(CombatLogConfig::default())),
            tick_task: None,
        }
    }

    #[must_use]
    pub fn with_service(service: Arc<CombatLogService>) -> Self {
        Self {
            meta: plugin_meta(),
            service,
            tick_task: None,
        }
    }

    #[must_use]
    pub fn service(&self) -> Arc<CombatLogService> {
        Arc::clone(&self.service)
    }

    #[must_use]
    pub fn panel_descriptor(&self) -> PanelDescriptor {
        self.service.panel_descriptor()
    }

    pub(crate) fn set_tick_task(&mut self, task_id: Option<FoliaTaskId>) {
        self.tick_task = task_id;
    }

    pub(crate) fn take_tick_task(&mut self) -> Option<FoliaTaskId> {
        self.tick_task.take()
    }
}

impl Default for CombatLogPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for CombatLogPlugin {
    fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        sdk_plugin::enable_plugin(self, ctx)
    }

    fn on_disable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        sdk_plugin::disable_plugin(self, ctx)
    }
}
