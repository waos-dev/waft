//! winit's key events as dart:ui [`KeyData`]: the physical and logical keys from Flutter's
//! tables (`keys.rs`), with the logical key each held key went down with.
//!
//! Modifier synchronization follows Flutter's `FlutterEmbedderKeyResponder::syncModifiersIfNeeded`:
//! the embedder keeps the OS's authoritative `ModifiersState` alongside `PressingRecords`, and
//! reconciles missed modifier presses and releases (synthesized `Down` / `Up`) before delivering
//! pointer events, focus changes, and keyboard events for other keys.
//!
//! A key the framework declines is offered to the view's text input afterwards (`text_input.rs`)
//! — the order Flutter's macOS `FlutterKeyboardManager` keeps between the framework and its text
//! input plugin.

use std::collections::HashMap;
use std::time::Duration;

use waft_embedder::{KeyData, KeyEventDeviceType, KeyEventType};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::ModifiersState;

use crate::keys;

/// A Flutter `PressingGoal`: one unsided modifier flag and its `(physical, logical)` key pair
/// (`[Left, Right]`, with `keys[0]` as the primary key synthesized when a press was missed).
struct ModifierGroup {
    flag: ModifiersState,
    keys: [(u64, u64); 2],
}

impl ModifierGroup {
    fn contains_physical(&self, physical: u64) -> bool {
        self.keys.iter().any(|(k, _)| *k == physical)
    }

    fn primary(&self) -> (u64, u64) {
        self.keys[0]
    }
}

const MODIFIER_GROUPS: [ModifierGroup; 4] = [
    ModifierGroup {
        flag: ModifiersState::CONTROL,
        keys: [(0x000700e0, 0x00200000100), (0x000700e4, 0x00200000101)],
    },
    ModifierGroup {
        flag: ModifiersState::SHIFT,
        keys: [(0x000700e1, 0x00200000102), (0x000700e5, 0x00200000103)],
    },
    ModifierGroup {
        flag: ModifiersState::ALT,
        keys: [(0x000700e2, 0x00200000104), (0x000700e6, 0x00200000105)],
    },
    ModifierGroup {
        flag: ModifiersState::META,
        keys: [(0x000700e3, 0x00200000106), (0x000700e7, 0x00200000107)],
    },
];

/// The keyboard as Flutter's `KeyData`: the modifiers held, and which logical key each
/// held physical key went down with.
pub(crate) struct Keyboard {
    modifiers: ModifiersState,
    pressing_records: PressingRecords,
}

impl Keyboard {
    pub(crate) fn new() -> Keyboard {
        Keyboard {
            modifiers: ModifiersState::default(),
            pressing_records: PressingRecords::default(),
        }
    }

    /// The modifiers held now.
    pub(crate) fn modifiers(&self) -> ModifiersState {
        self.modifiers
    }

    /// Records the OS's authoritative modifier flags (`WindowEvent::ModifiersChanged`).
    pub(crate) fn set_modifiers(&mut self, modifiers: ModifiersState) {
        self.modifiers = modifiers;
    }

    /// Reconciles `pressing_records` against the OS's `modifiers` (Flutter's
    /// `syncModifiersIfNeeded`), emitting synthesized `KeyUp` for modifiers the OS reports released
    /// and synthesized `KeyDown` (for the primary/left key) for modifiers the OS reports held.
    ///
    /// When called immediately before processing a `KeyEvent`, pass that event's physical USB HID
    /// usage as `exclude_physical` so its own modifier group is handled by the real event rather
    /// than synthesized.
    pub(crate) fn sync_modifiers(
        &mut self,
        exclude_physical: Option<u64>,
        time_stamp: Duration,
    ) -> Vec<KeyData> {
        let mut events = Vec::new();
        for group in &MODIFIER_GROUPS {
            if exclude_physical.is_some_and(|p| group.contains_physical(p)) {
                continue;
            }
            let true_pressed = self.modifiers.contains(group.flag);
            let any_recorded = group
                .keys
                .iter()
                .any(|(phys, _)| self.pressing_records.contains(*phys));

            if !true_pressed && any_recorded {
                for (phys, _) in group.keys {
                    if let Some(logical) = self.pressing_records.remove(phys) {
                        events.push(synthesized(KeyEventType::Up, phys, logical, time_stamp));
                    }
                }
            } else if true_pressed && !any_recorded {
                let (phys, logical) = group.primary();
                self.pressing_records.insert(phys, logical);
                events.push(synthesized(KeyEventType::Down, phys, logical, time_stamp));
            }
        }
        events
    }

