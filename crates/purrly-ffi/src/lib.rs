//! `purrly-core` for the mobile apps. UniFFI makes Swift and Kotlin code from
//! what is exported here.

mod channel;
mod images;
mod row;
mod session;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;

use http_client::HttpClient;
use purrly_core::{emotes, images::files, net, paths, twitch};

pub use channel::{Changed, Channel, ChannelListener, Connection, History, Update};
pub use row::{Effect, Part, Reply, Row, RowKind};

uniffi::setup_scaffolding!();

/// Purrly without its UI. The app needs one.
#[derive(uniffi::Object)]
pub struct Client {
    http: Arc<dyn HttpClient>,
    images: images::Images,
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum OpenError {
    #[error("this is not the name of a Twitch channel")]
    InvalidName,
}

#[uniffi::export]
impl Client {
    /// `folder` is where the app may keep its files.
    #[uniffi::constructor]
    pub fn new(folder: String) -> Arc<Self> {
        paths::set_app_dir(PathBuf::from(folder));
        files::warm_image_cache();
        let http: Arc<dyn HttpClient> = net::http::new();
        // Tells the open channels itself (see `emoji::on_catalogue_loaded`).
        smol::spawn(emotes::emoji::load(http.clone(), || {})).detach();
        net::online::watch();
        Arc::new(Self {
            images: images::Images::new(http.clone()),
            http,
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
        Ok(Channel::open(login, self.http.clone(), listener))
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
}
