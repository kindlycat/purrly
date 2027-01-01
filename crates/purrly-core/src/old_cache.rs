//! Moves what earlier versions kept among their other files into the cache
//! folder, so that nothing is downloaded again.

use std::path::Path;

use crate::images::files::image_file_name;

/// To be called before the cache is used. Does little when all was moved.
pub fn move_to_cache() {
    move_between(&crate::paths::app_dir(), &crate::paths::cache_dir());
}

fn move_between(app: &Path, cache: &Path) {
    let previews = cache.join("previews");
    // Of the desktop app, and of the mobile apps.
    for old in [app.join("cache"), app.join("previews")] {
        move_files(&old, |name| {
            previews.join(image_file_name(name.to_string()))
        });
    }
    move_files(&app.join("avatars"), |name| {
        cache.join("avatars").join(name)
    });
    let emotes = app.join("emotes");
    move_files(&emotes.join("img"), |name| {
        match name.strip_prefix("emoji_") {
            Some(emoji) => cache.join("emoji/img").join(emoji),
            None => cache
                .join("emotes/img")
                .join(image_file_name(name.to_string())),
        }
    });
    move_files(&emotes, |name| {
        // Can't be asked for without signing in, so it is not part of the cache.
        if let Some(login) = name.strip_prefix("id_") {
            app.join("channel_ids").join(login)
        } else if name == "emoji.json" {
            cache.join("emoji").join(name)
        } else {
            cache.join("emotes").join(name)
        }
    });
    for old in ["cache", "previews", "avatars", "emotes/img", "emotes"] {
        // Only goes when it is empty.
        let _ = std::fs::remove_dir(app.join(old));
    }
}

/// Moves the files in `dir`, not its folders, to where `target` says.
fn move_files(dir: &Path, target: impl Fn(&str) -> std::path::PathBuf) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    // Listed before any is moved.
    let files: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .collect();
    for file in files {
        if let Some(name) = file.file_name().to_str() {
            move_file(&file.path(), &target(name));
        }
    }
}

/// Moves a file, which keeps the time it was written: its age counts from that.
fn move_file(from: &Path, to: &Path) {
    if let Some(dir) = to.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::rename(from, to).is_ok() {
        return;
    }
    // The folders may be on different disks.
    let copied = std::fs::metadata(from)
        .and_then(|m| m.modified())
        .and_then(|modified| {
            std::fs::copy(from, to)?;
            std::fs::File::options()
                .write(true)
                .open(to)?
                .set_modified(modified)
        });
    if copied.is_ok() {
        let _ = std::fs::remove_file(from);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn old_files_are_moved_with_their_times() {
        let dir = std::env::temp_dir().join(format!("purrly-old-cache-{}", std::process::id()));
        let (app, cache) = (dir.join("app"), dir.join("cache"));
        let written = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let moves = [
            ("config.json", "app/config.json"),
            ("cache/preview_1.img", "cache/previews/preview_1.img"),
            ("previews/0f", "cache/previews/0f.img"),
            ("avatars/a.img", "cache/avatars/a.img"),
            ("emotes/7tv_global.json", "cache/emotes/7tv_global.json"),
            ("emotes/emoji.json", "cache/emoji/emoji.json"),
            ("emotes/id_amy", "app/channel_ids/amy"),
            ("emotes/img/ffz_1_2", "cache/emotes/img/ffz_1_2.img"),
            ("emotes/img/1_2x.webp", "cache/emotes/img/1_2x.webp"),
            (
                "emotes/img/emoji_twemoji_1f600.png",
                "cache/emoji/img/twemoji_1f600.png",
            ),
        ];
        for (old, _) in moves {
            let path = app.join(old);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let file = std::fs::File::create(path).unwrap();
            file.set_modified(written).unwrap();
        }

        super::move_between(&app, &cache);
        // Again, as at the next start.
        super::move_between(&app, &cache);

        for (_, new) in moves {
            let modified = std::fs::metadata(dir.join(new)).and_then(|m| m.modified());
            assert_eq!(modified.ok(), Some(written), "{new}");
        }
        for old in ["cache", "previews", "avatars", "emotes"] {
            assert!(!app.join(old).exists(), "{old}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