    /// Synthesizes `KeyUp` for every currently pressed key and clears modifier flags (called when
    /// a window loses OS focus and will no longer receive release events such as `Cmd+Tab`).
    pub(crate) fn release_all(&mut self, time_stamp: Duration) -> Vec<KeyData> {
        self.modifiers = ModifiersState::empty();
        self.pressing_records
            .drain_sorted()
            .into_iter()
            .map(|(physical, logical)| synthesized(KeyEventType::Up, physical, logical, time_stamp))
            .collect()
    }

    /// Physical USB HID usage of `event`, if Flutter's tables name it.
    pub(crate) fn physical_usage(event: &KeyEvent) -> Option<u64> {
        keys::physical_key_usage(event.physical_key)
    }

    /// A winit key event as dart:ui [`KeyData`], or `None` for a key this embedder
    /// cannot name in Flutter's tables.
    pub(crate) fn key_data(
        &mut self,
        event: &KeyEvent,
        is_synthetic: bool,
        time_stamp: Duration,
    ) -> Option<KeyData> {
        let physical = keys::physical_key_usage(event.physical_key)?;
        let event_type = match (event.state, event.repeat) {
            (ElementState::Pressed, false) => KeyEventType::Down,
            (ElementState::Pressed, true) => KeyEventType::Repeat,
            (ElementState::Released, _) => KeyEventType::Up,
        };
        let logical = self.pressing_records.logical_key(
            event_type,
            physical,
            keys::logical_key_id(&event.logical_key, event.location),
        )?;
        let character = match event_type {
            KeyEventType::Up => None,
            KeyEventType::Down | KeyEventType::Repeat => keys::character_of(event.text.as_deref()),
        };
        Some(KeyData {
            time_stamp,
            event_type,
            device_type: KeyEventDeviceType::Keyboard,
            physical,
            logical,
            character,
            synthesized: is_synthetic,
        })
    }
}

fn synthesized(
    event_type: KeyEventType,
    physical: u64,
    logical: u64,
    time_stamp: Duration,
) -> KeyData {
    KeyData {
        time_stamp,
        event_type,
        device_type: KeyEventDeviceType::Keyboard,
        physical,
        logical,
        character: None,
        synthesized: true,
    }
}

/// The logical key each held physical key went down with, keyed by USB HID usage. Flutter's
/// embedders remember it, so a key's repeats and its up report the key its down did even when
/// the modifiers changed in between (`_pressingRecords` in the engine's `KeyboardConverter`).
#[derive(Default)]
struct PressingRecords(HashMap<u64, u64>);

impl PressingRecords {
    fn contains(&self, physical: u64) -> bool {
        self.0.contains_key(&physical)
    }

    fn insert(&mut self, physical: u64, logical: u64) {
        self.0.insert(physical, logical);
    }

    fn remove(&mut self, physical: u64) -> Option<u64> {
        self.0.remove(&physical)
    }

    fn drain_sorted(&mut self) -> Vec<(u64, u64)> {
        let mut entries: Vec<(u64, u64)> = self.0.drain().collect();
        entries.sort_unstable_by_key(|(physical, _)| *physical);
        entries
    }

