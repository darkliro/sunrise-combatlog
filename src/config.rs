//! Persistent combat-log configuration loaded through the SDK `ConfigStore`.

use serde::{Deserialize, Serialize};
use sunrise_plugin_sdk::config::ConfigStore;
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::spatial::Location;

pub const CONFIG_PATH: &str = "combatlog.toml";
pub const DEFAULT_TAG_DURATION_SECONDS: u64 = 15;
pub const MAX_TAG_DURATION_SECONDS: u64 = 300;
pub const MAX_COOLDOWN_SECONDS: u64 = 300;
pub const DEFAULT_ENDER_PEARL_COOLDOWN_SECONDS: u64 = 5;
pub const DEFAULT_ELYTRA_COOLDOWN_SECONDS: u64 = 10;
pub const DEFAULT_CHORUS_COOLDOWN_SECONDS: u64 = 5;
pub const DEFAULT_NEWBIE_PROTECTION_SECONDS: u64 = 3_600;
pub const MAX_NEWBIE_PROTECTION_SECONDS: u64 = 2_592_000;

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

/// How the command filter treats the configured command lists while tagged.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandFilterMode {
    /// Only `blocked_commands` are denied.
    #[default]
    Blacklist,
    /// Only `allowed_commands` are permitted; everything else is denied.
    Whitelist,
}

impl CommandFilterMode {
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "blacklist" | "block" | "deny" => Some(Self::Blacklist),
            "whitelist" | "allow" | "permit" => Some(Self::Whitelist),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Blacklist => "blacklist",
            Self::Whitelist => "whitelist",
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZoneKind {
    #[default]
    Safezone,
    CombatBarrier,
}

impl ZoneKind {
    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "safezone" | "safe_zone" | "safe-zone" => Some(Self::Safezone),
            "combat_barrier" | "barrier" | "combat-barrier" => Some(Self::CombatBarrier),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Safezone => "safezone",
            Self::CombatBarrier => "combat_barrier",
        }
    }
}

/// A configured cuboid zone inside one world.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZoneConfig {
    pub name: String,
    pub world: String,
    pub min_x: i32,
    pub min_y: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_y: i32,
    pub max_z: i32,
    #[serde(default)]
    pub kind: ZoneKind,
}

impl ZoneConfig {
    #[must_use]
    pub fn normalized(mut self) -> Option<Self> {
        let name = self.name.trim().to_ascii_lowercase();
        let world = self.world.trim().to_ascii_lowercase();
        if name.is_empty()
            || name.len() > 64
            || name.chars().any(char::is_control)
            || world.is_empty()
            || world.len() > 64
            || world.chars().any(char::is_control)
        {
            return None;
        }
        let (x1, x2) = (self.min_x.min(self.max_x), self.min_x.max(self.max_x));
        let (y1, y2) = (self.min_y.min(self.max_y), self.min_y.max(self.max_y));
        let (z1, z2) = (self.min_z.min(self.max_z), self.min_z.max(self.max_z));
        self.name = name;
        self.world = world;
        self.min_x = x1;
        self.max_x = x2;
        self.min_y = y1;
        self.max_y = y2;
        self.min_z = z1;
        self.max_z = z2;
        Some(self)
    }

