//! What a surface control was last told of itself, so that a transaction says only what changes.
//! SurfaceFlinger takes a transaction that sets a buffer and nothing of its surface's place in the
//! tree as a plain buffer update, which it may latch before the buffer's fence signals; one that
//! names the surface's z order, whatever the value, never is one
//! (`RequestedLayerState::isSimpleBufferUpdate`). A producer's present is one such update after its
//! first, as long as nothing around it moves.
//!
//! The invariant: a surface control keeps every property until a transaction changes it, so the
//! record lives and dies with its surface control: a new one starts from none said.

use crate::buffer_transform::BufferTransform;
use crate::layer_geometry::Geometry;

/// The properties a transaction sets on a surface control, each `None` where it says nothing of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SurfaceProperties {
    /// Its order among its siblings, the higher above.
    pub(crate) z_order: Option<i32>,
    pub(crate) visible: Option<bool>,
    /// Whether its buffer covers what lies beneath it.
    pub(crate) opaque: Option<bool>,
    /// How its buffer is turned before it is placed.
    pub(crate) transform: Option<BufferTransform>,
    pub(crate) geometry: Option<Geometry>,
}

impl SurfaceProperties {
    /// The part of `wanted` that differs from what was said before, which is said from now on.
    pub(crate) fn changed_to(&mut self, wanted: SurfaceProperties) -> SurfaceProperties {
        SurfaceProperties {
            z_order: change(&mut self.z_order, wanted.z_order),
            visible: change(&mut self.visible, wanted.visible),
            opaque: change(&mut self.opaque, wanted.opaque),
            transform: change(&mut self.transform, wanted.transform),
            geometry: change(&mut self.geometry, wanted.geometry),
        }
    }
}

/// `wanted` where it says something `said` does not, which `said` holds from now on.
fn change<T: Copy + PartialEq>(said: &mut Option<T>, wanted: Option<T>) -> Option<T> {
    let changed = wanted.filter(|wanted| *said != Some(*wanted));
    *said = changed.or(*said);
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer_geometry;

    const NOTHING: SurfaceProperties = SurfaceProperties {
        z_order: None,
        visible: None,
        opaque: None,
        transform: None,
        geometry: None,
    };

    /// What a present says of a buffer `size` pixels large above two children.
    fn a_buffer_of(size: [u32; 2]) -> SurfaceProperties {
        SurfaceProperties {
            z_order: Some(2),
            visible: Some(true),
            opaque: Some(false),
            transform: Some(BufferTransform::IDENTITY),
            geometry: Some(layer_geometry::unfitted(size)),
        }
    }

    #[test]
    fn a_new_surface_control_is_told_everything() {
        let mut said = SurfaceProperties::default();
        assert_eq!(
            said.changed_to(a_buffer_of([800, 450])),
            a_buffer_of([800, 450])
        );
    }

    #[test]
    fn a_present_like_the_one_before_it_says_nothing_but_its_buffer() {
        let mut said = SurfaceProperties::default();
        said.changed_to(a_buffer_of([800, 450]));
        assert_eq!(said.changed_to(a_buffer_of([800, 450])), NOTHING);
    }

    #[test]
    fn only_the_property_that_changes_is_said() {
        let mut said = SurfaceProperties::default();
        said.changed_to(a_buffer_of([800, 450]));

        let resized = said.changed_to(a_buffer_of([640, 360]));
        assert_eq!(
            resized,
            SurfaceProperties {
                geometry: Some(layer_geometry::unfitted([640, 360])),
                ..NOTHING
            }
        );

        let without_children = SurfaceProperties {
            z_order: Some(0),
            opaque: Some(true),
            ..a_buffer_of([640, 360])
        };
        assert_eq!(
            said.changed_to(without_children),
            SurfaceProperties {
                z_order: Some(0),
                opaque: Some(true),
                ..NOTHING
            }
        );
    }

    #[test]
    fn a_property_left_unsaid_keeps_what_was_said_of_it() {
        let mut said = SurfaceProperties::default();
        said.changed_to(a_buffer_of([800, 450]));
        let hidden = SurfaceProperties {
            visible: Some(false),
            ..NOTHING
        };
        assert_eq!(said.changed_to(hidden), hidden);
        assert_eq!(
            said.changed_to(a_buffer_of([800, 450])),
            SurfaceProperties {
                visible: Some(true),
                ..NOTHING
            }
        );
    }
}
