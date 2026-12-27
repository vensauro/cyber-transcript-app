//! Gives a video a new sound. The picture is copied as it is, so nothing is lost and it is quick.

use crate::Wav;
use containr::matroska::MatroskaAudio;
use containr::mkv::{self, MkvOptions};
use containr::mp4::{self, AudioCodec, Brand, MuxOptions, SampleEntrySpec};
use containr::{EditEntry, EditList, Language, Packet, Timebase, Track, TrackKind};
use rusty_aac::{AacEncoder, AacEncoderConfig, audio_specific_config_bytes, sf_index_for_rate};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::path::Path;

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

enum Source {
    Mp4(Box<mp4::Demuxer<BufReader<File>>>),
    Mkv(Box<mkv::Demuxer<BufReader<File>>>),
}

impl Source {
    fn open(path: &Path) -> io::Result<Source> {
        let mut file = BufReader::new(File::open(path)?);
        let mut start = [0; 4];
        file.read_exact(&mut start)?;
        file.rewind()?;
        if start == [0x1A, 0x45, 0xDF, 0xA3] {
            return mkv::Demuxer::open(file).map(|d| Source::Mkv(d.into())).map_err(other);
        }
        match mp4::Demuxer::open(file) {
            Err(containr::Error::Fragmented { .. }) => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this video is stored in fragments, as some recorders do, and its picture cannot be copied. Export the sound instead.",
            )),
            d => d.map(|d| Source::Mp4(d.into())).map_err(other),
        }
    }

    fn tracks(&self) -> &[Track] {
        match self {
            Source::Mp4(d) => d.tracks(),
            Source::Mkv(d) => d.tracks(),
        }
    }

    fn packets(&self, track: u32) -> io::Result<Vec<Packet>> {
        match self {
            Source::Mp4(d) => d.track_packets(track).map_err(other)?.collect::<Result<_, _>>(),
            Source::Mkv(d) => d.track_packets(track).map_err(other)?.collect::<Result<_, _>>(),
        }
        .map_err(other)
    }

    fn read(&mut self, p: &Packet) -> io::Result<Vec<u8>> {
        match self {
            Source::Mp4(d) => d.read_packet(p),
            Source::Mkv(d) => d.read_packet(p),
        }
        .map_err(other)
    }

    fn sounds(&self) -> impl Iterator<Item = &Track> {
        self.tracks().iter().filter(|t| t.kind == TrackKind::Audio)
    }

    /// Which of the sounds is the main one, and how many there are.
    fn main_sound(&self) -> (Option<usize>, usize) {
        let n = self.sounds().count();
        let main = self.sounds().position(|t| t.matroska.as_ref().is_none_or(|m| m.default));
        (main.or((n > 0).then_some(0)), n)
    }

    /// Where the clock of the video begins, in seconds. What was cut out of a long stream may begin after hours,
    /// which are not to be filled with silence. A short wait at the start counts as part of the video.
    fn begins(&self) -> f64 {
        let first = |t: &Track| -> Option<f64> {
            let some = |p: Result<Packet, _>| p.ok().map(|p| p.pts);
            let pts = match self {
                Source::Mp4(d) => d.track_packets(t.id).ok()?.take(16).filter_map(some).min(),
                Source::Mkv(d) => d.track_packets(t.id).ok()?.take(16).filter_map(some).min(),
            }?;
            Some(pts as f64 * f64::from(t.timebase.num) / f64::from(t.timebase.den))
        };
        let all = self.tracks().iter().filter(|t| matches!(t.kind, TrackKind::Video | TrackKind::Audio));
        let first = all.filter_map(first).fold(f64::INFINITY, f64::min);
        if (60.0..f64::INFINITY).contains(&first) { first } else { 0.0 }
    }

    /// When the first sample of the imported sound is heard, in seconds of the video. The import keeps
    /// what an encoder puts before the sound, except for Opus, where the decoder takes it away.
    fn sound_starts(&self) -> io::Result<f64> {
        let Some(t) = self.main_sound().0.and_then(|i| self.sounds().nth(i)) else { return Ok(0.0) };
        let first = self.packets(t.id)?.first().map_or(0, |p| p.pts) as f64 * f64::from(t.timebase.num) / f64::from(t.timebase.den);
        if let Some(m) = &t.matroska {
            return Ok(first - if m.codec_id == "A_OPUS" { 0.0 } else { m.codec_delay as f64 / 1e9 });
        }
        let edits = &t.edit_list;
        let late: u64 = edits.entries.iter().take_while(|e| e.is_empty()).map(|e| e.segment_duration).sum();
        let late = late as f64 / f64::from(edits.movie_timescale.max(1));
        let cut = edits.entries.iter().find(|e| !e.is_empty()).map_or(0, |e| e.media_time) as f64 / f64::from(t.timebase.den);
        let opus = t.codec().is_some_and(|c| &c.0 == b"Opus");
        Ok(first + late - if opus { 0.0 } else { cut })
    }
}

