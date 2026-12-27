# Cyber Transcript: rewrite plan

Written 2026-12-26. One native app to record, transcribe, edit, clone and dub. Local by default, one executable.

## Decisions

- **Platforms:** Windows first, Linux second. Every phase is built and checked on Windows. Shared code stays portable, and
  Linux gets its own build check before each phase closes.
- **Licence:** the app is AGPL-3.0. GPL-3.0, AGPL-3.0 and non-commercial parts are all accepted.

| Part | Choice | Why |
|---|---|---|
| UI | GPUI through `gpui-kit` 1.1 | Rust, GPU-drawn, no webview. Hushpen, our design reference, is built with it (0.7.0). Qt is the fallback (see Phase 0). |
| Speech to text | tinyasr | Rust library with no dependencies, live and file modes, word timestamps, punctuation. |
| Voice cloning and dubbing | OmniVoice through `omnivoice.cpp` | Closest voice match of the models compared, and it can generate speech at an exact length. |
| GPU backend | Vulkan, statically linked | Works on NVIDIA, AMD and Intel without shipping CUDA DLLs (about 1 GB in the old `bin/`). |
| AI enhancement and translation | Gemma 4 E4B through llama.cpp, downloaded and run as its own program (Phase 7) | Best of nine in the one English to Brazilian Portuguese dubbing test found (one author, small test). Apache 2.0. Optional cloud provider later. |
| Video files | `containr` and `rusty_aac`, both in Rust | The picture is copied untouched and only the sound is written anew, inside the executable, without ffmpeg. |
| Files the app cannot read | ffmpeg: the user's own, or one that Settings downloads on Windows | AVI, WMV, FLV, TS, AC-3, DTS and many more, without making the program bigger. Never needed for the rest. |
| Speaker labels | Nemotron 3 Diarization | Already used in the old app, about 100 MB. |

### What "one binary" means here

- The executable contains the UI, the engines for transcription and for voices, and the English/Spanish/Italian/Portuguese
  speech model (32 MB compressed) with voice detection and language detection (6 MB). Transcription works offline on
  first launch.
- OmniVoice (about 945 MB at Q8), the AI model (4.2 GB), the engine that runs it (llama.cpp, 31 MB) and speaker labels
  download when the user asks, into one folder, each with a remove button.
- There is no installer. One button in Settings puts the app in the Start menu, and another removes the app and what it
  left on the computer.
- `ffmpeg` is an optional external tool, only for files the app cannot read by itself. The app does not embed
  it, downloads its own only when the user asks, and never changes or removes one it did not download.
- `yt-dlp` stays an optional external tool, only for YouTube import. It needs frequent updates.

## Measured on this PC

tinyasr, Ryzen 5 5600X, 4 threads, CPU only, on existing recordings (up to 180 s each):

| Recording | Language detected | File mode | Live mode CPU time | First word shown after |
|---|---|---|---|---|
| Meeting, Portuguese | pt (96%) | 65x realtime | 19% of realtime | 0.4 s |
| YouTube, English | en (97%) | 52x realtime | 17% | 0.9 s |
| WhatsApp 1, Portuguese | pt (95%) | 73x realtime | 22% | 0.6 s |
| WhatsApp 2, Portuguese | pt (95%) | 48x realtime | 24% | 0.4 s |

- Model load: 160 ms. Test executable: 1.6 MB, models separate.
- Live mode was fed from files in 100 ms blocks (first 60 s), not from a microphone. "First word" is audio time
  and excludes up to about 0.2 s of processing.
- Accuracy was judged by reading, not scored. The text was good, with some errors ("progético" for "projétil").
- Published Portuguese word error rate: 6.5% (FLEURS), 9.1% (Common Voice 17).

### Phase 0, on Windows (RTX 5060 Ti, 60 Hz screen)

GPUI waveform, 1-hour 48 kHz stereo WAV (691 MB), 12 s of continuous zooming and scrolling:

- 60.0 fps, slowest frame 17.8 ms, no dropped frames. Drawing the waveform takes 0.14 ms (worst 0.43 ms).
- Opens in 78 ms, with the file already in the system cache. 99 MB of private memory at peak.

OmniVoice Q8 with Vulkan, compiled into the app, cloning a 9.8 s Portuguese sample:

| Setting | Speech made | Time | Speed |
|---|---|---|---|
| 32 steps (best) | 13.4 s | 3.55 s | 3.8x realtime |
| 12 steps (fast) | 13.4 s | 1.34 s | 9.9x realtime |
| 16 steps, length fixed at 5 s | exactly 5.000 s | 0.95 s | 5.3x realtime |

- The very first run after installing took 19.8 s, while the driver compiled its GPU programs. The app should do this
  once in the background.
- Model load 1.1 s, graphics memory about 1.3 GB.
- tinyasr heard every word right in the 32 and 12 step clips. In the 5 s clip, squeezed to well under half the natural
  length, it heard 3 words wrong. Dubbing must limit how much a line is squeezed.
