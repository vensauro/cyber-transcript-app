//! Projects on disk: one folder each, with `project.json` and the audio when it had to be
//! converted. Recordings that were already WAV files stay where they are and are never changed.

use crate::{Clip, Word};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub version: u32,
    pub name: String,
    /// The audio that is edited. Relative paths start at the project's folder.
    pub audio: PathBuf,
    /// The file it was imported from.
    pub origin: PathBuf,
    /// The audio begins exactly where the video it came from begins.
    #[serde(default)]
    pub in_time: bool,
    /// Seconds since 1970.
    pub created: u64,
    pub rate: u32,
    pub frames: u64,
    #[serde(default)]
    pub lang: String,
    /// False until the whole recording has been transcribed.
    #[serde(default)]
    pub transcribed: bool,
    #[serde(default)]
    pub words: Vec<Word>,
    /// Names of the people in it, as `Word::who` counts them.
    #[serde(default)]
    pub people: Vec<String>,
    /// The left channel is the microphone and the right one the computer.
    #[serde(default)]
    pub tracks: bool,
    /// Recorded here, and its transcript is still to be made. After a crash that is done at the
    /// next start.
    #[serde(default)]
    pub unfinished: bool,
    pub clips: Vec<Clip>,
}

impl Project {
    /// Its transcript is complete.
    pub fn finish(&mut self, lang: String, people: Vec<String>) {
        (self.lang, self.people) = (lang, people);
        (self.transcribed, self.unfinished) = (true, false);
    }
}

/// A row of the library.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub created: u64,
    pub seconds: f64,
    pub text: String,
    pub place: Place,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// A project's folder.
    Project(PathBuf),
    /// A recording of the old app, not opened here yet.
    Old(PathBuf),
}

pub struct Library {
    pub dir: PathBuf,
    /// Where the old app kept its recordings. Only read.
    pub old: PathBuf,
}

/// Writes a file whole or not at all.
pub fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let part = path.with_extension("part");
    let mut f = fs::File::create(&part)?;
    io::Write::write_all(&mut f, bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(part, path)
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Library {
    /// Makes an empty folder for a new project.
    pub fn folder(&self) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.dir)?;
        let mut id = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
        loop {
            let dir = self.dir.join(id.to_string());
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(dir),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => id += 1,
                Err(e) => return Err(e),
            }
        }
    }

    pub fn load(dir: &Path) -> io::Result<Project> {
        let p: Project = serde_json::from_slice(&fs::read(dir.join("project.json"))?)?;
        if p.version > 1 {
            return Err(io::Error::other("this project was made by a newer version of the app"));
        }
        if p.clips.iter().any(|c| c.from > c.to || c.to > p.frames) {
            return Err(io::Error::other("the project file is damaged"));
        }
        Ok(p)
    }

    pub fn save(dir: &Path, p: &Project) -> io::Result<()> {
        write_whole(&dir.join("project.json"), &serde_json::to_vec(p)?)
    }

    /// Everything, newest first. Folders that cannot be read are left out.
    pub fn list(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut opened = Vec::new();
        for dir in fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|e| e.path()) {
            if dir.extension().is_some() {
                continue; // being deleted
            }
            let Ok(p) = Library::load(&dir) else { continue };
            if p.frames == 0 {
                continue; // being recorded
            }
            let t = crate::Timeline::new(p.clips);
            opened.push(p.origin);
            out.push(Entry {
                name: p.name,
                created: p.created,
                seconds: t.len() as f64 / f64::from(p.rate.max(1)),
                text: crate::words::text(&crate::words::place(&t, &p.words), &p.words),
                place: Place::Project(dir),
            });
        }
        for wav in fs::read_dir(&self.old).into_iter().flatten().flatten().map(|e| e.path()) {
            if wav.extension().is_none_or(|e| e != "wav") || opened.contains(&wav) {
                continue;
            }
            #[derive(Deserialize)]
            struct Old {
                text: String,
            }
            let text = fs::read(wav.with_extension("json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Old>(&b).ok())
                .map_or(String::new(), |o| o.text);
            let made = fs::metadata(&wav).and_then(|m| m.modified()).ok();
            out.push(Entry {
                name: wav.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                created: made.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs()),
                seconds: 0.0,
                text,
                place: Place::Old(wav),
            });
        }
        out.sort_by_key(|e| std::cmp::Reverse(e.created));
        out
    }

    /// Deletes a project's own folder. The recording it was imported from stays.
    pub fn delete(&self, dir: &Path) -> io::Result<()> {
        if dir.parent() != Some(&self.dir) || !dir.join("project.json").is_file() {
            return Err(io::Error::other("not a project of this library"));
        }
        // Renaming fails as a whole when a file is still open, so nothing is ever half deleted.
        let gone = dir.with_extension("gone");
        fs::rename(dir, &gone)?;
        fs::remove_dir_all(gone)
    }

    /// The project made from a file, if there is one.
    pub fn made_from(&self, origin: &Path) -> Option<PathBuf> {
        let dirs = fs::read_dir(&self.dir).ok()?.flatten().map(|e| e.path());
        dirs.filter(|d| d.extension().is_none()).find(|d| Library::load(d).is_ok_and(|p| p.origin == origin))
    }
}

/// Lower case without accents, so "reuniao" finds "Reunião".
pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

impl Entry {
    /// `None` when it does not match. Otherwise the text around the first match, or the start.
    pub fn find(&self, folded: &str) -> Option<String> {
        let cut = |s: &str, from: usize| s.chars().skip(from).take(160).collect::<String>();
        if folded.is_empty() {
            return Some(cut(&self.text, 0));
        }
        match fold(&self.text).split_once(folded) {
            Some((before, _)) => {
                let at = before.chars().count().saturating_sub(40);
                Some(if at > 0 { format!("…{}", cut(&self.text, at)) } else { cut(&self.text, 0) })
            }
            None => fold(&self.name).contains(folded).then(|| cut(&self.text, 0)),
        }
    }
}
