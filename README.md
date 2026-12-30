# sunrise-combatlog

PvP combat tagging, anti-combat-log enforcement and combat restrictions for
[Sunrise](https://playsunrise.net/docs/modding) servers, built for the Sunrise plugin SDK 8.2.0.

## Clean-room provenance

This is a clean-room Rust implementation with zero upstream Java code. Nothing is copied,
translated, linked, or vendored from any Java plugin; the crate is written from scratch against
the Sunrise SDK.

## What it does

- **PvP combat tagging**: tags both attacker and victim on `EntityDamageByEntityEvent`,
  `KnockbackEvent`, `CriticalHitEvent` and `SweepAttackEvent` for a configurable duration
  (default 15 seconds). Any new PvP event refreshes both tags.
- **Live countdown display**: creates and updates a per-player host `DisplayHost` boss bar with
  remaining progress and sends an actionbar countdown through the scheduled tick task; hosts
  without a display surface fall back to `FeedbackSink::show_boss_bar`.
- **Restrictions while tagged**: command blacklist or whitelist mode, ender pearl, chorus fruit
  and elytra restrictions, configurable action cooldowns, and cuboid safezone / combat-barrier
  entry blocking for both movement and teleportation.
- **Newbie protection**: first-join timestamp persisted across restarts; protected players do not
  tag or take blocked PvP damage until the configured duration expires.
- **PlaceholderAPI expansion**: `%combatlog_tagged%`, `%combatlog_time%`, `%combatlog_remaining%`,
  `%combatlog_opponent%`, `%combatlog_status%`, `%combatlog_count%`, `%combatlog_offenses%`,
  `%combatlog_kills%` and `%combatlog_blocked%` when `sunrise-papi` is installed.
- **Anti combat-log**: when a tagged player disconnects, applies the configured penalty
  (`none`, `kill`, `drop_inventory` or `kill_and_drop`), records the offense, emits an
  `AuditSink` record and notifies the opponent.
- **Kill credit**: when a tagged player dies, credits the opponent, records the kill, emits an
  `AuditSink` record and clears the tag.
- **Admin console panel**: `CombatLogService::panel_descriptor()` returns an SDK 8.2
  `PanelDescriptor` with tagged-player table, recent combat-log offenses, active restrictions,
  metrics and recent actions.
- **Configuration**: persisted through `ConfigStore` at `combatlog.toml`, loaded on enable,
  saved on disable and reloadable with `/combatlog reload`.
- `#![forbid(unsafe_code)]`.

## Commands

All command usages use `<name:kind>` / `[name:kind]`. Root command `/combatlog` requires
`sunrise.combatlog.admin` (console bypasses).

| Command | Description |
| --- | --- |
| `/combatlog status` | Show currently tagged players, combat-log offenses, kill credits and blocked-action counts. |
| `/combatlog untag <player:word>` | Clear a player's combat tag, remove their boss bar and record an audit entry. |
| `/combatlog reload` | Reload `combatlog.toml` from the plugin config store and record an audit entry. |

## Configuration

`combatlog.toml` is created with defaults on first enable:

```toml
tag_duration_seconds = 15
blocked_commands = ["back", "home", "spawn", "tp", "tpa", "tpahere", "warp"]
command_mode = "blacklist" # or "whitelist"
allowed_commands = ["combatlog", "help", "msg", "r", "tell"]
block_ender_pearls = true
block_elytra = true
block_chorus = true
ender_pearl_cooldown_seconds = 5
elytra_cooldown_seconds = 10
chorus_cooldown_seconds = 5
penalty = "kill_and_drop"
newbie_protection_enabled = true
newbie_protection_seconds = 3600
newbie_protection_block_damage = true
block_safezone_entry = true
block_combat_barrier_crossing = true
show_bossbar = true
show_actionbar = true

[[safezones]]
name = "spawn"
world = "overworld"
min_x = -64
min_y = 0
min_z = -64
max_x = 64
max_y = 255
max_z = 64

[[combat_barriers]]
name = "arena_edge"
world = "overworld"
min_x = 500
min_y = 0
min_z = 500
max_x = 600
max_y = 255
max_z = 600
```

`tag_duration_seconds` is clamped to `1..=300`, and blocked commands are trimmed, lowercased,
slash-stripped, sorted and deduplicated on load.

## Sunrise plugin SDK

| Item | Value |
| --- | --- |
| Plugin struct | `CombatLogPlugin` (`SunriseCombatLogPlugin` alias) |
| Manifest name | `sunrise-combatlog` |
| API version | `ApiVersion::new(8, 0)` |
| Registered service | `Arc<CombatLogService>` (`CombatTagService` alias) |
| Host hooks | PvP combat events, command preprocess, teleport, flight, death and quit events, commands, display bars, audit sink, panel descriptor |
| Permissions | `sunrise.combatlog.admin` |
| Soft dependencies | none |

`CombatLogService` is exported through `ServiceRegistry` and exposes tag queries, manual
untagging, combat-log and kill-credit recording, blocked-command checks, status and
`panel_descriptor`.

## Tests and verification

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
sunrise-plugin check .
sunrise-plugin pack . sunrise-combatlog-v0.1.0.smod --release --locked
```

Unit tests cover config normalization, command-token matching, tag refresh/expiry, blocked
commands, untagging, combat-log offense audit records, kill credit, reload and panel descriptors.
Integration tests boot the plugin in a host with a live `DisplayEngine` and recording
`AuditSink`, covering PvP tag refresh/expiry, display boss bars and action bars, blocked command,
ender pearl and elytra restrictions, disconnect penalty plus audit and opponent notification,
kill credit, admin permissions, untag/status/reload commands, panel widgets and lifecycle cleanup.

## License

[PolyForm Shield License 1.0.0](https://polyformproject.org/licenses/shield/1.0.0/), as
declared in `Cargo.toml` and `sunrise-mod.toml`.
