//! Shared editing, the project watcher, suggestions in export, and contact sheets.

use crate::export_tests::{clip, decode, decode_image, make_source, open_with, Src, BAR};
use crate::frames::{self, Source};
use crate::project;
use crate::store;
use crate::tests::{new_core, s, tools};
use crate::types::*;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn fake_video(name: &str) -> Video {
    Video {
        id: uuid::Uuid::new_v4().to_string(),
        path: format!("/nonexistent/{name}"),
        file_name: name.into(),
        duration: 100.0,
        width: 320,
        height: 240,
        fps: 30.0,
        variable_frame_rate: false,
        hdr: false,
        has_audio: false,
        codec: "h264".into(),
    }
}

fn bare_project(dir: &Path) -> Project {
    let mut p = project::new_project("p");
    p.videos.push(fake_video("a.mp4"));
    project::save(dir, &p).unwrap();
    p
}

#[test]
fn old_project_files_load_with_defaults() {
    let d = tempfile::tempdir().unwrap();
    let old = r#"{"version":1,"id":"p1","name":"Old","brief":"b","videos":[
      {"id":"v1","path":"/a.mp4","fileName":"a.mp4","duration":10.0,"width":2,"height":2,"fps":30.0,
       "variableFrameRate":false,"hdr":false,"hasAudio":false,"codec":"h264"}],
      "clips":[{"id":"c1","videoId":"v1","start":1.0,"end":2.0,"description":"x","tags":[],"mustUse":false,"keepAudio":false}]}"#;
    std::fs::write(d.path().join("project.json"), old).unwrap();
    let p = project::load(d.path()).unwrap();
    assert_eq!(p.revision, 0);
    assert_eq!((p.clips[0].status, p.clips[0].created_by), (ClipStatus::Accepted, Creator::Person));
    // The first save by the new code raises the revision and writes the new fields.
    let m = store::mutate(d.path(), None, |p| {
        p.brief = "new".into();
        Ok(())
    })
    .unwrap();
    assert_eq!(m.project.revision, 1);
    let j: serde_json::Value = serde_json::from_slice(&std::fs::read(d.path().join("project.json")).unwrap()).unwrap();
    assert_eq!(j["revision"], 1);
    assert_eq!(j["clips"][0]["status"], "accepted");
    assert_eq!(j["clips"][0]["createdBy"], "person");
}

