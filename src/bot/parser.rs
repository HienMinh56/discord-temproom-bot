const MAX_DISCORD_CHANNEL_NAME_CHARS: usize = 100;

/// Parsed metadata extracted from an admin-configured trigger voice channel name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerSpec {
    pub topic_tag: String,
    pub is_support: bool,
}

/// Parses a voice channel name matching `Create <topic> room` (case-insensitive) with zero allocation on non-matches.
pub fn parse_trigger_channel(channel_name: &str) -> Option<TriggerSpec> {
    let trimmed = channel_name
        .trim_matches(|c: char| !c.is_alphanumeric() && c != '[' && c != ']')
        .trim();

    // Minimum valid pattern is "Create X room" (13 bytes); bot-created rooms always start with '['.
    if trimmed.len() <= 12 || trimmed.starts_with('[') {
        return None;
    }

    let (head, rest) = trimmed.split_at_checked(7)?;
    let (middle, tail) = rest.split_at_checked(rest.len() - 5)?;
    if !head.eq_ignore_ascii_case("create ") || !tail.eq_ignore_ascii_case(" room") {
        return None;
    }

    let topic_tag = format_topic_title(middle.trim());
    if topic_tag.is_empty() {
        return None;
    }

    let is_support = topic_tag
        .as_bytes()
        .windows(7)
        .any(|w| w.eq_ignore_ascii_case(b"support"));

    Some(TriggerSpec {
        topic_tag,
        is_support,
    })
}

/// Formats the temporary voice room title `[<Topic>] <User>'s room` within Discord's 100-char limit.
pub fn format_temp_room_name(topic_tag: &str, user_display_name: &str) -> String {
    let clean_user = user_display_name.trim();
    let user = if clean_user.is_empty() { "Member" } else { clean_user };

    let full = format!("[{topic_tag}] {user}'s room");
    if full.chars().count() <= MAX_DISCORD_CHANNEL_NAME_CHARS {
        return full;
    }

    let overhead = topic_tag.chars().count() + "[] 's room".len();
    let max_user_chars = MAX_DISCORD_CHANNEL_NAME_CHARS.saturating_sub(overhead).max(1);
    let shortened: String = user.chars().take(max_user_chars).collect();
    format!("[{topic_tag}] {shortened}'s room")
}

/// Formats a duration in seconds into a concise English human-readable string (e.g., `29m 45s`).
pub fn format_duration_en(total_secs: u64) -> String {
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins > 0 {
        format!("{mins}m {secs:02}s")
    } else {
        format!("{secs}s")
    }
}

/// Normalizes whitespace and capitalizes each word's leading character while preserving uppercase acronyms.
fn format_topic_title(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        if word.len() > 1 && word.chars().all(|c| !c.is_alphabetic() || c.is_uppercase()) {
            out.push_str(word);
        } else if let Some(first) = word.chars().next() {
            for upper in first.to_uppercase() {
                out.push(upper);
            }
            let rest = &word[first.len_utf8()..];
            for ch in rest.chars().flat_map(char::to_lowercase) {
                out.push(ch);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies case-insensitive parsing of standard, Unicode-prefixed, and support trigger channel names.
    #[test]
    fn parses_trigger_channels_accurately() {
        assert_eq!(
            parse_trigger_channel("Create gaming room"),
            Some(TriggerSpec {
                topic_tag: "Gaming".to_string(),
                is_support: false,
            })
        );

        assert_eq!(
            parse_trigger_channel("➕ Create VIP Support Room !!"),
            Some(TriggerSpec {
                topic_tag: "VIP Support".to_string(),
                is_support: true,
            })
        );

        assert_eq!(parse_trigger_channel("[Gaming] Minh's room"), None);
        assert_eq!(parse_trigger_channel("Phòng nói chuyện chung"), None);
        assert_eq!(parse_trigger_channel("Create room"), None);
    }

    /// Verifies room name formatting and Discord 100-character safety truncation.
    #[test]
    fn formats_temp_room_titles_within_limits() {
        assert_eq!(
            format_temp_room_name("Gaming", "Minh"),
            "[Gaming] Minh's room"
        );

        let long_user = "A".repeat(120);
        let formatted = format_temp_room_name("Support", &long_user);
        assert!(formatted.chars().count() <= MAX_DISCORD_CHANNEL_NAME_CHARS);
        assert!(formatted.starts_with("[Support] "));
        assert!(formatted.ends_with("'s room"));
    }
}