- The app is one 63 MB executable. Run alone from an empty folder, it needs only Windows and the graphics driver.

Not measured yet: how close the clone sounds to the person, which needs a human ear, and other models side by side.

### Phase 1, on Windows

- The same 1-hour file in the real editor: 60.0 fps, slowest frame 18.1 ms, waveform 0.17 ms, opens in 73 ms.
- Checked in the window: import (MP4, WAV, WhatsApp Opus), live transcript, cut, undo, copy and paste, split, MP3 and SRT
  export, search, delete, and reopening with the edits kept. A 17:33 recording, cut by 4:39 and
  then 3:25, exports as 9:29.
- Release build: one 112 MB executable, needing only Windows and the graphics driver. It transcribes 17:33 in 27 s (39x
  realtime, with another build running).
- Linux (Ubuntu 24.04, without Vulkan): builds to one 79 MB executable that needs only common system libraries, and
  all 31 tests pass. The window itself was not opened there.
- **Cutting single words is still rough.** The recogniser gives word times to within a few tenths of a second. After
  cutting one word, tinyasr heard the two words on each side unchanged in 42 of 149 cuts (37 before edges next to pauses
  were moved to where the sound starts and ends). It is a strict test, and a machine hearing a word differently is not
  always a bad cut. Guessing edges inside unbroken speech from loudness made it worse, so that is not done.
  The next step would be a forced aligner. Until then, phrases that end at a
  pause should cut better (not measured), and the waveform is there for fine work.

### Phase 2, on Windows

- **A 1-hour meeting, recorded in real time, lost nothing.** Two sound files stood in for the microphone and the
  computer. All 3,600 seconds of both tracks are in the recording, in place to within 0.2 ms from first to last.
- Its transcript was ready 3 minutes after Stop: 10,003 words. Against transcribing the source files directly, the
  microphone's 1,350 words are identical and the other side differs in 93 of 8,646 (1%), with no part missing.
- While recording with live text on both tracks, the app used 72% of one processor core and at most 206 MB of memory.
- Both devices are recorded by the time each block was captured, so silence, gaps and clocks that run unequally fast
  (tested up to 0.03%) do not shift one side against the other. A 20-second recording from the real microphone and
  sound card put a test tone where it was played.
- Killing the app during a recording loses at most about the last second. The next start brought it back and transcribed
  it. Closing the window while recording saves it too.
- Live text: first words after about 6 s when the language is found automatically, then sentences settle 2.4 s after they
  are spoken (median, two people talking at once).
- Speaker labels: Nemotron 3 Diarization runs in pure Rust (`rten`), 50x realtime. With three known voices taking turns,
  837 of 865 words (97%) got the right person. The hard cases, many people or similar voices, are not measured.
- Echo canceller: takes 20 to 25 dB off after about 15 s of the other side talking, and leaves a microphone without echo
  untouched. With a loud echo, a short word said at the same time as the other side can still be lost.
- The speaker model (103 MB) is downloaded from the Models page and checked by its SHA-256. The rest is inside the app.
- Size: a two-track recording takes 690 MB an hour (48 kHz WAV). It stops by itself after about 6 hours, the limit of WAV.
- Release build: one 122 MB executable, needing only Windows and the graphics driver.
- Linux (Ubuntu, without Vulkan): builds to one 90 MB executable, and all 41 tests run there pass. Neither the window nor
  recording was tried there.
- Not tested: changing the default device or unplugging it during a recording, and a real call with real people.

### Phase 3, on Windows

- **A voice made from a selection speaks new text.** Checked in the real window: 8.6 seconds were selected in the editor,
  the voice was named and its text corrected, and it then said a sentence that was never recorded.
- The person whose voice it is listened to the clone and finds it close. That is one voice and one listener. The clips are
  in `samples/phase3`, which is not in git.
- tinyasr heard every word right in the 6 clips it was given, the longest 72 s. All were Portuguese, in one voice.
- Those 72 s took 26 s to make, loading the model included. The window kept answering within 27 ms, and Cancel took
  0.8 s.
- The model leaves graphics memory after 2 minutes without work. Closing the window while it loads or speaks ends the
  app cleanly, within 1.6 s in the four moments tried.
- A voice needs 3 to 30 seconds of one speaker with a finished transcript, and a tick that it is your own voice or that
  the person agreed. The app cannot check that this is true.
- Voices are kept in the bot's `name.wav` + `name.txt` format. The bot itself has not read one yet.
- Speech can be played, saved as MP3 or WAV, opened in the editor, or deleted. Saving was tested without the system's
  Save dialog.
- The OmniVoice model (two files, 945 MB) is on the Models page and checked by its SHA-256. Downloading was tested with
  small files from a local server, and the real addresses answer with the right sizes. **The real download was not run.**
- `omnivoice.cpp` has a small change of ours: it can stop, and tells its progress, at every step instead of only between
  long pieces. Look for "Cyber Transcript" in `app/vendor/omnivoice.cpp/src` when updating it.
