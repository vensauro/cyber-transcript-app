//! The engine's process. It cannot outlive the app, however the app ends.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The engines that have a model open, by process number.
static OPEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// How long an engine may take to end by itself.
const PATIENCE: Duration = Duration::from_secs(4);
/// The word that makes the app's own program pass on "end yourself", see [`end`].
pub const END: &str = "end-engine";

#[derive(Default)]
struct Told {
    port: Option<u16>,
    /// When it last said something.
    last: Option<Instant>,
    /// The last lines. They stay in memory only.
    lines: VecDeque<String>,
}

pub struct Child {
    process: std::process::Child,
    told: Arc<Mutex<Told>>,
    #[cfg(windows)]
    _leash: leash::Leash,
}

impl Child {
    pub fn start(program: &Path, model: &Path, args: &[&str], key: &str) -> Result<Child, String> {
        let mut c = Command::new(program);
        c.arg("--model").arg(model).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Settings meant for another llama.cpp on this computer are not for this one.
        for (name, _) in std::env::vars_os().filter(|(n, _)| n.to_string_lossy().to_uppercase().starts_with("LLAMA_")) {
            c.env_remove(name);
        }
        // Unlike the command line, other users cannot see this.
        c.env("LLAMA_API_KEY", key);
        if let Some(home) = program.parent() {
            // Whatever it wants to keep stays in its own folder, which goes away with it.
            c.current_dir(home).env("LLAMA_CACHE", home.join("cache"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            let app = std::process::id();
            // SAFETY: only calls that are allowed between fork and exec.
            unsafe {
                c.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    // The app may have ended just before.
                    if libc::getppid() as u32 != app { Err(io::ErrorKind::Interrupted.into()) } else { Ok(()) }
                });
            }
        }
        let mut process = c.spawn().map_err(|e| why(&e))?;
        #[cfg(windows)]
        let _leash = leash::Leash::hold(&process).map_err(|e| {
            let _ = process.kill();
            format!("Windows did not let the app keep hold of the engine: {e}")
        })?;
        let told = Arc::<Mutex<Told>>::default();
        let pipes: [Option<Box<dyn Read + Send>>; 2] = [process.stdout.take().map(|p| Box::new(p) as _), process.stderr.take().map(|p| Box::new(p) as _)];
        for pipe in pipes.into_iter().flatten() {
            let told = told.clone();
            // Read to the end, or the engine would wait for room to write.
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).split(b'\n').map_while(Result::ok) {
                    let line = String::from_utf8_lossy(&line).trim().to_owned();
                    let Ok(mut t) = told.lock() else { return };
                    if let Some(port) = port(&line) {
                        t.port = Some(port);
                    }
                    t.last = Some(Instant::now());
                    t.lines.push_back(line);
                    if t.lines.len() > 60 {
                        t.lines.pop_front();
                    }
                }
            });
        }
        Ok(Child {
            process,
            told,
            #[cfg(windows)]
            _leash,
        })
    }

    pub fn port(&self) -> Option<u16> {
        self.told.lock().ok()?.port
    }

    /// How long it has said nothing. Nothing when it never spoke.
    pub fn silent(&self) -> Option<Duration> {
        Some(self.told.lock().ok()?.last?.elapsed())
    }

    /// Why it is not running any more. Nothing while it runs.
    pub fn ended(&mut self) -> Option<String> {
        let status = match self.process.try_wait() {
            Ok(None) => return None,
            Ok(Some(s)) => s,
            Err(e) => return Some(e.to_string()),
        };
        if status.code().map(|c| c as u32) == Some(0xC000_0135) {
            return Some(GONE.into());
        }
        std::thread::sleep(std::time::Duration::from_millis(100)); // for its last words
        let last = self.told.lock().ok().and_then(|t| t.lines.iter().rev().find(|l| l.to_lowercase().contains("error")).cloned());
        Some(format!("the engine stopped by itself ({status}). {}", last.unwrap_or_default()).trim().to_owned())
    }
}

impl Child {
    /// It has a model open now. From here on it is asked to end by itself: a graphics driver keeps what it
    /// made of the engine's programs only when the process ends in the usual way, and without that every
    /// start takes as long as the first one.
    pub fn opened(&self) {
        OPEN.lock().unwrap_or_else(|e| e.into_inner()).push(self.process.id());
    }
}

/// Ends the engines still open. For when the app closes.
pub fn end_all() {
    let all = OPEN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let until = Instant::now() + PATIENCE;
    all.iter().for_each(|&p| ask_to_end(p));
    while all.iter().any(|&p| alive(p)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "linux")]
fn ask_to_end(process: u32) {
    // SAFETY: it only sends a signal, to a process that was not waited for yet.
    unsafe { libc::kill(process as i32, libc::SIGTERM) };
}

