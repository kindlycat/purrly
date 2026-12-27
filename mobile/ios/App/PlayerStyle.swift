/// Makes Twitch's player look more like `PlayerControls`: smaller texts, a large
/// button to pause in the middle, and no buttons to follow and subscribe over the
/// video. If Twitch renames its parts, they look as before.
let playerStyle = """
    const style = document.createElement("style")
    style.textContent = `
    .video-player__overlay { --round: 12px; font-family: -apple-system, system-ui, sans-serif !important; }
    .video-player__overlay * { font-family: inherit !important; }

    /* The name, the title and the game, small, over a soft shadow. */
    .top-bar {
        padding: 10px 60px 28px 14px !important;
        background: linear-gradient(rgb(0 0 0 / .65), transparent) !important;
    }
    .top-bar .stream-info-social-panel { display: none !important; }
    .stream-info-card__body p, .stream-info-card__body strong {
        font-size: 13px !important; line-height: 17px !important;
        white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
    }
    .stream-info-card__body strong { font-size: 15px !important; line-height: 20px !important; font-weight: 600 !important; }
    .stream-info-card__body p { color: rgb(255 255 255 / .75) !important; }
    .tw-channel-status-text-indicator {
        padding: 2px 7px !important; border-radius: 99px !important; background: #eb0400 !important;
    }

    .player-controls {
        padding: 24px 8px 6px !important;
        background: linear-gradient(transparent, rgb(0 0 0 / .65)) !important;
    }
    .player-controls .tw-pill { display: none !important; }
    .player-controls button { border-radius: 99px !important; }
    .player-controls [data-a-target$="-button"] { width: 40px !important; height: 40px !important; }
    .player-controls [data-a-target$="-button"]:active { background: rgb(255 255 255 / .2) !important; }
    .player-controls [aria-label="Watch on Twitch"] { opacity: .7; transform: scale(.8); }

    /* In the middle, where the thumb finds it. */
    .player-controls [data-a-target="player-play-pause-button"] {
        position: fixed !important; top: calc(50% - 30px); left: calc(50% - 30px);
        width: 60px !important; height: 60px !important;
        background: rgb(0 0 0 / .45) !important;
        -webkit-backdrop-filter: blur(12px);
        /* Not until a tap that only shows the controls is over: it would pause. */
        transition: visibility 0s .4s !important;
    }
    .player-controls[data-a-visible="false"] [data-a-target="player-play-pause-button"] { visibility: hidden !important; }
    [data-a-target="player-play-pause-button"] > div, [data-a-target="player-play-pause-button"] .tw-svg,
    [data-a-target="player-play-pause-button"] svg { width: 32px !important; height: 32px !important; }

    [data-a-target="player-settings-menu"], .offline-embeds-channel-info-panel {
        border-radius: var(--round) !important;
    }
    [data-a-target="player-settings-menu"] { max-height: calc(100vh - 86px) !important; overflow-y: auto !important; }
    [data-a-target="player-settings-menu"] button { border-radius: 8px !important; }

    .offline-embeds-channel-info-panel, .offline-embeds-channel-info-panel > div { background: #1c1c1e !important; color: white !important; }
    .offline-embeds-channel-info-panel :is(h2, a, span) { color: white !important; }
    .offline-embeds-channel-info-panel h2 { font-size: 17px !important; line-height: 22px !important; }
    `
    document.documentElement.append(style)
    """

/// Where it is kept whether that is used.
let playerStyleKey = "stylesPlayer"
