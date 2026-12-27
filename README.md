# Cyber Transcript

A native app for recordings and meetings. It transcribes on your own computer, edits audio by its text or its waveform,
tells speakers apart, speaks new text in a cloned voice, and dubs videos in the speakers' own voices. An AI on the same
computer proposes corrections for misheard words, which you accept or refuse, and writes the summary, decisions and tasks
of a meeting. Written in Rust with GPUI, for Windows first and Linux too.

- [PLAN.md](PLAN.md): what is planned, what is done, and what was measured.
- [docs/](docs): the site, published by GitHub Pages from `main`.
- [app/](app): the source, and in `app/vendor` the parts made by others.

Site: <https://vensauro.github.io/cyber-transcript-app/>

## Download

The [Releases page](https://github.com/vensauro/cyber-transcript-app/releases) has the program for Windows and Linux, built by
GitHub. To publish a version, set `version` in `app/Cargo.toml`, build once so that `Cargo.lock` follows, commit, and push a tag
with the same number:

```
git tag v0.2.0
git push origin v0.2.0
```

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

## Videos, and ffmpeg

The app opens these by itself: MP4, MOV, MKV and WebM with the usual sound (AAC, MP3, Opus, Vorbis, FLAC, ALAC, PCM), and
MP3, M4A, WAV, Ogg, Opus, FLAC, AIFF and CAF files. For the others, such as AVI, WMV, FLV, MPG, TS, or an MKV with AC-3 or
DTS sound, it uses [ffmpeg](https://ffmpeg.org) when the computer has it. It takes only the sound and changes nothing else.

ffmpeg is not part of the app, which finds it on the `PATH` or where winget, Scoop, Chocolatey and Linux put it. Settings
shows which one is used, and lets you choose another. When there is none, **Settings, Download** gets one on Windows (119 MB, by
[gyan.dev](https://www.gyan.dev/ffmpeg/builds/)), for this app only, and Remove takes it away again. `winget install
Gyan.FFmpeg` works too. On Linux, install it as your system does.

A dub goes back into MP4, MOV, MKV and WebM videos (WebM becomes MKV). For the other kinds the app says beforehand that
only the sound and the subtitles can be saved.

## Without a window

```
cyber-transcript enhance talk.mp4 --out talk.txt --speakers --names "Ana, OmniVoice"
cyber-transcript dub talk.mp4 --to pt --out talk-pt.mp4
```

`enhance` writes the text with every correction accepted, the list of what changed (`talk.changes.txt`) and the notes
(`talk.notes.md`). `--speakers` needs its model, and the rest of both commands the language model and the AI engine, all from the app's
Models page.

## Voice server

`cyber-voice-server` is a small separate program for Linux that speaks for other programs, such as the Discord bot
[lobao-falador](https://github.com/vensauro/lobao-falador). The app does not need it. For an NVIDIA card, WSL included, it needs NVIDIA's CUDA toolkit in
`/usr/local/cuda` (or in `CUDA_PATH`), to build and to run:

```
cd app
cargo build --release -p cyber-voice-server --features cuda
target/release/cyber-voice-server --models folder --voices folder --port 8080
```

- `--models` is the folder with the two `omnivoice-*-Q8_0.gguf` files, and `--voices` the one with `name.wav` and
  `name.txt` for each voice. It writes to neither. Stop it with Ctrl+C or `kill`.
- `GET /health` answers 200 once the model is loaded. `POST /v1/audio/speech` takes JSON with `input`, and if wanted
  `voice`, `ref_wav_path` and `ref_txt_path`, `steps` (1 to 100), `language`, `seed`, and `response_format`: `wav`, or
  `pcm`, which is the default.
- It speaks one request at a time, up to 16 wait, and a request ends when its client leaves.
- Voices are read only from the `--voices` folder, wherever a request points. Pages in a browser are refused.
- Only programs on the same computer reach it. To let others in, put a secret key of 16 letters or more in the environment
  variable `CYBER_TRANSCRIPT_KEY` and add `--host 0.0.0.0`. Clients then send it as `Authorization: Bearer …`. The
  connection is not encrypted, so use it only on a network you trust.

## Licence

AGPL-3.0, see [app/LICENSE](app/LICENSE). The parts in `app/vendor` keep their own licences.