#[cfg(target_os = "linux")]
fn alive(process: u32) -> bool {
    // One that ended stays as a "zombie" until it is waited for.
    std::fs::read_to_string(format!("/proc/{process}/stat")).is_ok_and(|s| !s.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z'))
}

/// Windows passes such a wish on only through a console, a program has only one, and the app may be using
/// its own. So a second copy of the app does it, and ends.
#[cfg(windows)]
fn ask_to_end(process: u32) {
    use std::os::windows::process::CommandExt;
    let Ok(me) = std::env::current_exe() else { return };
    let mut c = Command::new(me);
    c.args([END, &process.to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let _ = c.creation_flags(0x0800_0000).status();
}

#[cfg(windows)]
use leash::alive;
#[cfg(windows)]
pub use leash::end;
/// Only Windows needs this.
#[cfg(not(windows))]
pub fn end(_: u32) {}

impl Drop for Child {
    fn drop(&mut self) {
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        let was_open = open.iter().position(|&p| p == self.process.id()).map(|n| open.swap_remove(n)).is_some();
        drop(open);
        if was_open && matches!(self.process.try_wait(), Ok(None)) {
            ask_to_end(self.process.id());
            let until = Instant::now() + PATIENCE;
            while matches!(self.process.try_wait(), Ok(None)) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

const GONE: &str = "a file of the engine is missing, perhaps taken by an antivirus. Remove the engine under Models and download it again.";

fn why(e: &io::Error) -> String {
    match e.raw_os_error() {
        // Taken for a virus, or not allowed by a rule of the computer.
        Some(225 | 226 | 1260 | 4551) if cfg!(windows) => {
            format!("Windows or an antivirus blocked the engine: {e}")
        }
        _ if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => GONE.into(),
        _ if e.kind() == io::ErrorKind::PermissionDenied => format!("this computer does not let the engine run, perhaps because of an antivirus: {e}"),
        _ => format!("the engine did not start: {e}"),
    }
}

/// The port in a line such as "listening on http://127.0.0.1:50123". Some versions say "localhost".
fn port(line: &str) -> Option<u16> {
    let at = line.find("listening")?;
    let rest = line[at..].split_once("http://")?.1.split_once(':')?.1;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|p| *p != 0)
}

/// Windows ends every process in a job when the last handle to the job closes, and an app that ends, even
/// by breaking, closes all of its handles.
#[cfg(windows)]
mod leash {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(security: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, size: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
        fn OpenProcess(access: u32, inherit: i32, process: u32) -> *mut c_void;
        fn WaitForSingleObject(h: *mut c_void, ms: u32) -> u32;
        fn FreeConsole() -> i32;
        fn AttachConsole(process: u32) -> i32;
        fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
    }

    pub fn alive(process: u32) -> bool {
        // SAFETY: the handle is closed once. The access asked for is only to wait.
        unsafe {
            let h = OpenProcess(0x0010_0000, 0, process);
            if h.is_null() {
                return false;
            }
            let ended = WaitForSingleObject(h, 0) == 0;
            CloseHandle(h);
            !ended
        }
    }

    /// Presses Ctrl+Break in the console of `process`, which no one sees. This process leaves its own
    /// console for that, so it should do nothing else.
    pub fn end(process: u32) {
        extern "system" fn not_me(_: u32) -> i32 {
            1
        }
        // SAFETY: plain calls, and the handler lives as long as the program.
        unsafe {
            FreeConsole();
            if AttachConsole(process) != 0 {
                SetConsoleCtrlHandler(not_me, 1);
                GenerateConsoleCtrlEvent(1, 0);
                std::thread::sleep(std::time::Duration::from_millis(50)); // for it to go out
            }
        }
    }

    /// JOBOBJECT_EXTENDED_LIMIT_INFORMATION.
    #[repr(C)]
    #[derive(Default)]
    struct Limits {
        times: [i64; 2],
        flags: u32,
        sets: [usize; 2],
        processes: u32,
        affinity: usize,
        classes: [u32; 2],
        io: [u64; 6],
        memory: [usize; 4],
    }

    pub struct Leash(*mut c_void);

    // SAFETY: a handle may be used and closed on any thread.
    unsafe impl Send for Leash {}

    impl Leash {
        pub fn hold(p: &std::process::Child) -> io::Result<Leash> {
            let limits = Limits { flags: 0x2000, ..Default::default() }; // KILL_ON_JOB_CLOSE
            // SAFETY: the struct has the size it is said to have, and the handles are open.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Leash(job);
                let size = size_of::<Limits>() as u32;
                if SetInformationJobObject(job.0, 9, (&raw const limits).cast(), size) == 0 || AssignProcessToJobObject(job.0, p.as_raw_handle()) == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(job)
            }
        }
    }

    impl Drop for Leash {
        fn drop(&mut self) {
            // SAFETY: closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(size_of::<Limits>() == 144);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_port_is_found_in_what_it_says() {
        assert_eq!(port("main: server is listening on http://127.0.0.1:50123 - starting"), Some(50123));
        assert_eq!(port("0.07.994.164 I srv  server_on_li: listening on http://localhost:49239"), Some(49239));
        assert_eq!(port("listening on http://127.0.0.1:0"), None);
        assert_eq!(port("see http://127.0.0.1:80"), None);
    }

    #[test]
    fn a_missing_engine_says_what_to_do() {
        let e = Child::start(Path::new("no-such-folder/llama-server"), Path::new("m.gguf"), &[], "k").err().unwrap();
        assert!(e.contains("download it again"), "{e}");
    }
}