#[test]
fn many_threads_editing_lose_nothing() {
    let d = tempfile::tempdir().unwrap();
    let p = bare_project(d.path());
    let vid = p.videos[0].id.clone();
    let dir = Arc::new(d.path().to_path_buf());
    let handles: Vec<_> = (0..8)
        .map(|t| {
            let (dir, vid) = (dir.clone(), vid.clone());
            std::thread::spawn(move || {
                for i in 0..10 {
                    store::mutate(&dir, None, |p| {
                        p.clips.push(Clip {
                            id: format!("t{t}-{i}"),
                            video_id: vid.clone(),
                            start: 0.0,
                            end: 1.0,
                            description: "d".into(),
                            tags: vec![],
                            must_use: false,
                            keep_audio: false,
                            status: ClipStatus::Suggested,
                            created_by: Creator::Agent,
                        });
                        Ok(())
                    })
                    .unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let p = project::load(d.path()).unwrap();
    assert_eq!(p.clips.len(), 80);
    assert_eq!(p.revision, 80);
}

#[test]
fn a_held_lock_gives_a_readable_error_and_a_no_op_does_not_bump_the_revision() {
    let d = tempfile::tempdir().unwrap();
    bare_project(d.path());
    let m = store::mutate(d.path(), None, |_| Ok(())).unwrap();
    assert_eq!(m.project.revision, 0, "nothing changed, nothing saved");
    let held = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(d.path().join(".lock")).unwrap();
    held.lock().unwrap();
    let started = Instant::now();
    let err = store::lock_file(&d.path().join(".lock"), Duration::from_millis(200), "busy now").unwrap_err();
    assert_eq!(err, "busy now");
    assert!(started.elapsed() < Duration::from_secs(2));
    drop(held);
    assert!(store::mutate(d.path(), None, |_| Ok(())).is_ok());
}

#[test]
fn a_released_lock_is_free_at_once_while_other_processes_start() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("lock");
    let stop = AtomicBool::new(false);
    let busy = std::thread::scope(|sc| {
        for _ in 0..4 {
            sc.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let _ = std::process::Command::new("/usr/bin/true").status();
                }
            });
        }
        let end = std::time::Instant::now() + Duration::from_secs(2);
        let mut busy = 0;
        while std::time::Instant::now() < end {
            busy += crate::store::lock_file(&path, Duration::ZERO, "busy").is_err() as u32;
        }
        stop.store(true, Ordering::Relaxed);
        busy
    });
    assert_eq!(busy, 0, "a starting process kept the released lock");
}

#[test]
fn change_clips_merges_by_clip_and_validates_only_the_result() {
    let d = tempfile::tempdir().unwrap();
    let clip_file = crate::tests::base_clip(d.path(), "a.mp4");
    let (_h, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&clip_file]);
    let v = &vids[0];
    let (a, b) = (clip(v, 0.0, 1.0, "a"), clip(v, 1.0, 2.0, "b"));
    core.change_clips(vec![a.clone(), b.clone()], vec![]).unwrap();
    // Another writer edits b, deletes nothing, and adds c.
    let c = Clip { status: ClipStatus::Suggested, created_by: Creator::Agent, ..clip(v, 2.0, 2.5, "c") };
    store::mutate(&pdir, None, |p| {
        p.clips[1].description = "b by agent".into();
        p.clips.push(c.clone());
        Ok(())
    })
    .unwrap();
    // The person edits only a. b's agent edit and c survive; a keeps its position.
    let mut a2 = a.clone();
    a2.description = "a edited".into();
    let p = core.change_clips(vec![a2], vec![]).unwrap();
    let names: Vec<&str> = p.clips.iter().map(|c| c.description.as_str()).collect();
    assert_eq!(names, ["a edited", "b by agent", "c"]);
    // A new clip appends; deleting an unknown id is fine.
    let p = core.change_clips(vec![clip(v, 2.6, 2.9, "d")], vec!["no-such-clip".into()]).unwrap();
    assert_eq!(p.clips.last().unwrap().description, "d");
    // A delete and an edit of the same clip: delete wins for the person's own id.
    let p = core.change_clips(vec![], vec![b.id.clone()]).unwrap();
    assert!(p.clips.iter().all(|c| c.id != b.id));
    // An upsert whose video is gone is an error and changes nothing.
    let before = project::load(&pdir).unwrap();
    let ghost = Clip { video_id: "gone".into(), ..clip(v, 0.0, 1.0, "ghost") };
    assert!(core.change_clips(vec![ghost], vec![]).is_err());
    // Validation covers the result: a bad range is refused whole.
    assert!(core.change_clips(vec![clip(v, 2.0, 1.0, "bad"), clip(v, 0.0, 0.5, "fine")], vec![]).is_err());
    assert_eq!(project::load(&pdir).unwrap(), before);
    core.shutdown();
}

fn wait_for(secs: u64, what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn the_watcher_reports_outside_changes_once_and_survives_a_bad_file() {
    let d = tempfile::tempdir().unwrap();
    let a = crate::tests::base_clip(d.path(), "a.mp4");
    let b = crate::tests::base_clip(d.path(), "b.mp4");
    let (host, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&a]);
    core.check_disk();
    assert!(host.changes.lock().unwrap().is_empty(), "nothing changed yet");

    // Another process adds a video and a suggested clip.
    let tl = tools();
    let probed = crate::tools::probe_file(&tl, &b.canonicalize().unwrap()).unwrap().video;
    let newv = probed.clone();
    store::mutate(&pdir, None, |p| {
        p.videos.push(newv.clone());
        p.clips.push(Clip { status: ClipStatus::Suggested, created_by: Creator::Agent, ..clip(&vids[0], 0.0, 1.0, "from agent") });
        Ok(())
    })
    .unwrap();
    core.check_disk();
    core.check_disk();
    {
        let ev = host.changes.lock().unwrap();
        assert_eq!(ev.len(), 1, "one event for one outside change");
        assert_eq!(ev[0].project.revision, 2, "import was revision 1");
        assert_eq!(ev[0].project_id, ev[0].project.id);
        assert_eq!((ev[0].project.videos.len(), ev[0].project.clips.len()), (2, 1));
    }
    // The new video got a status and a preview through the usual queue.
    wait_for(120, "the new video's preview", || {
        matches!(core.preview_statuses().get(&probed.id), Some(VideoStatus::Ready { .. }))
    });

    // A missing, corrupt or foreign project file is ignored, and the project stays open.
    let file = pdir.join("project.json");
    let saved = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    core.check_disk();
    std::fs::write(&file, b"{ not json").unwrap();
    core.check_disk();
    std::fs::write(&file, saved.replace_id()).unwrap();
    core.check_disk();
    assert_eq!(host.changes.lock().unwrap().len(), 1, "no events while the file was bad or foreign");
    std::fs::write(&file, &saved).unwrap();
    store::mutate(&pdir, None, |p| {
        p.brief = "later".into();
        Ok(())
    })
    .unwrap();
    core.check_disk();
    assert_eq!(host.changes.lock().unwrap().len(), 2, "still watching after the file came back");

    // An outside removal drops the video from the queue.
    store::mutate(&pdir, None, |p| {
        p.clips.clear();
        p.videos.retain(|v| v.id != probed.id);
        Ok(())
    })
    .unwrap();
    core.check_disk();
    assert!(!core.preview_statuses().contains_key(&probed.id));
    core.shutdown();
}

