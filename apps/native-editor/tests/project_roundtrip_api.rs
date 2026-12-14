//! Public-API project save/load round-trip: a minimal typed
//! `ProjectFile` built through the public model/`project_io` surface
//! is written with `save_project_model` and read back with
//! `load_project_model`, with no GUI/dialog involvement (the typed
//! pair is dialog-free; see the threading caveat in `project_io`).
//!
//! Construction mirrors the existing harnesses: the envelope comes
//! from `project_io::default_project_file` (`SCHEMA_VERSION`, valid
//! settings, one empty video track kept), and the media item / clip
//! are minimal JSON parsed into the typed model — the same
//! parse-then-patch pattern `model.rs`'s own tests use for clips
//! (`test_clip`) — so every omitted field takes its serde default.
//! All times are already valid (duration above the load-time
//! sanitize floor, non-negative starts), so the loader's
//! `sanitize_project` repair is a no-op and full equality is
//! expected, not just key-field equality.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use main::model::{Clip, MediaItem, MediaType, ProjectFile, TrackType};
use main::project_io::{default_project_file, load_project_model, save_project_model};
use main::welcome::NewProjectSpec;

// ---------- temp dir (pattern from tests/ffmpeg_stages.rs) ----------

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!(
            "openreel-project-it-{}-{n}-{label}",
            std::process::id()
        ));
        std::fs::create_dir_all(&p).expect("create test dir");
        Self(p)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---------- minimal project builder ----------

/// One video track with one labelled clip (`startTime` 1.5,
/// `duration` 2.5, timeline duration 4.0), backed by one media item
/// so the clip's `media_id` resolves in the library. `Clip.label`
/// is a `MediaLabelId` palette id (`"rose"`), not free text — there
/// is no text field on `Clip` (a `TextClip` would need a full
/// `TextStyle` for a field this round-trip does not assert).
fn minimal_project() -> ProjectFile {
    let mut file = default_project_file(NewProjectSpec::horizontal());
    file.project.name = "Roundtrip API".to_string();

    // Keep only the single video track `default_project_file`
    // seeds (`"Video 1"`), dropping the empty audio track.
    file.project
        .timeline
        .tracks
        .retain(|track| track.track_type == TrackType::Video);
    assert_eq!(
        file.project.timeline.tracks.len(),
        1,
        "default project must seed exactly one video track"
    );
    let track_id = file.project.timeline.tracks[0].id.clone();

    let media: MediaItem = serde_json::from_str(
        r#"{"id":"roundtrip-media","name":"roundtrip.mp4","type":"video","fileHandle":null,"blob":null,"metadata":{"duration":4.0,"width":1920,"height":1080,"frameRate":30.0,"codec":"h264","sampleRate":48000,"channels":2,"fileSize":123456},"thumbnailUrl":null,"waveformData":null}"#,
    )
    .expect("minimal media JSON must parse");
    file.project.media_library.items.push(media);

    let mut clip: Clip = serde_json::from_str(
        r#"{"id":"roundtrip-clip","mediaId":"roundtrip-media","trackId":"track-test","startTime":0,"duration":0,"inPoint":0,"outPoint":0,"transform":{"position":{"x":0.5,"y":0.5},"scale":{"x":1,"y":1},"rotation":0,"anchor":{"x":0.5,"y":0.5},"opacity":1}}"#,
    )
    .expect("minimal clip JSON must parse");
    clip.track_id = track_id;
    clip.start_time = 1.5;
    clip.duration = 2.5;
    clip.in_point = 0.5;
    clip.out_point = 3.0;
    clip.label = Some("rose".to_string());
    file.project.timeline.tracks[0].clips.push(clip);
    file.project.timeline.duration = 4.0;

    file
}

// ---------- tests ----------

#[test]
fn project_model_save_load_roundtrip_preserves_key_fields() {
    let dir = TestDir::new("roundtrip");
    let path = dir.path("roundtrip.oreel");

    let file = minimal_project();
    save_project_model(&path, &file).expect("save_project_model");
    assert!(
        path.is_file()
            && std::fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false),
        "saved project missing/empty: {}",
        path.display()
    );

    let loaded = load_project_model(&path).expect("load_project_model");

    // Key fields named in the task: project name, track count,
    // clip label/start/duration.
    assert_eq!(loaded.version, file.version);
    assert_eq!(loaded.project.name, "Roundtrip API");

    let tracks = &loaded.project.timeline.tracks;
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].track_type, TrackType::Video);
    assert_eq!(tracks[0].name, "Video 1");
    assert_eq!(tracks[0].clips.len(), 1);

    let items = &loaded.project.media_library.items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "roundtrip-media");
    assert_eq!(items[0].name, "roundtrip.mp4");
    assert_eq!(items[0].media_type, MediaType::Video);

    let clip = &tracks[0].clips[0];
    assert_eq!(clip.id, "roundtrip-clip");
    assert_eq!(clip.media_id, "roundtrip-media");
    assert_eq!(clip.track_id, file.project.timeline.tracks[0].id);
    assert_eq!(clip.label.as_deref(), Some("rose"));
    assert_eq!(clip.start_time, 1.5);
    assert_eq!(clip.duration, 2.5);
    assert_eq!(clip.in_point, 0.5);
    assert_eq!(clip.out_point, 3.0);
    assert_eq!(loaded.project.timeline.duration, 4.0);

    // The builder only uses already-valid values, so load-time
    // sanitizing must not have changed anything.
    assert_eq!(loaded, file);
}

#[test]
fn project_model_resave_updates_fields_on_disk() {
    let dir = TestDir::new("resave");
    let path = dir.path("resave.oreel");

    let mut file = minimal_project();
    save_project_model(&path, &file).expect("initial save_project_model");

    // Re-save the mutated project over the same path through the
    // public API; the reload must reflect the new values, not the
    // first save's.
    file.project.name = "Roundtrip API v2".to_string();
    let clip = &mut file.project.timeline.tracks[0].clips[0];
    clip.start_time = 0.5;
    clip.duration = 3.0;
    clip.in_point = 0.5;
    clip.out_point = 3.5;
    file.project.timeline.duration = 3.5;
    save_project_model(&path, &file).expect("overwrite save_project_model");

    let loaded = load_project_model(&path).expect("reload after resave");
    assert_eq!(loaded.project.name, "Roundtrip API v2");
    assert_eq!(loaded.project.timeline.tracks.len(), 1);
    let clip = &loaded.project.timeline.tracks[0].clips[0];
    assert_eq!(clip.label.as_deref(), Some("rose"));
    assert_eq!(clip.start_time, 0.5);
    assert_eq!(clip.duration, 3.0);
    assert_eq!(loaded.project.timeline.duration, 3.5);
    assert_eq!(loaded, file);
}
