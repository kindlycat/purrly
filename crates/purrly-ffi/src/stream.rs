//! The video of a live channel, for a player of our own.
//!
//! Twitch documents only its own player. This asks for the playlists the way
//! that one does, so it may stop working at any time.

use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use http_client::{AsyncBody, HttpClient, Method, Request};
use purrly_core::chat::names::NameStyle;
use purrly_core::net::retry::StatusError;
use purrly_core::twitch::oauth::{CLIP_SCOPES, urlencode};
use serde::Deserialize;
use serde_json::json;
use smol::io::AsyncReadExt as _;

use crate::account::Account;

/// The id of Twitch's website. Others get no access to the video.
const WEB_CLIENT_ID: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";

const ACCESS_QUERY: &str = "query($login: String!) { \
    streamPlaybackAccessToken(channelName: $login, params: \
    {platform: \"web\", playerBackend: \"mediaplayer\", playerType: \"site\"}) \
    { value signature } }";

const INFO_QUERY: &str = "query($login: String!) { user(login: $login) \
    { displayName profileImageURL(width: 300) stream { title viewersCount } } }";

/// Takes the place of `https` in the addresses of playlists, so that the player
/// asks us for them (see [`playlist`]). It loads the video itself.
const SCHEME: &str = "purrly";

/// Begins the line before the address of a quality's playlist.
const QUALITY: &str = "#EXT-X-STREAM-INF:";

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum StreamError {
    #[error("the channel is not live")]
    Offline,
    #[error("the stream could not be loaded")]
    Failed,
}

impl From<anyhow::Error> for StreamError {
    fn from(_: anyhow::Error) -> Self {
        Self::Failed
    }
}

/// What is told about a live stream.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, uniffi::Record)]
pub struct StreamInfo {
    /// The streamer, as names are shown in the chat.
    #[serde(skip)]
    pub name: String,
    /// The address of the streamer's avatar.
    #[serde(skip)]
    pub avatar: Option<String>,
    #[serde(default, deserialize_with = "or_default")]
    pub title: String,
    #[serde(rename = "viewersCount", default, deserialize_with = "or_default")]
    pub viewers: u32,
}

fn or_default<'de, D, T>(value: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::deserialize(value)?.unwrap_or_default())
}

#[derive(Deserialize)]
struct Response<T> {
    data: Option<T>,
}

