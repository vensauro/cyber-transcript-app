//! Opens any audio or video file, by converting its sound to WAV when it is not one already.

use crate::ffmpeg::{self, Missing};
use crate::{Wav, WavWriter, video};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// Endings the drop zone accepts. The first two lines are read here, the others with ffmpeg.
pub const ENDINGS: &[&str] = &[
    "wav", "mp3", "m4a", "aac", "ogg", "oga", "opus", "flac", "mp4", "mov", "mkv", "webm", "aiff", "aif", "caf", "m4b", //
    "m4v", "ogv", "mka", "mp2", "3gp", "3g2", //
    "avi", "divx", "wmv", "asf", "flv", "f4v", "mpg", "mpeg", "vob", "ts", "m2ts", "mts", "m2t", "mxf", "dv", "rm", "rmvb", //
    "wma", "ac3", "eac3", "dts", "amr", "ape", "wv", "tta", "au", "w64", "spx", "mpc", "ra",
];

/// How a file was brought in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Imported {
    /// It is a WAV file the app reads where it is. Nothing was written.
    AsItIs,
    Written,
    /// Written, and it begins exactly where the video begins.
    InTime,
}

/// What this app cannot do, and ffmpeg may.
fn cannot(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(ErrorKind::Unsupported, e.to_string())
}

/// Writes sound as it comes. What has more than two channels becomes one.
pub(crate) struct Sink<'a> {
    out: &'a Path,
    writer: Option<(WavWriter, u32, usize)>,
    mono: Vec<f32>,
    frames: u64,
}

impl Sink<'_> {
    fn new(out: &Path) -> Sink<'_> {
        Sink { out, writer: None, mono: vec![], frames: 0 }
    }

    /// Returns the seconds written so far.
    pub(crate) fn push(&mut self, rate: u32, channels: usize, samples: &[f32]) -> io::Result<f64> {
        if self.writer.is_none() {
            self.writer = Some((WavWriter::create(self.out, rate, if channels == 2 { 2 } else { 1 })?, rate, channels));
        }
        let (w, first_rate, first_channels) = self.writer.as_mut().expect("made above");
        if (*first_rate, *first_channels) != (rate, channels) {
            return Err(cannot("the sound changes its format in the middle of the file"));
        }
        if channels <= 2 {
            w.write(samples)?;
        } else {
            // Surround sound: speech is in the centre, so every channel counts.
            self.mono.clear();
            self.mono.extend(samples.chunks_exact(channels).map(|f| f.iter().sum::<f32>() / channels as f32));
            w.write(&self.mono)?;
        }
        self.frames += (samples.len() / channels) as u64;
        Ok(self.frames as f64 / f64::from(rate))
    }

    fn finish(self) -> io::Result<()> {
        self.writer.filter(|_| self.frames > 0).ok_or_else(|| cannot(SILENT))?.0.finish()
    }
}

const SILENT: &str = "the file has no sound";

/// Opens `path` as it is when this app can read it directly, otherwise writes it to `out` first. What the app
/// cannot read, ffmpeg does when the computer has it: one of `first`, or the one that is found. `go` gets the
/// seconds done and stops the work by answering no.
pub fn import(path: &Path, out: &Path, first: &[PathBuf], go: impl Fn(f64) -> bool) -> io::Result<Imported> {
    import_with(path, out, || ffmpeg::find(first, Some(path)), go)
}

fn import_with(path: &Path, out: &Path, find: impl FnOnce() -> Option<ffmpeg::Ffmpeg>, go: impl Fn(f64) -> bool) -> io::Result<Imported> {
    if Wav::open(path).is_ok_and(|w| w.channels() <= 2) {
        return Ok(Imported::AsItIs);
    }
    let part = out.with_extension("part");
    let own = if is_foreign(path)? { Err(cannot("")) } else { decode(path, &part, &go) };
    let done = match own {
        Err(e) if e.kind() == ErrorKind::Unsupported => {
            // MP4 and MKV are known well enough to say this without help.
            let known = video::sounds(path);
            if known == Some(0) {
                Err(io::Error::other(SILENT))
            } else if let Some(f) = find() {
                let mut sink = Sink::new(&part);
                f.sound(path, known.is_some() && video::begins(path) == 0.0, &mut sink, go).and_then(|()| sink.finish()).map(|()| Imported::InTime)
            } else {
                Err(io::Error::new(ErrorKind::Unsupported, Missing))
            }
        }
        own => own.map(|()| Imported::Written),
    };
    let done = done.and_then(|how| fs::rename(&part, out).map(|()| how));
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done
}

