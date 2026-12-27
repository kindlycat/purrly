//! `purrly-core` for the mobile apps. UniFFI makes Swift and Kotlin code from
//! what is exported here.

mod account;
mod channel;
mod effects;
mod follows;
mod images;
mod row;
mod session;
mod stream;
mod suggest;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;

use http_client::HttpClient;
use purrly_core::{emotes, images::files, net, paths, twitch};

pub use account::{AccountKeeper, AccountState, SignIn, SignInError};
pub use channel::{Changed, Channel, ChannelListener, Connection, History, SendError, Update};
pub use effects::{EmoteSize, Frame, Frames, draw_effects, emote_size};
pub use follows::{FollowsError, LiveChannel};
pub use row::{Part, Reply, Row, RowKind};
pub use stream::{StreamError, StreamInfo, StreamPlaylist};
pub use suggest::{EmoteImage, Suggestion, Suggestions, WrittenEmote};

uniffi::setup_scaffolding!();

/// Purrly without its UI. The app needs one.
#[derive(uniffi::Object)]
pub struct Client {
    http: Arc<dyn HttpClient>,
    images: images::Images,
    account: Arc<account::Account>,
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum OpenError {
    #[error("this is not the name of a Twitch channel")]
    InvalidName,
}

#[uniffi::export]
impl Client {
    /// `folder` is where the app may keep its files. Asks `keeper` for the
    /// account at once.
    #[uniffi::constructor]
    pub fn new(folder: String, keeper: Arc<dyn AccountKeeper>) -> Arc<Self> {
        paths::set_app_dir(PathBuf::from(folder));
        files::warm_image_cache();
        let http: Arc<dyn HttpClient> = net::http::new();
        // Tells the open channels itself (see `emoji::on_catalogue_loaded`).
        smol::spawn(emotes::emoji::load(http.clone(), || {})).detach();
        net::online::watch();
        let account = account::Account::restore(keeper);
        smol::spawn(account.clone().keep_checking(http.clone())).detach();
        smol::spawn(account.clone().load_emotes(http.clone())).detach();
        Arc::new(Self {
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
            listener,
        ))
    }

    pub fn account(&self) -> AccountState {
        self.account.state()
    }

    /// Starts to sign in.
    pub fn sign_in(&self) -> Arc<SignIn> {
        SignIn::new(self.http.clone(), self.account.clone())
    }

    /// Forgets the account. The channels stay open for reading.
    pub fn sign_out(&self) {
        // Saving may take a moment, and calls the app.
        let account = self.account.clone();
        smol::unblock(move || account.set(None)).detach();
    }

    /// To be called when the app is shown again: checks the connections, which
    /// the system may have ended meanwhile. Channels then load what they missed.
    pub fn came_to_foreground(&self) {
        net::online::announce();
    }
}

#[uniffi::export]
impl Client {
    /// The file with the image at `url`, downloaded if necessary. `None` when
    /// there is none to be had.
    pub async fn image(&self, url: String) -> Option<String> {
        let path = self.images.file(url).await?;
        path.to_str().map(str::to_string)
    }

    /// The channels that the account follows and that are live, those with the
    /// most viewers first.
    pub async fn live_follows(&self) -> Result<Vec<LiveChannel>, FollowsError> {
        follows::live(&self.account, &self.http).await
    }

    /// The address of a channel's video, for a player. That and the addresses
    /// in it lead to playlists, which the player has to get from
    /// [`Self::stream_playlist`].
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

    /// The title of a channel's stream and how many watch it, or nothing if the
    /// channel is not live.
    pub async fn stream_info(&self, login: String) -> Result<Option<StreamInfo>, StreamError> {
        Ok(stream::info(&self.http, &login).await?)
    }

    /// With video that is at most `height` high, if there is any.
    pub async fn stream_playlist(
        &self,
        address: String,
        height: u32,
    ) -> Result<StreamPlaylist, StreamError> {
        stream::playlist(&self.http, &address, height).await
    }
}