#[derive(Deserialize)]
struct InfoData {
    user: Option<InfoUser>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InfoUser {
    #[serde(default, deserialize_with = "or_default")]
    display_name: String,
    #[serde(rename = "profileImageURL")]
    avatar: Option<String>,
    stream: Option<StreamInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccessData {
    stream_playback_access_token: Option<Access>,
}

#[derive(Deserialize)]
struct Access {
    value: String,
    signature: String,
}

/// The address of the playlist with all qualities, to be loaded once.
///
/// `web_token` is the user's login on Twitch's website, not the token of the
/// app: with it, there are no ads where the user has none on the website.
pub async fn address(
    http: &Arc<dyn HttpClient>,
    login: &str,
    web_token: Option<&str>,
) -> Result<String, StreamError> {
    let mut answer = ask(http, ACCESS_QUERY, login, web_token).await?;
    if answer.0 == 401 && web_token.is_some() {
        // No longer signed in there. The stream can be watched anyway.
        answer = ask(http, ACCESS_QUERY, login, None).await?;
    }
    let (status, text) = answer;
    if status != 200 {
        return Err(anyhow!("no access to the stream: status {status}").into());
    }
    let parsed: Response<AccessData> = serde_json::from_str(&text).map_err(anyhow::Error::from)?;
    let data = parsed
        .data
        .ok_or_else(|| anyhow!("no access to the stream"))?;
    // There is none for a channel that does not exist.
    let access = data
        .stream_playback_access_token
        .ok_or(StreamError::Offline)?;
    Ok(format!(
        "{SCHEME}://usher.ttvnw.net/api/v2/channel/hls/{}.m3u8?sig={}&token={}\
         &allow_source=true&fast_bread=true&supported_codecs=h265,h264\
         &platform=web&player_backend=mediaplayer&playlist_include_framerate=true",
        urlencode(login),
        urlencode(&access.signature),
        urlencode(&access.value),
    ))
}

/// The streamer, the title of the stream and how many watch it, or nothing if the
/// channel is not live.
pub async fn info(http: &Arc<dyn HttpClient>, login: &str) -> Result<Option<StreamInfo>> {
    let (status, text) = ask(http, INFO_QUERY, login, None).await?;
    if status != 200 {
        bail!("nothing about the stream: status {status}");
    }
    let parsed: Response<InfoData> = serde_json::from_str(&text)?;
    let data = parsed
        .data
        .ok_or_else(|| anyhow!("nothing about the stream"))?;
    Ok(data.user.and_then(|user| {
        let name = NameStyle::current().full(&user.display_name, login);
        let avatar = user.avatar;
        user.stream.map(|stream| StreamInfo {
            name,
            avatar,
            ..stream
        })
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum ClipError {
    #[error("nobody is signed in")]
    SignedOut,
    /// The user signed in before the app asked for this, and has to do so again.
    #[error("the sign-in does not allow to make clips")]
    NotAllowed,
    /// Not live, or the channel does not let the user make clips.
    #[error("the channel has no clips")]
    Refused,
    #[error("the clip could not be made")]
    Failed,
}

/// Makes a clip of what the channel `login` has just shown, and returns the
/// link to it.
pub async fn make_clip(
    account: &Arc<Account>,
    http: &Arc<dyn HttpClient>,
    login: &str,
) -> Result<String, ClipError> {
    let current = account.current().ok_or(ClipError::SignedOut)?;
    if !current.tokens.allow(CLIP_SCOPES) {
        return Err(ClipError::NotAllowed);
    }
    let helix = account.helix(http).ok_or(ClipError::SignedOut)?;
    let user = helix.user_by_login(login).await;
    let user = user.ok().flatten().ok_or(ClipError::Failed)?;
    let made = helix.create_clip(&user.id).await;
    let slug = made.map_err(|error| {
        match error
            .downcast_ref::<StatusError>()
            .map(|e| e.status.as_u16())
        {
            Some(403 | 404) => ClipError::Refused,
            _ => ClipError::Failed,
        }
    })?;
    Ok(format!("https://clips.twitch.tv/{slug}"))
}

async fn ask(
    http: &Arc<dyn HttpClient>,
    query: &str,
    login: &str,
    web_token: Option<&str>,
) -> Result<(u16, String)> {
    let body = json!({ "query": query, "variables": { "login": login } });
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("https://gql.twitch.tv/gql")
        .header("Client-ID", WEB_CLIENT_ID)
        .header("Content-Type", "application/json");
    if let Some(token) = web_token {
        request = request.header("Authorization", format!("OAuth {token}"));
    }
    send(http, request.body(AsyncBody::from(body.to_string()))?).await
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct StreamPlaylist {
    /// For the player.
    pub text: String,
    /// The heights of the video that the channel has, the best first. Empty in
    /// the playlist of a single quality.
    pub qualities: Vec<u32>,
}

/// Loads the playlist at an [`address`], or one that such a playlist names, for
/// a player to stay close to what is live. The video is at most `height` high,
/// if there is such a quality.
pub async fn playlist(
    http: &Arc<dyn HttpClient>,
    address: &str,
    height: u32,
) -> Result<StreamPlaylist, StreamError> {
    let rest = address
        .strip_prefix(SCHEME)
        .ok_or_else(|| anyhow!("not the address of a playlist"))?;
    let request = Request::builder()
        .uri(format!("https{rest}"))
        .body(AsyncBody::empty())
        .map_err(anyhow::Error::from)?;
    match send(http, request).await? {
        (200, text) if text.starts_with("#EXTM3U") => Ok(StreamPlaylist {
            text: for_player(&text, height),
            qualities: qualities(&text),
        }),
        (404, _) => Err(StreamError::Offline),
        (status, _) => Err(anyhow!("no playlist: status {status}").into()),
    }
}

async fn send(http: &Arc<dyn HttpClient>, request: Request<AsyncBody>) -> Result<(u16, String)> {
    let mut response = http.send(request).await?;
    let mut text = String::new();
    response.body_mut().read_to_string(&mut text).await?;
    if text.is_empty() {
        bail!("an empty response: status {}", response.status());
    }
    Ok((response.status().as_u16(), text))
}

fn for_player(playlist: &str, height: u32) -> String {
    if playlist.contains(QUALITY) {
        return with_one_quality(playlist, height);
    }
    let longest = playlist
        .lines()
        .filter_map(|line| {
            line.strip_prefix("#EXTINF:")?
                .split(',')
                .next()?
                .parse()
                .ok()
        })
        .fold(0f64, f64::max);
    if longest <= 0. {
        return playlist.to_string();
    }
    // The newest parts, in Twitch's own `#EXT-X-TWITCH-PREFETCH`, stay unknown to
    // the player: their addresses change later, and iOS then stops for good.
    let has_ad = playlist.contains("twitch-stitched-ad");
    lines(playlist.lines().filter_map(|line| {
        if line.starts_with("#EXT-X-TARGETDURATION:") {
            // Players stay three times this behind. Twitch gives more than the
            // parts are long.
            Some(format!("#EXT-X-TARGETDURATION:{}", longest.ceil()))
        } else if line.starts_with("#EXT-X-START:") && !has_ad {
            // Would start with the oldest part. An ad is to be shown in full.
            None
        } else {
            Some(line.to_string())
        }
    }))
}

fn qualities(playlist: &str) -> Vec<u32> {
    let mut heights: Vec<_> = playlist.lines().filter_map(height_of).collect();
    heights.sort_unstable_by(|a, b| b.cmp(a));
    heights.dedup();
    heights
}

/// The height of the video that a line of a playlist describes.
fn height_of(line: &str) -> Option<u32> {
    let rest = line.strip_prefix(QUALITY)?;
    let size = rest.split_once("RESOLUTION=")?.1.split(',').next()?;
    size.split_once('x')?.1.trim().parse().ok()
}

/// Leaves only the best quality that is at most `height` high, or else the
/// lowest. Left to choose, players that stay this close to what is live end up
/// with a worse one than the connection allows.
fn with_one_quality(playlist: &str, height: u32) -> String {
    let heights = || playlist.lines().filter_map(height_of);
    let chosen = (heights().filter(|h| *h <= height).max()).or_else(|| heights().min());
    let mut found = false;
    let mut skips = false;
    lines(playlist.lines().filter_map(|line| {
        if line.starts_with(QUALITY) {
            skips = found || height_of(line) != chosen;
            found |= !skips;
        }
        match line.strip_prefix("https") {
            _ if skips && (line.starts_with(QUALITY) || !line.starts_with('#')) => None,
            Some(rest) => Some(format!("{SCHEME}{rest}")),
            None => Some(line.to_string()),
        }
    }))
}

fn lines(lines: impl Iterator<Item = String>) -> String {
    lines.map(|line| line + "\n").collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_player_gets_the_playlist_of_one_quality_from_us() {
        let all = "#EXTM3U\n\
            #EXT-X-STREAM-INF:BANDWIDTH=9,RESOLUTION=1920x1080,CODECS=\"a,b\"\nhttps://a.net/1080\n\
            #EXT-X-STREAM-INF:BANDWIDTH=6,RESOLUTION=1280x720\nhttps://a.net/720p60\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5,RESOLUTION=1280x720\nhttps://a.net/720p30\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1\nhttps://a.net/audio\n";
        let quality = |height| {
            let playlist = for_player(all, height);
            let addresses: Vec<_> = playlist.lines().filter(|l| !l.starts_with('#')).collect();
            assert_eq!(playlist.matches(QUALITY).count(), 1);
            addresses.join(" ")
        };
        assert_eq!(qualities(all), [1080, 720]);
        assert_eq!(quality(4000), "purrly://a.net/1080");
        assert_eq!(quality(1000), "purrly://a.net/720p60");
        // There is none that low.
        assert_eq!(quality(360), "purrly://a.net/720p60");
        let sound = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nhttps://a.net/audio\n";
        assert!(for_player(sound, 720).ends_with("purrly://a.net/audio\n"));
    }

    #[test]
    fn the_player_stays_close_to_what_is_live() {
        let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-START:TIME-OFFSET=0.000\n\
            #EXTINF:2.000,live\nhttps://a.net/1.ts\n#EXTINF:1.500,live\nhttps://a.net/2.ts\n\
            #EXT-X-TWITCH-PREFETCH:https://a.net/3.ts\n";
        assert_eq!(
            for_player(playlist, 720),
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n\
            #EXTINF:2.000,live\nhttps://a.net/1.ts\n#EXTINF:1.500,live\nhttps://a.net/2.ts\n\
            #EXT-X-TWITCH-PREFETCH:https://a.net/3.ts\n"
        );
    }

    #[test]
    fn an_ad_is_shown_from_its_start() {
        let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-START:TIME-OFFSET=0.000\n\
            #EXT-X-DATERANGE:ID=\"stitched-ad-1\",CLASS=\"twitch-stitched-ad\"\n\
            #EXTINF:2.000,Amazon|1\nhttps://a.net/1.ts\n";
        let for_player = for_player(playlist, 720);
        assert!(for_player.contains("#EXT-X-START:TIME-OFFSET=0.000\n"));
        assert!(for_player.contains("#EXTINF:2.000,Amazon|1\nhttps://a.net/1.ts\n"));
    }
}