- Fixed on the way: Play failed on a recording just imported (2 of 2 tries, now 0 of 8). Most likely, asking Windows for
  a device's name left a shared thread in a state in which sound could not be opened.
- Release build: one 123 MB executable, needing only Windows and the graphics driver. It was run alone from an empty
  folder and spoke there. All 48 tests pass, and one more that needs the model passes when it is asked for.
- Linux (Ubuntu, without Vulkan): builds to one 91 MB executable, and the same 48 tests pass, after correcting two older
  player tests that shared one file and failed now and then. Neither the window nor speech was tried there.

### Phase 4, on Windows

- **A short English video was dubbed into Portuguese in sync.** Checked in the real window: a 46-second conversation of
  two people was imported, translated, spoken in their own cloned voices, corrected in one line and exported as a video.
- There are no recordings of real conversations in the test. The voices are of volunteers who gave them to the public
  (CC0, kyutai/tts-voices). One video holds their real recordings, which are loose sentences. In the other, OmniVoice
  made them say an English conversation. Both are in `samples/phase4`, which is not in git. The user listened to
  the samples and approved the dub.
- **Sync:** each new line starts with the old one: 0.01 s apart in the middle case and 0.06 to 0.24 s in the
  worst of 13, over three runs. In the noisier real recordings, 0.11 s and 0.46 s. Lines end 0.2 s apart in the
  middle case, 0.7 s in the worst: a
  shorter line leaves a pause instead of being dragged.
- **Not rushed:** 12 to 15.5 letters a second count as natural, and up to 1.1 times that is used freely. Beyond it, the
  translator is asked for fewer words. In a test, tinyasr heard 1 word in 46 wrong at 17 letters a second, 3 at 19, 6 at
  21 and 11 at 23, so nothing goes past 1.3 times. A line that still does not fit says "Too long, shorten it".
- **Speed**, for the 46 seconds: 2 s to transcribe, 9 s to translate, 35 s to speak, 0.2 s to export. The first
  translation ever takes about 40 s more, while the graphics driver compiles its programs. Cancel took 0.1 s in both
  steps, but it waits for that first compilation.
- **Translation:** each line is translated with the lines around it in view. Gemma 4 E4B was compared with Qwen3 4B on the
  same 13 lines, by reading: Qwen3 got the meaning of two wrong and misspelt a word. What the transcription
  mishears goes into the translation, so the lines should be read before they are spoken.
- **The model:** when LM Studio has Gemma 4 E4B, its file is used where it is, only read, and never removed. That is what
  all tests here used (Q4_K_M, 5.3 GB). Without it, the Models page offers a download of 4.2 GB. **That download, and that
  smaller file, were not tried.**
- **Video:** MP4 and MOV stay what they are, MKV and WebM become MKV. The picture's data is the same, bit by bit. A click
  and a flash at the same moment stayed together in all of them, also when the sound starts late. Known limits: videos
  stored in fragments are refused with a reason, the original sound is not kept as a second track, and in MP4 with Opus
  sound, which is rare, the new sound was 13 ms early.
- On the graphics card the translator takes about 4 GB and the voice about 1.6 GB, never both at once. On the processor
  alone, dubbing was not tried.
- Only Portuguese was tried as the target. Spanish and Italian are offered too.
- The dub covers the whole recording as it was imported, without the editor's cuts, because a video keeps its length.
- `app/vendor/llama.cpp` holds only its `src` and `include`, at commit 72a780e, the one the ggml in `omnivoice.cpp` comes
  from. Update both together.
- There is a command without a window too: `cyber-transcript dub talk.mp4 --to pt --out talk-pt.mp4`.
- Release build: one 128 MB executable, needing only Windows and the graphics driver. Run alone from an empty folder, it
  dubbed the whole video. All 60 tests pass, and one more that needs the voice model.
- Linux (Ubuntu, without Vulkan): builds to one 97 MB executable, and the same 60 tests pass. Neither the window nor
  dubbing was tried there.

### Phase 5, on Windows

- **The AI proposes corrections and writes notes, all on this computer.** Checked in the real window with a 3-minute
  meeting and a 1-hour recording: find mistakes, accept, keep, put back, accept all, undo, hear the words, look again,
  notes, export and copy. Cancel took under 0.8 s. While it worked on the hour, the window kept answering within 11 ms.
- **The original stays.** Every correction keeps the old words with their times. After accepting all and putting all
  back, the saved transcript was the same, byte by byte. Words that are not corrected keep their times and speakers, and a
  word corrected by hand wins over the AI. A dub started later uses the accepted words.
- **What it fixes, and what it breaks.** Words wrong against the known text, if everything is accepted:

