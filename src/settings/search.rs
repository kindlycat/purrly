//! Searching the settings: what is typed in the sidebar, and which rows it
//! finds.

/// The words typed in the search field.
pub(super) struct Query(Vec<String>);

impl Query {
    /// `None` when nothing is typed.
    pub(super) fn new(text: &str) -> Option<Self> {
        let words: Vec<String> = normalize(text)
            .split_whitespace()
            .map(String::from)
            .collect();
        (!words.is_empty()).then_some(Self(words))
    }

    /// Whether every word is somewhere in `text`, in any order.
    pub(super) fn matches(&self, text: &str) -> bool {
        let text = normalize(text);
        self.0.iter().all(|word| text.contains(word.as_str()))
    }
}

/// Ignores case, and the two spellings of "colour".
fn normalize(text: &str) -> String {
    text.to_lowercase().replace("colour", "color")
}

#[cfg(test)]
mod tests {
    use super::Query;

    fn finds(query: &str, text: &str) -> bool {
        Query::new(query).unwrap().matches(text)
    }

    #[test]
    fn nothing_typed_is_no_query() {
        assert!(Query::new("").is_none());
        assert!(Query::new("  ").is_none());
    }

    #[test]
    fn all_words_have_to_match() {
        let text = "Chat Mention sound Volume";
        assert!(finds("volume", text));
        assert!(finds("  VOL  sound ", text));
        assert!(!finds("volume font", text));
    }

    #[test]
    fn colour_is_found_in_both_spellings() {
        assert!(finds("colour", "Alternating background colors"));
        assert!(finds("color", "Colour overrides"));
    }
}
