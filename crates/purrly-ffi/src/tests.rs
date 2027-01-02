//! Raw chat lines go in, and an app that only follows the updates has to end up
//! with the right rows.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use http_client::{AsyncBody, HttpClient, Request, Response, Url, http};
use purrly_core::chat::emote_sets::AccountEmotes;
use purrly_core::chat::line::AutoModStatus;
use purrly_core::chat::state::ChatState;
use purrly_core::twitch::eventsub::AutoModHold;
use purrly_core::twitch::irc::{ChatMessage, IrcEvent, handle_line};
use purrly_core::twitch::oauth::{TokenError, Tokens};
use purrly_core::twitch::pins::PinnedMessage;
use purrly_core::twitch::polls::{self, Choice, Poll};
use purrly_core::twitch::predictions::{self, Outcome, Prediction};

use crate::account::{
    Account, AccountKeeper, AccountState, CodeSignIn, Member, Saved, SignIn, SignInError,
};
use crate::automod::{self, Reviews};
use crate::blocking::blocked_users;
use crate::cards::{Cards, Round};
use crate::channel::{ChannelListener, Connection, History, SendError, Update};
use crate::follows::live_order;
use crate::follows::{self, FollowsError};
use crate::moderation::{Moderation, ModerationError, moderate, timeout_secs};
use crate::options::{MAX_ROWS, Names, Options};
use crate::panel::{EmoteTab, emote_groups};
use crate::preview::{LinkPreview, PreviewError, Room, is_image_link, preview};
use crate::row::{HoldStatus, Part, Row, RowKind};
use crate::session::{Input, Session, forward};
use crate::stream::{ClipError, make_clip};
use crate::suggest::WrittenMention;

/// A status and a body.
type Answer = (u16, String);

/// Answers with what it was given, and has nothing else.
#[derive(Default)]
struct FakeHttp {
    /// The answers to one request after the other.
    recent: Mutex<Vec<Vec<String>>>,
    asked: Mutex<Vec<String>>,
    /// The answers to addresses that contain a text. The last one stays.
    answers: Mutex<Vec<(&'static str, Vec<Answer>)>>,
}

impl FakeHttp {
    fn answer(&self, address: &'static str, answers: &[(u16, &str)]) {
        let answers = answers
            .iter()
            .map(|(status, body)| (*status, body.to_string()));
        let mut all = self.answers.lock().unwrap();
        all.retain(|(of, _)| *of != address);
        all.push((address, answers.collect()));
    }

    fn times_asked(&self, address: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|url| url.contains(address)).count()
    }
}

impl HttpClient for FakeHttp {
    fn user_agent(&self) -> Option<&http::HeaderValue> {
        None
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        req: Request<AsyncBody>,
    ) -> BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        let url = req.uri().to_string();
        let mut recent = self.recent.lock().unwrap();
        let is_recent = url.contains("recent-messages");
        let answer = (is_recent && !recent.is_empty()).then(|| recent.remove(0));
        let answer = answer.map(|lines| (200, format!("{{\"messages\":{lines:?}}}")));
        let mut answers = self.answers.lock().unwrap();
        let given = answers.iter_mut().find(|(of, _)| url.contains(of));
        let answer = answer.or_else(|| {
            let (_, answers) = given?;
            Some(match answers.len() {
                1 => answers[0].clone(),
                _ => answers.remove(0),
            })
        });
        self.asked.lock().unwrap().push(url);
        Box::pin(async move {
            let (status, body) = answer.unwrap_or((404, "{}".to_string()));
            let body = AsyncBody::from(body);
            Ok(Response::builder().status(status).body(body)?)
        })
    }
}

/// An app that keeps its rows by following the updates.
#[derive(Default)]
struct App {
    rows: Mutex<Vec<Row>>,
    updates: Mutex<Vec<(Instant, Update)>>,
}

impl ChannelListener for App {
    fn changed(&self, update: Update) {
        let mut rows = self.rows.lock().unwrap();
        for &index in update.removed.iter().rev() {
            rows.remove(index as usize);
        }
        for added in &update.added {
            rows.insert(added.index as usize, added.row.clone());
        }
        for changed in &update.changed {
            let row = &mut rows[changed.index as usize];
            assert_eq!(row.key, changed.row.key);
            *row = changed.row.clone();
        }
        rows.drain(..update.dropped as usize);
        let keys: HashSet<u64> = rows.iter().map(|row| row.key).collect();
        assert_eq!(keys.len(), rows.len());
        self.updates.lock().unwrap().push((Instant::now(), update));
    }
}

impl App {
    fn texts(&self) -> Vec<String> {
        let rows = self.rows.lock().unwrap();
        rows.iter().map(|row| row.text.clone()).collect()
    }

    /// Waits until `done`, which has to be soon.
    fn wait(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            let texts = self.texts();
            assert!(start.elapsed().as_secs() < 10, "{what}: {texts:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn history(&self) -> Option<History> {
        let updates = self.updates.lock().unwrap();
        updates.iter().rev().find_map(|(_, update)| update.history)
    }
}

struct Chat {
    app: Arc<App>,
    http: Arc<FakeHttp>,
    irc: async_channel::Sender<IrcEvent>,
    inputs: async_channel::Sender<Input>,
    _tasks: [smol::Task<()>; 2],
}

/// A channel with these recent messages, for one request after the other.
fn chat(recent: Vec<Vec<String>>) -> Chat {
    let account = Keeper::default().account(|_| Err(TokenError::Failed("".into())));
    chat_as(recent, account)
}

fn chat_as(recent: Vec<Vec<String>>, account: Arc<Account>) -> Chat {
    chat_in("chan", recent, account)
}

fn chat_in(login: &str, recent: Vec<Vec<String>>, account: Arc<Account>) -> Chat {
    let app = Arc::new(App::default());
    let http = Arc::new(FakeHttp {
        recent: Mutex::new(recent),
        ..FakeHttp::default()
    });
    let reviews = Reviews::new(http.clone(), account.clone());
    let (session, inputs) = Session::new(login.into(), http.clone(), account, reviews, app.clone());
    let (irc, events) = async_channel::unbounded();
    Chat {
        app,
        http,
        irc,
        _tasks: [
            smol::spawn(session.run()),
            forward(events, &inputs, |event| Input::Irc(Box::new(event))),
        ],
        inputs,
    }
}

impl Chat {
    /// What would be sent for `text`.
    fn outgoing(&self, text: &str, reply_to: Option<&str>) -> Result<String, SendError> {
        let (answer, sent) = async_channel::bounded(1);
        let input = Input::Send {
            text: text.into(),
            reply_to: reply_to.map(String::from),
            answer,
        };
        self.inputs.try_send(input).unwrap();
        sent.recv_blocking().unwrap()
    }

    /// What is suggested for the end of `text`, and how much it replaces.
    fn suggested(&self, text: &str) -> (Vec<String>, u32) {
        let (answer, found) = async_channel::bounded(1);
        let text = text.into();
        self.inputs
            .try_send(Input::Suggest { text, answer })
            .unwrap();
        let found = found.recv_blocking().unwrap();
        let texts = found.found.into_iter().map(|s| s.text).collect();
        (texts, found.replaces)
    }

    /// Where emotes are in `text`, and their images.
    fn emotes_in(&self, text: &str) -> Vec<(u32, u32, String)> {
        let (answer, found) = async_channel::bounded(1);
        let text = text.into();
        self.inputs
            .try_send(Input::EmotesIn { text, answer })
            .unwrap();
        let found = found.recv_blocking().unwrap().into_iter();
        found
            .map(|e| (e.start, e.length, e.images[0].url.clone()))
            .collect()
    }

