//! The system cursors as Android's pointer icons, which `WaftActivity.showPointerIcon` shows over
//! its window: the engine's `MouseCursorPlugin`, whose table this is.

use waft_embedder::SystemMouseCursorKind;

/// `PointerIcon.TYPE_*`.
mod pointer_icon {
    pub(super) const NULL: i32 = 0;
    pub(super) const ARROW: i32 = 1000;
    pub(super) const CONTEXT_MENU: i32 = 1001;
    pub(super) const HAND: i32 = 1002;
    pub(super) const HELP: i32 = 1003;
    pub(super) const WAIT: i32 = 1004;
    pub(super) const CELL: i32 = 1006;
    pub(super) const CROSSHAIR: i32 = 1007;
    pub(super) const TEXT: i32 = 1008;
    pub(super) const VERTICAL_TEXT: i32 = 1009;
    pub(super) const ALIAS: i32 = 1010;
    pub(super) const COPY: i32 = 1011;
    pub(super) const NO_DROP: i32 = 1012;
    pub(super) const ALL_SCROLL: i32 = 1013;
    pub(super) const HORIZONTAL_DOUBLE_ARROW: i32 = 1014;
    pub(super) const VERTICAL_DOUBLE_ARROW: i32 = 1015;
    pub(super) const TOP_RIGHT_DIAGONAL_DOUBLE_ARROW: i32 = 1016;
    pub(super) const TOP_LEFT_DIAGONAL_DOUBLE_ARROW: i32 = 1017;
    pub(super) const ZOOM_IN: i32 = 1018;
    pub(super) const ZOOM_OUT: i32 = 1019;
    pub(super) const GRAB: i32 = 1020;
    pub(super) const GRABBING: i32 = 1021;
}

/// The `PointerIcon.TYPE_*` that shows `kind`: the arrow for a kind Android has no icon for.
pub(crate) fn pointer_icon_type_of(kind: SystemMouseCursorKind) -> i32 {
    match kind {
        SystemMouseCursorKind::None => pointer_icon::NULL,
        SystemMouseCursorKind::Basic
        | SystemMouseCursorKind::Progress
        | SystemMouseCursorKind::Disappearing => pointer_icon::ARROW,
        SystemMouseCursorKind::Click => pointer_icon::HAND,
        SystemMouseCursorKind::Forbidden | SystemMouseCursorKind::NoDrop => pointer_icon::NO_DROP,
        SystemMouseCursorKind::Wait => pointer_icon::WAIT,
        SystemMouseCursorKind::ContextMenu => pointer_icon::CONTEXT_MENU,
        SystemMouseCursorKind::Help => pointer_icon::HELP,
        SystemMouseCursorKind::Text => pointer_icon::TEXT,
        SystemMouseCursorKind::VerticalText => pointer_icon::VERTICAL_TEXT,
        SystemMouseCursorKind::Cell => pointer_icon::CELL,
        SystemMouseCursorKind::Precise => pointer_icon::CROSSHAIR,
        SystemMouseCursorKind::Move | SystemMouseCursorKind::AllScroll => pointer_icon::ALL_SCROLL,
        SystemMouseCursorKind::Grab => pointer_icon::GRAB,
        SystemMouseCursorKind::Grabbing => pointer_icon::GRABBING,
        SystemMouseCursorKind::Alias => pointer_icon::ALIAS,
        SystemMouseCursorKind::Copy => pointer_icon::COPY,
        SystemMouseCursorKind::ResizeLeftRight
        | SystemMouseCursorKind::ResizeLeft
        | SystemMouseCursorKind::ResizeRight
        | SystemMouseCursorKind::ResizeColumn => pointer_icon::HORIZONTAL_DOUBLE_ARROW,
        SystemMouseCursorKind::ResizeUpDown
        | SystemMouseCursorKind::ResizeUp
        | SystemMouseCursorKind::ResizeDown
        | SystemMouseCursorKind::ResizeRow => pointer_icon::VERTICAL_DOUBLE_ARROW,
        SystemMouseCursorKind::ResizeUpLeftDownRight
        | SystemMouseCursorKind::ResizeUpLeft
        | SystemMouseCursorKind::ResizeDownRight => pointer_icon::TOP_LEFT_DIAGONAL_DOUBLE_ARROW,
        SystemMouseCursorKind::ResizeUpRightDownLeft
        | SystemMouseCursorKind::ResizeUpRight
        | SystemMouseCursorKind::ResizeDownLeft => pointer_icon::TOP_RIGHT_DIAGONAL_DOUBLE_ARROW,
        SystemMouseCursorKind::ZoomIn => pointer_icon::ZOOM_IN,
        SystemMouseCursorKind::ZoomOut => pointer_icon::ZOOM_OUT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_android_has_is_its_own_icon() {
        assert_eq!(
            pointer_icon_type_of(SystemMouseCursorKind::Click),
            pointer_icon::HAND
        );
        assert_eq!(
            pointer_icon_type_of(SystemMouseCursorKind::Text),
            pointer_icon::TEXT
        );
    }

    #[test]
    fn no_cursor_is_the_null_icon_which_hides_the_pointer() {
        assert_eq!(
            pointer_icon_type_of(SystemMouseCursorKind::None),
            pointer_icon::NULL
        );
    }

    #[test]
    fn a_kind_android_lacks_is_the_arrow() {
        assert_eq!(
            pointer_icon_type_of(SystemMouseCursorKind::Progress),
            pointer_icon::ARROW
        );
        assert_eq!(
            pointer_icon_type_of(SystemMouseCursorKind::Disappearing),
            pointer_icon::ARROW
        );
    }

    #[test]
    fn a_corners_resize_is_the_diagonal_through_that_corner() {
        assert_eq!(
            pointer_icon_type_of(SystemMouseCursorKind::ResizeDownRight),
            pointer_icon::TOP_LEFT_DIAGONAL_DOUBLE_ARROW
        );
        assert_eq!(
            pointer_icon_type_of(SystemMouseCursorKind::ResizeDownLeft),
            pointer_icon::TOP_RIGHT_DIAGONAL_DOUBLE_ARROW
        );
    }
}
