//! The real binary: every command's JSON and exit code, lock contention between processes,
//! all-or-nothing apply, suggestion rules, export, Ctrl-C.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_cliptagger");

fn ffmpeg_path() -> PathBuf {
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        let p = Path::new(d).join("ffmpeg");
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("ffmpeg")
}

fn ffmpeg(args: &[&str]) {
    let o = Command::new(ffmpeg_path()).args(["-y", "-hide_banner", "-loglevel", "error"]).args(args).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn video(dir: &Path, name: &str, secs: u32) -> PathBuf {
    let p = dir.join(name);
    ffmpeg(&[
        "-f", "lavfi", "-i", &format!("testsrc=size=320x180:rate=30:duration={secs}"),
        "-f", "lavfi", "-i", &format!("sine=frequency=440:duration={secs}"),
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", p.to_str().unwrap(),
    ]);
    p
}

fn new_project(dir: &Path) -> PathBuf {
    let p = dir.join("proj");
    std::fs::create_dir_all(&p).unwrap();
    let json = json!({"version":1,"id":"p-1","name":"Test","brief":"","revision":0,"videos":[],"clips":[]});
    std::fs::write(p.join("project.json"), json.to_string()).unwrap();
    p
}

struct Run {
    out: Output,
}

impl Run {
    fn code(&self) -> i32 {
        self.out.status.code().unwrap_or(-1)
    }
    /// stdout must be exactly one JSON object.
    fn json(&self) -> Value {
        let text = String::from_utf8_lossy(&self.out.stdout).into_owned();
        assert_eq!(text.trim_end().lines().count(), 1, "stdout must be one line of JSON, got: {text:?}");
        let v: Value = serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {text:?}"));
        assert!(v.is_object());
        v
    }
    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.out.stderr).into_owned()
    }
}

fn cli(args: &[&str]) -> Run {
    Run { out: Command::new(BIN).args(args).stdin(Stdio::null()).output().unwrap() }
}

fn cli_p(project: &Path, args: &[&str]) -> Run {
    let mut a: Vec<&str> = args.to_vec();
    a.extend(["--project", project.to_str().unwrap()]);
    cli(&a)
}

fn ok(r: Run) -> Value {
    assert_eq!(r.code(), 0, "stderr: {} stdout: {:?}", r.stderr(), String::from_utf8_lossy(&r.out.stdout));
    r.json()
}

fn disk(project: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(project.join("project.json")).unwrap()).unwrap()
}

fn with_video(d: &Path, secs: u32) -> (PathBuf, String) {
    let p = new_project(d);
    let v = video(d, "shot.mp4", secs);
    let r = ok(cli_p(&p, &["import", v.to_str().unwrap()]));
    let id = r["added"][0]["id"].as_str().unwrap().to_owned();
    (p, id)
}

#[test]
fn usage_errors_are_json_with_exit_2_and_help_is_text() {
    for args in [
        vec!["show"],
        vec!["clip", "add", "--project", "/tmp"],
        vec!["clip", "frobnicate", "--project", "/tmp"],
        vec!["frames", "--project", "/tmp"],
        vec!["export", "--bogus"],
        vec!["exprot", "--project", "/tmp"],
        vec!["--bogus"],
        vec!["frames", "x", "--project", "/tmp", "--every", "1", "--at", "1"],
    ] {
        let r = cli(&args);
        assert_eq!(r.code(), 2, "{args:?}");
        assert!(r.json()["error"].as_str().is_some_and(|e| !e.is_empty()), "{args:?}");
    }
    for args in [vec!["--help"], vec!["show", "--help"], vec!["clip", "--help"], vec!["clip", "add", "--help"], vec!["frames", "--help"], vec!["clip", "apply", "--help"]] {
        let r = cli(&args);
        assert_eq!(r.code(), 0, "{args:?}");
        let text = String::from_utf8_lossy(&r.out.stdout);
        assert!(text.contains("Usage"), "{args:?}: {text}");
    }
}