    fn receive(&self, raw: &str) {
        let event = handle_line(raw).expect(raw);
        self.irc.try_send(event).unwrap();
    }

    fn asked_for_recent(&self) -> Vec<String> {
        let asked = self.http.asked.lock().unwrap();
        let recent = asked.iter().filter(|url| url.contains("recent-messages"));
        recent.cloned().collect()
    }
}

fn message(id: &str, ts: u64, text: &str) -> String {
    format!(
        "@color=#FF0000;display-name=Ann;id={id};rm-received-ts={ts};tmi-sent-ts={ts};user-id=7 \
         :ann!ann@ann PRIVMSG #chan :{text}"
    )
}

#[test]
fn history_and_live_messages_become_rows_in_order() {
    let chat = chat(vec![vec![
        message("a", 1000, "one"),
        message("c", 3000, "three"),
    ]]);
    chat.receive(&message("b", 2000, "two"));
    chat.receive(&message("c", 3000, "three"));
    chat.receive(&message("d", 4000, "hi @Ann https://example.com"));
    let app = &chat.app;
    app.wait("history", |app| app.history() == Some(History::Loaded));
    let expected = ["one", "two", "three", "hi @Ann https://example.com"];
    assert_eq!(app.texts(), expected);

    let row = app.rows.lock().unwrap()[3].clone();
    assert_eq!((row.name.as_str(), row.color), ("Ann", Some(0xff0000)));
    assert_eq!(row.kind, RowKind::Message);
    assert_eq!(row.mention_name.as_deref(), Some("Ann"));
    let mention = Part::Mention {
        text: "@Ann".into(),
        name: Some("Ann".into()),
        color: Some(0xff0000),
    };
    assert!(row.parts.contains(&mention), "{:?}", row.parts);
    let is_link = |part: &Part| matches!(part, Part::Link { url, .. } if url.contains("example"));
    assert!(row.parts.iter().any(is_link), "{:?}", row.parts);
}

#[test]
fn live_tabs_come_first_with_the_new_ones_after_them() {
    let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    let order = live_order(names(&["a", "b", "c"]), names(&["c"]), names(&["a", "c"]));
    assert_eq!(order, names(&["c", "a", "b"]));
}

#[test]
fn a_deleted_message_is_the_same_row() {
    let chat = chat(vec![vec![]]);
    for (id, ts) in [("a", 1000), ("b", 2000), ("c", 3000)] {
        chat.receive(&message(id, ts, "same text"));
    }
    let app = &chat.app;
    app.wait("messages", |app| app.texts().len() == 3);
    let before = app.rows.lock().unwrap().clone();
    chat.receive("@login=ann;target-msg-id=b;tmi-sent-ts=4000 :t.tv CLEARMSG #chan :same text");
    app.wait("deleted", |app| app.rows.lock().unwrap()[1].deleted);
    let after = app.rows.lock().unwrap().clone();
    assert_eq!(after[1].key, before[1].key);
    assert_eq!((&after[0], &after[2]), (&before[0], &before[2]));
    let updates = app.updates.lock().unwrap();
    let changed: usize = updates.iter().map(|(_, update)| update.changed.len()).sum();
    assert_eq!(changed, 1);
}

#[test]
fn a_fast_chat_comes_in_few_updates_and_old_rows_go() {
    let chat = chat(vec![vec![]]);
    let sent = MAX_ROWS + 500;
    let last = format!("m{}", sent - 1);
    for n in 0..sent {
        chat.receive(&message(
            &format!("id{n}"),
            1000 + n as u64,
            &format!("m{n}"),
        ));
        if n % 100 == 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    chat.app
        .wait("the last", |app| app.texts().last() == Some(&last));
    assert_eq!(chat.app.texts().len(), MAX_ROWS);
    assert_eq!(chat.app.texts()[0], "m500");
    let updates = chat.app.updates.lock().unwrap();
    for pair in updates.windows(2) {
        let gap = pair[1].0 - pair[0].0;
        assert!(gap > Duration::from_millis(80), "{gap:?}");
    }
}

#[test]
fn rows_stay_while_the_user_reads_older_ones() {
    let chat = chat(vec![vec![]]);
    chat.inputs.try_send(Input::ScrolledUp(true)).unwrap();
    let sent = MAX_ROWS + 200;
    for n in 0..sent {
        chat.receive(&message(&format!("id{n}"), 1000 + n as u64, "x"));
    }
    chat.app.wait("all", |app| app.texts().len() == sent);
    chat.inputs.try_send(Input::ScrolledUp(false)).unwrap();
    chat.app.wait("fewer", |app| app.texts().len() == MAX_ROWS);
}

#[test]
fn blocked_users_are_hidden_except_from_moderators() {
    let bob = message("b", 2000, "two").replace("user-id=7", "user-id=8");
    let history = vec![message("a", 1000, "one"), bob, message("c", 3000, "three")];
    let chat = chat(vec![history.clone(), history]);
    let app = &chat.app;
    app.wait("history", |app| app.texts().len() == 3);
    let blocked = Arc::new(HashSet::from(["8".to_string()]));
    chat.inputs.try_send(Input::Blocked(blocked)).unwrap();
    app.wait("hidden", |app| app.texts() == ["one", "three"]);
    chat.receive("@badges=moderator/1 :tmi.twitch.tv USERSTATE #chan");
    app.wait("shown again", |app| app.texts() == ["one", "two", "three"]);
}

#[test]
fn the_chat_says_when_the_channel_goes_live_or_offline() {
    let chat = chat(vec![vec![]]);
    // The first check tells nothing.
    for live in [false, false, true, true, false] {
        chat.inputs.try_send(Input::Live(live)).unwrap();
    }
    let told = ["chan is now live.", "chan is now offline."];
    chat.app.wait("notices", |app| app.texts() == told);
}

#[test]
fn messages_missed_during_a_drop_are_loaded() {
    let first = vec![message("a", 100_000, "before")];
    let missed = vec![
        message("a", 100_000, "before"),
        message("b", 200_000, "missed"),
    ];
    let chat = chat(vec![first, missed]);
    let app = &chat.app;
    app.wait("history", |app| app.history() == Some(History::Loaded));
    chat.irc
        .try_send(IrcEvent::Disconnected("gone".into()))
        .unwrap();
    let gone = Connection::Disconnected {
        reason: "gone".into(),
    };
    let told = |app: &App, connection: &Connection| {
        let updates = app.updates.lock().unwrap();
        let mut told = updates
            .iter()
            .rev()
            .filter_map(|(_, u)| u.connection.clone());
        told.next().as_ref() == Some(connection)
    };
    app.wait("the drop", |app| told(app, &gone));
    chat.irc.try_send(IrcEvent::Connected).unwrap();
    app.wait("the missed one", |app| app.texts() == ["before", "missed"]);
    assert!(told(app, &Connection::Connected));
    let asked = chat.asked_for_recent();
    assert_eq!(asked.len(), 2);
    assert!(asked[1].contains("&after=95000"), "{asked:?}");
}

#[test]
fn failed_history_can_be_loaded_again() {
    let chat = chat(vec![]);
    let app = &chat.app;
    app.wait("failure", |app| app.history() == Some(History::Failed));
    let recent = vec![message("a", 1000, "there")];
    chat.http.recent.lock().unwrap().push(recent);
    chat.inputs.try_send(Input::RetryHistory).unwrap();
    app.wait("history", |app| app.texts() == ["there"]);
}

#[test]
fn the_channel_id_from_chat_loads_its_emotes() {
    let chat = chat(vec![vec![]]);
    chat.receive("@emote-only=0;room-id=4242 :tmi.twitch.tv ROOMSTATE #chan");
    chat.app.wait("requests for the channel's emotes", |_| {
        let asked = chat.http.asked.lock().unwrap();
        ["7tv", "betterttv", "frankerfacez"].iter().all(|service| {
            let mut of_service = asked.iter().filter(|url| url.contains(service));
            of_service.any(|url| url.contains("4242"))
        })
    });
}

#[test]
fn the_id_of_a_channel_is_remembered() {
    // A login of its own: what is remembered for "chan" changes with other tests.
    let account = Keeper::default().account(never);
    let chat = chat_in("known", vec![vec![]], account);
    chat.receive("@emote-only=0;room-id=777 :tmi.twitch.tv ROOMSTATE #known");
    let file = purrly_core::paths::app_dir().join("channel_ids/known");
    chat.app.wait("the id", |_| {
        std::fs::read_to_string(&file).is_ok_and(|id| id == "777")
    });
}

#[test]
fn a_channel_opened_before_has_its_emotes_without_its_id_from_chat() {
    let account = Keeper::default().account(never);
    // Sets the folder, before anything is written there.
    let _other = chat_as(vec![vec![]], account.clone());
    let cache = purrly_core::emotes::cache_dir();
    std::fs::create_dir_all(&cache).unwrap();
    let ids = purrly_core::paths::app_dir().join("channel_ids");
    std::fs::create_dir_all(&ids).unwrap();
    std::fs::write(ids.join("reopened"), "778").unwrap();
    let emotes =
        r#"{"fetched_at":0,"emotes":[{"id":"1","name":"Remembered","url":"https://e/1"}]}"#;
    std::fs::write(cache.join("7tv_user_778.json"), emotes).unwrap();

    let chat = chat_in("reopened", vec![vec![]], account);
    chat.app
        .wait("the emote", |_| !chat.emotes_in("Remembered").is_empty());
}

#[test]
fn a_pinned_message_is_shown_until_it_is_gone() {
    let chat = chat(vec![vec![]]);
    let cards = |app: &App| {
        let updates = app.updates.lock().unwrap();
        updates.iter().rev().find_map(|(_, u)| u.cards.clone())
    };
    let pin = PinnedMessage {
        pin_id: None,
        message: ChatMessage {
            id: "a".into(),
            login: "ann".into(),
            display_name: "Ann".into(),
            text: "read https://example.com".into(),
            ..Default::default()
        },
        by_login: "bob".into(),
        by_name: "Bob".into(),
        ends_at: None,
    };
    chat.inputs
        .try_send(Input::Pin(Box::new(Some(pin))))
        .unwrap();
    let shown = |app: &App| cards(app).and_then(|cards| cards.pin);
    chat.app.wait("the pin", |app| shown(app).is_some());
    let pin = shown(&chat.app).unwrap();
    assert_eq!((pin.by.as_str(), pin.row.name.as_str()), ("Bob", "Ann"));
    assert!(matches!(pin.row.parts[1], Part::Link { .. }));
    // It is no row of the chat.
    assert!(chat.app.texts().is_empty());
    chat.inputs.try_send(Input::Pin(Box::new(None))).unwrap();
    chat.app.wait("no pin", |app| shown(app).is_none());
}

#[test]
fn a_poll_is_shown_while_it_runs_and_then_what_won() {
    let poll = |status, votes: [u64; 3]| Poll {
        id: "p".into(),
        title: "Which?".into(),
        status,
        started_at: 0,
        closes_at: 90_000,
        ended_at: None,
        choices: votes
            .map(|votes| Choice {
                title: "Cats ".into(),
                votes,
            })
            .into(),
    };
    let mut state = ChatState::new("chan".into());
    let mut at = |poll, now| {
        state.poll = Some(poll);
        Cards::of(&state, now, &mut None).poll
    };
    let running = at(poll(polls::Status::Active, [2, 1, 0]), 0).unwrap();
    assert_eq!(running.closes_at, Some(90_000));
    assert!(running.shown_until > running.closes_at);
    assert!(running.options.iter().all(|option| !option.won));
    assert_eq!(running.options[0].title, "Cats");
    assert_eq!(at(poll(polls::Status::Active, [2, 1, 0]), 200_000), None);

    let won = |round: Round| round.options.iter().map(|o| o.won).collect::<Vec<_>>();
    let over = at(poll(polls::Status::Ended, [2, 1, 2]), 200_000).unwrap();
    assert_eq!((over.closes_at, over.shown_until), (None, None));
    assert_eq!(won(over), [true, false, true]);
    let nobody = at(poll(polls::Status::Ended, [0, 0, 0]), 0).unwrap();
    assert_eq!(won(nobody), [false; 3]);
}

#[test]
fn a_prediction_is_not_shown_while_it_waits_for_the_result() {
    let mut state = ChatState::new("chan".into());
    let mut at = |status, winner: Option<&str>| {
        let outcomes = ["1", "2"].map(|id| Outcome {
            id: id.into(),
            title: id.into(),
            pink: id == "2",
            points: 10,
            users: 3,
        });
        state.prediction = Some(Prediction {
            id: "p".into(),
            title: String::new(),
            status,
            created_at: 0,
            closes_at: 90_000,
            ended_at: None,
            outcomes: outcomes.into(),
            winner: winner.map(String::from),
        });
        Cards::of(&state, 0, &mut None).prediction
    };
    let running = at(predictions::Status::Active, None).unwrap();
    assert_eq!(running.shown_until, Some(90_000));
    assert_eq!(running.options[1].viewers, Some(3));
    assert_eq!(at(predictions::Status::Locked, None), None);
    let over = at(predictions::Status::Resolved, Some("2")).unwrap();
    assert_eq!(over.closes_at, None);
    assert!(!over.options[0].won && over.options[1].won);
    assert_eq!(at(predictions::Status::Canceled, None), None);
}

/// The part of an app that keeps the account.
#[derive(Default)]
struct Keeper {
    saved: Mutex<Option<String>>,
    told: Mutex<Vec<AccountState>>,
}

impl AccountKeeper for Keeper {
    fn load(&self) -> Option<String> {
        self.saved.lock().unwrap().clone()
    }

    fn save(&self, account: Option<String>) {
        *self.saved.lock().unwrap() = account;
    }

    fn changed(&self, account: AccountState) {
        self.told.lock().unwrap().push(account);
    }
}

impl Keeper {
    fn account(
        self,
        replace: impl Fn(&str) -> Result<Tokens, TokenError> + Send + Sync + 'static,
    ) -> Arc<Account> {
        Account::with(Arc::new(self), Box::new(replace))
    }
}

/// An open channel, which notes the names and tokens it was told to use.
#[derive(Default)]
struct Told(Mutex<Vec<Option<(String, String)>>>);

impl Member for Told {
    fn use_account(&self, account: Option<Saved>) {
        let account = account.map(|a| (a.login, a.tokens.access_token));
        self.0.lock().unwrap().push(account);
    }

    fn use_emotes(&self, _: Option<Arc<AccountEmotes>>) {}
}

fn saved(token: &str) -> Saved {
    Saved {
        tokens: Tokens {
            access_token: token.into(),
            refresh_token: Some("refresh".into()),
            expires_at: u64::MAX,
            scopes: Vec::new(),
            sign_in: 1,
        },
        id: "7".into(),
        login: "ann".into(),
        name: "Ann".into(),
    }
}

fn ann() -> AccountState {
    AccountState::SignedIn {
        login: "ann".into(),
        name: "Ann".into(),
    }
}

/// A Twitch that answers these when asked for tokens.
fn twitch(tokens: &[(u16, &str)]) -> Arc<FakeHttp> {
    let http = Arc::new(FakeHttp::default());
    http.answer("oauth2/token", tokens);
    let ann = r#"{"data":[{"id":"7","login":"ann","display_name":"Ann"}]}"#;
    http.answer("helix/users", &[(200, ann)]);
    http
}

const TOKENS: (u16, &str) = (
    200,
    r#"{"access_token":"new","refresh_token":"r","expires_in":14000,"scope":["chat:read"]}"#,
);

fn never(_: &str) -> Result<Tokens, TokenError> {
    panic!("the tokens are good")
}

#[test]
fn signing_in_is_kept() {
    let keeper = Arc::new(Keeper::default());
    let account = Account::with(keeper.clone(), Box::new(never));
    let channel = Arc::new(Told::default());
    let member: Arc<dyn Member> = channel.clone();
    account.join(Arc::downgrade(&member));
    // A hiccup must not end it.
    let http = twitch(&[(503, ""), TOKENS]);
    let sign_in = SignIn::new(http.clone(), account.clone());
    let address = sign_in.address();
    assert!(address.starts_with("https://id.twitch.tv/oauth2/authorize?"));
    assert!(address.contains("chat%3Aedit"));
    // Only the desktop app does more.
    assert!(!address.contains("channel%3Amoderate"));
    smol::block_on(sign_in.use_code("code")).unwrap();
    assert_eq!(http.times_asked("oauth2/token"), 2);
    assert_eq!(*keeper.told.lock().unwrap(), [ann()]);
    let used = Some(("ann".to_string(), "new".to_string()));
    assert_eq!(*channel.0.lock().unwrap(), [None, used]);

    // The next start of the app.
    let again = Account::with(keeper.clone(), Box::new(never));
    assert_eq!(again.state(), ann());
    let tokens = again.current().unwrap().tokens;
    assert_eq!(tokens.refresh_token.as_deref(), Some("r"));
    again.set(None);
    assert_eq!(*keeper.saved.lock().unwrap(), None);
}

#[test]
fn a_sign_in_can_fail_or_be_cancelled() {
    let account = Keeper::default().account(never);
    let refused = twitch(&[(400, r#"{"status":400,"message":"Invalid code"}"#)]);
    let sign_in = SignIn::new(refused, account.clone());
    smol::block_on(async {
        let used = sign_in.use_code("code").await;
        assert_eq!(used, Err(SignInError::NotCompleted));
        // Never approved.
        assert_eq!(sign_in.finish().await, Err(SignInError::NotCompleted));
        sign_in.cancel();
        assert_eq!(sign_in.approved().await, Err(SignInError::Cancelled));
    });
    assert_eq!(account.state(), AccountState::SignedOut);
}

#[test]
fn a_code_entered_elsewhere_signs_in() {
    const CODE: (u16, &str) = (
        200,
        r#"{"device_code":"d","expires_in":1800,"interval":0,"user_code":"ABCD","verification_uri":"u"}"#,
    );
    const PENDING: (u16, &str) = (400, r#"{"status":400,"message":"authorization_pending"}"#);
    let sign_in = |answers: &[(u16, &str)]| {
        let account = Keeper::default().account(never);
        let http = twitch(answers);
        http.answer("oauth2/device", &[CODE]);
        (CodeSignIn::new(http, account.clone()), account)
    };
    smol::block_on(async {
        // Not entered yet, and a hiccup.
        let (entered, account) = sign_in(&[PENDING, (503, ""), TOKENS]);
        assert_eq!(entered.code().await.unwrap(), "ABCD");
        assert_eq!(account.state(), AccountState::SignedOut);
        entered.finish().await.unwrap();
        assert_eq!(account.state(), ann());

        let refused = (400, r#"{"status":400,"message":"invalid device code"}"#);
        let (refused, account) = sign_in(&[refused]);
        assert_eq!(refused.finish().await, Err(SignInError::NotCompleted));
        refused.code().await.unwrap();
        assert_eq!(refused.finish().await, Err(SignInError::NotCompleted));
        assert_eq!(account.state(), AccountState::SignedOut);

        let (cancelled, account) = sign_in(&[PENDING]);
        cancelled.code().await.unwrap();
        cancelled.cancel();
        assert_eq!(cancelled.finish().await, Err(SignInError::Cancelled));
        assert_eq!(account.state(), AccountState::SignedOut);
    });
}

#[test]
fn refused_tokens_are_replaced_or_the_account_is_signed_out() {
    let http = Arc::new(FakeHttp::default());
    http.answer("oauth2/validate", &[(401, "{}")]);
    let http: Arc<dyn HttpClient> = http;
    let after = |result: fn() -> Result<Tokens, TokenError>| {
        let keeper = Arc::new(Keeper::default());
        let account = Account::with(
            keeper.clone(),
            Box::new(move |refused| {
                assert_eq!(refused, "old");
                result()
            }),
        );
        account.set(Some(saved("old")));
        smol::block_on(account.clone().check(&http));
        let told = keeper.told.lock().unwrap().last().cloned();
        (account.state(), told, keeper.load().is_some())
    };
    let kept = (ann(), Some(ann()), true);
    assert_eq!(after(|| Ok(saved("new").tokens)), kept);
    // Such as no network: the account may still be good.
    assert_eq!(after(|| Err(TokenError::Failed("".into()))), kept);
    let gone = (AccountState::SignedOut, Some(AccountState::Expired), false);
    assert_eq!(after(|| Err(TokenError::Rejected("".into()))), gone);
}

#[test]
fn a_new_sign_in_survives_the_refusal_of_the_old_one() {
    let account = Keeper::default().account(|_| Err(TokenError::Rejected("".into())));
    account.set(Some(saved("new")));
    account.refused("old");
    assert_eq!(account.state(), ann());
}

#[test]
fn an_account_gets_badges_and_mentions() {
    let account = Keeper::default().account(never);
    account.set(Some(saved("good")));
    let chat = chat_as(vec![vec![]], account);
    let badges = r#"{"data":[{"set_id":"vip","versions":[{"id":"1",
        "image_url_1x":"https://b/1","image_url_2x":"https://b/2","image_url_4x":"https://b/4",
        "title":"VIP","description":"VIP"}]}]}"#;
    chat.http.answer("chat/badges", &[(200, badges)]);
    chat.http.answer("chat/emotes", &[(200, r#"{"data":[]}"#)]);
    let me = Some("ann".to_string());
    chat.inputs.try_send(Input::Account(me)).unwrap();
    // Not one that another test loads without an account.
    chat.receive("@emote-only=0;room-id=5151 :tmi.twitch.tv ROOMSTATE #chan");
    let text = message("a", 1000, "hello @ann").replace("@color", "@badges=vip/1;color");
    chat.receive(&text.replace(":ann!ann@ann", ":bob!bob@bob"));
    chat.app.wait("the badge", |app| {
        let rows = app.rows.lock().unwrap();
        rows.first().is_some_and(|row| !row.badges.is_empty())
    });
    assert!(chat.app.rows.lock().unwrap()[0].mentions_me);
}

#[test]
fn chat_that_refuses_the_token_gets_another() {
    let (tx, asked) = async_channel::unbounded();
    let account = Keeper::default().account(move |refused| {
        tx.try_send(refused.to_string()).unwrap();
        Ok(saved("new").tokens)
    });
    account.set(Some(saved("old")));
    let chat = chat_as(vec![vec![]], account);
    let refused = IrcEvent::TokenRejected("old".into());
    chat.irc.try_send(refused).unwrap();
    assert_eq!(asked.recv_blocking().unwrap(), "old");
}

#[test]
fn only_what_twitch_would_take_is_sent() {
    let chat = chat(vec![vec![]]);
    assert_eq!(chat.outgoing("hi", None), Err(SendError::SignedOut));

    let account = Keeper::default().account(never);
    account.set(Some(saved("good")));
    let chat = chat_as(vec![vec![]], account);
    assert_eq!(chat.outgoing("hi", None), Err(SendError::NotConnected));
    chat.irc.try_send(IrcEvent::Connected).unwrap();
    chat.receive(&message("a", 1000, "one"));
    chat.receive("@login=ann;target-msg-id=a;tmi-sent-ts=4000 :t.tv CLEARMSG #chan :one");
    chat.app.wait("deleted", |app| {
        app.rows
            .lock()
            .unwrap()
            .first()
            .is_some_and(|row| row.deleted)
    });
    let sent = |text: &str| chat.outgoing(text, None);
    assert_eq!(sent(" two\nlines "), Ok("two lines".into()));
    // Twitch drops an immediate repeat.
    assert_ne!(sent("two lines"), Ok("two lines".into()));
    assert_eq!(sent("/me  waves"), Ok("/me waves".into()));
    assert_eq!(sent("/ban bob"), Err(SendError::Command));
    assert_eq!(sent(" \n"), Err(SendError::Empty));
    assert_eq!(sent(&"é".repeat(502)), Err(SendError::TooLong { by: 2 }));
    assert_eq!(chat.outgoing("hi", Some("b")), Ok("hi".into()));
    let gone = chat.outgoing("hi", Some("a"));
    assert_eq!(gone, Err(SendError::ReplyToDeleted));
}

#[test]
fn names_and_emotes_are_suggested_while_typing() {
    let account = Keeper::default().account(never);
    account.set(Some(saved("good")));
    let chat = chat_as(vec![vec![]], account.clone());
    let http = Arc::new(FakeHttp::default());
    let emote = |name: &str| {
        format!(r#"{{"id":"{name}","name":"{name}","images":{{"url_2x":"https://e/{name}"}}}}"#)
    };
    let global = format!(r#"{{"data":[{},{}]}}"#, emote("Kappa"), emote("sadKap"));
    http.answer("emotes/global", &[(200, &global)]);
    http.answer("emotes/user", &[(200, r#"{"data":[],"template":""}"#)]);

    /// Passes the emotes on to a session, as a channel does.
    struct ToSession(async_channel::Sender<Input>);
    impl Member for ToSession {
        fn use_account(&self, _: Option<Saved>) {}
        fn use_emotes(&self, emotes: Option<Arc<AccountEmotes>>) {
            self.0.try_send(Input::AccountEmotes(emotes)).unwrap();
        }
    }
    let member: Arc<dyn Member> = Arc::new(ToSession(chat.inputs.clone()));
    account.join(Arc::downgrade(&member));
    smol::block_on(account.clone().load_emotes(http));
    chat.receive(&message("a", 1000, "one"));
    chat.app.wait("a message", |app| app.texts().len() == 1);

    let found =
        |texts: &[&str], replaces| (texts.iter().map(|t| t.to_string()).collect(), replaces);
    // In UTF-16, where this emoji takes two.
    assert_eq!(chat.suggested("\u{1f600} @a"), found(&["@Ann"], 2));
    let (answer, users) = async_channel::bounded(1);
    let text = "@a".to_string();
    chat.inputs
        .try_send(Input::Suggest { text, answer })
        .unwrap();
    let users = users.recv_blocking().unwrap().found;
    assert_eq!(users[0].color, Some(0xff0000));
    assert_eq!(chat.suggested("hi :kap"), found(&["Kappa", "sadKap"], 4));
    assert_eq!(chat.suggested("hi kap"), found(&["Kappa", "sadKap"], 3));
    assert_eq!(chat.suggested("dka"), found(&["sadKap"], 3));
    for text in ["", "k", "Kappa ", "/kap", ":"] {
        assert_eq!(chat.suggested(text).0, [""; 0], "{text}");
    }
    // Nothing more to complete.
    assert_eq!(chat.suggested("Kappa").0, [""; 0]);

    // Only whole words, and as they are written.
    assert_eq!(
        chat.emotes_in("\u{1f600} Kappa kappa Kappas\nsadKap"),
        [
            (3, 5, "https://e/Kappa".to_string()),
            (22, 6, "https://e/sadKap".to_string())
        ]
    );

    // Bob has not written here.
    let (answer, mentions) = async_channel::bounded(1);
    let text = "\u{1f600} @ANN, @bob me@ann".to_string();
    let input = Input::MentionsIn { text, answer };
    chat.inputs.try_send(input).unwrap();
    let ann = WrittenMention {
        start: 3,
        length: 4,
        color: 0xff0000,
    };
    assert_eq!(mentions.recv_blocking().unwrap(), [ann]);

    let (answer, whose) = async_channel::bounded(1);
    chat.inputs.try_send(Input::Panel(answer)).unwrap();
    let groups = emote_groups(&whose.recv_blocking().unwrap());
    let twitch = groups.iter().find(|group| group.title == "Twitch").unwrap();
    assert_eq!(twitch.tab, EmoteTab::Global);
    let names: Vec<_> = twitch.emotes.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(names, ["Kappa", "sadKap"]);

    // What is sent comes first from then on, without a title.
    chat.irc.try_send(IrcEvent::Connected).unwrap();
    let sent = || chat.outgoing("hi sadKap", None);
    chat.app.wait("a sent message", |_| sent().is_ok());
    let (answer, whose) = async_channel::bounded(1);
    chat.inputs.try_send(Input::Panel(answer)).unwrap();
    let groups = emote_groups(&whose.recv_blocking().unwrap());
    assert_eq!(groups[0].tab, EmoteTab::Recent);
    assert_eq!(groups[0].title, "");
    assert_eq!(groups[0].emotes[0].text, "sadKap");

    account.set(None);
    assert_eq!(chat.suggested(":kap").0, [""; 0]);
}

#[test]
fn a_stream_can_be_watched_after_the_login_on_the_website_ended() {
    let fake = Arc::new(FakeHttp::default());
    let access = r#"{"data":{"streamPlaybackAccessToken":{"value":"{}","signature":"abc"}}}"#;
    fake.answer("gql.twitch.tv", &[(401, "{}"), (200, access)]);
    let http: Arc<dyn HttpClient> = fake.clone();
    let address = smol::block_on(crate::stream::address(&http, "chan", Some("old")));
    assert!(address.unwrap().contains("/chan.m3u8?sig=abc&token=%7B%7D"));
    assert_eq!(fake.times_asked("gql.twitch.tv"), 2);
}

#[test]
fn the_title_and_viewers_of_a_stream_are_known_while_it_is_live() {
    let fake = Arc::new(FakeHttp::default());
    let live = r#"{"data":{"user":{"displayName":"Chan","profileImageURL":"https://avatar",
        "stream":{"title":"Hi","viewersCount":12}}}}"#;
    let untitled = r#"{"data":{"user":{"stream":{"title":null,"viewersCount":null}}}}"#;
    let offline = r#"{"data":{"user":{"stream":null}}}"#;
    let unknown = r#"{"data":{"user":null}}"#;
    fake.answer(
        "gql.twitch.tv",
        &[(200, live), (200, untitled), (200, offline), (200, unknown)],
    );
    let http: Arc<dyn HttpClient> = fake.clone();
    let info = || smol::block_on(crate::stream::info(&http, "chan")).unwrap();
    let live = info().unwrap();
    assert_eq!((live.title.as_str(), live.viewers), ("Hi", 12));
    assert_eq!(live.name, "Chan");
    assert_eq!(live.avatar.as_deref(), Some("https://avatar"));
    let untitled = info().unwrap();
    assert_eq!(untitled.avatar, None);
    assert_eq!((untitled.name.as_str(), untitled.viewers), ("chan", 0));
    assert_eq!(info(), None);
    assert_eq!(info(), None);
}

#[test]
fn clips_are_made_by_who_allowed_it() {
    let fake = Arc::new(FakeHttp::default());
    let user = r#"{"data":[{"id":"5","login":"chan","display_name":"Chan"}]}"#;
    fake.answer("helix/users", &[(200, user)]);
    let made = r#"{"data":[{"id":"Some-Clip","edit_url":"https://edit"}]}"#;
    fake.answer("helix/clips", &[(202, made), (404, "{}"), (500, "{}")]);
    let http: Arc<dyn HttpClient> = fake.clone();
    let account = Keeper::default().account(never);
    let make = || smol::block_on(make_clip(&account, &http, "chan"));
    assert_eq!(make(), Err(ClipError::SignedOut));

    let mut user = saved("good");
    user.tokens.scopes.clear();
    account.set(Some(user.clone()));
    assert_eq!(make(), Err(ClipError::NotAllowed));
    assert_eq!(fake.times_asked("helix"), 0);

    user.tokens.scopes = vec!["clips:edit".into()];
    account.set(Some(user));
    assert_eq!(make().unwrap(), "https://clips.twitch.tv/Some-Clip");
    assert_eq!(fake.times_asked("clips?broadcaster_id=5"), 1);
    assert_eq!(make(), Err(ClipError::Refused));
    assert_eq!(make(), Err(ClipError::Failed));
}

#[test]
fn moderators_are_told_that_they_are() {
    let account = Keeper::default().account(never);
    account.set(Some(saved("good")));
    let chat = chat_as(vec![vec![]], account);
    let told = |app: &App| {
        let updates = app.updates.lock().unwrap();
        let told = updates.iter().filter_map(|(_, update)| update.moderates);
        told.collect::<Vec<_>>()
    };
    let me = |name: &str| Input::Account(Some(name.to_string()));
    chat.inputs.try_send(me("ann")).unwrap();
    chat.receive("@badges=moderator/1;color=;display-name=Ann :tmi.twitch.tv USERSTATE #chan");
    chat.app.wait("the role", |app| told(app) == [true]);
    chat.inputs.try_send(me("bob")).unwrap();
    chat.app
        .wait("another account", |app| told(app) == [true, false]);
}

#[test]
fn messages_tell_whether_the_sender_moderates() {
    let chat = chat(vec![vec![]]);
    let badges = [
        "",
        "vip/1",
        "moderator/1",
        "lead_moderator/1",
        "broadcaster/1,vip/1",
    ];
    for (i, badges) in badges.iter().enumerate() {
        let text = message(&i.to_string(), 1000, "hello");
        chat.receive(&text.replace("@color", &format!("@badges={badges};color")));
    }
    chat.app.wait("the messages", |app| {
        let rows = app.rows.lock().unwrap();
        let moderate: Vec<_> = rows.iter().map(|row| row.moderates).collect();
        moderate == [false, false, true, true, true]
    });
}

#[test]
fn moderating_takes_the_permission() {
    let fake = Arc::new(FakeHttp::default());
    let user = r#"{"data":[{"id":"9","login":"bob","display_name":"Bob"}]}"#;
    fake.answer("helix/users", &[(200, user)]);
    let refused = r#"{"status":400,"message":"The user may not be banned."}"#;
    fake.answer("moderation/bans", &[(200, "{}"), (400, refused), (500, "")]);
    fake.answer("moderation/chat", &[(204, "")]);
    fake.answer("chat/pins", &[(204, "")]);
    fake.answer("chat/pins", &[(204, "")]);
    let http: Arc<dyn HttpClient> = fake.clone();
    let account = Keeper::default().account(never);
    let run = |action| smol::block_on(moderate(&account, &http, "5", action));
    let ban = |user_id: &str| Moderation::Ban {
        login: "bob".into(),
        user_id: user_id.into(),
    };
    assert_eq!(run(ban("9")), Err(ModerationError::SignedOut));

    let mut user = saved("good");
    account.set(Some(user.clone()));
    assert_eq!(run(ban("9")), Err(ModerationError::NotAllowed));
    assert_eq!(fake.times_asked("helix"), 0);

    user.tokens.scopes = vec![
        "moderator:manage:banned_users".into(),
        "moderator:manage:chat_messages".into(),
    ];
    account.set(Some(user));
    let message = "a".to_string();
    assert_eq!(
        run(Moderation::Delete {
            message: message.clone()
        }),
        Ok(())
    );
    assert_eq!(
        run(Moderation::Pin {
            message: message.clone()
        }),
        Ok(())
    );
    let of = "broadcaster_id=5&moderator_id=7&message_id=a";
    assert_eq!(fake.times_asked(of), 2);
    let secs = Some(600);
    assert_eq!(
        run(Moderation::PinDuration {
            message: message.clone(),
            secs
        }),
        Ok(())
    );
    assert_eq!(run(Moderation::Unpin { message }), Ok(()));
    assert_eq!(fake.times_asked(of), 4);
    assert_eq!(fake.times_asked("duration_seconds=600"), 1);
    // The id is only looked up when it is unknown.
    assert_eq!(run(ban("")), Ok(()));
    assert_eq!(fake.times_asked("helix/users"), 1);
    let reason = "The user may not be banned.".to_string();
    assert_eq!(run(ban("9")), Err(ModerationError::Refused { reason }));
    let timeout = Moderation::Timeout {
        login: "bob".into(),
        user_id: "9".into(),
        secs: 600,
    };
    assert_eq!(run(timeout), Err(ModerationError::Failed));
    fake.answer("moderation/bans", &[(204, "")]);
    let unban = Moderation::Unban {
        login: "bob".into(),
        user_id: "9".into(),
    };
    assert_eq!(run(unban), Ok(()));
    // Only this one has the user in its address.
    assert_eq!(fake.times_asked("moderator_id=7&user_id=9"), 1);
    assert_eq!(fake.times_asked("helix/users"), 1);
}

#[test]
fn a_timeout_is_typed_as_a_duration() {
    let secs = |typed: &str| timeout_secs(typed.into());
    assert_eq!(secs(" 90 "), Some(90));
    assert_eq!(secs("1h30m"), Some(5400));
    assert_eq!(secs("2w"), Some(1_209_600));
    for typed in ["", "0", "soon", "15d"] {
        assert_eq!(secs(typed), None, "{typed}");
    }
}

/// A page of followed channels that are live, given with their viewers.
fn live_page(channels: &[(&str, u32)], cursor: &str) -> String {
    let streams = channels.iter().map(|(login, viewers)| {
        serde_json::json!({
            "user_login": login, "user_name": login.to_uppercase(), "game_name": "Chess",
            "title": "Hi", "viewer_count": viewers,
            "thumbnail_url": format!("https://img/{login}-{{width}}x{{height}}.jpg"),
        })
    });
    let streams: Vec<_> = streams.collect();
    serde_json::json!({ "data": streams, "pagination": { "cursor": cursor } }).to_string()
}

#[test]
fn all_pages_of_live_followed_channels_are_loaded() {
    let fake = Arc::new(FakeHttp::default());
    let first = live_page(&[("bob", 50), ("cat", 20)], "next");
    // One has moved to the second page meanwhile, and one has grown.
    let second = live_page(&[("cat", 19), ("dan", 30)], "");
    fake.answer("streams/followed", &[(200, &first), (200, &second)]);
    let http: Arc<dyn HttpClient> = fake.clone();
    let account = Keeper::default().account(never);
    let live = || smol::block_on(follows::live(&account, &http));
    assert_eq!(live(), Err(FollowsError::Failed));
    assert_eq!(fake.times_asked("streams/followed"), 0);

    account.set(Some(saved("good")));
    let live = live().unwrap();
    let found: Vec<_> = live.iter().map(|c| (c.login.as_str(), c.viewers)).collect();
    assert_eq!(found, [("bob", 50), ("dan", 30), ("cat", 20)]);
    assert_eq!(
        (live[0].name.as_str(), live[0].game.as_str()),
        ("BOB", "Chess")
    );
    assert_eq!(live[0].picture, "https://img/bob-320x180.jpg");
    assert_eq!(fake.times_asked("user_id=7&first=100"), 2);
    assert_eq!(fake.times_asked("after=next"), 1);
}

#[test]
fn all_followed_channels_are_loaded_with_their_pictures() {
    let fake = Arc::new(FakeHttp::default());
    let page = |logins: &[&str], cursor: &str| {
        let channels = logins.iter().map(|login| {
            serde_json::json!({
                "broadcaster_id": format!("id-{login}"), "broadcaster_login": login,
                "broadcaster_name": login.to_uppercase(), "followed_at": "",
            })
        });
        let channels: Vec<_> = channels.collect();
        serde_json::json!({ "data": channels, "pagination": { "cursor": cursor } }).to_string()
    };
    let (first, second) = (page(&["dan", "bob"], "next"), page(&["bob", "cat"], ""));
    fake.answer("channels/followed", &[(200, &first), (200, &second)]);
    let user = r#"{"data":[{"id":"id-cat","login":"cat","display_name":"CAT",
        "profile_image_url":"https://img/cat"}]}"#;
    fake.answer("helix/users", &[(200, user)]);
    let http: Arc<dyn HttpClient> = fake.clone();
    let account = Keeper::default().account(never);
    account.set(Some(saved("good")));
    let all = smol::block_on(follows::all(&account, &http)).unwrap();
    let found: Vec<_> = all
        .iter()
        .map(|c| (c.login.as_str(), c.name.as_str()))
        .collect();
    assert_eq!(found, [("bob", "BOB"), ("cat", "CAT"), ("dan", "DAN")]);
    assert_eq!(
        (all[0].picture.as_str(), all[1].picture.as_str()),
        ("", "https://img/cat")
    );
    assert_eq!(fake.times_asked("after=next"), 1);
}

#[test]
fn the_avatar_is_that_of_the_account() {
    let fake = Arc::new(FakeHttp::default());
    let user = |picture: &str| {
        format!(
            r#"{{"data":[{{"id":"7","login":"cat","display_name":"Cat",
            "profile_image_url":"{picture}"}}]}}"#
        )
    };
    let (some, none) = (user("https://img/cat"), user(""));
    fake.answer("helix/users", &[(200, &some), (200, &none)]);
    let http: Arc<dyn HttpClient> = fake.clone();
    let account = Keeper::default().account(never);
    let avatar = || smol::block_on(account.clone().avatar(http.clone()));
    assert_eq!(avatar(), None);
    assert_eq!(fake.times_asked("helix/users"), 0);

    account.set(Some(saved("good")));
    assert_eq!(avatar().as_deref(), Some("https://img/cat"));
    assert_eq!(avatar(), None);
}

