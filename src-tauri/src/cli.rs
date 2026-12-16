//! The command line tool (`cliptagger <command> --project <dir>`): the app's own binary, run
//! without a window. stdout carries exactly one JSON object, always; progress goes to stderr.
//! Nothing here starts Tauri.

use crate::preview::Cancel;
use crate::types::{Clip, ClipStatus, Creator};
use crate::{edit, export, frames, project, store};
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{ErrorKind as IoErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const COMMANDS: [&str; 7] = ["create", "show", "import", "frames", "clip", "brief", "export"];

/// True when the arguments ask for the tool: a known command, `--project` or a help/version flag first.
/// Anything else (a Finder launch passes `-psn_...`) opens the app.
pub fn is_cli(args: &[OsString]) -> bool {
    args.get(1)
        .and_then(|a| a.to_str())
        .is_some_and(|a| COMMANDS.contains(&a) || matches!(a, "--help" | "-h" | "--version" | "-V" | "--project") || a.starts_with("--project="))
}

fn parse_time(s: &str) -> Result<f64, String> {
    let bad = || format!("\"{s}\" is not a time. Use seconds (12.5) or m:ss.mmm (1:02.500).");
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() > 3 {
        return Err(bad());
    }
    let mut total = 0.0;
    for (i, p) in parts.iter().enumerate() {
        let v: f64 = p.parse().map_err(|_| bad())?;
        if !v.is_finite() || v < 0.0 || (i > 0 && v >= 60.0 && i + 1 < parts.len()) {
            return Err(bad());
        }
        total = total * 60.0 + v;
    }
    Ok(total)
}

#[derive(Parser)]
#[command(name = "cliptagger", about = "Tag video clips for an editing agent. Prints one JSON object on stdout.", disable_help_subcommand = true)]
struct Cli {
    /// The project folder.
    #[arg(long, global = true, value_name = "DIR")]
    project: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Make a new project in the folder given by --project, which must not exist yet.
    Create {
        /// What the final video should be.
        #[arg(long, default_value = "", hide_default_value = true, allow_hyphen_values = true)]
        brief: String,
    },
    /// Show the project, brief, videos and clips.
    Show,
    /// Add videos to the project.
    Import {
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Write contact sheet JPEGs of a video.
    Frames(FramesArgs),
    /// Add, edit or delete clips.
    #[command(subcommand)]
    Clip(ClipCmd),
    /// Set the brief.
    Brief {
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
    /// Build the handoff folder from the accepted clips.
    Export,
}

#[derive(Args)]
struct FramesArgs {
    /// Video id or unique file name.
    video: String,
    /// One frame every this many seconds.
    #[arg(long, value_parser = parse_time, conflicts_with_all = ["from", "to", "count", "at"])]
    every: Option<f64>,
    #[arg(long, value_parser = parse_time, requires = "to", conflicts_with = "at")]
    from: Option<f64>,
    #[arg(long, value_parser = parse_time, requires = "from")]
    to: Option<f64>,
    /// Number of frames between --from and --to (default 12).
    #[arg(long, requires = "from")]
    count: Option<usize>,
    /// Exact times, comma separated.
    #[arg(long, value_parser = parse_time, value_delimiter = ',')]
    at: Vec<f64>,
    /// Folder for the sheets (default: <project>/cache/frames).
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Subcommand)]
enum ClipCmd {
    /// Add a clip (a suggestion unless --accept).
    Add {
        #[arg(long)]
        video: String,
        #[arg(long, value_parser = parse_time)]
        start: f64,
        #[arg(long, value_parser = parse_time)]
        end: f64,
        #[arg(long, allow_hyphen_values = true)]
        description: String,
        #[arg(long, allow_hyphen_values = true)]
        tags: Option<String>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        must_use: Option<bool>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        keep_audio: Option<bool>,
        #[arg(long)]
        accept: bool,
    },
    /// Change a clip; only the options given change.
    Edit {
        clip_id: String,
        #[arg(long, hide = true)]
        video: Option<String>,
        #[arg(long, value_parser = parse_time)]
        start: Option<f64>,
        #[arg(long, value_parser = parse_time)]
        end: Option<f64>,
        #[arg(long, allow_hyphen_values = true)]
        description: Option<String>,
        /// Comma separated; an empty value clears the tags.
        #[arg(long, allow_hyphen_values = true)]
        tags: Option<String>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        must_use: Option<bool>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true")]
        keep_audio: Option<bool>,
        /// Accept the clip (an edit alone never changes its status).
        #[arg(long)]
        accept: bool,
    },
    /// Delete suggested clips (accepted ones need --force).
    Delete {
        #[arg(required = true)]
        clip_ids: Vec<String>,
        #[arg(long)]
        force: bool,
    },
    /// Many adds and edits from a JSON file (or - for stdin), all or nothing.
    Apply { file: String },
}

struct Failure {
    message: String,
    code: i32,
}

impl From<String> for Failure {
    fn from(message: String) -> Failure {
        Failure { message, code: 1 }
    }
}

/// Write the answer to stdout and return the exit code. A reader that has gone away (`| head`) is
/// normal; `println!` would panic there, which aborts a release build.
fn answer(text: &str, code: i32) -> i32 {
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != IoErrorKind::BrokenPipe => {
            note(&format!("Could not write the result: {e}"));
            if code == 0 { 1 } else { code }
        }
        _ => code,
    }
}

fn answer_json(v: &Value, code: i32) -> i32 {
    answer(&format!("{v}\n"), code)
}

/// A line on stderr. Nobody listening must not stop the work, least of all while ffmpeg runs.
fn note(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

pub fn run(args: Vec<OsString>) -> i32 {
    let cli = match Cli::try_parse_from(&args) {
        Ok(c) => c,
        Err(e) => {
            use clap::error::ErrorKind;
            if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                return answer(&e.to_string(), 0);
            }
            return answer_json(&json!({ "error": e.to_string().trim() }), 2);
        }
    };
    let outcome = std::panic::catch_unwind(move || dispatch(cli));
    match outcome {
        Ok(Ok(v)) => answer_json(&v, 0),
        Ok(Err(f)) => answer_json(&json!({ "error": f.message }), f.code),
        Err(_) => answer_json(&json!({ "error": "Internal error." }), 1),
    }
}

fn dispatch(cli: Cli) -> Result<Value, Failure> {
    let Some(dir) = cli.project else {
        return Err(Failure { message: "--project <dir> is required.".into(), code: 2 });
    };
    if let Cmd::Create { brief } = &cli.cmd {
        return create(&dir, brief);
    }
    let dir = dir.canonicalize().map_err(|e| format!("The project folder {} cannot be opened: {e}", dir.display()))?;
    match cli.cmd {
        Cmd::Create { .. } => unreachable!("handled above: its folder does not exist yet"),
        Cmd::Show => show(&dir),
        Cmd::Import { files } => import(&dir, &files),
        Cmd::Frames(a) => frames_cmd(&dir, a),
        Cmd::Clip(c) => clip_cmd(&dir, c),
        Cmd::Brief { text } => {
            let m = store::mutate(&dir, None, |p| {
                p.brief = text;
                Ok(())
            })?;
            Ok(json!({ "brief": m.project.brief, "revision": m.project.revision }))
        }
        Cmd::Export => export_cmd(&dir),
    }
}

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, Failure> {
    serde_json::to_value(v).map_err(|e| Failure::from(format!("Could not encode the result: {e}")))
}

fn create(dir: &Path, brief: &str) -> Result<Value, Failure> {
    let name = dir.file_name().and_then(|n| n.to_str()).ok_or_else(|| format!("{} cannot be used as a new project folder.", dir.display()))?;
    let parent = dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let (dir, p) = project::create(parent, name, brief)?;
    Ok(json!({ "dir": dir.to_string_lossy(), "project": to_value(&p)? }))
}

fn show(dir: &Path) -> Result<Value, Failure> {
    let p = project::load(dir)?;
    let suggested = p.clips.iter().filter(|c| c.status == ClipStatus::Suggested).count();
    Ok(json!({
        "dir": dir.to_string_lossy(),
        "project": to_value(&p)?,
        "counts": { "clips": p.clips.len(), "accepted": p.clips.len() - suggested, "suggested": suggested },
    }))
}

fn import(dir: &Path, files: &[PathBuf]) -> Result<Value, Failure> {
    let p = project::load(dir)?;
    let tools = crate::tools::Tools::locate()?;
    let mut known: HashSet<String> = p.videos.iter().map(|v| v.path.clone()).collect();
    let paths: Vec<String> = files.iter().map(|f| f.to_string_lossy().into_owned()).collect();
    let (probed, failed) = edit::probe_new(&tools, &paths, &mut known);
    let added = if probed.is_empty() {
        Vec::new()
    } else {
        store::mutate(dir, Some(&p.id), |p| Ok(edit::add_videos(p, &probed)))?.value
    };
    Ok(json!({ "added": to_value(&added)?, "failed": to_value(&failed)? }))
}

fn frames_cmd(dir: &Path, a: FramesArgs) -> Result<Value, Failure> {
    let p = project::load(dir)?;
    let video = edit::find_video(&p, &a.video)?.clone();
    let sel = if let Some(e) = a.every {
        frames::Select::Every(e)
    } else if let (Some(from), Some(to)) = (a.from, a.to) {
        frames::Select::Range { from, to, count: a.count.unwrap_or(12) }
    } else if !a.at.is_empty() {
        frames::Select::At(a.at)
    } else {
        frames::Select::Default
    };
    let times = frames::plan_times(&sel, video.duration)?;
    let tools = crate::tools::Tools::locate()?;
    let source = frames::pick_source(&tools, dir, &video)?;
    let out = a.out.unwrap_or_else(|| dir.join("cache").join("frames"));
    let r = frames::make_sheets(&tools, &source, &video, &times, &out)?;
    to_value(&r)
}

/// What `clip edit` and `clip apply` may change. `None` means "leave as it is".
#[derive(Default)]
struct Changes {
    start: Option<f64>,
    end: Option<f64>,
    description: Option<String>,
    tags: Option<Vec<String>>,
    must_use: Option<bool>,
    keep_audio: Option<bool>,
    accept: bool,
}

fn split_tags(s: &str) -> Vec<String> {
    s.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned).collect()
}

