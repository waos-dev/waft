//! Whether a view composited by the system draws a frame, and how long it keeps what it draws with.
//!
//! A frame that paints nothing besides its composition layers is left undrawn where the compositor
//! shows them alone as it would through a picture, as on macOS (`waft-embedder-winit`'s
//! `rasterizer.rs`): the system places them over the window's own surface, which is filled with the
//! view's clear colour, and no buffer lies above them, for the display to blend and the view to
//! hold. Android's surface controls do less than Core Animation's layers, so not every such frame
//! is: one with a layer whose opacity, shape or edge only a picture shows is drawn
//! (`layer_geometry::fills_its_room`).
//!
//! The renderer is made at the first drawn frame, so a view that never draws has none, and is kept
//! through a grace period of undrawn frames, since making one again takes longer than a frame:
//! controls shown over a video come and go.
//!
//! The invariant a later editor must keep: a frame left undrawn looks the same as if it had been
//! drawn.

use std::time::{Duration, Instant};

use waft_embedder::Slices;

use crate::layer_geometry;

/// How long a view that draws nothing keeps its renderer.
const GRACE_PERIOD: Duration = Duration::from_secs(5);

/// How a frame reaches the window, decided by what it paints and how it places its composition
/// layers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FrameDrawing {
    /// Drawn: its slices, with room made at each composition layer.
    Drawn,
    /// Not drawn: the compositor places the frame's composition layers over the window's own
    /// surface, with no buffer above them.
    Undrawn,
}

impl FrameDrawing {
    /// How the frame of `slices` reaches a view `size` pixels large, whose composition layers are
    /// laid out at `pixel_ratio`.
    pub(crate) fn of(slices: &Slices, size: [u32; 2], pixel_ratio: f64) -> FrameDrawing {
        let layers_show_alone = || {
            slices
                .composition_layers()
                .all(|(_, placement)| layer_geometry::fills_its_room(placement, pixel_ratio, size))
        };
        if slices.paints() || !layers_show_alone() {
            FrameDrawing::Drawn
        } else {
            FrameDrawing::Undrawn
        }
    }
}

/// A view's renderer, made at its first drawn frame and dropped once its frames have been left
/// undrawn for the grace period.
pub(crate) struct LazyRenderer<R> {
    renderer: Option<R>,
    /// When the grace period ends; `None` while there is no renderer, or the last frame was drawn.
    expiry: Option<Instant>,
}

impl<R> LazyRenderer<R> {
    /// No renderer yet.
    pub(crate) fn new() -> LazyRenderer<R> {
        LazyRenderer {
            renderer: None,
            expiry: None,
        }
    }

    /// The renderer, for a frame that is drawn, made by `make` where there is none.
    pub(crate) fn get_or_make(&mut self, make: impl FnOnce() -> R) -> &mut R {
        self.expiry = None;
        self.renderer.get_or_insert_with(make)
    }

    /// A frame was left undrawn at `now`: the grace period starts, unless it runs already.
    pub(crate) fn frame_left_undrawn(&mut self, now: Instant) {
        if self.renderer.is_some() {
            self.expiry.get_or_insert(now + GRACE_PERIOD);
        }
    }

    /// When the host's loop is to drop the renderer; `None` while there is none to drop.
    pub(crate) fn expiry(&self) -> Option<Instant> {
        self.expiry
    }

