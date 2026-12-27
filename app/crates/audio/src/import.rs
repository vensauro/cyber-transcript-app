//! Opens any audio or video file, by converting its sound to WAV when it is not one already.

use crate::{Wav, WavWriter};
use std::fs::{self, File};
use std::io;
use std::path::Path;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// Endings the open dialog and the drop zone accept.
pub const ENDINGS: [&str; 16] = [
    "wav", "mp3", "m4a", "aac", "ogg", "oga", "opus", "flac", "mp4", "mov", "mkv", "webm", "aiff", "aif", "caf", "m4b",
];

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Opens `path` as it is when this app can read it directly, otherwise writes it to `out` first.
/// Returns whether it was written. `go` gets the seconds done and stops the work by answering no.
pub fn import(path: &Path, out: &Path, go: impl Fn(f64) -> bool) -> io::Result<bool> {
    if Wav::open(path).is_ok_and(|w| w.channels() <= 2) {
        return Ok(false);
    }
    let part = out.with_extension("part");
    let done = decode(path, &part, go).and_then(|()| fs::rename(&part, out));
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done.map(|()| true)
}

fn decode(path: &Path, out: &Path, go: impl Fn(f64) -> bool) -> io::Result<()> {
    let mut hint = Hint::new();
    if let Some(e) = path.extension() {
        hint.with_extension(&e.to_string_lossy());
    }
    let source = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&hint, source, FormatOptions::default(), MetadataOptions::default())
        .map_err(|_| other("this kind of file is not supported"))?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| other("the file has no sound"))?;
    let id = track.id;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(|| other("the file has no sound"))?;
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
    let mut decoder = codecs
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|_| other("this kind of sound is not supported"))?;

    let mut writer: Option<(WavWriter, u32, usize)> = None;
    let (mut samples, mut mono, mut frames) = (Vec::<f32>::new(), Vec::new(), 0u64);
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(Error::ResetRequired) => break,
            // A file cut short: keep what came before.
            Err(_) if frames > 0 => break,
            Err(e) => return Err(other(e)),
        };
        if packet.track_id != id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(a) => a,
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(other(e)),
        };
        let (rate, channels) = (audio.spec().rate(), audio.spec().channels().count());
        if channels == 0 || audio.is_empty() {
            continue;
        }
        samples.resize(audio.samples_interleaved(), 0.0);
        audio.copy_to_slice_interleaved(&mut samples);
        if writer.is_none() {
            writer = Some((WavWriter::create(out, rate, if channels == 2 { 2 } else { 1 })?, rate, channels));
        }
        let (w, first_rate, first_channels) = writer.as_mut().expect("made above");
        if (*first_rate, *first_channels) != (rate, channels) {
            return Err(other("the sound changes its format in the middle of the file"));
        }
        if channels <= 2 {
            w.write(&samples)?;
        } else {
            // Surround sound: speech is in the centre, so every channel counts.
            mono.clear();
            mono.extend(samples.chunks_exact(channels).map(|f| f.iter().sum::<f32>() / channels as f32));
            w.write(&mono)?;
        }
        frames += (samples.len() / channels) as u64;
        if !go(frames as f64 / f64::from(rate)) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
    }
    writer.ok_or_else(|| other("the file has no sound"))?.0.finish()
}