#[test]
fn a_search_goes_on_until_nothing_more_is_found() {
    let fake = Arc::new(FakeHttp::default());
    let found = r#"{"data":[{"broadcaster_login":"cat","display_name":"Cat"}],
        "pagination":{"cursor":"more"}}"#;
    let end = r#"{"data":[],"pagination":{"cursor":"more"}}"#;
    fake.answer("search/channels", &[(200, found), (200, end)]);
    let http: Arc<dyn HttpClient> = fake.clone();
    let account = Keeper::default().account(never);
    account.set(Some(saved("good")));
    let search = |after| smol::block_on(follows::search(&account, &http, "cat", after)).unwrap();
    let first = search(None);
    assert_eq!(
        (first.channels.len(), first.next.as_deref()),
        (1, Some("more"))
    );
    let last = search(first.next.as_deref());
    assert_eq!((last.channels.len(), last.next), (0, None));
    assert_eq!(fake.times_asked("query=cat&after=more"), 1);
}

#[test]
fn a_sign_in_that_ended_is_noticed_when_loading_followed_channels() {
    let fake = Arc::new(FakeHttp::default());
    fake.answer("streams/followed", &[(401, "{}")]);
    fake.answer("oauth2/validate", &[(401, "{}")]);
    let http: Arc<dyn HttpClient> = fake;
    let account = Keeper::default().account(|_| Err(TokenError::Rejected("".into())));
    account.set(Some(saved("old")));
    let live = smol::block_on(follows::live(&account, &http));
    assert_eq!(live, Err(FollowsError::Failed));
    let start = Instant::now();
    while account.state() != AccountState::SignedOut {
        assert!(start.elapsed().as_secs() < 10);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn rows_are_made_again_when_the_options_change() {
    let chat = chat(vec![vec![]]);
    let raw = message("a", 1_000, "hi").replace("display-name=", "display-name=太郎;x=");
    chat.receive(&raw);
    chat.app.wait("a row", |app| app.texts().len() == 1);
    let name = |app: &App| app.rows.lock().unwrap()[0].name.clone();
    let login = chat.app.rows.lock().unwrap()[0].login.clone();
    assert_eq!(name(&chat.app), format!("太郎 ({login})"));
    let options = |names| Options {
        names,
        max_rows: MAX_ROWS as u32,
        allow_duplicates: true,
        proxy: false,
    };
    options(Names::Login).apply();
    chat.inputs.try_send(Input::Options).unwrap();
    chat.app.wait("the other name", |app| name(app) == login);
    options(Names::Both).apply();
}

#[test]
fn the_app_hears_of_new_mentions_only() {
    let account = Keeper::default().account(never);
    let chat = chat_as(vec![vec![message("a", 1_000, "@ann old")]], account);
    chat.inputs
        .try_send(Input::Account(Some("ann".into())))
        .unwrap();
    chat.app.wait("the history", |app| app.texts().len() == 1);
    let mentions = |app: &App| {
        let updates = app.updates.lock().unwrap();
        updates
            .iter()
            .filter(|(_, update)| update.mentioned)
            .count()
    };
    assert_eq!(mentions(&chat.app), 0);
    chat.receive(&message("b", 2_000, "@ann new").replace("ann!ann@ann", "bob!bob@bob"));
    chat.app.wait("the mention", |app| app.texts().len() == 2);
    assert_eq!(mentions(&chat.app), 1);
}

#[test]
fn open_channels_that_are_live_are_known() {
    let fake = Arc::new(FakeHttp::default());
    fake.answer(
        "helix/streams?",
        &[(200, &live_page(&[("bob", 5)], "")), (503, "")],
    );
    let http: Arc<dyn HttpClient> = fake;
    let account = Keeper::default().account(never);
    account.set(Some(saved("good")));
    let logins = ["bob".to_string(), "cat".to_string()];
    let live = || smol::block_on(follows::live_among(&account, &http, &logins));
    assert_eq!(live(), Ok(vec!["bob".to_string()]));
    assert_eq!(live(), Err(FollowsError::Failed));
}

#[test]
fn links_to_images_and_clips_have_previews() {
    let fake = Arc::new(FakeHttp::default());
    // Three by two pixels.
    let bmp = [
        "BM\u{4e}\0\0\0\0\0\0\0\u{36}\0\0\0\u{28}\0\0\0\u{3}\0\0\0\u{2}\0\0\0\u{1}\0\u{18}\0",
        &"\0".repeat(48),
    ]
    .concat();
    fake.answer("cat.bmp", &[(503, ""), (200, &bmp), (404, "")]);
    fake.answer("page", &[(200, "text")]);
    let clip = r#"{"data":[{"title":"Wow","broadcaster_name":"Bob","creator_name":"Cat",
        "game_id":"","view_count":7,"created_at":"2026-12-18T11:52:59Z","thumbnail_url":"https://x/none.png"}]}"#;
    fake.answer("helix/clips", &[(200, clip)]);
    let http: Arc<dyn HttpClient> = fake.clone();
    let account = Keeper::default().account(never);
    let found = |url: &str| smol::block_on(preview(&account, &http, url, 1));

    let image = "https://example.com/cat.bmp";
    assert_eq!(found(image), Err(PreviewError::TryLater));
    // The second time from the file.
    for _ in 0..2 {
        let Ok(Some(LinkPreview::Image {
            file,
            width,
            height,
        })) = found(image)
        else {
            panic!("no image");
        };
        assert_eq!((width, height), (3, 2));
        assert_eq!(std::fs::read(file).unwrap(), bmp.as_bytes());
    }
    assert_eq!(fake.times_asked("cat.bmp"), 2);
    assert_eq!(found("https://example.com/page"), Ok(None));

    let link = "https://clips.twitch.tv/Some-Clip";
    assert_eq!(found(link), Err(PreviewError::TryLater));
    account.set(Some(saved("good")));
    let Ok(Some(LinkPreview::Clip { clip })) = found(link) else {
        panic!("no clip");
    };
    assert_eq!((clip.title.as_str(), clip.channel.as_str()), ("Wow", "Bob"));
    assert_eq!((clip.views, clip.picture), (7, None));
}

