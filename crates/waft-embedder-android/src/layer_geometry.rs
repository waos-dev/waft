//! Where one placement puts a composition layer's container surface control in its parent's:
//! moved, scaled and cropped, which is all a surface control is placed by; and where a buffer lies
//! in its layer: a producer's filling it from its origin, and a system's frame turned, shown whole
//! within the layer's box and centred in it.
//!
//! The NDK places a surface control by an integer position, one scale and an axis-aligned crop in
//! its own pixels (API 31), and has no arbitrary matrix and no rounded or path clip, so a layer is
//! placed as `Placement`'s summaries say for "a compositor that only moves and clips rectangles":
//! its box under every transform above it, the scale of those transforms, and what of the box the
//! bounds of every clip above it leave. The opacity above a layer is not the surface control's: the
//! room the scene makes for it is cleared by that opacity, and the layer shows whole through it,
//! so a layer nothing lets show is hidden and any other is shown.
//!
//! What a surface control cannot do is the picture's to hide, above the layer: the part of it past
//! the room made for it. Where there is no such part ([`fills_its_room`]) the layer looks the same
//! with no picture above it, and a frame of such layers alone is left undrawn (`view_drawing`).
//!
//! The invariants a later editor must keep: `fills_its_room` answers for exactly what [`of`] does
//! to a layer, so a change to one is a change to both; and a container's own pixels are its buffer's, `pixel_ratio`
//! of them to one of the layer's units, as a producer draws its buffers at the view's device pixel
//! ratio, and its children are placed in them; the parent's pixels are the view's for a layer a
//! scene places and the parent's buffer's for a child.

use waft_embedder::{Matrix4, Mutator, Placement};

use crate::buffer_transform::BufferTransform;

/// How far an edge may lie from a whole pixel and still count as aligned with it, in parent
/// pixels: past `f32` transform rounding on large screens, and too small to visibly blend.
const EDGE_TOLERANCE: f64 = 1.0 / 64.0;

/// Small local-pixel rounding noise absorbed before conservative `floor`/`ceil`, so exact screen
/// multiples like `1080.0 / 2.625 * 2.625` do not spill by one pixel without shifting real
/// fractional clips or ever inverting small crops.
const SNAP_TOLERANCE: f64 = 1e-3;

/// Tolerance for checking zero 3D/perspective/off-axis entries in floating-point `Matrix4` values
/// (e.g. `cos(FRAC_PI_2)` is about `-4.37e-8` in `f32`).
const TRANSFORM_TOLERANCE: f64 = 1e-5;

/// Where a surface control lies in its parent: its own pixels in `crop`, scaled by `scale` about
/// its origin, the origin at `position`, in the parent's pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Geometry {
    pub(crate) position: [i32; 2],
    pub(crate) scale: f32,
    /// `[left, top, right, bottom]`, in the surface control's own pixels.
    pub(crate) crop: [i32; 4],
}

impl Geometry {
    /// `[left, top, right, bottom]` of what shows, in the parent's pixels.
    fn edges(&self) -> [f64; 4] {
        let [x, y] = self.position.map(f64::from);
        let [left, top, right, bottom] = self
            .crop
            .map(|side| f64::from(side) * f64::from(self.scale));
        [x + left, y + top, x + right, y + bottom]
    }
}

/// Where `placement` puts a layer whose buffers are drawn `pixel_ratio` pixels to its unit, in its
/// parent's pixels, cropped to every pixel it shows a part of; `None` for a layer nothing lets
/// show: shrunk to nothing, clipped away or at no opacity.
pub(crate) fn of(placement: &Placement, pixel_ratio: f64) -> Option<Geometry> {
    let scale = placement.scale() / pixel_ratio;
    let visible = placement.visible_bounds();
    if placement.opacity() <= 0.0 || !(scale.is_finite() && scale > 0.0) || visible.is_empty() {
        return None;
    }
    let bounds = placement.bounds();
    let position = [bounds.left.round(), bounds.top.round()];
    let local = |parent: f64, origin: f64| (parent - origin) / scale;
    let snap = |value: f64| {
        let rounded = value.round();
        if (value - rounded).abs() <= SNAP_TOLERANCE {
            rounded
        } else {
            value
        }
    };
    let crop = [
        snap(local(visible.left, position[0])).floor() as i32,
        snap(local(visible.top, position[1])).floor() as i32,
        snap(local(visible.right, position[0])).ceil() as i32,
        snap(local(visible.bottom, position[1])).ceil() as i32,
    ];
    if crop[0] >= crop[2] || crop[1] >= crop[3] {
        return None;
    }
    Some(Geometry {
        position: position.map(|side| side as i32),
        scale: scale as f32,
        crop,
    })
}

