//! Speech for other programs on this computer, such as the Discord bot. It answers the requests that
//! the bot sends to the server of omnivoice.cpp, with the voice model of Cyber Transcript:
//!
//! cyber-voice-server --models folder --voices folder [--port 8080] [--host 127.0.0.1]
//!     [--lang pt] [--device CPU]
//!
//! GET /health, and POST /v1/audio/speech with JSON: `input`, and if wanted `voice`, `ref_wav_path`
//! with `ref_txt_path`, `steps`, `language`, `seed` and `response_format` (`wav` or `pcm`).

use ct_voice::{Engine, RATE, Speech, Voice};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Holds the key that clients must send. Not an option: other users of the computer can see those.
const KEY: &str = "CYBER_TRANSCRIPT_KEY";
const KEY_LEAST: usize = 16;

/// Steps of refinement when the request does not say.
const STEPS: u32 = 32;
/// The same text comes out the same each time, unless the request brings another number.
const SEED: u64 = 42;
const HEAD_MOST: usize = 16 << 10;
const BODY_MOST: usize = 64 << 10;
/// Letters in one text. Discord allows 4000 at most.
const TEXT_MOST: usize = 5000;
const SOUND_MOST: u64 = 64 << 20;
const WORDS_MOST: u64 = 16 << 10;
/// Requests that wait while another one is spoken.
const LINE: usize = 16;
const CLIENTS: usize = 64;
/// A request must have arrived whole by then.
const ARRIVE: Duration = Duration::from_secs(10);
/// How often it looks whether the client is still there.
const LOOK: Duration = Duration::from_millis(100);

/// Writes what happens. A closed terminal does not matter.
fn log(what: impl std::fmt::Display) {
    let _ = writeln!(std::io::stderr(), "{what}");
}

struct Ask {
    text: String,
    lang: String,
    voice: Voice,
    steps: u32,
    seed: u64,
}

type Made = Result<Option<Vec<f32>>, String>;

struct Order {
    ask: Ask,
    stop: Arc<AtomicBool>,
    done: mpsc::Sender<Made>,
}

struct Shop {
    voices: PathBuf,
    lang: String,
    key: Option<[u8; 32]>,
    orders: mpsc::SyncSender<Order>,
    ready: AtomicBool,
    quit: Arc<AtomicBool>,
    clients: AtomicUsize,
}

struct Reply {
    status: u16,
    kind: &'static str,
    body: Vec<u8>,
}

fn json(status: u16, body: serde_json::Value) -> Reply {
    Reply { status, kind: "application/json", body: body.to_string().into_bytes() }
}

fn refuse(status: u16, why: impl std::fmt::Display) -> Reply {
    let kind = if status < 500 { "invalid_request_error" } else { "server_error" };
    json(status, serde_json::json!({ "error": { "message": why.to_string(), "type": kind } }))
}

#[derive(Default)]
struct Request {
    method: String,
    path: String,
    /// Sent by a page in a browser.
    web: bool,
    key: Option<String>,
    body: Vec<u8>,
}

/// Reads one request, no longer than [`ARRIVE`] and no bigger than the limits. `None`: the client left.
fn receive(s: &mut TcpStream) -> Result<Option<Request>, Reply> {
    let end = Instant::now() + ARRIVE;
    let mut got = Vec::new();
    let more = |s: &mut TcpStream, got: &mut Vec<u8>| {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(refuse(408, "the request took too long to arrive"));
        }
        let _ = s.set_read_timeout(Some(left));
        let mut b = [0; 8192];
        match s.read(&mut b) {
            Ok(n) => {
                got.extend_from_slice(&b[..n]);
                Ok(n > 0)
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => Ok(true),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Err(refuse(408, "the request took too long to arrive")),
            Err(_) => Ok(false),
        }
    };
    let (mut r, start, length) = loop {
        let mut room = [httparse::EMPTY_HEADER; 64];
        let mut head = httparse::Request::new(&mut room);
        if let httparse::Status::Complete(start) = head.parse(&got).map_err(|e| refuse(400, format!("not HTTP: {e}")))? {
            break about(&head).map(|(r, length)| (r, start, length))?;
        }
        if got.len() > HEAD_MOST {
            return Err(refuse(431, "the head of the request is too big"));
        }
        if !more(s, &mut got)? {
            return Ok(None);
        }
    };
    if length > BODY_MOST {
        return Err(refuse(413, format!("the request is bigger than {BODY_MOST} bytes")));
    }
    while got.len() < start + length {
        if !more(s, &mut got)? {
            return Ok(None);
        }
    }
    r.body = got[start..start + length].to_vec();
    Ok(Some(r))
}

