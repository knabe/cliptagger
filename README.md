# ClipTagger

**Tag the good parts of your footage, then hand them to any AI video editor.**

ClipTagger is a small app for Mac and Linux. Add your videos, scrub through them, mark the clips worth using and describe them. It exports a folder that a coding agent can edit from in [HyperFrames](https://github.com/heygen-com/hyperframes), [Remotion](https://www.remotion.dev), ffmpeg or anything else that takes MP4 files.

You can tag by hand, or let Claude, Codex or another agent look through the footage and suggest clips while you watch them arrive in the app.

![Marking a clip, accepting suggested clips and exporting them in ClipTagger](assets/teaser.gif)

<sub>[Watch as MP4](assets/teaser.mp4). Footage: NASA, Artemis I.</sub>

## Quick start

You need [Rust](https://rustup.rs), Node.js 22 or newer and [ffmpeg](https://ffmpeg.org).

**1. Build the app**

On a Mac, first run `brew install ffmpeg` and `xcode-select --install`, then:

```bash
git clone https://github.com/knabe/cliptagger
cd cliptagger
npm install
npm run tauri build
cp -R src-tauri/target/release/bundle/macos/ClipTagger.app /Applications/
```

On Ubuntu 24.04:

```bash
sudo apt install build-essential curl file ffmpeg libwebkit2gtk-4.1-dev libxdo-dev libssl-dev librsvg2-dev
git clone https://github.com/knabe/cliptagger
cd cliptagger
npm install
npm run tauri build
sudo apt install ./src-tauri/target/release/bundle/deb/*.deb
```

On Arch:

```bash
sudo pacman -S --needed base-devel ffmpeg webkit2gtk-4.1 librsvg gst-plugins-base gst-plugins-good gst-libav
git clone https://github.com/knabe/cliptagger
cd cliptagger
npm install
npm run tauri build
sudo cp -r src-tauri/target/release/bundle/deb/ClipTagger_*/data/usr/{bin,share} /usr/local/
```

**2. Give your agent the skills**

```bash
npx skills add knabe/cliptagger
```

Or as a Claude Code plugin:

```bash
claude plugin marketplace add knabe/cliptagger
claude plugin install cliptagger@cliptagger
```

**3. Ask for what you want**

> Look through my ClipTagger project at ~/Videos/Shop Tour and suggest the best clips.

> Edit a 30 second vertical video from ~/Videos/Shop Tour/handoff using Remotion.

## Skills

| Skill | Use when |
|---|---|
| `cliptagger` | An agent should look through footage, suggest or change clips, or export |
| `cliptagger-edit` | An agent should cut a video from an exported handoff, in the editor of your choice |

## Tagging by hand

| Key | Does |
|---|---|
| `Space` or `K` | Play or pause |
| `J` / `L` | Play backward or forward; press again to go faster |
| `←` `→` | One frame; with `Shift`, one second |
| `I` / `O` | Mark in and out |
| `Enter` | Make the clip, then type its description; `Enter` again returns to the player |
| `A` / `X` | Accept or reject the selected suggestion |
| `↑` `↓` | Previous or next video |
| `?` | All shortcuts |

Drag the edges of a selected clip to adjust it. Everything saves by itself.

## Tagging with an agent

The app doubles as a command line tool, which is what the skill uses:

```bash
/Applications/ClipTagger.app/Contents/MacOS/cliptagger show --project ~/Videos/"Shop Tour"
```

On Linux the command is just `cliptagger`. It needs no window or display, so a whole job can run headless:

```bash
cliptagger create --project ~/Videos/"Shop Tour" --brief "A 30 second tour"
cliptagger import ~/Footage/*.MOV --project ~/Videos/"Shop Tour"
```

Agents see the footage as contact sheets with the time under every frame. Their clips arrive as suggestions, and only clips you accept are exported. The app can stay open while they work. Agents see still frames only, so check their cut points and don't expect them to judge motion or sound. See [docs/agent-cli.md](docs/agent-cli.md).

## What you get

```
handoff/
  HANDOFF.md      your brief, the rules, and an example for each editor
  clips.json      exact times, descriptions and tags
  assets/clips/   trimmed H.264 clips with up to 1 s spare at each end
  frames/         start, middle and end still of every clip
```

Clips have a constant frame rate, HDR is converted to standard color, and phone rotation is applied. The format is described in [docs/handoff-format.md](docs/handoff-format.md).

## Your footage stays yours

Original videos are never changed. ClipTagger has no account, upload or tracking. An agent you point at a project does send what it looks at to its own AI provider.

`project.json` and `clips.json` contain the full path of each source video, which can include your user name. Keep that in mind before sharing them.

## Status

Early version, built and tested on Apple silicon. Linux support is new: it has been tested on Ubuntu 24.04 in a virtual screen and on an Arch desktop (Omarchy, Wayland). Bug reports are welcome, especially with phone footage: please include the output of `ffprobe` for the file.

## Development

`npm run tauri dev` runs the app. [CLAUDE.md](CLAUDE.md) has the project rules and checks, and [docs/architecture.md](docs/architecture.md) explains how it fits together.

## License

[MIT](LICENSE)
