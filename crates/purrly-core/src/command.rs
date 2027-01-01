//! Chat commands typed in the message box (`/ban`, `/raid`, `/slow`, …).
//!
//! Twitch's IRC server no longer executes chat commands sent as PRIVMSG text
//! (it answers "Unrecognized command"), so they are parsed here and run
//! through the Helix API.

mod list;

pub use list::{Access, COMMANDS, CommandInfo, command_info};

/// A parsed chat command. Users are logins in lowercase, without `@`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatCommand {
    Ban {
        user: String,
        reason: Option<String>,
    },
    /// `/unban` and `/untimeout`
    Unban {
        user: String,
    },
    /// `duration_secs` is `None` when omitted (Twitch's default timeout).
    Timeout {
        user: String,
        duration_secs: Option<u64>,
        reason: Option<String>,
    },
    /// `/me <text>` — an ordinary chat message.
    Me(String),
    /// `/pasta <query>` — search copypastas and open a picker popup.
    Pasta {
        query: String,
    },
    /// `/pastaadd` — open the copypasta submission page in the browser.
    PastaAdd,
    Whisper {
        user: String,
        message: String,
    },
    Block {
        user: String,
    },
    Unblock {
        user: String,
    },
    /// A color name as Twitch's API spells it, or a hex code with its `#`.
    Color(String),
    Warn {
        user: String,
        reason: String,
    },
    Clear,
    Shield(bool),
    ChatMode(ChatMode),
    Announce {
        message: String,
        /// As Twitch's API spells it.
        color: &'static str,
    },
    Shoutout {
        user: String,
    },
    Raid {
        user: String,
    },
    Unraid,
    /// An ad break of this many seconds.
    Commercial(u64),
    /// A stream marker with this description, which may be empty.
    Marker(String),
    Title(String),
    /// The name of a category.
    Category(String),
    /// Makes a user a moderator or VIP, or no longer one.
    SetRole {
        user: String,
        role: Role,
        grant: bool,
    },
    /// Lists the moderators or VIPs.
    ListRole(Role),
    /// Marks a user as suspicious, or with `None` no longer.
    Suspect {
        user: String,
        treatment: Option<Treatment>,
    },
    /// A command that lacks what it needs; how it is to be written.
    Usage(String),
    /// A command with an argument it can't take; what is wrong with it.
    Invalid(&'static str),
    /// Anything else starting with `/`; the name is the command as typed.
    Unknown(String),
}

impl ChatCommand {
    /// The name of the user the command is about.
    pub fn user_mut(&mut self) -> Option<&mut String> {
        use ChatCommand::*;
        match self {
            Ban { user, .. }
            | Timeout { user, .. }
            | Unban { user }
            | Whisper { user, .. }
            | Block { user }
            | Unblock { user }
            | Warn { user, .. }
            | Shoutout { user }
            | Raid { user }
            | SetRole { user, .. }
            | Suspect { user, .. } => Some(user),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Moderator,
    Vip,
}

/// What happens to the messages of a suspicious user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Treatment {
    /// They are marked for moderators.
    Monitor,
    /// Only moderators see them.
    Restrict,
}

/// A change of who may write what in a chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatMode {
    /// The seconds between a user's messages; `None` turns it off.
    Slow(Option<u64>),
    /// The minutes a user must have followed; `None` turns it off.
    Followers(Option<u64>),
    Subscribers(bool),
    EmoteOnly(bool),
    UniqueChat(bool),
}

/// The colors everybody may give their name, as Twitch's API spells them.
const NAME_COLORS: &[&str] = &[
    "blue",
    "blue_violet",
    "cadet_blue",
    "chocolate",
    "coral",
    "dodger_blue",
    "firebrick",
    "golden_rod",
    "green",
    "hot_pink",
    "orange_red",
    "red",
    "sea_green",
    "spring_green",
    "yellow_green",
];

/// The seconds an ad break may take.
const COMMERCIAL_LENGTHS: &[u64] = &[30, 60, 90, 120, 150, 180];

/// The longest time followers-only mode can ask for: 3 months, in minutes.
const MAX_FOLLOW_MINUTES: u64 = 129_600;

