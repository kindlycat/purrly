//! The emote panel: a popover opened from the face icon in the message box
//! listing the channel's emotes, the user's own/global emotes, and emoji,
//! with a name search that filters the selected tab.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::theme::ThemeColor;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Called with the tab clicked in the panel.
pub type OnTabFn = std::rc::Rc<dyn Fn(EmoteTab, &mut Window, &mut App)>;
/// Called with the text to insert (emote name or emoji glyph) when an item is
/// clicked.
pub type OnPickFn = std::rc::Rc<dyn Fn(&str, &mut Window, &mut App)>;
/// Called when the panel is dismissed (click outside).
pub type OnCloseFn = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// The panel's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EmoteTab {
    /// The current channel's 7TV / FFZ / BTTV emotes.
    #[default]
    Channel,
    /// The sub emotes of the channels the user is subscribed to, grouped by
    /// channel.
    Mine,
    /// The global emotes: Twitch, 7TV, FFZ, BTTV.
    Global,
    /// Emoji.
    Emoji,
}

impl EmoteTab {
    pub const ALL: [EmoteTab; 4] = [
        EmoteTab::Channel,
        EmoteTab::Mine,
        EmoteTab::Global,
        EmoteTab::Emoji,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EmoteTab::Channel => "Channel",
            EmoteTab::Mine => "My emotes",
            EmoteTab::Global => "Global",
            EmoteTab::Emoji => "Emoji",
        }
    }
}

/// One entry shown in the panel's grid.
#[derive(Debug, Clone)]
pub struct PanelItem {
    /// Display name (the emote name, or the emoji glyph).
    pub name: String,
    /// Image URL for emotes; `None` for emoji (drawn as text).
    pub image: Option<String>,
    /// Text inserted into the message box when picked.
    pub text: String,
    /// Extra lowercase search words (emoji keywords; empty for emotes, whose
    /// name is searched).
    pub search: String,
    /// The heading of the group this item is listed under: the emote source
    /// (7TV, FrankerFaceZ, BetterTTV, Twitch) or the name of the channel
    /// whose sub emotes they are; empty for emoji (no heading).
    pub section: String,
}

impl PanelItem {
    /// Whether the item matches a lowercase search query (its name or search
    /// words contain it).
    pub fn matches(&self, query_lower: &str) -> bool {
        query_lower.is_empty()
            || self.name.to_lowercase().contains(query_lower)
            || self.search.contains(query_lower)
    }
}

/// A 32×32 emote image drawn by the panel itself instead of `gpui::img`: the
/// `img` element only advances animation frames when it has a stable element
/// id and the view repaints per frame, and here every emote is painted with
/// the same `animation_frame` timing the chat lines use, driving the next
/// frame through `schedule_animation_notify` (the popup lives in the uncached
/// root view, which re-renders on that notification).
struct PanelImage {
    resource: gpui_kit::Resource,
}

struct PanelImagePrepaint {
    data: Option<std::sync::Arc<RenderImage>>,
    frame: usize,
    until: Option<std::time::Duration>,
}

impl Element for PanelImage {
    type RequestLayoutState = ();
    type PrepaintState = PanelImagePrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            size: size(px(32.0).into(), px(32.0).into()),
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        crate::image_cache::note_visible(&self.resource);
        let data = match window.use_asset::<gpui_kit::ImgResourceLoader>(&self.resource, cx) {
            Some(Ok(data)) => data,
            _ => {
                return PanelImagePrepaint {
                    data: None,
                    frame: 0,
                    until: None,
                };
            }
        };
        let animate = window.is_window_active() && !cx.reduce_motion();
        let (frame, until) = if data.frame_count() <= 1 || !animate {
            (0, None)
        } else {
            let now = std::time::Instant::now();
            let elapsed = now.duration_since(crate::chatline::animation_epoch());
            crate::chatline::animation_frame(&data, elapsed)
        };
        PanelImagePrepaint {
            data: Some(data),
            frame,
            until,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(data) = prepaint.data.clone() else {
            return;
        };
        let image_bounds =
            gpui_kit::ObjectFit::Contain.get_bounds(bounds, data.size(prepaint.frame));
        let _ = window.paint_image(
            bounds,
            image_bounds,
            gpui_kit::Corners::default(),
            data,
            prepaint.frame,
            false,
        );
        if let Some(until) = prepaint.until {
            crate::chatline::schedule_animation_notify(
                std::time::Instant::now() + until,
                window.current_view(),
                cx,
            );
        }
    }
}

