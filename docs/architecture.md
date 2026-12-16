# Architecture and contract

JSON is camelCase on both sides. Times are seconds (float) from the start of the media, the same clock as `ffmpeg -ss` and the preview's `currentTime`.

## Project folder

    <project>/
      project.json
      cache/previews/<videoId>.mp4   safe to delete; rebuilt on open
      cache/hdr-*.cube               HDR colour tables; safe to delete
      handoff/                       written by export

## Types

    Project { version: 1, revision, id, name, brief: string, videos: Video[], clips: Clip[] }
    Video   { id, path, fileName, duration, width, height, fps, variableFrameRate, hdr, hasAudio, codec }
    Clip    { id, videoId, start, end, description, tags: string[], mustUse: boolean, keepAudio: boolean,
              status: "accepted" | "suggested", createdBy: "person" | "agent" }
    VideoStatus  = { state: "queued" } | { state: "building", progress: 0..1 } | { state: "ready", previewPath }
                 | { state: "missing" } | { state: "error", message }
    OpenProject  { dir, project: Project, statuses: Record<videoId, VideoStatus> }
    ExportResult { dir, clipCount, suggestionsLeftOut }
    ImportResult { added: Video[], failed: { path, message }[] }

- `id` is a UUID string. `width`/`height` are display size, after rotation. `fps` is the average rate.
- Unknown `version`: refuse to open, never overwrite.

## Commands (errors are a readable string)

| Command | Arguments | Returns |
|---|---|---|
| `create_project` | `parentDir, name` | `OpenProject`; makes `<parentDir>/<name>`, refuses a folder that exists |
| `open_project` | `dir` | `OpenProject`; queues missing previews |
| `import_videos` | `paths: string[]` | `ImportResult`; probes, saves, queues previews; a path already in the project is skipped |
| `remove_video` | `videoId` | `Project`; refuses if clips use it; deletes its preview only |
| `change_clips` | `upserts: Clip[], deletes: string[]` | `Project`; merges by clip id, validates `0 <= start < end <= duration` (see `agent-cli.md`) |
| `save_details` | `name, brief` | `Project` |
| `export_handoff` | none | `ExportResult`; resolves when finished; one at a time; uses the last saved project |
| `cancel_export` | none | nothing; the pending `export_handoff` fails with exactly `Export cancelled.` |
| `preview_base` | none | `string` to put before a preview's file name, or `null` to use `asset:` links |
| `reveal_handoff` | none | nothing; shows the open project's `handoff/` in Finder, or opens it in the Linux file manager |

Import and probing run off the main thread. The backend holds one open project.

## Events

`export-progress` with `{ projectId, done, total, description }`: before each clip (`done` = clips finished, `description` = the clip being made) and once at the end with `done = total`.

`video-status` with `{ projectId, videoId, status: VideoStatus }`. Building progress at most 5 times a second.

The UI must subscribe before it creates or opens a project, and ignore events from another `projectId`.

## Previews

One at a time, H.264 (`h264_videotoolbox` on a Mac, falling back to `libx264` if it fails or encodes nothing for 30 s) + AAC MP4 (`aac_at`, falling back to `aac`, which can loop forever in ffmpeg 9.1), yuv420p, fitted within 1280x1280 (so 1280x720 or 720x1280), never upscaled, even dimensions, rotation applied. Source timestamps are kept (`-fps_mode passthrough`), except that a first frame later than 0 is shown from 0, as in the export. A keyframe at least every 0.5 s by time, `+faststart`. HDR is tone-mapped to BT.709 with a colour table the app writes to `cache/hdr-*.cube` (`lut3d`), because Homebrew's ffmpeg has no `zscale`; exports and contact sheets use the same table. Built as a `.partial` file, then renamed. Switching project or removing the video kills its ffmpeg; quitting leaves none running.

On a Mac the UI loads `convertFileSrc(previewPath)`. On Linux `asset:` links did not play in testing (Ubuntu 24.04, unpackaged and as a `.deb` with Tauri's GStreamer plugin, which also ignores the asset scope), so there `media.rs` serves the open project's previews from 127.0.0.1 under a random path, and the UI adds the file name to what `preview_base` returns. The asset protocol scope is opened at runtime for the project's `cache/previews` only.

## Export

Works from a snapshot of the saved project, holding no lock while ffmpeg runs. It may run beside preview building. Switching project or quitting cancels it and cleans up. It fails before encoding, naming every problem, if there are no accepted clips, an accepted clip has an empty description, or a source is missing. Files: `docs/handoff-format.md`.

## Tagging

Clips autosave through `change_clips` (debounced while typing, flushed before export, project close and window close). Saves run one at a time, newest list wins, and a failed save stays visible with a retry. A clip with an empty description can be saved but not exported.