/// Whether the surface control placed as [`of`] says shows, in a view `view_size` pixels large, all
/// that the room a picture makes for the layer (`Slices::picture_with_room`) shows of it and
/// nothing past it, so that the layer looks the same with no picture above it. It does not for a
/// layer part of whose opacity, shape or edge is the picture's: one that shows through a picture
/// kept in part, turned off the axes, cut by a corner or a path, or ending within a pixel.
pub(crate) fn fills_its_room(placement: &Placement, pixel_ratio: f64, view_size: [u32; 2]) -> bool {
    let room = placement.visible_bounds();
    let Some(geometry) = of(placement, pixel_ratio) else {
        // Safe to leave undrawn only when nothing was visible in the first place; if a non-empty
        // sliver collapsed to an empty crop, keep the picture to mask it accurately.
        return placement.opacity() <= 0.0 || room.is_empty();
    };
    let room_edges = [room.left, room.top, room.right, room.bottom];
    placement.opacity() == 1.0
        && keeps_axis_aligned_rectangles(&placement.mutators)
        && geometry
            .edges()
            .into_iter()
            .zip(room_edges)
            .zip(view_size.into_iter().cycle())
            .all(|((shown, room), side)| same_whole_edge(shown, room, f64::from(side)))
}

/// Whether every transform and clip in `mutators` preserves axis-aligned 2D rectangles without
/// introducing 3D Z-coupling, perspective, shear, or off-axis rotation at any clip or at the leaf.
fn keeps_axis_aligned_rectangles(mutators: &[Mutator]) -> bool {
    // Accumulated 2D linear part `[m00, m10, m01, m11]` (column-major).
    let mut acc = [1.0_f64, 0.0, 0.0, 1.0];
    for mutator in mutators {
        match mutator {
            Mutator::Transform(matrix) => {
                let Some(linear) = pure_2d_linear(matrix) else {
                    return false;
                };
                acc = mul_2x2(acc, linear);
                if !is_axis_aligned_2x2(acc) {
                    return false;
                }
            }
            Mutator::ClipRRect(rrect) => {
                if !rrect.is_rect() {
                    return false;
                }
            }
            Mutator::ClipPath(_) => return false,
            Mutator::ClipRect(_) | Mutator::Opacity(_) => {}
        }
    }
    true
}

/// Extracts the 2D linear part of `matrix` if it has no perspective and no X/Y↔Z coupling (which
/// could otherwise distort corners at large coordinates or compose into a 2D shear).
fn pure_2d_linear(matrix: &Matrix4) -> Option<[f64; 4]> {
    let m = matrix.to_flutter_array();
    let no_3d_or_perspective = [m[2], m[3], m[6], m[7], m[8], m[9], m[11]]
        .into_iter()
        .all(|v| v == 0.0)
        && m[15] == 1.0;
    if !no_3d_or_perspective {
        return None;
    }
    Some([m[0], m[1], m[4], m[5]].map(f64::from))
}

fn mul_2x2(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
    ]
}

fn is_axis_aligned_2x2(m: [f64; 4]) -> bool {
    let scale = m.into_iter().map(f64::abs).fold(1.0_f64, f64::max);
    let tol = TRANSFORM_TOLERANCE * scale;
    let along = m[1].abs() <= tol && m[2].abs() <= tol;
    let across = m[0].abs() <= tol && m[3].abs() <= tol;
    along || across
}

/// Whether the edges `shown` and `room`, as far as they lie in a view `side` pixels long, are the
/// same one, between two pixels.
fn same_whole_edge(shown: f64, room: f64, side: f64) -> bool {
    let [shown, room] = [shown, room].map(|edge| edge.clamp(0.0, side));
    (shown - room).abs() <= EDGE_TOLERANCE && (room - room.round()).abs() <= EDGE_TOLERANCE
}

