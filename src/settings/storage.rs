//! The Storage page: how much the cache takes, and the button to clear it.

use gpui_kit::*;

use super::SettingsWindow;
use super::layout::{Card, Row, pill_button};
use crate::images::cache;

impl SettingsWindow {
    pub(super) fn render_storage(&self, cx: &mut Context<Self>) -> Vec<Card> {
        let used = self.cache_size.map(size_text).unwrap_or_default();
        let label = if self.cache_cleared {
            "Cleared"
        } else {
            "Clear"
        };
        let clear = pill_button("clear-cache")
            .label(label)
            .on_click(cx.listener(|this, _, _, cx| this.clear_cache(cx)));
        let card = Card::new()
            .row(Row::new("Cache", div().text_sm().child(used)).keywords("size disk space used"))
            .row(
                Row::new("Clear cache", clear)
                    .description(
                        "Saved emotes, badges, avatars and previews, downloaded again when needed",
                    )
                    .keywords("delete disk space"),
            );
        vec![card]
    }

    /// Finds out how much the cache takes now.
    pub(super) fn measure_cache(&mut self, cx: &mut Context<Self>) {
        self.cache_cleared = false;
        cx.spawn(async move |this, cx| {
            let size = smol::unblock(cache::cache_size).await;
            let _ = this.update(cx, |this, cx| {
                this.cache_size = Some(size);
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_cache(&mut self, cx: &mut Context<Self>) {
        self.cache_cleared = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let size = smol::unblock(|| {
                // First, while the files are there to be forgotten.
                crate::images::preview_files::clear_previews();
                cache::clear_cache();
                cache::cache_size()
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.cache_size = Some(size);
                cx.notify();
            });
            // Loads what the open tabs show again.
            cx.update(|cx| cx.dispatch_action(&crate::actions::ResyncEmotes));
        })
        .detach();
    }
}

/// A size for people, in the units that systems show for files.
fn size_text(bytes: u64) -> String {
    let (kb, mb, gb) = (1e3, 1e6, 1e9);
    match bytes as f64 {
        // What would be rounded to 1000 is one of the next unit.
        size if size < 999.5 * kb => format!("{:.0} KB", (size / kb).ceil()),
        size if size < 9.95 * mb => format!("{:.1} MB", size / mb),
        size if size < 999.5 * mb => format!("{:.0} MB", size / mb),
        size => format!("{:.1} GB", size / gb),
    }
}

#[cfg(test)]
mod tests {
    use super::size_text;

    #[test]
    fn sizes_are_short() {
        for (bytes, text) in [
            (0, "0 KB"),
            (1, "1 KB"),
            (999_000, "999 KB"),
            (999_900, "1.0 MB"),
            (8_449_000, "8.4 MB"),
            (9_990_000, "10 MB"),
            (84_200_000, "84 MB"),
            (999_900_000, "1.0 GB"),
            (2_340_000_000, "2.3 GB"),
        ] {
            assert_eq!(size_text(bytes), text);
        }
    }
}