trait ReplaceId {
    fn replace_id(&self) -> Vec<u8>;
}

impl ReplaceId for Vec<u8> {
    /// The same file with a different project id, as if another project were put in its place.
    fn replace_id(&self) -> Vec<u8> {
        let mut v: serde_json::Value = serde_json::from_slice(self).unwrap();
        v["id"] = "someone-else".into();
        v["revision"] = 99.into();
        serde_json::to_vec(&v).unwrap()
    }
}

#[test]
fn an_app_save_that_finds_newer_outside_changes_announces_the_whole_project() {
    let d = tempfile::tempdir().unwrap();
    let a = crate::tests::base_clip(d.path(), "a.mp4");
    let b = crate::tests::base_clip(d.path(), "b.mp4");
    let (host, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&a]);
    store::mutate(&pdir, None, |p| {
        p.clips.push(Clip { status: ClipStatus::Suggested, created_by: Creator::Agent, ..clip(&vids[0], 0.0, 1.0, "agent clip") });
        Ok(())
    })
    .unwrap();
    // The app's own import notices the newer revision and sends everything, clips included.
    let r = core.import_videos(&[s(&b).to_owned()]).unwrap();
    assert_eq!(r.added.len(), 1);
    {
        let ev = host.changes.lock().unwrap();
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].project.clips.len(), 1, "the agent's clip reaches the UI");
        assert_eq!(ev[0].project.videos.len(), 2);
        assert_eq!(ev[0].project.revision, 3);
    }
    // A save with nothing newer outside sends no event; the reply is enough.
    core.save_details("Name", "brief").unwrap();
    assert_eq!(host.changes.lock().unwrap().len(), 1);
    // The same for remove_video.
    store::mutate(&pdir, None, |p| {
        p.brief = "x".into();
        Ok(())
    })
    .unwrap();
    core.remove_video(&r.added[0].id).unwrap();
    assert_eq!(host.changes.lock().unwrap().len(), 2);
    core.shutdown();
}

#[test]
fn a_late_save_never_lands_in_another_project() {
    let d = tempfile::tempdir().unwrap();
    let a = crate::tests::base_clip(d.path(), "a.mp4");
    let (_h, core) = new_core();
    let (pa, vids) = open_with(&core, d.path(), &[&a]);
    let before = project::load(&pa).unwrap();
    let late = clip(&vids[0], 0.0, 1.0, "late save from project A's window");
    core.create_project(s(d.path()), "second").unwrap();
    assert!(core.change_clips(vec![late], vec![]).is_err(), "A's video does not exist in B");
    assert!(core.save_details("Hijack", "x").is_ok(), "details go to the open project, B");
    assert_eq!(project::load(&pa).unwrap(), before, "project A is untouched");
    core.shutdown();
}

