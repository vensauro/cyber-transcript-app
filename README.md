# Cyber Transcript

A native app for recordings and meetings. It transcribes on your own computer, edits audio by its text or its waveform,
tells speakers apart, speaks new text in a cloned voice, and dubs videos in the speakers' own voices. An AI on the same
computer proposes corrections for misheard words, which you accept or refuse, and writes the summary, decisions and tasks
of a meeting. Written in Rust with GPUI, for Windows first and Linux too.

- [PLAN.md](PLAN.md): what is planned, what is done, and what was measured.
- [app/](app): the source, and in `app/vendor` the parts made by others.

## Build

On Windows you need Rust, Visual Studio's C++ tools, CMake and the
[Vulkan SDK](https://vulkan.lunarg.com/sdk/home), with `VULKAN_SDK` set to its folder.

```
cd app
cargo build --release
```

The result is one file, `app/target/release/cyber-transcript.exe`. To build without the Vulkan SDK, add
`--no-default-features`: voice cloning, corrections, notes and translation then run on the processor only, not on the graphics card.

## Without a window

```
cyber-transcript enhance talk.mp4 --out talk.txt --speakers --names "Ana, OmniVoice"
cyber-transcript dub talk.mp4 --to pt --out talk-pt.mp4
```

`enhance` writes the text with every correction accepted, the list of what changed (`talk.changes.txt`) and the notes
(`talk.notes.md`). `--speakers` and the corrections need the models from the app's Models page.

## Licence

AGPL-3.0, see [app/LICENSE](app/LICENSE). The parts in `app/vendor` keep their own licences.