/// What the head says, and how long the body is.
fn about(head: &httparse::Request) -> Result<(Request, usize), Reply> {
    let path = head.path.unwrap_or("").split('?').next().unwrap_or("").to_owned();
    let mut r = Request { method: head.method.unwrap_or("").to_owned(), path, ..Default::default() };
    let mut length = None;
    for h in head.headers.iter() {
        let value = String::from_utf8_lossy(h.value).trim().to_owned();
        match h.name.to_ascii_lowercase().as_str() {
            "content-length" => {
                let n = value.parse::<usize>().map_err(|_| refuse(400, "Content-Length is not a number"))?;
                if length.replace(n).is_some_and(|before| before != n) {
                    return Err(refuse(400, "two different lengths"));
                }
            }
            "transfer-encoding" => return Err(refuse(411, "send the length of the request in Content-Length")),
            "origin" => r.web = true,
            "authorization" => r.key = value.split_once(' ').filter(|(how, _)| how.eq_ignore_ascii_case("bearer")).map(|(_, k)| k.trim().to_owned()),
            _ => {}
        }
    }
    Ok((r, length.unwrap_or(0)))
}

fn send(s: &mut TcpStream, r: &Reply) -> std::io::Result<()> {
    let name = match r.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        411 => "Length Required",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    s.set_write_timeout(Some(Duration::from_secs(30)))?;
    let head = format!("HTTP/1.1 {} {name}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", r.status, r.kind, r.body.len());
    s.write_all(&[head.as_bytes(), &r.body].concat())?;
    s.shutdown(Shutdown::Write)?;
    // Closing on a client that still sends would take the answer away from it.
    s.set_read_timeout(Some(Duration::from_millis(500)))?;
    let (mut b, mut left) = ([0; 8192], 64);
    while left > 0 && s.read(&mut b).is_ok_and(|n| n > 0) {
        left -= 1;
    }
    Ok(())
}

/// Whether the client hung up.
fn gone(s: &TcpStream) -> bool {
    if s.set_nonblocking(true).is_err() {
        return true;
    }
    let left = match s.peek(&mut [0]) {
        Ok(n) => n == 0,
        Err(e) => !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted),
    };
    s.set_nonblocking(false).is_err() || left
}

#[derive(Deserialize)]
struct Body {
    input: String,
    #[serde(default)]
    voice: Option<String>,
    #[serde(default)]
    ref_wav_path: Option<String>,
    #[serde(default)]
    ref_txt_path: Option<String>,
    #[serde(default)]
    steps: Option<u32>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    seed: Option<i64>,
    #[serde(default)]
    response_format: Option<String>,
}

/// The real place of a file, only when it is inside `folder` and not bigger than `most`.
fn inside(folder: &Path, file: &Path, most: u64) -> Option<PathBuf> {
    // Just looking for a file on another computer would already send Windows' sign-in there.
    if let Some(Component::Prefix(p)) = file.components().next()
        && !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    {
        return None;
    }
    let file = file.canonicalize().ok().filter(|f| f.starts_with(folder))?;
    file.metadata().is_ok_and(|m| m.is_file() && m.len() <= most).then_some(file)
}

/// The voice that is asked for. Without one, the model makes one up.
fn voice(voices: &Path, b: &Body) -> Result<Voice, Reply> {
    let name = b.voice.as_deref().unwrap_or("");
    if name.is_empty() || name == "normal" {
        return Ok(Voice { audio: vec![], text: String::new() });
    }
    let given = |p: &Option<String>| p.clone().filter(|p| !p.is_empty()).map(PathBuf::from);
    let (sound, words) = match (given(&b.ref_wav_path), given(&b.ref_txt_path)) {
        (Some(s), Some(w)) => (s, w),
        _ => (voices.join(format!("{name}.wav")), voices.join(format!("{name}.txt"))),
    };
    // The same answer for a file that is missing and one that is elsewhere: nobody can search the disk with it.
    let missing = || refuse(404, format!("the voice {name:?} needs a .wav and a .txt inside the voices folder"));
    let folder = voices.canonicalize().map_err(|_| missing())?;
    let ends = |p: &Path, e: &str| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(e));
    let sound = inside(&folder, &sound, SOUND_MOST).filter(|p| ends(p, "wav")).ok_or_else(missing)?;
    let words = inside(&folder, &words, WORDS_MOST).filter(|p| ends(p, "txt")).ok_or_else(missing)?;
    let words = std::fs::read_to_string(words).map_err(|e| refuse(400, format!("the text of the voice {name:?}: {e}")))?;
    if words.trim().is_empty() {
        return Err(refuse(400, format!("the text of the voice {name:?} is empty")));
    }
    let audio = ct_audio::voice(&sound, RATE).map_err(|_| refuse(400, format!("the sound of the voice {name:?} cannot be read")))?;
    if audio.len() < RATE as usize / 2 {
        return Err(refuse(400, format!("the sound of the voice {name:?} is too short")));
    }
    Ok(Voice { audio, text: words.trim().to_owned() })
}