| Test | Wrong before | Wrong after | Corrections of words: better / no difference / worse |
|---|---|---|---|
| 1 hour, English, clean | 4.00% (374) | 3.25% (304) | 65 / 3 / 3 |
| Meeting, English, clean | 8.02% (39) | 6.38% (31) | 7 / 2 / 1 |
| Meeting, English, noisy | 23.66% (115) | 22.22% (108) | 6 / 2 / 0 |
| The same with a glossary | 23.25% (113) | 20.99% (102) | 9 / 2 / 0 |
| Meeting, Portuguese, clean | 5.29% (29) | 4.56% (25) | 2 / 6 / 0 |
| Meeting, Portuguese, noisy | 16.97% (93) | 16.42% (90) | 4 / 4 / 1 |
| The same with a glossary | 16.97% (93) | 15.69% (86) | 8 / 2 / 1 |

- **So most errors remain.** It finds words that make no sense where they stand, and leaves the rest. "No difference" is
  mostly one wrong word for another: without a glossary, "Docploy" (Dokploy) becomes "Deploy".
- **The worst mistake seen changed the meaning:** in the noisy Portuguese meeting, "lançar pela metade de gerar
  reclamação" became "lançar pelas duas e gerar reclamação". The others are grammar ("contain" to "contains"). This is
  why nothing is accepted by itself.
- **What it may not do.** The app compares the answer with the transcript and throws away added or dropped words, changed
  numbers or negations, and words that do not sound alike. The last rule also cost 4 right corrections in the hour.
- A real 1-hour meeting in Portuguese has no known text, so its 42 word corrections were judged by reading: about 35
  right, 4 doubtful, and 3 to words that do not exist. The recording repeats itself, and so do many of the corrections.
- **Notes**, checked by reading against the scripts. Clean Portuguese: all 6 decisions and all 4 tasks. Clean English: the
  tasks are there, but the decision to hire someone appears only as the call to make. Noisy English: only 1 of the 5
  decisions. Nothing was made up, but misheard names go into the notes, tasks can appear twice or among the decisions,
  and once an offer was said to come from the wrong person. Each note leads to where it was said.
- A note is dropped when its numbers are not in the transcript, when nothing near its line says it, or when the model,
  asked again, does not confirm it. The notes of a long recording that is not a meeting are a list of subjects.
- **Speed**, loading the model included: 15 s to correct the 3-minute meetings and 9 s more for their notes. The hour
  took 57 s and 31 s. The first use after installing takes up to a minute more, while the graphics driver compiles its
  programs.
- The answer is mostly a copy of the text, so the model guesses up to 16 words ahead and checks them at once. The result
  is the same and about three times faster.
- The test meetings are scripts written for this and read by OmniVoice voices, and the noise was added by computer. The hour
  is text by people, from the Rust book. Real meetings, with people talking over each other, can go worse.
- There is a command without a window: `cyber-transcript enhance talk.mp4 --out talk.txt`.
- Release build: one 129 MB executable, needing only Windows and the graphics driver. Run alone from an empty folder, it
  gave the results in the table, and had no network connection open when looked at. All 67 tests pass, and one more that
  needs the voice model.
- Linux (Ubuntu, without Vulkan): builds to one 97 MB executable, and the same 67 tests pass. Neither the window nor the AI
  was tried there.
- Not tested: Spanish and Italian, the model on the processor alone, the smaller model file the app downloads, and
  recordings much longer than an hour.
- Before and after examples are in `samples/phase5`, which is not in git.

### Phase 6, on Linux (WSL, RTX 5060 Ti)

- **The bot's own code speaks through the new server, unchanged.** Its `process_tts` was run from a copy of `bot.py` with a
  pretend Discord around it, started and stopped by its scripts. Only `start_bot.sh` changes, by a few lines. **Then
  the real bot used it on Discord:** it spoke twice in a voice channel, with a cloned voice, and the user approved it.
- **It is a separate small program**, `cyber-voice-server`, by the user's decision: the app stays only an app, and both
  share the code that reads voices and speaks. It has no window code.
- **CUDA instead of Vulkan.** The bot runs in WSL, where Vulkan does not reach the NVIDIA card. CUDA 13.3 was already
  installed there. The app itself still uses Vulkan.
- **Speed**, with the bot's own steps and one cloned voice, against the server the bot uses today:

| Text | Steps | Speech | New server | Today's server |
|---|---|---|---|---|
| 8 words | 12 | about 5 s | 0.60 s | 0.77 s |
| 42 words | 16 | 25 s | 3.5 s | 4.2 s |
| 101 words | 32 | 59 s | 18.2 s | 18.9 s |

- It is ready 1.1 s after it starts, and the first request takes about half a second more. Other programs were using the
  card, so small differences mean little.
- **Without the card it is too slow for a conversation:** 61 s for the 8 words.
- **Memory:** 0.99 GB at most (0.97 GB today), 1.5 GB on the processor alone, and about 2 GB on the card, which other
  programs made hard to measure exactly. It keeps the model loaded, as today's server does.
- **Size:** one 56 MB executable, built for the card of this computer. It needs NVIDIA's CUDA libraries installed, about
  540 MB, as today's server does.
