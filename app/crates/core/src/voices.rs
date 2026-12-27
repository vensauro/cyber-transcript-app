//! Voices and the speech made with them, on disk. A voice is `name.wav` and `name.txt`, what is said
//! in it: the Discord bot keeps its voices the same way.

use crate::library::{fold, write_whole};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

#[derive(Clone, Debug, PartialEq)]
pub struct Voice {
    pub name: String,
    pub text: String,
}

pub struct Voices {
    pub dir: PathBuf,
}

/// The name as a file can carry it on Windows and Linux. Empty when nothing is left.
pub fn clean(name: &str) -> String {
    let kept: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c }).collect();
    let short: String = kept.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    let name = short.trim_matches(['.', ' ']);
    // Windows keeps these for devices, whatever follows the first dot.
    let first = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let port = |p: &str| first.strip_prefix(p).is_some_and(|n| n.len() == 1 && n != "0" && n.as_bytes()[0].is_ascii_digit());
    if ["CON", "PRN", "AUX", "NUL"].contains(&first.as_str()) || port("COM") || port("LPT") {
        return format!("Voice {name}");
    }
    name.into()
}

impl Voices {
    pub fn sound(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.wav"))
    }

    fn words(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.txt"))
    }

    /// All voices by name. A sound without its text cannot be used and is left out.
    pub fn list(&self) -> Vec<Voice> {
        let files = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let mut all: Vec<Voice> = files
            .filter_map(|e| {
                let name = e.file_name().to_str()?.strip_suffix(".wav")?.to_owned();
                let text = fs::read_to_string(self.words(&name)).ok()?.trim().to_owned();
                (!text.is_empty()).then_some(Voice { name, text })
            })
            .collect();
        all.sort_by_key(|v| fold(&v.name));
        all
    }

    /// A name that no voice has yet, besides `own`. Capitals make no difference.
    fn free(&self, name: &str, own: Option<&str>) -> io::Result<String> {
        let name = clean(name);
        if name.is_empty() {
            return Err(io::Error::other("the voice needs a name"));
        }
        let same = |other: &str| other.to_lowercase() == name.to_lowercase() && Some(other) != own;
        let taken = fs::read_dir(&self.dir).into_iter().flatten().flatten().any(|e| {
            let file = e.file_name();
            file.to_str().and_then(|f| f.strip_suffix(".wav")).is_some_and(same)
        });
        if taken { Err(io::Error::other(format!("there is a voice called {name} already"))) } else { Ok(name) }
    }

    /// Saves a voice, with the sound that `write` puts in the file it is given. Returns its name.
    pub fn add(&self, name: &str, text: &str, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<String> {
        fs::create_dir_all(&self.dir)?;
        let name = self.free(name, None)?;
        let part = self.dir.join(format!("{name}.wav.part"));
        // The sound comes last: the voice is there whole or not at all.
        let done = write(&part)
            .and_then(|()| write_whole(&self.words(&name), text.trim().as_bytes()))
            .and_then(|()| fs::rename(&part, self.sound(&name)));
        if done.is_err() {
            let _ = fs::remove_file(part);
            let _ = fs::remove_file(self.words(&name)); // no voice has this name
        }
        done.map(|()| name)
    }

    pub fn rename(&self, from: &str, to: &str) -> io::Result<String> {
        let to = self.free(to, Some(from))?;
        if to != from {
            fs::rename(self.sound(from), self.sound(&to))?;
            if let Err(e) = fs::rename(self.words(from), self.words(&to)) {
                let _ = fs::rename(self.sound(&to), self.sound(from));
                return Err(e);
            }
        }
        Ok(to)
    }

    /// The sound goes first. While something still reads it, Windows refuses and nothing is lost.
    pub fn delete(&self, name: &str) -> io::Result<()> {
        fs::remove_file(self.sound(name))?;
        fs::remove_file(self.words(name))
    }
}

/// Speech that was made here.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Take {
    /// Names its files, and orders them by time: milliseconds since 1970.
    #[serde(skip)]
    pub id: u64,
    pub voice: String,
    pub text: String,
    /// Language it was spoken in. Empty when the model chose.
    pub lang: String,
    pub seconds: f64,
}

pub struct Takes {
    pub dir: PathBuf,
}

impl Takes {
    pub fn sound(&self, id: u64) -> PathBuf {
        self.dir.join(format!("{id}.wav"))
    }

    fn about(&self, id: u64) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Take> {
        let files = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let mut all: Vec<Take> = files
            .filter_map(|e| {
                let id = e.file_name().to_str()?.strip_suffix(".json")?.parse().ok()?;
                let t: Take = serde_json::from_slice(&fs::read(e.path()).ok()?).ok()?;
                self.sound(id).is_file().then_some(Take { id, ..t })
            })
            .collect();
        all.sort_by_key(|t| std::cmp::Reverse(t.id));
        all
    }

    pub fn add(&self, mut t: Take, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<Take> {
        fs::create_dir_all(&self.dir)?;
        t.id = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        while self.sound(t.id).exists() {
            t.id += 1;
        }
        let done = write(&self.sound(t.id)).and_then(|()| write_whole(&self.about(t.id), &serde_json::to_vec(&t)?));
        if done.is_err() {
            let _ = fs::remove_file(self.sound(t.id));
        }
        done.map(|()| t)
    }

    pub fn delete(&self, id: u64) -> io::Result<()> {
        fs::remove_file(self.sound(id))?;
        fs::remove_file(self.about(id))
    }
}
