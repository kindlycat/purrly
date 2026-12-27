//! Raw chat lines go in, and an app that only follows the updates has to end up
//! with the right rows.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use http_client::{AsyncBody, HttpClient, Request, Response, Url, http};
use purrly_core::twitch::irc::{IrcEvent, handle_line};

use crate::channel::{ChannelListener, Connection, History, Update};
use crate::row::{Part, Row, RowKind};
use crate::session::{Input, MAX_ROWS, Session};

/// Answers with the recent messages it was given, and has nothing else.
#[derive(Default)]
struct FakeHttp {
    /// The answers to one request after the other.
    recent: Mutex<Vec<Vec<String>>>,
    asked: Mutex<Vec<String>>,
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
        self.asked.lock().unwrap().push(url);
        Box::pin(async move {
            let (status, body) = match answer {
                Some(lines) => (200, format!("{{\"messages\":{lines:?}}}")),
                None => (404, "{}".to_string()),
            };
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
    _session: smol::Task<()>,
}

/// A channel with these recent messages, for one request after the other.
fn chat(recent: Vec<Vec<String>>) -> Chat {
    // Not the folder of the desktop app.
    let dir = std::env::temp_dir().join(format!("purrly-ffi-{}", std::process::id()));
    purrly_core::paths::set_app_dir(dir);
    let app = Arc::new(App::default());
    let http = Arc::new(FakeHttp {
        recent: Mutex::new(recent),
        ..FakeHttp::default()
    });
    let (session, inputs) = Session::new("chan".into(), http.clone(), app.clone());
    let (irc, events) = async_channel::unbounded();
    Chat {
        app,
        http,
        irc,
        inputs,
        _session: smol::spawn(session.run(events)),
    }
}

impl Chat {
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
    let mention = Part::Mention {
        text: "@Ann".into(),
        login: "ann".into(),
        color: Some(0xff0000),
    };
    assert!(row.parts.contains(&mention), "{:?}", row.parts);
    let is_link = |part: &Part| matches!(part, Part::Link { url, .. } if url.contains("example"));
    assert!(row.parts.iter().any(is_link), "{:?}", row.parts);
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
