//! Running the chat commands typed in the message box.

use anyhow::{Result, anyhow, bail};
use gpui_kit::*;
use serde_json::json;

use super::App;
use super::account::account_id;
use super::compose::send_to_chat;
use super::moderation::{user_id_of, user_named};
use crate::chat::ChatTab;
use crate::command::{ChatCommand, ChatMode, CommandInfo, Role, Treatment};
use crate::net::retry::StatusError;
use crate::twitch::Helix;

/// What a successful request leads to.
pub(super) enum Outcome {
    /// Nothing: Twitch tells the chat about it.
    Done,
    /// This notice in the tab.
    Notice(String),
    /// The message with this id is pinned now.
    Pinned(String),
    /// The pinned message with this id is unpinned at this time, in unix
    /// milliseconds, or when the stream ends.
    PinEnds(String, Option<u64>),
    /// The message with this id is not pinned any more.
    Unpinned(String),
    /// The user with this id and name was blocked, or no longer is.
    Blocked {
        id: String,
        name: String,
        blocked: bool,
    },
}

impl App {
    /// Runs the `/command` that was `typed` in the message box, of which `info`
    /// is the listed one. `/me` is sent as an ordinary message, most others go
    /// through the Helix API; an unknown or incomplete command is reported in
    /// the status bar. Returns whether it was run.
    pub(super) fn run_chat_command(
        &mut self,
        mut command: ChatCommand,
        info: Option<&'static CommandInfo>,
        typed: &str,
        tab: Entity<ChatTab>,
        cx: &mut Context<Self>,
    ) -> bool {
        let refusal = match &command {
            ChatCommand::Unknown(name) => Some(format!("Unrecognized command: {name}")),
            ChatCommand::Usage(usage) => Some(format!("Usage: {usage}")),
            ChatCommand::Invalid(problem) => Some(problem.to_string()),
            _ => None,
        };
        if refusal.is_some() {
            self.command_error = refusal;
            self.changed(cx);
            return false;
        }
        if let Some(info) = info
            && !self.may_run(info, &tab, cx)
        {
            return false;
        }
        if let Some(user) = command.user_mut()
            && let Some(login) = tab.read(cx).login_of(user)
        {
            *user = login.to_string();
        }
        let typed = Some(typed.to_string());
        let run = match command {
            // Twitch turns `/me` into a CTCP ACTION and echoes it back.
            ChatCommand::Me(text) => return send_to_chat(&format!("/me {text}"), &tab, cx),
            ChatCommand::Pasta { query } => {
                self.open_pasta_popup(query, cx);
                true
            }
            ChatCommand::PastaAdd => {
                cx.open_url("https://ext.rte.net.ru/pasta/add");
                true
            }
            ChatCommand::Ban { user, reason } => {
                self.run_ban_command(&tab, user, None, reason, typed, cx)
            }
            ChatCommand::Timeout {
                user,
                duration_secs,
                reason,
            } => {
                let secs = duration_secs.unwrap_or(600);
                self.run_ban_command(&tab, user, Some(secs), reason, typed, cx)
            }
            command => {
                let name = info.map_or("", |info| info.name);
                let helix = self.helix_or_notice(&format!("use /{name}"), &tab, cx);
                let signed_in = helix.is_some();
                if let Some(helix) = helix {
                    let failure = format!("/{name} failed");
                    self.request(
                        helix,
                        &tab,
                        failure,
                        typed,
                        cx,
                        async move |helix, channel, me| run(command, helix, channel, me).await,
                    );
                }
                signed_in
            }
        };
        self.changed(cx);
        run
    }

    /// Whether the user gave the app the permission a command needs, with a
    /// notice in the tab when not: a sign-in from before the app asked for it
    /// lacks it.
    fn may_run(
        &mut self,
        info: &CommandInfo,
        tab: &Entity<ChatTab>,
        cx: &mut Context<Self>,
    ) -> bool {
        let missing = !info.scope.is_empty()
            && self
                .config
                .tokens
                .as_ref()
                .is_some_and(|tokens| !tokens.allow(info.scope));
        if missing {
            let text = format!(
                "/{} needs a new permission: choose Re-authorize in the account menu.",
                info.name
            );
            tab.update(cx, |tab, cx| tab.add_notice(text, cx));
            self.changed(cx);
        }
        !missing
    }

    /// Runs `/ban` (duration `None`) or `/timeout` (`Some(secs)`) for `user`
    /// through the Helix bans API, reporting failures in the tab. `typed` is
    /// the command, if it was typed. Returns `false` when nobody is signed in.
    pub(super) fn run_ban_command(
        &mut self,
        tab: &Entity<ChatTab>,
        user: String,
        duration_secs: Option<u64>,
        reason: Option<String>,
        typed: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(helix) = self.helix_or_notice("moderate", tab, cx) else {
            return false;
        };
        let failure = format!("Failed to moderate {user}");
        self.request(
            helix,
            tab,
            failure,
            typed,
            cx,
            async move |helix, channel, me| {
                let target = user_id_of(helix, &user).await?;
                helix
                    .ban_chat_user(channel, me, &target, duration_secs, reason.as_deref())
                    .await?;
                Ok(Outcome::Done)
            },
        );
        true
    }

