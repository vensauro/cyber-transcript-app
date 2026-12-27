//! Records the microphone and what the computer plays, each as a channel of one WAV file.
//!
//! Both devices have clocks of their own, and Windows sends nothing at all while the computer is
//! silent. So every block is placed by the time it was captured, and gaps are filled with silence.
//! Sound that arrived is never dropped. The file is readable at any moment, so a crash loses at
//! most the last second.

use crate::{Resampler, WavWriter};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Sample rate of recordings.
pub const RATE: u32 = 48_000;
/// A device that sends nothing for this long is taken to be silent.
const PATIENCE: Duration = Duration::from_millis(1000);
/// Smaller holes than this are only jitter in the times.
const HOLE: Duration = Duration::from_millis(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Microphone,
    /// Everything the computer plays.
    Computer,
}

/// Sound from a device, one channel.
pub struct Block {
    pub rate: u32,
    /// When its first sample was captured.
    pub at: Instant,
    pub sound: Vec<f32>,
}

/// Something that sends blocks for as long as it lives. A block of rate 0 says that it broke.
pub trait Input {
    /// True when it should be opened again, such as when another device became the default.
    fn stale(&self) -> bool {
        false
    }
}

pub type Open = Box<dyn FnMut(Sender<(usize, Block)>, usize) -> Result<Box<dyn Input>, String> + Send>;

/// Converts a stream piece by piece, exactly as converting it whole would.
pub struct Flow {
    r: Option<Resampler>,
    /// Input still needed, which starts at `first`.
    buf: Vec<f32>,
    first: i64,
    out: usize,
}

impl Flow {
    pub fn new(from: u32, to: u32) -> Flow {
        let r = (from != to).then(|| Resampler::new(from, to));
        let first = r.as_ref().map_or(0, |r| r.needs(&(0..1)).start);
        Flow { r, buf: vec![0.0; -first as usize], first, out: 0 }
    }

    pub fn push(&mut self, x: &[f32]) -> Vec<f32> {
        let Some(r) = &self.r else { return x.to_vec() };
        self.buf.extend_from_slice(x);
        let have = self.first + self.buf.len() as i64;
        let mut end = self.out.max(r.len(have.max(0) as usize));
        while end > self.out && r.needs(&(end - 1..end)).end > have {
            end -= 1;
        }
        if end == self.out {
            return vec![];
        }
        let need = r.needs(&(self.out..end));
        self.buf.drain(..(need.start - self.first) as usize);
        self.first = need.start;
        let made = r.run(&self.buf, self.first, self.out..end);
        self.out = end;
        made
    }
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    frames: AtomicU64,
    /// The loudest sample of each track since it was last asked for, as bits of an f32.
    levels: [AtomicU32; 2],
    /// Tracks whose device is missing at the moment.
    missing: [AtomicBool; 2],
    trouble: Mutex<Option<String>>,
}

pub struct Recorder {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<io::Result<u64>>>,
}

struct Track {
    open: Open,
    input: Option<Box<dyn Input>>,
    flow: Flow,
    rate: u32,
    queue: VecDeque<f32>,
    /// Frames since the start, silence included, and when the next block should begin.
    got: u64,
    next: Option<Instant>,
    /// How far the track runs ahead of the clock, in frames, evened out.
    ahead: f64,
    heard: Instant,
    tried: Instant,
}

impl Track {
    fn silence(&mut self, to: u64) {
        let n = to.saturating_sub(self.got);
        self.queue.extend(std::iter::repeat_n(0.0, n as usize));
        self.got += n;
    }

    fn take(&mut self, b: Block, began: Instant) {
        self.heard = Instant::now();
        let hole = self.next.is_none_or(|n| b.at > n + HOLE);
        if hole || b.rate != self.rate {
            self.flow = Flow::new(b.rate, RATE);
            self.rate = b.rate;
            self.silence((b.at.saturating_duration_since(began).as_secs_f64() * f64::from(RATE)) as u64);
            self.ahead = 0.0;
        }
        self.next = Some(b.at + Duration::from_secs_f64(b.sound.len() as f64 / f64::from(b.rate)));
        let mut x = self.flow.push(&b.sound);
        // No two sound devices run equally fast. A sample more or less in a block, which nobody
        // hears, keeps the tracks together for hours.
        let end = self.next.map_or(0.0, |n| n.saturating_duration_since(began).as_secs_f64() * f64::from(RATE));
        self.ahead += ((self.got + x.len() as u64) as f64 - end - self.ahead) * 0.02;
        if self.ahead.abs() > 240.0 && x.len() > 100 {
            x = squeeze(&x, if self.ahead > 0.0 { x.len() - 1 } else { x.len() + 1 });
        }
        self.got += x.len() as u64;
        self.queue.extend(x);
    }
}

