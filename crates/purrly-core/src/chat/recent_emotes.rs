//! The emotes last sent in each channel.

use crate::twitch::EmoteRegistry;

/// How many are kept for a channel.
pub const MAX_RECENT_EMOTES: usize = 42;

/// The names of the emotes in `text`, a message being sent, each once. A
/// command other than `/me` is not a message.
pub fn emotes_in<'a>(text: &'a str, registry: &EmoteRegistry) -> Vec<&'a str> {
    if text.starts_with('/') && !text.starts_with("/me ") {
        return Vec::new();
    }
    let mut names: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        let is_emote = registry.get(word).is_some_and(|e| e.effect.is_none());
        if is_emote && !names.contains(&word) {
            names.push(word);
        }
    }
    names
}

/// Puts `used` at the front of `recent`, latest first, and drops the oldest
/// ones over the limit.
pub fn add(recent: &mut Vec<String>, used: &[&str]) {
    recent.retain(|name| !used.contains(&name.as_str()));
    recent.splice(0..0, used.iter().map(|name| name.to_string()));
    recent.truncate(MAX_RECENT_EMOTES);
}

#[cfg(test)]
mod tests {
    use super::{MAX_RECENT_EMOTES, add, emotes_in};
    use crate::twitch::EmoteRegistry;

    #[test]
    fn finds_the_emotes_of_a_message() {
        let emote = |name: &str| crate::emotes::Emote {
            id: name.into(),
            name: name.into(),
            url: String::new(),
            width: 32,
            height: 32,
            zero_width: false,
            source: Some(crate::emotes::EmoteSource::SevenTv),
            effect: None,
        };
        let mut registry = EmoteRegistry::default();
        registry.insert_third_party(vec![emote("Pog"), emote("Kappa")]);
        let found = |text| emotes_in(text, &registry);
        assert_eq!(found("Kappa hi Pog Kappa pog"), ["Kappa", "Pog"]);
        assert_eq!(found("/me Pog"), ["Pog"]);
        assert!(found("/ban Kappa").is_empty());
    }

    #[test]
    fn latest_are_first_once_and_old_ones_dropped() {
        let mut recent = Vec::new();
        add(&mut recent, &["a", "b"]);
        add(&mut recent, &["c", "b"]);
        assert_eq!(recent, ["c", "b", "a"]);
        for i in 0..MAX_RECENT_EMOTES {
            add(&mut recent, &[&i.to_string()]);
        }
        assert_eq!(recent.len(), MAX_RECENT_EMOTES);
        assert_eq!(recent[0], (MAX_RECENT_EMOTES - 1).to_string());
        assert!(!recent.contains(&"c".to_string()));
    }
}
