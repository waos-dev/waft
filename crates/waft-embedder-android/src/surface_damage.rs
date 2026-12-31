//! What the buffers set on a surface control changed of it, as SurfaceFlinger is to hear it with
//! each: a producer says where its buffer differs from the one it presented before
//! (`PresentOptions::damage`), and SurfaceFlinger wants where it differs from the one on screen.
//! They part where two presents land in one frame: the system shows the second, and takes its
//! damage alone, so a present also carries the damage of those not yet known to be on screen.
//!
//! The invariants: a surface control keeps the region it was last told, so one told of a part is
//! told of the whole again by the next buffer that says none; and a surface control's first buffer,
//! and one of another size than the last, changes all of it, whatever its producer says.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use waft_embedder::PixelRect;

/// Rectangles of a buffer, each `[left, top, right, bottom]` in its pixels.
type Region = Vec<[i32; 4]>;

/// What region the surface control was told last.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Told {
    /// Nothing has been told yet: SurfaceFlinger assumes the complete surface is damaged.
    #[default]
    Nothing,
    /// A partial region was told last.
    Partial,
    /// The explicit full rectangle `[0, 0, width, height]` of a buffer of this size was told last.
    Full([u32; 2]),
}

/// The damage of the buffers set on one surface control.
#[derive(Default)]
pub(crate) struct SurfaceDamage {
    /// What each buffer not yet known to be on screen changed, oldest first.
    unshown: Vec<Change>,
    /// The size of the buffer set last.
    size: Option<[u32; 2]>,
    /// What region the surface control was told last.
    told: Told,
}

/// What one buffer changed: the region, `None` for all of it.
struct Change {
    region: Option<Region>,
    on_screen: OnScreen,
}

/// Whether a buffer is known to be on screen, or was replaced by a later one that is.
#[derive(Clone, Default)]
pub(crate) struct OnScreen(Arc<AtomicBool>);