/// The same sound in `n` samples, a few more or less than it has.
fn squeeze(x: &[f32], n: usize) -> Vec<f32> {
    let step = (x.len() - 1) as f64 / (n - 1) as f64;
    (0..n)
        .map(|i| {
            let at = i as f64 * step;
            let k = (at as usize).min(x.len() - 2);
            x[k] + (x[k + 1] - x[k]) * (at - k as f64) as f32
        })
        .collect()
}

impl Recorder {
    /// Starts recording to `path`, with a channel for each source. `heard` gets the sound of each
    /// track as it is written.
    pub fn start(path: &Path, from: &[Source], heard: impl FnMut(usize, &[f32]) + Send + 'static) -> Result<Recorder, String> {
        Recorder::with(path, from.iter().map(|s| device(*s)).collect(), heard)
    }

    pub fn with(path: &Path, from: Vec<Open>, mut heard: impl FnMut(usize, &[f32]) + Send + 'static) -> Result<Recorder, String> {
        let mut file = WavWriter::create(path, RATE, from.len()).map_err(|e| e.to_string())?;
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let (ready, started) = mpsc::channel();
        let work = move || {
            let (send, blocks) = mpsc::channel();
            let began = Instant::now();
            let mut tracks = vec![];
            for (i, mut open) in from.into_iter().enumerate() {
                match open(send.clone(), i) {
                    Ok(input) => tracks.push(Track {
                        open,
                        input: Some(input),
                        flow: Flow::new(RATE, RATE),
                        rate: 0,
                        queue: VecDeque::new(),
                        got: 0,
                        next: None,
                        ahead: 0.0,
                        heard: began,
                        tried: began,
                    }),
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return Ok(0);
                    }
                }
            }
            let _ = ready.send(Ok(()));
            let _awake = Awake::new();
            let (mut flushed, mut synced) = (began, began);
            let mut out = vec![];
            let mut ending: Option<Instant> = None;
            loop {
                let mut next = blocks.recv_timeout(Duration::from_millis(40));
                while let Ok((i, b)) = next {
                    let t: &mut Track = &mut tracks[i];
                    if b.rate == 0 {
                        t.input = None;
                    } else {
                        t.take(b, began);
                    }
                    next = blocks.try_recv().map_err(|_| RecvTimeoutError::Timeout);
                }
                let now = Instant::now();
                // What was captured before the stop still arrives for a moment.
                if s.stop.load(Relaxed) && ending.is_none() {
                    ending = Some(now);
                }
                let last = ending.is_some_and(|e| now > e + Duration::from_millis(200));
                for (i, t) in tracks.iter_mut().enumerate() {
                    if now > t.tried + Duration::from_secs(1) && ending.is_none() {
                        t.tried = now;
                        if t.input.as_ref().is_none_or(|x| x.stale()) {
                            t.input = None;
                            t.input = (t.open)(send.clone(), i).ok();
                        }
                        s.missing[i].store(t.input.is_none(), Relaxed);
                    }
                    if now > t.heard + PATIENCE {
                        t.silence(((now - began - PATIENCE).as_secs_f64() * f64::from(RATE)) as u64);
                    }
                }
                if last {
                    let end = tracks.iter().map(|t| t.got).max().unwrap_or(0);
                    tracks.iter_mut().for_each(|t| t.silence(end));
                }
                let n = tracks.iter().map(|t| t.queue.len()).min().unwrap_or(0);
                if n > 0 {
                    let ch = tracks.len();
                    out.clear();
                    out.resize(n * ch, 0.0);
                    for (i, t) in tracks.iter_mut().enumerate() {
                        let x: Vec<f32> = t.queue.drain(..n).collect();
                        let top = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                        let _ = s.levels[i].try_update(Relaxed, Relaxed, |b| Some(f32::from_bits(b).max(top).to_bits()));
                        x.iter().enumerate().for_each(|(k, v)| out[k * ch + i] = *v);
                        heard(i, &x);
                    }
                    if let Err(e) = file.write(&out) {
                        *s.trouble.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
                        break;
                    }
                    s.frames.fetch_add(n as u64, Relaxed);
                }
                if now > flushed + Duration::from_secs(1) {
                    flushed = now;
                    let deep = now > synced + Duration::from_secs(10);
                    if deep {
                        synced = now;
                    }
                    if let Err(e) = file.save(deep) {
                        *s.trouble.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
                        break;
                    }
                }
                if last {
                    break;
                }
            }
            drop(tracks);
            file.finish().map(|()| s.frames.load(Relaxed))
        };
        let thread = std::thread::Builder::new().name("record".into()).spawn(work).map_err(|e| e.to_string())?;
        started.recv().map_err(|_| "recording did not start".to_string())??;
        Ok(Recorder { shared, thread: Some(thread) })
    }

    pub fn seconds(&self) -> f64 {
        self.shared.frames.load(Relaxed) as f64 / f64::from(RATE)
    }

    /// The loudest sample of a track since the last call.
    pub fn level(&self, track: usize) -> f32 {
        f32::from_bits(self.shared.levels[track].swap(0, Relaxed))
    }

    /// The device of this track is gone. It is tried again every second.
    pub fn is_missing(&self, track: usize) -> bool {
        self.shared.missing[track].load(Relaxed)
    }

    /// Why recording ended by itself, such as a full disk.
    pub fn trouble(&self) -> Option<String> {
        self.shared.trouble.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Ends the recording. Returns its length in frames once the file is complete.
    pub fn stop(mut self) -> io::Result<u64> {
        self.shared.stop.store(true, Relaxed);
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(r)) => r,
            _ => Err(io::Error::other("the recording stopped unexpectedly")),
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Keeps the computer from falling asleep during a recording.
struct Awake;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetThreadExecutionState(flags: u32) -> u32;
}

