# ClipTagger

Mac and Linux desktop app (Tauri 2: Rust backend, plain TypeScript UI) for making a project from several videos, scrubbing them, tagging clips with descriptions, and exporting a handoff folder for any agentic video editor (HyperFrames, Remotion, ffmpeg or others). Keep `clips.json` free of editor-specific fields; editor examples belong in `HANDOFF.md`.

## Delegation and models

This table replaces the global one for this project.

| Work | Who | Model |
|---|---|---|
| Orchestration, data formats, review, hard debugging | main session | opus |
| Everything in `src-tauri/` | `rust-developer` agent | sonnet |
| Everything in `src/`, `index.html` | `frontend-developer` agent | sonnet |
| Library docs, anything on the web | `researcher` agent | sonnet |
| Finding code | `lookup` agent | haiku |
| Opus is stuck after a real attempt | stop and ask the user to switch the session | fable |

- At most 2 agents at once. Small edits: do them in the main session.
- Only the main session changes `docs/`. An agent that needs a contract change reports it instead of making it.
- One review pass, one round of fixes, then anything left goes to the user.

## Source of truth

- `docs/architecture.md`: commands, events and types shared by Rust and TypeScript.
- `docs/handoff-format.md`: the export folder and `clips.json`.
- `skills/`: the skills people install; keep them in step with the command line and the handoff format.
- `docs/agent-cli.md`: shared editing, suggestions and the `cliptagger` command line. To tag footage, use the `cliptagger` skill.

## Rules

- Never modify, move or delete a source video. Write only inside the project folder.
- Times are seconds (float) from the start of the media, never frame numbers: phone footage has a variable frame rate.
- Call ffmpeg with an argument array, never a shell string. An app opened from Finder has no Homebrew PATH, so find ffmpeg by absolute path too.
- Write `project.json` atomically (temp file, then rename).
- Plain TypeScript and CSS. No UI framework.

## Commands

- Run: `npm run tauri dev`
- Rust checks: `cargo test` and `cargo clippy --all-targets -- -D warnings` in `src-tauri/`
- UI check: `npm run build`
- Build the app: `npm run tauri build`
