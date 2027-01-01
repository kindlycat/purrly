//! The video of a live channel, for a player of our own.
//!
//! Twitch documents only its own player. This asks for the playlists the way
//! that one does, so it may stop working at any time.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use http_client::{AsyncBody, HttpClient, Method, Request, RequestTimeout};
use purrly_core::chat::names::NameStyle;
use purrly_core::net::retry::StatusError;
use purrly_core::time::{now_ms, parse_ms};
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
/// asks us for them (see [`StreamPlaylists`]). It loads the video itself.
const SCHEME: &str = "purrly";

/// Begins the line before the address of a quality's playlist.
const QUALITY: &str = "#EXT-X-STREAM-INF:";

/// Begins the line before the address of a part of the video.
const PART: &str = "#EXTINF:";

/// Begins the line with the address of a part that Twitch is still writing, or is
/// about to. Players do not know it.
const NEXT_PART: &str = "#EXT-X-TWITCH-PREFETCH:";

/// Says that the video before and after it do not belong together.
const BREAK: &str = "#EXT-X-DISCONTINUITY";

/// Is in a playlist for as long as an ad is.
const AD: &str = "twitch-stitched-ad";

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

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StreamPlaylist {
    /// For the player.
    pub text: String,
    /// The heights of the video that the channel has, the best first. Empty in
    /// the playlist of a single quality.
    pub qualities: Vec<u32>,
    /// Where the stream goes on after the last ad, in seconds since the start of
    /// the first playlist. 0 without an ad, and infinite while there is only that.
    pub live_from: f64,
}

/// Gives a player the playlists of a stream, the way that keeps it close to what
/// is live. A stream that is loaded again needs another one.
#[derive(uniffi::Object)]
pub struct StreamPlaylists {
    http: Arc<dyn HttpClient>,
    height: AtomicU32,
    tells_start: bool,
    told: Mutex<Told>,
}

/// What the player was told.
#[derive(Default)]
struct Told {
    /// The heights of all qualities, and the addresses of their playlists.
    qualities: Vec<(u32, String)>,
    /// The address of the one that the video comes from. The player always asks for
    /// the first one.
    shown: Option<String>,
    parts: Parts,
    times: Times,
}

impl StreamPlaylists {
    pub fn new(http: Arc<dyn HttpClient>, height: u32, tells_start: bool) -> Self {
        Self {
            http,
            height: AtomicU32::new(height),
            tells_start,
            told: Mutex::default(),
        }
    }
}

#[uniffi::export]
impl StreamPlaylists {
    /// Loads the playlist at the address of a stream, or one that such a playlist
    /// names.
    pub async fn load(&self, address: String) -> Result<StreamPlaylist, StreamError> {
        let (shown, wanted) = self.told().addresses(&address, self.height());
        if let Some(wanted) = wanted
            && let Ok(playlist) = self.playlist(&wanted).await
        {
            let mut told = self.told();
            if told.parts.go_on_in(&playlist) {
                told.shown = Some(wanted);
                return Ok(told.for_player(&playlist, self.height(), self.tells_start));
            }
        }
        let playlist = self.playlist(&shown).await?;
        Ok((self.told()).for_player(&playlist, self.height(), self.tells_start))
    }

    /// Goes on with video that is at most `height` high, without a stop. The player
    /// knows some seconds of the other already, and shows them before.
    pub fn set_height(&self, height: u32) {
        self.height.store(height, Ordering::Relaxed);
    }

    /// How many seconds the video is behind what happens, while the player shows
    /// what the playlist says was recorded at `shown`, in unix milliseconds.
    /// Nothing until a part of the stream is known.
    pub fn delay(&self, shown: u64) -> Option<f64> {
        self.told().times.delay(shown, now_ms())
    }
}