/// The box `placement` gives a layer whose buffers are drawn `pixel_ratio` pixels to its unit, in
/// the layer's own pixels.
pub(crate) fn box_size(placement: &Placement, pixel_ratio: f64) -> [f64; 2] {
    [
        placement.rect.width() * pixel_ratio,
        placement.rect.height() * pixel_ratio,
    ]
}

/// Where a producer's buffer `size` pixels large lies in its layer: at its origin, unscaled, all of
/// it.
pub(crate) fn unfitted(size: [u32; 2]) -> Geometry {
    Geometry {
        position: [0, 0],
        scale: 1.0,
        crop: [0, 0, size[0] as i32, size[1] as i32],
    }
}

/// Where a system's frame `size` pixels large, turned by `transform`, lies in a layer whose box is
/// `box_size` of its pixels: all of it, as large as the box holds, centred.
pub(crate) fn fitted(size: [u32; 2], transform: BufferTransform, box_size: [f64; 2]) -> Geometry {
    let [width, height] = if transform.swaps_sides() {
        [size[1], size[0]]
    } else {
        size
    };
    let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let scale = (box_size[0] / width).min(box_size[1] / height);
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    Geometry {
        position: [
            ((box_size[0] - width * scale) / 2.0).round() as i32,
            ((box_size[1] - height * scale) / 2.0).round() as i32,
        ],
        scale: scale as f32,
        crop: [0, 0, width as i32, height as i32],
    }
}

/// Where a layer that fills a window `size` pixels large lies in it: at its origin, unscaled,
/// cropped to the window.
pub(crate) fn filling(size: [u32; 2]) -> Geometry {
    Geometry {
        position: [0, 0],
        scale: 1.0,
        crop: [0, 0, size[0] as i32, size[1] as i32],
    }
}

#[cfg(test)]
mod tests {
    use waft_embedder::{Path, PathBuilder, RRect, Radius, Rect};

    use super::*;

    /// A video 320 by 180 logical pixels at (20, 40) in a view of 2.5 pixels to the logical pixel:
    /// its buffer, drawn at 2.5, shows unscaled where the view's pixels put it.
    #[test]
    fn a_layer_drawn_at_the_views_ratio_shows_unscaled_where_its_box_lies() {
        let placement = Placement {
            rect: Rect::from_ltwh(20.0, 40.0, 320.0, 180.0),
            mutators: vec![Mutator::Transform(Matrix4::scale(2.5, 2.5))],
        };
        let geometry = of(&placement, 2.5).expect("it shows");
        assert_eq!(geometry.position, [50, 100]);
        assert_eq!(geometry.scale, 1.0);
        assert_eq!(geometry.crop, [0, 0, 800, 450]);
    }

    /// A card at half its size, a square of it clipped in the middle: the crop is the square in
    /// the layer's own pixels, twice its size in the view's.
    #[test]
    fn a_clip_crops_the_layer_in_its_own_pixels() {
        let placement = Placement {
            rect: Rect::from_ltwh(0.0, 0.0, 400.0, 400.0),
            mutators: vec![
                Mutator::Transform(Matrix4::scale(2.0, 2.0)),
                Mutator::ClipRect(Rect::from_ltwh(50.0, 50.0, 100.0, 100.0)),
                Mutator::Transform(Matrix4::scale(0.5, 0.5)),
            ],
        };
        let geometry = of(&placement, 2.0).expect("it shows");
        assert_eq!(geometry.position, [0, 0]);
        assert_eq!(geometry.scale, 0.5);
        assert_eq!(geometry.crop, [200, 200, 600, 600]);
    }

    #[test]
    fn a_layer_nothing_lets_show_is_not_placed() {
        let faded = Placement {
            rect: Rect::from_ltwh(0.0, 0.0, 10.0, 10.0),
            mutators: vec![Mutator::Opacity(0)],
        };
        assert_eq!(of(&faded, 1.0), None);
        let clipped_away = Placement {
            rect: Rect::from_ltwh(200.0, 0.0, 10.0, 10.0),
            mutators: vec![Mutator::ClipRect(Rect::from_ltwh(0.0, 0.0, 100.0, 100.0))],
        };
        assert_eq!(of(&clipped_away, 1.0), None);
        let shrunk = Placement {
            rect: Rect::from_ltwh(0.0, 0.0, 10.0, 10.0),
            mutators: vec![Mutator::Transform(Matrix4::scale(0.0, 0.0))],
        };
        assert_eq!(of(&shrunk, 1.0), None);
    }

