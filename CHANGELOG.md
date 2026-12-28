# Changelog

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
