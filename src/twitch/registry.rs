//! Emote and badge lookup tables used by the chat renderer.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Emote {
    pub id: String,
    pub name: String,
    pub images: EmoteImages,
    /// Twitch's emote type (`subscriptions`, `follower`, `globals`, `smilies`,
    /// `rewards`, ...); empty for third-party emotes.
    #[serde(default)]
    pub emote_type: String,
    /// The ID of the broadcaster who owns the emote; empty when unknown.
    #[serde(default)]
    pub owner_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EmoteImages {
    pub url_2x: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
pub struct BadgeSet {
    pub set_id: String,
    pub versions: Vec<BadgeVersion>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
pub struct BadgeVersion {
    pub id: String,
    pub image_url_4x: String,
}

/// Which Twitch emote set a Twitch emote belongs to: Twitch's global set, or
/// a channel's own set (sub/follower emotes; the live channel or the signed-in
/// user's own channel). Shown in the emote tooltip ("Twitch Global" /
/// "Twitch <channel>").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwitchEmoteScope {
    Global,
    /// The channel whose emote set this is, by login (empty when unknown).
    Channel(String),
}

#[derive(Debug, Default, Clone)]
pub struct EmoteRegistry {
    pub by_name: HashMap<String, Arc<Emote>>,
    pub by_id: HashMap<String, Arc<Emote>>,
    pub badges: HashMap<String, String>, // "set_id/version" -> image URL (4x source)
    /// Source image pixel size per emote name (aspect ratio for display);
    /// emotes without an entry are square.
    pub dims: HashMap<String, (u32, u32)>,
    /// Third-party zero-width emotes (drawn over the preceding emote), by name.
    pub zero_width: std::collections::HashSet<String>,
    /// Where each emote comes from (7TV / BTTV / FFZ / Twitch), by name.
    pub sources: HashMap<String, crate::emotes::EmoteSource>,
    /// For Twitch emotes: which Twitch set they belong to (global or a
    /// channel), by name. Absent for third-party emotes.
    pub twitch_scope: HashMap<String, TwitchEmoteScope>,
}

impl EmoteRegistry {
    /// Inserts Twitch emotes that all belong to `scope` (Twitch's global set,
    /// or one channel's own set).
    pub fn insert_emotes_scoped(
        &mut self,
        emotes: impl IntoIterator<Item = Arc<Emote>>,
        scope: TwitchEmoteScope,
    ) {
        for e in emotes {
            // Twitch does not send emote dimensions; take the aspect ratio
            // from the cached image when it is on disk (third-party sets
            // carry their own, see `insert_third_party`).
            if self.sources.get(&e.name) != Some(&crate::emotes::EmoteSource::Twitch) {
                // Of a third-party emote with this name.
                self.dims.remove(&e.name);
                self.zero_width.remove(&e.name);
            }
            let e_url = crate::images::cache::animated_url(&e.images.url_2x);
            if !self.dims.contains_key(&e.name)
                && let Some(dims) = crate::images::cache::image_dims(&e_url)
            {
                self.dims.insert(e.name.clone(), dims);
            }
            self.sources
                .insert(e.name.clone(), crate::emotes::EmoteSource::Twitch);
            self.twitch_scope.insert(e.name.clone(), scope.clone());
            self.by_id.insert(e.id.clone(), e.clone());
            self.by_name.insert(e.name.clone(), e);
        }
    }

    /// The pixel size of emote `name`, for aspect-ratio scaling. Twitch
    /// sends no dimensions, so those are read (once) from the cached image
    /// file; `None` while the image has not been downloaded yet.
    pub fn emote_dims(&self, name: &str) -> Option<(u32, u32)> {
        if let Some(dims) = self.dims.get(name) {
            return Some(*dims);
        }
        let url = crate::images::cache::animated_url(&self.by_name.get(name)?.images.url_2x);
        crate::images::cache::image_dims(&url)
    }

    /// Inserts third-party (7TV / BTTV / FFZ) emotes, keeping their source
    /// image dimensions and zero-width flag.
    pub fn insert_third_party(&mut self, emotes: Vec<crate::emotes::Emote>) {
        for e in emotes {
            self.put_third_party(e);
        }
    }

    /// Inserts or replaces a single third-party (live-updated 7TV) emote.
    /// A previous emote with the same id under another name is renamed.
    pub fn upsert_third_party(&mut self, e: crate::emotes::Emote) {
        if let Some(old) = self.by_id.get(&e.id).cloned()
            && old.name != e.name
        {
            self.remove_third_party_emote(&e.id, &old.name);
        }
        self.put_third_party(e);
    }

    fn put_third_party(&mut self, e: crate::emotes::Emote) {
        if e.width > 0 && e.height > 0 {
            self.dims.insert(e.name.clone(), (e.width, e.height));
        } else {
            self.dims.remove(&e.name);
        }
        if e.zero_width {
            self.zero_width.insert(e.name.clone());
        } else {
            self.zero_width.remove(&e.name);
        }
        self.sources.insert(e.name.clone(), e.source());
        self.twitch_scope.remove(&e.name);
        let emote = Arc::new(Emote {
            id: e.id,
            name: e.name,
            images: EmoteImages { url_2x: e.url },
            emote_type: String::new(),
            owner_id: String::new(),
        });
        self.by_id.insert(emote.id.clone(), emote.clone());
        self.by_name.insert(emote.name.clone(), emote);
    }

    /// Which Twitch emote set `name` belongs to (global / a channel), when it
    /// is a known Twitch emote.
    pub fn twitch_scope_of(&self, name: &str) -> Option<&TwitchEmoteScope> {
        self.twitch_scope.get(name)
    }

    /// Where emote `name` comes from; falls back to the image host when no
    /// source was recorded (e.g. a registry built before sources were kept).
    pub fn source_of(&self, name: &str) -> Option<crate::emotes::EmoteSource> {
        if let Some(source) = self.sources.get(name) {
            return Some(*source);
        }
        let url = &self.by_name.get(name)?.images.url_2x;
        Some(crate::emotes::source_from_url(url))
    }

    /// Removes every Twitch emote (global, account-wide and channel sets),
    /// keeping third-party emotes and badges. Used to rebuild the Twitch part
    /// of the registry from the account store and the channel's own set when
    /// the account's emotes change (login / logout / F5).
    pub fn remove_twitch_emotes(&mut self) {
        let names: Vec<String> = self
            .by_name
            .iter()
            .filter(|(name, _)| self.source_of(name) == Some(crate::emotes::EmoteSource::Twitch))
            .map(|(name, _)| name.clone())
            .collect();
        for name in names {
            if let Some(e) = self.by_name.remove(&name) {
                self.by_id.remove(&e.id);
            }
            self.dims.remove(&name);
            self.zero_width.remove(&name);
            self.sources.remove(&name);
            self.twitch_scope.remove(&name);
        }
    }

    /// Removes a third-party emote (e.g. pulled from a 7TV emote set) when
    /// `id` still belongs to it (a same-named emote from another source is
    /// left alone).
    pub fn remove_third_party_emote(&mut self, id: &str, name: &str) {
        self.by_id.remove(id);
        if self.by_name.get(name).is_some_and(|e| e.id == id) {
            self.by_name.remove(name);
            self.dims.remove(name);
            self.zero_width.remove(name);
            self.sources.remove(name);
            self.twitch_scope.remove(name);
        }
    }

    pub fn insert_badges(&mut self, sets: Vec<BadgeSet>) {
        for set in sets {
            for v in set.versions {
                self.badges
                    // 4x source: drawn at 18 logical px it stays crisp on
                    // high-density displays (72px downscaled to the physical
                    // pixel box).
                    .insert(format!("{}/{}", set.set_id, v.id), v.image_url_4x.clone());
            }
        }
    }

    pub fn badge_url(&self, set: &str, version: &str) -> Option<&str> {
        self.badges
            .get(&format!("{set}/{version}"))
            .map(|s| s.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_emote_does_not_keep_the_shape_of_one_it_replaces() {
        let third_party = |id: &str, width| crate::emotes::Emote {
            id: id.into(),
            name: "same".into(),
            url: "https://cdn.7tv.app/emote/x/2x.webp".into(),
            width,
            height: width / 3,
            zero_width: width > 0,
            source: None,
        };
        let twitch = Arc::new(Emote {
            id: "3".into(),
            name: "same".into(),
            images: EmoteImages {
                url_2x: "https://example.com/never-downloaded".into(),
            },
            emote_type: String::new(),
            owner_id: String::new(),
        });
        let mut registry = EmoteRegistry::default();
        registry.insert_third_party(vec![third_party("1", 96)]);
        assert_eq!(registry.emote_dims("same"), Some((96, 32)));
        // One whose size is not known.
        registry.insert_third_party(vec![third_party("2", 0)]);
        assert_eq!(registry.dims.get("same"), None);

        registry.insert_third_party(vec![third_party("1", 96)]);
        registry.insert_emotes_scoped([twitch], TwitchEmoteScope::Global);
        assert_eq!(registry.dims.get("same"), None);
        assert!(!registry.zero_width.contains("same"));
    }
}
