//! Assets embedded in the binary: the icon bundle and the app icon.

use gpui_kit::*;

// The default component icon bundle plus the extra icons the message-row
// and image viewer buttons, the pinned message, the prediction, the poll and the preview
// note use. An icon that is in neither is not drawn.
gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        CornerUpLeft,
        ImageOff,
        ZoomIn,
        ZoomOut,
        Scan,
        RotateCcw,
        RotateCw,
        Send,
        Copy,
        Archive,
        MessageCircleReply,
        FaceSlightlySmiling,
        Cog,
        MessageSquare,
        Keyboard,
        SwatchBook,
        Pin,
        PinOff,
        Clock,
        Trophy,
        Vote,
        Trash,
        AtSign,
        Shield,
        Ban,
        Check,
        UserX,
        UserCheck,
        Flag
    ]
);

/// The app icon (also the source for the macOS Dock icon), embedded so the UI
/// can draw it regardless of the working directory or install location.
pub const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

#[derive(Clone, Copy, Debug, Default)]
pub struct AppAssets;

/// The arrow of a reply, drawn like the one of the Android app.
const REPLY_ARROW_SVG: &[u8] = include_bytes!("../assets/reply-arrow.svg");

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if path == "icon.png" {
            return Ok(Some(std::borrow::Cow::Borrowed(APP_ICON_PNG)));
        }
        if path == "reply-arrow.svg" {
            return Ok(Some(std::borrow::Cow::Borrowed(REPLY_ARROW_SVG)));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<gpui_kit::SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.push("icon.png".into());
        paths.push("reply-arrow.svg".into());
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
