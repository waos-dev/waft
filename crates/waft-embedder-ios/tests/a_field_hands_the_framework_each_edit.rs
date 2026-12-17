//! The field as UIKit's keyboards edit it, each edit's value as the framework would hear it:
//! Flutter's `FlutterTextInputPluginTest.mm` cases for typing, marked text, deleting and the return
//! key. UIKit's objects need the main thread, which the test harness does not give, so this is a
//! program of its own: `xcrun simctl spawn <device> <test binary>`.

#[cfg(target_os = "ios")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_foundation::NSRange;
    use waft_embedder::{
        TextAffinity, TextEditingValue, TextInputAction, TextInputConfiguration, TextInputType,
        TextRange, TextSelection,
    };
    use waft_embedder_ios::test_support::{Field, Heard, heard};

    fn value(text: &str, base: i32, extent: i32, composing: TextRange) -> Heard {
        Heard::Edited(
            TextEditingValue::new()
                .text(text)
                .selection(TextSelection::new(base, extent).affinity(TextAffinity::Downstream))
                .composing(composing),
        )
    }

    let main_thread =
        MainThreadMarker::new().expect("a test program's main runs on the main thread");

    // Typing goes in at the caret, and the framework hears each key.
    let field = Field::new(main_thread);
    field.insert_text("h");
    field.insert_text("i");
    assert_eq!(
        heard(),
        [
            value("h", 1, 1, TextRange::EMPTY),
            value("hi", 2, 2, TextRange::EMPTY)
        ]
    );

    // Marked text replaces what was marked, and typing commits it.
    let field = Field::new(main_thread);
    field.set_marked_text("ni", NSRange::new(2, 0));
    field.set_marked_text("你", NSRange::new(1, 0));
    field.insert_text("你");
    assert_eq!(
        heard(),
        [
            value("ni", 2, 2, TextRange::new(0, 2)),
            value("你", 1, 1, TextRange::new(0, 1)),
            value("你", 1, 1, TextRange::EMPTY),
        ]
    );

    // Deleting takes the unit before the caret, and the whole of an emoji.
    let field = Field::new(main_thread);
    field.set_state(
        &TextEditingValue::new()
            .text("a👍")
            .selection(TextSelection::collapsed(3, TextAffinity::Downstream)),
    );
    field.delete_backward();
    field.delete_backward();
    assert_eq!(
        heard(),
        [
            value("a", 1, 1, TextRange::EMPTY),
            value("", 0, 0, TextRange::EMPTY)
        ]
    );

    // The framework's own value is not heard back.
    let field = Field::new(main_thread);
    field.set_state(
        &TextEditingValue::new()
            .text("hello")
            .selection(TextSelection::new(1, 4)),
    );
    assert_eq!(heard(), []);
    assert_eq!(field.selected_text(), "ell");

    // Return in a single-line field is its action alone, even when the return key uses the default
    // visual label (`Unspecified` or `Newline`).
    let field = Field::new(main_thread);
    field.configure(
        &TextInputConfiguration::builder()
            .input_action(TextInputAction::Send)
            .build(),
    );
    assert!(!field.takes_new_line(), "no new line goes in");
    assert_eq!(heard(), [Heard::Action(TextInputAction::Send)]);

    let field = Field::new(main_thread);
    field.configure(
        &TextInputConfiguration::builder()
            .input_type(TextInputType::TEXT)
            .input_action(TextInputAction::Unspecified)
            .build(),
    );
    assert!(
        !field.takes_new_line(),
        "single-line unspecified field must not mutate buffer with newline"
    );
    assert_eq!(heard(), [Heard::Action(TextInputAction::Unspecified)]);

    let field = Field::new(main_thread);
    field.configure(
        &TextInputConfiguration::builder()
            .input_type(TextInputType::TEXT)
            .input_action(TextInputAction::Newline)
            .build(),
    );
    assert!(
        !field.takes_new_line(),
        "single-line field with Newline action must not mutate buffer"
    );
    assert_eq!(heard(), [Heard::Action(TextInputAction::Newline)]);

    // Only a multiline field configured with `Newline` lets UIKit insert `"\n"`.
    let field = Field::new(main_thread);
    field.configure(
        &TextInputConfiguration::builder()
            .input_type(TextInputType::MULTILINE)
            .input_action(TextInputAction::Newline)
            .build(),
    );
    assert!(
        field.takes_new_line(),
        "multiline Newline field inserts newline"
    );
    assert_eq!(heard(), [Heard::Action(TextInputAction::Newline)]);

    // Updating configuration in place refreshes Return-key behavior immediately.
    field.update_config(
        &TextInputConfiguration::builder()
            .input_type(TextInputType::MULTILINE)
            .input_action(TextInputAction::Unspecified)
            .build(),
    );
    assert!(
        !field.takes_new_line(),
        "multiline Unspecified field must not mutate buffer with newline"
    );
    assert_eq!(heard(), [Heard::Action(TextInputAction::Unspecified)]);

    // Paste, copy, cut and select all route through the general pasteboard and standard edits.
    let field = Field::new(main_thread);
    field.set_state(
        &TextEditingValue::new()
            .text("hello world")
            .selection(TextSelection::new(6, 11)),
    );
    assert!(field.can_copy());
    assert!(field.can_cut());
    assert!(field.can_select_all());
    field.copy();
    assert_eq!(Field::pasteboard_text().as_deref(), Some("world"));
    assert!(field.can_paste());

    field.set_state(
        &TextEditingValue::new()
            .text("hi ")
            .selection(TextSelection::collapsed(3, TextAffinity::Downstream)),
    );
    field.paste();
    assert_eq!(heard(), [value("hi world", 8, 8, TextRange::EMPTY)]);

    field.select_all();
    assert_eq!(heard(), [value("hi world", 0, 8, TextRange::EMPTY)]);
    field.cut();
    assert_eq!(Field::pasteboard_text().as_deref(), Some("hi world"));
    assert_eq!(heard(), [value("", 0, 0, TextRange::EMPTY)]);

    println!("a field hands the framework each edit: ok");
}

#[cfg(not(target_os = "ios"))]
fn main() {}