impl Awake {
    fn new() -> Awake {
        #[cfg(windows)]
        // SAFETY: a plain call. Continuous, system required; it ends with this thread.
        unsafe {
            SetThreadExecutionState(0x8000_0001);
        }
        Awake
    }
}

struct Device {
    _stream: Stream,
    id: Option<cpal::DeviceId>,
    source: Source,
}

fn default(source: Source) -> Option<cpal::Device> {
    let host = cpal::default_host();
    match source {
        Source::Microphone => host.default_input_device(),
        Source::Computer => host.default_output_device(),
    }
}

/// The name of the device that would be recorded now.
pub fn device_name(source: Source) -> Option<String> {
    // A thread of its own, which ends: asking changes the thread's COM mode for good. Windows opens
    // sound devices on the same pool of threads the app works on, and fails to on one so changed.
    let ask = move || default(source)?.description().ok().map(|d| d.name().to_owned());
    std::thread::spawn(ask).join().ok()?
}

impl Input for Device {
    fn stale(&self) -> bool {
        let id = default(self.source).and_then(|d| d.id().ok());
        id.is_some() && id != self.id
    }
}

fn device(source: Source) -> Open {
    Box::new(move |send, track| {
        #[cfg(target_os = "linux")]
        if source == Source::Computer {
            return monitor(send, track);
        }
        let none = match source {
            Source::Microphone => "No microphone found.",
            Source::Computer => "No speakers or headphones found.",
        };
        let d = default(source).ok_or(none)?;
        let c = match source {
            Source::Microphone => d.default_input_config(),
            Source::Computer => d.default_output_config(), // Windows then records what it plays
        }
        .map_err(|e| format!("{none} ({e})"))?;
        let id = d.id().ok();
        let stream = match c.sample_format() {
            SampleFormat::F32 => listen::<f32>(&d, c.config(), send, track),
            SampleFormat::I16 => listen::<i16>(&d, c.config(), send, track),
            SampleFormat::I32 => listen::<i32>(&d, c.config(), send, track),
            SampleFormat::U8 => listen::<u8>(&d, c.config(), send, track),
            f => Err(format!("The device records {f}, which is not supported.")),
        }?;
        Ok(Box::new(Device { _stream: stream, id, source }))
    })
}

