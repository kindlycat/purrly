//! The actions key bindings and menus dispatch.

use gpui_kit::*;

actions!(
    purrly,
    [
        Quit,
        Cut,
        Copy,
        Paste,
        SelectAll,
        ResyncEmotes,
        IgnoreTab,
        ReplyMentions,
        ToggleMentions,
        /// Open the emote panel, or close it.
        ToggleEmotePanel,
        /// Open the list of sent messages above the message box, or close it.
        ToggleSentMessages,
        TogglePin,
        /// Open the settings window, or bring it to the front.
        OpenSettings,
        NextPreset,
        PreviousPreset
    ]
);

/// Switch to the tab at `index` (1-based, Cmd+1..9).
#[derive(Clone, PartialEq, Eq, gpui_kit::Action)]
#[action(namespace = purrly, no_json)]
pub struct SelectTab {
    pub index: usize,
}

/// Open the active tab's stream in the browser (Cmd+O).
#[derive(Clone, PartialEq, Eq, gpui_kit::Action)]
#[action(namespace = purrly, no_json)]
pub struct OpenTabStream;