impl StreamPlaylists {
    fn height(&self) -> u32 {
        self.height.load(Ordering::Relaxed)
    }

    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn playlist(&self, address: &str) -> Result<String, StreamError> {
        let rest = address
            .strip_prefix(SCHEME)
            .ok_or_else(|| anyhow!("not the address of a playlist"))?;
        let request = Request::builder()
            .uri(format!("https{rest}"))
            .body(AsyncBody::empty())
            .map_err(anyhow::Error::from)?;
        match send(&self.http, request).await? {
            (200, text) if text.starts_with("#EXTM3U") => Ok(text),
            (404, _) => Err(StreamError::Offline),
            (status, _) => Err(anyhow!("no playlist: status {status}").into()),
        }
    }
}

impl Told {
    /// Where to load the playlist from that the player asks for, and that of
    /// another quality, if there should be one.
    fn addresses(&self, asked: &str, height: u32) -> (String, Option<String>) {
        if !self.qualities.iter().any(|(_, address)| address == asked) {
            return (asked.to_string(), None);
        }
        let shown = self.shown.as_deref().unwrap_or(asked);
        let chosen = chosen_height(self.qualities.iter().map(|(h, _)| *h), height);
        let is_shown = |(h, a): &&(u32, String)| Some(*h) == chosen && a == shown;
        let wanted = match self.qualities.iter().find(is_shown) {
            Some(_) => None,
            None => (self.qualities.iter()).find(|(h, _)| Some(*h) == chosen),
        };
        (
            shown.to_string(),
            wanted.map(|(_, address)| address.clone()),
        )
    }

    fn for_player(&mut self, playlist: &str, height: u32, tells_start: bool) -> StreamPlaylist {
        let (text, live_from) = if playlist.contains(QUALITY) {
            self.qualities = addresses(playlist);
            (with_one_quality(playlist, height), 0.)
        } else {
            self.times.note(playlist, now_ms());
            self.parts.for_player(playlist, tells_start)
        };
        StreamPlaylist {
            text,
            qualities: qualities(playlist),
            live_from,
        }
    }
}

/// How long a request may take. Less than usual: one that hangs after the connection
/// was lost holds up the stream, which is asked for again only then.
const TIMEOUT: Duration = Duration::from_secs(10);

async fn send(
    http: &Arc<dyn HttpClient>,
    mut request: Request<AsyncBody>,
) -> Result<(u16, String)> {
    request.extensions_mut().insert(RequestTimeout(TIMEOUT));
    let mut response = http.send(request).await?;
    let mut text = String::new();
    response.body_mut().read_to_string(&mut text).await?;
    if text.is_empty() {
        bail!("an empty response: status {}", response.status());
    }
    Ok((response.status().as_u16(), text))
}

/// Tells how far the video is behind. In unix milliseconds and milliseconds.
#[derive(Default)]
struct Times {
    /// How far the clock of Twitch is ahead of that of the phone.
    ahead: Option<i64>,
    /// How long after its end the newest whole part was in each of the last
    /// playlists, and when those were loaded.
    lags: VecDeque<(u64, i64)>,
}

impl Times {
    /// Whole parts are there about this long after their end.
    const USUAL_LAG: i64 = 1000;
    /// With less or more, the times in the stream are wrong. Some are minutes off.
    /// After an ad, the stream goes on up to 7 seconds late.
    const RIGHT_LAGS: RangeInclusive<i64> = -2000..=8000;
    /// A new part comes every few seconds, so the least lag of this time counts.
    const WITHIN: u64 = 30_000;

    /// Takes the times from the playlist of a quality, which was loaded at `now`.
    fn note(&mut self, playlist: &str, now: u64) {
        // When the first one was asked for. Later ones repeat it.
        self.ahead = self.ahead.or_else(|| {
            let told = playlist.split_once("X-SERVER-TIME=\"")?.1;
            let seconds: f64 = told.split('"').next()?.parse().ok()?;
            Some((seconds * 1000.) as i64 - now as i64)
        });
        let Some(end) = end_of_stream(playlist) else {
            return;
        };
        self.lags
            .retain(|(at, _)| now.abs_diff(*at) <= Self::WITHIN);
        self.lags.push_back((now, self.twitch_time(now) - end));
    }

