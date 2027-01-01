//! Messages that AutoMod holds for a moderator to review. Twitch tells about
//! them over EventSub only, and allows few connections to it, so all channels
//! share one.

use std::collections::HashMap;
use std::sync::Arc;

use async_channel::{Receiver, Sender};
use futures::FutureExt as _;
use futures::future::{BoxFuture, Shared};
use http_client::HttpClient;
use purrly_core::chat::emote_sets::AccountEmotes;
use purrly_core::chat::line::AutoModStatus;
use purrly_core::net::retry::retry;
use purrly_core::twitch::Helix;
use purrly_core::twitch::eventsub::{self, Event, MODERATOR_TOPICS, Topic};

use crate::account::{Account, Member, Saved};
use crate::session::Input;

enum Ask {
    /// The user who is signed in now.
    User(Option<String>),
    /// The user moderates the channel.
    Join {
        user: String,
        login: String,
        id: String,
        inputs: Sender<Input>,
    },
    /// The channel was closed.
    Leave {
        login: String,
        inputs: Sender<Input>,
    },
}

pub struct Reviews {
    asks: Sender<Ask>,
    _task: smol::Task<()>,
}

impl Reviews {
    pub fn new(http: Arc<dyn HttpClient>, account: Arc<Account>) -> Arc<Self> {
        let (asks, asked) = async_channel::unbounded();
        let task = smol::spawn(run(http, account.clone(), asked));
        let reviews = Arc::new(Self { asks, _task: task });
        let member: Arc<dyn Member> = reviews.clone();
        account.join(Arc::downgrade(&member));
        reviews
    }

    /// Sends the held messages of the channel `login`, whose id is `id`, to
    /// `inputs`. `user` is the id of the account, which moderates it.
    pub fn join(&self, user: String, login: String, id: String, inputs: Sender<Input>) {
        let _ = self.asks.try_send(Ask::Join {
            user,
            login,
            id,
            inputs,
        });
    }

    /// Stops sending the held messages of the channel `login` to `inputs`.
    pub fn leave(&self, login: String, inputs: Sender<Input>) {
        let _ = self.asks.try_send(Ask::Leave { login, inputs });
    }
}

impl Member for Reviews {
    fn use_account(&self, account: Option<Saved>) {
        let _ = self.asks.try_send(Ask::User(account.map(|a| a.id)));
    }

    fn use_emotes(&self, _: Option<Arc<AccountEmotes>>) {}
}

/// The connection for one account.
#[derive(Default)]
struct Listening {
    events: Option<Receiver<Event>>,
    session: Option<String>,
    /// By channel id and topic. Each is finished once Twitch has answered.
    subscriptions: HashMap<(String, Topic), smol::Task<()>>,
    /// The id of each channel and where its messages go, by its name.
    channels: HashMap<String, (String, Sender<Input>)>,
    /// By channel id: its subscriptions are being deleted, and have to be gone
    /// before new ones are made.
    leaving: HashMap<String, Shared<BoxFuture<'static, ()>>>,
}

async fn run(http: Arc<dyn HttpClient>, account: Arc<Account>, asks: Receiver<Ask>) {
    enum Next {
        Ask(Option<Ask>),
        Event(Option<Event>),
    }
    let mut user: Option<String> = None;
    let mut listening = Listening::default();
    loop {
        let events = listening.events.clone();
        let next = smol::future::or(async { Next::Ask(asks.recv().await.ok()) }, async {
            match events {
                Some(events) => Next::Event(events.recv().await.ok()),
                None => smol::future::pending().await,
            }
        });
        match next.await {
            Next::Ask(None) => return,
            Next::Ask(Some(Ask::User(now))) => {
                if now != user {
                    user = now;
                    listening = Listening::default();
                }
            }
            Next::Ask(Some(Ask::Join {
                user: of,
                login,
                id,
                inputs,
            })) => {
                if user.as_ref() != Some(&of) {
                    continue;
                }
                listening.channels.insert(login, (id.clone(), inputs));
                // Tests cannot replace the connection.
                if listening.events.is_none() && !cfg!(test) {
                    listening.events = Some(eventsub::connect_events());
                }
                subscribe(&mut listening, &http, &account, &of, id);
            }
            Next::Ask(Some(Ask::Leave { login, inputs })) => {
                // It may have been opened anew meanwhile.
                if listening
                    .channels
                    .get(&login)
                    .is_some_and(|(_, to)| to.same_channel(&inputs))
                    && let Some((id, _)) = listening.channels.remove(&login)
                {
                    unsubscribe(&mut listening, &http, &account, id);
                }
            }
            Next::Event(None) => listening.events = None,
            Next::Event(Some(event)) => {
                let Some(user) = &user else { continue };
                take(&mut listening, &http, &account, user, event);
            }
        }
    }
}