    /// The root's scale of 2.625 takes a screen's logical size back to its pixels only within the
    /// rounding of an `f32`.
    #[test]
    fn a_layer_over_the_whole_view_is_cropped_to_its_pixels_and_fills_its_room() {
        let placement = placed(
            Rect::from_ltwh(0.0, 0.0, 1080.0 / 2.625, 2400.0 / 2.625),
            2.625,
            [],
        );
        assert_eq!(of(&placement, 2.625), Some(filling(VIEW)));
        assert!(fills_its_room(&placement, 2.625, VIEW));
    }

    #[test]
    fn a_layer_moved_scaled_and_clipped_at_whole_pixels_fills_its_room() {
        let placement = placed(
            Rect::from_ltwh(10.0, 20.0, 100.0, 80.0),
            2.0,
            [
                Mutator::ClipRect(Rect::from_ltwh(10.0, 20.0, 50.0, 40.0)),
                Mutator::ClipRRect(RRect::from_rect_and_radius(
                    Rect::from_ltwh(0.0, 0.0, 300.0, 300.0),
                    Radius::ZERO,
                )),
                Mutator::Opacity(255),
            ],
        );
        assert!(fills_its_room(&placement, 2.0, VIEW));
    }

    /// A video that covers the view, past its sides: only the edges in the view are looked at.
    #[test]
    fn a_layer_that_ends_within_a_pixel_outside_the_view_fills_its_room() {
        let placement = placed(Rect::from_ltwh(-50.3, 0.0, 1180.6, 2400.0), 1.0, []);
        assert!(fills_its_room(&placement, 1.0, VIEW));
    }

    #[test]
    fn a_layer_that_ends_within_a_pixel_of_the_view_does_not_fill_its_room() {
        let placement = placed(Rect::from_ltwh(0.0, 0.0, 100.5, 100.0), 1.0, []);
        assert!(!fills_its_room(&placement, 1.0, VIEW));
    }

    /// Drawn at one pixel to the unit and shown at three: a clip at 10 pixels cuts through the
    /// layer's fourth pixel, which the crop keeps whole.
    #[test]
    fn a_clip_through_a_pixel_of_an_enlarged_layer_does_not_leave_it_filling_its_room() {
        let placement = placed(
            Rect::from_ltwh(0.0, 0.0, 100.0, 100.0),
            3.0,
            [Mutator::ClipRect(Rect::from_ltwh(
                0.0,
                0.0,
                10.0 / 3.0,
                100.0,
            ))],
        );
        assert!(!fills_its_room(&placement, 1.0, VIEW));
    }

    #[test]
    fn a_layer_whose_opacity_or_shape_is_the_pictures_does_not_fill_its_room() {
        let square = Rect::from_ltwh(0.0, 0.0, 100.0, 100.0);
        let mut path = PathBuilder::new();
        path.rrect(square.into(), 4.0);
        let the_pictures = [
            Mutator::Opacity(128),
            Mutator::ClipRRect(RRect::from_rect_and_radius(square, Radius::circular(8.0))),
            Mutator::ClipPath(Path::new(path.build())),
            Mutator::Transform(Matrix4::rotation(std::f32::consts::FRAC_PI_4)),
        ];
        for mutator in the_pictures {
            let placement = placed(square, 1.0, [mutator]);
            assert!(!fills_its_room(&placement, 1.0, VIEW), "{placement:?}");
        }
    }

    #[test]
    fn a_layer_nothing_lets_show_has_no_room_to_fill() {
        let faded = placed(
            Rect::from_ltwh(0.0, 0.0, 10.5, 10.0),
            1.0,
            [Mutator::Opacity(0)],
        );
        assert!(fills_its_room(&faded, 1.0, VIEW));
    }

    #[test]
    fn tiny_scale_never_produces_an_inverted_crop() {
        let placement = Placement {
            rect: Rect::from_ltwh(0.0, 0.0, 1.0, 1.0),
            mutators: vec![Mutator::Transform(Matrix4::scale(1.0 / 256.0, 1.0 / 256.0))],
        };
        let geometry = of(&placement, 1.0).expect("1x1 layer stays valid");
        assert!(geometry.crop[0] < geometry.crop[2]);
        assert!(geometry.crop[1] < geometry.crop[3]);
    }