    fn twitch_time(&self, now: u64) -> i64 {
        now as i64 + self.ahead.unwrap_or(0)
    }

    fn delay(&self, shown: u64, now: u64) -> Option<f64> {
        let lag = self.lags.iter().map(|(_, lag)| *lag).min()?;
        let wrong = if Self::RIGHT_LAGS.contains(&lag) {
            0
        } else {
            lag - Self::USUAL_LAG
        };
        let delay = self.twitch_time(now) - shown as i64 - wrong;
        Some(delay.max(0) as f64 / 1000.)
    }
}

/// When the newest whole part of a playlist ends. Nothing if that is an ad.
fn end_of_stream(playlist: &str) -> Option<i64> {
    let mut date = None;
    let mut end = None;
    for line in playlist.lines() {
        if let Some(told) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
            date = Some(parse_ms(told)? as i64);
        } else if let Some(seconds) = length_of(line) {
            let next = date? + (seconds * 1000.) as i64;
            let is_ad = playlist.contains(AD) && !line.ends_with(",live");
            (date, end) = (Some(next), (!is_ad).then_some(next));
        }
    }
    end
}

/// The parts of the video by their numbers, as the player was first told of them.
/// Twitch changes the addresses and the lengths of parts when it has written
/// them, which stops the player of iOS for good. The old addresses still work.
#[derive(Default)]
struct Parts {
    known: BTreeMap<u64, Part>,
    /// The parts that come after a [`BREAK`], also when they are forgotten.
    breaks: BTreeSet<u64>,
    /// Whether the next new part is of another quality than the last.
    changes: bool,
    /// Those that the last playlist told of its parts.
    dates: BTreeMap<u64, String>,
    has_ad: bool,
}

struct Part {
    /// In seconds since the start of the first playlist.
    start: f64,
    seconds: f64,
    /// The line with what the player has to load before the part, if anything.
    map: Option<String>,
    /// Whether it is the first one of another quality.
    changes: bool,
    lines: String,
}

/// Parts this far from the first one of a playlist are forgotten. An ad and the
/// stream after it make a long one.
const KEPT_PARTS: u64 = 100;

impl Parts {
    /// Takes the next parts from the playlist of another quality, if it has the same
    /// ones under the same numbers. Not around an ad, which is to be shown in full.
    fn go_on_in(&mut self, playlist: &str) -> bool {
        let dates = dates(playlist);
        let mut both = (dates.iter()).filter_map(|(n, date)| Some((date, self.dates.get(n)?)));
        let fits = both.next().is_some_and(|(a, b)| a == b) && both.all(|(a, b)| a == b);
        let goes_on = fits && !self.has_ad && !playlist.contains(AD);
        self.changes |= goes_on;
        goes_on
    }