    /// Drops the renderer whose grace period has ended by `now`, and answers whether it did.
    pub(crate) fn drop_expired(&mut self, now: Instant) -> bool {
        if self.expiry.is_none_or(|at| at > now) {
            return false;
        }
        *self = LazyRenderer::new();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;

    use waft_embedder::{
        BlendMode, Canvas, Clip, ImageFilter, Offset, Paint, RRect, Radius, Rect, SceneBuilder,
        slices,
    };

    use super::*;

    const VIEW: [u32; 2] = [1080, 2400];
    const WHOLE_VIEW: Rect = Rect {
        left: 0.0,
        top: 0.0,
        right: 1080.0,
        bottom: 2400.0,
    };

    /// How a frame of what `build` adds reaches the view.
    fn drawing_of(build: impl FnOnce(&mut SceneBuilder)) -> FrameDrawing {
        let mut builder = SceneBuilder::new();
        build(&mut builder);
        FrameDrawing::of(&slices(&builder.build(), |_| None), VIEW, 1.0)
    }

    fn add_layer(builder: &mut SceneBuilder) {
        builder.add_embedded_layer(waft_embedder::test_support::idle_layer(), WHOLE_VIEW);
    }

    fn add_square(builder: &mut SceneBuilder) {
        let mut canvas = Canvas::new();
        canvas.draw_rect(Rect::from_ltwh(0.0, 0.0, 10.0, 10.0), &Paint::default());
        builder.add_picture(Offset::ZERO, &Arc::new(canvas.build()), false, false);
    }

    #[test]
    fn a_frame_that_paints_is_drawn() {
        let drawing = drawing_of(|builder| {
            add_layer(builder);
            add_square(builder);
        });
        assert_eq!(drawing, FrameDrawing::Drawn);
    }

    #[test]
    fn a_frame_of_composition_layers_alone_is_left_undrawn() {
        assert_eq!(drawing_of(add_layer), FrameDrawing::Undrawn);
    }

    #[test]
    fn a_frame_of_nothing_is_left_undrawn() {
        assert_eq!(drawing_of(|_| {}), FrameDrawing::Undrawn);
    }

    #[test]
    fn a_frame_whose_layer_is_clipped_to_a_rectangle_is_left_undrawn() {
        let drawing = drawing_of(|builder| {
            builder.push_clip_rect(Rect::from_ltwh(0.0, 0.0, 500.0, 500.0), Clip::AntiAlias);
            add_layer(builder);
            builder.pop();
        });
        assert_eq!(drawing, FrameDrawing::Undrawn);
    }

    #[test]
    fn a_frame_whose_layer_is_clipped_to_a_rounded_rectangle_is_drawn() {
        let drawing = drawing_of(|builder| {
            let card = RRect::from_rect_and_radius(WHOLE_VIEW, Radius::circular(8.0));
            builder.push_clip_rrect(card, Clip::AntiAlias);
            add_layer(builder);
            builder.pop();
        });
        assert_eq!(drawing, FrameDrawing::Drawn);
    }

    #[test]
    fn a_frame_whose_layer_is_faded_is_drawn() {
        let drawing = drawing_of(|builder| {
            builder.push_opacity(128, Offset::ZERO);
            add_layer(builder);
            builder.pop();
        });
        assert_eq!(drawing, FrameDrawing::Drawn);
    }

    #[test]
    fn a_frame_with_a_backdrop_filter_is_drawn() {
        let drawing = drawing_of(|builder| {
            builder.push_backdrop_filter(&ImageFilter::blur(2.0, 2.0), BlendMode::SrcOver, None);
            add_layer(builder);
            builder.pop();
        });
        assert_eq!(drawing, FrameDrawing::Drawn);
    }

    #[test]
    fn a_view_that_never_draws_has_no_renderer_to_drop() {
        let start = Instant::now();
        let mut lazy = LazyRenderer::<()>::new();
        lazy.frame_left_undrawn(start);
        assert_eq!(lazy.expiry(), None);
        assert!(!lazy.drop_expired(start + GRACE_PERIOD));
    }

    #[test]
    fn a_frame_drawn_within_the_grace_period_is_drawn_with_the_same_renderer() {
        let start = Instant::now();
        let mut lazy = LazyRenderer::new();
        assert_eq!(*lazy.get_or_make(|| 1), 1);
        lazy.frame_left_undrawn(start);
        assert_eq!(*lazy.get_or_make(|| 2), 1);
        assert!(!lazy.drop_expired(start + GRACE_PERIOD), "it draws again");
    }

    #[test]
    fn the_grace_period_runs_from_the_first_frame_left_undrawn() {
        let start = Instant::now();
        let mut lazy = LazyRenderer::new();
        lazy.get_or_make(|| ());
        lazy.frame_left_undrawn(start);
        lazy.frame_left_undrawn(start + GRACE_PERIOD / 2);
        assert_eq!(lazy.expiry(), Some(start + GRACE_PERIOD));
        assert!(!lazy.drop_expired(start + GRACE_PERIOD / 2));
        assert!(lazy.drop_expired(start + GRACE_PERIOD));
    }

    #[test]
    fn a_frame_drawn_after_the_grace_period_makes_a_renderer_again() {
        let made = Cell::new(0);
        let make = || made.set(made.get() + 1);
        let start = Instant::now();
        let mut lazy = LazyRenderer::new();
        lazy.get_or_make(make);
        lazy.frame_left_undrawn(start);
        lazy.drop_expired(start + GRACE_PERIOD);
        assert_eq!(lazy.expiry(), None, "nothing left to drop");
        lazy.get_or_make(make);
        assert_eq!(made.get(), 2);
    }
}