impl Changes {
    fn apply(&self, c: &mut Clip) {
        if let Some(v) = self.start {
            c.start = v;
        }
        if let Some(v) = self.end {
            c.end = v;
        }
        if let Some(v) = &self.description {
            c.description = v.clone();
        }
        if let Some(v) = &self.tags {
            c.tags = v.clone();
        }
        if let Some(v) = self.must_use {
            c.must_use = v;
        }
        if let Some(v) = self.keep_audio {
            c.keep_audio = v;
        }
        if self.accept {
            c.status = ClipStatus::Accepted;
        }
    }
    fn is_empty(&self) -> bool {
        self.start.is_none()
            && self.end.is_none()
            && self.description.is_none()
            && self.tags.is_none()
            && self.must_use.is_none()
            && self.keep_audio.is_none()
            && !self.accept
    }
}

fn new_clip(video_id: &str, start: f64, end: f64, description: String, c: &Changes) -> Clip {
    let mut clip = Clip {
        id: uuid::Uuid::new_v4().to_string(),
        video_id: video_id.to_owned(),
        start,
        end,
        description,
        tags: Vec::new(),
        must_use: false,
        keep_audio: false,
        status: ClipStatus::Suggested,
        created_by: Creator::Agent,
    };
    c.apply(&mut clip);
    clip
}