    /// The playlist, and where the stream goes on in it after an ad.
    fn for_player(&mut self, playlist: &str, tells_start: bool) -> (String, f64) {
        let lengths: Vec<_> = playlist.lines().filter_map(length_of).collect();
        if lengths.is_empty() {
            return (playlist.to_string(), 0.);
        }
        let longest = lengths.iter().copied().fold(0., f64::max);
        // Twitch does not say how long the next parts are. Much like the others.
        let next = format!(
            "{PART}{:.3},live",
            lengths.iter().sum::<f64>() / lengths.len() as f64
        );
        let has_ad = playlist.contains(AD);
        let is_ad = |info: &str| has_ad && !info.ends_with(",live");
        let ends_with_ad =
            (playlist.lines().rfind(|line| line.starts_with(PART))).is_some_and(is_ad);

        let mut number = first_number(playlist);
        (self.known).retain(|known, _| known.abs_diff(number) <= KEPT_PARTS);
        if self.known.is_empty() {
            self.breaks.clear();
        }
        (self.dates, self.has_ad) = (dates(playlist), has_ad);
        let mut text = String::new();
        let mut live_from = 0.;
        let mut info = "";
        let mut map = None;
        let mut told_map = None;
        let mut is_break = false;
        // Whether the next parts are of the stream. An ad may be next, too.
        let mut goes_on = false;
        for line in playlist.lines() {
            let address = if line.starts_with(PART) {
                info = line;
                goes_on = !is_ad(line);
                continue;
            } else if let Some(address) = line.strip_prefix(NEXT_PART) {
                if !goes_on {
                    continue;
                }
                info = &next;
                address
            } else if line.starts_with('#') || line.is_empty() {
                if line.starts_with("#EXT-X-TARGETDURATION:") {
                    // Players stay three times this behind. Twitch gives more than
                    // the parts are long.
                    text += &format!("#EXT-X-TARGETDURATION:{}\n", longest.round().max(1.));
                } else if line.starts_with("#EXT-X-MEDIA-SEQUENCE:") {
                    text += &format!("{line}\n");
                    // Twitch does not tell this, and we add breaks of our own.
                    let gone = self.breaks.range(..number).count();
                    if gone > 0 {
                        text += &format!("{BREAK}-SEQUENCE:{gone}\n");
                    }
                } else if line.starts_with("#EXT-X-MAP:") {
                    map = Some(line);
                } else if !line.starts_with("#EXT-X-START:") || ends_with_ad {
                    // This would start with the oldest part. An ad is to be shown in
                    // full.
                    text += line;
                    text.push('\n');
                }
                is_break |= line == BREAK;
                goes_on &= line != BREAK;
                continue;
            } else {
                line
            };
            if is_break {
                self.breaks.insert(number);
                is_break = false;
            }
            let part = self.told(number, info, map, address);
            if is_ad(info) {
                live_from = f64::INFINITY;
            } else if live_from.is_infinite() {
                live_from = part.start;
            }
            if part.changes {
                text += &format!("{BREAK}\n");
            }
            if let Some(map) = &part.map
                && told_map.as_ref() != Some(map)
            {
                text += &format!("{map}\n");
                told_map = Some(map.clone());
            }
            text += &part.lines;
            number += 1;
        }
        if tells_start && !ends_with_ad {
            // With the part before the newest, which is mostly written. A bit less
            // than their lengths, or it could be the one before that.
            let newest = self.known.range(..number).rev().take(2);
            let seconds: f64 = newest.map(|(_, part)| part.seconds).sum();
            text += &format!("#EXT-X-START:TIME-OFFSET=-{:.3}\n", seconds - 0.01);
        }
        (text, live_from)
    }

    /// What the player was told of a part, which is this if it is new.
    fn told(&mut self, number: u64, info: &str, map: Option<&str>, address: &str) -> &Part {
        let before = self.known.range(..number).next_back();
        let start = before.map_or(0., |(_, part)| part.start + part.seconds);
        self.known.entry(number).or_insert_with(|| {
            let changes = std::mem::take(&mut self.changes);
            if changes {
                self.breaks.insert(number);
            }
            Part {
                start,
                seconds: length_of(info).unwrap_or(0.),
                map: map.map(str::to_string),
                changes,
                lines: format!("{info}\n{address}\n"),
            }
        })
    }
}

/// The number of the first part of a playlist.
fn first_number(playlist: &str) -> u64 {
    (playlist.lines())
        .find_map(|line| line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:")?.parse().ok())
        .unwrap_or(0)
}

/// When the parts of a playlist were recorded, by their numbers.
fn dates(playlist: &str) -> BTreeMap<u64, String> {
    let mut dates = BTreeMap::new();
    let mut number = first_number(playlist);
    let mut date = None;
    for line in playlist.lines() {
        if let Some(told) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
            date = Some(told);
        } else if line.starts_with(PART) {
            dates.extend(date.take().map(|date| (number, date.to_string())));
            number += 1;
        }
    }
    dates
}

