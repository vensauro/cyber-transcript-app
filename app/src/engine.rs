//! llama.cpp, the program that runs the language model. It is fetched from its makers only when the user
//! asks, and kept beside the models:
//!
//! engine/engine.json   which version is used, and the one before it
//! engine/b13368/       a version, unpacked

use crate::models::{fetch, offline};
use ct_core::library::write_whole;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Seek};
use std::path::{Component, Path, PathBuf};

const GITHUB: &str = "https://api.github.com/repos/ggml-org/llama.cpp";

/// The end of the package's name on GitHub.
const KIND: &str = if cfg!(windows) { "-bin-win-vulkan-x64.zip" } else { "-bin-ubuntu-vulkan-x64.tar.gz" };
const SERVER: &str = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };

/// A version that can be downloaded.
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    /// The build, such as "b13368". It names the folder.
    pub tag: String,
    /// The stable version that build became, such as "1.2.0".
    pub name: String,
    pub url: String,
    pub bytes: u64,
    pub sha256: String,
}

/// The version this app was tested with.
pub fn tested() -> Package {
    let (bytes, sha256) = if cfg!(windows) {
        (30_696_248, "77549767d85ad0fa04d8c5823394baad7b24ee032e2f444b065c65d51e125a07")
    } else {
        (29_003_767, "cf3808175fe69d93f2b5283a9585638603cb61a7b4e6bb7e03fc2f8994ebddd5")
    };
    let url = format!("https://github.com/ggml-org/llama.cpp/releases/download/b13368/llama-b13368{KIND}");
    Package { tag: "b13368".into(), name: "1.2.0".into(), url, bytes, sha256: sha256.into() }
}

/// A version on this computer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Version {
    pub tag: String,
    pub name: String,
    /// Its files, with their sizes.
    files: Vec<(PathBuf, u64)>,
}

impl Version {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.1).sum()
    }

    fn dir(&self, data: &Path) -> PathBuf {
        folder(data).join(&self.tag)
    }

    /// Its program, when all the files are there.
    pub fn server(&self, data: &Path) -> Option<PathBuf> {
        let dir = self.dir(data);
        let whole = !self.files.is_empty() && self.files.iter().all(|(f, n)| dir.join(f).metadata().is_ok_and(|m| m.len() == *n));
        whole.then(|| dir.join(SERVER))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Engine {
    pub used: Version,
    pub before: Option<Version>,
}

pub fn folder(data: &Path) -> PathBuf {
    data.join("engine")
}

impl Engine {
    pub fn load(data: &Path) -> Option<Engine> {
        let e: Engine = serde_json::from_slice(&std::fs::read(folder(data).join("engine.json")).ok()?).ok()?;
        let named = std::iter::once(&e.used).chain(&e.before).all(|v| number(&v.tag).is_some());
        named.then_some(e)
    }

    fn save(&self, data: &Path) -> Result<(), String> {
        let text = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        write_whole(&folder(data).join("engine.json"), &text).map_err(|e| e.to_string())
    }

    /// Uses another version from now on, and keeps the one before.
    pub fn switch(data: &Path, to: Version) -> Result<(), String> {
        let before = Engine::load(data).map(|e| e.used).filter(|v| v.tag != to.tag && v.server(data).is_some());
        Engine { used: to, before }.save(data)?;
        tidy(data);
        Ok(())
    }

    /// Uses the version before again.
    pub fn back(data: &Path) -> Result<(), String> {
        let e = Engine::load(data).ok_or("there is no engine")?;
        Engine::switch(data, e.before.ok_or("there is no version before this one")?)
    }
}

/// The program that runs the language model, or why there is none.
pub fn server(data: &Path) -> Result<PathBuf, String> {
    let e = Engine::load(data).ok_or("the AI engine is not there. Download it under Models.")?;
    e.used.server(data).ok_or_else(|| "a part of the AI engine is gone, perhaps taken by an antivirus. Download it again under Models.".into())
}

/// Takes away what no version in use needs, such as a download that was cut short.
fn tidy(data: &Path) {
    let keep: Vec<String> = Engine::load(data).into_iter().flat_map(|e| [Some(e.used.tag), e.before.map(|v| v.tag)]).flatten().collect();
    for f in std::fs::read_dir(folder(data)).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        // Only names this app gives.
        if number(name.split('.').next().unwrap_or("")).is_some() && !keep.contains(&name) {
            let _ = crate::remove::delete(&f.path());
        }
    }
}