- All 25 voices of the bot are read. 13 are 24-bit WAV files, which the app refused, and 4 have eight channels with sound
  in two, which came out four times too quiet. Both are corrected in the app too, and speaking with a 24-bit voice was
  checked in its window. A 24-bit WAV that is imported is now used as it is, not converted first.
- tinyasr heard every word right in the 4 clips it was given.
- **Safety:** it listens only on this computer unless there is a key, reads voices only from its own folder, writes no
  files, takes at most 64 KB and 5000 letters, and refuses pages in a browser.
- It speaks one request at a time and 16 may wait. When a client leaves, its speech stops at the next step. Ctrl+C and
  `kill` stop it within 0.8 s, also while it speaks, and who waits is told. On the processor alone, one step can take 5 s.
- All 73 tests pass on Windows and on Linux, and one more needs the voice model. A test that records in real time failed once
  on Windows while two builds kept the processor at 100%, and passed 6 of 6 times after.
- Not tested: two Discord servers asking at once on the real bot, a connection from another computer, hours of use, and other NVIDIA cards.

### Phase 7: a downloaded llama.cpp, Install and Remove

Decided by the user on 2026-12-27: still one binary and no installer, but llama.cpp is downloaded, as LM Studio does, and
not embedded. One button removes what the app put on the system, another puts it in the Start menu, and the folder of
models that are already downloaded is a setting.

**The embedded llama.cpp, checked:**

| For downloading it | Against |
|---|---|
| It moves fast: 100 builds in the last 5 days, and a stable release about every 10 days. New models and fixes need a new engine, and embedded that means a new app. | Our copy was neither old nor known to be unsafe. It is the official commit `72a780e6a6b5` of 2026-12-04. GitHub does not find the short form, only the full one. It is newer than the fixes of all 13 published security notices, the last of which is from March 2026. |
| Reading a model file has had serious holes (7 of the 13 notices). In a process of its own, a broken engine or model does not take the app down. | The process runs as the same user. That protects from crashes, not from a malicious model. |
| Its C API changes between versions. The app uses only three addresses of the server. | The app now depends on the names of command line options, which change too. So the version is fixed, and a new one has to pass a test. |
| It shared one ggml with OmniVoice, so neither could be updated alone. | 31 MB more to download, and a program that an antivirus may block. |

- **OmniVoice stays embedded, with its ggml 1.2.0.** Its reader of GGUF files is the same as in that commit, byte by byte,
  with the fixes for CVE-2025-53630, CVE-2026-27940 and CVE-2026-33298. The only change upstream made to it since then is
  about writing files. It opens only the two files whose SHA-256 the app checked when it downloaded them.

**How it is built:**

- The official package from GitHub `ggml-org/llama.cpp`, for Vulkan, only when the user asks. Tested version: `b13368`,
  which is the stable `v1.2.0`, fixed in the app with its size and SHA-256. CUDA is left out: over 600 MB on Windows.
- Only `llama-server` and its libraries are unpacked. The other programs in the package are not needed.
- "Check for Update" looks for a newer stable version. It is used only after it has opened the model and answered, and
  the one before stays, to go back to. Nothing updates by itself.
- The server listens on 127.0.0.1 only, on a port the system picks, and asks for a random key that is not on the command
  line. It has no window, and ends with the app however the app ends (a job object on Windows, a signal on Linux).
- The app sends tokens, not text, so words of a transcript never become special tokens.
- When it is done, the engine is asked to end by itself (Ctrl+Break in a console nobody sees, SIGTERM on Linux), and is
  only killed if it does not. NVIDIA's driver keeps the programs it compiled only then. Killed each time, the engine took
  20 s to start on every run. Ended well, it takes 4 s.
- An answer that repeats the question is guessed from it, 48 tokens at a time after any three that match. On questions
  like the app's this is 6.5 times faster than no guessing, and 20% faster than 16 at a time.
- **Install** makes one shortcut in the Start menu (a `.desktop` file on Linux). It does not copy the program.
- **Remove** lists only names the app gives, with sizes. The user's recordings, voices, speech and the older app's
  `archives` are unticked. Links are deleted as links. On Windows a hidden `cmd` deletes the program once it has ended.
- Temporary files of runs that were cut short are deleted a day later, when the app starts.

**Measured** (Ryzen 5 5600X, RTX 5060 Ti, the same model, Phase 5's program against this one, on the same afternoon with
other programs open):

| Sample | Corrections before | after | Notes before | after |
|---|---|---|---|---|
| 1, Portuguese, 5 min | 11.0 s | 7.2 to 7.6 s | 7.5 s | 8.0 to 9.8 s |
| 2, Portuguese, noisy | 9.0 s | 7.0 s | 8.5 s | 8.9 s |
| 3, English | 6.3 s | 6.4 s | 10.5 s | 8.5 s |
| 4, English, noisy | 4.6 s | 6.2 s | 5.1 s | 5.5 s |
| 5, English, 1 hour | 40.5 to 41.0 s | 42.4 to 43.5 s | 26.5 to 28.6 s | 34.9 to 35.9 s |

