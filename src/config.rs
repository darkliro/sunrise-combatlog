//! Persistent combat-log configuration loaded through the SDK `ConfigStore`.

use serde::{Deserialize, Serialize};
use sunrise_plugin_sdk::config::ConfigStore;
use sunrise_plugin_sdk::error::{SdkError, SdkResult};

pub const CONFIG_PATH: &str = "combatlog.toml";
pub const DEFAULT_TAG_DURATION_SECONDS: u64 = 15;
pub const MAX_TAG_DURATION_SECONDS: u64 = 300;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CombatLogPenalty {
    None,
    Kill,
    DropInventory,
    #[default]
    KillAndDrop,
}

impl CombatLogPenalty {
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "kill" => Some(Self::Kill),
            "drop_inventory" | "drop" | "drop_inventory_clear" => Some(Self::DropInventory),
            "kill_and_drop" | "kill_drop" => Some(Self::KillAndDrop),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Kill => "kill",
            Self::DropInventory => "drop_inventory",
            Self::KillAndDrop => "kill_and_drop",
        }
    }

    #[must_use]
    pub const fn kills(self) -> bool {
        matches!(self, Self::Kill | Self::KillAndDrop)
    }

    #[must_use]
    pub const fn drops_inventory(self) -> bool {
        matches!(self, Self::DropInventory | Self::KillAndDrop)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CombatLogConfig {
    pub tag_duration_seconds: u64,
    pub blocked_commands: Vec<String>,
    pub block_ender_pearls: bool,
    pub block_elytra: bool,
    pub penalty: CombatLogPenalty,
    #[serde(default)]
    pub disabled_worlds: Vec<String>,
}

impl Default for CombatLogConfig {
    fn default() -> Self {
        Self {
            tag_duration_seconds: DEFAULT_TAG_DURATION_SECONDS,
            blocked_commands: vec![
                "spawn".to_owned(),
                "home".to_owned(),
                "tp".to_owned(),
                "tpa".to_owned(),
                "tpahere".to_owned(),
                "warp".to_owned(),
                "back".to_owned(),
            ],
            block_ender_pearls: true,
            block_elytra: true,
            penalty: CombatLogPenalty::KillAndDrop,
            disabled_worlds: Vec::new(),
        }
    }
}

impl CombatLogConfig {
    /// Clamps the duration and normalizes blocked command tokens.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        if self.tag_duration_seconds == 0 {
            self.tag_duration_seconds = DEFAULT_TAG_DURATION_SECONDS;
        }
        self.tag_duration_seconds = self.tag_duration_seconds.min(MAX_TAG_DURATION_SECONDS);
        let mut commands: Vec<String> = self
            .blocked_commands
            .into_iter()
            .filter_map(|command| {
                let token = command
                    .trim()
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()?
                    .to_ascii_lowercase();
                if token.is_empty() { None } else { Some(token) }
            })
            .collect();
        commands.sort();
        commands.dedup();
        self.blocked_commands = commands;
        let mut worlds: Vec<String> = self
            .disabled_worlds
            .into_iter()
            .map(|world| world.trim().to_ascii_lowercase())
            .filter(|world| !world.is_empty())
            .collect();
        worlds.sort();
        worlds.dedup();
        self.disabled_worlds = worlds;
        self
    }

    #[must_use]
    pub fn world_disabled(&self, world: &str) -> bool {
        self.disabled_worlds
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(world.trim()))
    }
}

/// Loads `combatlog.toml` from the plugin-scoped store, returning defaults when absent.
pub fn load_config(store: &dyn ConfigStore) -> SdkResult<CombatLogConfig> {
    match store.load_raw(CONFIG_PATH)? {
        Some(raw) => toml::from_str::<CombatLogConfig>(&raw)
            .map(CombatLogConfig::normalized)
            .map_err(|err| SdkError::ConfigError(format!("invalid {CONFIG_PATH}: {err}"))),
        None => Ok(CombatLogConfig::default().normalized()),
    }
}

/// Serializes and stores the configuration atomically through `ConfigStore`.
pub fn save_config(store: &dyn ConfigStore, config: &CombatLogConfig) -> SdkResult<()> {
    let normalized = config.clone().normalized();
    let raw = toml::to_string(&normalized)
        .map_err(|err| SdkError::ConfigError(format!("failed to render {CONFIG_PATH}: {err}")))?;
    store.save_raw(CONFIG_PATH, &raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_plugin_sdk::config::MemoryConfigStore;

    #[test]
    fn defaults_are_normalized() {
        let config = CombatLogConfig::default().normalized();
        assert_eq!(config.tag_duration_seconds, 15);
        assert!(config.block_ender_pearls);
        assert!(config.block_elytra);
        assert_eq!(config.penalty, CombatLogPenalty::KillAndDrop);
        assert!(config.blocked_commands.contains(&"spawn".to_owned()));
        assert!(config.blocked_commands.contains(&"home".to_owned()));
    }

    #[test]
    fn normalize_clamps_and_dedups_resources() {
        let config = CombatLogConfig {
            tag_duration_seconds: 0,
            blocked_commands: vec![
                " /Spawn ".to_owned(),
                "spawn".to_owned(),
                "home extra".to_owned(),
                String::new(),
            ],
            ..CombatLogConfig::default()
        }
        .normalized();
        assert_eq!(config.tag_duration_seconds, DEFAULT_TAG_DURATION_SECONDS);
        assert_eq!(config.blocked_commands, vec!["home", "spawn"]);

        let huge = CombatLogConfig {
            tag_duration_seconds: 99_999,
            ..CombatLogConfig::default()
        }
        .normalized();
        assert_eq!(huge.tag_duration_seconds, MAX_TAG_DURATION_SECONDS);
    }

    #[test]
    fn penalty_parses_and_describes_actions() {
        assert_eq!(
            CombatLogPenalty::parse("kill"),
            Some(CombatLogPenalty::Kill)
        );
        assert_eq!(
            CombatLogPenalty::parse("DROP_INVENTORY"),
            Some(CombatLogPenalty::DropInventory)
        );
        assert_eq!(
            CombatLogPenalty::parse("kill_and_drop"),
            Some(CombatLogPenalty::KillAndDrop)
        );
        assert_eq!(CombatLogPenalty::parse("nope"), None);
        assert!(CombatLogPenalty::Kill.kills());
        assert!(!CombatLogPenalty::Kill.drops_inventory());
        assert!(CombatLogPenalty::DropInventory.drops_inventory());
        assert_eq!(CombatLogPenalty::KillAndDrop.as_str(), "kill_and_drop");
    }

    #[test]
    fn config_roundtrips_through_store() -> SdkResult<()> {
        let store = MemoryConfigStore::new();
        assert!(!store.exists(CONFIG_PATH));
        let config = CombatLogConfig {
            tag_duration_seconds: 20,
            blocked_commands: vec!["spawn".to_owned(), "home".to_owned()],
            block_ender_pearls: false,
            block_elytra: true,
            penalty: CombatLogPenalty::Kill,
            ..CombatLogConfig::default()
        };
        save_config(&store, &config)?;
        assert!(store.exists(CONFIG_PATH));
        let loaded = load_config(&store)?;
        assert_eq!(loaded, config.normalized());
        Ok(())
    }
}