    #[must_use]
    pub fn contains_location(&self, location: &Location) -> bool {
        location.world.as_str().eq_ignore_ascii_case(&self.world)
            && location.x >= f64::from(self.min_x)
            && location.x <= f64::from(self.max_x) + 1.0
            && location.y >= f64::from(self.min_y)
            && location.y <= f64::from(self.max_y) + 1.0
            && location.z >= f64::from(self.min_z)
            && location.z <= f64::from(self.max_z) + 1.0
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
    pub command_mode: CommandFilterMode,
    pub allowed_commands: Vec<String>,
    pub block_chorus: bool,
    pub ender_pearl_cooldown_seconds: u64,
    pub elytra_cooldown_seconds: u64,
    pub chorus_cooldown_seconds: u64,
    pub newbie_protection_enabled: bool,
    pub newbie_protection_seconds: u64,
    pub newbie_protection_block_damage: bool,
    pub block_safezone_entry: bool,
    pub block_combat_barrier_crossing: bool,
    pub safezones: Vec<ZoneConfig>,
    pub combat_barriers: Vec<ZoneConfig>,
    pub show_bossbar: bool,
    pub show_actionbar: bool,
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
            command_mode: CommandFilterMode::Blacklist,
            allowed_commands: vec![
                "msg".to_owned(),
                "r".to_owned(),
                "tell".to_owned(),
                "help".to_owned(),
                "combatlog".to_owned(),
            ],
            block_chorus: true,
            ender_pearl_cooldown_seconds: DEFAULT_ENDER_PEARL_COOLDOWN_SECONDS,
            elytra_cooldown_seconds: DEFAULT_ELYTRA_COOLDOWN_SECONDS,
            chorus_cooldown_seconds: DEFAULT_CHORUS_COOLDOWN_SECONDS,
            newbie_protection_enabled: true,
            newbie_protection_seconds: DEFAULT_NEWBIE_PROTECTION_SECONDS,
            newbie_protection_block_damage: true,
            block_safezone_entry: true,
            block_combat_barrier_crossing: true,
            safezones: Vec::new(),
            combat_barriers: Vec::new(),
            show_bossbar: true,
            show_actionbar: true,
        }
    }
}

fn normalize_command_tokens(commands: Vec<String>) -> Vec<String> {
    let mut commands: Vec<String> = commands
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
    commands
}

fn normalize_zones(zones: Vec<ZoneConfig>, kind: ZoneKind) -> Vec<ZoneConfig> {
    let mut zones: Vec<ZoneConfig> = zones
        .into_iter()
        .filter_map(|zone| {
            let mut zone = zone.normalized()?;
            zone.kind = kind;
            Some(zone)
        })
        .collect();
    zones.sort_by(|a, b| {
        (&a.world, &a.name, a.min_x, a.min_z, a.min_y)
            .cmp(&(&b.world, &b.name, b.min_x, b.min_z, b.min_y))
    });
    zones.dedup_by(|a, b| a.world == b.world && a.name == b.name);
    zones
}