fn listen<T: SizedSample>(d: &cpal::Device, c: StreamConfig, send: Sender<(usize, Block)>, track: usize) -> Result<Stream, String>
where
    f32: FromSample<T>,
{
    let (ch, rate) = (c.channels as usize, c.sample_rate);
    let broken = send.clone();
    let stream = d
        .build_input_stream(
            c,
            move |x: &[T], info: &cpal::InputCallbackInfo| {
                let t = info.timestamp();
                let ago = t.callback.saturating_duration_since(t.capture);
                let at = Instant::now().checked_sub(ago).unwrap_or_else(Instant::now);
                let sound = x.chunks_exact(ch).map(|f| f.iter().map(|s| f32::from_sample(*s)).sum::<f32>() / ch as f32).collect();
                let _ = send.send((track, Block { rate, at, sound }));
            },
            move |e| {
                use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
                if !matches!(e.kind(), DeviceChanged | RealtimeDenied | Xrun) {
                    let _ = broken.send((track, Block { rate: 0, at: Instant::now(), sound: vec![] }));
                }
            },
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Linux has no recording of what is played in ALSA, but the sound server offers it.
#[cfg(target_os = "linux")]
fn monitor(send: Sender<(usize, Block)>, track: usize) -> Result<Box<dyn Input>, String> {
    use std::io::Read;
    use std::process::{Child, Command, Stdio};
    struct Parec(Child);
    impl Input for Parec {}
    impl Drop for Parec {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = Command::new("parec")
        .args(["-d", "@DEFAULT_MONITOR@", "--format=s16le", "--rate=48000", "--channels=1", "--latency-msec=50"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Recording the computer's sound needs \"parec\", from the package pulseaudio-utils.")?;
    let mut out = child.stdout.take().ok_or("parec gave nothing")?;
    std::thread::spawn(move || {
        let mut buf = [0u8; 1920]; // 20 ms
        while out.read_exact(&mut buf).is_ok() {
            let sound: Vec<f32> = buf.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect();
            let at = Instant::now().checked_sub(Duration::from_millis(20)).unwrap_or_else(Instant::now);
            if send.send((track, Block { rate: RATE, at, sound })).is_err() {
                return;
            }
        }
        let _ = send.send((track, Block { rate: 0, at: Instant::now(), sound: vec![] }));
    });
    Ok(Box::new(Parec(child)))
}

/// Plays files as if they were devices, in real time. For tests.
pub fn pretend(path: &Path) -> Result<Open, String> {
    let wav = Arc::new(crate::Wav::open(path).map_err(|e| e.to_string())?);
    struct Tape(Arc<AtomicBool>);
    impl Input for Tape {}
    impl Drop for Tape {
        fn drop(&mut self) {
            self.0.store(true, Relaxed);
        }
    }
    Ok(Box::new(move |send, track| {
        let (wav, stop) = (wav.clone(), Arc::new(AtomicBool::new(false)));
        let ended = stop.clone();
        std::thread::spawn(move || {
            let (began, rate) = (Instant::now(), wav.rate());
            let n = rate as usize / 50;
            for i in 0..wav.frames() / n {
                let at = began + Duration::from_millis(20 * i as u64);
                std::thread::sleep((at + Duration::from_millis(20)).saturating_duration_since(Instant::now()));
                let sound: Vec<f32> = (i * n..(i + 1) * n).map(|f| wav.mono(f)).collect();
                // Like Windows, send nothing while nothing plays.
                if ended.load(Relaxed) || sound.iter().any(|s| *s != 0.0) && send.send((track, Block { rate, at, sound })).is_err() {
                    return;
                }
            }
        });
        Ok(Box::new(Tape(stop)))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Wav, resample, write_wav};

    #[test]
    fn a_stream_converts_like_a_file() {
        let x: Vec<f32> = (0..44_100).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        for (from, to) in [(44_100, 48_000), (48_000, 16_000), (16_000, 48_000)] {
            let whole = resample(&x, from, to);
            let (mut f, mut got, mut at) = (Flow::new(from, to), vec![], 0);
            for n in [1, 7, 441, 480, 3000, 13].iter().cycle() {
                let end = (at + n).min(x.len());
                got.extend(f.push(&x[at..end]));
                at = end;
                if at == x.len() {
                    break;
                }
            }
            assert!(whole.len() - got.len() < 80, "{from} to {to}: {} of {}", got.len(), whole.len());
            assert!(got.iter().zip(&whole).all(|(a, b)| (a - b).abs() < 1e-5), "{from} to {to}");
        }
    }

    /// Devices that run 0.03% too fast or too slow stay with the clock for 20 minutes, without
    /// holes, and with times that jitter by up to 4 ms.
    #[test]
    fn devices_with_other_clocks_stay_together() {
        for off in [-3e-4, 3e-4] {
            let began = Instant::now();
            let mut t = Track {
                open: Box::new(|_, _| Err(String::new())),
                input: None,
                flow: Flow::new(RATE, RATE),
                rate: RATE,
                queue: VecDeque::new(),
                got: 0,
                next: Some(began),
                ahead: 0.0,
                heard: began,
                tried: began,
            };
            let blocks = 120_000u64;
            let mut least = usize::MAX;
            for i in 0..blocks {
                let real = i as f64 * 0.01 * (1.0 + off) + (i * 7919 % 41) as f64 * 1e-4;
                let before = t.queue.len();
                t.take(Block { rate: RATE, at: began + Duration::from_secs_f64(real), sound: vec![0.5; 480] }, began);
                assert!(t.queue.iter().all(|s| (*s - 0.5).abs() < 1e-6));
                least = least.min(t.queue.len() - before);
                t.queue.clear();
            }
            let should = blocks as f64 * 0.01 * (1.0 + off) * f64::from(RATE);
            assert!((t.got as f64 - should).abs() < 480.0 && least >= 479, "{} {should}", t.got);
        }
    }

    /// Two sources with silence in different places, one of which breaks: everything lands where
    /// it was, and nothing is lost.
    #[test]
    fn tracks_stay_together_through_gaps() {
        let dir = std::env::temp_dir().join(format!("ct-record-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tone = |spans: &[(f32, f32)], rate: u32| -> Vec<f32> {
            (0..rate as usize * 4)
                .map(|i| {
                    let t = i as f32 / rate as f32;
                    if spans.iter().any(|s| t >= s.0 && t < s.1) { 0.5 * (t * 2000.0).sin() + 0.01 } else { 0.0 }
                })
                .collect()
        };
        write_wav(dir.join("a.wav"), &tone(&[(0.0, 4.0)], 44_100), 44_100).unwrap();
        write_wav(dir.join("b.wav"), &tone(&[(0.5, 1.0), (2.5, 3.0)], 48_000), 48_000).unwrap();
        let from = vec![pretend(&dir.join("a.wav")).unwrap(), pretend(&dir.join("b.wav")).unwrap()];
        let said = Arc::new(Mutex::new([0usize; 2]));
        let count = said.clone();
        let r = Recorder::with(&dir.join("out.wav"), from, move |t, x| count.lock().unwrap()[t] += x.len()).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        // Readable while it is still being written.
        assert!(Wav::open(dir.join("out.wav")).unwrap().seconds() > 0.05);
        std::thread::sleep(Duration::from_millis(2700));
        let frames = r.stop().unwrap();
        let w = Wav::open(dir.join("out.wav")).unwrap();
        assert_eq!((w.channels(), w.frames() as u64), (2, frames));
        assert_eq!(*said.lock().unwrap(), [frames as usize; 2]);
        let mut x = vec![];
        w.each(0..w.frames(), |s| x.push(s));
        let loud = |ch: usize, a: f32, b: f32| {
            let part: Vec<f32> = x[(a * 96_000.0) as usize / 2 * 2..(b * 96_000.0) as usize / 2 * 2].iter().skip(ch).step_by(2).copied().collect();
            part.iter().filter(|s| s.abs() > 0.004).count() as f32 / part.len() as f32
        };
        assert!(loud(0, 0.1, 3.8) > 0.95, "{}", loud(0, 0.1, 3.8));
        for (a, b, on) in [(0.1, 0.45, false), (0.56, 0.95, true), (1.1, 2.4, false), (2.56, 2.95, true), (3.1, 3.8, false)] {
            assert_eq!(loud(1, a, b) > 0.9, on, "{a} to {b}: {}", loud(1, a, b));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
