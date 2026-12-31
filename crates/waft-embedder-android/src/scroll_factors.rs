//! How far a notch of a mouse's wheel scrolls: `ViewConfiguration`'s scaled scroll factors for the
//! activity, which Flutter's `AndroidTouchProcessor` scales a scroll by. They follow the theme and
//! the configuration's density, so they are read with the gesture settings, not with every scroll.

use jni::{jni_sig, jni_str};

use crate::activity::Activity;
use crate::log::warn_to_log;

/// The engine's `DEFAULT_HORIZONTAL_SCROLL_FACTOR` and `DEFAULT_VERTICAL_SCROLL_FACTOR`, for where
/// the system would not say.
pub(crate) const DEFAULT_SCROLL_FACTORS: [f64; 2] = [48.0, 48.0];

/// The physical pixels a notch scrolls in `activity`'s window, across and down.
pub(crate) fn read_scroll_factors(activity: &Activity) -> [f64; 2] {
    let factors = activity.with(|env, context| {
        let configuration = crate::gesture_settings::view_configuration(env, context)?;
        let horizontal = env
            .call_method(
                &configuration,
                jni_str!("getScaledHorizontalScrollFactor"),
                jni_sig!("()F"),
                &[],
            )?
            .f()?;
        let vertical = env
            .call_method(
                &configuration,
                jni_str!("getScaledVerticalScrollFactor"),
                jni_sig!("()F"),
                &[],
            )?
            .f()?;
        Ok([f64::from(horizontal), f64::from(vertical)])
    });
    factors.unwrap_or_else(|error| {
        warn_to_log!("the system would not say how far a wheel scrolls: {error:?}");
        DEFAULT_SCROLL_FACTORS
    })
}
