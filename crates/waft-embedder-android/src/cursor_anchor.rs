//! Where a field's caret and composing text are, as Android's `CursorAnchorInfo` tells a keyboard
//! that places its candidates beside them.
//!
//! The framework's rects are in the field's own coordinates, and its transform takes those to the
//! view's, both in logical pixels ([`TextInputHost`](waft_embedder::TextInputHost)). Android takes
//! the rects in coordinates of the editor's choosing with one matrix from them to the screen's
//! pixels. So the rects are told as they are, and the matrix carries the device pixel ratio; it
//! ends at the window's pixels, as only Java knows where the window is on the screen
//! (`WaftTextInput`).

use waft_embedder::{Matrix4, Rect, Size};

/// What the framework last told of where the field that takes text is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FieldGeometry {
    /// The field's size and its transform to the view, once told: nothing is placed without them.
    pub(crate) client: Option<(Size, Matrix4)>,
    pub(crate) caret: Option<Rect>,
    pub(crate) composing: Option<Rect>,
}

/// What a keyboard is told of a field: the left, top, right and bottom of its caret and of its
/// composing text, where they are in the field's sight, and the matrix that takes them to the
/// window's physical pixels, as `android.graphics.Matrix.setValues` takes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CursorAnchor {
    pub(crate) field_to_window: [f32; 9],
    pub(crate) caret: Option<[f32; 4]>,
    pub(crate) composing: Option<[f32; 4]>,
}

impl FieldGeometry {
    /// What a keyboard is told of the field in a view of `device_pixel_ratio`.
    pub(crate) fn cursor_anchor(&self, device_pixel_ratio: f64) -> Option<CursorAnchor> {
        let (size, transform) = self.client?;
        let in_sight = |rect: Option<Rect>| rect.and_then(|rect| bounds_in_sight(rect, size));
        Some(CursorAnchor {
            field_to_window: field_to_window(transform, device_pixel_ratio),
            caret: in_sight(self.caret),
            composing: in_sight(self.composing),
        })
    }
}

/// `transform`, which is column-major and takes logical pixels to logical pixels, as the row-major
/// 3×3 matrix that takes them to physical ones. The field is flat, so its z goes.
fn field_to_window(transform: Matrix4, device_pixel_ratio: f64) -> [f32; 9] {
    let m = transform.to_flutter_array();
    let ratio = device_pixel_ratio as f32;
    [
        m[0] * ratio,
        m[4] * ratio,
        m[12] * ratio,
        m[1] * ratio,
        m[5] * ratio,
        m[13] * ratio,
        m[3],
        m[7],
        m[15],
    ]
}

/// `rect`'s left, top, right and bottom, where it touches the field of `size`: a caret is as thin
/// as nothing and may stand at the very edge. The framework's rect for a place it does not know,
/// of size -1 by -1 at the origin, touches none.
fn bounds_in_sight(rect: Rect, size: Size) -> Option<[f32; 4]> {
    let touches = rect.left <= size.width()
        && rect.top <= size.height()
        && rect.right >= 0.0
        && rect.bottom >= 0.0;
    touches.then(|| [rect.left, rect.top, rect.right, rect.bottom].map(|edge| edge as f32))
}

#[cfg(test)]
mod tests {
    use waft_embedder::Offset;

    use super::*;

    const FIELD: Size = Size::new(200.0, 40.0);

    fn field_at(transform: Matrix4) -> FieldGeometry {
        FieldGeometry {
            client: Some((FIELD, transform)),
            ..FieldGeometry::default()
        }
    }

    /// Where Android's matrix takes a point, as `Matrix.mapPoints` does.
    fn mapped(matrix: [f32; 9], [x, y]: [f32; 2]) -> [f32; 2] {
        let row = |row: usize| matrix[row] * x + matrix[row + 1] * y + matrix[row + 2];
        [row(0) / row(6), row(3) / row(6)]
    }

    #[test]
    fn a_fields_logical_place_is_the_windows_physical_pixels() {
        let anchor = field_at(Matrix4::translation(30.0, 100.0))
            .cursor_anchor(2.5)
            .expect("the field's place is told");
        assert_eq!(mapped(anchor.field_to_window, [10.0, 4.0]), [100.0, 260.0]);
    }

    #[test]
    fn a_turned_field_keeps_its_turn() {
        let quarter_turn = Matrix4::from_flutter_array(&[
            0.0, 1.0, 0.0, 0.0, //
            -1.0, 0.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            50.0, 60.0, 0.0, 1.0,
        ]);
        let anchor = field_at(quarter_turn)
            .cursor_anchor(2.0)
            .expect("the field's place is told");
        assert_eq!(mapped(anchor.field_to_window, [10.0, 4.0]), [92.0, 140.0]);
    }

    #[test]
    fn the_rects_stay_in_the_fields_logical_pixels() {
        let geometry = FieldGeometry {
            caret: Some(Rect::from_ltwh(12.0, 8.0, 2.0, 20.0)),
            ..field_at(Matrix4::translation(30.0, 100.0))
        };
        let anchor = geometry
            .cursor_anchor(3.0)
            .expect("the field's place is told");
        assert_eq!(anchor.caret, Some([12.0, 8.0, 14.0, 28.0]));
    }

    #[test]
    fn nothing_is_told_before_the_field_has_a_place() {
        let geometry = FieldGeometry {
            caret: Some(Rect::from_ltwh(12.0, 8.0, 2.0, 20.0)),
            ..FieldGeometry::default()
        };
        assert_eq!(geometry.cursor_anchor(1.0), None);
    }

    #[test]
    fn a_caret_at_the_fields_edge_is_in_sight() {
        let caret = Rect::from_ltwh(FIELD.width(), 8.0, 2.0, 20.0);
        assert!(bounds_in_sight(caret, FIELD).is_some());
    }

    #[test]
    fn a_caret_scrolled_out_of_the_field_is_not_told() {
        let above = Rect::from_ltwh(12.0, -30.0, 2.0, 20.0);
        assert_eq!(bounds_in_sight(above, FIELD), None);
    }

    #[test]
    fn a_place_the_framework_does_not_know_is_not_told() {
        let unknown = Offset::ZERO & Size::new(-1.0, -1.0);
        assert_eq!(bounds_in_sight(unknown, FIELD), None);
    }
}