    /// The logical key an event of `event_type` of the key `physical` reports, where winit
    /// names `logical` for it now; `None` for a key Flutter's tables cannot name.
    fn logical_key(
        &mut self,
        event_type: KeyEventType,
        physical: u64,
        logical: Option<u64>,
    ) -> Option<u64> {
        match event_type {
            KeyEventType::Down => {
                let logical = logical?;
                self.0.insert(physical, logical);
                Some(logical)
            }
            KeyEventType::Repeat => self.0.get(&physical).copied().or(logical),
            KeyEventType::Up => self.0.remove(&physical).or(logical),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGIT_1: u64 = 0x0007001e;
    const LOGICAL_1: u64 = 0x31;
    const LOGICAL_EXCLAMATION: u64 = 0x21;
    const META_LEFT_PHYS: u64 = 0x000700e3;
    const META_RIGHT_PHYS: u64 = 0x000700e7;
    const META_LEFT_LOG: u64 = 0x00200000106;
    const SHIFT_LEFT_PHYS: u64 = 0x000700e1;
    const SHIFT_LEFT_LOG: u64 = 0x00200000102;

    #[test]
    fn a_key_reports_the_logical_key_it_went_down_with_until_it_goes_up() {
        let mut records = PressingRecords::default();
        let down = records.logical_key(KeyEventType::Down, DIGIT_1, Some(LOGICAL_1));
        assert_eq!(down, Some(LOGICAL_1));
        let shift_since = Some(LOGICAL_EXCLAMATION);
        assert_eq!(
            records.logical_key(KeyEventType::Repeat, DIGIT_1, shift_since),
            Some(LOGICAL_1)
        );
        assert_eq!(
            records.logical_key(KeyEventType::Up, DIGIT_1, shift_since),
            Some(LOGICAL_1)
        );
        assert!(records.0.is_empty(), "the up ends the record");
    }

    #[test]
    fn a_key_never_seen_going_down_reports_the_logical_key_named_now() {
        let mut records = PressingRecords::default();
        assert_eq!(
            records.logical_key(KeyEventType::Up, DIGIT_1, Some(LOGICAL_EXCLAMATION)),
            Some(LOGICAL_EXCLAMATION)
        );
        assert_eq!(
            records.logical_key(KeyEventType::Repeat, DIGIT_1, None),
            None
        );
    }

    #[test]
    fn a_down_with_no_logical_key_is_not_reported_nor_recorded() {
        let mut records = PressingRecords::default();
        assert_eq!(records.logical_key(KeyEventType::Down, DIGIT_1, None), None);
        assert!(records.0.is_empty());
    }

    #[test]
    fn sync_modifiers_synthesizes_missed_up_and_missed_down() {
        let mut kb = Keyboard::new();
        kb.pressing_records
            .logical_key(KeyEventType::Down, META_LEFT_PHYS, Some(META_LEFT_LOG));

        // OS now reports Shift held and Meta released (e.g. after a system shortcut or click-in).
        kb.set_modifiers(ModifiersState::SHIFT);
        let events = kb.sync_modifiers(None, Duration::from_millis(20));

        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_type, KeyEventType::Down);
        assert_eq!(events[0].physical, SHIFT_LEFT_PHYS);
        assert_eq!(events[0].logical, SHIFT_LEFT_LOG);
        assert!(events[0].synthesized);

        assert_eq!(events[1].event_type, KeyEventType::Up);
        assert_eq!(events[1].physical, META_LEFT_PHYS);
        assert_eq!(events[1].logical, META_LEFT_LOG);
        assert!(events[1].synthesized);

        // Subsequent sync with unchanged state emits nothing.
        assert!(
            kb.sync_modifiers(None, Duration::from_millis(30))
                .is_empty()
        );
    }

    #[test]
    fn sync_modifiers_excludes_the_incoming_modifier_group() {
        let mut kb = Keyboard::new();
        // macOS may report ModifiersChanged(META) before KeyboardInput(Pressed, MetaRight).
        kb.set_modifiers(ModifiersState::META);
        let events = kb.sync_modifiers(Some(META_RIGHT_PHYS), Duration::from_millis(10));
        assert!(
            events.is_empty(),
            "must not synthesize MetaLeft before real MetaRight arrives"
        );
    }

    #[test]
    fn release_all_clears_every_pressed_key_and_modifier_flag() {
        let mut kb = Keyboard::new();
        kb.set_modifiers(ModifiersState::META);
        kb.pressing_records
            .logical_key(KeyEventType::Down, META_LEFT_PHYS, Some(META_LEFT_LOG));
        kb.pressing_records
            .logical_key(KeyEventType::Down, DIGIT_1, Some(LOGICAL_1));

        let released = kb.release_all(Duration::from_millis(40));
        assert_eq!(released.len(), 2);
        assert!(
            released
                .iter()
                .all(|k| k.event_type == KeyEventType::Up && k.synthesized)
        );
        assert!(kb.pressing_records.0.is_empty());
        assert_eq!(kb.modifiers(), ModifiersState::empty());
    }
}