/// The seconds of the part that a line of a playlist describes.
fn length_of(line: &str) -> Option<f64> {
    line.strip_prefix(PART)?.split(',').next()?.parse().ok()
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

/// The heights of the qualities in a playlist, and the addresses for the player.
fn addresses(playlist: &str) -> Vec<(u32, String)> {
    let mut height = None;
    let mut found = Vec::new();
    for line in playlist.lines() {
        if line.starts_with(QUALITY) {
            height = height_of(line);
        } else if let Some(rest) = line.strip_prefix("https")
            && let Some(height) = height.take()
        {
            found.push((height, format!("{SCHEME}{rest}")));
        }
    }
    found
}

/// The best of the heights that is at most `height`, or else the lowest.
fn chosen_height(heights: impl Iterator<Item = u32> + Clone, height: u32) -> Option<u32> {
    (heights.clone().filter(|h| *h <= height).max()).or_else(|| heights.min())
}

/// Leaves only the best quality that is at most `height` high, or else the
/// lowest. Left to choose, players that stay this close to what is live end up
/// with a worse one than the connection allows.
fn with_one_quality(playlist: &str, height: u32) -> String {
    let chosen = chosen_height(playlist.lines().filter_map(height_of), height);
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

    const HEAD: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:";
    const AD_RANGE: &str = "#EXT-X-DATERANGE:ID=\"stitched-ad-1\",CLASS=\"twitch-stitched-ad\"\n";

    /// A playlist from the part with the number `first`. Of the `parts`, `p` is one
    /// that is still being written, `a` one of an ad, and `|` is a break.
    fn playlist(first: u64, parts: &str) -> String {
        let mut text = format!("{HEAD}{first}\n");
        let mut number = first;
        if parts.contains('a') {
            text += &format!("#EXT-X-START:TIME-OFFSET=0.000\n{AD_RANGE}");
        }
        for part in parts.chars() {
            text += &match part {
                'p' => format!("{NEXT_PART}https://a.net/{number}\n"),
                'a' => format!("{PART}2.000,Amazon|1\nhttps://a.net/ad{number}\n"),
                '|' => "#EXT-X-DISCONTINUITY\n".to_string(),
                _ => format!("{PART}2.000,live\nhttps://a.net/{number}\n"),
            };
            number += u64::from(part != '|');
        }
        text
    }

    fn numbers(playlist: &str) -> Vec<&str> {
        (playlist.lines())
            .filter_map(|line| line.strip_prefix("https://a.net/"))
            .collect()
    }

    #[test]
    fn the_player_gets_the_playlist_of_one_quality_from_us() {
        let all = "#EXTM3U\n\
            #EXT-X-STREAM-INF:BANDWIDTH=9,RESOLUTION=1920x1080,CODECS=\"a,b\"\nhttps://a.net/1080\n\
            #EXT-X-STREAM-INF:BANDWIDTH=6,RESOLUTION=1280x720\nhttps://a.net/720p60\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5,RESOLUTION=1280x720\nhttps://a.net/720p30\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1\nhttps://a.net/audio\n";
        let quality = |height| {
            let playlist = with_one_quality(all, height);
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
        assert!(with_one_quality(sound, 720).ends_with("purrly://a.net/audio\n"));
    }

    #[test]
    fn the_player_gets_the_parts_that_are_being_written() {
        let playlist = playlist(7, "lpp") + "#EXT-X-START:TIME-OFFSET=0.000\n";
        let parts = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:7\n\
            #EXTINF:2.000,live\nhttps://a.net/7\n#EXTINF:2.000,live\nhttps://a.net/8\n\
            #EXTINF:2.000,live\nhttps://a.net/9\n";
        let (text, live_from) = Parts::default().for_player(&playlist, false);
        assert_eq!((text.as_str(), live_from), (parts, 0.));
        let (text, _) = Parts::default().for_player(&playlist, true);
        assert_eq!(text, format!("{parts}#EXT-X-START:TIME-OFFSET=-3.990\n"));
    }

    #[test]
    fn a_part_stays_as_the_player_got_it() {
        let mut parts = Parts::default();
        parts.for_player(&playlist(1, "lpp"), false);
        let written = playlist(2, "llpp")
            .replace("a.net/2", "a.net/new")
            .replacen("2.000", "2.001", 1);
        let (text, _) = parts.for_player(&written, false);
        assert_eq!(numbers(&text), ["2", "3", "4", "5"]);
        assert!(!text.contains("2.001"));
        // Another stream under the same numbers.
        parts.for_player(&playlist(900, "l"), false);
        let (text, _) = parts.for_player(&written, false);
        assert_eq!(numbers(&text), ["new", "3", "4", "5"]);
    }

    #[test]
    fn an_ad_is_shown_from_its_start() {
        let mut parts = Parts::default();
        let (text, live_from) = parts.for_player(&playlist(0, "|aapp"), true);
        assert!(text.contains("#EXT-X-START:TIME-OFFSET=0.000\n"));
        assert_eq!(numbers(&text), ["ad0", "ad1"]);
        assert!(live_from.is_infinite());
        // The stream goes on.
        let (text, live_from) = parts.for_player(&playlist(0, "|aaa|lpp"), true);
        assert!(text.ends_with("#EXT-X-START:TIME-OFFSET=-3.990\n"));
        assert_eq!(text.matches("#EXT-X-START:").count(), 1);
        assert_eq!(numbers(&text), ["ad0", "ad1", "ad2", "3", "4", "5"]);
        assert_eq!(live_from, 6.);
        let (_, live_from) = parts.for_player(&playlist(4, "lpp"), true);
        assert_eq!(live_from, 0.);
    }

    #[test]
    fn what_follows_a_break_may_be_an_ad() {
        let (text, _) = Parts::default().for_player(&playlist(1, "llp|p"), false);
        assert_eq!(numbers(&text), ["1", "2", "3"]);
    }

    /// Five parts of a quality from the number `first`, three of them written.
    fn dated(quality: &str, first: u64) -> String {
        let mut text = format!("{HEAD}{first}\n#EXT-X-MAP:URI=\"{quality}\"\n");
        for number in first..first + 3 {
            text += &format!("#EXT-X-PROGRAM-DATE-TIME:{number}\n{PART}2.000,live\n");
            text += &format!("https://a.net/{quality}{number}\n");
        }
        for number in first + 3..first + 5 {
            text += &format!("{NEXT_PART}https://a.net/{quality}{number}\n");
        }
        text
    }

    #[test]
    fn another_quality_goes_on_after_what_the_player_knows() {
        let mut parts = Parts::default();
        parts.for_player(&dated("a", 1), false);
        assert!(parts.go_on_in(&dated("b", 2)));
        let (text, _) = parts.for_player(&dated("b", 2), false);
        assert_eq!(numbers(&text), ["a2", "a3", "a4", "a5", "b6"]);
        let change = "#EXTINF:2.000,live\nhttps://a.net/a5\n\
            #EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI=\"b\"\n#EXTINF:2.000,live\nhttps://a.net/b6\n";
        assert!(text.ends_with(change), "{text}");
        assert_eq!(text.matches("#EXT-X-MAP:").count(), 2);
        // It is the same later on.
        let (text, _) = parts.for_player(&dated("b", 6), false);
        assert_eq!(numbers(&text), ["b6", "b7", "b8", "b9", "b10"]);
        assert_eq!(text.matches(BREAK).count(), 1);
        let (text, _) = parts.for_player(&dated("b", 7), false);
        assert!(text.contains("#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-DISCONTINUITY-SEQUENCE:1\n"));
        assert_eq!(text.matches(BREAK).count(), 1);
    }

    /// A playlist loaded 500 ms after the last of its whole parts, by the clock of
    /// Twitch. `wrong` is how far the times of the stream are off.
    fn timed(seconds: u64, wrong: i64) -> String {
        let end = seconds as i64 * 1000 - 500 - wrong;
        format!(
            "{HEAD}1\n#EXT-X-DATERANGE:ID=\"a\",X-SERVER-TIME=\"{seconds}.0\"\n\
             #EXT-X-PROGRAM-DATE-TIME:{}\n{PART}2.000,live\nhttps://a.net/1\n\
             {PART}2.000,live\nhttps://a.net/2\n{NEXT_PART}https://a.net/3\n",
            date(end - 4000)
        )
    }

    /// A time of the first minute of 1970.
    fn date(ms: i64) -> String {
        format!("1970-01-01T00:00:{:02}.{:03}Z", ms / 1000, ms % 1000)
    }

    #[test]
    fn the_delay_is_by_the_clock_of_twitch() {
        let mut times = Times::default();
        assert_eq!(times.delay(0, 0), None);
        // The phone is 20 seconds ahead.
        times.note(&timed(40, 0), 60_000);
        assert_eq!(times.delay(37_000, 60_000), Some(3.));
        assert_eq!(times.delay(37_000, 61_500), Some(4.5));
        // Later playlists repeat the first time.
        times.note(&timed(40, 0), 61_000);
        assert_eq!(times.delay(37_000, 61_500), Some(4.5));
        // What the player shows may be newer than it can be.
        assert_eq!(times.delay(50_000, 60_000), Some(0.));
    }

    #[test]
    fn wrong_times_of_a_stream_do_not_change_the_delay() {
        for wrong in [30_000, -10_000] {
            let mut times = Times::default();
            times.note(&timed(40, wrong), 40_000);
            // The part ended 500 ms ago, which usually is a second.
            let shown = (37_000 - wrong) as u64;
            assert_eq!(times.delay(shown, 40_000), Some(3.5));
        }
    }

    #[test]
    fn a_stream_that_is_late_after_an_ad_has_more_delay() {
        let mut times = Times::default();
        times.note(&timed(40, 6500), 40_000);
        assert_eq!(times.delay(30_500, 40_000), Some(9.5));
    }

    #[test]
    fn an_ad_has_no_delay() {
        let mut times = Times::default();
        let ad = timed(40, 0).replace(",live", ",Amazon|1") + AD_RANGE;
        times.note(&ad, 40_000);
        assert_eq!(times.delay(37_000, 40_000), None);
        times.note(&timed(40, 0), 40_000);
        assert_eq!(times.delay(37_000, 40_000), Some(3.));
    }

    #[test]
    fn another_quality_has_to_fit() {
        let mut parts = Parts::default();
        assert!(!parts.go_on_in(&dated("b", 2)));
        parts.for_player(&dated("a", 1), false);
        // Nothing in common, or other parts under the same numbers.
        assert!(!parts.go_on_in(&dated("b", 20)));
        assert!(!parts.go_on_in(&dated("b", 2).replace("TIME:3", "TIME:4")));
        assert!(!parts.go_on_in(&(dated("b", 2) + AD_RANGE)));
        parts.for_player(&(dated("a", 1) + AD_RANGE), false);
        assert!(!parts.go_on_in(&dated("b", 2)));
    }

    #[test]
    fn the_quality_can_be_changed() {
        let mut told = Told::default();
        let quality = |height| format!("{QUALITY}RESOLUTION=1x{height}\nhttps://a.net/{height}\n");
        let all = format!("#EXTM3U\n{}{}", quality(1080), quality(480));
        let at = |height: u32| format!("{SCHEME}://a.net/{height}");
        assert_eq!(
            told.addresses("purrly://a.net", 720),
            ("purrly://a.net".into(), None)
        );
        told.for_player(&all, 720, false);
        assert_eq!(told.addresses(&at(480), 720), (at(480), None));
        assert_eq!(told.addresses(&at(480), 1080), (at(480), Some(at(1080))));
        // The player still asks for the first one.
        told.shown = Some(at(1080));
        assert_eq!(told.addresses(&at(480), 1080), (at(1080), None));
        assert_eq!(told.addresses(&at(480), 100), (at(1080), Some(at(480))));
    }
}