enum Target {
    Mp4(Box<mp4::Muxer<File>>, HashMap<u32, (mp4::StreamCopy, mp4::TrackId)>, mp4::TrackId),
    Mkv(Box<mkv::Muxer<File>>, HashMap<u32, (mkv::StreamCopy, mkv::TrackId)>, mkv::TrackId),
}

/// The new sound, encoded a little at a time.
struct Sound<'a> {
    wav: &'a Wav,
    /// The frame of the sound at the start of the video. Before the sound begins it is negative.
    from: i64,
    /// Frames from the start of the video to the end of the sound.
    len: u64,
    done: u64,
    encoder: AacEncoder,
}

impl Sound<'_> {
    fn next(&mut self) -> io::Result<Option<rusty_aac::EncodedPacket>> {
        loop {
            match self.encoder.next_packet() {
                Ok(p) => return Ok(Some(p)),
                Err(rusty_aac::Error::Again) => {}
                Err(rusty_aac::Error::Eof) => return Ok(None),
                Err(e) => return Err(other(e)),
            }
            let n = (self.len - self.done).min(8192);
            if n == 0 {
                self.encoder.finish();
                continue;
            }
            let (all, channels) = (self.wav.frames() as i64, self.wav.channels());
            let at = |f: u64| (self.from + f as i64).clamp(0, all) as usize;
            let mut x = vec![0.0; (self.from + self.done as i64).min(0).unsigned_abs().min(n) as usize * channels];
            self.wav.each(at(self.done)..at(self.done + n), |s| x.push(s));
            x.resize(n as usize * channels, 0.0);
            self.encoder.push_pcm(&x, channels as u16, self.wav.rate()).map_err(other)?;
            self.done += n;
        }
    }
}

/// The ending that suits the video `path` with a new sound.
pub fn ending(path: &Path) -> &'static str {
    let ends = |e: &str| path.extension().is_some_and(|x| x.eq_ignore_ascii_case(e));
    if ends("mkv") || ends("webm") {
        "mkv"
    } else if ends("mov") {
        "mov"
    } else {
        "mp4"
    }
}

/// How many sounds an MP4 or MKV file has. Nothing for other files.
pub fn sounds(path: &Path) -> Option<usize> {
    Some(Source::open(path).ok()?.main_sound().1)
}

/// See [`Source::begins`].
pub(crate) fn begins(path: &Path) -> f64 {
    Source::open(path).map_or(0.0, |s| s.begins())
}

