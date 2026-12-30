# Changelog

## Unreleased

- Added safezone and combat-barrier cuboid region blocking for tagged movement and teleports.
- Added command whitelist mode alongside the existing blacklist.
- Added chorus-fruit blocking and per-player ender pearl, elytra and chorus cooldowns.
- Added persistent newbie protection with optional PvP damage cancellation.
- Added `%combatlog_*%` PlaceholderAPI expansion (`tagged`, `time`, `remaining`, `opponent`,
  `status`, `count`, `offenses`, `kills`, `blocked`).
- Added configurable bossbar/actionbar countdown toggles and expanded panel restrictions.

## 0.1.0

- Initial release of `sunrise-combatlog`.
- PvP combat tagging on damage, knockback, critical and sweep events with configurable
  duration (default 15s), tag refresh and expiry.
- Live per-player boss bar through SDK 8.2 `DisplayHost` plus action bar countdown, with
  `FeedbackSink::show_boss_bar` fallback.
- Blocked commands, ender pearl teleports and elytra flight while tagged.
- Disconnect penalties (`none`, `kill`, `drop_inventory`, `kill_and_drop`), combat-log offense
  records, `AuditSink` entries and opponent notifications.
- Kill credit tracking when a tagged player dies.
- Admin commands `/combatlog status`, `/combatlog untag <player:word>` and
  `/combatlog reload`.
- Admin-console `PanelDescriptor` exposing tagged players, recent combat-log offenses, active
  restrictions and recent actions.
- Configuration persisted through `ConfigStore` (`combatlog.toml`).