#[test]
fn links_to_images_are_told_from_pages() {
    for (url, is_image) in [
        ("https://example.com/cat.png?x=1", true),
        ("https://imgur.com/abc", true),
        ("https://cdn.7tv.app/emote/1/4x.webp", true),
        ("https://7tv.app/emotes/1", false),
        ("https://example.com/page", false),
    ] {
        assert_eq!(is_image_link(url.into()), is_image, "{url}");
    }
}

#[test]
fn shows_what_automod_holds_and_what_became_of_it() {
    let chat = chat(Vec::new());
    let hold = AutoModHold {
        broadcaster_login: "chan".into(),
        user_id: "7".into(),
        user_login: "bob".into(),
        user_name: "Bob".into(),
        message_id: "held".into(),
        text: "a bad word".into(),
        reason: "blocked_term".into(),
        blocked_terms: vec!["bad".into()],
    };
    chat.inputs.try_send(Input::Held(Box::new(hold))).unwrap();
    let status = |app: &App| {
        let rows = app.rows.lock().unwrap();
        rows.iter()
            .find_map(|row| row.hold.as_ref().map(|hold| hold.status))
    };
    chat.app
        .wait("held", |app| status(app) == Some(HoldStatus::Pending));
    chat.inputs
        .try_send(Input::Reviewed("held".into(), AutoModStatus::Allowed))
        .unwrap();
    chat.app
        .wait("allowed", |app| status(app) == Some(HoldStatus::Allowed));
}

