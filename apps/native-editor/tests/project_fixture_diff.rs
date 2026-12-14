//! M2 web ↔ native fixture-diff harness: native self-consistency gate.
//!
//! `fixtures/minimal-project.json` is a minimal committed `ProjectFile`
//! (1 video track, 1 clip, default settings; field names/shapes taken
//! from the `model.rs` serde derives, which mirror the TS `1.2.0`
//! envelope). A web writer emitting the same fixture must diff equal
//! against the native model, so these tests pin the native side:
//! pass 1 is compared as typed `serde_json::Value` (key order in the
//! serialization follows struct field order and may differ from the
//! fixture bytes), and the parse → serialize cycle must then reach a
//! byte-stable fixed point. The fixture spells `f64` fields the way
//! the serializer emits them (`30.0`, not `30`) so pass-1 `Value`
//! equality holds exactly.

use std::fs;
use std::path::Path;

use openreel_native_editor::model::{MediaType, ProjectFile, TrackType};
use openreel_native_editor::project_io::load_project_model;
use serde_json::Value;

const FIXTURE_JSON: &str = include_str!("fixtures/minimal-project.json");

fn parse_fixture() -> ProjectFile {
    serde_json::from_str(FIXTURE_JSON).expect("minimal fixture must parse as ProjectFile")
}

#[test]
fn fixture_deserializes_and_reserializes_byte_stable() {
    let fixture_value: Value =
        serde_json::from_str(FIXTURE_JSON).expect("minimal fixture must parse as Value");

    let first_file = parse_fixture();
    let first_bytes = serde_json::to_vec(&first_file).expect("serialize fixture (pass 1)");

    // Pass 1: typed `Value` equality, not byte equality — key order
    // follows struct field order, not the fixture's layout.
    let first_value: Value =
        serde_json::from_slice(&first_bytes).expect("parse pass-1 serialization as Value");
    assert_eq!(first_value, fixture_value);

    // Fixed point: re-parsing pass-1 output and serializing again must
    // reproduce the pass-1 bytes exactly.
    let second_file: ProjectFile =
        serde_json::from_slice(&first_bytes).expect("re-parse pass-1 serialization");
    assert_eq!(second_file, first_file);
    let second_bytes = serde_json::to_vec(&second_file).expect("serialize fixture (pass 2)");
    assert_eq!(second_bytes, first_bytes);
}

#[test]
fn fixture_typed_round_trip_preserves_key_fields() {
    let file = parse_fixture();
    let serialized = serde_json::to_vec(&file).expect("serialize fixture");
    let reparsed: ProjectFile =
        serde_json::from_slice(&serialized).expect("re-parse serialized fixture");

    assert_eq!(reparsed.version, "1.2.0");
    assert_eq!(reparsed.project.id, "minimal-fixture-project");
    assert_eq!(reparsed.project.name, "Minimal Fixture");
    assert_eq!(reparsed.project.created_at, 1700000000000);
    assert_eq!(reparsed.project.modified_at, 1700000000000);

    assert_eq!(reparsed.project.settings.width, 1920);
    assert_eq!(reparsed.project.settings.height, 1080);
    assert_eq!(reparsed.project.settings.frame_rate, 30.0);
    assert_eq!(reparsed.project.settings.sample_rate, 48000);
    assert_eq!(reparsed.project.settings.channels, 2);

    let items = &reparsed.project.media_library.items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "minimal-fixture-media");
    assert_eq!(items[0].name, "minimal.mp4");
    assert_eq!(items[0].media_type, MediaType::Video);
    assert_eq!(items[0].metadata.duration, 4.0);
    assert_eq!(items[0].metadata.width, 1920);
    assert_eq!(items[0].metadata.height, 1080);

    let tracks = &reparsed.project.timeline.tracks;
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].id, "minimal-fixture-track");
    assert_eq!(tracks[0].name, "Video 1");
    assert_eq!(tracks[0].track_type, TrackType::Video);
    assert_eq!(tracks[0].clips.len(), 1);

    let clip = &tracks[0].clips[0];
    assert_eq!(clip.id, "minimal-fixture-clip");
    assert_eq!(clip.media_id, "minimal-fixture-media");
    assert_eq!(clip.track_id, "minimal-fixture-track");
    assert_eq!(clip.start_time, 0.0);
    assert_eq!(clip.duration, 4.0);
    assert_eq!(clip.in_point, 0.0);
    assert_eq!(clip.out_point, 4.0);
    assert_eq!(reparsed.project.timeline.duration, 4.0);

    assert_eq!(reparsed, file);
}

#[test]
fn fixture_is_committed_and_nonempty() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("minimal-project.json");
    assert!(
        path.exists(),
        "committed fixture missing at {}",
        path.display()
    );
    let metadata = fs::metadata(&path).expect("minimal fixture metadata");
    assert!(
        metadata.len() > 100,
        "minimal fixture suspiciously small: {} bytes",
        metadata.len()
    );
    assert!(FIXTURE_JSON.len() > 100);
    assert_eq!(
        fs::read_to_string(&path).expect("read minimal fixture"),
        FIXTURE_JSON
    );

    // The committed file also loads through the public project_io path.
    let loaded = load_project_model(&path).expect("minimal fixture must load as ProjectFile");
    assert_eq!(loaded, parse_fixture());
}