/// Which of the sounds of an MP4 or MKV file is the main one, and how many there are.
pub(crate) fn main_sound(path: &Path) -> Option<(usize, usize)> {
    let (main, n) = Source::open(path).ok()?.main_sound();
    Some((main?, n))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Picture {
    None,
    /// It can be written again with a new sound.
    Copied,
    /// It cannot, and why.
    Stuck(&'static str),
}

/// Endings of videos that are only read, with ffmpeg.
const READ_ONLY: [&str; 17] = ["avi", "divx", "wmv", "asf", "flv", "f4v", "mpg", "mpeg", "vob", "ts", "m2ts", "mts", "m2t", "mxf", "dv", "rmvb", "ogv"];

/// Whether a file is a video, and whether a dub can go back into it.
pub fn picture(path: &Path) -> Picture {
    match Source::open(path) {
        Ok(s) if s.tracks().iter().any(|t| t.kind == TrackKind::Video) => Picture::Copied,
        Ok(_) => Picture::None,
        Err(e) if e.kind() == io::ErrorKind::Unsupported => {
            Picture::Stuck("This video is stored in fragments, as some recorders do, so its picture cannot be copied. The dub can be saved as sound or subtitles.")
        }
        Err(_) if path.is_file() && path.extension().is_some_and(|x| READ_ONLY.iter().any(|k| x.eq_ignore_ascii_case(k))) => {
            Picture::Stuck("Only MP4, MOV, MKV and WebM videos can be written again with a new sound. The dub of this one can be saved as sound or subtitles.")
        }
        Err(_) => Picture::None,
    }
}

/// Writes the video `origin` to `out`, as MKV, MOV or MP4 by its ending, with `wav` as its only sound.
/// `wav` lies in time as the sound imported from `origin`, or with `in_time` begins with the video. `lang` has
/// three letters. `go` gets the part done and stops the work by answering no.
pub fn with_sound(origin: &Path, wav: &Wav, in_time: bool, lang: &str, out: &Path, go: impl Fn(f32) -> bool) -> io::Result<()> {
    let part = out.with_extension("part");
    let done = write(origin, wav, in_time, lang, out, &part, go).and_then(|()| std::fs::rename(&part, out));
    if done.is_err() {
        let _ = std::fs::remove_file(part);
    }
    done
}

fn write(origin: &Path, wav: &Wav, in_time: bool, lang: &str, out: &Path, part: &Path, go: impl Fn(f32) -> bool) -> io::Result<()> {
    let mut source = Source::open(origin)?;
    let rate = wav.rate();
    if sf_index_for_rate(rate).is_none() {
        return Err(other(format!("a video cannot hold sound at {rate} Hz")));
    }
    let mkv_out = out.extension().is_some_and(|e| e.eq_ignore_ascii_case("mkv"));
    let begins = source.begins();
    // MKV can start the sound where its clock begins. In MP4 there is silence until then.
    let shift = if mkv_out { begins } else { 0.0 };
    let starts = if in_time { begins } else { source.sound_starts()? } - shift;
    let from = -(starts * f64::from(rate)).round() as i64;
    let channels = wav.channels() as u16;
    let config = AacEncoderConfig { bitrate_bps: if channels == 1 { 128_000 } else { 192_000 }, ..Default::default() };
    let mut encoder = AacEncoder::new(config);
    encoder.set_streaming(true);
    let priming = u64::from(encoder.priming_samples());
    let len = (wav.frames() as i64 - from).max(1) as u64;
    let mut sound = Sound { wav, from, len, done: 0, encoder };
    let about = audio_specific_config_bytes(rate, channels);

    let keep: Vec<Track> = source.tracks().iter().filter(|t| !t.chapter_track && matches!(t.kind, TrackKind::Video | TrackKind::Subtitle)).cloned().collect();
    let mut all: Vec<(f64, Packet)> = vec![];
    let mut plans = vec![];
    for t in keep {
        let packets = source.packets(t.id)?;
        let tick = f64::from(t.timebase.num) / f64::from(t.timebase.den);
        all.extend(packets.iter().map(|p| (p.dts.unwrap_or(p.pts) as f64 * tick, *p)));
        plans.push((t, packets));
    }
    // Stable, so the packets of a track stay in their order.
    all.sort_by(|a, b| (a.1.offset).cmp(&b.1.offset));
    let end = all.iter().map(|p| p.0).fold(shift + len as f64 / f64::from(rate), f64::max).max(0.001);

    let file = File::options().read(true).write(true).create(true).truncate(true).open(part)?;
    let mut target = if mkv_out {
        let mut copies = vec![];
        for (t, packets) in &plans {
            let copy = if t.matroska.is_some() { mkv::StreamCopy::plan(t, packets) } else { mkv::StreamCopy::plan_rounded(t, packets, 1_000_000) };
            match copy {
                Ok(c) => copies.push((t.id, c)),
                Err(e) if t.kind == TrackKind::Video => return Err(other(e)),
                Err(_) => {} // subtitles of a kind that does not fit
            }
        }
        let scales: Vec<_> = copies.iter().map(|c| c.1.clone()).collect();
        let mut options = MkvOptions { timestamp_scale: mkv::StreamCopy::timestamp_scale(&scales), ..Default::default() };
        if let Source::Mkv(d) = &source {
            options.title.clone_from(&d.info().title);
        }
        let mut m = mkv::Muxer::new(file, options).map_err(other)?;
        let mut ids = HashMap::new();
        for (id, c) in copies {
            let to = m.add_track(c.spec.clone()).map_err(other)?;
            ids.insert(id, (c, to));
        }
        let mut spec = mkv::TrackSpec::new(TrackKind::Audio, "A_AAC", Timebase::from_nanoseconds(1_000_000));
        let a = &mut spec.matroska;
        a.codec_private = Some(about);
        a.codec_delay = priming * 1_000_000_000 / u64::from(rate);
        a.language = lang.into();
        a.audio = Some(MatroskaAudio { sampling_frequency: f64::from(rate), output_sampling_frequency: None, channels: channels.into(), bit_depth: None, extra: vec![] });
        let audio = m.add_track(spec).map_err(other)?;
        if let Source::Mkv(d) = &source {
            m.set_chapters(d.chapters().to_vec()).map_err(other)?;
        }
        Target::Mkv(m.into(), ids, audio)
    } else {
        let scale = if let Source::Mp4(d) = &source { d.movie_timescale().max(1) } else { 1000 };
        let brand = if ending(out) == "mov" { Brand::QuickTime } else { Brand::Isom };
        let mut m = mp4::Muxer::new(file, MuxOptions { brand, faststart: true, movie_timescale: scale, ..Default::default() }).map_err(other)?;
        let mut ids = HashMap::new();
        for (t, packets) in &plans {
            match mp4::StreamCopy::plan(t, packets, scale) {
                Ok(mut c) => {
                    c.spec.references.clear(); // they name tracks of the old file
                    let to = m.add_track(c.spec.clone()).map_err(other)?;
                    ids.insert(t.id, (c, to));
                }
                Err(e) if t.kind == TrackKind::Video => return Err(other(e)),
                Err(_) => {}
            }
        }
        let entry = SampleEntrySpec::Audio { codec: AudioCodec::Aac, config: esds(&about), channels, sample_rate: rate };
        let mut spec = mp4::TrackSpec::new(TrackKind::Audio, rate, entry);
        if let Ok(l) = <[u8; 3]>::try_from(lang.as_bytes()) {
            spec.language = Language::Iso639(l);
        }
        let heard = (len as f64 * f64::from(scale) / f64::from(rate)).round() as u64;
        let edit = EditEntry { segment_duration: heard, media_time: priming as i64, media_rate: EditEntry::NORMAL_RATE };
        spec.edit_list = EditList { movie_timescale: scale, entries: vec![edit] };
        let audio = m.add_track(spec).map_err(other)?;
        if let Source::Mp4(d) = &source {
            m.set_metadata(d.metadata().to_vec()).map_err(other)?;
            m.set_chapters(mp4::StreamCopy::chapters(d.chapters())).map_err(other)?;
        }
        Target::Mp4(m.into(), ids, audio)
    };

    // The sound goes in along with the picture, so a player finds both close to each other.
    let mut heard = shift;
    let mut say = |target: &mut Target, until: f64| -> io::Result<()> {
        while heard <= until {
            let Some(p) = sound.next()? else {
                heard = f64::INFINITY;
                break;
            };
            match target {
                Target::Mp4(m, _, id) => {
                    let duration = Some(u64::from(p.duration));
                    m.write_packet(*id, &mp4::PacketIn { data: &p.data, pts: p.pts, dts: p.pts, duration, sync: true }).map_err(other)?;
                }
                Target::Mkv(m, _, id) => {
                    let ms = |f: i64| (f * 1000 + i64::from(rate) / 2) / i64::from(rate);
                    let (pts, next) = (ms(p.pts), ms(p.pts + i64::from(p.duration)));
                    let duration = Some((next - pts) as u64);
                    let pts = pts + (shift * 1000.0).round() as i64;
                    let block = mkv::PacketIn { data: &p.data, pts, duration, sync: true, discardable: false, discard_padding: None };
                    m.write_packet(*id, &block).map_err(other)?;
                }
            }
            heard = shift + (p.pts + i64::from(p.duration)) as f64 / f64::from(rate);
        }
        Ok(())
    };
    for (n, (at, p)) in all.iter().enumerate() {
        if n % 64 == 0 && !go((at / end) as f32) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        say(&mut target, *at)?;
        match &mut target {
            Target::Mp4(m, ids, _) => {
                if let Some((copy, id)) = ids.get(&p.track_id) {
                    let data = source.read(p)?;
                    m.write_packet(*id, &copy.packet(p, &data).map_err(other)?).map_err(other)?;
                }
            }
            Target::Mkv(m, ids, _) => {
                if let Some((copy, id)) = ids.get(&p.track_id) {
                    let data = source.read(p)?;
                    if let Some(block) = copy.packet(p, &data).map_err(other)? {
                        m.write_packet(*id, &block).map_err(other)?;
                    }
                }
            }
        }
    }
    say(&mut target, f64::MAX)?;
    let file = match target {
        Target::Mp4(m, ..) => m.finish(),
        Target::Mkv(m, ..) => m.finish(),
    }
    .map_err(other)?;
    file.sync_all()
}

/// How an MP4 file describes AAC sound, around its two bytes of settings.
fn esds(about: &[u8]) -> Vec<u8> {
    let tag = |tag: u8, body: &[u8]| [&[tag, 0x80, 0x80, 0x80, body.len() as u8], body].concat();
    let decoder = [&[0x40, 0x15][..], &[0; 11], &tag(5, about)].concat();
    let whole = [&[0, 0, 0][..], &tag(4, &decoder), &tag(6, &[2])].concat();
    [&[0; 4][..], &tag(3, &whole)].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Resampler, import, write_wav};

    /// Where the first loud sound is, in seconds.
    fn click(path: &Path) -> f64 {
        let w = Wav::open(path).unwrap();
        let x = Resampler::new(w.rate(), 48_000).file(&w, None, 0..w.frames() * 48_000 / w.rate() as usize);
        x.iter().position(|s| s.abs() > 0.2).unwrap() as f64 / 48_000.0
    }

    #[test]
    fn a_new_sound_stays_in_time_and_the_picture_stays_the_same() {
        let dir = std::env::temp_dir().join(format!("ct-video-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let silent = dir.join("silent.mp4");
        // Three seconds of "pictures", in the order of a video with B-frames.
        let entry = SampleEntrySpec::Visual { codec: mp4::VisualCodec::Avc, config: vec![1, 66, 0, 30, 255, 224, 0], width: 320, height: 180 };
        let file = File::options().read(true).write(true).create(true).truncate(true).open(&silent).unwrap();
        let mut m = mp4::Muxer::new(file, MuxOptions::default()).unwrap();
        let id = m.add_track(mp4::TrackSpec::new(TrackKind::Video, 30, entry)).unwrap();
        let image = |n: i64| vec![n as u8; 100 + n as usize];
        for n in 0..90 {
            let pts = n + [1, 2, 0][n as usize % 3];
            m.write_packet(id, &mp4::PacketIn { data: &image(n), pts, dts: n, duration: Some(1), sync: n % 30 == 0 }).unwrap();
        }
        m.finish().unwrap();
        assert_eq!((picture(&silent), sounds(&silent)), (Picture::Copied, Some(0)));

        let wav = dir.join("sound.wav");
        let x: Vec<f32> = (0..132_300).map(|i| if (44_100..44_600).contains(&i) { 0.8 * (i as f32 * 0.15).sin() } else { 0.0 }).collect();
        write_wav(&wav, &x, 44_100).unwrap();
        let at = click(&wav);

        // Each video becomes the origin of the next: its sound is imported and written again.
        let mut origin = silent;
        for end in ["mp4", "mkv", "mov", "mkv"] {
            let out = dir.join(format!("{}-{end}.{end}", origin.file_stem().unwrap().to_str().unwrap()));
            with_sound(&origin, &Wav::open(&wav).unwrap(), false, "por", &out, |_| true).unwrap();
            let mut s = Source::open(&out).unwrap();
            let kinds: Vec<_> = s.tracks().iter().map(|t| t.kind).collect();
            assert_eq!(kinds, [TrackKind::Video, TrackKind::Audio], "{end}");
            let id = s.tracks()[0].id;
            let packets = s.packets(id).unwrap();
            assert_eq!(packets.len(), 90);
            for (n, p) in packets.iter().enumerate() {
                assert_eq!(s.read(p).unwrap(), image(n as i64));
            }
            import(&out, &wav, &[], |_| true).unwrap();
            let heard = click(&wav) + s.sound_starts().unwrap();
            assert!((heard - at).abs() < 0.002, "{end}: {heard} instead of {at}");
            origin = out;
        }

        // Stopped: nothing is left.
        let before = std::fs::read_dir(&dir).unwrap().count();
        assert!(with_sound(&origin, &Wav::open(&wav).unwrap(), false, "por", &dir.join("no.mp4"), |_| false).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
