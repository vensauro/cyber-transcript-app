//! "Remove Cyber Transcript…": deletes what the app put on this computer, and then its own program.
//!
//! The list is made of names this app gives. So the folders may hold other things, and those stay. Links
//! are taken away as links: what they lead to stays too.

use crate::models::Model;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The folder for sound that was copied to the clipboard.
pub const COPIES: &str = "Cyber Transcript";

/// Something the app keeps on this computer.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub what: &'static str,
    /// One or more files or folders.
    pub paths: Vec<PathBuf>,
    pub bytes: u64,
    /// The user's own work, which cannot be made again.
    pub own: bool,
}

/// A link, or a folder of Windows that leads elsewhere.
fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            m.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
        }
        #[cfg(not(windows))]
        m.is_symlink()
    })
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Bytes in a file or a folder, without following links.
pub fn size(p: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else { return 0 };
    if is_link(p) {
        0
    } else if m.is_dir() {
        std::fs::read_dir(p).into_iter().flatten().flatten().map(|f| size(&f.path())).sum()
    } else {
        m.len()
    }
}

/// Deletes a file, or a folder with all that is in it. A link goes, and what it leads to stays. What is not
/// there is fine.
pub fn delete(p: &Path) -> io::Result<()> {
    let once = || {
        let Ok(m) = std::fs::symlink_metadata(p) else { return Ok(()) };
        if is_link(p) {
            // On Windows a link to a folder is taken away like a folder.
            std::fs::remove_file(p).or_else(|_| std::fs::remove_dir(p))
        } else if m.is_dir() {
            std::fs::remove_dir_all(p)
        } else {
            std::fs::remove_file(p)
        }
    };
    let mut done = Ok(());
    // Windows keeps a file while anything still reads it, such as an antivirus that looks at a new one.
    for _ in 0..30 {
        done = once();
        match &done {
            Err(e) if e.kind() != ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(100)),
            _ => return Ok(()),
        }
    }
    done
}

/// Whether a name in the temporary folder is one of this app's: cyber-transcript-dub-123,
/// cyber-transcript-enhance-123, cyber-transcript-123.wav or cyber-transcript-123.part.
fn is_temp(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("cyber-transcript-") else { return false };
    let rest = rest.strip_prefix("dub-").or(rest.strip_prefix("enhance-")).or(rest.strip_suffix(".wav")).or(rest.strip_suffix(".part")).unwrap_or(rest);
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}

fn temps(temp: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(temp).into_iter().flatten().flatten();
    let mut all: Vec<_> = all.filter(|f| is_temp(&f.file_name().to_string_lossy())).map(|f| f.path()).collect();
    all.extend(Some(temp.join(COPIES)).filter(|p| exists(p)));
    all.sort();
    all
}

/// Takes away temporary files from more than a day ago, which only a run that was cut short leaves, and old
/// copies for the clipboard.
pub fn sweep(temp: &Path) {
    let old = |p: &Path| {
        let made = std::fs::symlink_metadata(p).and_then(|m| m.modified()).ok();
        made.and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|d| d > Duration::from_secs(24 * 3600))
    };
    for p in temps(temp) {
        if p.file_name().is_some_and(|n| n == COPIES) && !is_link(&p) {
            std::fs::read_dir(&p).into_iter().flatten().flatten().map(|f| f.path()).filter(|f| old(f)).for_each(|f| _ = std::fs::remove_file(f));
            let _ = std::fs::remove_dir(p); // only when nothing is left in it
        } else if old(&p) {
            let _ = delete(&p);
        }
    }
}

/// What there is to delete, with sizes. Only what exists.
pub fn items(data: &Path, temp: &Path) -> Vec<Item> {
    let at = |name: &str| vec![data.join(name)];
    let mut all = vec![
        ("Settings", vec![data.join("settings.json"), data.join("settings.part")], false),
        ("The AI engine", vec![crate::engine::folder(data)], false),
        ("The ffmpeg that was downloaded here", crate::ffmpeg::files(data), false),
        ("Models that were downloaded here", Model::ALL.iter().flat_map(|m| m.places(data)).collect(), false),
        ("Temporary files", temps(temp), false),
        ("The entry in the Start menu", crate::menu::files(), false),
        ("Recordings you made or imported, with their edits and transcripts", at("library"), true),
        ("Voices you made", at("voices"), true),
        ("Speech made with voices", at("speech"), true),
        ("Recordings of the older app", at("archives"), true),
    ];
    if !cfg!(windows) {
        all[5].0 = "The entry in the app menu";
    }
    let some = all.into_iter().filter_map(|(what, mut paths, own)| {
        paths.retain(|p| exists(p));
        (!paths.is_empty()).then(|| Item { what, bytes: paths.iter().map(|p| size(p)).sum(), paths, own })
    });
    some.collect()
}