    /// Blocks the user `login`, or no longer, and tells so in the tab, like
    /// `/block` and `/unblock`.
    pub(super) fn change_blocked(
        &mut self,
        login: String,
        blocked: bool,
        tab: &Entity<ChatTab>,
        cx: &mut Context<Self>,
    ) {
        let verb = if blocked { "block" } else { "unblock" };
        let Some(helix) = self.helix_or_notice(verb, tab, cx) else {
            return;
        };
        let failure = format!("Failed to {verb} {login}");
        self.request(helix, tab, failure, None, cx, async move |helix, _, _| {
            block(helix, &login, blocked).await
        });
    }

    /// Makes a request in the tab's channel. `request` gets the ids of the
    /// channel and of the signed-in user; an error is shown in the tab after
    /// `failure`, and the command `typed` for it is not lost: it goes back to
    /// the message box, or into the notice when that is in use.
    pub(super) fn request(
        &mut self,
        helix: Helix,
        tab: &Entity<ChatTab>,
        failure: String,
        typed: Option<String>,
        cx: &mut Context<Self>,
        request: impl AsyncFnOnce(&Helix, &str, &str) -> Result<Outcome> + 'static,
    ) {
        let broadcaster_id = tab.read(cx).broadcaster_id.clone();
        let saved_id = self.config.user_id.clone();
        let sign_in = self.config.tokens.as_ref().map(|t| t.sign_in);
        let tab = tab.clone();
        cx.spawn(async move |weak, cx| {
            let result = async {
                let broadcaster_id =
                    broadcaster_id.ok_or_else(|| anyhow!("channel is not loaded yet"))?;
                let me = account_id(&helix, saved_id).await?;
                request(&helix, &broadcaster_id, &me).await
            }
            .await;
            cx.update(|cx| {
                let mut block = None;
                let failed = result.is_err();
                let mut notice = match result {
                    Ok(Outcome::Done) => None,
                    Ok(Outcome::Notice(text)) => Some(text),
                    Ok(Outcome::Pinned(id)) => {
                        tab.update(cx, |tab, cx| tab.show_pinned(&id, cx));
                        None
                    }
                    Ok(Outcome::PinEnds(id, ends_at)) => {
                        tab.update(cx, |tab, cx| tab.set_pin_end(&id, ends_at, cx));
                        None
                    }
                    Ok(Outcome::Unpinned(id)) => {
                        tab.update(cx, |tab, cx| tab.remove_pin(&id, cx));
                        None
                    }
                    Ok(Outcome::Blocked { id, name, blocked }) => {
                        block = Some((id, blocked));
                        let state = if blocked { "now" } else { "no longer" };
                        Some(format!("{name} is {state} blocked."))
                    }
                    Err(e) => Some(format!("{failure}: {}", reason(&e))),
                };
                if let Some(app) = weak.upgrade() {
                    app.update(cx, |this, cx| {
                        this.sync_tokens();
                        // Not when another account signed in meanwhile.
                        if let Some((id, blocked)) = block
                            && this.config.tokens.as_ref().map(|t| t.sign_in) == sign_in
                        {
                            this.set_blocked(id, blocked, cx);
                        }
                        if failed
                            && let Some(typed) = typed
                            && !this.restore_message(&typed, &tab, cx)
                            && let Some(notice) = &mut notice
                        {
                            notice.push_str(&format!(" Not sent: {typed}"));
                        }
                    });
                }
                if let Some(text) = notice {
                    tab.update(cx, |tab, cx| tab.add_notice(text, cx));
                }
            });
        })
        .detach();
        self.changed(cx);
    }
}

/// Why a request failed: Twitch's own words, when it gave any that the user can
/// follow.
pub(super) fn reason(error: &anyhow::Error) -> String {
    error
        .downcast_ref::<StatusError>()
        .and_then(|e| serde_json::from_str::<serde_json::Value>(&e.body).ok())
        .and_then(|body| Some(body["message"].as_str()?.to_string()))
        .filter(|message| !message.is_empty())
        .map(|message| match message.as_str() {
            "the sender does not have a verified phone number" => {
                "you need a verified phone number in your Twitch settings".to_string()
            }
            _ => message,
        })
        .unwrap_or_else(|| error.to_string())
}