- Samples 2 to 4 were run once each, guessing 16 at a time. Loading the model is part of the corrections' time.
- Corrections and notes: the same, word for word, in samples 1 to 4. In the hour of sample 5 there is one correction
  more ("guest" to "guess"), and three lines of the notes differ. One line of thirteen in the dub was worded differently.
- The first use of an engine on a computer takes up to a minute longer, while the driver compiles its programs.
- The program went from 128.8 to 126.5 MB, only 2% smaller. The engine takes 31 MB to download and 63 MB on disk.

**Tried in the real window on Windows, with a test folder:** the engine's download from GitHub, corrections, notes, a dub
to its exported video, stopping, the engine killed in the middle (a clear message, and the next try works), an update to
`b13733` from a pretended GitHub, going back, no network, a models folder with an accent in its name, Install, and Remove
right after using the AI. No connection left the computer while the notes were written.

- That update found a real problem: the newer engine writes "localhost" where the tested one writes "127.0.0.1", and the
  app waited for ever. It now reads both, and gives up on an engine that is silent for five minutes.
- On Linux the tests pass, the real engine answers on the processor, and it ends when the app is killed. The window, the
  graphics card, Install and Remove were not tried there.
- Not tried: an antivirus that really blocks the engine, AMD and Intel cards, and a computer with no internet at all.

**What Remove cannot take away:** traces that the system itself keeps, such as the graphics driver's cache and Windows'
list of recent programs.

### Videos through ffmpeg, on Windows

**What opens**, tried with 63 files of six seconds made with ffmpeg 9.1, each with a click at a known time:

| | Kinds |
|---|---|
| By the app itself | MP4, MOV, 3GP (AAC, MP3, ALAC, Opus, PCM), also in fragments; MKV and WebM (AAC, FLAC, Opus, Vorbis, PCM); OGV; WAV, AIFF, CAF, FLAC, MP2, M4A, Opus |
| With ffmpeg | AVI, WMV, FLV, MPG, TS, M2TS, RM; MP4 and MKV with AC-3, E-AC-3, DTS, TrueHD or AAC in 5.1; WMA, AC-3, DTS, AMR, AU, WavPack, TTA, W64, Speex, GSM |

- The app's own reader goes first. ffmpeg is looked for only when that fails, or when the first bytes show a kind that only
  ffmpeg reads. Without it, the app opens Settings, where it can be had.
- **In time:** the click was within 25 ms of its place in every kind but WMA, whose encoder writes it 43 ms late. Holes in
  the sound are filled with silence. Sound is never thrown away for having bad times, which ffmpeg's own filter would do: a
  RealAudio file of 6 s had come out with 0.12 s.
- The rate stays, and one or two channels stay. More than two are mixed to two, as ffmpeg does it. The app's own reader still
  mixes them to one.
- Sound from ffmpeg begins exactly where the video begins, and the project remembers it (`in_time`), so a dub goes back in
  time also when the sound starts late. An MKV whose clock starts after hours is dubbed without hours of silence.
- **Careful with files from anywhere:** ffmpeg is told to open only that file, and only as one of a list of kinds without
  playlists, so a "video" that is really a list of addresses is refused. An ffmpeg beside the video or in the current folder
  is never run. Names go in as separate arguments, after `file:`.
- It has no window, ends within a second of Cancel, and ends with the app, also when that is killed. What a broken import leaves
  is deleted at the next start.
- **Several sound tracks:** the main one is taken, and in MP4 and MKV the app says that there are more. This also corrected
  the app's own reader, which took the first one in MKV. There is no way to choose another yet.
- **Dubbing:** AVI, WMV, FLV, MPG, TS and videos in fragments cannot be written again. The Dub page says so at the top, and
  the `dub` command before it starts.
- **Download** in Settings, on Windows only and only when none is found: ffmpeg 9.1 by gyan.dev from GitHub, 119 MB, checked by
  its SHA-256 and tried before it is kept. Only the program and its licence stay, in `ffmpeg/app-9.1` of the data folder.
  Cancel, closing the app and a damaged download leave nothing. It can be removed in Settings, and Remove Cyber Transcript
  lists it. Only names that begin with `app-` are the app's, so a user's own ffmpeg stays. The one the user chose goes first,
  then this one, then those of the computer. Linux shows the command to install it instead.
- **The download was tried in the window** with a local server that sent a package made like the real one: a wrong sum, Cancel,
  closing in the middle, the whole way to an opened WMV, a restart, and Remove. The real package was then fetched
  with the button: 149 s, all of it the network. It opened WMV, AVI, FLV, TS and an MKV with DTS, the tests pass with it, and
  Remove took it away.
