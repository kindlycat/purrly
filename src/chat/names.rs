//! How the names of users are shown.

/// Which names are shown of a user whose display name is not just their login
/// in other case, such as a Japanese one. Of others it is the display name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NameStyle {
    /// As on Twitch: `太郎 (taro123)`.
    #[default]
    Both,
    /// `太郎`
    DisplayName,
    /// `taro123`
    Login,
}

impl NameStyle {
    pub const ALL: [NameStyle; 3] = [NameStyle::Both, NameStyle::DisplayName, NameStyle::Login];

    /// The style chosen in the settings.
    pub fn current() -> NameStyle {
        Self::from_key(&crate::config::settings().name_style)
    }

    /// The label shown in the settings dropdown.
    pub fn label(self) -> &'static str {
        match self {
            NameStyle::Both => "Display name (login)",
            NameStyle::DisplayName => "Display name",
            NameStyle::Login => "Login",
        }
    }

    /// The setting value of this style.
    pub fn key(self) -> &'static str {
        match self {
            NameStyle::Both => "both",
            NameStyle::DisplayName => "display_name",
            NameStyle::Login => "login",
        }
    }

    /// Parses a setting value; unknown values fall back to the default.
    pub fn from_key(key: &str) -> NameStyle {
        Self::ALL
            .into_iter()
            .find(|style| style.key() == key)
            .unwrap_or_default()
    }

    /// The name to show for a user.
    pub fn full(self, display_name: &str, login: &str) -> String {
        let short = self.short(display_name, login);
        if self == NameStyle::Both && is_localized(display_name, login) {
            format!("{short} ({login})")
        } else {
            short.to_string()
        }
    }

    /// A single name, for mentions and where there is little space.
    pub fn short<'a>(self, display_name: &'a str, login: &'a str) -> &'a str {
        let use_login = self == NameStyle::Login && is_localized(display_name, login);
        if display_name.is_empty() || use_login {
            login
        } else {
            display_name
        }
    }
}

/// Whether the names differ in more than case.
fn is_localized(display_name: &str, login: &str) -> bool {
    !display_name.is_empty()
        && !login.is_empty()
        && display_name.to_lowercase() != login.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::NameStyle;

    #[test]
    fn shows_a_localized_name_in_each_style() {
        let names = |style: NameStyle| {
            let full = style.full("太郎", "taro123");
            (full, style.short("太郎", "taro123"))
        };
        assert_eq!(names(NameStyle::Both), ("太郎 (taro123)".into(), "太郎"));
        assert_eq!(names(NameStyle::DisplayName), ("太郎".into(), "太郎"));
        assert_eq!(names(NameStyle::Login), ("taro123".into(), "taro123"));
    }

    #[test]
    fn other_names_look_the_same_in_every_style() {
        for style in NameStyle::ALL {
            assert_eq!(style.full("KindlyCat", "kindlycat"), "KindlyCat");
            assert_eq!(style.short("KindlyCat", "kindlycat"), "KindlyCat");
            // One of them is unknown.
            assert_eq!(style.full("太郎", ""), "太郎");
            assert_eq!(style.full("", "taro123"), "taro123");
        }
    }

    #[test]
    fn keys_lead_back_to_their_style() {
        for style in NameStyle::ALL {
            assert_eq!(NameStyle::from_key(style.key()), style);
        }
        assert_eq!(NameStyle::from_key("?"), NameStyle::Both);
        let default = crate::config::Settings::default().name_style;
        assert_eq!(default, NameStyle::default().key());
    }
}