impl CombatLogConfig {
    /// Clamps durations, normalizes command tokens and deduplicates zones.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        if self.tag_duration_seconds == 0 {
            self.tag_duration_seconds = DEFAULT_TAG_DURATION_SECONDS;
        }
        self.tag_duration_seconds = self.tag_duration_seconds.min(MAX_TAG_DURATION_SECONDS);
        self.blocked_commands = normalize_command_tokens(self.blocked_commands);
        self.allowed_commands = normalize_command_tokens(self.allowed_commands);
        self.ender_pearl_cooldown_seconds =
            self.ender_pearl_cooldown_seconds.min(MAX_COOLDOWN_SECONDS);
        self.elytra_cooldown_seconds = self.elytra_cooldown_seconds.min(MAX_COOLDOWN_SECONDS);
        self.chorus_cooldown_seconds = self.chorus_cooldown_seconds.min(MAX_COOLDOWN_SECONDS);
        if self.newbie_protection_seconds == 0 {
            self.newbie_protection_seconds = DEFAULT_NEWBIE_PROTECTION_SECONDS;
        }
        self.newbie_protection_seconds = self
            .newbie_protection_seconds
            .min(MAX_NEWBIE_PROTECTION_SECONDS);
        let mut worlds: Vec<String> = self
            .disabled_worlds
            .into_iter()
            .map(|world| world.trim().to_ascii_lowercase())
            .filter(|world| !world.is_empty())
            .collect();
        worlds.sort();
        worlds.dedup();
        self.disabled_worlds = worlds;
        self.safezones = normalize_zones(self.safezones, ZoneKind::Safezone);
        self.combat_barriers = normalize_zones(self.combat_barriers, ZoneKind::CombatBarrier);
        self
    }

    #[must_use]
    pub fn world_disabled(&self, world: &str) -> bool {
        self.disabled_worlds
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(world.trim()))
    }

    #[must_use]
    pub fn cooldown_seconds(&self, kind: crate::sdk_plugin::CooldownKind) -> u64 {
        match kind {
            crate::sdk_plugin::CooldownKind::EnderPearl => self.ender_pearl_cooldown_seconds,
            crate::sdk_plugin::CooldownKind::Elytra => self.elytra_cooldown_seconds,
            crate::sdk_plugin::CooldownKind::ChorusFruit => self.chorus_cooldown_seconds,
        }
    }

    /// Returns the zone that forbids moving `from -> to` while tagged, if any.
    #[must_use]
    pub fn blocking_zone(&self, from: &Location, to: &Location) -> Option<&ZoneConfig> {
        if self.block_safezone_entry {
            for zone in &self.safezones {
                if !zone.contains_location(from) && zone.contains_location(to) {
                    return Some(zone);
                }
            }
        }
        if self.block_combat_barrier_crossing {
            for zone in &self.combat_barriers {
                let from_inside = zone.contains_location(from);
                let to_inside = zone.contains_location(to);
                if from_inside != to_inside {
                    return Some(zone);
                }
            }
        }
        None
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
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use sunrise_plugin_sdk::config::MemoryConfigStore;
    use sunrise_plugin_sdk::identity::WorldId;

    #[test]
    fn defaults_are_normalized() {
        let config = CombatLogConfig::default().normalized();
        assert_eq!(config.tag_duration_seconds, 15);
        assert!(config.block_ender_pearls);
        assert!(config.block_elytra);
        assert!(config.block_chorus);
        assert_eq!(config.penalty, CombatLogPenalty::KillAndDrop);
        assert!(config.blocked_commands.contains(&"spawn".to_owned()));
        assert!(config.blocked_commands.contains(&"home".to_owned()));
        assert_eq!(config.command_mode, CommandFilterMode::Blacklist);
        assert!(config.allowed_commands.contains(&"msg".to_owned()));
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
            ender_pearl_cooldown_seconds: 99_999,
            ..CombatLogConfig::default()
        }
        .normalized();
        assert_eq!(huge.tag_duration_seconds, MAX_TAG_DURATION_SECONDS);
        assert_eq!(huge.ender_pearl_cooldown_seconds, MAX_COOLDOWN_SECONDS);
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
    fn command_mode_and_zone_normalization() {
        assert_eq!(
            CommandFilterMode::parse("WHITELIST"),
            Some(CommandFilterMode::Whitelist)
        );
        assert_eq!(CommandFilterMode::parse("nope"), None);
        assert_eq!(
            ZoneKind::parse("combat-barrier"),
            Some(ZoneKind::CombatBarrier)
        );
        let config = CombatLogConfig {
            allowed_commands: vec![" /MSG ".to_owned(), "msg".to_owned(), "".to_owned()],
            safezones: vec![
                ZoneConfig {
                    name: " Spawn ".to_owned(),
                    world: " Overworld ".to_owned(),
                    min_x: 10,
                    min_y: 20,
                    min_z: 30,
                    max_x: -10,
                    max_y: 0,
                    max_z: -30,
                    kind: ZoneKind::CombatBarrier,
                },
                ZoneConfig {
                    name: "".to_owned(),
                    world: "overworld".to_owned(),
                    min_x: 0,
                    min_y: 0,
                    min_z: 0,
                    max_x: 1,
                    max_y: 1,
                    max_z: 1,
                    kind: ZoneKind::Safezone,
                },
            ],
            ..CombatLogConfig::default()
        }
        .normalized();
        assert_eq!(config.allowed_commands, vec!["msg"]);
        assert_eq!(config.safezones.len(), 1);
        let zone = &config.safezones[0];
        assert_eq!(zone.name, "spawn");
        assert_eq!(zone.world, "overworld");
        assert_eq!(zone.kind, ZoneKind::Safezone);
        assert_eq!((zone.min_x, zone.max_x), (-10, 10));
        assert_eq!((zone.min_y, zone.max_y), (0, 20));
        assert_eq!((zone.min_z, zone.max_z), (-30, 30));

        let inside = Location::at(WorldId::new("overworld").expect("world"), 0.0, 1.0, 0.0);
        let outside = Location::at(WorldId::new("overworld").expect("world"), 99.0, 1.0, 0.0);
        assert!(config.blocking_zone(&outside, &inside).is_some());
        assert!(config.blocking_zone(&inside, &outside).is_none());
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