/// Runs a command that is a request to Twitch, in the channel with the id
/// `channel` as the user with the id `me`.
async fn run(command: ChatCommand, helix: &Helix, channel: &str, me: &str) -> Result<Outcome> {
    // Twitch would answer these as if the token were invalid.
    let own_channel_only = matches!(
        command,
        ChatCommand::SetRole { .. }
            | ChatCommand::ListRole(_)
            | ChatCommand::Raid { .. }
            | ChatCommand::Unraid
            | ChatCommand::Commercial(_)
            | ChatCommand::Title(_)
            | ChatCommand::Category(_)
    );
    if own_channel_only && channel != me {
        bail!("Twitch allows this only in your own channel");
    }
    let notice = match command {
        ChatCommand::Unban { user } => {
            let user = user_id_of(helix, &user).await?;
            helix.unban_chat_user(channel, me, &user).await?;
            return Ok(Outcome::Done);
        }
        ChatCommand::Whisper { user, message } => {
            let user = user_named(helix, &user).await?;
            helix.whisper(me, &user.id, &message).await?;
            format!("Whisper to {}: {message}", user.shown_name())
        }
        ChatCommand::Block { user } => return block(helix, &user, true).await,
        ChatCommand::Unblock { user } => return block(helix, &user, false).await,
        ChatCommand::Color(color) => {
            helix.set_name_color(me, &color).await?;
            "The color of your name was changed.".into()
        }
        ChatCommand::Warn { user, reason } => {
            let user = user_named(helix, &user).await?;
            helix.warn(channel, me, &user.id, &reason).await?;
            format!("{} was warned: {reason}", user.shown_name())
        }
        ChatCommand::Clear => {
            helix.clear_chat(channel, me).await?;
            return Ok(Outcome::Done);
        }
        ChatCommand::Shield(on) => {
            helix.set_shield_mode(channel, me, on).await?;
            format!("Shield Mode is {}.", on_or_off(on))
        }
        ChatCommand::ChatMode(mode) => {
            helix
                .update_chat_settings(channel, me, chat_settings(mode))
                .await?;
            match mode {
                ChatMode::UniqueChat(on) => format!("Unique chat is {}.", on_or_off(on)),
                // Twitch sends a notice about the others.
                _ => return Ok(Outcome::Done),
            }
        }
        ChatCommand::Announce { message, color } => {
            helix.announce(channel, me, &message, color).await?;
            return Ok(Outcome::Done);
        }
        ChatCommand::Shoutout { user } => {
            let user = user_named(helix, &user).await?;
            helix.shoutout(channel, me, &user.id).await?;
            format!("Gave {} a shoutout.", user.shown_name())
        }
        ChatCommand::Raid { user } => {
            let user = user_named(helix, &user).await?;
            helix.start_raid(me, &user.id).await?;
            format!(
                "Raiding {} in 90 seconds. Use /unraid to cancel.",
                user.shown_name()
            )
        }
        ChatCommand::Unraid => {
            helix.cancel_raid(me).await?;
            "The raid was canceled.".into()
        }
        ChatCommand::Commercial(secs) => {
            let secs = helix.start_commercial(me, secs).await?;
            format!("Running an ad break of {secs} seconds.")
        }
        ChatCommand::Marker(description) => {
            helix.create_marker(channel, &description).await?;
            "Added a stream marker.".into()
        }
        ChatCommand::Title(title) => {
            helix.update_channel(me, json!({ "title": title })).await?;
            format!("The title is now: {title}")
        }
        ChatCommand::Category(name) => {
            let category = match helix.category_named(&name).await? {
                Some(category) => category,
                None => {
                    let mut found = helix.search_categories(&name).await?;
                    let names: Vec<&str> = found.iter().map(|c| c.name.as_str()).collect();
                    let ix = pick_category(&names, &name).map_err(|e| anyhow!(e))?;
                    found.swap_remove(ix)
                }
            };
            helix
                .update_channel(me, json!({ "game_id": category.id }))
                .await?;
            format!("The category is now: {}", category.name)
        }
        ChatCommand::SetRole { user, role, grant } => {
            let user = user_named(helix, &user).await?;
            let role = match role {
                Role::Moderator => {
                    helix.set_moderator(me, &user.id, grant).await?;
                    "a moderator"
                }
                Role::Vip => {
                    helix.set_vip(me, &user.id, grant).await?;
                    "a VIP"
                }
            };
            let state = if grant { "now" } else { "no longer" };
            format!("{} is {state} {role}.", user.shown_name())
        }
        ChatCommand::ListRole(Role::Moderator) => {
            role_list("moderators", helix.moderators(me).await?)
        }
        ChatCommand::ListRole(Role::Vip) => role_list("VIPs", helix.vips(me).await?),
        ChatCommand::Suspect { user, treatment } => {
            let user = user_named(helix, &user).await?;
            let (status, state) = match treatment {
                Some(Treatment::Monitor) => (Some("ACTIVE_MONITORING"), "now monitored"),
                Some(Treatment::Restrict) => (Some("RESTRICTED"), "now restricted"),
                None => (None, "no longer monitored or restricted"),
            };
            helix.set_suspicious(channel, me, &user.id, status).await?;
            format!("{} is {state}.", user.shown_name())
        }
        // Not requests: `run_chat_command` handles them.
        ChatCommand::Ban { .. }
        | ChatCommand::Timeout { .. }
        | ChatCommand::Me(_)
        | ChatCommand::Pasta { .. }
        | ChatCommand::PastaAdd
        | ChatCommand::Usage(_)
        | ChatCommand::Invalid(_)
        | ChatCommand::Unknown(_) => return Ok(Outcome::Done),
    };
    Ok(Outcome::Notice(notice))
}

