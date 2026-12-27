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
`--no-default-features`: voice cloning then runs on the processor only, not on the graphics card. If the shaders fail to
build with "cannot find the path", the folder is too deep for Windows: move the source to a shorter path.

## Models, the AI engine and removing it all

There is no installer. Put the file where it should stay, and use the app's own pages:

- **Models** downloads each model, and the AI engine: [llama.cpp](https://github.com/ggml-org/llama.cpp)'s official
  package, 31 MB, which runs the language model as a program of its own. The app never updates it by itself. "Check for
  Update" tries a newer stable version, keeps it only if it opens the model, and lets you go back.
- **Settings, Folder of downloaded models:** models that other apps such as LM Studio already have are used where they
  are, and never changed.
- **Settings, Install** puts the app in the Start menu. **Remove Cyber Transcript…** lists everything the app keeps, with
  sizes, and deletes it and the program. Your recordings, transcripts and voices stay unless you tick them.

## Without a window

```
cyber-transcript enhance talk.mp4 --out talk.txt --speakers --names "Ana, OmniVoice"
cyber-transcript dub talk.mp4 --to pt --out talk-pt.mp4
```

`enhance` writes the text with every correction accepted, the list of what changed (`talk.changes.txt`) and the notes
(`talk.notes.md`). `--speakers` needs its model, and the rest of both commands the language model and the AI engine, all from the app's
Models page.

## Licence

AGPL-3.0, see [app/LICENSE](app/LICENSE). The parts in `app/vendor` keep their own licences.
