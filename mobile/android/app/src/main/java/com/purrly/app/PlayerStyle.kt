package com.purrly.app

/**
 * Makes Twitch's player look more like `PlayerControls`: smaller texts, a large
 * button to pause in the middle, and only icons for the other buttons. If Twitch
 * renames its parts, they look as before.
 */
val playerStyle = """
    const style = document.createElement("style")
    style.textContent = `
    .video-player__overlay { --round: 12px; font-family: system-ui, sans-serif !important; }
    .video-player__overlay * { font-family: inherit !important; }

    /* The name, the title and the game, small, over a soft shadow. */
    .top-bar {
        padding: 10px 60px 28px 14px !important;
        background: linear-gradient(rgb(0 0 0 / .65), transparent) !important;
    }
    /* Long titles are cut, instead of pushing the badge out. */
    .top-bar > :first-child { flex: 1 1 0 !important; min-width: 0 !important; }
    .stream-info-card__body p { width: calc(100vw - 76px); }

    /* To follow, give a sub and subscribe: icons below the one for picture in picture.
       Like the button to pause, not until a tap that only shows the controls is over. */
    .top-bar .stream-info-social-panel { position: fixed !important; top: 58px; right: 8px; margin: 0 !important; padding: 0 !important; background: none !important; }
    .top-bar .stream-info-social-panel { transition: visibility 0s .4s !important; }
    [aria-hidden="true"] .stream-info-social-panel { visibility: hidden !important; }
    .stream-info-social-panel .tw-avatar, .stream-info-social-panel [data-a-target="tw-core-button-label-text"] { display: none !important; }
    .stream-info-social-panel [data-a-target$="-button"] {
        width: 36px !important; height: 36px !important; min-width: 0 !important; padding: 0 !important;
        border-radius: 99px !important; background: rgb(0 0 0 / .5) !important; color: white !important;
    }
    .stream-info-social-panel [data-a-target$="-button"] * { margin: 0 !important; padding: 0 !important; }
    .stream-info-social-panel [data-a-target$="-button"] > * { width: 100%; justify-content: center !important; }

    /* The notice about the content, above the button for the sound. It opens upwards. */
    .disclosure-tool.disclosure-tool.disclosure-tool { inset: auto auto 48px 14px !important; margin: 0 !important; transform: none !important; }
    .disclosure-tool .disclosure-card { padding: 0 !important; border-radius: 8px !important; }
    .disclosure-tool [data-a-target="content-classification-warning-disclosure-overlay"] { padding: 3px 4px 3px 8px !important; margin: 0 !important; }
    .disclosure-tool p { font-size: 11px !important; line-height: 16px !important; }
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
        padding: 24px 4px 2px !important;
        background: linear-gradient(transparent, rgb(0 0 0 / .65)) !important;
    }
    .player-controls:fullscreen, :fullscreen .player-controls { padding: 24px 12px 10px !important; }
    .player-controls section > div { margin: 0 !important; padding: 0 !important; }
    .player-controls .tw-pill { display: none !important; }
    .player-controls button { border-radius: 99px !important; }
    .player-controls [data-a-target$="-button"] { width: 40px !important; height: 40px !important; }
    .player-controls [data-a-target$="-button"]:active { background: rgb(255 255 255 / .2) !important; }
    /* The one for a clip, which has a text. */
    .player-controls [data-a-target="tw-core-button-label-text"] { display: none !important; }
    .player-controls button:has([data-a-target="tw-core-button-label-text"]) {
        width: 40px !important; height: 40px !important; min-width: 0 !important; padding: 0 !important; background: none !important;
    }
    .player-controls button:has([data-a-target="tw-core-button-label-text"]) * { margin: 0 !important; padding: 0 !important; }
    .player-controls button:has([data-a-target="tw-core-button-label-text"]) > * { width: 100%; justify-content: center !important; }
    /* How far the stream is behind, before the other icons, if that is shown. */
    .player-controls__right-control-group { align-items: center !important; }
    .player-controls__right-control-group::before {
        content: var(--delay, none); padding: 0 6px 0 20px; white-space: pre;
        color: white; font-size: 13px; line-height: 16px; font-weight: 600; font-variant-numeric: tabular-nums;
        background: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='white'%3E%3Cpath d='M20.38 8.57l-1.23 1.85a8 8 0 0 1-.22 7.58H5.07A8 8 0 0 1 15.58 6.85l1.85-1.23A10 10 0 0 0 3.35 19a2 2 0 0 0 1.72 1h13.85a2 2 0 0 0 1.74-1 10 10 0 0 0-.27-10.44zM10.59 15.41a2 2 0 0 0 2.83 0l5.66-8.49-8.49 5.66a2 2 0 0 0 0 2.83z'/%3E%3C/svg%3E") left center / 16px no-repeat;
    }
    .player-controls [aria-label="Watch on Twitch"] { opacity: .7; transform: scale(.8); }

    /* In the middle, where the thumb finds it. */
    .player-controls [data-a-target="player-play-pause-button"] {
        position: fixed !important; top: calc(50% - 30px); left: calc(50% - 30px);
        width: 60px !important; height: 60px !important;
        background: rgb(0 0 0 / .45) !important;
        backdrop-filter: blur(12px);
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
    const add = () => document.documentElement?.append(style)
    // This may run before there is anything of the page.
    if (document.documentElement) add()
    else new MutationObserver((_, observer) => {
        if (!document.documentElement) return
        observer.disconnect()
        add()
    }).observe(document, { childList: true })
""".trimIndent()

/**
 * Tells [playerStyle] how far the stream is behind what happens. Twitch's player
 * knows, but does not show it. While paused, it only knows what it was before, and
 * it goes on counting when the picture stands still, such as after the stream ended.
 */
val playerDelay = """
    {
        let shown
        setInterval(() => {
            const part = document.querySelector(".video-player"), video = document.querySelector("video")
            const key = part && Object.keys(part).find(key => key.startsWith("__reactFiber$"))
            let node = key && part[key], player
            for (; node && !player; node = node.return) player = node.memoizedProps?.mediaPlayerInstance
            const stands = video?.currentTime === shown
            shown = video?.currentTime
            const hidden = !video || video.paused || stands || document.querySelector('[data-a-target^="video-ad"]')
            const delay = hidden ? 0 : player?.getLiveLatency?.()
            const style = document.documentElement.style
            if (delay > 0) style.setProperty("--delay", '"' + delay.toFixed(delay < 10 ? 1 : 0) + 's"')
            else style.removeProperty("--delay")
        }, 1000)
    }
""".trimIndent()