#[test]
fn version_is_the_package_version() {
    for flag in ["--version", "-V"] {
        let r = cli(&[flag]);
        assert_eq!(r.code(), 0);
        assert_eq!(String::from_utf8_lossy(&r.out.stdout).trim(), concat!("cliptagger ", env!("CARGO_PKG_VERSION")));
    }
}

#[test]
fn bad_project_is_exit_1_json() {
    let d = tempfile::tempdir().unwrap();
    let r = cli_p(&d.path().join("nope"), &["show"]);
    assert_eq!(r.code(), 1);
    assert!(r.json()["error"].as_str().unwrap().contains("cannot be opened"));
    let r = cli_p(d.path(), &["show"]);
    assert_eq!(r.code(), 1);
    assert!(r.json()["error"].as_str().unwrap().contains("not a ClipTagger project"));
    std::fs::write(d.path().join("project.json"), r#"{"version":7,"id":"x","name":"n"}"#).unwrap();
    let r = cli_p(d.path(), &["brief", "x"]);
    assert_eq!(r.code(), 1);
    assert!(r.json()["error"].as_str().unwrap().contains("newer or unknown version"));
    assert!(std::fs::read_to_string(d.path().join("project.json")).unwrap().contains("\"version\":7"));
}

#[test]
fn show_import_and_video_lookup() {
    let d = tempfile::tempdir().unwrap();
    let (p, id) = with_video(d.path(), 3);
    let shown = ok(cli_p(&p, &["show"]));
    assert_eq!(shown["project"]["name"], "Test");
    assert_eq!(shown["project"]["revision"], 1);
    assert_eq!(shown["project"]["videos"][0]["id"], id.as_str());
    assert_eq!(shown["counts"], json!({"clips":0,"accepted":0,"suggested":0}));
    // Importing the same file again adds nothing; a bad file is listed, not fatal.
    let junk = d.path().join("notes.txt");
    std::fs::write(&junk, "hi").unwrap();
    let r = ok(cli_p(&p, &["import", d.path().join("shot.mp4").to_str().unwrap(), junk.to_str().unwrap()]));
    assert_eq!(r["added"], json!([]));
    assert_eq!(r["failed"].as_array().unwrap().len(), 1);
    assert_eq!(disk(&p)["revision"], 1, "nothing added, nothing saved");
    // By file name and by id; unknown and ambiguous names are errors that say so.
    ok(cli_p(&p, &["clip", "add", "--video", "shot.mp4", "--start", "0", "--end", "1", "--description", "a"]));
    let r = cli_p(&p, &["clip", "add", "--video", "nope.mp4", "--start", "0", "--end", "1", "--description", "a"]);
    assert_eq!(r.code(), 1);
    assert!(r.json()["error"].as_str().unwrap().contains("shot.mp4"));
}

#[test]
fn clip_add_defaults_and_times() {
    let d = tempfile::tempdir().unwrap();
    let (p, id) = with_video(d.path(), 3);
    let r = ok(cli_p(&p, &["clip", "add", "--video", &id, "--start", "0:00.500", "--end", "1.5", "--description", "-leading dash", "--tags", "a, b,,c", "--must-use"]));
    let c = &r["clip"];
    assert_eq!((c["status"].as_str(), c["createdBy"].as_str()), (Some("suggested"), Some("agent")));
    assert_eq!((c["start"].as_f64(), c["end"].as_f64()), (Some(0.5), Some(1.5)));
    assert_eq!(c["tags"], json!(["a", "b", "c"]));
    assert_eq!((c["mustUse"].as_bool(), c["keepAudio"].as_bool()), (Some(true), Some(false)));
    assert_eq!(c["description"], "-leading dash");
    let acc = ok(cli_p(&p, &["clip", "add", "--video", &id, "--start", "1", "--end", "2", "--description", "b", "--accept", "--keep-audio"]));
    assert_eq!(acc["clip"]["status"], "accepted");
    assert_eq!(acc["clip"]["createdBy"], "agent");
    assert_eq!(acc["revision"], 3);
    // Invalid ranges are refused and nothing is saved.
    for (s, e) in [("2", "1"), ("0", "99"), ("1", "1")] {
        let bad = cli_p(&p, &["clip", "add", "--video", &id, "--start", s, "--end", e, "--description", "x"]);
        assert_eq!(bad.code(), 1, "{s} {e}");
        assert!(bad.json()["error"].is_string());
    }
    assert_eq!(disk(&p)["revision"], 3);
}

#[test]
fn clip_edit_distinguishes_omitted_from_false_and_empty() {
    let d = tempfile::tempdir().unwrap();
    let (p, id) = with_video(d.path(), 3);
    let r = ok(cli_p(&p, &["clip", "add", "--video", &id, "--start", "0", "--end", "1", "--description", "orig", "--tags", "x,y", "--must-use", "--keep-audio"]));
    let cid = r["clip"]["id"].as_str().unwrap().to_owned();
    // Only the description changes; everything else, status included, stays.
    let e = ok(cli_p(&p, &["clip", "edit", &cid, "--description", "new text"]));
    let c = &e["clip"];
    assert_eq!(c["description"], "new text");
    assert_eq!(c["tags"], json!(["x", "y"]));
    assert_eq!((c["mustUse"].as_bool(), c["keepAudio"].as_bool()), (Some(true), Some(true)));
    assert_eq!((c["status"].as_str(), c["createdBy"].as_str()), (Some("suggested"), Some("agent")));
    // false really sets false; an empty tag list clears; an empty description is allowed.
    let e = ok(cli_p(&p, &["clip", "edit", &cid, "--must-use", "false", "--tags", "", "--description", "", "--end", "2"]));
    let c = &e["clip"];
    assert_eq!((c["mustUse"].as_bool(), c["keepAudio"].as_bool()), (Some(false), Some(true)));
    assert_eq!((c["tags"].clone(), c["description"].as_str(), c["end"].as_f64()), (json!([]), Some(""), Some(2.0)));
    assert_eq!(c["status"], "suggested", "an edit never accepts");
    // --accept accepts; the video cannot change; nothing to change and unknown ids are errors.
    assert_eq!(ok(cli_p(&p, &["clip", "edit", &cid, "--accept"]))["clip"]["status"], "accepted");
    let r = cli_p(&p, &["clip", "edit", &cid, "--video", &id]);
    assert_eq!(r.code(), 1);
    assert!(r.json()["error"].as_str().unwrap().contains("cannot be changed"));
    assert_eq!(cli_p(&p, &["clip", "edit", &cid]).code(), 1);
    assert_eq!(cli_p(&p, &["clip", "edit", "nope", "--accept"]).code(), 1);
    // Editing to an invalid range is refused.
    assert_eq!(cli_p(&p, &["clip", "edit", &cid, "--start", "5"]).code(), 1);
    assert_eq!(disk(&p)["clips"][0]["start"], 0.0);
}

#[test]
fn delete_needs_force_for_accepted_clips_and_is_all_or_nothing() {
    let d = tempfile::tempdir().unwrap();
    let (p, id) = with_video(d.path(), 3);
    let add = |desc: &str, accept: bool| {
        let mut a = vec!["clip", "add", "--video", &id, "--start", "0", "--end", "1", "--description", desc];
        if accept {
            a.push("--accept");
        }
        ok(cli_p(&p, &a))["clip"]["id"].as_str().unwrap().to_owned()
    };
    let (s1, s2, acc) = (add("s1", false), add("s2", false), add("acc", true));
    let r = cli_p(&p, &["clip", "delete", &s1, &acc]);
    assert_eq!(r.code(), 1);
    assert!(r.json()["error"].as_str().unwrap().contains("--force"));
    assert_eq!(disk(&p)["clips"].as_array().unwrap().len(), 3, "nothing deleted");
    assert_eq!(cli_p(&p, &["clip", "delete", &s1, "missing-id"]).code(), 1);
    assert_eq!(disk(&p)["clips"].as_array().unwrap().len(), 3);
    ok(cli_p(&p, &["clip", "delete", &s1, &s2]));
    assert_eq!(disk(&p)["clips"].as_array().unwrap().len(), 1);
    let r = ok(cli_p(&p, &["clip", "delete", &acc, "--force"]));
    assert_eq!(r["deleted"], json!([acc]));
    assert_eq!(disk(&p)["clips"], json!([]));
}

#[test]
fn apply_is_all_or_nothing_and_reads_stdin() {
    let d = tempfile::tempdir().unwrap();
    let (p, id) = with_video(d.path(), 3);
    let first = ok(cli_p(&p, &["clip", "add", "--video", &id, "--start", "0", "--end", "1", "--description", "one", "--tags", "t"]));
    let cid = first["clip"]["id"].as_str().unwrap().to_owned();
    let rev = disk(&p)["revision"].as_u64().unwrap();
    let file = d.path().join("batch.json");
    // The third item is invalid: nothing from this file may be saved.
    let bad = json!([
        {"id": cid, "description": "changed"},
        {"video": "shot.mp4", "start": "0:01.0", "end": 2, "description": "two"},
        {"video": "shot.mp4", "start": 2, "end": 1, "description": "backwards"},
    ]);
    std::fs::write(&file, bad.to_string()).unwrap();
    let r = cli_p(&p, &["clip", "apply", file.to_str().unwrap()]);
    assert_eq!(r.code(), 1);
    assert!(r.json()["error"].is_string());
    let after = disk(&p);
    assert_eq!(after["revision"].as_u64().unwrap(), rev);
    assert_eq!(after["clips"].as_array().unwrap().len(), 1);
    assert_eq!(after["clips"][0]["description"], "one");
    // Typos in a field name are caught rather than ignored.
    std::fs::write(&file, r#"[{"video":"shot.mp4","start":0,"end":1,"descripton":"x"}]"#).unwrap();
    assert_eq!(cli_p(&p, &["clip", "apply", file.to_str().unwrap()]).code(), 1);
    // A good batch from stdin: one revision for the whole batch.
    let good = json!({"clips": [
        {"id": cid, "description": "changed", "tags": [], "mustUse": true},
        {"video": id, "start": "0:01.0", "end": 2, "description": "two", "tags": ["a"], "accept": true},
    ]});
    let mut child = Command::new(BIN)
        .args(["clip", "apply", "-", "--project", p.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), good.to_string().as_bytes()).unwrap();
    let r = Run { out: child.wait_with_output().unwrap() };
    let v = ok(r);
    assert_eq!(v["edited"], json!([cid]));
    assert_eq!(v["added"].as_array().unwrap().len(), 1);
    let after = disk(&p);
    assert_eq!(after["revision"].as_u64().unwrap(), rev + 1);
    assert_eq!(after["clips"][0]["description"], "changed");
    assert_eq!(after["clips"][0]["status"], "suggested", "an edit does not accept");
    assert_eq!(after["clips"][0]["tags"], json!([]));
    assert_eq!((after["clips"][1]["status"].as_str(), after["clips"][1]["start"].as_f64()), (Some("accepted"), Some(1.0)));
}

#[test]
fn brief_and_export_leave_suggestions_out() {
    let d = tempfile::tempdir().unwrap();
    let (p, id) = with_video(d.path(), 3);
    let r = ok(cli_p(&p, &["brief", "--make it punchy"]));
    assert_eq!(r["brief"], "--make it punchy");
    assert_eq!(disk(&p)["brief"], "--make it punchy");
    ok(cli_p(&p, &["clip", "add", "--video", &id, "--start", "0", "--end", "1", "--description", "suggested only"]));
    let r = cli_p(&p, &["export"]);
    assert_eq!(r.code(), 1);
    let e = r.json()["error"].as_str().unwrap().to_owned();
    assert!(e.contains("no accepted clips") && e.contains("1 suggested clip was not counted"), "{e}");
    ok(cli_p(&p, &["clip", "add", "--video", &id, "--start", "1", "--end", "2", "--description", "good one", "--accept"]));
    let r = cli_p(&p, &["export"]);
    assert!(r.stderr().contains("Clip 1 of 1: good one"), "{}", r.stderr());
    let v = ok(r);
    assert_eq!((v["clipCount"].as_u64(), v["suggestionsLeftOut"].as_u64()), (Some(1), Some(1)));
    let clips: Value = serde_json::from_slice(&std::fs::read(p.join("handoff/clips.json")).unwrap()).unwrap();
    assert_eq!(clips["clips"].as_array().unwrap().len(), 1);
    assert_eq!(clips["project"]["brief"], "--make it punchy");
}

#[test]
fn frames_command_writes_sheets_and_refuses_too_many() {
    let d = tempfile::tempdir().unwrap();
    let (p, id) = with_video(d.path(), 4);
    let r = ok(cli_p(&p, &["frames", "shot.mp4", "--at", "0,1.5,0:03.9,4"]));
    let sheet = &r["sheets"][0];
    assert_eq!(sheet["tiles"].as_array().unwrap().len(), 4);
    assert!(Path::new(sheet["file"].as_str().unwrap()).is_file());
    assert!(sheet["file"].as_str().unwrap().contains("cache/frames"));
    let t = &sheet["tiles"][3];
    assert_eq!((t["tile"].as_u64(), t["row"].as_u64(), t["column"].as_u64()), (Some(4), Some(1), Some(4)));
    assert!(t["time"].as_f64().unwrap() <= 4.0 && t["time"].as_f64().unwrap() > 3.9, "{t}");
    // Default: 24 frames in two sheets of 12. A second call never overwrites the first.
    let d1 = ok(cli_p(&p, &["frames", &id]));
    assert_eq!(d1["sheets"].as_array().unwrap().len(), 2);
    assert_eq!(d1["sheets"][0]["tiles"].as_array().unwrap().len(), 12);
    let d2 = ok(cli_p(&p, &["frames", &id]));
    assert_ne!(d1["sheets"][0]["file"], d2["sheets"][0]["file"]);
    let r = ok(cli_p(&p, &["frames", &id, "--from", "1", "--to", "2", "--count", "5", "--out", d.path().join("elsewhere").to_str().unwrap()]));
    assert!(r["sheets"][0]["file"].as_str().unwrap().contains("elsewhere"));
    let r = cli_p(&p, &["frames", &id, "--every", "0.01"]);
    assert_eq!(r.code(), 1);
    assert!(r.json()["error"].as_str().unwrap().contains("too many"));
}

#[test]
fn two_processes_editing_at_once_lose_nothing() {
    let d = tempfile::tempdir().unwrap();
    let (p, id) = with_video(d.path(), 3);
    let workers: Vec<_> = (0..2)
        .map(|w| {
            let (p, id) = (p.clone(), id.clone());
            std::thread::spawn(move || {
                for i in 0..12 {
                    let desc = format!("w{w}-{i}");
                    let r = cli_p(&p, &["clip", "add", "--video", &id, "--start", "0", "--end", "1", "--description", &desc]);
                    assert_eq!(r.code(), 0, "{}", r.stderr());
                    if i % 4 == 0 {
                        let r = cli_p(&p, &["brief", &format!("brief {w}-{i}")]);
                        assert_eq!(r.code(), 0);
                    }
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    let j = disk(&p);
    let mut names: Vec<String> = j["clips"].as_array().unwrap().iter().map(|c| c["description"].as_str().unwrap().to_owned()).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 24, "every add must survive");
    assert_eq!(j["revision"].as_u64().unwrap(), 1 + 24 + 6);
}

#[test]
fn a_busy_lock_is_a_readable_error() {
    let d = tempfile::tempdir().unwrap();
    let (p, _) = with_video(d.path(), 2);
    let held = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(p.join(".lock")).unwrap();
    held.lock().unwrap();
    let started = Instant::now();
    let out = Command::new(BIN)
        .args(["brief", "x", "--project", p.to_str().unwrap()])
        .env("CLIPTAGGER_LOCK_WAIT_MS", "300")
        .output()
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    let r = Run { out };
    assert_eq!(r.code(), 1);
    assert!(r.json()["error"].as_str().unwrap().contains("another program"));
    // Reading never needs the lock.
    assert_eq!(cli_p(&p, &["show"]).code(), 0);
    drop(held);
    assert_eq!(cli_p(&p, &["brief", "x"]).code(), 0);
}

fn pgrep(pattern: &str) -> bool {
    Command::new("pgrep").args(["-f", pattern]).output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn ctrl_c_during_export_leaves_no_ffmpeg_and_no_temp_folder() {
    let d = tempfile::tempdir().unwrap();
    let p = new_project(d.path());
    let long = d.path().join("long.mp4");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30:duration=240", "-c:v", "libx264", "-preset", "ultrafast", "-g", "300", "-pix_fmt", "yuv420p", long.to_str().unwrap()]);
    ok(cli_p(&p, &["import", long.to_str().unwrap()]));
    ok(cli_p(&p, &["clip", "add", "--video", "long.mp4", "--start", "0", "--end", "230", "--description", "long", "--accept"]));
    let child = Command::new(BIN).args(["export", "--project", p.to_str().unwrap()]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let pat = format!("{}/handoff.tmp-", p.canonicalize().unwrap().display());
    let end = Instant::now() + Duration::from_secs(60);
    while !pgrep(&pat) {
        assert!(Instant::now() < end, "ffmpeg never started");
        std::thread::sleep(Duration::from_millis(50));
    }
    let pid = child.id().to_string();
    assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
    let out = child.wait_with_output().unwrap();
    let r = Run { out };
    assert_eq!(r.code(), 1);
    assert_eq!(r.json()["error"], "Export cancelled.");
    assert!(!pgrep(&pat), "ffmpeg still running");
    let names: Vec<String> = std::fs::read_dir(&p).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().all(|n| !n.starts_with("handoff")), "left over: {names:?}");
}

#[test]
fn create_makes_a_project_the_other_commands_can_use() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("Shop Tour");
    let r = ok(cli_p(&p, &["create", "--brief", "A short tour"]));
    assert_eq!(r["dir"].as_str().unwrap(), p.canonicalize().unwrap().to_str().unwrap());
    assert_eq!((&r["project"]["name"], &r["project"]["brief"]), (&json!("Shop Tour"), &json!("A short tour")));
    let v = video(d.path(), "shot.mp4", 1);
    ok(cli_p(&p, &["import", v.to_str().unwrap()]));
    assert_eq!(ok(cli_p(&p, &["show"]))["project"]["videos"].as_array().unwrap().len(), 1);

    // A folder that exists is refused and left as it was, project or not.
    let before = disk(&p);
    let r = cli_p(&p, &["create"]);
    assert_eq!(r.code(), 1);
    assert!(r.json()["error"].as_str().unwrap().contains("already exists"));
    assert_eq!(disk(&p), before);
    for bad in [d.path().join("no/such/parent"), d.path().join(".hidden"), d.path().join("..")] {
        let r = cli_p(&bad, &["create"]);
        assert_eq!(r.code(), 1, "{bad:?}");
        assert!(r.json()["error"].is_string());
    }
    assert!(!d.path().join("no").exists() && !d.path().join(".hidden").exists());
}

#[test]
fn create_takes_a_relative_folder() {
    let d = tempfile::tempdir().unwrap();
    let out = Command::new(BIN).args(["create", "--project", "tour"]).current_dir(d.path()).output().unwrap();
    ok(Run { out });
    assert_eq!(disk(&d.path().join("tour"))["name"], "tour");
}

/// A pipe nobody reads any more, as after `cliptagger show | head -c 1`.
fn closed_pipe() -> Stdio {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    writer.into()
}

#[test]
fn closed_output_does_not_crash_or_stop_the_work() {
    let d = tempfile::tempdir().unwrap();
    let (p, id) = with_video(d.path(), 2);
    ok(cli_p(&p, &["clip", "add", "--video", &id, "--start", "0.2", "--end", "1", "--description", "x", "--accept"]));
    let dir = p.to_str().unwrap();
    for (args, code) in [(vec!["show", "--project", dir], 0), (vec!["--help"], 0), (vec!["show"], 2), (vec!["export", "--project", dir], 0)] {
        let s = Command::new(BIN).args(&args).stdout(closed_pipe()).stderr(closed_pipe()).status().unwrap();
        assert_eq!(s.code(), Some(code), "{args:?}");
    }
    assert!(p.join("handoff/clips.json").exists());
}