async fn block(helix: &Helix, login: &str, blocked: bool) -> Result<Outcome> {
    let user = user_named(helix, login).await?;
    helix.set_blocked(&user.id, blocked).await?;
    Ok(Outcome::Blocked {
        name: user.shown_name(),
        id: user.id,
        blocked,
    })
}

/// The answer to `/mods` and `/vips`: the names of the `role` in the channel.
fn role_list(role: &str, mut names: Vec<String>) -> String {
    if names.is_empty() {
        return format!("This channel has no {role}.");
    }
    names.sort_by_key(|name| name.to_lowercase());
    format!("The {role} of this channel are: {}.", names.join(", "))
}

fn on_or_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// The settings of Twitch's API that make up `mode`.
fn chat_settings(mode: ChatMode) -> serde_json::Value {
    match mode {
        ChatMode::Slow(Some(secs)) => json!({ "slow_mode": true, "slow_mode_wait_time": secs }),
        ChatMode::Slow(None) => json!({ "slow_mode": false }),
        ChatMode::Followers(Some(minutes)) => {
            json!({ "follower_mode": true, "follower_mode_duration": minutes })
        }
        ChatMode::Followers(None) => json!({ "follower_mode": false }),
        ChatMode::Subscribers(on) => json!({ "subscriber_mode": on }),
        ChatMode::EmoteOnly(on) => json!({ "emote_mode": on }),
        ChatMode::UniqueChat(on) => json!({ "unique_chat_mode": on }),
    }
}

/// Which of the categories `found` is the one called `name`. A similar one is
/// only suggested: viewers would see a wrong one at once.
fn pick_category(found: &[&str], name: &str) -> std::result::Result<usize, String> {
    let same = |other: &&str| other.to_lowercase() == name.to_lowercase();
    if let Some(ix) = found.iter().position(same) {
        return Ok(ix);
    }
    if found.is_empty() {
        return Err(format!("there is no category \"{name}\""));
    }
    let similar = found[..found.len().min(5)].join(", ");
    Err(format!("no category \"{name}\". Similar ones: {similar}"))
}

#[cfg(test)]
mod tests {
    use gpui_kit::http_client::http::StatusCode;
    use serde_json::json;

    use super::{chat_settings, pick_category, reason, role_list};
    use crate::command::ChatMode;
    use crate::net::retry::StatusError;

    #[test]
    fn a_similar_category_is_only_suggested() {
        let found = ["Minecraft Dungeons", "Minecraft"];
        assert_eq!(pick_category(&found, "minecraft"), Ok(1));
        let error = pick_category(&found, "mine").unwrap_err();
        assert!(error.contains("Minecraft Dungeons, Minecraft"), "{error}");
        assert!(pick_category(&[], "x").is_err());
    }

    #[test]
    fn a_role_is_listed_by_name() {
        assert_eq!(
            role_list("VIPs", vec!["bob".into(), "Cat".into(), "Ann".into()]),
            "The VIPs of this channel are: Ann, bob, Cat."
        );
        assert_eq!(role_list("VIPs", vec![]), "This channel has no VIPs.");
    }

    #[test]
    fn errors_are_in_twitchs_words() {
        let error = |body: &str| {
            reason(
                &StatusError {
                    status: StatusCode::BAD_REQUEST,
                    body: body.into(),
                }
                .into(),
            )
        };
        assert_eq!(
            error(r#"{"status":400,"message":"user is a mod"}"#),
            "user is a mod"
        );
        assert_eq!(
            error(r#"{"message":"the sender does not have a verified phone number"}"#),
            "you need a verified phone number in your Twitch settings"
        );
        assert!(error("oops").contains("oops"));
    }

    #[test]
    fn turning_a_mode_off_leaves_its_time_out() {
        assert_eq!(
            chat_settings(ChatMode::Slow(Some(5))),
            json!({ "slow_mode": true, "slow_mode_wait_time": 5 })
        );
        assert_eq!(
            chat_settings(ChatMode::Followers(None)),
            json!({ "follower_mode": false })
        );
    }
}
