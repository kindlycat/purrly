//! The signed-in account: signing in, keeping its tokens, and replacing them
//! when they no longer work.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use http_client::HttpClient;
use purrly_core::chat::blocked::with_changes;
use purrly_core::chat::emote_sets::AccountEmotes;
use purrly_core::net::{online, retry::retry};
use purrly_core::time::now_secs;
use purrly_core::twitch::Helix;
use purrly_core::twitch::oauth::{
    self, BLOCK_SCOPES, CLIENT_ID, DeviceCode, MOBILE_SCOPES, PendingAuth, TokenError, Tokens,
};
use serde::{Deserialize, Serialize};

/// What the app does for the account. Only `load` may be called on the main
/// thread, when the `Client` is made.
#[uniffi::export(with_foreign)]
pub trait AccountKeeper: Send + Sync {
    /// What was last saved.
    fn load(&self) -> Option<String>;

    /// Saves the account where only this app can read it: it holds the tokens.
    /// `None` when signed out. Must be done when it returns, and must not call
    /// the `Client`.
    fn save(&self, account: Option<String>);

    /// Another account is used now, or none.
    fn changed(&self, account: AccountState);
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum AccountState {
    SignedOut,
    /// Twitch no longer accepts the sign-in, so the user has to sign in again.
    Expired,
    SignedIn {
        login: String,
        name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum SignInError {
    /// The user refused it or took too long, or Twitch could not be reached.
    #[error("the sign-in was not completed")]
    NotCompleted,
    #[error("the sign-in was cancelled")]
    Cancelled,
}

/// The account as it is saved.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Saved {
    pub tokens: Tokens,
    pub id: String,
    pub login: String,
    pub name: String,
}

/// Something that uses the account, such as an open channel.
pub trait Member: Send + Sync {
    /// Uses `account` from now on. Also called with new tokens of the same one.
    fn use_account(&self, account: Option<Saved>);

    /// The account can write these Twitch emotes. `None` when they are not
    /// known (yet).
    fn use_emotes(&self, emotes: Option<Arc<AccountEmotes>>);

    /// The users with these ids are blocked by the account.
    fn use_blocked(&self, _: Arc<HashSet<String>>) {}

    /// The options changed in a way that rows may look different.
    fn use_options(&self) {}

    /// What was saved of the emotes is gone.
    fn reload(&self) {}
}

/// Gets new tokens instead of a refused access token.
type Replace = Box<dyn Fn(&str) -> Result<Tokens, TokenError> + Send + Sync>;

pub struct Account {
    keeper: Arc<dyn AccountKeeper>,
    /// `None` when signed out. Saved while it is locked, so that the last change
    /// is also the last one saved.
    saved: Mutex<Option<Saved>>,
    /// Locked while the members are told about a change, so that they hear of
    /// changes in order.
    members: Mutex<Vec<Weak<dyn Member>>>,
    /// With the id of the account that they belong to.
    emotes: Mutex<Option<(String, Arc<AccountEmotes>)>>,
    blocked: Mutex<Option<Blocked>>,
    replace: Replace,
}

/// The users an account blocked.
struct Blocked {
    /// The id of that account.
    of: String,
    users: Arc<HashSet<String>>,
    /// While the list is being loaded: the users blocked (`true`) and unblocked
    /// meanwhile, which it may not know about.
    changes: Option<Vec<(String, bool)>>,
}

impl Blocked {
    fn new(of: String) -> Self {
        Self {
            of,
            users: Arc::default(),
            changes: None,
        }
    }
}

/// Lets the core refresh the tokens.
struct Store(Arc<Account>);

impl oauth::TokenStore for Store {
    fn load(&self) -> Option<Tokens> {
        self.0.current().map(|account| account.tokens)
    }

    fn replace(&self, used: &str, fresh: &Tokens) -> bool {
        let mut saved = lock(&self.0.saved);
        let current = saved
            .as_mut()
            .filter(|account| account.tokens.refresh_token.as_deref() == Some(used));
        let Some(account) = current else {
            return false;
        };
        account.tokens = fresh.clone();
        self.0.save(&saved);
        true
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Account {
    /// The account that was used last, if any.
    pub fn restore(keeper: Arc<dyn AccountKeeper>) -> Arc<Self> {
        let replace = |refused: &str| oauth::replace_rejected(CLIENT_ID, refused);
        let account = Self::with(keeper, Box::new(replace));
        oauth::set_token_store(Store(account.clone()));
        account
    }

    pub(crate) fn with(keeper: Arc<dyn AccountKeeper>, replace: Replace) -> Arc<Self> {
        let saved = keeper
            .load()
            .and_then(|account| serde_json::from_str(&account).ok());
        Arc::new(Self {
            keeper,
            saved: Mutex::new(saved),
            members: Mutex::default(),
            emotes: Mutex::default(),
            blocked: Mutex::default(),
            replace,
        })
    }

    pub fn current(&self) -> Option<Saved> {
        lock(&self.saved).clone()
    }

    pub fn state(&self) -> AccountState {
        match self.current() {
            Some(account) => AccountState::SignedIn {
                login: account.login,
                name: account.name,
            },
            None => AccountState::SignedOut,
        }
    }

    fn save(&self, account: &Option<Saved>) {
        let text = account
            .as_ref()
            .and_then(|account| serde_json::to_string(account).ok());
        self.keeper.save(text);
    }

    /// Tells `member` about the account now, and about every change.
    pub fn join(&self, member: Weak<dyn Member>) {
        let mut members = lock(&self.members);
        members.retain(|member| member.strong_count() > 0);
        if let Some(member) = member.upgrade() {
            member.use_account(self.current());
            member.use_blocked(self.blocked());
            member.use_emotes(self.emotes());
        }
        members.push(member);
    }

    /// Tells each member. The list stays locked meanwhile, so that they hear of
    /// changes in their order, and `what` is read under that lock.
    fn tell_each<T>(&self, what: impl FnOnce() -> T, tell: impl Fn(&dyn Member, &T)) {
        let members = lock(&self.members);
        let what = what();
        for member in members.iter().filter_map(Weak::upgrade) {
            tell(member.as_ref(), &what);
        }
    }

    fn tell_members(&self) {
        self.tell_each(
            || self.current(),
            |member, account| member.use_account(account.clone()),
        );
    }

    /// The Twitch emotes of the current account.
    fn emotes(&self) -> Option<Arc<AccountEmotes>> {
        let id = self.current()?.id;
        let emotes = lock(&self.emotes);
        let (of, emotes) = emotes.as_ref()?;
        (*of == id).then(|| emotes.clone())
    }

    pub fn tell_reload(&self) {
        self.tell_each(|| (), |member, _| member.reload());
    }

    pub fn tell_options(&self) {
        self.tell_each(|| (), |member, _| member.use_options());
    }

    fn tell_emotes(&self) {
        self.tell_each(
            || self.emotes(),
            |member, emotes| member.use_emotes(emotes.clone()),
        );
    }

    /// The ids of the users that the current account blocked, as far as they are
    /// known.
    pub fn blocked(&self) -> Arc<HashSet<String>> {
        let id = self.current().map(|account| account.id);
        let blocked = lock(&self.blocked);
        let ours = blocked.as_ref().filter(|b| Some(&b.of) == id.as_ref());
        ours.map(|b| b.users.clone()).unwrap_or_default()
    }

    fn tell_blocked(&self) {
        self.tell_each(
            || self.blocked(),
            |member, blocked| member.use_blocked(blocked.clone()),
        );
    }

    /// Loads the users that the account blocked, unless that is under way or the
    /// sign-in does not allow it.
    pub async fn load_blocked(self: Arc<Self>, http: Arc<dyn HttpClient>) {
        let Some(account) = self.current() else {
            return;
        };
        if !account.tokens.allow(BLOCK_SCOPES) {
            return;
        }
        let id = account.id;
        {
            let mut blocked = lock(&self.blocked);
            if blocked.as_ref().is_none_or(|b| b.of != id) {
                *blocked = Some(Blocked::new(id.clone()));
            }
            let Some(blocked) = blocked.as_mut() else {
                return;
            };
            if blocked.changes.is_some() {
                return;
            }
            blocked.changes = Some(Vec::new());
        }
        let same = || self.current().is_some_and(|account| account.id == id);
        let load = || async {
            // Each time anew: its token may have been replaced.
            let helix = self.helix(&http);
            let helix = helix.ok_or_else(|| anyhow::anyhow!("signed out"))?;
            helix.blocked_users(&id).await
        };
        let users = retry(load, same).await;
        if let Some(blocked) = lock(&self.blocked).as_mut().filter(|b| b.of == id) {
            let changes = blocked.changes.take();
            let Some(users) = users else { return };
            let users = users.into_iter().map(|user| user.user_id);
            blocked.users = Arc::new(with_changes(users, changes.unwrap_or_default()));
        }
        self.tell_blocked();
    }

    /// The account `of` blocked these users, as Twitch lists them. `before` is what
    /// [`Self::blocked`] was when the list was asked for: if that changed since, the
    /// list may not know about it, and is not used.
    pub fn note_all_blocked(&self, of: &str, before: &HashSet<String>, users: HashSet<String>) {
        let current = self.current();
        if current.is_none_or(|account| account.id != of) || *self.blocked() != *before {
            return;
        }
        {
            let mut all = lock(&self.blocked);
            if all.as_ref().is_none_or(|b| b.of != of) {
                *all = Some(Blocked::new(of.to_string()));
            }
            let Some(all) = all.as_mut() else { return };
            all.users = Arc::new(users);
        }
        self.tell_blocked();
    }

    /// The account `of` blocked the user with this id, or no longer does.
    pub fn note_blocked(&self, of: &str, user_id: String, blocked: bool) {
        {
            let mut all = lock(&self.blocked);
            if all.as_ref().is_none_or(|b| b.of != of) {
                *all = Some(Blocked::new(of.to_string()));
            }
            let Some(all) = all.as_mut() else { return };
            if let Some(changes) = &mut all.changes {
                changes.push((user_id.clone(), blocked));
            }
            let users = Arc::make_mut(&mut all.users);
            if blocked {
                users.insert(user_id);
            } else {
                users.remove(&user_id);
            }
        }
        self.tell_blocked();
    }

    /// Loads the Twitch emotes that the account can write.
    pub async fn load_emotes(self: Arc<Self>, http: Arc<dyn HttpClient>) {
        let Some(id) = self.current().map(|account| account.id) else {
            return;
        };
        let same = || self.current().is_some_and(|account| account.id == id);
        let load = || async {
            // Each time anew: its token may have been replaced.
            let helix = self.helix(&http);
            let helix = helix.ok_or_else(|| anyhow::anyhow!("signed out"))?;
            AccountEmotes::load(&helix, &id).await
        };
        if let Some(emotes) = retry(load, same).await
            && same()
        {
            *lock(&self.emotes) = Some((id.clone(), Arc::new(emotes)));
            self.tell_emotes();
        }
    }

    /// The address of the account's avatar. `None` when there is none, or when
    /// another account is used before it is known.
    pub async fn avatar(self: Arc<Self>, http: Arc<dyn HttpClient>) -> Option<String> {
        let id = self.current()?.id;
        let same = || self.current().is_some_and(|account| account.id == id);
        let load = || async {
            // Each time anew: its token may have been replaced.
            let helix = self.helix(&http);
            let helix = helix.ok_or_else(|| anyhow::anyhow!("signed out"))?;
            helix.current_user().await
        };
        let user = retry(load, same).await.flatten()?;
        (user.id == id && !user.profile_image_url.is_empty()).then_some(user.profile_image_url)
    }

    /// Uses `account` instead of the current one, or none.
    pub fn set(&self, account: Option<Saved>) {
        {
            let mut saved = lock(&self.saved);
            *saved = account;
            self.save(&saved);
        }
        self.keeper.changed(self.state());
        self.tell_members();
        // Those of the previous account no longer count.
        self.tell_blocked();
        self.tell_emotes();
    }

    /// Twitch refused the access token `refused`. Gets new tokens for it, unless
    /// that already happened. Signs out if Twitch does not give any; after other
    /// failures, such as no network, the account is kept. Blocks.
    pub fn refused(&self, refused: &str) {
        match (self.replace)(refused) {
            Ok(_) => self.tell_members(),
            Err(TokenError::Failed(_)) => {}
            Err(TokenError::Rejected(_)) => {
                {
                    let mut saved = lock(&self.saved);
                    // The user may have signed in again meanwhile.
                    if saved
                        .as_ref()
                        .is_none_or(|account| account.tokens.access_token != refused)
                    {
                        return;
                    }
                    *saved = None;
                    self.save(&saved);
                }
                self.keeper.changed(AccountState::Expired);
                self.tell_members();
                self.tell_blocked();
                self.tell_emotes();
            }
        }
    }

    /// Twitch's API as this account. `None` when signed out.
    pub fn helix(self: &Arc<Self>, http: &Arc<dyn HttpClient>) -> Option<Helix> {
        let token = self.current()?.tokens.access_token;
        let account = Arc::downgrade(self);
        let refresher = move |refused: &str| {
            let fresh = (account.upgrade()?.replace)(refused).ok()?;
            Some(fresh.access_token)
        };
        Some(Helix::new(CLIENT_ID, token, http.clone()).with_refresher(Arc::new(refresher)))
    }

    /// Asks Twitch at once and then every hour whether the sign-in is still
    /// good, which it requires of all apps.
    pub async fn keep_checking(self: Arc<Self>, http: Arc<dyn HttpClient>) {
        let changes = online::changes();
        loop {
            self.clone().check(&http).await;
            // By the clock: timers stand still while the phone sleeps.
            let next = now_secs() + CHECK_INTERVAL.as_secs();
            while let Some(left) = next.checked_sub(now_secs()).filter(|left| *left > 0) {
                online::sleep(Duration::from_secs(left), &changes).await;
            }
        }
    }

    pub(crate) async fn check(self: Arc<Self>, http: &Arc<dyn HttpClient>) {
        let Some(account) = self.current() else {
            return;
        };
        let token = account.tokens.access_token;
        let same = || {
            let current = self.current();
            current.is_some_and(|account| account.tokens.access_token == token)
        };
        let valid = retry(|| oauth::is_valid(http, &token), same).await;
        if valid == Some(false) {
            let account = self.clone();
            smol::unblock(move || account.refused(&token)).await;
        }
    }
}

const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// A sign-in on Twitch's website, which leads the user back to an address that
/// the app itself answers.
#[derive(uniffi::Object)]
pub struct SignIn {
    pending: PendingAuth,
    http: Arc<dyn HttpClient>,
    account: Arc<Account>,
    /// What Twitch gave after the user approved.
    code: Mutex<Option<String>>,
    /// Closed when the sign-in is cancelled.
    cancel: async_channel::Sender<()>,
    cancelled: async_channel::Receiver<()>,
}

/// How long to try to finish a sign-in without a network.
const FINISH_SECS: u64 = 30;

impl SignIn {
    pub(crate) fn new(http: Arc<dyn HttpClient>, account: Arc<Account>) -> Arc<Self> {
        let (cancel, cancelled) = async_channel::bounded(1);
        Arc::new(Self {
            pending: PendingAuth::new(CLIENT_ID.to_string(), MOBILE_SCOPES),
            http,
            account,
            code: Mutex::default(),
            cancel,
            cancelled,
        })
    }

    pub(crate) async fn use_code(&self, code: &str) -> Result<(), SignInError> {
        let ends = now_secs() + FINISH_SECS;
        let in_time = || now_secs() < ends;
        let exchange = || oauth::exchange_code(&self.http, &self.pending, code);
        let tokens = retry(exchange, in_time).await;
        let tokens = tokens.ok_or(SignInError::NotCompleted)?;
        use_tokens(&self.http, &self.account, tokens, in_time).await
    }
}

/// Uses the account that `tokens` belong to. Without a network, tries again while
/// `in_time`.
async fn use_tokens(
    http: &Arc<dyn HttpClient>,
    account: &Arc<Account>,
    tokens: Tokens,
    in_time: impl Fn() -> bool,
) -> Result<(), SignInError> {
    let helix = Helix::new(CLIENT_ID, tokens.access_token.clone(), http.clone());
    let user = retry(|| helix.current_user(), in_time).await.flatten();
    let user = user.ok_or(SignInError::NotCompleted)?;
    let saved = Saved {
        tokens,
        name: user.shown_name(),
        id: user.id,
        login: user.login,
    };
    let current = account.clone();
    smol::unblock(move || current.set(Some(saved))).await;
    smol::spawn(account.clone().load_emotes(http.clone())).detach();
    smol::spawn(account.clone().load_blocked(http.clone())).detach();
    Ok(())
}

#[uniffi::export]
impl SignIn {
    /// The address of Twitch's page. To be opened once `approved` is waiting.
    pub fn address(&self) -> String {
        self.pending.authorize_url()
    }

    /// Waits until the user has approved the sign-in. The page is not needed
    /// any more then.
    pub async fn approved(&self) -> Result<(), SignInError> {
        let cancelled = async {
            let _ = self.cancelled.recv().await;
            Err(SignInError::Cancelled)
        };
        let approved = async {
            let code = oauth::wait_for_code(&self.pending.state).await;
            code.map_err(|_| SignInError::NotCompleted)
        };
        let code = smol::future::or(cancelled, approved).await?;
        *lock(&self.code) = Some(code);
        Ok(())
    }

    /// Uses the account, after `approved`.
    pub async fn finish(&self) -> Result<(), SignInError> {
        let code = lock(&self.code).take();
        let code = code.ok_or(SignInError::NotCompleted)?;
        self.use_code(&code).await
    }

    /// Makes `approved` stop waiting.
    pub fn cancel(&self) {
        self.cancel.close();
    }
}

/// A sign-in with a code that the user enters at twitch.tv/activate, on any
/// device. For where Twitch's page does not let users sign in, such as emulators.
#[derive(uniffi::Object)]
pub struct CodeSignIn {
    http: Arc<dyn HttpClient>,
    account: Arc<Account>,
    code: Mutex<Option<DeviceCode>>,
    /// Closed when the sign-in is cancelled.
    cancel: async_channel::Sender<()>,
    cancelled: async_channel::Receiver<()>,
}

impl CodeSignIn {
    pub(crate) fn new(http: Arc<dyn HttpClient>, account: Arc<Account>) -> Arc<Self> {
        let (cancel, cancelled) = async_channel::bounded(1);
        Arc::new(Self {
            http,
            account,
            code: Mutex::default(),
            cancel,
            cancelled,
        })
    }

    async fn unless_cancelled<T>(
        &self,
        what: impl Future<Output = Result<T, SignInError>>,
    ) -> Result<T, SignInError> {
        let cancelled = async {
            let _ = self.cancelled.recv().await;
            Err(SignInError::Cancelled)
        };
        smol::future::or(cancelled, what).await
    }
}

#[uniffi::export]
impl CodeSignIn {
    /// Gets the code that the user has to enter.
    pub async fn code(&self) -> Result<String, SignInError> {
        let ends = now_secs() + FINISH_SECS;
        let code = self.unless_cancelled(async {
            let ask = || oauth::device_code(&self.http, CLIENT_ID, MOBILE_SCOPES);
            let code = retry(ask, || now_secs() < ends).await;
            code.ok_or(SignInError::NotCompleted)
        });
        let code = code.await?;
        let shown = code.user_code.clone();
        *lock(&self.code) = Some(code);
        Ok(shown)
    }

    /// Waits until the user has entered the code, and uses the account.
    pub async fn finish(&self) -> Result<(), SignInError> {
        let code = lock(&self.code).take();
        let code = code.ok_or(SignInError::NotCompleted)?;
        let tokens = self.unless_cancelled(async {
            let tokens = oauth::wait_for_device(&self.http, CLIENT_ID, MOBILE_SCOPES, &code);
            tokens.await.map_err(|_| SignInError::NotCompleted)
        });
        let tokens = tokens.await?;
        let ends = now_secs() + FINISH_SECS;
        use_tokens(&self.http, &self.account, tokens, || now_secs() < ends).await
    }

    /// Makes the others stop waiting.
    pub fn cancel(&self) {
        self.cancel.close();
    }
}