fn clip_cmd(dir: &Path, cmd: ClipCmd) -> Result<Value, Failure> {
    match cmd {
        ClipCmd::Add { video, start, end, description, tags, must_use, keep_audio, accept } => {
            let changes = Changes { tags: tags.as_deref().map(split_tags), must_use, keep_audio, accept, ..Default::default() };
            let m = store::mutate(dir, None, |p| {
                let vid = edit::find_video(p, &video)?.id.clone();
                let clip = new_clip(&vid, start, end, description, &changes);
                p.clips.push(clip.clone());
                Ok(clip)
            })?;
            Ok(json!({ "clip": to_value(&m.value)?, "revision": m.project.revision }))
        }
        ClipCmd::Edit { clip_id, video, start, end, description, tags, must_use, keep_audio, accept } => {
            if video.is_some() {
                return Err("A clip's video cannot be changed. Delete the clip and add a new one.".to_owned().into());
            }
            let changes = Changes { start, end, description, tags: tags.as_deref().map(split_tags), must_use, keep_audio, accept };
            if changes.is_empty() {
                return Err("Nothing to change: give at least one option.".to_owned().into());
            }
            let m = store::mutate(dir, None, |p| {
                let c = p.clips.iter_mut().find(|c| c.id == clip_id).ok_or_else(|| format!("No clip with id {clip_id}."))?;
                changes.apply(c);
                Ok(c.clone())
            })?;
            Ok(json!({ "clip": to_value(&m.value)?, "revision": m.project.revision }))
        }
        ClipCmd::Delete { clip_ids, force } => {
            let m = store::mutate(dir, None, |p| {
                let mut problems = Vec::new();
                for id in &clip_ids {
                    match p.clips.iter().find(|c| &c.id == id) {
                        None => problems.push(format!("No clip with id {id}.")),
                        Some(c) if c.status == ClipStatus::Accepted && !force => {
                            problems.push(format!("Clip {id} is accepted (the person's). Use --force to delete it anyway."))
                        }
                        Some(_) => {}
                    }
                }
                if !problems.is_empty() {
                    return Err(format!("{} Nothing was deleted.", problems.join(" ")));
                }
                p.clips.retain(|c| !clip_ids.contains(&c.id));
                Ok(())
            })?;
            Ok(json!({ "deleted": clip_ids, "revision": m.project.revision }))
        }
        ClipCmd::Apply { file } => apply(dir, &file),
    }
}

