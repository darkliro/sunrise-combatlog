//! Sunrise SDK binding: combat events, display bars, audit records, commands and admin panel.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sunrise_plugin_sdk::admin_panel::{PanelDescriptor, PanelWidget};
use sunrise_plugin_sdk::brigadier::ArgumentType;
use sunrise_plugin_sdk::command::{ArgSpec, CommandContext, CommandSpec};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::config::{ConfigStore, ScopedConfigStore};
use sunrise_plugin_sdk::display::{BossBarHandle, DisplayHost, DisplayOwner};
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::event::{Cancellable, EventPriority};
use sunrise_plugin_sdk::events::ActionSource;
use sunrise_plugin_sdk::events::combat::{CriticalHitEvent, KnockbackEvent, SweepAttackEvent};
use sunrise_plugin_sdk::events::entity::EntityDamageByEntityEvent;
use sunrise_plugin_sdk::events::player::{
    PlayerCommandPreprocessEvent, PlayerDeathEvent, PlayerJoinEvent, PlayerMoveEvent,
    PlayerQuitEvent, PlayerTeleportEvent, PlayerToggleFlightEvent, TeleportCause,
};
use sunrise_plugin_sdk::feedback::{BossBar, BossBarColor, BossBarStyle};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::ops::{AuditRecord, AuditSink};
use sunrise_plugin_sdk::plugin::{ApiVersion, CommandResult, PluginMeta};
use sunrise_plugin_sdk::prelude::{MessageSink, PluginContext, ServerContext};

use crate::CombatLogPlugin;
use crate::config::{CombatLogConfig, CombatLogPenalty, load_config, save_config};
use crate::engine::{COMBATLOG_PREFIX, filtered_command, penalty_label, remaining_seconds};
use crate::storage::{atomic_write, confined_read_path, confined_write_path};

pub const PLUGIN_NAME: &str = "sunrise-combatlog";
pub const COMMAND_COMBATLOG: &str = "combatlog";
pub const ADMIN_PERMISSION: &str = "sunrise.combatlog.admin";
pub const BYPASS_PERMISSION: &str = "sunrise.combatlog.bypass";
const MAX_RECENT_ENTRIES: usize = 20;
const HISTORY_FILE: &str = "combatlog-history.json";
const HISTORY_VERSION: u32 = 1;
const HISTORY_LIMIT: usize = 200;
const NEWBIE_LIMIT: usize = 2_000;
const ZONE_NOTICE_INTERVAL_MS: u64 = 1_000;
const TICKS_PER_SECOND: u64 = 20;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum CooldownKind {
    EnderPearl,
    Elytra,
    ChorusFruit,
}

impl CooldownKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EnderPearl => "ender_pearl",
            Self::Elytra => "elytra",
            Self::ChorusFruit => "chorus_fruit",
        }
    }
}

#[must_use]
pub fn plugin_meta() -> PluginMeta {
    PluginMeta::new(PLUGIN_NAME, env!("CARGO_PKG_VERSION")).with_api_version(ApiVersion::new(8, 0))
}

/// Wall-clock milliseconds used by the default service clock.
#[must_use]
pub fn system_clock_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CombatTag {
    pub player: PlayerId,
    pub player_name: String,
    pub opponent: PlayerId,
    pub opponent_name: String,
    pub expires_at_ms: u64,
}