/// The name of the command in `text`, as typed but without the slash. `None`
/// when `text` is not a command (does not start with `/` followed by a letter;
/// `//text` is the escape for a literal message).
fn command_name(text: &str) -> Option<&str> {
    let name = text
        .trim()
        .strip_prefix('/')?
        .split(char::is_whitespace)
        .next()?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric())).then_some(name)
}

/// The listed command that `text` runs, if any.
pub fn typed_command(text: &str) -> Option<&'static CommandInfo> {
    command_info(command_name(text)?)
}

/// Parses a `/command` line. `None` when `text` is not a command.
pub fn parse_command(text: &str) -> Option<ChatCommand> {
    let name = command_name(text)?;
    let Some(info) = command_info(name) else {
        return Some(ChatCommand::Unknown(format!("/{name}")));
    };
    let args = text.trim()[1 + name.len()..].trim();
    // Never sent as a message: everybody would see the attempt.
    let usage = || ChatCommand::Usage(info.usage());
    if info.args.is_empty() && !args.is_empty() {
        return Some(usage());
    }
    Some(parse_args(info.name, args).unwrap_or_else(usage))
}

/// The command `name` with `args`; `None` when they are not what it takes.
fn parse_args(name: &str, args: &str) -> Option<ChatCommand> {
    use ChatCommand::*;
    let text = || (!args.is_empty()).then(|| args.to_string());
    let (first, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
    let rest = rest.trim_start();
    let user = || {
        let user = first.trim_start_matches('@').to_lowercase();
        (!user.is_empty()).then_some(user)
    };
    let announce = |color| {
        Some(Announce {
            message: text()?,
            color,
        })
    };
    let set_role = |role, grant| {
        Some(SetRole {
            user: user()?,
            role,
            grant,
        })
    };
    let suspect = |treatment| {
        Some(Suspect {
            user: user()?,
            treatment,
        })
    };
    Some(match name {
        "me" => Me(text()?),
        "pasta" => Pasta { query: text()? },
        "pastaadd" => PastaAdd,
        "w" => Whisper {
            user: user()?,
            message: some_text(rest)?,
        },
        "block" => Block { user: user()? },
        "unblock" => Unblock { user: user()? },
        "color" => match name_color(&text()?) {
            Some(color) => Color(color),
            None => Invalid(
                "Use a hex code such as #9146FF, or one of these colors: Blue, BlueViolet, \
                 CadetBlue, Chocolate, Coral, DodgerBlue, Firebrick, GoldenRod, Green, HotPink, \
                 OrangeRed, Red, SeaGreen, SpringGreen, YellowGreen.",
            ),
        },
        "ban" => Ban {
            user: user()?,
            reason: some_text(rest),
        },
        "unban" | "untimeout" => Unban { user: user()? },
        "timeout" => {
            let (duration, reason) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let duration_secs = parse_duration(duration);
            Timeout {
                user: user()?,
                duration_secs,
                reason: some_text(if duration_secs.is_some() {
                    reason
                } else {
                    rest
                }),
            }
        }
        "warn" => Warn {
            user: user()?,
            reason: some_text(rest)?,
        },
        "clear" => Clear,
        "shield" => Shield(true),
        "shieldoff" => Shield(false),
        "slow" if args.is_empty() => ChatMode(self::ChatMode::Slow(Some(30))),
        "slow" => match parse_duration(args)? {
            secs @ 3..=120 => ChatMode(self::ChatMode::Slow(Some(secs))),
            _ => Invalid("Slow mode takes 3 to 120 seconds."),
        },
        "slowoff" => ChatMode(self::ChatMode::Slow(None)),
        "followers" if args.is_empty() => ChatMode(self::ChatMode::Followers(Some(0))),
        "followers" => match parse_follow_minutes(args)? {
            minutes @ 0..=MAX_FOLLOW_MINUTES => ChatMode(self::ChatMode::Followers(Some(minutes))),
            _ => Invalid("Followers-only mode takes at most 3 months."),
        },
        "followersoff" => ChatMode(self::ChatMode::Followers(None)),
        "subscribers" => ChatMode(self::ChatMode::Subscribers(true)),
        "subscribersoff" => ChatMode(self::ChatMode::Subscribers(false)),
        "emoteonly" => ChatMode(self::ChatMode::EmoteOnly(true)),
        "emoteonlyoff" => ChatMode(self::ChatMode::EmoteOnly(false)),
        "uniquechat" => ChatMode(self::ChatMode::UniqueChat(true)),
        "uniquechatoff" => ChatMode(self::ChatMode::UniqueChat(false)),
        "announce" => announce("primary")?,
        "announceblue" => announce("blue")?,
        "announcegreen" => announce("green")?,
        "announceorange" => announce("orange")?,
        "announcepurple" => announce("purple")?,
        "shoutout" => Shoutout { user: user()? },
        "raid" => Raid { user: user()? },
        "unraid" => Unraid,
        "commercial" if args.is_empty() => Commercial(COMMERCIAL_LENGTHS[0]),
        "commercial" => match parse_duration(args)? {
            secs if COMMERCIAL_LENGTHS.contains(&secs) => Commercial(secs),
            _ => Invalid("An ad break takes 30, 60, 90, 120, 150 or 180 seconds."),
        },
        "marker" => Marker(args.to_string()),
        "title" => Title(text()?),
        "category" => Category(text()?),
        "mod" => set_role(Role::Moderator, true)?,
        "unmod" => set_role(Role::Moderator, false)?,
        "mods" => ListRole(Role::Moderator),
        "vip" => set_role(Role::Vip, true)?,
        "unvip" => set_role(Role::Vip, false)?,
        "vips" => ListRole(Role::Vip),
        "monitor" => suspect(Some(Treatment::Monitor))?,
        "restrict" => suspect(Some(Treatment::Restrict))?,
        "unmonitor" | "unrestrict" => suspect(None)?,
        _ => return None,
    })
}

fn some_text(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// `color` as Twitch's API takes it: a hex code, or a name however its words
/// are joined (`BlueViolet`, `blue_violet`, `blue violet`).
fn name_color(color: &str) -> Option<String> {
    let digits = color.strip_prefix('#').unwrap_or(color);
    if digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(format!("#{}", digits.to_ascii_uppercase()));
    }
    let letters = |name: &str| {
        name.chars()
            .filter(char::is_ascii_alphabetic)
            .collect::<String>()
            .to_ascii_lowercase()
    };
    NAME_COLORS
        .iter()
        .find(|name| letters(name) == letters(color))
        .map(|name| name.to_string())
}

/// The timeouts that are offered to moderators, as they are written and in
/// seconds.
pub const TIMEOUTS: [(&str, u64); 8] = [
    ("1s", 1),
    ("10s", 10),
    ("1m", 60),
    ("10m", 600),
    ("30m", 1800),
    ("1h", 3600),
    ("2h", 7200),
    ("3h", 10800),
];

/// The longest timeout that Twitch takes: two weeks.
const MAX_TIMEOUT_SECS: u64 = 14 * 24 * 60 * 60;

/// The seconds of a typed timeout, as for [`parse_duration`]. `None` if it is no
/// duration that Twitch takes.
pub fn parse_timeout(typed: &str) -> Option<u64> {
    parse_duration(typed).filter(|secs| (1..=MAX_TIMEOUT_SECS).contains(secs))
}

/// Parses a timeout duration: a bare number of seconds, or numbers with a unit
/// (`s`, `m`, `h`, `d`, `w`) that add up (`1h30m`), like Twitch's durations.
pub fn parse_duration(s: &str) -> Option<u64> {
    s.trim().parse().ok().or_else(|| add_units(s, false))
}

/// Parses how long users must have followed, in minutes: a bare number of
/// minutes, or like [`parse_duration`] with `mo` for months of 30 days.
fn parse_follow_minutes(s: &str) -> Option<u64> {
    s.trim()
        .parse()
        .ok()
        .or_else(|| Some(add_units(s, true)?.div_ceil(60)))
}

/// The seconds that numbers with units add up to.
fn add_units(s: &str, months: bool) -> Option<u64> {
    let mut rest = s.trim();
    let mut total: u64 = 0;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let (number, tail) = rest.split_at(digits);
        let is_month = months
            && tail
                .get(..2)
                .is_some_and(|unit| unit.eq_ignore_ascii_case("mo"));
        let unit = tail.chars().next()?;
        let (secs, len) = match unit.to_ascii_lowercase() {
            _ if is_month => (30 * 86400, 2),
            's' => (1, 1),
            'm' => (60, 1),
            'h' => (3600, 1),
            'd' => (86400, 1),
            'w' => (604800, 1),
            _ => return None,
        };
        let number: u64 = number.parse().ok()?;
        total = total.saturating_add(number.saturating_mul(secs));
        rest = &tail[len..];
    }
    (!s.trim().is_empty()).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ban_with_reason() {
        assert_eq!(
            parse_command("/ban BadUser spam and stuff"),
            Some(ChatCommand::Ban {
                user: "baduser".into(),
                reason: Some("spam and stuff".into()),
            })
        );
    }

    #[test]
    fn parses_pasta() {
        assert_eq!(
            parse_command("/pasta hello world"),
            Some(ChatCommand::Pasta {
                query: "hello world".into()
            })
        );
        assert_eq!(
            parse_command("/pasta"),
            Some(ChatCommand::Usage("/pasta <query>".into()))
        );
        assert_eq!(parse_command("/pastaadd"), Some(ChatCommand::PastaAdd));
    }

    /// Neither unknown nor lacking anything.
    fn runs(text: &str) -> bool {
        !matches!(
            parse_command(text),
            None | Some(ChatCommand::Unknown(_) | ChatCommand::Usage(_) | ChatCommand::Invalid(_))
        )
    }

    #[test]
    fn every_listed_command_is_parsed() {
        for info in COMMANDS {
            let name = info.name;
            assert_eq!(
                runs(&format!("/{name}")),
                !info.args.contains('<'),
                "{name}"
            );
            let example = match name {
                "color" => "red",
                "slow" | "commercial" => "60",
                "followers" => "1d",
                _ => "some text",
            };
            // One without arguments must not run by mistake: `/shield off`.
            assert_eq!(
                runs(&format!("/{name} {example}")),
                !info.args.is_empty(),
                "{name}"
            );
        }
    }

    #[test]
    fn listed_commands_can_be_permitted() {
        for info in COMMANDS {
            let scopes: Vec<_> = crate::twitch::oauth::SCOPES.split(' ').collect();
            assert!(
                info.scope.is_empty() || scopes.contains(&info.scope),
                "{}",
                info.name
            );
        }
    }

    #[test]
    fn a_whisper_or_warning_needs_its_text() {
        assert_eq!(
            parse_command("/w @Bob  hi  there"),
            Some(ChatCommand::Whisper {
                user: "bob".into(),
                message: "hi  there".into()
            })
        );
        for text in ["/w bob", "/w", "/warn bob ", "/ban @"] {
            assert!(
                matches!(parse_command(text), Some(ChatCommand::Usage(_))),
                "{text}"
            );
        }
    }

    #[test]
    fn parses_name_colors() {
        for text in [
            "/color BlueViolet",
            "/color blue_violet",
            "/color Blue Violet",
        ] {
            assert_eq!(
                parse_command(text),
                Some(ChatCommand::Color("blue_violet".into()))
            );
        }
        for text in ["/color #9146ff", "/color 9146FF"] {
            assert_eq!(
                parse_command(text),
                Some(ChatCommand::Color("#9146FF".into()))
            );
        }
        for text in ["/color #914", "/color pinkish", "/color ##"] {
            assert!(
                matches!(parse_command(text), Some(ChatCommand::Invalid(_))),
                "{text}"
            );
        }
    }

    #[test]
    fn parses_chat_modes() {
        let mode = |text: &str| match parse_command(text) {
            Some(ChatCommand::ChatMode(mode)) => Some(mode),
            _ => None,
        };
        assert_eq!(mode("/slow"), Some(ChatMode::Slow(Some(30))));
        assert_eq!(mode("/slow 2m"), Some(ChatMode::Slow(Some(120))));
        assert_eq!(mode("/slow 2"), None);
        assert_eq!(mode("/slow off"), None);
        assert_eq!(mode("/slowoff"), Some(ChatMode::Slow(None)));
        for (time, minutes) in [
            ("", 0),
            ("10", 10),
            ("30s", 1),
            ("10m", 10),
            ("1h", 60),
            ("1d", 1440),
            ("1w", 10_080),
            ("1mo", 43_200),
            ("3MO", 129_600),
            ("1mo1d", 44_640),
        ] {
            assert_eq!(
                mode(&format!("/followers {time}")),
                Some(ChatMode::Followers(Some(minutes))),
                "{time}"
            );
        }
        assert_eq!(mode("/followers 4mo"), None);
        assert_eq!(mode("/followers soon"), None);
        // A timeout has no months.
        assert_eq!(parse_duration("1mo"), None);
    }

    #[test]
    fn ad_breaks_have_fixed_lengths() {
        assert_eq!(
            parse_command("/commercial"),
            Some(ChatCommand::Commercial(30))
        );
        assert_eq!(
            parse_command("/commercial 180"),
            Some(ChatCommand::Commercial(180))
        );
        assert!(matches!(
            parse_command("/commercial 45"),
            Some(ChatCommand::Invalid(_))
        ));
    }

    #[test]
    fn parses_unban() {
        assert_eq!(
            parse_command("/unban @baduser"),
            Some(ChatCommand::Unban {
                user: "baduser".into()
            })
        );
    }

    #[test]
    fn parses_timeout_duration_and_reason() {
        assert_eq!(
            parse_command("/timeout bob 10m spam"),
            Some(ChatCommand::Timeout {
                user: "bob".into(),
                duration_secs: Some(600),
                reason: Some("spam".into()),
            })
        );
        assert_eq!(
            parse_command("/timeout bob 60"),
            Some(ChatCommand::Timeout {
                user: "bob".into(),
                duration_secs: Some(60),
                reason: None,
            })
        );
        assert_eq!(
            parse_command("/timeout bob"),
            Some(ChatCommand::Timeout {
                user: "bob".into(),
                duration_secs: None,
                reason: None,
            })
        );
    }

    #[test]
    fn durations_add_up() {
        assert_eq!(parse_duration("90"), Some(90));
        assert_eq!(parse_duration("90m"), Some(5400));
        assert_eq!(parse_duration("1h30m"), Some(5400));
        assert_eq!(parse_duration("1D12H"), Some(129_600));
        assert_eq!(parse_duration("1w2d3h4m5s"), Some(788_645));
        for reason in ["", "m", "1h30", "h1", "1x", "1h-", "spam", "1ч", "-5"] {
            assert_eq!(parse_duration(reason), None, "{reason}");
        }
        assert_eq!(
            parse_command("/timeout bob 1h30m spam"),
            Some(ChatCommand::Timeout {
                user: "bob".into(),
                duration_secs: Some(5400),
                reason: Some("spam".into()),
            })
        );
    }

    #[test]
    fn a_command_without_its_arguments_is_not_a_message() {
        for text in ["/ban", "/ban ", "/UNBAN", "/untimeout", "/timeout", "/me"] {
            assert!(
                matches!(parse_command(text), Some(ChatCommand::Usage(_))),
                "{text}"
            );
        }
        assert_eq!(
            parse_command("/me waves"),
            Some(ChatCommand::Me("waves".into()))
        );
    }

    #[test]
    fn parses_unknown_and_plain() {
        assert_eq!(
            parse_command("/foo bar"),
            Some(ChatCommand::Unknown("/foo".into()))
        );
        assert_eq!(parse_command("hello"), None);
        assert_eq!(parse_command("//not a command"), None);
    }

    #[test]
    fn a_space_after_the_slash_is_not_a_command() {
        assert_eq!(parse_command("/"), None);
        assert_eq!(parse_command("/ ban bob"), None);
        assert_eq!(parse_command("/\u{a0}ban bob"), None);
        assert_eq!(parse_command("/\u{3000}a"), None);
        // A multi-byte space after the name separates it like any other.
        assert_eq!(
            parse_command("/ban\u{3000}bob"),
            Some(ChatCommand::Ban {
                user: "bob".into(),
                reason: None,
            })
        );
    }
}