#[test]
fn export_takes_accepted_clips_only_and_counts_the_rest() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "a.mp4", Src { rate: "30", secs: 4, ..Default::default() });
    let (_h, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&src]);
    let v = &vids[0];
    let sugg = Clip { status: ClipStatus::Suggested, created_by: Creator::Agent, ..clip(v, 2.0, 3.0, "suggested one") };
    core.change_clips(vec![sugg.clone()], vec![]).unwrap();
    let e = core.export_handoff().unwrap_err();
    assert!(e.contains("no accepted clips") && e.contains("1 suggested clip was not counted"), "{e}");
    assert!(!pdir.join("handoff").exists());
    core.change_clips(vec![clip(v, 0.0, 1.0, "accepted one")], vec![]).unwrap();
    let r = core.export_handoff().unwrap();
    assert_eq!((r.clip_count, r.suggestions_left_out), (1, 1));
    let j: serde_json::Value = serde_json::from_slice(&std::fs::read(pdir.join("handoff/clips.json")).unwrap()).unwrap();
    assert_eq!(j["clips"].as_array().unwrap().len(), 1);
    assert_eq!(j["clips"][0]["description"], "accepted one");
    // Accepting the suggestion (as the person would, via an upsert) includes it next time.
    core.change_clips(vec![Clip { status: ClipStatus::Accepted, ..sugg }], vec![]).unwrap();
    assert_eq!(core.export_handoff().unwrap().clip_count, 2);
    core.shutdown();
}

#[test]
fn two_exporters_cannot_run_at_once_and_the_loser_deletes_nothing() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "a.mp4", Src { rate: "30", secs: 3, ..Default::default() });
    let (_h, core) = new_core();
    let (pdir, vids) = open_with(&core, d.path(), &[&src]);
    core.change_clips(vec![clip(&vids[0], 0.0, 1.0, "one")], vec![]).unwrap();
    // Another process (the agent tool) is exporting: it holds the export lock and has a live temp folder.
    let other = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(pdir.join(".export.lock")).unwrap();
    other.lock().unwrap();
    let live = pdir.join("handoff.tmp-live");
    std::fs::create_dir_all(live.join("assets")).unwrap();
    let e = core.export_handoff().unwrap_err();
    assert!(e.contains("Another export"), "{e}");
    assert!(live.join("assets").is_dir(), "the other export's temp folder must survive");
    drop(other);
    core.export_handoff().unwrap();
    assert!(!live.exists(), "with no export running, stale folders are cleaned");
    // The project lock is a different file: editing works while an export holds its own lock.
    assert_ne!(store::LOCK_FILE, store::EXPORT_LOCK_FILE);
    core.shutdown();
}

#[test]
fn cli_launch_detection() {
    use std::ffi::OsString;
    let a = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
    assert!(crate::cli::is_cli(&a(&["cliptagger", "show", "--project", "x"])));
    assert!(crate::cli::is_cli(&a(&["cliptagger", "--help"])));
    assert!(crate::cli::is_cli(&a(&["cliptagger", "--project", "x", "show"])));
    assert!(crate::cli::is_cli(&a(&["cliptagger", "--project=x", "show"])));
    assert!(crate::cli::is_cli(&a(&["cliptagger", "clip", "add"])));
    assert!(crate::cli::is_cli(&a(&["cliptagger", "exprot", "--project", "x"])), "a typo must not open a window");
    assert!(crate::cli::is_cli(&a(&["cliptagger", "--version"])));
    assert!(!crate::cli::is_cli(&a(&["cliptagger"])));
    assert!(!crate::cli::is_cli(&a(&["cliptagger", "-psn_0_12345"])));
    assert!(!crate::cli::is_cli(&a(&["cliptagger", "-NSDocumentRevisionsDebugMode", "YES"])));
    assert!(!crate::cli::is_cli(&a(&["cliptagger", "/Users/x/some.mov"])));
}

fn tile_index(img: &[u8], sheet_w: usize, tile_x: usize, tile_y: usize, tw: usize, th: usize) -> u32 {
    (0..10)
        .map(|b| {
            let x = tile_x + (b * BAR + BAR / 2) * tw / 320;
            let y = tile_y + th / 2;
            ((img[y * sheet_w + x] > 128) as u32) << b
        })
        .sum()
}

