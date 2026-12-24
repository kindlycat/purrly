//! Chat commands typed in the message box (`/ban`, `/unban`, `/timeout`, …).
//!
//! Twitch's IRC server no longer executes chat commands sent as PRIVMSG text
//! (it answers "Unrecognized command"), so moderation commands are parsed
//! here and run through the Helix API.

/// A parsed chat command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatCommand {
    /// `/ban <user> [reason]`
    Ban {
        user: String,
        reason: Option<String>,
    },
    /// `/unban <user>` (also `/untimeout <user>`)
    Unban { user: String },
    /// `/timeout <user> [duration] [reason]`; `duration_secs` is `None` when
    /// omitted (Twitch's default timeout).
    Timeout {
        user: String,
        duration_secs: Option<u64>,
        reason: Option<String>,
    },
    /// `/delete <msg-id>`
    Delete { msg_id: String },
    /// `/me <text>` — an ordinary chat message.
    Me(String),
    /// `/pasta <query>` — search copypastas and open a picker popup.
    Pasta { query: String },
    /// `/pastaadd` — open the copypasta submission page in the browser.
    PastaAdd,
    /// A command that lacks what it needs; how it is to be written.
    Usage(&'static str),
    /// Anything else starting with `/`; the name is the command as typed.
    Unknown(String),
}

/// Parses a `/command` line. `None` when `text` is not a command (does not
/// start with `/` followed by a letter; `//text` is the escape for a literal
/// message).
pub fn parse_command(text: &str) -> Option<ChatCommand> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix('/')?;
    let name = rest.split(char::is_whitespace).next()?;
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let name_lower = name.to_ascii_lowercase();
    let args_str = rest[name.len()..].trim();
    let usage = match name_lower.as_str() {
        "ban" => "/ban <user> [reason]",
        "unban" => "/unban <user>",
        "untimeout" => "/untimeout <user>",
        "timeout" => "/timeout <user> [duration] [reason]",
        "delete" => "/delete <message id>",
        "me" => "/me <text>",
        "pasta" => "/pasta <query>",
        _ => "",
    };
    // Not sent as a message: everybody would see the attempt.
    if args_str.is_empty() && !usage.is_empty() {
        return Some(ChatCommand::Usage(usage));
    }
    let mut args = args_str.split_whitespace();
    match name_lower.as_str() {
        "ban" => {
            let user = args.next()?.trim_start_matches('@').to_lowercase();
            let reason = joined_rest(args);
            Some(ChatCommand::Ban { user, reason })
        }
        "unban" | "untimeout" => {
            let user = args.next()?.trim_start_matches('@').to_lowercase();
            Some(ChatCommand::Unban { user })
        }
        "timeout" => {
            let user = args.next()?.trim_start_matches('@').to_lowercase();
            let mut duration_secs = None;
            let mut reason_parts: Vec<&str> = Vec::new();
            for arg in args {
                if duration_secs.is_none()
                    && reason_parts.is_empty()
                    && let Some(secs) = parse_duration(arg)
                {
                    duration_secs = Some(secs);
                } else {
                    reason_parts.push(arg);
                }
            }
            let reason = if reason_parts.is_empty() {
                None
            } else {
                Some(reason_parts.join(" "))
            };
            Some(ChatCommand::Timeout {
                user,
                duration_secs,
                reason,
            })
        }
        "delete" => {
            let msg_id = args.next()?.to_string();
            Some(ChatCommand::Delete { msg_id })
        }
        "me" => Some(ChatCommand::Me(args_str.to_string())),
        "pasta" => Some(ChatCommand::Pasta {
            query: args_str.to_string(),
        }),
        "pastaadd" => Some(ChatCommand::PastaAdd),
        _ => Some(ChatCommand::Unknown(format!("/{name}"))),
    }
}

fn joined_rest<'a>(parts: impl Iterator<Item = &'a str>) -> Option<String> {
    let joined = parts.collect::<Vec<_>>().join(" ");
    (!joined.is_empty()).then_some(joined)
}

/// Parses a timeout duration: a bare number of seconds, or numbers with a unit
/// (`s`, `m`, `h`, `d`, `w`) that add up (`1h30m`), like Twitch's durations.
pub fn parse_duration(s: &str) -> Option<u64> {
    let mut rest = s.trim();
    if let Ok(secs) = rest.parse() {
        return Some(secs);
    }
    let mut total: u64 = 0;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let (number, tail) = rest.split_at(digits);
        let unit = tail.chars().next()?;
        let secs = match unit.to_ascii_lowercase() {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86400,
            'w' => 604800,
            _ => return None,
        };
        let number: u64 = number.parse().ok()?;
        total = total.saturating_add(number.saturating_mul(secs));
        rest = &tail[unit.len_utf8()..];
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
            Some(ChatCommand::Usage("/pasta <query>"))
        );
        assert_eq!(parse_command("/pastaadd"), Some(ChatCommand::PastaAdd));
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
        for text in [
            "/ban",
            "/ban ",
            "/UNBAN",
            "/untimeout",
            "/timeout",
            "/delete",
            "/me",
        ] {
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
    fn parses_delete_and_unknown_and_plain() {
        assert_eq!(
            parse_command("/delete abc-123"),
            Some(ChatCommand::Delete {
                msg_id: "abc-123".into()
            })
        );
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
