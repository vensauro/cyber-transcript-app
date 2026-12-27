//! ffmpeg, for files that this app cannot read by itself. The app has none inside, never changes the one it
//! finds, and does without when there is none.

use crate::import::Sink;
use ct_child::Tied;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Ffmpeg {
    pub path: PathBuf,
    pub version: String,
}

/// The error when only ffmpeg could open a file, and there is none.
#[derive(Debug)]
pub struct Missing;

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the app cannot open this kind of file by itself. With ffmpeg, a free program that was not found on this computer, it may: Settings tells how to get it.")
    }
}

impl std::error::Error for Missing {}

/// Whether ffmpeg is what an import lacked.
pub fn is_missing(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|e| e.is::<Missing>())
}

const NAME: &str = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

/// The kinds of file it may open. Left out are lists that name other files or addresses (HLS, DASH, concat),
/// pictures and text, whatever a file's name says it is.
const KINDS: &str = "aa,aac,aax,ac3,ac4,act,aiff,amr,amrnb,amrwb,ape,asf,asf_o,au,avi,caf,dsf,dts,dtshd,dv,eac3,flac,flv,gsm,gxf,iff,ivf,kux,live_flv,loas,\
matroska,webm,mlp,mov,mp4,m4a,3gp,3g2,mj2,mp3,mpc,mpc8,mpeg,mpegts,mpegtsraw,mxf,nsv,nut,nuv,ogg,oma,qcp,rm,shn,sox,spdif,tak,truehd,tta,vividas,vivo,voc,vqf,w64,wav,wsd,wtv,wv,xwma";

/// Holes in the sound are filled, and what is missing before it, so it stays in time. `aresample` would also
/// throw sound away where the times go back, as in files that have none, so first no time may go back.
const FILTER: &str = "asetpts='st(1,if(N,max(PTS,ld(0)),if(isnan(PTS),0,PTS)));st(0,ld(1)+NB_SAMPLES/SR/TB);ld(1)',\
aresample=async=1:first_pts=0:rematrix_maxval=1,aformat=channel_layouts=mono|stereo";

/// Folders where ffmpeg is put, beside those of the `PATH`.
fn places() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let mut all = vec![];
    if cfg!(windows) {
        if let Some(winget) = var("LOCALAPPDATA").map(|d| d.join("Microsoft").join("WinGet")) {
            all.push(winget.join("Links"));
            // Without the right to make links, winget leaves it only in the package's own folder.
            let inside = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
            let packages = inside(winget.join("Packages")).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("ffmpeg")));
            all.extend(packages.flat_map(|p| inside(p).map(|v| v.join("bin"))));
        }
        all.extend(var("ProgramFiles").into_iter().flat_map(|d| [d.join("WinGet").join("Links"), d.join("ffmpeg").join("bin")]));
        all.extend(var("SCOOP").or_else(|| Some(var("USERPROFILE")?.join("scoop"))).map(|d| d.join("shims")));
        all.extend(var("ProgramData").map(|d| d.join("scoop").join("shims")));
        all.extend(var("ChocolateyInstall").or_else(|| Some(var("ProgramData")?.join("chocolatey"))).map(|d| d.join("bin")));
    } else {
        all.extend(["/usr/bin", "/usr/local/bin", "/snap/bin", "/home/linuxbrew/.linuxbrew/bin"].map(PathBuf::from));
        all.extend(var("HOME").map(|d| d.join(".local").join("bin")));
    }
    all
}

/// Looks in `dirs` for a file that may be ffmpeg. Never in the folder the app works in, nor in `near`: what
/// lies beside a video that was downloaded is not to be run.
fn candidates(dirs: impl IntoIterator<Item = PathBuf>, near: Option<&Path>) -> Vec<PathBuf> {
    let real = |p: &Path| p.canonicalize().ok();
    let avoid: Vec<PathBuf> = [std::env::current_dir().ok().as_deref().and_then(real), near.and_then(real)].into_iter().flatten().collect();
    let mut out: Vec<PathBuf> = vec![];
    for dir in dirs.into_iter().filter(|d| d.is_absolute()) {
        let file = dir.join(NAME);
        if file.is_file() && !out.contains(&file) && real(&dir).is_some_and(|d| !avoid.contains(&d)) {
            out.push(file);
        }
    }
    out
}

