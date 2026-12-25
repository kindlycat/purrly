//! The commands there are, as the message box's autocomplete lists them.

use Access::{Broadcaster, Everyone, Moderator};

/// Who a command is offered to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Everyone,
    /// Those who moderate the channel, its broadcaster included.
    Moderator,
    Broadcaster,
}

pub struct CommandInfo {
    /// The name, without the slash.
    pub name: &'static str,
    /// What follows the name: required arguments are in `<>`, optional ones in
    /// `[]`. Empty when it takes none.
    pub args: &'static str,
    pub description: &'static str,
    pub access: Access,
    /// The permission (OAuth scope) Twitch asks for; empty when none is needed.
    pub scope: &'static str,
}

impl CommandInfo {
    /// How the command is to be written.
    pub fn usage(&self) -> String {
        format!("/{} {}", self.name, self.args).trim_end().into()
    }
}

const fn command(
    name: &'static str,
    args: &'static str,
    description: &'static str,
    access: Access,
    scope: &'static str,
) -> CommandInfo {
    CommandInfo {
        name,
        args,
        description,
        access,
        scope,
    }
}

const ANNOUNCEMENTS: &str = "moderator:manage:announcements";
const BANS: &str = "moderator:manage:banned_users";
const BLOCKS: &str = "user:manage:blocked_users";
const BROADCAST: &str = "channel:manage:broadcast";
const CHAT_SETTINGS: &str = "moderator:manage:chat_settings";
const MODERATORS: &str = "channel:manage:moderators";
const RAIDS: &str = "channel:manage:raids";
const SHIELD: &str = "moderator:manage:shield_mode";
const SUSPICIOUS: &str = "moderator:manage:suspicious_users";
const VIPS: &str = "channel:manage:vips";

/// Every command, in the order they are listed.
#[rustfmt::skip]
pub const COMMANDS: &[CommandInfo] = &[
    command("me", "<text>", "Send an action, such as “/me waves”", Everyone, ""),
    command("w", "<user> <message>", "Send a private whisper", Everyone, "user:manage:whispers"),
    command("block", "<user>", "Hide a user's messages and stop their whispers", Everyone, BLOCKS),
    command("unblock", "<user>", "Allow a user's messages and whispers again", Everyone, BLOCKS),
    command("color", "<name or #hex>", "Change the color of your name (hex needs Prime or Turbo)", Everyone, "user:manage:chat_color"),
    command("pasta", "<query>", "Search copypastas", Everyone, ""),
    command("pastaadd", "", "Submit a copypasta in the browser", Everyone, ""),

    command("timeout", "<user> [duration] [reason]", "Mute a user for a while (10m by default)", Moderator, BANS),
    command("untimeout", "<user>", "End a user's timeout", Moderator, BANS),
    command("ban", "<user> [reason]", "Ban a user from the chat", Moderator, BANS),
    command("unban", "<user>", "Lift a user's ban", Moderator, BANS),
    command("warn", "<user> <reason>", "Warn a user, who must accept it to chat again", Moderator, "moderator:manage:warnings"),
    command("monitor", "<user>", "Mark a suspicious user's messages for moderators", Moderator, SUSPICIOUS),
    command("unmonitor", "<user>", "Stop monitoring a user", Moderator, SUSPICIOUS),
    command("restrict", "<user>", "Show a user's messages only to moderators", Moderator, SUSPICIOUS),
    command("unrestrict", "<user>", "Show a user's messages to everyone again", Moderator, SUSPICIOUS),
    command("clear", "", "Clear the chat for everyone but moderators", Moderator, "moderator:manage:chat_messages"),
    command("shield", "", "Turn on Shield Mode to stop a wave of harassment", Moderator, SHIELD),
    command("shieldoff", "", "Turn off Shield Mode", Moderator, SHIELD),
    command("slow", "[seconds]", "Limit how often users can write (every 30s by default)", Moderator, CHAT_SETTINGS),
    command("slowoff", "", "Turn off slow mode", Moderator, CHAT_SETTINGS),
    command("followers", "[duration]", "Only let followers chat, of at least this long (10m, 1d, 1mo)", Moderator, CHAT_SETTINGS),
    command("followersoff", "", "Let users chat without following", Moderator, CHAT_SETTINGS),
    command("subscribers", "", "Only let subscribers chat", Moderator, CHAT_SETTINGS),
    command("subscribersoff", "", "Let users chat without subscribing", Moderator, CHAT_SETTINGS),
    command("emoteonly", "", "Only allow Twitch emotes in messages", Moderator, CHAT_SETTINGS),
    command("emoteonlyoff", "", "Allow text in messages again", Moderator, CHAT_SETTINGS),
    command("uniquechat", "", "Don't allow repeated messages", Moderator, CHAT_SETTINGS),
    command("uniquechatoff", "", "Allow repeated messages again", Moderator, CHAT_SETTINGS),
    command("announce", "<message>", "Highlight a message in the channel's color", Moderator, ANNOUNCEMENTS),
    command("announceblue", "<message>", "Highlight a message in blue", Moderator, ANNOUNCEMENTS),
    command("announcegreen", "<message>", "Highlight a message in green", Moderator, ANNOUNCEMENTS),
    command("announceorange", "<message>", "Highlight a message in orange", Moderator, ANNOUNCEMENTS),
    command("announcepurple", "<message>", "Highlight a message in purple", Moderator, ANNOUNCEMENTS),
    command("shoutout", "<user>", "Suggest that viewers follow another streamer", Moderator, "moderator:manage:shoutouts"),

    command("raid", "<channel>", "Send your viewers to another channel", Broadcaster, RAIDS),
    command("unraid", "", "Cancel a raid that has not started yet", Broadcaster, RAIDS),
    command("commercial", "[seconds]", "Run an ad break of 30 to 180 seconds (30 by default)", Broadcaster, "channel:edit:commercial"),
    command("marker", "[description]", "Mark this moment of the stream for editing later", Broadcaster, BROADCAST),
    command("title", "<title>", "Change the title of your stream", Broadcaster, BROADCAST),
    command("category", "<category>", "Change the category of your stream", Broadcaster, BROADCAST),
    command("mod", "<user>", "Make a user a moderator", Broadcaster, MODERATORS),
    command("unmod", "<user>", "Take moderator status from a user", Broadcaster, MODERATORS),
    command("mods", "", "List the moderators of your channel", Broadcaster, MODERATORS),
    command("vip", "<user>", "Make a user a VIP", Broadcaster, VIPS),
    command("unvip", "<user>", "Take VIP status from a user", Broadcaster, VIPS),
    command("vips", "", "List the VIPs of your channel", Broadcaster, VIPS),
];

/// The command called `name` (without the slash, in any case).
pub fn command_info(name: &str) -> Option<&'static CommandInfo> {
    COMMANDS.iter().find(|c| c.name.eq_ignore_ascii_case(name))
}