fn take(
    listening: &mut Listening,
    http: &Arc<dyn HttpClient>,
    account: &Arc<Account>,
    user: &str,
    event: Event,
) {
    match event {
        Event::Session(session) => {
            listening.session = Some(session);
            listening.subscriptions.clear();
            listening.leaving.clear();
            delete_stale(http, account);
        }
        Event::Moved(session) => {
            listening.session = Some(session);
            // What Twitch accepted moved along.
            listening.subscriptions.retain(|_, task| task.is_finished());
        }
        Event::AutoModHold(hold) => {
            if let Some((_, inputs)) = listening.channels.get(&hold.broadcaster_login) {
                let _ = inputs.try_send(Input::Held(Box::new(hold)));
            }
            return;
        }
        Event::AutoModUpdate(update) => {
            if let Some((_, inputs)) = listening.channels.get(&update.broadcaster_login)
                && let Some(status) = AutoModStatus::from_update(&update.status)
            {
                let _ = inputs.try_send(Input::Reviewed(update.message_id, status));
            }
            return;
        }
        Event::Whisper(_) => return,
    }
    let ids: Vec<String> = listening
        .channels
        .values()
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        subscribe(listening, http, account, user, id);
    }
}

/// Subscribes to what is held in the channel with the id `id`, unless that was
/// done in this session.
fn subscribe(
    listening: &mut Listening,
    http: &Arc<dyn HttpClient>,
    account: &Arc<Account>,
    user: &str,
    id: String,
) {
    let Some(session) = &listening.session else {
        return;
    };
    let leaving = listening.leaving.remove(&id);
    for &topic in MODERATOR_TOPICS {
        let leaving = leaving.clone();
        let subscription = listening.subscriptions.entry((id.clone(), topic));
        subscription.or_insert_with(|| {
            let (http, account, session) = (http.clone(), account.clone(), session.clone());
            let condition = eventsub::condition(topic, &id, user);
            smol::spawn(async move {
                if let Some(leaving) = leaving {
                    leaving.await;
                }
                let (name, version) = topic;
                let create = || async {
                    // Each time anew: its token may have been replaced.
                    let helix = account.helix(&http);
                    let helix = helix.ok_or_else(|| anyhow::anyhow!("signed out"))?;
                    let condition = condition.clone();
                    helix
                        .create_eventsub_subscription(name, version, condition, &session)
                        .await
                };
                retry(create, || true).await;
            })
        });
    }
}

/// Deletes the subscriptions for the channel with the id `id`.
fn unsubscribe(
    listening: &mut Listening,
    http: &Arc<dyn HttpClient>,
    account: &Arc<Account>,
    id: String,
) {
    for &topic in MODERATOR_TOPICS {
        // Cancelled, if Twitch has not answered yet.
        listening.subscriptions.remove(&(id.clone(), topic));
    }
    let (Some(session), Some(helix)) = (listening.session.clone(), account.helix(http)) else {
        return;
    };
    let channel = id.clone();
    let task = smol::spawn(async move { delete(&helix, &channel, &session).await });
    listening.leaving.insert(id, task.boxed().shared());
}

/// Deletes the subscriptions of the connection `session` for the channel with the
/// id `channel`.
pub(crate) async fn delete(helix: &Helix, channel: &str, session: &str) {
    let Ok(subscriptions) = helix.eventsub_subscriptions().await else {
        return;
    };
    for subscription in subscriptions {
        if is_ours(&subscription)
            && subscription["condition"]["broadcaster_user_id"] == channel
            && subscription["transport"]["session_id"] == session
            && let Some(id) = subscription["id"].as_str()
        {
            let _ = helix.delete_eventsub_subscription(id).await;
        }
    }
}

/// Whether a subscription is to what is made here.
fn is_ours(subscription: &serde_json::Value) -> bool {
    let mut topics = MODERATOR_TOPICS.iter();
    topics.any(|(topic, _)| subscription["type"] == *topic)
}

/// Subscriptions of earlier connections count against the limit.
fn delete_stale(http: &Arc<dyn HttpClient>, account: &Arc<Account>) {
    let Some(helix) = account.helix(http) else {
        return;
    };
    smol::spawn(async move {
        let Ok(subscriptions) = helix.eventsub_subscriptions().await else {
            return;
        };
        for subscription in subscriptions {
            // The enabled ones are of another running copy of Purrly.
            if is_ours(&subscription)
                && subscription["status"] != "enabled"
                && let Some(id) = subscription["id"].as_str()
            {
                let _ = helix.delete_eventsub_subscription(id).await;
            }
        }
    })
    .detach();
}