- **Tried in the real window on Windows**, together with the new top bar: AVI (accents, `&` and `%` in the name), WMV, FLV,
  TS, MKV and MP4 with AC-3, and an MKV with two sounds, each imported in under a second with the right length; a video
  without sound; Cancel, closing and killing the app in the middle of an import; no ffmpeg on the computer, a wrong program
  chosen for it, and the right one. An MKV with AC-3 in 5.1 went through a dub made by hand and out again: the picture is the
  same to the byte, and the sound that was not replaced is off by 0 ms.
- **Tests:** 96 pass on Windows (all crates, with Vulkan; ffmpeg 9.1) and 96 on Linux (all crates; ffmpeg 6.1), without
  Vulkan. Those that need ffmpeg are skipped, with a line that says so, where it is missing. Linking on Linux needs
  `libxkbcommon-x11-dev`, as the release recipe already installs.
- **Not tried:** files from real cameras, DVDs or television, since all were made with ffmpeg; a dub with the voice model
  from such a file; the file dialogs, dropping a file with the mouse, and the Copy Command (Linux) and Look Again buttons; ffmpeg
  from Scoop, Chocolatey or Snap; files on a network share; these imports in the window on Linux.

### The top bar, on Windows and Linux

- The app draws its own top bar on both. The switches in it (Transcript, Corrections and Notes; Text to Speech and Dub) could
  not be clicked with a mouse: Windows took the click as the start of moving the window. The earlier tests clicked from inside
  the app, so they missed it. Fixed, and checked by asking Windows what each point of the bar is.
- **Linux, tried for the first time**, on Wayland in WSL: the window opens, the switches answer, the bar moves the window and
  opens its menu, a double click maximizes, the edges resize, and restore, minimize and close work. A desktop that insists on
  its own frame gets it, and the app then hides its buttons. That case, GNOME, KDE and X11 were not tried.

## Cloning model comparison

| Model | Portuguese voice similarity | Portuguese word errors | Weights licence | Verdict |
|---|---|---|---|---|
| **OmniVoice** (612M) | **0.866** | 1.83% | Non-commercial | Default. Exact length control, C API, already used by the bot. |
| VoxCPM2 (2B) | 0.842 | 1.71% | Apache 2.0 | Heavier. The option if this ever becomes commercial. |
| Qwen3-TTS 1.7B | 0.805 | 1.53% | Apache 2.0 | Clearest speech, weaker match to the voice. |
| Pocket TTS (100M) | not found | not found | CC BY 4.0 | Much lighter, runs on CPU. Candidate for a "fast" mode. |

Scores come from one third-party paper (arXiv 2608.11650), read through a search summary. Treat them as indicative.

## Screens