/// The ffmpeg to use: the one of `first` that works, or else of those on the `PATH` and in the usual places.
/// `file` is what it is to open.
pub fn find(first: &[PathBuf], file: Option<&Path>) -> Option<Ffmpeg> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::env::split_paths(&path).collect::<Vec<_>>().into_iter().chain(places());
    let some = candidates(dirs, file.and_then(Path::parent));
    first.iter().cloned().chain(some).find_map(|p| look(&p))
}

/// Asks a program whether it is ffmpeg.
pub fn look(path: &Path) -> Option<Ffmpeg> {
    if !path.is_absolute() {
        return None;
    }
    let mut child = Tied::start(command(path).arg("-version").stderr(Stdio::null())).ok()?;
    let out = child.process.stdout.take()?;
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = vec![];
        let _ = BufReader::new(out.take(4096)).read_until(b'\n', &mut line);
        let _ = tell.send(line);
    });
    // An antivirus may look at it first.
    let line = told.recv_timeout(Duration::from_secs(15)).ok()?;
    let line = String::from_utf8_lossy(&line);
    let version = line.strip_prefix("ffmpeg version ")?.split_whitespace().next()?;
    Some(Ffmpeg { path: path.into(), version: version.into() })
}

fn command(path: &Path) -> Command {
    let mut c = Command::new(path);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c.env_remove("FFREPORT"); // it would write a report into some folder
    if let Some(home) = path.parent() {
        c.current_dir(home);
    }
    c
}

/// Where the sound begins in what ffmpeg writes: its rate, its channels, and how many bytes come before.
/// Nothing while that is not known yet.
fn head(b: &[u8]) -> io::Result<Option<(u32, usize, usize)>> {
    let strange = || io::Error::other("ffmpeg answered with something else than sound");
    if b.len() < 12 {
        return Ok(None);
    }
    if &b[..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err(strange());
    }
    let (mut at, mut format) = (12, None);
    while let Some(h) = b.get(at..at + 8) {
        let len = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
        if &h[..4] == b"data" {
            let (rate, channels) = format.ok_or_else(strange)?;
            return Ok(Some((rate, channels, at + 8)));
        }
        if len > 1 << 20 {
            return Err(strange());
        }
        let Some(x) = b.get(at + 8..at + 8 + len) else { return Ok(None) };
        if &h[..4] == b"fmt " {
            if len < 16 || x[14] != 32 {
                return Err(strange());
            }
            let (rate, channels) = (u32::from_le_bytes([x[4], x[5], x[6], x[7]]), usize::from(u16::from_le_bytes([x[2], x[3]])));
            if rate == 0 || channels == 0 {
                return Err(strange());
            }
            format = Some((rate, channels));
        }
        at += 8 + len + len % 2;
    }
    Ok(None)
}

/// What went wrong, from what it said.
fn why(said: &[String]) -> io::Error {
    let any = |s: &str| said.iter().any(|l| l.contains(s));
    io::Error::other(if any("does not contain any stream") {
        "the file has no sound".into()
    } else if any("whitelist") || any("Invalid data found when processing input") {
        "neither the app nor ffmpeg can open this kind of file, or it is damaged".into()
    } else {
        let last: String = said.last().map_or("it gave no reason", String::as_str).chars().take(200).collect();
        format!("ffmpeg could not take the sound out of it: {last}")
    })
}