#[test]
fn the_subscriptions_of_a_channel_are_listed_once_to_delete_them() {
    let of = |id: &str, topic: &str, channel: &str, session: &str| {
        format!(
            r#"{{"id":"{id}","type":"{topic}","condition":{{"broadcaster_user_id":"{channel}"}},"transport":{{"session_id":"{session}"}}}}"#
        )
    };
    let all = [
        of("hold", "automod.message.hold", "5", "now"),
        of("update", "automod.message.update", "5", "now"),
        of("channel", "automod.message.hold", "6", "now"),
        of("session", "automod.message.hold", "5", "other"),
        of("topic", "user.whisper.message", "5", "now"),
    ];
    let fake = Arc::new(FakeHttp::default());
    fake.answer("subscriptions?id=", &[(204, "")]);
    let list = format!(r#"{{"data":[{}]}}"#, all.join(","));
    fake.answer("eventsub/subscriptions", &[(200, &list)]);
    let http: Arc<dyn HttpClient> = fake.clone();
    let account = Keeper::default().account(never);
    account.set(Some(saved("good")));
    let helix = account.helix(&http).unwrap();
    smol::block_on(automod::delete(&helix, "5", "now"));
    assert_eq!(fake.times_asked("eventsub/subscriptions"), 3);
    assert_eq!(fake.times_asked("subscriptions?id=hold"), 1);
    assert_eq!(fake.times_asked("subscriptions?id=update"), 1);
}

#[test]
fn the_chats_use_the_block_list_that_the_settings_show() {
    let fake = Arc::new(FakeHttp::default());
    let of = |id: &str| {
        format!(r#"{{"data":[{{"user_id":"{id}","user_login":"bob","display_name":"Bob"}}]}}"#)
    };
    fake.answer("users/blocks", &[(200, &of("8")), (200, &of("9"))]);
    let http: Arc<dyn HttpClient> = fake.clone();
    let account = Keeper::default().account(never);
    let mut user = saved("good");
    user.tokens.scopes = vec!["user:manage:blocked_users".into()];
    account.set(Some(user));
    smol::block_on(account.clone().load_blocked(http.clone()));
    assert!(account.blocked().contains("8"));

    let shown = smol::block_on(blocked_users(&account, &http)).unwrap();
    assert_eq!(shown[0].user_id, "9");
    assert_eq!(*account.blocked(), HashSet::from(["9".to_string()]));

    // A user was blocked while the list was on its way.
    let before = account.blocked();
    account.note_blocked("7", "5".into(), true);
    account.note_all_blocked("7", &before, HashSet::new());
    assert!(account.blocked().contains("5"));
}

#[test]
fn the_oldest_previews_go_when_there_is_no_room() {
    let dir = std::env::temp_dir().join(format!("purrly-room-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let room = Room::new(100);
    let add = |name: &str, age: u64| {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        file.set_len(30).unwrap();
        let written = std::time::SystemTime::now() - Duration::from_secs(age);
        file.set_modified(written).unwrap();
        room.add(&dir, 30);
    };
    let left = || {
        let files = std::fs::read_dir(&dir).unwrap();
        let mut names: Vec<_> = files.map(|f| f.unwrap().file_name()).collect();
        names.sort();
        names
    };
    for (name, age) in [("a", 50), ("b", 40), ("c", 30)] {
        add(name, age);
    }
    assert_eq!(left(), ["a", "b", "c"]);
    add("d", 20);
    assert_eq!(left(), ["b", "c", "d"]);
    // Emptied by the system: what was added up is too much, and counted anew.
    for name in left() {
        std::fs::remove_file(dir.join(name)).unwrap();
    }
    add("e", 10);
    assert_eq!(left(), ["e"]);
    std::fs::remove_dir_all(&dir).unwrap();
}