/// The sound as the client gets it: 16 bits, one channel, at [`RATE`].
fn sound(x: &[f32], raw: bool) -> Reply {
    let bytes = x.len() as u32 * 2;
    let mut body = Vec::with_capacity(44 + bytes as usize);
    if !raw {
        body.extend(b"RIFF");
        body.extend((bytes + 36).to_le_bytes());
        body.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        body.extend(RATE.to_le_bytes());
        body.extend((RATE * 2).to_le_bytes());
        body.extend(b"\x02\0\x10\0data");
        body.extend(bytes.to_le_bytes());
    }
    body.extend(x.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes()));
    Reply { status: 200, kind: if raw { "audio/pcm" } else { "audio/wav" }, body }
}

impl Shop {
    /// The answer, or nothing when the client left.
    fn answer(&self, s: &mut TcpStream) -> Result<Option<Reply>, Reply> {
        let Some(r) = receive(s)? else { return Ok(None) };
        // A web page can reach this computer's own servers too, and has no business here.
        if r.web {
            return Err(refuse(403, "not for web pages"));
        }
        match (r.method.as_str(), r.path.as_str()) {
            ("GET" | "HEAD", "/health") if self.ready.load(SeqCst) => Ok(Some(json(200, serde_json::json!({ "status": "ok" })))),
            ("GET" | "HEAD", "/health") => Ok(Some(json(503, serde_json::json!({ "status": "loading" })))),
            (_, "/health") => Err(refuse(405, "use GET")),
            _ if self.key.is_some_and(|k| r.key.is_none_or(|got| <[u8; 32]>::from(Sha256::digest(got)) != k)) => {
                Err(refuse(401, "send the key as `Authorization: Bearer …`"))
            }
            ("POST", "/v1/audio/speech") => self.speech(s, &r.body),
            (_, "/v1/audio/speech") => Err(refuse(405, "use POST")),
            _ => Err(refuse(404, "there is only /v1/audio/speech and /health")),
        }
    }