/// Downloads and unpacks a version. It is not used yet.
pub fn get(data: &Path, p: &Package, on: impl FnMut(f32) -> bool) -> Result<Version, String> {
    tidy(data);
    let files = unpacked(p, &folder(data).join(&p.tag), SERVER, needed, on)?;
    Ok(Version { tag: p.tag.clone(), name: p.name.clone(), files })
}

/// Downloads a package and puts the files that are needed into the folder `dir`, which appears only when all
/// is there. One of them has to be `program`.
pub fn unpacked(p: &Package, dir: &Path, program: &str, needed: fn(&str) -> bool, mut on: impl FnMut(f32) -> bool) -> Result<Vec<(PathBuf, u64)>, String> {
    let beside = |end: &str| dir.with_file_name(format!("{}.{end}", p.tag));
    let (packed, new) = (beside("pack"), beside("new"));
    let done = (|| {
        fetch(&p.url, p.bytes, &p.sha256, &packed, |n| on(n as f32 / p.bytes as f32))?;
        let file = std::fs::File::open(&packed).map_err(|e| e.to_string())?;
        let files = unpack(file, &new, needed).map_err(|e| match e.raw_os_error() {
            Some(225 | 226) if cfg!(windows) => {
                format!("Windows or an antivirus blocked it: {e}")
            }
            _ => format!("it could not be unpacked: {e}"),
        })?;
        if !files.iter().any(|f| f.0 == Path::new(program)) {
            return Err("this version comes without the program the app needs.".into());
        }
        // One that is damaged makes room for the new one.
        crate::remove::delete(dir).map_err(|e| e.to_string())?;
        std::fs::rename(&new, dir).map_err(|e| e.to_string())?;
        Ok(files)
    })();
    let _ = std::fs::remove_file(&packed);
    let _ = crate::remove::delete(&new);
    done
}

/// Takes back a version that did not pass its test.
pub fn drop_version(data: &Path) {
    tidy(data);
}

pub fn remove(data: &Path) -> io::Result<()> {
    crate::remove::delete(&folder(data))
}

/// Whether a file of the package is needed: the server, the libraries and the licences.
fn needed(name: &str) -> bool {
    name == SERVER || name.starts_with("LICENSE") || if cfg!(windows) { name.ends_with(".dll") } else { name.contains(".so") }
}

/// The place for a file of a package. All go into one folder, whatever path the package gives them.
fn place(path: &Path, needed: fn(&str) -> bool) -> Option<&str> {
    let plain = path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    path.file_name()?.to_str().filter(|n| plain && needed(n))
}

/// More than any package holds, so a wrong one cannot fill the disk.
const MOST: u64 = 1 << 30;

fn write(from: &mut impl Read, to: &Path, left: &mut u64) -> io::Result<u64> {
    let mut file = std::fs::File::create(to)?;
    let n = io::copy(&mut from.take(*left + 1), &mut file)?;
    *left = left.checked_sub(n).ok_or_else(|| io::Error::other("it is far too big"))?;
    Ok(n)
}

#[cfg(windows)]
fn unpack(from: impl Read + Seek, to: &Path, needed: fn(&str) -> bool) -> io::Result<Vec<(PathBuf, u64)>> {
    let _ = crate::remove::delete(to);
    std::fs::create_dir_all(to)?;
    let mut z = zip::ZipArchive::new(from).map_err(io::Error::other)?;
    let (mut files, mut left) = (vec![], MOST);
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(io::Error::other)?;
        let path = PathBuf::from(f.name());
        let Some(name) = place(&path, needed).filter(|_| f.is_file()) else { continue };
        let n = write(&mut f, &to.join(name), &mut left)?;
        files.push((name.into(), n));
    }
    Ok(files)
}

#[cfg(not(windows))]
fn unpack(from: impl Read + Seek, to: &Path, needed: fn(&str) -> bool) -> io::Result<Vec<(PathBuf, u64)>> {
    use std::os::unix::fs::PermissionsExt;
    let _ = crate::remove::delete(to);
    std::fs::create_dir_all(to)?;
    let mut t = tar::Archive::new(flate2::read::GzDecoder::new(from));
    let (mut files, mut links, mut left) = (vec![], vec![], MOST);
    for f in t.entries()? {
        let mut f = f?;
        let path = f.path()?.into_owned();
        let Some(name) = place(&path, needed) else { continue };
        if f.header().entry_type().is_symlink() {
            // The libraries have short names that lead to the full ones beside them.
            let target = f.link_name()?.and_then(|t| place(&t, needed).filter(|n| t.as_os_str() == *n).map(str::to_owned));
            links.push((name.to_owned(), target.ok_or_else(|| io::Error::other("a link leads out of the package"))?));
        } else if f.header().entry_type().is_file() {
            let n = write(&mut f, &to.join(name), &mut left)?;
            std::fs::set_permissions(to.join(name), std::fs::Permissions::from_mode(0o755))?;
            files.push((name.into(), n));
        }
    }
    for (name, target) in links {
        std::os::unix::fs::symlink(target, to.join(name))?;
    }
    Ok(files)
}