    #[test]
    fn sliver_clips_never_produce_empty_crops_or_skip_drawing() {
        for width in [0.01_f64, 0.0001_f64] {
            let placement = placed(
                Rect::from_ltwh(0.0, 0.0, 100.0, 100.0),
                1.0,
                [Mutator::ClipRect(Rect::from_ltwh(0.0, 0.0, width, 100.0))],
            );
            if let Some(geometry) = of(&placement, 1.0) {
                assert!(geometry.crop[0] < geometry.crop[2], "width={width}");
                assert!(geometry.crop[1] < geometry.crop[3], "width={width}");
            }
            assert!(!fills_its_room(&placement, 1.0, VIEW), "width={width}");
        }
    }

    #[test]
    fn composed_3d_shear_is_rejected_while_quarter_turn_is_accepted() {
        let mut outer = [
            1.0_f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        outer[8] = 1.0; // x' = x + z
        let mut inner = [
            1.0_f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        inner[6] = 1.0; // z' = y => composed x'' = x + y (shear)
        let sheared = placed(
            Rect::from_ltwh(0.0, 0.0, 100.0, 100.0),
            1.0,
            [
                Mutator::Transform(Matrix4::from_flutter_array(&outer)),
                Mutator::Transform(Matrix4::from_flutter_array(&inner)),
            ],
        );
        assert!(!fills_its_room(&sheared, 1.0, VIEW));

        let turned = placed(
            Rect::from_ltwh(0.0, 0.0, 100.0, 100.0),
            1.0,
            [Mutator::Transform(Matrix4::rotation(
                std::f32::consts::FRAC_PI_2,
            ))],
        );
        assert!(fills_its_room(&turned, 1.0, VIEW));

        let mut perspective = [
            1.0_f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        perspective[3] = 1.0 / 124_000.0;
        let foreshortened = placed(
            Rect::from_ltwh(0.0, 0.0, 1000.0, 1000.0),
            1.0,
            [Mutator::Transform(Matrix4::from_flutter_array(
                &perspective,
            ))],
        );
        assert!(!fills_its_room(&foreshortened, 1.0, VIEW));
    }

    const VIEW: [u32; 2] = [1080, 2400];

    /// `rect` in a view of `pixel_ratio` pixels to the logical pixel, under `mutators`.
    fn placed(
        rect: Rect,
        pixel_ratio: f32,
        mutators: impl IntoIterator<Item = Mutator>,
    ) -> Placement {
        let root = Mutator::Transform(Matrix4::scale(pixel_ratio, pixel_ratio));
        Placement {
            rect,
            mutators: std::iter::once(root).chain(mutators).collect(),
        }
    }

    /// A camera's 640 by 480 frame turned a quarter, in a box 300 by 600: 480 by 640 upright,
    /// scaled to the box's width, centred down it.
    #[test]
    fn a_turned_frame_is_shown_whole_and_centred_in_the_box() {
        let geometry = fitted(
            [640, 480],
            BufferTransform::turned(90, false),
            [300.0, 600.0],
        );
        assert_eq!(geometry.scale, 0.625);
        assert_eq!(geometry.position, [0, 100]);
        assert_eq!(geometry.crop, [0, 0, 480, 640]);
        let unturned = fitted([640, 480], BufferTransform::IDENTITY, [640.0, 960.0]);
        assert_eq!(unturned.scale, 1.0);
        assert_eq!(unturned.position, [0, 240]);
    }

    #[test]
    fn a_placements_box_is_its_rect_in_the_layers_pixels() {
        let placement = Placement {
            rect: Rect::from_ltwh(20.0, 40.0, 320.0, 180.0),
            mutators: vec![Mutator::Transform(Matrix4::scale(2.5, 2.5))],
        };
        assert_eq!(box_size(&placement, 2.5), [800.0, 450.0]);
    }

    #[test]
    fn a_producers_buffer_shows_whole_and_unscaled_from_its_layers_origin() {
        assert_eq!(
            unfitted([800, 450]),
            Geometry {
                position: [0, 0],
                scale: 1.0,
                crop: [0, 0, 800, 450],
            }
        );
    }

    #[test]
    fn a_layer_that_fills_a_window_is_cropped_to_it() {
        assert_eq!(
            filling([1080, 2400]),
            Geometry {
                position: [0, 0],
                scale: 1.0,
                crop: [0, 0, 1080, 2400],
            }
        );
    }
}