    fn speech(&self, s: &TcpStream, body: &[u8]) -> Result<Option<Reply>, Reply> {
        let clock = Instant::now();
        let b: Body = serde_json::from_slice(body).map_err(|e| refuse(400, format!("the request cannot be read: {e}")))?;
        let letters = b.input.chars().count();
        if b.input.trim().is_empty() || b.input.contains('\0') {
            return Err(refuse(400, "`input` has no text"));
        }
        if letters > TEXT_MOST {
            return Err(refuse(400, format!("`input` has {letters} letters, and {TEXT_MOST} is the most")));
        }
        let steps = b.steps.unwrap_or(STEPS);
        if !(1..=100).contains(&steps) {
            return Err(refuse(400, "`steps` goes from 1 to 100"));
        }
        let raw = match b.response_format.as_deref() {
            Some("wav") => false,
            None | Some("pcm") => true,
            Some(_) => return Err(refuse(400, "`response_format` is `wav` or `pcm`")),
        };
        let lang = b.language.clone().unwrap_or_else(|| self.lang.clone());
        if lang.contains('\0') {
            return Err(refuse(400, "`language` is not a language"));
        }
        let voice = voice(&self.voices, &b)?;
        let seed = b.seed.and_then(|s| u64::try_from(s).ok()).unwrap_or(SEED);
        let stop = Arc::new(AtomicBool::new(false));
        let (done, made) = mpsc::channel();
        let order = Order { ask: Ask { text: b.input, lang, voice, steps, seed }, stop: stop.clone(), done };
        let stopping = || refuse(503, "the server is stopping");
        self.orders.try_send(order).map_err(|e| match e {
            mpsc::TrySendError::Full(_) => refuse(503, "too many requests are waiting. Try again later."),
            mpsc::TrySendError::Disconnected(_) => stopping(),
        })?;
        loop {
            match made.recv_timeout(LOOK) {
                Ok(Ok(Some(x))) => {
                    let (length, took) = (x.len() as f32 / RATE as f32, clock.elapsed().as_secs_f32());
                    log(format!("{letters} letters, {steps} steps: {length:.1} s of speech in {took:.2} s"));
                    return Ok(Some(sound(&x, raw)));
                }
                Ok(Ok(None)) | Err(mpsc::RecvTimeoutError::Disconnected) => return Err(stopping()),
                Ok(Err(e)) => return Err(refuse(500, e)),
                Err(mpsc::RecvTimeoutError::Timeout) if gone(s) => {
                    stop.store(true, SeqCst);
                    log("cancelled: the client left");
                    return Ok(None);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn client(&self, mut s: TcpStream) {
        let _ = s.set_nodelay(true);
        let reply = match self.answer(&mut s) {
            Ok(None) => return,
            Ok(Some(r)) => r,
            Err(r) => {
                log(format!("refused with {}: {}", r.status, String::from_utf8_lossy(&r.body)));
                r
            }
        };
        let _ = send(&mut s, &reply);
    }
}

/// Counts a client for as long as it lives, whatever happens to its thread.
struct Seat(Arc<Shop>);

impl Drop for Seat {
    fn drop(&mut self) {
        self.0.clients.fetch_sub(1, SeqCst);
    }
}

/// Takes clients on other threads, and speaks for one after the other on this one, until `quit`.
/// `load` gets the model ready and returns what speaks.
fn serve<S>(
    door: TcpListener,
    (voices, lang, key): (PathBuf, String, Option<[u8; 32]>),
    quit: Arc<AtomicBool>,
    load: impl FnOnce() -> Result<S, String>,
) -> Result<(), String>
where
    S: FnMut(&Ask, &mut dyn FnMut() -> bool) -> Made,
{
    let (orders, line) = mpsc::sync_channel::<Order>(LINE);
    let shop = Arc::new(Shop { voices, lang, key, orders, ready: AtomicBool::new(false), quit, clients: AtomicUsize::new(0) });
    let host = shop.clone();
    std::thread::spawn(move || {
        for s in door.incoming() {
            if host.quit.load(SeqCst) {
                return;
            }
            let Ok(s) = s else {
                std::thread::sleep(LOOK); // out of files, most likely
                continue;
            };
            if host.clients.fetch_add(1, SeqCst) >= CLIENTS {
                host.clients.fetch_sub(1, SeqCst);
                continue;
            }
            let seat = Seat(host.clone());
            let _ = std::thread::Builder::new().spawn(move || seat.0.client(s));
        }
    });
    let mut speak = load()?;
    shop.ready.store(true, SeqCst);
    while !shop.quit.load(SeqCst) {
        let Ok(o) = line.recv_timeout(LOOK) else { continue };
        let mut go = || !o.stop.load(SeqCst) && !shop.quit.load(SeqCst);
        let made = if go() { speak(&o.ask, &mut go) } else { Ok(None) };
        let _ = o.done.send(made);
    }
    log("stopping");
    // Who still waits hears that it is over, and gets a moment to read it.
    drop(line);
    drop(speak);
    let end = Instant::now() + Duration::from_secs(2);
    while shop.clients.load(SeqCst) > 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// Ctrl+C and `kill` ask it to stop, instead of ending it in the middle.
#[cfg(unix)]
fn on_signal() -> Arc<AtomicBool> {
    static QUIT: AtomicBool = AtomicBool::new(false);
    extern "C" fn heard(_: i32) {
        QUIT.store(true, SeqCst);
    }
    unsafe extern "C" {
        fn signal(number: i32, to: extern "C" fn(i32)) -> usize;
    }
    // SAFETY: the function only sets a flag, which a signal handler may do.
    unsafe {
        signal(2, heard); // SIGINT
        signal(15, heard); // SIGTERM
    }
    let quit = Arc::new(AtomicBool::new(false));
    let tell = quit.clone();
    std::thread::spawn(move || {
        while !QUIT.load(SeqCst) {
            std::thread::sleep(LOOK);
        }
        tell.store(true, SeqCst);
    });
    quit
}

#[cfg(not(unix))]
fn on_signal() -> Arc<AtomicBool> {
    Arc::default()
}

/// The key in `text`, when it is one that cannot be guessed. Beyond this computer there must be one.
fn key(text: Option<String>, host: IpAddr) -> Result<Option<[u8; 32]>, String> {
    match text.filter(|k| !k.is_empty()) {
        Some(k) if k.len() < KEY_LEAST => Err(format!("the key in {KEY} needs at least {KEY_LEAST} letters")),
        Some(k) => Ok(Some(Sha256::digest(k).into())),
        None if host.is_loopback() => Ok(None),
        None => Err(format!("on {host} other computers can connect: put a secret key in the environment variable {KEY} first")),
    }
}

fn run(args: impl Iterator<Item = String>) -> Result<(), String> {
    let (mut host, mut port, mut lang) = (IpAddr::V4(Ipv4Addr::LOCALHOST), 8080, String::new());
    let (mut models, mut voices, mut device) = (None, None, None);
    let mut it = args;
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--host" => host = value()?.replace("localhost", "127.0.0.1").parse().map_err(|_| "--host is not an address")?,
            "--port" => port = value()?.parse().map_err(|_| "--port is not a port")?,
            "--lang" => lang = value()?,
            "--device" => device = Some(value()?),
            "--models" => models = Some(PathBuf::from(value()?)),
            "--voices" => voices = Some(PathBuf::from(value()?)),
            _ => return Err(format!("unexpected {a}")),
        }
    }
    let models = models.ok_or("--models is missing: the folder with the two omnivoice files")?;
    let voices = voices.ok_or("--voices is missing: the folder with name.wav and name.txt for each voice")?;
    if !voices.is_dir() {
        return Err(format!("there is no folder {}", voices.display()));
    }
    let key = key(std::env::var(KEY).ok(), host)?;
    let door = TcpListener::bind((host, port)).map_err(|e| format!("cannot listen on {host}:{port}: {e}"))?;
    let quit = on_signal();
    serve(door, (voices.clone(), lang, key), quit, || {
        let clock = Instant::now();
        let mut engine = Some(Engine::open(&models, device.as_deref())?);
        let on = ct_voice::card().filter(|_| device.as_deref() != Some("CPU"));
        log(format!("model loaded in {:.1} s on {}", clock.elapsed().as_secs_f32(), on.as_deref().unwrap_or("the processor, which is very slow")));
        log(format!("listening on http://{host}:{port}, voices in {}", voices.display()));
        Ok(move |a: &Ask, go: &mut dyn FnMut() -> bool| {
            let s = Speech { text: &a.text, lang: &a.lang, steps: a.steps, seconds: None, seed: a.seed };
            // After a failure the model is loaded again, so the next one starts clean.
            let mut e = match engine.take() {
                Some(e) => e,
                None => Engine::open(&models, device.as_deref())?,
            };
            let made = e.speak(&a.voice, &s, |_| go())?;
            engine = Some(e);
            match made {
                Some(x) if x.is_empty() => Err("no speech came out of this text".into()),
                x => Ok(x),
            }
        })
    })
}

fn main() {
    if let Err(e) = run(std::env::args().skip(1)) {
        log(e);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Up {
        port: u16,
        dir: PathBuf,
        quit: Arc<AtomicBool>,
        end: Option<std::thread::JoinHandle<Result<(), String>>>,
        /// Texts it began to speak.
        said: Arc<std::sync::Mutex<Vec<String>>>,
    }

    /// A server with one voice, that speaks a tenth of a second for each step. "slow" takes until it is stopped.
    fn up(name: &str, key: Option<&str>) -> Up {
        let dir = std::env::temp_dir().join(format!("ct-serve-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let voices = dir.join("voices");
        std::fs::create_dir_all(&voices).unwrap();
        for v in [voices.join("ana"), dir.join("secret")] {
            ct_audio::write_wav(v.with_extension("wav"), &[0.1; 48_000], 48_000).unwrap();
            std::fs::write(v.with_extension("txt"), "Oi.\n").unwrap();
        }
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = door.local_addr().unwrap().port();
        let (quit, said) = (Arc::new(AtomicBool::new(false)), Arc::<std::sync::Mutex<Vec<String>>>::default());
        let key = super::key(key.map(Into::into), Ipv4Addr::LOCALHOST.into()).unwrap();
        let (q, heard) = (quit.clone(), said.clone());
        let end = std::thread::spawn(move || {
            serve(door, (voices, "pt".into(), key), q, || {
                Ok(move |a: &Ask, go: &mut dyn FnMut() -> bool| {
                    heard.lock().unwrap().push(format!("{} {} {:?} {}", a.text, a.lang, a.voice.text, a.voice.audio.len()));
                    while a.text == "slow" {
                        if !go() {
                            return Ok(None);
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    if a.text == "bad" { Err("it broke".into()) } else { Ok(Some(vec![0.5; a.steps as usize * 2_400])) }
                })
            })
        });
        let up = Up { port, dir, quit, end: Some(end), said };
        while up.get("/health").0 != 200 {
            std::thread::sleep(Duration::from_millis(5));
        }
        up
    }

    impl Up {
        fn open(&self, text: &str) -> TcpStream {
            let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
            s.write_all(text.as_bytes()).unwrap();
            s
        }

        fn raw(&self, text: &str) -> (u16, Vec<u8>) {
            read(self.open(text))
        }

        fn get(&self, path: &str) -> (u16, Vec<u8>) {
            self.raw(&format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n"))
        }

        fn ask(&self, body: serde_json::Value) -> TcpStream {
            self.open(&post(&body.to_string(), ""))
        }

        fn said(&self) -> usize {
            self.said.lock().unwrap().len()
        }

        fn stop(mut self) {
            self.quit.store(true, SeqCst);
            self.end.take().unwrap().join().unwrap().unwrap();
            std::fs::remove_dir_all(&self.dir).unwrap();
        }
    }

    fn post(body: &str, more: &str) -> String {
        format!("POST /v1/audio/speech HTTP/1.1\r\nHost: x\r\n{more}Content-Length: {}\r\n\r\n{body}", body.len())
    }

    fn read(mut s: TcpStream) -> (u16, Vec<u8>) {
        let mut all = vec![];
        s.read_to_end(&mut all).unwrap();
        let head = all.windows(4).position(|w| w == b"\r\n\r\n").expect("a head");
        let status = std::str::from_utf8(&all[9..12]).unwrap().parse().unwrap();
        (status, all.split_off(head + 4))
    }

    fn until(what: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !what() {
            assert!(Instant::now() < end, "it never happened");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn it_answers_the_bot() {
        let up = up("bot", None);
        let path = |f: &str| up.dir.join("voices").join(f);
        // As the bot sends it, for a cloned voice and for its normal one.
        let cloned = serde_json::json!({ "input": "Olá", "response_format": "wav", "steps": 12, "voice": "ana",
            "ref_wav_path": path("ana.wav"), "ref_txt_path": path("ana.txt") });
        let (status, body) = read(up.ask(cloned));
        let file = up.dir.join("got.wav");
        std::fs::write(&file, &body).unwrap();
        let w = ct_audio::Wav::open(&file).unwrap();
        assert_eq!((status, w.rate(), w.channels(), w.frames(), body.len()), (200, RATE, 1, 28_800, 44 + 57_600));
        assert!((w.mono(100) - 0.5).abs() < 0.001);
        drop(w);
        assert_eq!(read(up.ask(serde_json::json!({ "input": "Oi", "response_format": "wav", "steps": 1 }))).0, 200);
        // By name alone, and as bare samples.
        let named = serde_json::json!({ "input": "Oi", "voice": "ana", "steps": 1, "language": "en" });
        assert_eq!(read(up.ask(named)), (200, [0, 64].repeat(2_400)));
        assert_eq!(*up.said.lock().unwrap(), ["Olá pt \"Oi.\" 24000", "Oi pt \"\" 0", "Oi en \"Oi.\" 24000"]);
        up.stop();
    }

    #[test]
    fn it_refuses_with_a_reason() {
        let up = up("refuse", None);
        let ask = |b: serde_json::Value| read(up.ask(b));
        let voice = |w: PathBuf, t: PathBuf| ask(serde_json::json!({ "input": "Oi", "voice": "x", "ref_wav_path": w, "ref_txt_path": t }));
        let (own, out) = (up.dir.join("voices"), up.dir.join("secret"));
        // A file elsewhere and one that is not there sound the same.
        let missing = voice(own.join("no.wav"), own.join("no.txt"));
        assert_eq!(missing.0, 404);
        assert_eq!(voice(out.with_extension("wav"), out.with_extension("txt")), missing);
        assert_eq!(voice(own.join("ana.wav"), out.with_extension("txt")), missing);
        assert_eq!(voice(own.join("../secret.wav"), own.join("../secret.txt")), missing);
        assert_eq!(voice(own.join("ana.txt"), own.join("ana.txt")), missing);
        assert_eq!(voice(r"\\127.0.0.1\x\a.wav".into(), own.join("ana.txt")), missing);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(out.with_extension("wav"), own.join("link.wav")).unwrap();
            assert_eq!(voice(own.join("link.wav"), own.join("ana.txt")), missing);
        }
        assert_eq!(ask(serde_json::json!({ "input": "Oi", "voice": "../secret" })).0, 404);
        for bad in [
            serde_json::json!({}),
            serde_json::json!({ "input": "  " }),
            serde_json::json!({ "input": "a\0b" }),
            serde_json::json!({ "input": "a".repeat(TEXT_MOST + 1) }),
            serde_json::json!({ "input": "Oi", "steps": 0 }),
            serde_json::json!({ "input": "Oi", "steps": 101 }),
            serde_json::json!({ "input": "Oi", "response_format": "mp3" }),
        ] {
            assert_eq!(ask(bad.clone()).0, 400, "{bad}");
        }
        assert_eq!(up.raw(&post("{", "")).0, 400);
        assert_eq!(up.raw("nonsense\r\n\r\n").0, 400);
        assert_eq!(up.raw(&post("{}", "Content-Length: 9\r\n")).0, 400);
        assert_eq!(up.raw(&post("{}", "Transfer-Encoding: chunked\r\n")).0, 411);
        assert_eq!(up.raw(&post("{\"input\":\"Oi\"}", "Origin: http://evil\r\n")).0, 403);
        assert_eq!(up.raw(&post(&"x".repeat(BODY_MOST + 1), "")).0, 413);
        assert_eq!(up.raw(&format!("GET / HTTP/1.1\r\nA: {}", "x".repeat(HEAD_MOST))).0, 431);
        assert_eq!((up.get("/").0, up.get("/v1/audio/speech").0), (404, 405));
        assert_eq!(up.said(), 0);
        let (status, why) = ask(serde_json::json!({ "input": "bad" }));
        assert!(status == 500 && String::from_utf8(why).unwrap().contains("it broke"));
        assert_eq!(ask(serde_json::json!({ "input": "Oi", "steps": 1 })).0, 200);
        up.stop();
    }

    #[test]
    fn it_takes_turns_and_lets_go_of_who_left() {
        let up = up("turns", None);
        let slow = || up.ask(serde_json::json!({ "input": "slow" }));
        let first = slow();
        until(|| up.said() == 1);
        let next = up.ask(serde_json::json!({ "input": "next", "steps": 1 }));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!((up.said(), up.get("/health").0), (1, 200)); // it waits, and the server still answers
        drop(first);
        assert_eq!(read(next).0, 200);
        // The line has an end.
        let on = slow();
        until(|| up.said() == 3);
        let line: Vec<_> = (0..LINE).map(|_| slow()).collect();
        let full = || read(up.ask(serde_json::json!({ "input": "one more", "steps": 1 }))).0 == 503;
        std::thread::sleep(Duration::from_millis(300));
        assert!(full());
        // Stopping ends the one it speaks and all that wait, and tells them.
        let clock = Instant::now();
        up.quit.store(true, SeqCst);
        for s in line.into_iter().chain([on]) {
            assert_eq!(read(s).0, 503);
        }
        assert_eq!(up.said(), 3);
        up.stop();
        assert!(clock.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn beyond_this_computer_it_wants_a_key() {
        let any: IpAddr = "0.0.0.0".parse().unwrap();
        assert!(super::key(None, any).is_err() && super::key(Some("short".into()), any).is_err());
        assert!(super::key(None, "::1".parse().unwrap()).unwrap().is_none());
        let up = up("key", Some("only-for-this-test"));
        let ask = |more: &str| up.raw(&post("{\"input\":\"Oi\",\"steps\":1}", more)).0;
        assert_eq!((ask(""), ask("Authorization: Bearer wrong\r\n")), (401, 401));
        assert_eq!(ask("Authorization: Bearer only-for-this-test\r\n"), 200);
        assert_eq!(up.said(), 1);
        up.stop();
    }
}
