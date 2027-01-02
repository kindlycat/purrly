//! `purrly-core` for the mobile apps. UniFFI makes Swift and Kotlin code from
//! what is exported here.

mod account;
mod automod;
mod blocking;
mod cards;
mod channel;
mod decode;
mod effects;
mod follows;
mod images;
mod moderation;
mod options;
mod panel;
mod preview;
mod recent;
mod row;
mod session;
mod stream;
mod suggest;
#[cfg(test)]
mod tests;
mod theme;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use http_client::HttpClient;
use purrly_core::{emotes, images::files, net, paths, twitch};

pub use account::{AccountKeeper, AccountState, CodeSignIn, SignIn, SignInError};
pub use cards::{Cards, Pin, Round, RoundOption};
pub use channel::{Changed, Channel, ChannelListener, Connection, History, SendError, Update};
pub use decode::{Decoded, DecodedFrame, decode_image};
pub use effects::{EmoteSize, emote_size};
pub use follows::{ChannelSuggestion, FollowedChannel, FollowsError, FoundChannels, LiveChannel};
pub use images::PanelImage;
pub use moderation::{Moderation, ModerationError, timeout_secs};
pub use options::{Names, Options};
pub use panel::{EmoteGroup, EmoteTab, PanelEmote};
pub use preview::{ClipCard, LinkPreview, PreviewError};
pub use row::{Highlight, Hold, HoldStatus};
pub use row::{Part, Reply, Row, RowKind};
pub use stream::{ClipError, StreamError, StreamInfo, StreamPlaylist, StreamPlaylists};
pub use suggest::{EmoteImage, Suggestion, Suggestions, WrittenEmote, WrittenMention};
pub use theme::{HighlightColors, Theme, ThemeColors};
pub use theme::{highlight_colors, mix_colors, readable_color, theme_colors};

uniffi::setup_scaffolding!();

/// Purrly without its UI. The app needs one.
#[derive(uniffi::Object)]
pub struct Client {
    http: Arc<dyn HttpClient>,
    images: images::Images,
    account: Arc<account::Account>,
    reviews: Arc<automod::Reviews>,
}

const PRUNE_INTERVAL: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum OpenError {
    #[error("this is not the name of a Twitch channel")]
    InvalidName,
}

/// The name in lowercase of the channel given by its name or a link to it, as
/// `Channel.login` tells it. `None` if it is no such name.
#[uniffi::export]
pub fn channel_login(name: String) -> Option<String> {
    twitch::channel_login(&name)
}

#[uniffi::export]
impl Client {
    /// `folder` is where the app may keep its files, and `cache` where it keeps
    /// what can be downloaded again: a folder of its own, as all in it may be
    /// deleted. Asks `keeper` for the account at once.
    #[uniffi::constructor]
    pub fn new(
        folder: String,
        cache: String,
        keeper: Arc<dyn AccountKeeper>,
        options: Options,
    ) -> Arc<Self> {
        paths::set_dirs(PathBuf::from(folder), PathBuf::from(cache));
        // Before anything is loaded: it may have to go through the proxy.
        options.apply();
        purrly_core::old_cache::move_to_cache();
        files::warm_image_cache();
        // Files expire while the app runs too.
        smol::spawn(async {
            loop {
                smol::unblock(|| {
                    preview::prune();
                    files::prune_images();
                })
                .await;
                smol::Timer::after(PRUNE_INTERVAL).await;
            }
        })
        .detach();
        let http: Arc<dyn HttpClient> = net::http::new();
        // Tells the open channels itself (see `emoji::on_catalogue_loaded`).
        smol::spawn(emotes::emoji::load(http.clone(), || {})).detach();
        net::online::watch();
        let account = account::Account::restore(keeper);
        smol::spawn(account.clone().keep_checking(http.clone())).detach();
        smol::spawn(account.clone().load_emotes(http.clone())).detach();
        smol::spawn(account.clone().load_blocked(http.clone())).detach();
        Arc::new(Self {
            reviews: automod::Reviews::new(http.clone(), account.clone()),
            images: images::Images::new(http.clone()),
            http,
            account,
        })
    }

    /// Opens the chat of a channel, given by its name or a link to it. It stays
    /// open until the returned object is closed or gone.
    pub fn open_channel(
        &self,
        name: String,
        listener: Arc<dyn ChannelListener>,
    ) -> Result<Arc<Channel>, OpenError> {
        let login = twitch::channel_login(&name).ok_or(OpenError::InvalidName)?;
        Ok(Channel::open(
            login,
            self.http.clone(),
            self.account.clone(),
            self.reviews.clone(),
            listener,
        ))
    }

    pub fn account(&self) -> AccountState {
        self.account.state()
    }

    /// The address of the account's avatar, if it has one. Waits for the network
    /// if there is none.
    pub async fn account_avatar(&self) -> Option<String> {
        self.account.clone().avatar(self.http.clone()).await
    }

    /// Starts to sign in.
    pub fn sign_in(&self) -> Arc<SignIn> {
        SignIn::new(self.http.clone(), self.account.clone())
    }

    /// Starts to sign in with a code.
    pub fn sign_in_with_code(&self) -> Arc<CodeSignIn> {
        CodeSignIn::new(self.http.clone(), self.account.clone())
    }