The design reference is **Hushpen** (https://hushpen.mandalsuraj.com), not the old GPUI app. The sidebar has four areas,
plus Models and Settings:

1. **Record**: microphone, system audio, or both, with live text.
2. **Editor**: the main screen, described below.
3. **Voices**: saved voices, cloning, text to speech, dubbing.
4. **Library**: search every transcript. Imports the existing recordings without modifying them.

### Design: follow Hushpen

Hushpen is a native Rust app on `gpui-kit`, so this look is known to work in our framework. Values below come from its
published theme and site.

**Window**
- Sidebar 232 px with icon and label rows (28 px high), a 52 px toolbar with the view title, content on the right.
- Segmented control in the toolbar to switch modes inside a view, such as Text to speech / Clone / Dub in Voices.
- Settings and details are grouped rows: label and hint on the left, value or control on the right, thin separators.
- Default size 940 x 600. The Editor opens larger, with a collapsible sidebar, because a waveform needs width.

**Style**

| Token | Light | Dark |
|---|---|---|
| Content | `#F5F5F5` | `#1E1E1E` |
| Sidebar | `#E8E8EA` | `#2B2B2D` |
| Accent | `#007AFF` | `#0A84FF` |
| Success / warning / error | `#34C759` / `#FF9500` / `#FF3B30` | `#30D158` / `#FF9F0A` / `#FF453A` |
| Text, primary / secondary | black 85% / 50% | white 85% / 55% |

- Follows the system light or dark setting. Font: Inter, 13 px body, 11 px hints, 13 px semibold headings.
- Corners: 5 px buttons, 8 px groups, 10 px window. Flat and quiet: colour only for actions, status and audio.
- Waveform: rounded bars in Hushpen's warm amber (`#DC9427`), with the accent colour for the selection.

**Pieces to bring over as ideas**
- **Flow bar:** a small floating dark pill with cancel, live level and confirm, shown while recording a meeting.
- **Live text:** settled words in full colour, words still changing in grey. tinyasr reports exactly this split.
- **Heard / Result cards:** the original above the corrected text, for AI enhancement.
- **Drop zone and queue:** files with progress, Copy, Export, Retry and Cancel, for transcription and dubbing.

Hushpen has no waveform editor, so the Editor is our own design in the same style. Hushpen's AGPL-3.0 code may be
reused, keeping its copyright notices. Its name, logo and artwork are not used.

### Editor

The old Tauri editor had one region and a CROP button. The new one:

- Zoomable waveform, from the whole file down to single samples, with a minimap.
- Transcript under the waveform, linked both ways: click a word to jump, select words to select audio.
- **Delete text to cut the audio.** Copy, cut, paste, split, trim, fade, volume, undo and redo.
- Silences and speaker changes marked, with one-click "remove silences" and "remove filler words".
- Loop the selection, playback speed, snap cuts to silence so they do not click.
- Send a selection to: export, new voice, dub, or clipboard as an audio file or text.
- Non-destructive: the original file never changes. Edits are a list of clips.
- Keyboard: Space play, S split, Del delete, Ctrl+C/X/V, Ctrl+Z, I/O set in and out, Ctrl+wheel zoom.

### Meetings

- Microphone and system audio are saved as **separate tracks**, so "me" and "them" are known without a model.
  Speaker labels then only separate the people on the other side.
- Written to disk continuously, so a crash does not lose a meeting.
- Without headphones the microphone also hears the speakers. An echo canceller learns that sound and takes it out before
  transcribing, and words that still appear on both sides at once are dropped from the microphone's.
- The live text is for reading along. When the recording stops, it is transcribed again from the file, more carefully.

### AI enhancement

- Fix misheard words, punctuation and names from a personal glossary; summary, decisions and action items.
- Changes appear as a diff to accept or reject. The original transcript and word timings are kept.
- The glossary also feeds tinyasr directly, which accepts context phrases, so names are right the first time.

### Dubbing

1. Transcribe and split into sentences with timings and speakers.
2. Translate, asking for a length that fits each slot. Every line stays editable.
3. Clone each speaker from their own clean segments.
4. Generate each line at the exact slot length (`T_override` with `postproc = false`).
5. Place lines on a dub track in the editor, regenerate any single line, then export audio or video.

## Discord bot ([lobao-falador](https://github.com/vensauro/lobao-falador))

The Python bot calls a patched `omnivoice.cpp` server at `POST 127.0.0.1:8080/v1/audio/speech`.

- A separate small program for Linux, `cyber-voice-server --port 8080`, accepts the same request, including `steps`,
  `ref_wav_path` and `ref_txt_path`, plus `/health`. The bot then needs no changes to `bot.py`, only to `start_bot.sh`.
- This removes the patch and the separate server build.
- Share voices: the app reads and writes the bot's `voices/name.wav` + `name.txt` format.
- Later: transcribing voice channels. Discord calls are now end-to-end encrypted, so receiving audio needs its own test.

## Code layout

```
app/
  crates/
    core/     project format, clip list, undo, library (no UI, fully testable)
    audio/    capture, playback, decode, resample, waveform peaks
    speech/   tinyasr, language detection, speaker labels
    voice/    omnivoice.cpp bindings
    child/    starts other programs, which end when the app does
    llm/      runs llama.cpp's server and asks it
    server/   cyber-voice-server, a program of its own that speaks for the Discord bot
    ui/       GPUI
  src/main.rs the app
```

- The only ggml in the executable is the one in `omnivoice.cpp`. llama.cpp has its own, in its own process.
- Audio capture code from the old GPUI app is worth reusing. The Whisper code is not.

## Phases

| Phase | Result | Done when |
|---|---|---|
| **0. Prove the risks** | Waveform prototype in GPUI, inside a Hushpen-style window; static Vulkan OmniVoice build | A 1-hour file scrolls and zooms at 60 fps; one exe clones a voice with no extra DLLs |
| **1. Editor and transcription** | Import, transcribe, edit by text or waveform, export, library | A recording can be cut and exported without leaving the app |
| **2. Live and meetings** | Live text, two-track recording, speaker labels | A real 1-hour meeting is recorded and transcribed without loss |
| **3. Voices** | Create a voice from a selection, text to speech | A voice made from a selection speaks new text |
| **4. Dubbing** | Translate, clone, fit timing, export | A short English video is dubbed into Portuguese in sync |
| **5. AI enhancement** | Correction diff, glossary, summaries | Meeting notes are generated fully offline |
| **6. Bot server** | A small voice server for Linux | The bot runs against it unmodified |
| **7. Downloaded engine, clean removal** | llama.cpp downloaded instead of embedded; Install and Remove buttons; a folder for models already downloaded | The AI works as before with the downloaded engine, and Remove leaves nothing the app made |

**Qt decision:** GPUI stays. It met the Phase 0 target with almost all of each frame to spare.

## Risks

- **Licences.** Accepted: if the app is distributed, its source must be published, and it cannot be sold while it uses
  OmniVoice weights.
- **tinyasr is new.** Version 0.1.0. Pin a commit and keep a copy.
- **One language per recording.** Mixed Portuguese and English will transcribe worse. Mitigation: detect per segment.
- **Vulkan speed.** Settled in Phase 0: 3.8x realtime at best quality. Building needs the Vulkan SDK (1.4.370 installed).
- **Cloning needs consent.** Voices should come only from people who agreed.