/// The program's own file, as Windows' own tools write it: without `\\?\`.
pub fn program() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let plain = exe.to_str().and_then(|s| s.strip_prefix(r"\\?\")).filter(|s| s.as_bytes().get(1) == Some(&b':')).map(PathBuf::from);
    Some(plain.unwrap_or(exe))
}

/// Deletes things, and then the folders they were in when those are empty. Says what is still there.
pub fn remove(items: &[Item], data: &Path) -> Result<(), String> {
    let mut left = vec![];
    for p in items.iter().flat_map(|i| &i.paths) {
        if let Err(e) = delete(p) {
            left.push(format!("{}: {e}", p.display()));
        }
    }
    let empty = |p: &Path| !is_link(p) && std::fs::remove_dir(p).is_ok();
    empty(&data.join("models").join("speakers"));
    empty(&data.join("models"));
    empty(&crate::ffmpeg::folder(data));
    // The app made the folders above its own too, but only in the usual place.
    if empty(data) && crate::settings::data_dir().as_deref() == Some(data) && cfg!(windows) {
        _ = data.ancestors().skip(1).take(2).all(empty);
    }
    if left.is_empty() { Ok(()) } else { Err(left.join("\n")) }
}

/// Deletes the program. Linux lets a running one go. Windows does not, so a helper waits for the app to
/// end, which has to follow at once.
pub fn remove_program(exe: &Path) -> Result<(), String> {
    #[cfg(not(windows))]
    return delete(exe).map_err(|e| e.to_string());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()));
        // The path comes in a variable, so nothing in it is read as a command. It tries for half a minute.
        let script = r#"/d /v:off /c "for /l %i in (1,1,30) do (del /f /q "%CT_PROGRAM%" 2>nul & (if not exist "%CT_PROGRAM%" exit /b 0) & ping -n 2 127.0.0.1 >nul)""#;
        let mut c = Command::new(system.join("System32").join("cmd.exe"));
        c.raw_arg(script).env("CT_PROGRAM", exe).current_dir(&system);
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        c.spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(to: &Path, at: &Path) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // A junction, which needs no special rights.
            let arg = format!("/d /c mklink /j \"{}\" \"{}\"", at.display(), to.display());
            assert!(std::process::Command::new("cmd.exe").raw_arg(arg).output().unwrap().status.success());
        }
        #[cfg(not(windows))]
        std::os::unix::fs::symlink(to, at).unwrap();
    }

    #[test]
    fn only_what_the_app_made_goes_and_links_are_not_followed() {
        let root = std::env::temp_dir().join(format!("ct-remove-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (data, temp, other) = (root.join("data"), root.join("temp"), root.join("other"));
        let write = |p: PathBuf| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"12345").unwrap();
            p
        };
        let theirs = write(other.join("precious.wav"));
        let strange = [write(data.join("models/my-own.gguf")), write(temp.join("cyber-transcript-notes.txt")), write(data.join("notes.txt")), write(data.join("ffmpeg/ffmpeg.exe"))];
        let own = [write(data.join("library/1/audio.wav")), write(data.join("archives/old.wav")), write(data.join("voices/ana.wav"))];
        let gone = [
            write(data.join("settings.json")),
            write(data.join("models/omnivoice-base-Q8_0.gguf")),
            write(data.join("models/speakers/step_int8.part")),
            write(data.join("engine/b1/llama-server.exe")),
            write(data.join("ffmpeg/app-9.1/ffmpeg.exe")),
            write(data.join("ffmpeg/app-9.1.part")),
            write(temp.join("cyber-transcript-dub-12/library/1/a.wav")),
            write(temp.join("cyber-transcript-9.wav")),
            write(temp.join(COPIES).join("talk.mp3")),
        ];
        link(&other, &data.join("engine/link"));
        link(&other, &data.join("speech"));

        // The entry in the menu of whoever runs the tests is not part of it.
        let all = || -> Vec<Item> { items(&data, &temp).into_iter().filter(|i| i.paths != crate::menu::files()).collect() };
        let (theirs_too, apps): (Vec<_>, Vec<_>) = all().into_iter().partition(|i| i.own);
        assert_eq!(apps.iter().map(|i| i.bytes).collect::<Vec<_>>(), [5, 5, 10, 10, 15]);
        assert_eq!(theirs_too.iter().map(|i| i.bytes).collect::<Vec<_>>(), [5, 5, 0, 5]);

        remove(&apps, &data).unwrap();
        assert!(gone.iter().all(|p| !p.exists()));
        assert!(own.iter().chain(&strange).chain([&theirs]).all(|p| p.exists()));
        remove(&theirs_too, &data).unwrap();
        assert!(own.iter().all(|p| !p.exists()) && !exists(&data.join("speech")));
        assert!(strange.iter().chain([&theirs]).all(|p| p.exists()));
        assert!(all().is_empty());
        // Once nothing else is in it, the folder goes too.
        std::fs::remove_file(&strange[0]).unwrap();
        std::fs::remove_file(&strange[2]).unwrap();
        std::fs::remove_file(&strange[3]).unwrap();
        remove(&[], &data).unwrap();
        assert!(!data.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn old_temporary_files_do_not_pile_up() {
        let temp = std::env::temp_dir().join(format!("ct-sweep-{}", std::process::id()));
        std::fs::create_dir_all(temp.join(COPIES)).unwrap();
        let long_ago = SystemTime::now() - Duration::from_secs(3 * 24 * 3600);
        let write = |name: &str, old: bool| {
            let p = temp.join(name);
            std::fs::write(&p, b"x").unwrap();
            if old {
                std::fs::File::options().write(true).open(&p).unwrap().set_modified(long_ago).unwrap();
            }
            p
        };
        let old = [write("cyber-transcript-1.wav", true), write("cyber-transcript-3.part", true), write("Cyber Transcript/a.mp3", true)];
        let kept = [write("cyber-transcript-2.wav", false), write("Cyber Transcript/b.mp3", false), write("else.wav", true)];
        sweep(&temp);
        assert!(old.iter().all(|p| !p.exists()) && kept.iter().all(|p| p.exists()));
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn a_program_that_ran_is_deleted() {
        let dir = std::env::temp_dir().join(format!("ct program & 100%TEMP% {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("copy.exe");
        std::fs::write(&exe, b"x").unwrap();
        remove_program(&exe).unwrap();
        assert!((0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            !exe.exists()
        }));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
