//! An ffmpeg of the app's own, for Windows computers without one. It is fetched only when the user asks:
//!
//! ffmpeg/app-9.1/   the program and its licence
//!
//! Only names that begin with "app-" are this app's. An ffmpeg of the user is never touched.

use crate::engine::{self, Package};
use crate::remove::delete;
use crate::settings::Settings;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const PROGRAM: &str = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

/// The version that can be downloaded, by gyan.dev, whom ffmpeg.org names for Windows. Linux has its own ways
/// to install one.
pub fn package() -> Option<Package> {
    // Tests can bring their own. A release cannot be told to ask elsewhere.
    #[cfg(feature = "pilot")]
    if let Ok(all) = std::env::var("CT_FFMPEG") {
        let mut x = all.split(' ').map(str::to_owned);
        return Some(Package { tag: "app-test".into(), name: "test".into(), url: x.next()?, bytes: x.next()?.parse().ok()?, sha256: x.next()? });
    }
    cfg!(windows).then(|| Package {
        tag: "app-9.1".into(),
        name: "9.1".into(),
        url: "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip".into(),
        bytes: 119_467_219,
        sha256: "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd".into(),
    })
}

pub fn folder(data: &Path) -> PathBuf {
    data.join("ffmpeg")
}

/// All that this app put there, also what a download that broke off left.
pub fn files(data: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(folder(data)).into_iter().flatten().flatten();
    let mut all: Vec<_> = all.filter(|f| f.file_name().to_string_lossy().starts_with("app-")).map(|f| f.path()).collect();
    all.sort();
    all
}

/// The program that was downloaded here.
pub fn own(data: &Path) -> Option<PathBuf> {
    files(data).into_iter().rev().filter(|p| !is_rest(p)).map(|p| p.join(PROGRAM)).find(|p| p.is_file())
}

/// The programs to try before those of the computer: the one the user chose, and the one downloaded here.
pub fn first(data: &Path) -> Vec<PathBuf> {
    Settings::load(data).ffmpeg.into_iter().chain(own(data)).collect()
}

/// What only a download that goes on needs.
fn is_rest(p: &Path) -> bool {
    p.extension().is_some_and(|x| x == "part" || x == "pack" || x == "new")
}

/// Takes away what a download left more than a day ago, when the app was ended in the middle of it.
pub fn sweep(data: &Path) {
    let old = |p: &PathBuf| {
        let made = std::fs::symlink_metadata(p).and_then(|m| m.modified()).ok();
        made.and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|d| d > Duration::from_secs(24 * 3600))
    };
    files(data).iter().filter(|p| is_rest(p) && old(p)).for_each(|p| _ = delete(p));
}

/// Downloads and unpacks it. `works` tells whether a program is ffmpeg.
pub fn get(data: &Path, p: &Package, works: impl Fn(&Path) -> bool, on: impl FnMut(f32) -> bool) -> Result<(), String> {
    let dir = folder(data).join(&p.tag);
    let done = engine::unpacked(p, &dir, PROGRAM, |name| name == PROGRAM || name.starts_with("LICENSE"), on).and_then(|_| {
        if works(&dir.join(PROGRAM)) {
            return Ok(());
        }
        let _ = delete(&dir);
        Err("it does not start on this computer. An antivirus may have stopped it.".into())
    });
    let _ = std::fs::remove_dir(folder(data)); // only when nothing is in it
    done
}

pub fn remove(data: &Path) -> Result<(), String> {
    files(data).iter().try_for_each(|p| delete(p)).map_err(|e| format!("could not remove it: {e}"))?;
    let _ = std::fs::remove_dir(folder(data)); // only when nothing else is in it
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tests::{pack, serve_pack};

    #[test]
    fn it_comes_is_tried_first_and_leaves_without_the_users_own() {
        let data = std::env::temp_dir().join(format!("ct-get-ffmpeg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let inside = |dir: &str| format!("ffmpeg-9.1-essentials_build/{dir}{PROGRAM}");
        let good = pack(&[(&inside("bin/"), b"program"), ("x/bin/ffplay.exe", b"not needed"), ("x/LICENSE", b"GPL"), (&format!("../{PROGRAM}"), b"outside")]);
        let p = serve_pack(good, "app-1");
        assert!(first(&data).is_empty());

        // Stopped, damaged, without the program, or one that does not start: nothing is left.
        assert!(get(&data, &p, |_| true, |_| false).is_err());
        assert!(get(&data, &Package { sha256: "00".into(), ..p.clone() }, |_| true, |_| true).unwrap_err().contains("damaged"));
        assert!(get(&data, &serve_pack(pack(&[("x/LICENSE", b"GPL")]), "app-1"), |_| true, |_| true).is_err());
        assert!(get(&data, &p, |_| false, |_| true).unwrap_err().contains("does not start"));
        assert!(!folder(&data).exists());

        // The user has one in the same folder, with other things.
        let theirs = folder(&data).join("bin").join(PROGRAM);
        std::fs::create_dir_all(theirs.parent().unwrap()).unwrap();
        std::fs::write(&theirs, b"theirs").unwrap();
        assert_eq!(own(&data), None);
        get(&data, &p, |f| f.is_file(), |_| true).unwrap();
        let program = own(&data).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"program");
        assert_eq!(std::fs::read_dir(program.parent().unwrap()).unwrap().count(), 2);
        Settings { ffmpeg: Some(theirs.clone()), ..Default::default() }.save(&data).unwrap();
        assert_eq!(first(&data), [theirs.clone(), program.clone()]);

        // What a download left long ago goes, and one that goes on stays.
        let rest = |name: &str| folder(&data).join(name);
        let old = std::fs::File::create(rest("app-1.part")).unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(3 * 24 * 3600)).unwrap();
        drop(old);
        std::fs::write(rest("app-2.part"), b"x").unwrap();
        sweep(&data);
        assert!(!rest("app-1.part").exists() && rest("app-2.part").exists() && program.exists());

        remove(&data).unwrap();
        assert!(files(&data).is_empty() && theirs.is_file());
        std::fs::remove_dir_all(data).unwrap();
    }
}