/// Whether a file is of a kind only ffmpeg reads. The decoder could take pieces of it for MP3.
fn is_foreign(path: &Path) -> io::Result<bool> {
    let mut b = vec![];
    File::open(path)?.take(1024).read_to_end(&mut b)?;
    let starts = |s: &[u8]| b.starts_with(s);
    let every = |first: usize, step: usize| b.len() > first + 2 * step && (0..3).all(|i| b[first + i * step] == 0x47);
    Ok((starts(b"RIFF") && b.get(8..11) == Some(b"AVI"))
        || starts(&[0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11]) // WMV and WMA
        || starts(b"FLV")
        || starts(&[0, 0, 1, 0xBA]) // MPG
        || every(0, 188) // TS
        || every(4, 192) // M2TS
        || starts(b".RMF")
        || starts(&[0x06, 0x0E, 0x2B, 0x34]) // MXF
        || starts(&[0x0B, 0x77]) // AC-3
        || starts(&[0x7F, 0xFE, 0x80, 0x01])) // DTS
}

fn decode(path: &Path, out: &Path, go: impl Fn(f64) -> bool) -> io::Result<()> {
    let mut hint = Hint::new();
    if let Some(e) = path.extension() {
        hint.with_extension(&e.to_string_lossy());
    }
    let source = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&hint, source, FormatOptions::default(), MetadataOptions::default())
        .map_err(|_| cannot("this kind of file is not supported"))?;
    // Of several sounds the main one, which the reader does not always know.
    let sounds: Vec<_> = format.tracks().iter().filter(|t| t.codec_params.as_ref().is_some_and(|p| p.audio().is_some())).collect();
    let main = if sounds.len() > 1 { video::main_sound(path).filter(|m| m.1 == sounds.len()).map(|m| sounds[m.0]) } else { None };
    let track = main.or_else(|| format.default_track(TrackType::Audio)).ok_or_else(|| cannot(SILENT))?;
    let id = track.id;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(|| cannot(SILENT))?;
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
    let mut decoder = codecs
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|_| cannot("this kind of sound is not supported"))?;

    let mut sink = Sink::new(out);
    let mut samples = Vec::<f32>::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(Error::ResetRequired) => break,
            // A file cut short: keep what came before.
            Err(_) if sink.frames > 0 => break,
            Err(e) => return Err(cannot(e)),
        };
        if packet.track_id != id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(a) => a,
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(cannot(e)),
        };
        let (rate, channels) = (audio.spec().rate(), audio.spec().channels().count());
        if channels == 0 || audio.is_empty() {
            continue;
        }
        samples.resize(audio.samples_interleaved(), 0.0);
        audio.copy_to_slice_interleaved(&mut samples);
        if !go(sink.push(rate, channels, &samples)?) {
            return Err(io::Error::new(ErrorKind::Interrupted, "cancelled"));
        }
    }
    sink.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_ffmpeg_it_says_what_is_missing() {
        let dir = std::env::temp_dir().join(format!("ct-without-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.wav");
        for (name, start) in [("a.avi", &b"RIFF\0\0\0\0AVI LIST"[..]), ("b.flv", b"FLV\x01"), ("c.mpg", &[0, 0, 1, 0xBA]), ("d.wmv", b"what")] {
            let file = dir.join(name);
            fs::write(&file, [start, &[0; 600]].concat()).unwrap();
            let e = import_with(&file, &out, || None, |_| true).unwrap_err();
            assert!(ffmpeg::is_missing(&e) && e.to_string().contains("Settings"), "{name}: {e}");
        }
        // What the app reads never asks for it, and neither does a file that is not there.
        let wav = dir.join("a.wav");
        crate::write_wav(&wav, &[0.1; 4_800], 48_000).unwrap();
        assert_eq!(import_with(&wav, &out, || unreachable!(), |_| true).unwrap(), Imported::AsItIs);
        assert_eq!(import_with(&dir.join("none"), &out, || unreachable!(), |_| true).unwrap_err().kind(), ErrorKind::NotFound);
        assert!(!out.exists() && !dir.join("out.part").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