/// The number of a build, for names such as "b13368".
pub fn number(tag: &str) -> Option<u32> {
    tag.strip_prefix('b').filter(|n| n.len() <= 9 && n.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()
}

fn ask(url: &str) -> Result<String, String> {
    ureq::get(url).header("Accept", "application/vnd.github+json").call().map_err(|e| offline(&e))?.body_mut().read_to_string().map_err(|e| e.to_string())
}

/// The newest stable version, when it is newer than `than`.
pub fn newer(than: &str) -> Result<Option<Package>, String> {
    newer_at(&place_of_releases(), than)
}

/// Tests can bring their own GitHub. A release cannot be told to ask elsewhere.
fn place_of_releases() -> String {
    #[cfg(feature = "pilot")]
    if let Ok(url) = std::env::var("CT_GITHUB") {
        return url;
    }
    GITHUB.into()
}

fn newer_at(github: &str, than: &str) -> Result<Option<Package>, String> {
    let odd = || "GitHub answered in a way this app does not understand. Try a newer version of Cyber Transcript.".to_owned();
    let release = |path: &str| serde_json::from_str::<serde_json::Value>(&ask(&format!("{github}/releases/{path}"))?).map_err(|_| odd());
    let asset = |r: &serde_json::Value, fits: &dyn Fn(&str) -> bool| r["assets"].as_array()?.iter().find(|a| a["name"].as_str().is_some_and(fits)).cloned();
    // A stable version only names the build that it is.
    let stable = release("latest")?;
    let note = asset(&stable, &|n| n == "nightly-tag.txt").ok_or_else(odd)?;
    let tag = ask(note["browser_download_url"].as_str().ok_or_else(odd)?)?.trim().to_owned();
    let found = number(&tag).ok_or_else(odd)?;
    if number(than).is_some_and(|n| n >= found) {
        return Ok(None);
    }
    let file = asset(&release(&format!("tags/{tag}"))?, &|n| n == format!("llama-{tag}{KIND}")).ok_or("the newest version has no package for this computer.")?;
    let text = |k: &str| file[k].as_str().map(str::to_owned).ok_or_else(odd);
    let sha256 = text("digest")?.strip_prefix("sha256:").ok_or_else(odd)?.to_owned();
    let name = stable["tag_name"].as_str().unwrap_or(&tag).trim_start_matches('v').to_owned();
    Ok(Some(Package { url: text("browser_download_url")?, bytes: file["size"].as_u64().ok_or_else(odd)?, sha256, name, tag }))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::net::TcpListener;

    /// A package with one engine file of these bytes, and things that must not be unpacked.
    fn package(server: &[u8]) -> Vec<u8> {
        pack(&[(&format!("build/{SERVER}"), server), ("build/llama-cli.exe", b"not needed"), (&format!("../{SERVER}"), b"outside"), ("build/LICENSE", b"MIT")])
    }

    /// These files as a package for this system.
    pub fn pack(all: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        #[cfg(windows)]
        {
            let mut z = zip::ZipWriter::new(io::Cursor::new(vec![]));
            for (name, bytes) in all {
                z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(bytes).unwrap();
            }
            z.finish().unwrap().into_inner()
        }
        #[cfg(not(windows))]
        {
            let mut t = tar::Builder::new(flate2::write::GzEncoder::new(vec![], flate2::Compression::fast()));
            for (name, bytes) in all {
                let mut h = tar::Header::new_gnu();
                h.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
                h.set_size(bytes.len() as u64);
                h.set_mode(0o644);
                h.set_cksum();
                t.append(&h, *bytes).unwrap();
            }
            let mut z = t.into_inner().unwrap();
            z.flush().unwrap();
            z.finish().unwrap()
        }
    }

    /// A GitHub whose stable version is `tag`, with this package. Nothing for an address it does not know.
    fn github(tag: &'static str, pack: Vec<u8>, digest: Option<&'static str>) -> String {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let home = format!("http://{}", door.local_addr().unwrap());
        let base = home.clone();
        std::thread::spawn(move || {
            let sum: String = Sha256::digest(&pack).iter().map(|b| format!("{b:02x}")).collect();
            let sum = digest.unwrap_or(&sum);
            for mut s in door.incoming().flatten() {
                let mut head = vec![];
                while !head.ends_with(b"\r\n\r\n") {
                    let mut b = [0];
                    s.read_exact(&mut b).unwrap();
                    head.push(b[0]);
                }
                let head = String::from_utf8(head).unwrap();
                let path = head.split(' ').nth(1).unwrap();
                let body = if path == "/releases/latest" {
                    serde_json::json!({ "tag_name": "v9.1.0", "assets": [{ "name": "nightly-tag.txt", "browser_download_url": format!("{base}/note") }] }).to_string().into_bytes()
                } else if path == "/note" {
                    format!("{tag}\n").into_bytes()
                } else if path == format!("/releases/tags/{tag}") {
                    let a = serde_json::json!({ "name": format!("llama-{tag}{KIND}"), "size": pack.len(), "digest": format!("sha256:{sum}"), "browser_download_url": format!("{base}/pack") });
                    serde_json::json!({ "assets": [a] }).to_string().into_bytes()
                } else if path == "/pack" {
                    pack.clone()
                } else {
                    let _ = io::Write::write_all(&mut s, b"HTTP/1.1 404 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                };
                let _ = io::Write::write_all(&mut s, format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
                let _ = io::Write::write_all(&mut s, &body);
            }
        });
        home
    }

    /// A package that can be downloaded.
    pub fn serve_pack(pack: Vec<u8>, tag: &str) -> Package {
        let bytes = pack.len() as u64;
        let sha256 = Sha256::digest(&pack).iter().map(|b| format!("{b:02x}")).collect();
        Package { tag: tag.into(), name: "1".into(), url: format!("{}/pack", github("b1", pack, None)), bytes, sha256 }
    }

    #[test]
    fn versions_come_change_go_back_and_leave() {
        let data = std::env::temp_dir().join(format!("ct-engine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        assert!(server(&data).unwrap_err().contains("Download it"));
        let find = |home: &str, than: &str| newer_at(home, than);

        let old = find(&github("b100", package(b"one"), None), "").unwrap().unwrap();
        assert_eq!((old.tag.as_str(), old.name.as_str()), ("b100", "9.1.0"));
        let v = get(&data, &old, |_| true).unwrap();
        assert!(server(&data).is_err()); // it is there, but not used yet
        Engine::switch(&data, v).unwrap();
        let program = server(&data).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"one");
        // Only what is needed, and nothing outside.
        assert_eq!(std::fs::read_dir(program.parent().unwrap()).unwrap().count(), 2);
        assert_eq!(std::fs::read_dir(folder(&data)).unwrap().count(), 2);

        let home = github("b200", package(b"two!"), None);
        assert_eq!(find(&home, "b200").unwrap(), None);
        let new = find(&home, "b100").unwrap().unwrap();
        // It did not pass its test: the old one stays.
        get(&data, &new, |_| true).unwrap();
        drop_version(&data);
        assert_eq!(std::fs::read_dir(folder(&data)).unwrap().count(), 2);
        // It did.
        let v = get(&data, &new, |_| true).unwrap();
        Engine::switch(&data, v).unwrap();
        assert_eq!(std::fs::read(server(&data).unwrap()).unwrap(), b"two!");
        Engine::back(&data).unwrap();
        assert_eq!(std::fs::read(server(&data).unwrap()).unwrap(), b"one");
        assert_eq!(Engine::load(&data).unwrap().before.unwrap().tag, "b200");

        // Something took a file away.
        std::fs::remove_file(server(&data).unwrap()).unwrap();
        assert!(server(&data).unwrap_err().contains("antivirus"));
        remove(&data).unwrap();
        assert!(!folder(&data).exists());
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn a_wrong_package_leaves_nothing() {
        let data = std::env::temp_dir().join(format!("ct-engine-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let left = || std::fs::read_dir(folder(&data)).unwrap().count();
        let p = newer_at(&github("b100", package(b"one"), Some("00")), "").unwrap().unwrap();
        assert!(get(&data, &p, |_| true).unwrap_err().contains("damaged"));
        assert_eq!(left(), 0);
        let p = newer_at(&github("b100", b"no package at all".to_vec(), None), "").unwrap().unwrap();
        assert!(get(&data, &p, |_| true).unwrap_err().contains("unpacked"));
        assert_eq!(left(), 0);
        assert!(get(&data, &p, |_| false).is_err());
        assert_eq!(left(), 0);
        // A name that would lead elsewhere, and nobody there at all.
        assert!(newer_at(&github("../b1", vec![], None), "").is_err());
        assert!(newer_at("http://127.0.0.1:9", "").unwrap_err().contains("online"));
        std::fs::remove_dir_all(data).unwrap();
    }
}