/// One entry of a `clip apply` file. With an `id` it edits that clip, without one it adds.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApplyItem {
    id: Option<String>,
    video: Option<String>,
    start: Option<Value>,
    end: Option<Value>,
    description: Option<String>,
    tags: Option<Vec<String>>,
    must_use: Option<bool>,
    keep_audio: Option<bool>,
    accept: Option<bool>,
}

fn item_time(v: &Option<Value>, name: &str, n: usize) -> Result<Option<f64>, String> {
    match v {
        None => Ok(None),
        Some(Value::Number(x)) => x.as_f64().map(Some).ok_or_else(|| format!("Item {n}: {name} is not a number.")),
        Some(Value::String(s)) => parse_time(s).map(Some).map_err(|e| format!("Item {n}: {e}")),
        Some(_) => Err(format!("Item {n}: {name} must be seconds or \"m:ss.mmm\".")),
    }
}

fn read_input(file: &str) -> Result<String, String> {
    if file == "-" {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut s).map_err(|e| format!("Could not read standard input: {e}"))?;
        Ok(s)
    } else {
        std::fs::read_to_string(file).map_err(|e| format!("Could not read {file}: {e}"))
    }
}

fn apply(dir: &Path, file: &str) -> Result<Value, Failure> {
    let text = read_input(file)?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("The input is not valid JSON: {e}"))?;
    let list = match v {
        Value::Array(a) => a,
        Value::Object(mut o) => match o.remove("clips") {
            Some(Value::Array(a)) => a,
            _ => return Err("Expected a JSON array of clips, or {\"clips\": [...]}.".to_owned().into()),
        },
        _ => return Err("Expected a JSON array of clips, or {\"clips\": [...]}.".to_owned().into()),
    };
    let mut items = Vec::new();
    for (i, raw) in list.into_iter().enumerate() {
        let item: ApplyItem = serde_json::from_value(raw).map_err(|e| format!("Item {}: {e}", i + 1))?;
        items.push(item);
    }
    // Everything happens on one reloaded copy inside the lock; any error means nothing is saved.
    let m = store::mutate(dir, None, |p| {
        let (mut added, mut edited) = (Vec::new(), Vec::new());
        for (i, it) in items.iter().enumerate() {
            let n = i + 1;
            let changes = Changes {
                start: item_time(&it.start, "start", n)?,
                end: item_time(&it.end, "end", n)?,
                description: it.description.clone(),
                tags: it.tags.clone(),
                must_use: it.must_use,
                keep_audio: it.keep_audio,
                accept: it.accept.unwrap_or(false),
            };
            match &it.id {
                Some(id) => {
                    if it.video.is_some() {
                        return Err(format!("Item {n}: a clip's video cannot be changed."));
                    }
                    let c = p.clips.iter_mut().find(|c| &c.id == id).ok_or_else(|| format!("Item {n}: no clip with id {id}."))?;
                    changes.apply(c);
                    edited.push(id.clone());
                }
                None => {
                    let key = it.video.as_deref().ok_or_else(|| format!("Item {n}: a new clip needs \"video\"."))?;
                    let vid = edit::find_video(p, key).map_err(|e| format!("Item {n}: {e}"))?.id.clone();
                    let (Some(start), Some(end)) = (changes.start, changes.end) else {
                        return Err(format!("Item {n}: a new clip needs \"start\" and \"end\"."));
                    };
                    let desc = changes.description.clone().ok_or_else(|| format!("Item {n}: a new clip needs \"description\"."))?;
                    let clip = new_clip(&vid, start, end, desc, &changes);
                    added.push(clip.id.clone());
                    p.clips.push(clip);
                }
            }
        }
        Ok((added, edited))
    })?;
    let (added, edited) = m.value;
    Ok(json!({ "added": added, "edited": edited, "revision": m.project.revision }))
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

fn export_cmd(dir: &Path) -> Result<Value, Failure> {
    let p = project::load(dir)?;
    let tools = crate::tools::Tools::locate()?;
    let cancel = Arc::new(Cancel::default());
    // Ctrl-C (or a kill) cancels the export, which kills ffmpeg and removes the temp folder.
    // SAFETY: the handler only stores into an atomic.
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }
    let done = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (cancel, done) = (cancel.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                if INTERRUPTED.load(Ordering::SeqCst) {
                    cancel.cancel();
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        })
    };
    let result = export::run_export(&tools, dir, &p, &cancel, &|e| {
        if e.done < e.total {
            note(&format!("Clip {} of {}: {}", e.done + 1, e.total, e.description));
        } else {
            note(&format!("Done: {} clips.", e.total));
        }
    });
    done.store(true, Ordering::SeqCst);
    let _ = watcher.join();
    let r = result?;
    to_value(&r)
}