impl Ffmpeg {
    /// Gives the main sound of `path` to `sink`, in its own rate, so that it begins where the video begins and
    /// stays in time with it. With `clock` the times are those written in the file, otherwise the earliest one
    /// is the beginning. More than two channels become two. `go` gets the seconds done and stops the work by
    /// answering no.
    pub(crate) fn sound(&self, path: &Path, clock: bool, sink: &mut Sink, go: impl Fn(f64) -> bool) -> io::Result<()> {
        // With "file:" in front, no name is taken for an option or an address.
        let mut from = std::ffi::OsString::from("file:");
        from.push(std::path::absolute(path)?);
        let mut c = command(&self.path);
        c.args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
        if clock {
            c.arg("-copyts");
        }
        c.args(["-protocol_whitelist", "file", "-format_whitelist", KINDS, "-i"]).arg(from);
        c.args(["-vn", "-sn", "-dn", "-map_metadata", "-1"]);
        c.args(["-af", FILTER]);
        c.args(["-c:a", "pcm_f32le", "-f", "wav", "pipe:1"]);
        let mut child = Tied::start(&mut c).map_err(|e| io::Error::other(format!("ffmpeg did not start: {e}")))?;
        let (mut out, err) = (child.process.stdout.take().expect("piped"), child.process.stderr.take().expect("piped"));
        let (tell, told) = mpsc::sync_channel::<Vec<u8>>(16);
        std::thread::spawn(move || {
            let mut b = vec![0; 1 << 16];
            while let Ok(n @ 1..) = out.read(&mut b) {
                if tell.send(b[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        let words = std::thread::spawn(move || {
            let mut last = std::collections::VecDeque::new();
            for line in BufReader::new(err).split(b'\n').map_while(Result::ok) {
                last.push_back(String::from_utf8_lossy(&line).trim().to_owned());
                if last.len() > 40 {
                    last.pop_front();
                }
            }
            Vec::from(last)
        });
        let stopped = || io::Error::new(io::ErrorKind::Interrupted, "cancelled");
        let (mut format, mut rest, mut seconds) = (None, vec![], 0.0);
        loop {
            match told.recv_timeout(Duration::from_millis(100)) {
                Ok(b) => {
                    rest.extend(b);
                    if format.is_none()
                        && let Some((rate, channels, at)) = head(&rest)?
                    {
                        rest.drain(..at);
                        format = Some((rate, channels));
                    }
                    if let Some((rate, channels)) = format {
                        let whole = rest.len() / (4 * channels) * 4 * channels;
                        let samples: Vec<f32> = rest[..whole].chunks_exact(4).map(|s| f32::from_le_bytes([s[0], s[1], s[2], s[3]])).collect();
                        rest.drain(..whole);
                        seconds = sink.push(rate, channels, &samples)?;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if !go(seconds) {
                return Err(stopped());
            }
        }
        let until = Instant::now() + Duration::from_secs(20);
        let status = loop {
            match child.process.try_wait()? {
                Some(s) => break s,
                None if !go(seconds) => return Err(stopped()),
                None if Instant::now() > until => return Err(io::Error::other("ffmpeg did not come to an end")),
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        if status.success() {
            return Ok(());
        }
        Err(why(&words.join().unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folders_that_can_be_trusted_are_looked_in() {
        let root = std::env::temp_dir().join(format!("ct-ffmpeg-{}", std::process::id()));
        let dir = |name: &str| {
            let d = root.join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(NAME), b"x").unwrap();
            d
        };
        let (good, beside) = (dir("good"), dir("videos"));
        let all = vec!["".into(), ".".into(), "bin".into(), std::env::current_dir().unwrap(), beside.clone(), root.join("none"), good.clone(), good.clone()];
        assert_eq!(candidates(all.clone(), Some(&beside)), [good.join(NAME)]);
        assert_eq!(candidates(all, Some(&good.join("..").join("videos"))), [good.join(NAME)]);
        assert_eq!(look(&good.join(NAME)), None); // it does not run
        assert_eq!(look(Path::new(NAME)), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_start_of_the_sound_is_found_as_it_comes() {
        let mut b = b"RIFF\xff\xff\xff\xffWAVEfmt \x10\0\0\0\x03\0\x02\0".to_vec();
        b.extend(44_100u32.to_le_bytes());
        b.extend([0, 0, 0, 0, 8, 0, 32, 0]);
        b.extend(b"LIST\x03\0\0\0abc\0data\xff\xff\xff\xff");
        let n = b.len();
        assert!((0..n).all(|i| head(&b[..i]).unwrap().is_none()));
        b.extend([1, 2, 3]);
        assert_eq!(head(&b).unwrap(), Some((44_100, 2, n)));
        assert!(head(b"#EXTM3U and more").is_err());
    }

    #[test]
    fn what_it_says_becomes_a_reason() {
        let say = |s: &str| why(&[s.to_string()]).to_string();
        assert_eq!(say("Output file does not contain any stream"), "the file has no sound");
        assert!(say("[in#0] Format not on whitelist 'avi'").starts_with("neither"));
        assert!(say("No space").ends_with("No space"));
    }
}
