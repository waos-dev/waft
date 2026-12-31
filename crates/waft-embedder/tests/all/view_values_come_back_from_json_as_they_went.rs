//! Each value a host gives a view and takes from it comes back from JSON as it went, as an app
//! that sends them between processes needs.

use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use waft_embedder::{
    AutofillConfiguration, Brightness, Contact, EditCommand, IconImage, KeyData,
    KeyEventDeviceType, KeyEventType, LinuxWindowConfig, Locale, MacosTitleBar, MacosWindowConfig,
    Matrix4, Offset, PointerDeviceKind, PointerReport, Rect, ReportedChange, ScreenId,
    SelectionRect, Size, SmartDashesType, SmartQuotesType, SystemMouseCursorKind, TextAffinity,
    TextCapitalization, TextDirection, TextEditingValue, TextInputAction, TextInputClientId,
    TextInputConfiguration, TextInputType, TextRange, TextSelection, TitleBarAction, TitleBarArea,
    ViewConstraints, ViewFocusDirection, ViewFocusEvent, ViewFocusState, ViewId, ViewMetrics,
    ViewPadding, WindowBackground, WindowConfig, WindowLevel, WindowsIconResource, WindowsRelaunch,
    WindowsWindowConfig,
};

fn through_json<T: Serialize + DeserializeOwned>(value: &T) -> T {
    let json = serde_json::to_string(value).expect("every value is written");
    serde_json::from_str(&json).expect("what was written is read")
}

fn assert_comes_back<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: T) {
    assert_eq!(through_json(&value), value);
}

fn contact() -> Contact {
    Contact {
        pressure: 0.5,
        pressure_min: 0.0,
        pressure_max: 1.0,
        distance: 0.25,
        distance_max: 2.0,
        size: 0.125,
        radius_major: 4.0,
        radius_minor: 3.0,
        radius_min: 1.0,
        radius_max: 8.0,
        orientation: 0.75,
        tilt: 0.5,
    }
}

#[test]
fn a_pointer_report_and_its_parts_come_back() {
    assert_comes_back(ViewId(3));
    assert_comes_back(PointerDeviceKind::InvertedStylus);
    assert_comes_back(ReportedChange::PanZoomUpdate {
        pan: [3.0, -4.0],
        scale: 1.5,
        rotation: 0.25,
    });
    assert_comes_back(contact());
    assert_comes_back(PointerReport {
        view_id: ViewId(3),
        time_stamp: Duration::from_nanos(1_234_567_891),
        device: 7,
        kind: PointerDeviceKind::Stylus,
        position: [10.5, 20.25],
        change: ReportedChange::Down { buttons: 2 },
        contact: contact(),
    });
}

#[test]
fn a_key_and_its_parts_come_back() {
    assert_comes_back(KeyEventType::Repeat);
    assert_comes_back(KeyEventDeviceType::Gamepad);
    assert_comes_back(KeyData {
        time_stamp: Duration::from_micros(42),
        event_type: KeyEventType::Down,
        device_type: KeyEventDeviceType::Keyboard,
        physical: 0x0007_0004,
        logical: 0x61,
        character: Some("a".to_owned()),
        synthesized: true,
    });
}

#[test]
fn a_focus_change_and_a_cursor_come_back() {
    assert_comes_back(ViewFocusState::Focused);
    assert_comes_back(ViewFocusDirection::Backward);
    assert_comes_back(SystemMouseCursorKind::ResizeUpLeftDownRight);

    let event = ViewFocusEvent {
        view_id: ViewId(5),
        state: ViewFocusState::Unfocused,
        direction: ViewFocusDirection::Forward,
    };
    let back = through_json(&event);
    assert_eq!(back.view_id, event.view_id);
    assert_eq!(back.state, event.state);
    assert_eq!(back.direction, event.direction);
}

