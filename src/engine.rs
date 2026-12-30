//! Combat-tag helpers: duration formatting and blocked-command matching.

use crate::config::{CombatLogPenalty, CommandFilterMode};

pub const COMBATLOG_PREFIX: &str = "[CombatLog]";

/// Extracts the normalized command label from a raw command line.
#[must_use]
pub fn command_token(message: &str) -> Option<String> {
    let trimmed = message.trim();
    let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed).trim();
    let token = stripped.split_whitespace().next()?;
    let label = token.rsplit(':').next().unwrap_or(token);
    if label.is_empty() {
        None
    } else {
        Some(label.to_ascii_lowercase())
    }
}

/// Returns the matched blocked command when `message` invokes one of `blocked`.
#[must_use]
pub fn blocked_command(blocked: &[String], message: &str) -> Option<String> {
    let token = command_token(message)?;
    blocked
        .iter()
        .find(|entry| entry.eq_ignore_ascii_case(&token))
        .cloned()
}

/// Applies a blacklist or whitelist command filter to a raw command line.
#[must_use]
pub fn filtered_command(
    mode: CommandFilterMode,
    blocked: &[String],
    allowed: &[String],
    message: &str,
) -> Option<String> {
    let token = command_token(message)?;
    match mode {
        CommandFilterMode::Blacklist => blocked
            .iter()
            .find(|entry| entry.eq_ignore_ascii_case(&token))
            .cloned(),
        CommandFilterMode::Whitelist => {
            if allowed
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(&token))
            {
                None
            } else {
                Some(token)
            }
        }
    }
}

/// Rounds remaining milliseconds up to whole seconds, minimum one.
#[must_use]
pub fn remaining_seconds(remaining_ms: u64) -> u64 {
    remaining_ms.div_ceil(1_000).max(1)
}

/// Human-readable penalty label used in notices and audit records.
#[must_use]
pub fn penalty_label(penalty: CombatLogPenalty) -> &'static str {
    penalty.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_token_strips_slash_namespace_and_arguments() {
        assert_eq!(command_token("/spawn").as_deref(), Some("spawn"));
        assert_eq!(
            command_token("  /minecraft:home forest ").as_deref(),
            Some("home")
        );
        assert_eq!(command_token("   "), None);
    }

    #[test]
    fn blocked_command_matches_only_configured_labels() {
        let blocked = vec!["spawn".to_owned(), "home".to_owned()];
        assert_eq!(
            blocked_command(&blocked, "/spawn now").as_deref(),
            Some("spawn")
        );
        assert_eq!(blocked_command(&blocked, "/tp 1 2 3"), None);
    }

    #[test]
    fn command_filter_supports_blacklist_and_whitelist() {
        let blocked = vec!["spawn".to_owned()];
        let allowed = vec!["msg".to_owned()];
        assert_eq!(
            filtered_command(CommandFilterMode::Blacklist, &blocked, &allowed, "/spawn").as_deref(),
            Some("spawn")
        );
        assert_eq!(
            filtered_command(CommandFilterMode::Blacklist, &blocked, &allowed, "/msg hi"),
            None
        );
        assert_eq!(
            filtered_command(CommandFilterMode::Whitelist, &blocked, &allowed, "/msg hi"),
            None
        );
        assert_eq!(
            filtered_command(CommandFilterMode::Whitelist, &blocked, &allowed, "/home").as_deref(),
            Some("home")
        );
    }

    #[test]
    fn remaining_seconds_rounds_up() {
        assert_eq!(remaining_seconds(0), 1);
        assert_eq!(remaining_seconds(1), 1);
        assert_eq!(remaining_seconds(1_001), 2);
        assert_eq!(remaining_seconds(15_000), 15);
    }
}