fn check_sheets(res: &frames::FramesResult, src: &crate::export_tests::Decoded, v: &Video, wanted: &[f64], tol: f64) {
    let (tw, th, _) = frames::tile_size(v);
    let mut seen = 0;
    for sheet in &res.sheets {
        assert!(sheet.width <= frames::SHEET_WIDTH && sheet.tiles.len() <= frames::MAX_TILES_PER_SHEET);
        let img = decode_image(Path::new(&sheet.file), sheet.width, sheet.height);
        for t in &sheet.tiles {
            let want = wanted[t.tile - 1];
            assert!((t.requested - want).abs() < 1e-6);
            let expect = src.pts.iter().rposition(|p| *p <= want + 1e-3).unwrap_or(0);
            assert!((t.time - src.pts[expect]).abs() < tol, "tile {} time {} vs real {} (asked {want})", t.tile, t.time, src.pts[expect]);
            let x = frames::GAP + (t.column - 1) * (tw + frames::GAP);
            let y = frames::GAP + (t.row - 1) * (th + frames::LABEL_H + frames::GAP);
            let got = tile_index(&img, sheet.width, x, y, tw, th);
            assert_eq!(got, src.idx(expect, crate::export_tests::Mode::X), "tile {} shows the wrong frame (asked {want}, time {})", t.tile, t.time);
            seen += 1;
        }
    }
    assert_eq!(seen, wanted.len());
}

#[test]
fn contact_sheet_times_are_the_real_frame_times() {
    let cases = [
        ("cfr", Src { rate: "30", secs: 6, ..Default::default() }),
        ("ntsc", Src { rate: "30000/1001", secs: 6, ..Default::default() }),
        ("vfr", Src { rate: "30", secs: 8, vfr: true, ..Default::default() }),
        ("off", Src { rate: "30", secs: 6, offset: Some(2.5), ..Default::default() }),
    ];
    for (name, o) in cases {
        let d = tempfile::tempdir().unwrap();
        let ext = if o.offset.is_some() { "mkv" } else { "mp4" };
        let src = make_source(d.path(), &format!("{name}.{ext}"), o);
        let (_h, core) = new_core();
        let (pdir, vids) = open_with(&core, d.path(), &[&src]);
        let v = &vids[0];
        let sd = decode(&src, 320, 240);
        // Between frames, at the start, at the very end and a hair past it.
        let wanted: Vec<f64> = vec![0.0, 0.016, 1.234, 2.5, 3.99, v.duration - 0.01, v.duration, v.duration + 0.3];
        let times = frames::plan_times(&frames::Select::At(wanted.clone()), v.duration).unwrap();
        let tl = tools();
        let source = Source { file: src.clone(), video_index: 0, hdr: None, read_from: "source" };
        let out = d.path().join("out");
        let res = frames::make_sheets(&tl, &source, v, &times, &out).unwrap();
        check_sheets(&res, &sd, v, &wanted, 1e-5);
        // A second call writes different files.
        let res2 = frames::make_sheets(&tl, &source, v, &times[..2], &out).unwrap();
        assert_ne!(res.sheets[0].file, res2.sheets[0].file);
        // And once the preview is ready it is what gets read.
        wait_for(120, "preview", || matches!(core.preview_statuses().get(&v.id), Some(VideoStatus::Ready { .. })));
        let ps = frames::pick_source(&tl, &pdir, v).unwrap();
        assert_eq!(ps.read_from, "preview");
        let res3 = frames::make_sheets(&tl, &ps, v, &times, &out).unwrap();
        check_sheets(&res3, &sd, v, &wanted, 2e-3);
        core.shutdown();
    }
}

#[test]
fn contact_sheets_split_at_twelve_and_portrait_uses_more_columns() {
    let d = tempfile::tempdir().unwrap();
    let src = make_source(d.path(), "rot.mp4", Src { rate: "30", secs: 6, rotate: true, ..Default::default() });
    let (_h, core) = new_core();
    let (_pdir, vids) = open_with(&core, d.path(), &[&src]);
    let v = &vids[0];
    assert!(v.height > v.width);
    let times = frames::plan_times(&frames::Select::Every(0.25), v.duration).unwrap();
    assert!(times.len() > 12);
    let source = Source { file: src.clone(), video_index: 0, hdr: None, read_from: "source" };
    let res = frames::make_sheets(&tools(), &source, v, &times, &d.path().join("o")).unwrap();
    assert_eq!(res.sheets.len(), times.len().div_ceil(12));
    assert_eq!(res.sheets[0].tiles.len(), 12);
    let cols = res.sheets[0].tiles.iter().map(|t| t.column).max().unwrap();
    assert_eq!(cols, 6);
    assert!(res.sheets.iter().all(|s| s.width <= 1600 && Path::new(&s.file).is_file()));
    core.shutdown();
}