impl OnScreen {
    /// The transaction that set the buffer is complete.
    pub(crate) fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    fn get(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// What a transaction says of the buffer it sets.
pub(crate) struct BufferDamage {
    /// Non-empty rectangles to tell the surface control; `None` where what it was told already
    /// covers the whole buffer.
    pub(crate) region: Option<Region>,
    /// What the transaction's completion sets, for a buffer whose producer says its damage; a
    /// producer that never does costs no callback.
    pub(crate) on_screen: Option<OnScreen>,
}

impl SurfaceDamage {
    /// What to say of the buffer set next, `size` pixels large, which its producer says differs
    /// from the one before in `damage`, or anywhere where that is empty.
    pub(crate) fn next(&mut self, damage: &[PixelRect], size: [u32; 2]) -> BufferDamage {
        self.forget_shown();
        let resized = self.size.replace(size) != Some(size);
        let region = clipped(damage, size).filter(|_| !resized);
        if region.is_none() {
            // It covers what every buffer before it changed.
            self.unshown.clear();
        }
        let on_screen = OnScreen::default();
        self.unshown.push(Change {
            region,
            on_screen: on_screen.clone(),
        });
        BufferDamage {
            region: self.region_to_say(size),
            on_screen: (!damage.is_empty()).then_some(on_screen),
        }
    }

    /// Forgets the buffers up to the last one known to be on screen, whose region covered theirs.
    fn forget_shown(&mut self) {
        let shown = self
            .unshown
            .iter()
            .rposition(|change| change.on_screen.get());
        self.unshown.drain(..shown.map_or(0, |last| last + 1));
    }

    /// The non-empty rectangles every unshown buffer changed, or the explicit full buffer
    /// rectangle when resetting from a partial or differently sized region; `None` where the
    /// surface control already assumes all of `size` is damaged.
    fn region_to_say(&mut self, size: [u32; 2]) -> Option<Region> {
        let changed: Option<Vec<&Region>> = self
            .unshown
            .iter()
            .map(|change| change.region.as_ref())
            .collect();
        let region: Region = changed.into_iter().flatten().flatten().copied().collect();
        if !region.is_empty() {
            self.told = Told::Partial;
            return Some(region);
        }
        match self.told {
            Told::Nothing => None,
            Told::Full(told_size) if told_size == size => None,
            Told::Partial | Told::Full(_) => {
                let full = full_rect(size)?;
                self.told = Told::Full(size);
                Some(vec![full])
            }
        }
    }
}

/// The full buffer rectangle `[0, 0, width, height]`, or `None` if either side is zero.
fn full_rect([width, height]: [u32; 2]) -> Option<[i32; 4]> {
    let width = width.min(i32::MAX as u32) as i32;
    let height = height.min(i32::MAX as u32) as i32;
    (width > 0 && height > 0).then_some([0, 0, width, height])
}

/// The part of `damage` within a buffer `size` pixels large; `None` where there is none of it.
fn clipped(damage: &[PixelRect], size: [u32; 2]) -> Option<Region> {
    let [max_w, max_h] = size.map(|side| side.min(i32::MAX as u32));
    let region: Region = damage
        .iter()
        .map(|rect| {
            [
                rect.x.min(max_w),
                rect.y.min(max_h),
                rect.x.saturating_add(rect.width).min(max_w),
                rect.y.saturating_add(rect.height).min(max_h),
            ]
        })
        .filter(|[left, top, right, bottom]| left < right && top < bottom)
        .map(|sides| sides.map(|side| side as i32))
        .collect();
    (!region.is_empty()).then_some(region)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [u32; 2] = [100, 80];

    fn full(size: [u32; 2]) -> Option<Region> {
        Some(vec![[0, 0, size[0] as i32, size[1] as i32]])
    }

    fn rect(x: u32, y: u32, width: u32, height: u32) -> PixelRect {
        PixelRect {
            x,
            y,
            width,
            height,
        }
    }

    /// The damage of a surface control whose first buffer is on screen.
    fn with_a_buffer_on_screen() -> SurfaceDamage {
        let mut damage = SurfaceDamage::default();
        let first = damage.next(&[rect(0, 0, 1, 1)], SIZE);
        first.on_screen.expect("its damage was said").set();
        damage
    }

    #[test]
    fn a_producer_that_says_no_damage_has_nothing_said_of_it() {
        let mut damage = SurfaceDamage::default();
        for _ in 0..2 {
            let next = damage.next(&[], SIZE);
            assert_eq!(next.region, None);
            assert!(next.on_screen.is_none());
        }
    }

    #[test]
    fn the_first_buffer_changes_all_of_it() {
        let mut damage = SurfaceDamage::default();
        assert_eq!(damage.next(&[rect(10, 20, 30, 40)], SIZE).region, None);
    }

    #[test]
    fn a_buffer_after_one_on_screen_says_its_own_damage() {
        let mut damage = with_a_buffer_on_screen();
        let next = damage.next(&[rect(10, 20, 30, 40), rect(0, 0, 5, 5)], SIZE);
        assert_eq!(next.region, Some(vec![[10, 20, 40, 60], [0, 0, 5, 5]]));
    }

    #[test]
    fn a_buffer_carries_the_damage_of_those_not_yet_on_screen() {
        let mut damage = with_a_buffer_on_screen();
        let second = damage.next(&[rect(0, 0, 5, 5)], SIZE);
        let third = damage.next(&[rect(10, 0, 5, 5)], SIZE);
        assert_eq!(third.region, Some(vec![[0, 0, 5, 5], [10, 0, 15, 5]]));

        second.on_screen.expect("its damage was said").set();
        let fourth = damage.next(&[rect(20, 0, 5, 5)], SIZE);
        assert_eq!(fourth.region, Some(vec![[10, 0, 15, 5], [20, 0, 25, 5]]));

        fourth.on_screen.expect("its damage was said").set();
        let fifth = damage.next(&[rect(30, 0, 5, 5)], SIZE);
        assert_eq!(fifth.region, Some(vec![[30, 0, 35, 5]]));
    }

    #[test]
    fn a_buffer_after_one_that_changed_all_of_it_and_is_not_on_screen_changes_all_of_it() {
        let mut damage = with_a_buffer_on_screen();
        damage.next(&[], SIZE);
        assert_eq!(damage.next(&[rect(0, 0, 5, 5)], SIZE).region, None);
    }

    #[test]
    fn a_surface_told_of_a_part_is_told_of_all_of_it_once() {
        let mut damage = with_a_buffer_on_screen();
        damage.next(&[rect(0, 0, 5, 5)], SIZE);
        assert_eq!(damage.next(&[], SIZE).region, full(SIZE));
        assert_eq!(damage.next(&[], SIZE).region, None);
    }

    #[test]
    fn a_buffer_of_another_size_changes_all_of_it() {
        let mut damage = with_a_buffer_on_screen();
        damage.next(&[rect(0, 0, 5, 5)], SIZE);
        assert_eq!(
            damage.next(&[rect(0, 0, 5, 5)], [200, 160]).region,
            full([200, 160])
        );
    }

    #[test]
    fn growing_straight_after_a_full_damage_present_updates_the_full_region() {
        let mut damage = with_a_buffer_on_screen();
        damage.next(&[rect(0, 0, 5, 5)], SIZE);
        assert_eq!(damage.next(&[], SIZE).region, full(SIZE));
        assert_eq!(damage.next(&[], [200, 160]).region, full([200, 160]));
        assert_eq!(damage.next(&[], [200, 160]).region, None);
    }

    #[test]
    fn damage_is_cut_to_the_buffer_and_is_all_of_it_where_none_is_left() {
        let mut damage = with_a_buffer_on_screen();
        let next = damage.next(&[rect(90, 70, u32::MAX, 40), rect(100, 0, 5, 5)], SIZE);
        assert_eq!(next.region, Some(vec![[90, 70, 100, 80]]));
        assert_eq!(damage.next(&[rect(0, 80, 5, 5)], SIZE).region, full(SIZE));
    }
}