    /// Forgets the account. The channels stay open for reading.
    pub fn sign_out(&self) {
        // Saving may take a moment, and calls the app.
        let account = self.account.clone();
        smol::unblock(move || account.set(None)).detach();
    }

    /// Deletes the saved emotes, images and previews. The open channels load
    /// their emotes again.
    pub async fn clear_cache(&self) {
        smol::unblock(files::clear_cache).await;
        self.account.tell_reload();
    }

    /// How many bytes [`Self::clear_cache`] would delete.
    pub async fn cache_size(&self) -> u64 {
        smol::unblock(files::cache_size).await
    }

    /// Uses these options from now on, also for the rows that are there.
    pub fn set_options(&self, options: Options) {
        let proxy = net::proxy::base();
        options.apply();
        self.account.tell_options();
        if net::proxy::base() != proxy {
            // What could not be loaded so far is tried again.
            files::retry_failed();
            net::online::announce();
        }
    }

    /// To be called when the app is shown again: checks the connections, which
    /// the system may have ended meanwhile, or opens them anew if the app was
    /// suspended for long. Channels then load what they missed.
    pub fn came_to_foreground(&self) {
        net::online::came_back();
    }
}

#[uniffi::export]
impl Client {
    /// The files with the images at `urls` that were downloaded before, in the
    /// same order.
    pub fn saved_images(&self, urls: Vec<String>) -> Vec<Option<String>> {
        let file = |url: &String| {
            let path = files::cached_image_path(url).filter(|_| files::is_still_cached(url))?;
            Some(path.to_string_lossy().into_owned())
        };
        urls.iter().map(file).collect()
    }

    /// The file with the image at `url`, downloaded if necessary. `None` when
    /// there is none to be had.
    pub async fn image(&self, url: String) -> Option<String> {
        let path = self.images.file(url).await?;
        path.to_str().map(str::to_string)
    }

    /// [`Client::image`] for the emote panel: not downloaded if the emote is out of
    /// view before its turn, see [`Client::panel_shows`].
    pub async fn panel_image(&self, url: String) -> PanelImage {
        self.images.panel_file(&url).await
    }

    /// Tells that the emote panel shows the emotes at `urls` now, and no others.
    pub fn panel_shows(&self, urls: Vec<String>) {
        files::panel_shows(&urls.into_iter().collect());
    }

    /// A file with the first frame of the emote at `url`, which is there much
    /// sooner than all of an animation. The whole image if it does not move.
    /// `None` when there is none, or when the image was downloaded before.
    pub async fn still_image(&self, url: String) -> Option<String> {
        let path = self.images.still(&url).await?;
        path.to_str().map(str::to_string)
    }

    /// The channels that the account follows and that are live, those with the
    /// most viewers first.
    pub async fn live_follows(&self) -> Result<Vec<LiveChannel>, FollowsError> {
        follows::live(&self.account, &self.http).await
    }

    /// All channels that the account follows, live or not, by name.
    pub async fn all_follows(&self) -> Result<Vec<FollowedChannel>, FollowsError> {
        follows::all(&self.account, &self.http).await
    }

    /// Which of the channels `logins` are live. Only known to an account.
    pub async fn live_among(&self, logins: Vec<String>) -> Result<Vec<String>, FollowsError> {
        follows::live_among(&self.account, &self.http, &logins).await
    }

    /// Channels to suggest for `query`, a part at a time: `after` is the `next`
    /// of the part before. Only an account can search.
    pub async fn search_channels(
        &self,
        query: String,
        after: Option<String>,
    ) -> Result<FoundChannels, FollowsError> {
        follows::search(&self.account, &self.http, &query, after.as_deref()).await
    }

    /// What to show for a link in a message; nothing for most. An image may
    /// have `max_megabytes`. This asks the site of the link, which then sees
    /// the user's IP address.
    pub async fn preview(
        &self,
        url: String,
        max_megabytes: u32,
    ) -> Result<Option<LinkPreview>, PreviewError> {
        preview::preview(&self.account, &self.http, &url, max_megabytes).await
    }

    /// The address of a channel's video, for a player. That and the addresses
    /// in it lead to playlists, which the player has to get from
    /// [`Self::stream_playlists`].
    ///
    /// `web_token` is the user's login on Twitch's website, if there is one: it
    /// spares them the ads that they do not get there either.
    pub async fn stream_address(
        &self,
        login: String,
        web_token: Option<String>,
    ) -> Result<String, StreamError> {
        stream::address(&self.http, &login, web_token.as_deref()).await
    }

    /// The streamer, the title of the stream and how many watch it, or nothing
    /// if the channel is not live.
    pub async fn stream_info(&self, login: String) -> Result<Option<StreamInfo>, StreamError> {
        Ok(stream::info(&self.http, &login).await?)
    }

    /// Makes a clip of what the channel `login` has just shown, and returns the
    /// link to it.
    pub async fn make_clip(&self, login: String) -> Result<String, ClipError> {
        stream::make_clip(&self.account, &self.http, &login).await
    }

    /// The playlists for a player, with video that is at most `height` high, if
    /// there is any. With `tells_start`, they say where to start. The player of
    /// iOS finds a good place itself, and is slower when it is told one.
    pub fn stream_playlists(&self, height: u32, tells_start: bool) -> Arc<StreamPlaylists> {
        Arc::new(StreamPlaylists::new(self.http.clone(), height, tells_start))
    }
}
