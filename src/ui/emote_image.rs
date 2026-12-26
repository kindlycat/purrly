//! An emote or emoji image drawn outside the chat lines: in the emote panel,
//! the message box and the autocomplete list.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;

use super::chatline::{self, EmoteLayer};
use crate::images::decoded;

/// Who draws the frames of an [`EmoteImage`].
#[derive(Clone, Copy)]
pub enum Animate {
    /// The layer above the cached view it is in.
    Layer(EmoteLayer),
    /// The image itself, notifying this view (not a cached one, which would
    /// be drawn anew for every frame) when the next one is due.
    View(EntityId),
}

/// How the list an [`EmoteImage`] is in scrolls, which decides what is loaded.
#[derive(Clone, Copy, PartialEq)]
pub enum Scrolling {
    /// It rests: everything in view, in the emote panel the openings first.
    No,
    /// The openings of animations, and the rest of them one after another.
    Slow,
    /// Only the openings, for the time an image stays in view.
    Fast(Duration),
}

/// An image fitted into a box of a fixed size, animated on the same clock and
/// under the same settings as the emotes in chat, and sharing their decoded
/// copy. `gpui::img` would redraw its view on every display frame.
pub struct EmoteImage {
    source: ImageSource,
    size: Size<Pixels>,
    animate: Animate,
    on_top: bool,
    scrolling: Scrolling,
}

impl EmoteImage {
    pub fn new(source: ImageSource, size: Size<Pixels>, animate: Animate) -> Self {
        Self {
            source,
            size,
            animate,
            on_top: false,
            scrolling: Scrolling::No,
        }
    }

    pub fn scrolling(mut self, scrolling: Scrolling) -> Self {
        self.scrolling = scrolling;
        self
    }

    /// Lets the layer draw the image even when it is a still one: it lies over
    /// another emote, which may be animated.
    pub fn on_top(mut self) -> Self {
        self.on_top = true;
        self
    }
}

impl Element for EmoteImage {
    type RequestLayoutState = ();
    type PrepaintState = Option<Arc<RenderImage>>;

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
    ) -> (LayoutId, ()) {
        let style = Style {
            size: size(self.size.width.into(), self.size.height.into()),
            flex_shrink: 0.0,
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Any other source is an image that is still being downloaded.
        let ImageSource::Resource(resource) = &self.source else {
            return None;
        };
        if !matches!(self.animate, Animate::Layer(EmoteLayer::Panel)) {
            return decoded::use_padded(resource, window, cx);
        }
        let (length, loads) = match self.scrolling {
            Scrolling::No => (decoded::OPENING, usize::MAX),
            Scrolling::Slow => (decoded::OPENING, decoded::SCROLLING_LOADS),
            Scrolling::Fast(in_view) => (in_view, 0),
        };
        decoded::in_panel(|| decoded::use_opening_first(resource, length, loads, window, cx))
            .or_else(|| decoded::first_frame(resource))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        data: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(data) = data.take() else {
            return;
        };
        // An effect that moves it also draws around its box.
        let bounds = match &self.source {
            ImageSource::Resource(resource) => {
                crate::images::effects::drawn_bounds(resource, bounds)
            }
            _ => bounds,
        };
        if !bounds.intersects(&window.content_mask().bounds) {
            return;
        }
        let animated = data.frame_count() > 1;
        let (frame, until): (usize, Option<Duration>) = match self.animate {
            Animate::Layer(layer) if animated || self.on_top => {
                chatline::register_emote(layer, bounds, data, window);
                return;
            }
            Animate::View(_)
                if animated
                    && crate::config::animate_emotes(window.is_window_active())
                    && !cx.reduce_motion() =>
            {
                chatline::animation_frame(&data, chatline::animation_epoch().elapsed())
            }
            _ => (0, None),
        };
        chatline::paint_atom(bounds, Pixels::ZERO, &data, frame, window);
        chatline::release_old_frames(&data, window);
        if let (Some(until), Animate::View(view)) = (until, self.animate) {
            chatline::schedule_animation_notify(Instant::now() + until, view, cx);
        }
    }
}