impl CombatTag {
    #[must_use]
    pub fn remaining_ms(&self, now_ms: u64) -> u64 {
        self.expires_at_ms.saturating_sub(now_ms)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CombatLogOffense {
    pub player: PlayerId,
    pub player_name: String,
    pub opponent: PlayerId,
    pub opponent_name: String,
    pub occurred_at_ms: u64,
    pub penalty: CombatLogPenalty,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KillCredit {
    pub killer: PlayerId,
    pub killer_name: String,
    pub victim: PlayerId,
    pub victim_name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct StoredOffense {
    player: u128,
    player_name: String,
    opponent: u128,
    opponent_name: String,
    occurred_at_ms: u64,
    penalty: CombatLogPenalty,
}

impl From<&CombatLogOffense> for StoredOffense {
    fn from(offense: &CombatLogOffense) -> Self {
        Self {
            player: offense.player.as_u128(),
            player_name: offense.player_name.clone(),
            opponent: offense.opponent.as_u128(),
            opponent_name: offense.opponent_name.clone(),
            occurred_at_ms: offense.occurred_at_ms,
            penalty: offense.penalty,
        }
    }
}

impl From<&StoredOffense> for CombatLogOffense {
    fn from(stored: &StoredOffense) -> Self {
        Self {
            player: PlayerId::new(stored.player),
            player_name: stored.player_name.clone(),
            opponent: PlayerId::new(stored.opponent),
            opponent_name: stored.opponent_name.clone(),
            occurred_at_ms: stored.occurred_at_ms,
            penalty: stored.penalty,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct StoredNewbie {
    player: u128,
    name: String,
    first_seen_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StoredHistory {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    recent_offenses: Vec<StoredOffense>,
    #[serde(default)]
    recent_actions: Vec<String>,
    #[serde(default)]
    offenses_total: u64,
    #[serde(default)]
    kills_total: u64,
    #[serde(default)]
    tags_total: u64,
    #[serde(default)]
    blocked_actions_total: u64,
    #[serde(default)]
    newbies: Vec<StoredNewbie>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CombatLogStatus {
    pub config: CombatLogConfig,
    pub tagged: Vec<CombatTag>,
    pub recent_offenses: Vec<CombatLogOffense>,
    pub offenses_total: u64,
    pub kills_total: u64,
    pub tags_total: u64,
    pub blocked_actions_total: u64,
    pub recent_actions: Vec<String>,
}

struct NewbieRecord {
    name: String,
    first_seen_ms: u64,
}

struct ServiceState {
    config: CombatLogConfig,
    tags: HashMap<PlayerId, CombatTag>,
    recent_offenses: VecDeque<CombatLogOffense>,
    recent_actions: VecDeque<String>,
    offenses_total: u64,
    kills_total: u64,
    tags_total: u64,
    blocked_actions_total: u64,
    revision: u64,
    boss_bars: HashMap<PlayerId, BossBarHandle>,
    cooldowns: HashMap<(PlayerId, CooldownKind), u64>,
    newbies: HashMap<PlayerId, NewbieRecord>,
    last_zone_notice_ms: HashMap<PlayerId, u64>,
}

/// Thread-safe combat-log service exported through `ServiceRegistry`.
pub struct CombatLogService {
    inner: Mutex<ServiceState>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    display_owner: Mutex<Option<DisplayOwner>>,
    data_dir: Mutex<Option<PathBuf>>,
    write_lock: Arc<Mutex<()>>,
}

impl CombatLogService {
    #[must_use]
    pub fn new(config: CombatLogConfig) -> Self {
        Self::with_clock(config, Arc::new(system_clock_millis))
    }

    #[must_use]
    pub fn with_clock(config: CombatLogConfig, clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Self {
            inner: Mutex::new(ServiceState {
                config: config.normalized(),
                tags: HashMap::new(),
                recent_offenses: VecDeque::new(),
                recent_actions: VecDeque::new(),
                offenses_total: 0,
                kills_total: 0,
                tags_total: 0,
                blocked_actions_total: 0,
                revision: 0,
                boss_bars: HashMap::new(),
                cooldowns: HashMap::new(),
                newbies: HashMap::new(),
                last_zone_notice_ms: HashMap::new(),
            }),
            clock,
            display_owner: Mutex::new(None),
            data_dir: Mutex::new(None),
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, ServiceState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    pub fn set_display_owner(&self, owner: Option<DisplayOwner>) {
        *self
            .display_owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = owner;
    }

    #[must_use]
    pub fn display_owner(&self) -> Option<DisplayOwner> {
        self.display_owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn boss_bar_handle(&self, player: PlayerId) -> Option<BossBarHandle> {
        self.lock_state().boss_bars.get(&player).copied()
    }

    pub fn set_boss_bar_handle(&self, player: PlayerId, handle: Option<BossBarHandle>) {
        let mut state = self.lock_state();
        if let Some(handle) = handle {
            state.boss_bars.insert(player, handle);
        } else {
            state.boss_bars.remove(&player);
        }
    }

    pub fn take_boss_bar_handle(&self, player: PlayerId) -> Option<BossBarHandle> {
        self.lock_state().boss_bars.remove(&player)
    }

    #[must_use]
    pub fn config(&self) -> CombatLogConfig {
        self.lock_state().config.clone()
    }

    pub fn replace_config(&self, config: CombatLogConfig) {
        let mut state = self.lock_state();
        state.config = config.normalized();
        state.revision = state.revision.saturating_add(1);
    }

    pub fn reload(&self, store: &dyn ConfigStore) -> SdkResult<CombatLogConfig> {
        let config = load_config(store)?;
        self.replace_config(config.clone());
        Ok(config)
    }

    pub fn persist(&self, store: &dyn ConfigStore) -> SdkResult<()> {
        let config = self.config();
        save_config(store, &config)
    }

    /// Sets the confined plugin data directory used to persist combat-log history.
    pub fn set_data_dir(&self, dir: PathBuf) {
        *self.data_dir.lock().unwrap_or_else(PoisonError::into_inner) = Some(dir);
    }

    fn history_snapshot(&self) -> Option<(PathBuf, StoredHistory)> {
        let dir = self
            .data_dir
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        let state = self.lock_state();
        let history = StoredHistory {
            version: HISTORY_VERSION,
            recent_offenses: state
                .recent_offenses
                .iter()
                .map(StoredOffense::from)
                .collect(),
            recent_actions: state.recent_actions.iter().cloned().collect(),
            offenses_total: state.offenses_total,
            kills_total: state.kills_total,
            tags_total: state.tags_total,
            blocked_actions_total: state.blocked_actions_total,
            newbies: state
                .newbies
                .iter()
                .map(|(player, record)| StoredNewbie {
                    player: player.as_u128(),
                    name: record.name.clone(),
                    first_seen_ms: record.first_seen_ms,
                })
                .collect(),
        };
        Some((dir, history))
    }

    /// Restores persisted history and rule counters after a crash or restart.
    pub fn load_history(&self) -> Result<bool, String> {
        let Some(dir) = self
            .data_dir
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        else {
            return Ok(false);
        };
        let path = confined_read_path(&dir, Path::new(HISTORY_FILE))
            .map_err(|err| format!("resolve {HISTORY_FILE}: {err}"))?;
        if !path.exists() {
            return Ok(false);
        }
        let bytes =
            std::fs::read(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
        let stored: StoredHistory =
            serde_json::from_slice(&bytes).map_err(|err| format!("parse {HISTORY_FILE}: {err}"))?;
        if stored.version != HISTORY_VERSION {
            return Err(format!(
                "unsupported {HISTORY_FILE} version {} (expected {HISTORY_VERSION})",
                stored.version
            ));
        }
        let mut state = self.lock_state();
        state.recent_offenses = stored
            .recent_offenses
            .iter()
            .rev()
            .take(HISTORY_LIMIT)
            .rev()
            .map(CombatLogOffense::from)
            .collect();
        state.recent_actions = stored
            .recent_actions
            .into_iter()
            .rev()
            .take(MAX_RECENT_ENTRIES)
            .rev()
            .collect();
        state.offenses_total = stored.offenses_total;
        state.kills_total = stored.kills_total;
        state.tags_total = stored.tags_total;
        state.blocked_actions_total = stored.blocked_actions_total;
        state.newbies = stored
            .newbies
            .into_iter()
            .rev()
            .take(NEWBIE_LIMIT)
            .map(|record| {
                (
                    PlayerId::new(record.player),
                    NewbieRecord {
                        name: record.name,
                        first_seen_ms: record.first_seen_ms,
                    },
                )
            })
            .collect();
        state.revision = state.revision.saturating_add(1);
        Ok(true)
    }

    /// Writes history atomically; callers never hold the state mutex across this I/O.
    pub fn persist_history(&self) -> Result<(), String> {
        let Some((dir, history)) = self.history_snapshot() else {
            return Ok(());
        };
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        write_history(&dir, &history)
    }

    /// Persists history off-thread so event and tick handlers never perform blocking I/O.
    pub fn persist_history_async(&self) {
        let Some((dir, history)) = self.history_snapshot() else {
            return;
        };
        let write_lock = Arc::clone(&self.write_lock);
        std::thread::spawn(move || {
            let _guard = write_lock.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = write_history(&dir, &history);
        });
    }

    fn prune_expired(state: &mut ServiceState, now: u64) -> Vec<CombatTag> {
        let expired: Vec<CombatTag> = state
            .tags
            .values()
            .filter(|tag| tag.expires_at_ms <= now)
            .cloned()
            .collect();
        for tag in &expired {
            state.tags.remove(&tag.player);
        }
        if !expired.is_empty() {
            state.revision = state.revision.saturating_add(1);
        }
        expired
    }

    fn push_action(state: &mut ServiceState, line: String) {
        if state.recent_actions.len() >= MAX_RECENT_ENTRIES {
            state.recent_actions.pop_front();
        }
        state.recent_actions.push_back(line);
    }

    /// Tags both PvP participants and refreshes any existing tags.
    pub fn tag_pair(
        &self,
        attacker: PlayerId,
        attacker_name: &str,
        victim: PlayerId,
        victim_name: &str,
    ) {
        if attacker == victim {
            return;
        }
        let now = self.now();
        let mut state = self.lock_state();
        let duration_seconds = state.config.tag_duration_seconds;
        let duration_ms = duration_seconds.saturating_mul(1_000);
        let expires_at_ms = now.saturating_add(duration_ms);
        let attacker_existing = state.tags.contains_key(&attacker);
        let victim_existing = state.tags.contains_key(&victim);
        state.tags.insert(
            attacker,
            CombatTag {
                player: attacker,
                player_name: attacker_name.to_owned(),
                opponent: victim,
                opponent_name: victim_name.to_owned(),
                expires_at_ms,
            },
        );
        state.tags.insert(
            victim,
            CombatTag {
                player: victim,
                player_name: victim_name.to_owned(),
                opponent: attacker,
                opponent_name: attacker_name.to_owned(),
                expires_at_ms,
            },
        );
        if !attacker_existing {
            state.tags_total = state.tags_total.saturating_add(1);
        }
        if !victim_existing {
            state.tags_total = state.tags_total.saturating_add(1);
        }
        state.revision = state.revision.saturating_add(1);
        Self::push_action(
            &mut state,
            format!("{attacker_name} and {victim_name} are combat-tagged ({duration_seconds}s)"),
        );
    }

    #[must_use]
    pub fn is_tagged(&self, player: PlayerId) -> bool {
        let now = self.now();
        let state = self.lock_state();
        state
            .tags
            .get(&player)
            .is_some_and(|tag| tag.expires_at_ms > now)
    }

    #[must_use]
    pub fn remaining_ms(&self, player: PlayerId) -> Option<u64> {
        let now = self.now();
        let state = self.lock_state();
        state
            .tags
            .get(&player)
            .filter(|tag| tag.expires_at_ms > now)
            .map(|tag| tag.remaining_ms(now))
    }

    /// Removes stale tags and returns `(expired, active)` snapshots.
    pub fn tick(&self) -> (Vec<CombatTag>, Vec<CombatTag>) {
        let now = self.now();
        let mut state = self.lock_state();
        let expired = Self::prune_expired(&mut state, now);
        let active = Self::active_tags_from(&state, now);
        (expired, active)
    }

    fn active_tags_from(state: &ServiceState, now: u64) -> Vec<CombatTag> {
        let mut tags: Vec<CombatTag> = state
            .tags
            .values()
            .filter(|tag| tag.expires_at_ms > now)
            .cloned()
            .collect();
        tags.sort_by_key(|tag| (tag.player.as_u128(), tag.expires_at_ms));
        tags
    }

    #[must_use]
    pub fn active_tags(&self) -> Vec<CombatTag> {
        let now = self.now();
        let mut state = self.lock_state();
        Self::prune_expired(&mut state, now);
        Self::active_tags_from(&state, now)
    }

    #[must_use]
    pub fn status(&self) -> CombatLogStatus {
        let now = self.now();
        let mut state = self.lock_state();
        Self::prune_expired(&mut state, now);
        CombatLogStatus {
            config: state.config.clone(),
            tagged: Self::active_tags_from(&state, now),
            recent_offenses: state.recent_offenses.iter().cloned().collect(),
            offenses_total: state.offenses_total,
            kills_total: state.kills_total,
            tags_total: state.tags_total,
            blocked_actions_total: state.blocked_actions_total,
            recent_actions: state.recent_actions.iter().cloned().collect(),
        }
    }

    /// Checks a command line against the configured blacklist or whitelist while tagged.
    pub fn check_blocked_command(&self, player: PlayerId, message: &str) -> Option<String> {
        let now = self.now();
        let mut state = self.lock_state();
        Self::prune_expired(&mut state, now);
        let tag = state.tags.get(&player)?.clone();
        if tag.expires_at_ms <= now {
            return None;
        }
        let command = filtered_command(
            state.config.command_mode,
            &state.config.blocked_commands,
            &state.config.allowed_commands,
            message,
        )?;
        let seconds = remaining_seconds(tag.remaining_ms(now));
        state.blocked_actions_total = state.blocked_actions_total.saturating_add(1);
        state.revision = state.revision.saturating_add(1);
        let line = format!("blocked /{command} for {}", tag.player_name);
        Self::push_action(&mut state, line);
        Some(format!(
            "{COMBATLOG_PREFIX} You cannot use /{command} while combat-tagged ({seconds}s remaining)."
        ))
    }

    /// Records a blocked pearl or elytra action while tagged.
    pub fn note_blocked(&self, player: PlayerId, restriction: &str) {
        let now = self.now();
        let mut state = self.lock_state();
        Self::prune_expired(&mut state, now);
        let Some(tag) = state
            .tags
            .get(&player)
            .filter(|tag| tag.expires_at_ms > now)
            .cloned()
        else {
            return;
        };
        state.blocked_actions_total = state.blocked_actions_total.saturating_add(1);
        state.revision = state.revision.saturating_add(1);
        let line = format!("blocked {restriction} for {}", tag.player_name);
        Self::push_action(&mut state, line);
    }

    /// Records a blocked action even when the player is not combat-tagged.
    pub fn note_blocked_action(&self, player: PlayerId, restriction: &str) {
        let name = name_of_player_id(player);
        let mut state = self.lock_state();
        state.blocked_actions_total = state.blocked_actions_total.saturating_add(1);
        state.revision = state.revision.saturating_add(1);
        let line = format!("blocked {restriction} for {name}");
        Self::push_action(&mut state, line);
    }

    /// Returns remaining cooldown milliseconds for `kind`, if currently cooling down.
    #[must_use]
    pub fn cooldown_remaining_ms(&self, player: PlayerId, kind: CooldownKind) -> Option<u64> {
        let now = self.now();
        let mut state = self.lock_state();
        let expires = state.cooldowns.get(&(player, kind)).copied();
        match expires {
            Some(expires) if expires > now => Some(expires - now),
            Some(_) => {
                state.cooldowns.remove(&(player, kind));
                None
            }
            None => None,
        }
    }

    /// Starts the configured cooldown for `kind` on `player`.
    pub fn start_cooldown(&self, player: PlayerId, kind: CooldownKind) {
        let config = self.config();
        let seconds = config.cooldown_seconds(kind);
        if seconds == 0 {
            return;
        }
        let now = self.now();
        let mut state = self.lock_state();
        state.cooldowns.insert(
            (player, kind),
            now.saturating_add(seconds.saturating_mul(1_000)),
        );
    }

    /// Records a blocked zone transition and returns a throttled notice message.
    pub fn note_zone_blocked(
        &self,
        player: PlayerId,
        zone_name: &str,
        kind: crate::config::ZoneKind,
    ) -> Option<String> {
        let now = self.now();
        let mut state = self.lock_state();
        Self::prune_expired(&mut state, now);
        let tag = state
            .tags
            .get(&player)
            .filter(|tag| tag.expires_at_ms > now)
            .cloned()?;
        state.blocked_actions_total = state.blocked_actions_total.saturating_add(1);
        state.revision = state.revision.saturating_add(1);
        let line = format!(
            "blocked {} entry for {} ({zone_name})",
            kind.as_str(),
            tag.player_name
        );
        Self::push_action(&mut state, line);
        let last = state.last_zone_notice_ms.get(&player).copied();
        if last.is_some_and(|last| now.saturating_sub(last) < ZONE_NOTICE_INTERVAL_MS) {
            return None;
        }
        state.last_zone_notice_ms.insert(player, now);
        Some(format!(
            "{COMBATLOG_PREFIX} You cannot enter {} '{zone_name}' while combat-tagged ({}s remaining).",
            kind.as_str(),
            remaining_seconds(tag.remaining_ms(now))
        ))
    }

    /// Records a player's first join for newbie protection and returns whether they are protected.
    pub fn register_join(&self, player: PlayerId, name: &str) -> bool {
        let now = self.now();
        let inserted = {
            let mut state = self.lock_state();
            if state.newbies.contains_key(&player) {
                false
            } else {
                if state.newbies.len() >= NEWBIE_LIMIT
                    && let Some(oldest) = state
                        .newbies
                        .iter()
                        .min_by_key(|(_, record)| record.first_seen_ms)
                        .map(|(id, _)| *id)
                {
                    state.newbies.remove(&oldest);
                }
                state.newbies.insert(
                    player,
                    NewbieRecord {
                        name: name.to_owned(),
                        first_seen_ms: now,
                    },
                );
                state.revision = state.revision.saturating_add(1);
                true
            }
        };
        if inserted {
            self.persist_history_async();
        }
        self.is_newbie_protected(player)
    }

    #[must_use]
    pub fn is_newbie_protected(&self, player: PlayerId) -> bool {
        let config = self.config();
        if !config.newbie_protection_enabled {
            return false;
        }
        let now = self.now();
        let state = self.lock_state();
        let Some(record) = state.newbies.get(&player) else {
            return false;
        };
        let duration_ms = config.newbie_protection_seconds.saturating_mul(1_000);
        now.saturating_sub(record.first_seen_ms) < duration_ms
    }

    #[must_use]
    pub fn newbie_remaining_ms(&self, player: PlayerId) -> Option<u64> {
        let config = self.config();
        if !config.newbie_protection_enabled {
            return None;
        }
        let now = self.now();
        let state = self.lock_state();
        let record = state.newbies.get(&player)?;
        let duration_ms = config.newbie_protection_seconds.saturating_mul(1_000);
        let elapsed = now.saturating_sub(record.first_seen_ms);
        (elapsed < duration_ms).then_some(duration_ms - elapsed)
    }

    /// Drops transient per-player maps when a player quits.
    pub fn forget_player(&self, player: PlayerId) {
        let mut state = self.lock_state();
        state.last_zone_notice_ms.remove(&player);
        state.cooldowns.retain(|(id, _), _| *id != player);
    }

    /// Clears newbie protection for one player (admin/testing hook).
    pub fn clear_newbie(&self, player: PlayerId) -> bool {
        let removed = {
            let mut state = self.lock_state();
            let removed = state.newbies.remove(&player).is_some();
            if removed {
                state.revision = state.revision.saturating_add(1);
            }
            removed
        };
        if removed {
            self.persist_history_async();
        }
        removed
    }

    /// Clears one player's tag, returning their display name and audit record.
    pub fn untag(&self, player: PlayerId, actor: &str) -> Option<(String, AuditRecord)> {
        let now = self.now();
        let mut state = self.lock_state();
        Self::prune_expired(&mut state, now);
        let tag = state.tags.remove(&player)?;
        state.revision = state.revision.saturating_add(1);
        let line = format!("{} untagged by {actor}", tag.player_name);
        Self::push_action(&mut state, line);
        let record = AuditRecord::new(PLUGIN_NAME, actor, "untag")
            .with_timestamp_millis(now)
            .with_target(tag.player.to_string())
            .with_detail(format!("player={}", tag.player_name))
            .with_success(true);
        drop(state);
        self.persist_history_async();
        Some((tag.player_name, record))
    }

    /// Handles a tagged player disconnecting and records the combat-log offense.
    pub fn record_combat_log(&self, player: PlayerId) -> Option<(CombatLogOffense, AuditRecord)> {
        let now = self.now();
        let mut state = self.lock_state();
        Self::prune_expired(&mut state, now);
        let tag = state.tags.remove(&player)?;
        let penalty = state.config.penalty;
        let offense = CombatLogOffense {
            player: tag.player,
            player_name: tag.player_name.clone(),
            opponent: tag.opponent,
            opponent_name: tag.opponent_name.clone(),
            occurred_at_ms: now,
            penalty,
        };
        if state.recent_offenses.len() >= MAX_RECENT_ENTRIES {
            state.recent_offenses.pop_front();
        }
        state.recent_offenses.push_back(offense.clone());
        state.offenses_total = state.offenses_total.saturating_add(1);
        state.revision = state.revision.saturating_add(1);
        let line = format!(
            "{} combat-logged against {} (penalty: {})",
            tag.player_name,
            tag.opponent_name,
            penalty_label(penalty)
        );
        Self::push_action(&mut state, line);
        let record = AuditRecord::new(PLUGIN_NAME, tag.player_name.clone(), "combat_log")
            .with_timestamp_millis(now)
            .with_target(tag.player.to_string())
            .with_detail(format!(
                "opponent={};penalty={}",
                tag.opponent_name,
                penalty_label(penalty)
            ))
            .with_success(true);
        drop(state);
        self.persist_history_async();
        Some((offense, record))
    }

    /// Credits the opponent when a tagged player dies and records the kill.
    pub fn record_kill_credit(&self, victim: PlayerId) -> Option<(KillCredit, AuditRecord)> {
        let now = self.now();
        let mut state = self.lock_state();
        Self::prune_expired(&mut state, now);
        let tag = state.tags.remove(&victim)?;
        state.kills_total = state.kills_total.saturating_add(1);
        state.revision = state.revision.saturating_add(1);
        let credit = KillCredit {
            killer: tag.opponent,
            killer_name: tag.opponent_name.clone(),
            victim: tag.player,
            victim_name: tag.player_name.clone(),
        };
        let line = format!(
            "{} defeated {} and earned the kill",
            credit.killer_name, credit.victim_name
        );
        Self::push_action(&mut state, line);
        let record = AuditRecord::new(PLUGIN_NAME, &tag.opponent_name, "kill_credit")
            .with_timestamp_millis(now)
            .with_target(tag.player.to_string())
            .with_detail(format!("victim={}", tag.player_name))
            .with_success(true);
        drop(state);
        self.persist_history_async();
        Some((credit, record))
    }

    /// Builds the admin-console panel showing tags, offenses and active restrictions.
    #[must_use]
    pub fn panel_descriptor(&self) -> PanelDescriptor {
        let now = self.now();
        let mut state = self.lock_state();
        Self::prune_expired(&mut state, now);
        let tagged = Self::active_tags_from(&state, now);
        let offenses: Vec<CombatLogOffense> = state.recent_offenses.iter().cloned().collect();
        let actions: Vec<String> = state.recent_actions.iter().cloned().collect();

        let tag_rows: Vec<Vec<String>> = tagged
            .iter()
            .map(|tag| {
                vec![
                    tag.player_name.clone(),
                    tag.opponent_name.clone(),
                    remaining_seconds(tag.remaining_ms(now)).to_string(),
                ]
            })
            .collect();
        let offense_rows: Vec<Vec<String>> = offenses
            .iter()
            .map(|offense| {
                vec![
                    offense.player_name.clone(),
                    offense.opponent_name.clone(),
                    offense.occurred_at_ms.to_string(),
                    penalty_label(offense.penalty).to_owned(),
                ]
            })
            .collect();
        let config = state.config.clone();
        let restriction_rows = vec![
            vec![
                "blocked_commands".to_owned(),
                config.blocked_commands.join(","),
            ],
            vec![
                "block_ender_pearls".to_owned(),
                config.block_ender_pearls.to_string(),
            ],
            vec!["block_elytra".to_owned(), config.block_elytra.to_string()],
            vec![
                "penalty".to_owned(),
                penalty_label(config.penalty).to_owned(),
            ],
            vec![
                "tag_duration_seconds".to_owned(),
                config.tag_duration_seconds.to_string(),
            ],
            vec![
                "disabled_worlds".to_owned(),
                if config.disabled_worlds.is_empty() {
                    "-".to_owned()
                } else {
                    config.disabled_worlds.join(",")
                },
            ],
            vec![
                "command_mode".to_owned(),
                config.command_mode.as_str().to_owned(),
            ],
            vec![
                "allowed_commands".to_owned(),
                config.allowed_commands.join(","),
            ],
            vec!["block_chorus".to_owned(), config.block_chorus.to_string()],
            vec![
                "newbie_protection_seconds".to_owned(),
                config.newbie_protection_seconds.to_string(),
            ],
            vec!["safezones".to_owned(), config.safezones.len().to_string()],
            vec![
                "combat_barriers".to_owned(),
                config.combat_barriers.len().to_string(),
            ],
        ];

        PanelDescriptor::new(PLUGIN_NAME, Component::text("Sunrise CombatLog"))
            .with_revision(state.revision)
            .with_widget(PanelWidget::metric("tagged_players", tagged.len() as f64))
            .with_widget(PanelWidget::metric(
                "combat_log_offenses",
                state.offenses_total as f64,
            ))
            .with_widget(PanelWidget::metric(
                "kill_credits",
                state.kills_total as f64,
            ))
            .with_widget(PanelWidget::metric(
                "blocked_actions",
                state.blocked_actions_total as f64,
            ))
            .with_widget(PanelWidget::Table {
                columns: vec![
                    "Player".to_owned(),
                    "Opponent".to_owned(),
                    "Remaining (s)".to_owned(),
                ],
                rows: tag_rows,
            })
            .with_widget(PanelWidget::Table {
                columns: vec![
                    "Player".to_owned(),
                    "Opponent".to_owned(),
                    "Occurred (ms)".to_owned(),
                    "Penalty".to_owned(),
                ],
                rows: offense_rows,
            })
            .with_widget(PanelWidget::Table {
                columns: vec!["Restriction".to_owned(), "Value".to_owned()],
                rows: restriction_rows,
            })
            .with_widget(PanelWidget::log(actions))
    }
}

fn write_history(dir: &Path, history: &StoredHistory) -> Result<(), String> {
    let path = confined_write_path(dir, Path::new(HISTORY_FILE))
        .map_err(|err| format!("resolve {HISTORY_FILE}: {err}"))?;
    let json = serde_json::to_vec_pretty(history)
        .map_err(|err| format!("serialize {HISTORY_FILE}: {err}"))?;
    atomic_write(&path, &json).map_err(|err| format!("write {}: {err}", path.display()))
}

fn name_of(server: &dyn ServerContext, player: PlayerId) -> String {
    server
        .online_players()
        .into_iter()
        .find(|entry| entry.id == player)
        .map(|entry| entry.name)
        .unwrap_or_else(|| player.to_string())
}

fn name_of_player_id(player: PlayerId) -> String {
    player.to_string()
}

fn send_action_bar(server: &mut dyn ServerContext, player: PlayerId, message: String) {
    let component = Component::text(message);
    let _ = server.with_player(player, &mut |view| view.send_action_bar(&component));
}

fn send_message(server: &mut dyn ServerContext, player: PlayerId, message: String) {
    let component = Component::text(message);
    let _ = server.with_player(player, &mut |view| view.send_component(&component));
}

fn render_boss_bar(
    service: &CombatLogService,
    server: &mut dyn ServerContext,
    player: PlayerId,
    remaining_ms: u64,
) {
    let total_ms = service
        .config()
        .tag_duration_seconds
        .saturating_mul(1_000)
        .max(1);
    let seconds = remaining_seconds(remaining_ms);
    let progress = (remaining_ms as f64 / total_ms as f64).clamp(0.0, 1.0) as f32;
    let Ok(bar) = BossBar::new(
        Component::text(format!("Combat tagged: {seconds}s")),
        BossBarColor::Red,
        BossBarStyle::Progress,
        progress,
    ) else {
        return;
    };
    let applied = if let Some(owner) = service.display_owner() {
        if let Some(display) = server.display_host() {
            let existing = service.boss_bar_handle(player);
            match existing {
                Some(handle) if display.update_boss_bar(&owner, handle, &bar).is_ok() => true,
                Some(handle) => {
                    let _ = display.remove_boss_bar(&owner, handle);
                    match display.create_boss_bar(&owner, &bar) {
                        Ok(new_handle) => {
                            let _ = add_viewer(display, &owner, new_handle, player);
                            service.set_boss_bar_handle(player, Some(new_handle));
                            true
                        }
                        Err(_) => false,
                    }
                }
                None => match display.create_boss_bar(&owner, &bar) {
                    Ok(handle) => {
                        let _ = add_viewer(display, &owner, handle, player);
                        service.set_boss_bar_handle(player, Some(handle));
                        true
                    }
                    Err(_) => false,
                },
            }
        } else {
            false
        }
    } else {
        false
    };
    if !applied {
        server.feedback_mut().show_boss_bar(player, &bar);
    }
}

fn add_viewer(
    display: &mut dyn DisplayHost,
    owner: &DisplayOwner,
    handle: BossBarHandle,
    player: PlayerId,
) -> SdkResult<()> {
    display.add_viewer(owner, handle, player)
}

fn refresh_display(
    service: &CombatLogService,
    server: &mut dyn ServerContext,
    player: PlayerId,
    remaining_ms: u64,
) {
    let config = service.config();
    if config.show_bossbar {
        render_boss_bar(service, server, player, remaining_ms);
    }
    if config.show_actionbar {
        send_action_bar(
            server,
            player,
            format!(
                "{COMBATLOG_PREFIX} Combat tagged: {}s remaining.",
                remaining_seconds(remaining_ms)
            ),
        );
    }
}

fn clear_boss_bar(service: &CombatLogService, server: &mut dyn ServerContext, player: PlayerId) {
    let handle = service.take_boss_bar_handle(player);
    let owner = service.display_owner();
    if let (Some(owner), Some(handle)) = (owner, handle)
        && let Some(display) = server.display_host()
    {
        let _ = display.remove_boss_bar(&owner, handle);
    }
}

fn player_bypasses(server: &dyn ServerContext, player: PlayerId) -> bool {
    server
        .permissions()
        .has_permission(player, BYPASS_PERMISSION)
}

fn player_world(server: &mut dyn ServerContext, player: PlayerId) -> Option<String> {
    let mut world = None;
    server.with_player(player, &mut |view| {
        world = Some(view.location().world.as_str().to_owned());
    });
    world
}

fn world_disabled(
    service: &CombatLogService,
    server: &mut dyn ServerContext,
    player: PlayerId,
) -> bool {
    let config = service.config();
    if config.disabled_worlds.is_empty() {
        return false;
    }
    player_world(server, player).is_some_and(|world| config.world_disabled(&world))
}

fn newbie_protected(
    service: &CombatLogService,
    server: &mut dyn ServerContext,
    player: PlayerId,
) -> bool {
    service.is_newbie_protected(player)
        && !player_bypasses(server, player)
        && !world_disabled(service, server, player)
}

fn tag_combatants(
    service: &CombatLogService,
    server: &mut dyn ServerContext,
    attacker: PlayerId,
    victim: PlayerId,
) {
    if attacker == victim {
        return;
    }
    if player_bypasses(server, attacker)
        || player_bypasses(server, victim)
        || world_disabled(service, server, attacker)
        || world_disabled(service, server, victim)
        || newbie_protected(service, server, attacker)
        || newbie_protected(service, server, victim)
    {
        return;
    }
    let attacker_name = name_of(server, attacker);
    let victim_name = name_of(server, victim);
    service.tag_pair(attacker, &attacker_name, victim, &victim_name);
    if let Some(remaining) = service.remaining_ms(attacker) {
        refresh_display(service, server, attacker, remaining);
    }
    if let Some(remaining) = service.remaining_ms(victim) {
        refresh_display(service, server, victim, remaining);
    }
}

fn apply_penalty(server: &mut dyn ServerContext, player: PlayerId, penalty: CombatLogPenalty) {
    if !penalty.kills() && !penalty.drops_inventory() {
        return;
    }
    let _ = server.with_player(player, &mut |view| {
        if penalty.drops_inventory() {
            let size = view.inventory().size();
            let _ = view.inventory_mut().set_contents(vec![None; size]);
        }
        if penalty.kills() {
            let _ = view.set_health(0.0);
        }
    });
}

/// Registers all plugin commands on the host.
pub fn register_commands(
    ctx: &mut PluginContext<'_>,
    service: Arc<CombatLogService>,
) -> SdkResult<()> {
    let status_service = Arc::clone(&service);
    let untag_service = Arc::clone(&service);
    let reload_service = Arc::clone(&service);
    ctx.register_command(
        CommandSpec::new(COMMAND_COMBATLOG)
            .permission(ADMIN_PERMISSION)
            .description("Inspect and manage PvP combat tags")
            .usage("/combatlog <subcommand:choice>")
            .subcommand(
                CommandSpec::new("status")
                    .description("Show tagged players and combat-log statistics")
                    .usage("/combatlog status"),
            )
            .subcommand(
                CommandSpec::new("untag")
                    .description("Clear a player's combat tag")
                    .usage("/combatlog untag <player:word>")
                    .arg(ArgSpec::required("player").with_type(ArgumentType::Word)),
            )
            .subcommand(
                CommandSpec::new("reload")
                    .description("Reload combatlog.toml from disk")
                    .usage("/combatlog reload"),
            ),
        Box::new(move |command_ctx, server, sink| {
            match command_ctx.args.first().map(String::as_str) {
                Some("status") => handle_status_command(&status_service, sink),
                Some("untag") => {
                    handle_untag_command(&untag_service, command_ctx, server, sink)
                }
                Some("reload") => {
                    handle_reload_command(&reload_service, command_ctx, server, sink)
                }
                Some(other) => {
                    let usage = format!(
                        "{COMBATLOG_PREFIX} Unknown subcommand '{other}'. Usage: /combatlog <subcommand:choice>"
                    );
                    sink.send_message(&usage);
                    CommandResult::Usage("/combatlog <subcommand:choice>".to_owned())
                }
                None => {
                    let usage = format!("{COMBATLOG_PREFIX} Usage: /combatlog <subcommand:choice>");
                    sink.send_message(&usage);
                    CommandResult::Usage("/combatlog <subcommand:choice>".to_owned())
                }
            }
        }),
    )?;
    Ok(())
}

fn handle_status_command(service: &CombatLogService, sink: &mut dyn MessageSink) -> CommandResult {
    let status = service.status();
    let names: Vec<String> = status
        .tagged
        .iter()
        .map(|tag| format!("{}(vs {})", tag.player_name, tag.opponent_name))
        .collect();
    let tagged = if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    };
    let message = format!(
        "{COMBATLOG_PREFIX} Tagged: {tagged} | Offenses: {} | Kill credits: {} | Blocked actions: {}",
        status.offenses_total, status.kills_total, status.blocked_actions_total
    );
    sink.send_message(&message);
    CommandResult::Ok(Some(message))
}

fn handle_untag_command(
    service: &CombatLogService,
    ctx: &CommandContext<'_>,
    server: &mut dyn ServerContext,
    sink: &mut dyn MessageSink,
) -> CommandResult {
    let Some(raw_name) = ctx.args.get(1) else {
        let usage = format!("{COMBATLOG_PREFIX} Usage: /combatlog untag <player:word>");
        sink.send_message(&usage);
        return CommandResult::Usage("/combatlog untag <player:word>".to_owned());
    };
    let target = server.player_by_name(raw_name).or_else(|| {
        server
            .offline_player_by_name(raw_name)
            .map(|player| player.id())
    });
    let Some(target) = target else {
        let message = format!("{COMBATLOG_PREFIX} Player '{raw_name}' was not found.");
        sink.send_message(&message);
        return CommandResult::Error(message);
    };
    let Some((name, record)) = service.untag(target, ctx.actor.name()) else {
        let message = format!("{COMBATLOG_PREFIX} {raw_name} is not combat-tagged.");
        sink.send_message(&message);
        return CommandResult::Error(message);
    };
    if let Some(audit) = server.audit_sink() {
        let _ = record_audit(Some(audit), &record);
    }
    clear_boss_bar(service, server, target);
    send_action_bar(
        server,
        target,
        format!("{COMBATLOG_PREFIX} You are no longer combat-tagged."),
    );
    let message = format!("{COMBATLOG_PREFIX} {name} is no longer combat-tagged.");
    sink.send_message(&message);
    CommandResult::Ok(Some(message))
}

fn handle_reload_command(
    service: &CombatLogService,
    ctx: &CommandContext<'_>,
    server: &mut dyn ServerContext,
    sink: &mut dyn MessageSink,
) -> CommandResult {
    let store = ScopedConfigStore::new(server.config(), PLUGIN_NAME);
    match service.reload(&store) {
        Ok(config) => {
            if let Some(audit) = server.audit_sink() {
                let record = AuditRecord::new(PLUGIN_NAME, ctx.actor.name(), "reload")
                    .with_timestamp_millis(service.now())
                    .with_target("global")
                    .with_detail(format!(
                        "tag_duration_seconds={}",
                        config.tag_duration_seconds
                    ))
                    .with_success(true);
                let _ = record_audit(Some(audit), &record);
            }
            let message = format!(
                "{COMBATLOG_PREFIX} Reloaded combatlog.toml (tag_duration_seconds={}).",
                config.tag_duration_seconds
            );
            sink.send_message(&message);
            CommandResult::Ok(Some(message))
        }
        Err(err) => {
            let message = format!("{COMBATLOG_PREFIX} Failed to reload configuration: {err}");
            sink.send_message(&message);
            CommandResult::Error(message)
        }
    }
}

/// Records an audit event into an optional host `AuditSink`.
pub fn record_audit(sink: Option<&mut dyn AuditSink>, record: &AuditRecord) -> SdkResult<()> {
    match sink {
        Some(sink) => sink.record(record.clone()),
        None => Ok(()),
    }
}

/// Loads or initializes the persisted combat-log configuration for a plugin enable.
pub(crate) fn initialize_config(
    plugin: &CombatLogPlugin,
    ctx: &mut PluginContext<'_>,
) -> SdkResult<()> {
    let store = ctx.config();
    if store.exists(crate::config::CONFIG_PATH) {
        match load_config(&store) {
            Ok(config) => plugin.service().replace_config(config),
            Err(err) => ctx.logger().warn(
                PLUGIN_NAME,
                &format!("failed to load config, keeping current: {err}"),
            ),
        }
    } else {
        save_config(&store, &plugin.service().config())?;
    }
    Ok(())
}

fn subscribe_events(ctx: &mut PluginContext<'_>, service: Arc<CombatLogService>) {
    let damage_service = Arc::clone(&service);
    ctx.subscribe_cancellable::<EntityDamageByEntityEvent>(
        EventPriority::High,
        true,
        move |event, server| {
            if event.cancelled || event.damage <= 0.0 && event.final_damage <= 0.0 {
                return;
            }
            let Some(attacker) = server.player_by_entity(event.damager_id) else {
                return;
            };
            let Some(victim) = server.player_by_entity(event.entity_id) else {
                return;
            };
            let attacker_protected = newbie_protected(&damage_service, server, attacker);
            let victim_protected = newbie_protected(&damage_service, server, victim);
            if attacker_protected || victim_protected {
                let block_damage = damage_service.config().newbie_protection_block_damage;
                if block_damage {
                    event.set_cancelled(true);
                    damage_service.note_blocked_action(attacker, "newbie_protection");
                    send_message(
                        server,
                        attacker,
                        format!("{COMBATLOG_PREFIX} This player is under newbie protection."),
                    );
                    send_message(
                        server,
                        victim,
                        format!(
                            "{COMBATLOG_PREFIX} Newbie protection blocked incoming PvP damage."
                        ),
                    );
                }
                return;
            }
            tag_combatants(&damage_service, server, attacker, victim);
        },
    );

    let knockback_service = Arc::clone(&service);
    ctx.subscribe_cancellable::<KnockbackEvent>(EventPriority::High, true, move |event, server| {
        if event.cancelled {
            return;
        }
        let Some(victim) = server.player_by_entity(event.entity_id) else {
            return;
        };
        let attacker = event
            .attacker
            .and_then(|id| server.player_by_entity(id))
            .or(match &event.source {
                ActionSource::Player(player) => Some(*player),
                _ => None,
            });
        let Some(attacker) = attacker else {
            return;
        };
        tag_combatants(&knockback_service, server, attacker, victim);
    });

    let critical_service = Arc::clone(&service);
    ctx.subscribe_cancellable::<CriticalHitEvent>(
        EventPriority::High,
        true,
        move |event, server| {
            if event.cancelled {
                return;
            }
            let Some(attacker) = server.player_by_entity(event.attacker) else {
                return;
            };
            let Some(target) = event.target.and_then(|id| server.player_by_entity(id)) else {
                return;
            };
            tag_combatants(&critical_service, server, attacker, target);
        },
    );

    let sweep_service = Arc::clone(&service);
    ctx.subscribe_cancellable::<SweepAttackEvent>(
        EventPriority::High,
        true,
        move |event, server| {
            if event.cancelled {
                return;
            }
            let attacker = event.player;
            for target_entity in &event.targets {
                let Some(target) = server.player_by_entity(*target_entity) else {
                    continue;
                };
                tag_combatants(&sweep_service, server, attacker, target);
            }
        },
    );

    let command_service = Arc::clone(&service);
    ctx.subscribe_cancellable::<PlayerCommandPreprocessEvent>(
        EventPriority::High,
        true,
        move |event, server| {
            if event.cancelled {
                return;
            }
            if player_bypasses(server, event.player)
                || world_disabled(&command_service, server, event.player)
            {
                return;
            }
            if let Some(notice) =
                command_service.check_blocked_command(event.player, &event.message)
            {
                event.set_cancelled(true);
                send_message(server, event.player, notice);
            }
        },
    );

    let move_service = Arc::clone(&service);
    ctx.subscribe_cancellable::<PlayerMoveEvent>(
        EventPriority::High,
        true,
        move |event, server| {
            if event.cancelled || !move_service.is_tagged(event.player) {
                return;
            }
            if player_bypasses(server, event.player)
                || world_disabled(&move_service, server, event.player)
            {
                return;
            }
            let config = move_service.config();
            let Some(zone) = config.blocking_zone(&event.from, &event.to) else {
                return;
            };
            event.set_cancelled(true);
            if let Some(notice) =
                move_service.note_zone_blocked(event.player, &zone.name, zone.kind)
            {
                send_message(server, event.player, notice);
            }
        },
    );

    let teleport_service = Arc::clone(&service);
    ctx.subscribe_cancellable::<PlayerTeleportEvent>(
        EventPriority::High,
        true,
        move |event, server| {
            if event.cancelled {
                return;
            }
            if player_bypasses(server, event.player)
                || world_disabled(&teleport_service, server, event.player)
            {
                return;
            }
            let config = teleport_service.config();
            if teleport_service.is_tagged(event.player)
                && let Some(zone) = config.blocking_zone(&event.from, &event.to)
            {
                event.set_cancelled(true);
                if let Some(notice) =
                    teleport_service.note_zone_blocked(event.player, &zone.name, zone.kind)
                {
                    send_message(server, event.player, notice);
                }
                return;
            }
            match event.cause {
                TeleportCause::EnderPearl => {
                    if config.block_ender_pearls
                        && let Some(remaining) = teleport_service.remaining_ms(event.player)
                    {
                        event.set_cancelled(true);
                        teleport_service.note_blocked(event.player, "ender_pearl");
                        send_message(
                            server,
                            event.player,
                            format!(
                                "{COMBATLOG_PREFIX} Ender pearls are disabled while combat-tagged ({}s remaining).",
                                remaining_seconds(remaining)
                            ),
                        );
                        return;
                    }
                    if let Some(remaining) = teleport_service
                        .cooldown_remaining_ms(event.player, CooldownKind::EnderPearl)
                    {
                        event.set_cancelled(true);
                        teleport_service.note_blocked_action(event.player, "ender_pearl_cooldown");
                        send_message(
                            server,
                            event.player,
                            format!(
                                "{COMBATLOG_PREFIX} Ender pearls are on cooldown ({}s remaining).",
                                remaining_seconds(remaining)
                            ),
                        );
                        return;
                    }
                    teleport_service.start_cooldown(event.player, CooldownKind::EnderPearl);
                }
                TeleportCause::ChorusFruit => {
                    if config.block_chorus
                        && let Some(remaining) = teleport_service.remaining_ms(event.player)
                    {
                        event.set_cancelled(true);
                        teleport_service.note_blocked(event.player, "chorus_fruit");
                        send_message(
                            server,
                            event.player,
                            format!(
                                "{COMBATLOG_PREFIX} Chorus fruit is disabled while combat-tagged ({}s remaining).",
                                remaining_seconds(remaining)
                            ),
                        );
                        return;
                    }
                    if let Some(remaining) = teleport_service
                        .cooldown_remaining_ms(event.player, CooldownKind::ChorusFruit)
                    {
                        event.set_cancelled(true);
                        teleport_service
                            .note_blocked_action(event.player, "chorus_fruit_cooldown");
                        send_message(
                            server,
                            event.player,
                            format!(
                                "{COMBATLOG_PREFIX} Chorus fruit is on cooldown ({}s remaining).",
                                remaining_seconds(remaining)
                            ),
                        );
                        return;
                    }
                    teleport_service.start_cooldown(event.player, CooldownKind::ChorusFruit);
                }
                _ => {}
            }
        },
    );

    let elytra_service = Arc::clone(&service);
    ctx.subscribe_cancellable::<PlayerToggleFlightEvent>(
        EventPriority::High,
        true,
        move |event, server| {
            if event.cancelled || !event.is_flying {
                return;
            }
            if player_bypasses(server, event.player)
                || world_disabled(&elytra_service, server, event.player)
            {
                return;
            }
            let config = elytra_service.config();
            if config.block_elytra
                && let Some(remaining) = elytra_service.remaining_ms(event.player)
            {
                event.set_cancelled(true);
                let _ = server.with_player(event.player, &mut |view| view.set_flying(false));
                elytra_service.note_blocked(event.player, "elytra");
                send_message(
                    server,
                    event.player,
                    format!(
                        "{COMBATLOG_PREFIX} Elytra flight is disabled while combat-tagged ({}s remaining).",
                        remaining_seconds(remaining)
                    ),
                );
                return;
            }
            if let Some(remaining) =
                elytra_service.cooldown_remaining_ms(event.player, CooldownKind::Elytra)
            {
                event.set_cancelled(true);
                let _ = server.with_player(event.player, &mut |view| view.set_flying(false));
                elytra_service.note_blocked_action(event.player, "elytra_cooldown");
                send_message(
                    server,
                    event.player,
                    format!(
                        "{COMBATLOG_PREFIX} Elytra flight is on cooldown ({}s remaining).",
                        remaining_seconds(remaining)
                    ),
                );
                return;
            }
            elytra_service.start_cooldown(event.player, CooldownKind::Elytra);
        },
    );

    let join_service = Arc::clone(&service);
    ctx.subscribe::<PlayerJoinEvent>(EventPriority::Normal, move |event, server| {
        let name = name_of(server, event.player);
        if join_service.register_join(event.player, &name)
            && let Some(remaining) = join_service.newbie_remaining_ms(event.player)
        {
            send_message(
                server,
                event.player,
                format!(
                    "{COMBATLOG_PREFIX} Newbie protection active for {}s.",
                    remaining_seconds(remaining)
                ),
            );
        }
    });

    let death_service = Arc::clone(&service);
    ctx.subscribe_cancellable::<PlayerDeathEvent>(
        EventPriority::High,
        true,
        move |event, server| {
            if event.cancelled {
                return;
            }
            let Some((credit, record)) = death_service.record_kill_credit(event.player) else {
                return;
            };
            clear_boss_bar(&death_service, server, event.player);
            if let Some(audit) = server.audit_sink() {
                let _ = record_audit(Some(audit), &record);
            }
            send_message(
                server,
                credit.killer,
                format!(
                    "{COMBATLOG_PREFIX} You defeated {} and earned the kill credit.",
                    credit.victim_name
                ),
            );
        },
    );

    let quit_service = Arc::clone(&service);
    ctx.subscribe::<PlayerQuitEvent>(EventPriority::High, move |event, server| {
        quit_service.forget_player(event.player);
        // EventPriority::High runs the quit penalty before later disconnect handlers remove the
        // player, so inventory/health mutations still reach the live player view.
        if player_bypasses(server, event.player)
            || world_disabled(&quit_service, server, event.player)
        {
            let _ = quit_service.untag(event.player, "quit");
            clear_boss_bar(&quit_service, server, event.player);
            return;
        }
        let Some((offense, record)) = quit_service.record_combat_log(event.player) else {
            return;
        };
        clear_boss_bar(&quit_service, server, event.player);
        apply_penalty(server, event.player, offense.penalty);
        if let Some(audit) = server.audit_sink() {
            let _ = record_audit(Some(audit), &record);
        }
        send_message(
            server,
            offense.opponent,
            format!(
                "{COMBATLOG_PREFIX} {} combat-logged while tagged against you (penalty: {}).",
                offense.player_name,
                penalty_label(offense.penalty)
            ),
        );
    });
}

pub(crate) fn register_tick_task(
    plugin: &mut CombatLogPlugin,
    ctx: &mut PluginContext<'_>,
    service: Arc<CombatLogService>,
) -> SdkResult<()> {
    let owner = ctx.folia_owner();
    let mut ticks = 0_u64;
    let task_id = ctx.server().global_scheduler_mut().run_at_fixed_rate(
        &owner,
        TICKS_PER_SECOND,
        TICKS_PER_SECOND,
        Box::new(move |server, _handle| {
            if ticks.is_multiple_of(TICKS_PER_SECOND) {
                let _ = crate::placeholders::install_papi_expansion(server, Arc::clone(&service));
            }
            ticks = ticks.wrapping_add(1);
            let show_actionbar = service.config().show_actionbar;
            let (expired, active) = service.tick();
            for tag in expired {
                clear_boss_bar(&service, server, tag.player);
                if show_actionbar {
                    send_action_bar(
                        server,
                        tag.player,
                        format!("{COMBATLOG_PREFIX} Your combat tag has expired."),
                    );
                }
            }
            for tag in active {
                let Some(remaining) = service.remaining_ms(tag.player) else {
                    continue;
                };
                refresh_display(&service, server, tag.player, remaining);
            }
        }),
    )?;
    plugin.set_tick_task(Some(task_id));
    Ok(())
}

pub(crate) fn enable_plugin(
    plugin: &mut CombatLogPlugin,
    ctx: &mut PluginContext<'_>,
) -> SdkResult<()> {
    initialize_config(plugin, ctx)?;
    plugin.service().set_data_dir(ctx.data_dir());
    if let Err(err) = plugin.service().load_history() {
        ctx.logger().warn(
            PLUGIN_NAME,
            &format!("failed to load combat-log history: {err}"),
        );
    }
    plugin
        .service()
        .set_display_owner(Some(ctx.display_owner()));
    ctx.register_service(Arc::clone(&plugin.service()))?;
    let _ =
        crate::placeholders::install_papi_expansion(ctx.server(), Arc::clone(&plugin.service()));
    subscribe_events(ctx, Arc::clone(&plugin.service()));
    register_commands(ctx, Arc::clone(&plugin.service()))?;
    register_tick_task(plugin, ctx, Arc::clone(&plugin.service()))?;
    ctx.logger().info(PLUGIN_NAME, "enabled");
    Ok(())
}

pub(crate) fn disable_plugin(
    plugin: &mut CombatLogPlugin,
    ctx: &mut PluginContext<'_>,
) -> SdkResult<()> {
    if let Some(task_id) = plugin.take_tick_task() {
        let owner = ctx.folia_owner();
        let _ = ctx.server().global_scheduler_mut().cancel(&owner, task_id);
    }
    let _ = crate::placeholders::unregister_papi_expansion(ctx.server());
    let service = plugin.service();
    let active = service.active_tags();
    for tag in active {
        clear_boss_bar(&service, ctx.server(), tag.player);
    }
    let persist_result = {
        let store = ctx.config();
        plugin.service().persist(&store)
    };
    if let Err(err) = persist_result {
        ctx.logger()
            .warn(PLUGIN_NAME, &format!("failed to persist config: {err}"));
    }
    if let Err(err) = plugin.service().persist_history() {
        ctx.logger()
            .warn(PLUGIN_NAME, &format!("failed to persist history: {err}"));
    }
    plugin.service().set_display_owner(None);
    ctx.logger().info(PLUGIN_NAME, "disabled");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    use sunrise_plugin_sdk::config::MemoryConfigStore;

    fn manual_clock() -> (Arc<AtomicU64>, Arc<dyn Fn() -> u64 + Send + Sync>) {
        let now = Arc::new(AtomicU64::new(100_000));
        let clock_now = Arc::clone(&now);
        let clock: Arc<dyn Fn() -> u64 + Send + Sync> =
            Arc::new(move || clock_now.load(Ordering::SeqCst));
        (now, clock)
    }

    fn player(id: u8) -> PlayerId {
        PlayerId::new(u128::from(id))
    }

    struct FakeAuditSink {
        records: Vec<AuditRecord>,
    }

    impl AuditSink for FakeAuditSink {
        fn record(&mut self, record: AuditRecord) -> SdkResult<()> {
            self.records.push(record);
            Ok(())
        }
    }

    #[test]
    fn tag_refresh_and_expiry() {
        let (now, clock) = manual_clock();
        let service = CombatLogService::with_clock(CombatLogConfig::default(), clock);
        service.tag_pair(player(1), "Alice", player(2), "Bob");
        assert!(service.is_tagged(player(1)));
        assert!(service.is_tagged(player(2)));
        assert_eq!(service.remaining_ms(player(1)), Some(15_000));

        now.store(110_000, Ordering::SeqCst);
        assert_eq!(service.remaining_ms(player(1)), Some(5_000));
        service.tag_pair(player(1), "Alice", player(2), "Bob");
        assert_eq!(service.remaining_ms(player(1)), Some(15_000));

        now.store(125_000, Ordering::SeqCst);
        assert_eq!(service.remaining_ms(player(1)), None);
        assert!(!service.is_tagged(player(1)));
        let (expired, active) = service.tick();
        assert_eq!(expired.len(), 2);
        assert!(active.is_empty());
    }

    #[test]
    fn blocked_command_respects_tag_and_config() {
        let (now, clock) = manual_clock();
        let service = CombatLogService::with_clock(
            CombatLogConfig {
                blocked_commands: vec!["spawn".to_owned()],
                ..CombatLogConfig::default()
            },
            clock,
        );
        assert!(service.check_blocked_command(player(1), "/spawn").is_none());
        service.tag_pair(player(1), "Alice", player(2), "Bob");
        let notice = service.check_blocked_command(player(1), "/spawn");
        assert!(notice.is_some_and(|line| line.contains("/spawn")));
        assert!(
            service
                .check_blocked_command(player(1), "/msg hi")
                .is_none()
        );
        now.store(200_000, Ordering::SeqCst);
        assert!(service.check_blocked_command(player(1), "/spawn").is_none());
    }

    #[test]
    fn untag_returns_record_and_clears_tag() {
        let (_now, clock) = manual_clock();
        let service = CombatLogService::with_clock(CombatLogConfig::default(), clock);
        service.tag_pair(player(1), "Alice", player(2), "Bob");
        let (name, record) = match service.untag(player(1), "Admin") {
            Some(value) => value,
            None => panic!("expected untag"),
        };
        assert_eq!(name, "Alice");
        assert_eq!(record.action, "untag");
        assert_eq!(record.actor, "Admin");
        assert!(!service.is_tagged(player(1)));
        assert!(service.is_tagged(player(2)));
        assert!(service.untag(player(1), "Admin").is_none());
    }

    #[test]
    fn combat_log_records_offense_and_audit() -> SdkResult<()> {
        let (_now, clock) = manual_clock();
        let service = CombatLogService::with_clock(CombatLogConfig::default(), clock);
        service.tag_pair(player(1), "Alice", player(2), "Bob");
        let (offense, record) = match service.record_combat_log(player(1)) {
            Some(value) => value,
            None => panic!("expected offense"),
        };
        assert_eq!(offense.player_name, "Alice");
        assert_eq!(offense.opponent_name, "Bob");
        assert_eq!(offense.penalty, CombatLogPenalty::KillAndDrop);
        assert_eq!(record.action, "combat_log");
        assert_eq!(
            record.target.as_deref(),
            Some(player(1).to_string().as_str())
        );
        let mut sink = FakeAuditSink {
            records: Vec::new(),
        };
        record_audit(Some(&mut sink), &record)?;
        assert_eq!(sink.records, vec![record]);
        assert_eq!(service.status().offenses_total, 1);
        Ok(())
    }

    #[test]
    fn kill_credit_and_panel_descriptor() {
        let (_now, clock) = manual_clock();
        let service = CombatLogService::with_clock(CombatLogConfig::default(), clock);
        service.tag_pair(player(1), "Alice", player(2), "Bob");
        service.tag_pair(player(2), "Bob", player(3), "Charlie");
        let (credit, record) = match service.record_kill_credit(player(1)) {
            Some(value) => value,
            None => panic!("expected kill credit"),
        };
        assert_eq!(credit.killer_name, "Bob");
        assert_eq!(credit.victim_name, "Alice");
        assert_eq!(record.action, "kill_credit");

        let panel = service.panel_descriptor();
        assert_eq!(panel.id, PLUGIN_NAME);
        assert!(!panel.widgets.is_empty());
        let metric = |label: &str| {
            panel.widgets.iter().find_map(|widget| match widget {
                PanelWidget::Metric {
                    label: name, value, ..
                } if name == label => Some(*value),
                _ => None,
            })
        };
        assert_eq!(metric("tagged_players"), Some(2.0));
        assert_eq!(metric("kill_credits"), Some(1.0));
        let log = panel.widgets.iter().find_map(|widget| match widget {
            PanelWidget::Log { lines } => Some(lines.clone()),
            _ => None,
        });
        let log = match log {
            Some(lines) => lines,
            None => panic!("log widget missing"),
        };
        assert!(log.iter().any(|line| line.contains("defeated Alice")));
    }

    #[test]
    fn reload_reads_store_config() -> SdkResult<()> {
        let (_now, clock) = manual_clock();
        let service = CombatLogService::with_clock(CombatLogConfig::default(), clock);
        let store = MemoryConfigStore::new();
        let config = CombatLogConfig {
            tag_duration_seconds: 30,
            blocked_commands: vec!["spawn".to_owned()],
            block_ender_pearls: false,
            block_elytra: false,
            penalty: CombatLogPenalty::Kill,
            ..CombatLogConfig::default()
        };
        save_config(&store, &config)?;
        let loaded = service.reload(&store)?;
        assert_eq!(loaded, config.normalized());
        assert_eq!(service.config().tag_duration_seconds, 30);
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod persistence_tests {
    use std::sync::Arc;

    use sunrise_plugin_sdk::identity::PlayerId;

    use super::*;
    use crate::config::CombatLogConfig;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sunrise-combatlog-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn crash_restart_restores_combat_log_history() {
        let dir = temp_dir("restart");
        let clock: Arc<dyn Fn() -> u64 + Send + Sync> = Arc::new(|| 500_000_u64);
        let first = CombatLogService::with_clock(CombatLogConfig::default(), clock.clone());
        first.set_data_dir(dir.clone());
        let alice = PlayerId::new(1);
        let bob = PlayerId::new(2);
        first.tag_pair(alice, "Alice", bob, "Bob");
        assert!(first.record_combat_log(alice).is_some());
        first.persist_history().expect("persist history");

        let restarted = CombatLogService::with_clock(CombatLogConfig::default(), clock);
        restarted.set_data_dir(dir.clone());
        assert!(restarted.load_history().expect("load history"));
        let status = restarted.status();
        assert_eq!(status.offenses_total, 1);
        assert_eq!(status.recent_offenses.len(), 1);
        assert_eq!(status.recent_offenses[0].player_name, "Alice");
        assert_eq!(status.recent_offenses[0].opponent_name, "Bob");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn disabled_worlds_are_normalized_and_deduplicated() {
        let config = CombatLogConfig {
            disabled_worlds: vec![
                " World_Nether ".to_owned(),
                "world_nether".to_owned(),
                "".to_owned(),
            ],
            ..CombatLogConfig::default()
        }
        .normalized();
        assert_eq!(config.disabled_worlds, vec!["world_nether"]);
        assert!(config.world_disabled("WORLD_NETHER"));
        assert!(!config.world_disabled("overworld"));
    }
}