#[test]
fn view_metrics_and_their_parts_come_back() {
    let padding = ViewPadding {
        left: 1.0,
        top: 2.0,
        right: 3.0,
        bottom: 4.0,
    };
    assert_comes_back(padding);
    assert_comes_back(ViewConstraints::new(0.0, 800.0, 0.0, 600.0));
    assert_comes_back(ScreenId(9));
    assert_comes_back(ViewMetrics {
        physical_size: [1600.0, 1200.0],
        physical_constraints: ViewConstraints::tight(1600.0, 1200.0),
        device_pixel_ratio: 2.0,
        padding,
        view_padding: padding,
        view_insets: ViewPadding::ZERO,
        system_gesture_insets: padding,
        screen: Some(ScreenId(9)),
        title_bar_area: Some(TitleBarArea {
            height: 106.0,
            left_inset: 132.0,
            right_inset: 0.0,
        }),
    });
}

fn an_edited_value() -> TextEditingValue {
    TextEditingValue::new()
        .text("naïve")
        .selection(TextSelection::collapsed(3, TextAffinity::Upstream))
        .composing(TextRange::new(1, 3))
}

#[test]
fn a_client_an_editing_value_and_an_action_come_back() {
    assert_comes_back(TextInputClientId(7));
    assert_comes_back(an_edited_value());
    assert_comes_back(TextInputAction::Search);
}

#[test]
fn a_text_input_configuration_and_its_parts_come_back() {
    assert_comes_back(TextInputType::NUMBER.signed(true).decimal(true));
    assert_comes_back(SmartDashesType::Disabled);
    assert_comes_back(SmartQuotesType::Enabled);
    assert_comes_back(TextCapitalization::Sentences);
    assert_comes_back(Locale::new("pt").country_code("BR"));
    let autofill = AutofillConfiguration::new("email", vec!["email".to_owned()], an_edited_value())
        .hint_text("you@example.com");
    assert_comes_back(autofill.clone());
    assert_comes_back(
        TextInputConfiguration::builder()
            .view_id(4)
            .input_type(TextInputType::MULTILINE)
            .obscure_text(true)
            .action_label("Go")
            .input_action(TextInputAction::Newline)
            .text_capitalization(TextCapitalization::Words)
            .keyboard_appearance(Brightness::Dark)
            .autofill_configuration(autofill)
            .allowed_mime_types(vec!["image/png".to_owned()])
            .hint_locales(vec![Locale::new("ja")])
            .build(),
    );
}

#[test]
fn a_text_input_geometry_comes_back() {
    assert_comes_back(Offset::new(1.5, -2.0));
    assert_comes_back(Size::new(30.0, 12.0));
    assert_comes_back(Rect::from_ltwh(1.0, 2.0, 30.0, 12.0));
    assert_comes_back(Matrix4::scale(2.0, 3.0));
    assert_comes_back(SelectionRect::new(
        7,
        Rect::from_ltwh(4.0, 0.0, 8.0, 16.0),
        TextDirection::Rtl,
    ));
}

#[test]
fn an_edit_command_comes_back() {
    assert_comes_back(EditCommand::SelectAll);
}

#[test]
fn a_window_config_and_its_parts_come_back() {
    assert_comes_back(TitleBarAction::Maximize);
    assert_comes_back(WindowConfig {
        title: "Editor".to_owned(),
        icon: Some(IconImage {
            width: 1,
            height: 1,
            rgba: Arc::from([255, 0, 128, 255]),
            template: true,
        }),
        size: [1200.0, 800.0],
        position: Some([100.0, 80.0]),
        decorations: true,
        resizable: false,
        level: WindowLevel::AlwaysOnTop,
        all_desktops: true,
        background: WindowBackground::Glass,
        shadow: false,
        visible: false,
        macos: MacosWindowConfig {
            title_bar: MacosTitleBar::Hidden { height: 38.0 },
        },
        windows: WindowsWindowConfig {
            app_user_model_id: Some("dev.waos.app.editor".to_owned()),
            relaunch: Some(WindowsRelaunch {
                command: "waos --app editor".to_owned(),
                display_name: "Editor".to_owned(),
                icon: Some(WindowsIconResource {
                    path: PathBuf::from("editor.ico"),
                    index: 0,
                }),
            }),
        },
        linux: LinuxWindowConfig {
            app_id: Some("dev.waos.app.editor".to_owned()),
            activation_token: Some("tok-1".to_owned()),
        },
    });
}
