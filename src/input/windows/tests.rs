use super::*;
use crate::model::{Config, Model};
use std::sync::{Arc, Mutex};

fn engine() -> Engine {
    Engine {
        shared: Arc::new(Mutex::new(Model::new(Config::default()))),
        devices: HashMap::new(),
        expiry: HashMap::new(),
        sampled_keys: HashSet::new(),
        recent_raw: HashMap::new(),
        raw_keys: HashSet::new(),
        last_hid_status: Instant::now(),
        mouse_accum: [0.0; 2],
        last_raw_mouse: None,
        last_abs_mouse: None,
        last_cursor: None,
    }
}

#[test]
fn quick_taps_and_overlapping_keyboards_reach_the_overlay() {
    let mut e = engine();
    let code = b'S' as u16;
    e.keyboard_event(1, code, true);
    e.keyboard_event(1, code, false);
    e.keyboard_event(1, code, true);
    e.keyboard_event(1, code, true); // OS autorepeat
    e.keyboard_event(2, code, true);
    e.keyboard_event(1, code, false);
    assert!(e.shared.lock().unwrap().pressed()[1]);
    e.keyboard_event(2, code, false);
    let mut model = e.shared.lock().unwrap();
    assert!(!model.pressed()[1]);
    assert_eq!(model.snapshot().counts[1], 2);
}

#[test]
fn bound_key_survives_raw_silence_and_transport_handoff() {
    let mut e = engine();
    let code = b'S' as u16;
    let sample = |e: &mut Engine, held| e.poll_keyboard_with(true, |k| held && k == code);
    sample(&mut e, true);
    sample(&mut e, false);
    sample(&mut e, true);
    e.keyboard_event(1, code, true);
    e.keyboard_event(1, code, false);
    sample(&mut e, true); // delayed state after raw release
    assert!(!e.shared.lock().unwrap().pressed()[1]);
    e.keyboard_event(1, code, true);
    e.recent_raw.clear(); // raw stream goes quiet during a hold
    sample(&mut e, true);
    sample(&mut e, false);
    let mut model = e.shared.lock().unwrap();
    assert!(!model.pressed()[1]);
    assert_eq!(model.snapshot().counts[1], 3);
}

#[test]
fn raw_modifiers_support_sided_capture_and_existing_generic_bindings() {
    let key = RAWKEYBOARD {
        VKey: VK_CONTROL,
        Flags: RI_KEY_E0 as u16,
        ..Default::default()
    };
    let right = raw_key_code(&key).unwrap();
    assert_eq!(right, VK_RCONTROL);
    assert_eq!(
        raw_key_code(&RAWKEYBOARD {
            VKey: VK_SHIFT,
            MakeCode: 0x36,
            ..Default::default()
        }),
        Some(VK_RSHIFT)
    );
    let mut e = engine();
    e.shared.lock().unwrap().config.lanes[1].bindings =
        vec![Binding::Keyboard { code: VK_CONTROL }];
    e.keyboard_event(1, right, true);
    e.keyboard_event(1, VK_LCONTROL, true);
    e.keyboard_event(1, right, false);
    assert!(e.shared.lock().unwrap().pressed()[1]);
    e.keyboard_event(1, VK_LCONTROL, false);
    assert!(!e.shared.lock().unwrap().pressed()[1]);
    e.shared.lock().unwrap().capture = Some((2, 0));
    e.keyboard_event(1, right, true);
    assert_eq!(
        e.shared.lock().unwrap().config.lanes[2].bindings[0],
        Binding::Keyboard { code: right }
    );
}

#[test]
fn hid_taps_survive_a_silent_source_and_delayed_copies() {
    use ReportSource::{Direct, Raw};
    for (first, second) in [(Direct, Raw), (Raw, Direct)] {
        let mut s = ReportStreams::default();
        let now = Instant::now();
        for value in [0, 1, 0] {
            assert!(s.accept(first, &[value], now));
        }
        for value in [0, 1, 0] {
            assert!(!s.accept(second, &[value], now));
        }
        assert!(s.accept(second, &[1], now));
        assert!(!s.accept(first, &[1], now));
        assert!(s.accept(second, &[0], now));
        // When the other transport resumes after an idle gap, its first report
        // may equal its own previous sample but still change the current state.
        assert!(s.accept(first, &[1], now + Duration::from_secs(1)));
    }
}

#[test]
fn mouse_x_and_y_compatibility_modes_accumulate_reverse_and_fallback() {
    let mut e = engine();
    {
        let mut m = e.shared.lock().unwrap();
        m.config.lanes[0].scratch_mode = ScratchMode::MouseX;
        m.config.scratch_threshold = 0.003;
        m.config.scratch_release_ms = 50.0;
    }
    // Sub-threshold jitter with sign reversals does not trigger the turntable.
    for dx in [1, -1, 2] {
        e.raw_mouse_event(&RAWMOUSE {
            lLastX: dx,
            ..Default::default()
        });
    }
    assert!(!e.shared.lock().unwrap().pressed()[0]);
    // Reaching 3 counts in X triggers the turntable; Y movement is ignored in X mode.
    e.raw_mouse_event(&RAWMOUSE {
        lLastX: 1,
        lLastY: 25,
        ..Default::default()
    });
    assert!(e.shared.lock().unwrap().pressed()[0]);
    assert_eq!(e.shared.lock().unwrap().counts[0], 1);
    // Cursor fallback stays quiet while raw mouse input is active.
    e.poll_mouse_with((100, 100));
    e.poll_mouse_with((50, 100));
    assert_eq!(e.shared.lock().unwrap().counts[0], 1);
    // Reversing X by 3 counts splits into a second scratch stroke.
    e.raw_mouse_event(&RAWMOUSE {
        lLastX: -3,
        ..Default::default()
    });
    assert_eq!(e.shared.lock().unwrap().counts[0], 2);
    // Expiring releases the held scratch stroke.
    for time in e.expiry.values_mut() {
        *time = -1.0;
    }
    e.expire();
    assert!(!e.shared.lock().unwrap().pressed()[0]);
    // Switch to Y compatibility mode and verify cursor fallback when raw mouse is silent.
    e.last_raw_mouse = None;
    e.shared.lock().unwrap().config.lanes[0].scratch_mode = ScratchMode::MouseY;
    e.poll_mouse_with((10, 10));
    e.poll_mouse_with((40, 10)); // X-only move ignored in Y mode
    assert_eq!(e.shared.lock().unwrap().counts[0], 2);
    e.poll_mouse_with((40, 14)); // Y move triggers
    assert!(e.shared.lock().unwrap().pressed()[0]);
    assert_eq!(e.shared.lock().unwrap().counts[0], 3);
}