/// Called with the skin tone clicked in the emoji tab (0 = none, 1..=5).
pub type OnToneFn = std::rc::Rc<dyn Fn(u8, &mut Window, &mut App)>;

/// An emoji entry as a grid item: `name` is the glyph (shown natively and
/// searched by its shortcodes), `image` the selected set's URL (None for the
/// native style), and `text` the glyph inserted when picked.
pub fn emoji_item(e: &crate::emoji::Emoji, tone: u8, style: crate::emoji::Style) -> PanelItem {
    let glyph = crate::emoji::resolve_glyph(e, tone);
    PanelItem {
        name: glyph.clone(),
        image: crate::emoji::variant_image_url(e, tone, style),
        text: glyph,
        search: crate::emoji::search_text(e).to_lowercase(),
        section: String::new(),
    }
}

/// Renders the emote panel body (tab bar, search field, item grid).
///
/// `items` are the already-filtered entries for the active tab.
#[allow(clippy::too_many_arguments)]
pub fn render_panel(
    tab: EmoteTab,
    query: &str,
    items: &[PanelItem],
    search_input: &Entity<InputState>,
    scroll: &ScrollHandle,
    colors: &ThemeColor,
    on_tab: &OnTabFn,
    on_pick: &OnPickFn,
    on_close: &OnCloseFn,
    on_tone: Option<&OnToneFn>,
    keep_open_bounds: Bounds<Pixels>,
    cx: &mut App,
) -> AnyElement {
    let tabs = h_flex()
        .gap_1()
        .pb_2()
        .children(EmoteTab::ALL.into_iter().map(|t| {
            let selected = t == tab;
            let on_tab = on_tab.clone();
            div()
                .id(("emote-tab", t as usize))
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .cursor_pointer()
                .text_xs()
                .when(selected, |el| {
                    el.bg(colors.secondary).text_color(colors.foreground)
                })
                .when(!selected, |el| {
                    el.text_color(colors.muted_foreground)
                        .hover(|s| s.bg(colors.border))
                })
                .child(t.label())
                .on_click(move |_, window, cx| on_tab(t, window, cx))
        }));

    let tone_row: Option<AnyElement> = if tab == EmoteTab::Emoji {
        let current = crate::config::settings().emoji_tone;
        Some(
            h_flex()
                .gap_1()
                .items_center()
                .pb_1()
                .children((0u8..=5).map(|tone| {
                    let on_tone = on_tone.cloned();
                    // The neutral option (0) shows the base hand (yellow),
                    // the others the same hand in each skin tone.
                    let glyph = crate::emoji::shortcode("wave")
                        .map(|e| crate::emoji::resolve_glyph(e, tone))
                        .unwrap_or_default();
                    let selected = tone == current;
                    div()
                        .id(("emoji-tone", tone as usize))
                        .w(px(26.0))
                        .h(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_lg()
                        .when(selected, |el| el.bg(colors.secondary))
                        .hover(|s| s.bg(colors.border))
                        .child(glyph)
                        .on_click(move |_, window, cx| {
                            if let Some(on_tone) = &on_tone {
                                on_tone(tone, window, cx);
                            }
                        })
                }))
                .into_any_element(),
        )
    } else {
        None
    };

    let body: AnyElement = if items.is_empty() {
        div()
            .py_4()
            .text_xs()
            .text_color(colors.muted_foreground)
            .child(if query.is_empty() {
                "No emotes available."
            } else {
                "No matches."
            })
            .into_any_element()
    } else {
        // Items come in section order already; group consecutive runs under
        // their heading (a section's items stay contiguous after filtering).
        let mut sections: Vec<(&str, Vec<(usize, &PanelItem)>)> = Vec::new();
        for (ix, item) in items.iter().enumerate() {
            match sections.last_mut() {
                Some((section, list)) if *section == item.section => list.push((ix, item)),
                _ => sections.push((item.section.as_str(), vec![(ix, item)])),
            }
        }
        v_flex()
            .gap_2()
            .p_1()
            .children(sections.into_iter().map(|(section, list)| {
                v_flex()
                    .gap_1()
                    .when(!section.is_empty(), |el| {
                        el.child(
                            div()
                                .px_1()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(section.to_string()),
                        )
                    })
                    .child(h_flex().flex_wrap().gap_1().children(list.into_iter().map(
                        |(ix, item)| {
                            let on_pick = on_pick.clone();
                            let text = item.text.clone();
                            let name = item.name.clone();
                            div()
                                .id(("emote-item", ix))
                                .w(px(40.0))
                                .h(px(40.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(colors.border))
                                .tooltip(move |window, cx| {
                                    let name = name.clone();
                                    gpui_kit::component::tooltip::Tooltip::element(move |_, cx| {
                                        div()
                                            .text_sm()
                                            .font_weight(gpui_kit::FontWeight::NORMAL)
                                            .text_color(cx.theme().popover_foreground)
                                            .child(name.clone())
                                    })
                                    .build(window, cx)
                                })
                                .tooltip_show_delay(std::time::Duration::from_millis(600))
                                .child(match &item.image {
                                    // Every item asks for its image (so the whole list
                                    // loads eventually); cached files are served at once,
                                    // missing ones queue behind the bounded number of
                                    // concurrent downloads. A remote URL source would
                                    // be fetched by gpui itself and then switch to the
                                    // local file when the download lands, re-decoding from
                                    // scratch and leaving the cell blank for a few frames
                                    // (visible when scrolling), so until the file lands
                                    // the name stands in; the download refreshes the
                                    // window when it finishes.
                                    Some(url) => {
                                        let placeholder = |name: String| {
                                            div()
                                                .w_full()
                                                .px_0p5()
                                                .text_xs()
                                                .text_color(colors.muted_foreground)
                                                .truncate()
                                                .child(name)
                                                .into_any_element()
                                        };
                                        let source = crate::image_cache::image_source(url, cx);
                                        if let gpui_kit::ImageSource::Resource(resource) = source {
                                            let is_file = matches!(
                                                &resource,
                                                gpui_kit::Resource::Path(_)
                                                    | gpui_kit::Resource::Embedded(_)
                                            );
                                            if is_file {
                                                PanelImage { resource }.into_any_element()
                                            } else {
                                                placeholder(item.name.clone())
                                            }
                                        } else {
                                            placeholder(item.name.clone())
                                        }
                                    }
                                    None => {
                                        div().text_xl().child(item.text.clone()).into_any_element()
                                    }
                                })
                                .on_click(move |_, window, cx| on_pick(&text, window, cx))
                        },
                    )))
            }))
            .into_any_element()
    };

    let on_close = on_close.clone();
    v_flex()
        .id("emote-panel")
        .occlude()
        .w(px(340.0))
        .gap_1()
        .p_2()
        .bg(colors.popover)
        .text_color(colors.popover_foreground)
        .border_1()
        .border_color(colors.border)
        .rounded(px(8.0))
        .shadow_lg()
        .capture_any_mouse_down(|_, window, _| window.prevent_default())
        .on_mouse_down_out(move |event: &MouseDownEvent, window, cx| {
            // Clicks in the message box itself leave the panel up.
            if keep_open_bounds.contains(&event.position) {
                return;
            }
            on_close(window, cx);
        })
        .child(tabs)
        .children(tone_row)
        .child(Input::new(search_input).small().cleanable(true))
        .child(
            div()
                .id("emote-panel-scroll")
                .w_full()
                .h(px(280.0))
                .overflow_y_scroll()
                .track_scroll(scroll)
                .child(body),
        )
        .into_any_element()
}
