//! Models that are too big for the executable. They are fetched only when the user asks.

use ct_speech::who;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A file of a model, checked by its size and its SHA-256.
struct Part {
    path: &'static str,
    url: &'static str,
    bytes: u64,
    sha256: &'static str,
}

const SPEAKERS: [Part; 1] = [Part { path: "speakers/step_int8.onnx", url: who::URL, bytes: who::BYTES, sha256: who::SHA256 }];

const VOICES: [Part; 2] = [
    Part {
        path: "omnivoice-base-Q8_0.gguf",
        url: "https://huggingface.co/Serveurperso/OmniVoice-GGUF/resolve/017094167b5c9ed565a5076ac9b3b93c5ecf5c73/omnivoice-base-Q8_0.gguf",
        bytes: 656_395_008,
        sha256: "2882d887921798aea13d45236556bdf8012842ab6f8cd2690943eead6289f298",
    },
    Part {
        path: "omnivoice-tokenizer-Q8_0.gguf",
        url: "https://huggingface.co/Serveurperso/OmniVoice-GGUF/resolve/017094167b5c9ed565a5076ac9b3b93c5ecf5c73/omnivoice-tokenizer-Q8_0.gguf",
        bytes: 288_889_600,
        sha256: "75204fa566a8e30984e7a1066da6557184c9fd099c8f1bc0cb5b9415edfec255",
    },
];

const WRITER: [Part; 1] = [Part {
    path: "gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf",
    url: "https://huggingface.co/unsloth/gemma-4-E4B-it-qat-GGUF/resolve/8c5a9e4fd5482e2be20fe0bf013b4c262a8f4265/gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf",
    bytes: 4_215_695_776,
    sha256: "df0fd4ee07072c607c29a0a1cb4f98918426cca12f45a2776bdd6ee6d09a4de3",
}];

pub const WRITER_ABOUT: &str = "Gemma 4 E4B by Google. Corrects transcripts, writes notes and translates dubs, on this computer. Works best on a graphics card with 8 GB.";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Model {
    /// Tells speakers apart.
    Speakers,
    /// Speaks in someone's voice.
    Voices,
    /// Corrects, writes notes and translates.
    Writer,
}

impl Model {
    pub const ALL: [Model; 3] = [Model::Speakers, Model::Voices, Model::Writer];

    fn parts(self) -> &'static [Part] {
        match self {
            Model::Speakers => &SPEAKERS,
            Model::Voices => &VOICES,
            Model::Writer => &WRITER,
        }
    }

    /// Its files, when all of them are there.
    pub fn files(self, data: &Path) -> Option<Vec<PathBuf>> {
        self.parts().iter().map(|p| p.found(data)).collect::<Option<_>>().or_else(|| self.borrowed(data))
    }

    /// Every file it can leave here, also those of a download that was cut short.
    pub fn places(self, data: &Path) -> Vec<PathBuf> {
        let whole = self.parts().iter().map(|p| data.join("models").join(p.path));
        whole.flat_map(|p| [p.with_extension("part"), p]).collect()
    }

    /// The same model in the folder of models that are already on this computer. It is only read, never
    /// changed or removed.
    fn borrowed(self, data: &Path) -> Option<Vec<PathBuf>> {
        let all = seen(&folder(data)?);
        let same = |p: &Part| all.iter().find(|(f, n)| *n == p.bytes && f.file_name() == Path::new(p.path).file_name()).map(|f| f.0.clone());
        let whole = self.parts().iter().map(same).collect::<Option<_>>();
        whole.or_else(|| (self == Model::Writer).then(|| Some(vec![gemma(&all, 3_500_000_000)?]))?)
    }

    /// Whether it works from another app's files.
    pub fn is_borrowed(self, data: &Path) -> bool {
        self.parts().iter().any(|p| p.found(data).is_none()) && self.borrowed(data).is_some()
    }

    /// Bytes still to download.
    pub fn missing(self, data: &Path) -> u64 {
        if self.borrowed(data).is_some() {
            return 0;
        }
        self.parts().iter().filter(|p| p.found(data).is_none()).map(|p| p.bytes).sum()
    }

    /// Downloads what is missing. `on` gets the part done and stops the work by answering no.
    pub fn get(self, data: &Path, on: impl FnMut(f32) -> bool) -> Result<(), String> {
        get(self.parts(), data, on)
    }

    pub fn remove(self, data: &Path) -> std::io::Result<()> {
        self.parts().iter().filter_map(|p| p.found(data)).try_for_each(std::fs::remove_file)
    }
}

/// The folder with models that are already on this computer: the one chosen in Settings, or LM Studio's.
pub fn folder(data: &Path) -> Option<PathBuf> {
    let chosen = crate::settings::Settings::load(data).models;
    chosen.or_else(|| lm_studio(&std::env::home_dir()?.join(".lmstudio")))
}

/// Where LM Studio keeps its models, when it is on this computer.
fn lm_studio(home: &Path) -> Option<PathBuf> {
    let settings = std::fs::read(home.join("settings.json")).ok();
    let settings: Option<serde_json::Value> = settings.and_then(|s| serde_json::from_slice(&s).ok());
    let folder = settings.as_ref().and_then(|s| s["downloadsFolder"].as_str()).map_or_else(|| home.join("models"), PathBuf::from);
    folder.is_dir().then_some(folder)
}

/// The model files in a folder and up to three folders deep, as LM Studio keeps them: maker/model/file. The
/// window asks at every drawing, so what was seen counts for a moment.
fn seen(folder: &Path) -> Vec<(PathBuf, u64)> {
    type Seen = (PathBuf, Instant, Vec<(PathBuf, u64)>);
    static LAST: Mutex<Option<Seen>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((dir, when, all)) = &*last
        && dir == folder
        && when.elapsed() < Duration::from_secs(3)
    {
        return all.clone();
    }
    let (mut all, mut dirs, mut looked) = (vec![], vec![(folder.to_path_buf(), 0)], 0);
    while let Some((dir, deep)) = dirs.pop() {
        for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            looked += 1;
            // Someone may have chosen a whole disk.
            if looked > 20_000 {
                break;
            }
            let p = f.path();
            let kind = p.extension().unwrap_or_default().to_ascii_lowercase();
            if kind == "gguf" || kind == "onnx" {
                all.extend(p.metadata().ok().filter(|m| m.is_file()).map(|m| (p, m.len())));
            } else if deep < 3 && f.file_type().is_ok_and(|t| !t.is_file()) {
                dirs.push((p, deep + 1));
            }
        }
    }
    all.sort();
    *last = Some((folder.into(), Instant::now(), all.clone()));
    all
}

/// Gemma 4 E4B among other models. A file under `least` bytes is still on its way, or squeezed too hard
/// to translate well.
fn gemma(all: &[(PathBuf, u64)], least: u64) -> Option<PathBuf> {
    let fits = |(p, n): &&(PathBuf, u64)| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        name.starts_with("gemma-4-e4b-it") && name.ends_with(".gguf") && *n >= least
    };
    all.iter().find(fits).map(|f| f.0.clone())
}

/// The model that tells speakers apart, when it is there.
pub fn speakers(data: &Path) -> Option<PathBuf> {
    Model::Speakers.files(data)?.pop()
}

impl Part {
    fn found(&self, data: &Path) -> Option<PathBuf> {
        let p = data.join("models").join(self.path);
        p.metadata().is_ok_and(|m| m.len() == self.bytes).then_some(p)
    }

    /// The file appears only when it is complete and right.
    fn get(&self, data: &Path, on: impl FnMut(u64) -> bool) -> Result<(), String> {
        fetch(self.url, self.bytes, self.sha256, &data.join("models").join(self.path), on)
    }
}

/// Downloads a file, which appears only when it is complete and right.
pub fn fetch(url: &str, bytes: u64, sha256: &str, path: &Path, mut on: impl FnMut(u64) -> bool) -> Result<(), String> {
    let part = path.with_extension("part");
    let done = (|| {
        path.parent().map_or(Ok(()), std::fs::create_dir_all).map_err(|e| e.to_string())?;
        let mut answer = ureq::get(url).call().map_err(|e| offline(&e))?;
        let mut from = answer.body_mut().as_reader();
        let mut to = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let (mut sum, mut buf, mut n) = (Sha256::new(), vec![0; 1 << 16], 0);
        loop {
            let got = from.read(&mut buf).map_err(|e| format!("the connection broke. Try again. ({e})"))?;
            if got == 0 {
                break;
            }
            sum.update(&buf[..got]);
            to.write_all(&buf[..got]).map_err(|e| e.to_string())?;
            n += got as u64;
            if !on(n) {
                return Err("the download was stopped".into());
            }
            if n > bytes {
                break;
            }
        }
        let sum: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if n != bytes || sum != sha256 {
            return Err("the download is damaged. Try again.".into());
        }
        to.sync_all().map_err(|e| e.to_string())?;
        drop(to);
        std::fs::rename(&part, path).map_err(|e| e.to_string())
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(part);
    }
    done
}

/// Why a server could not be asked, for people.
pub fn offline(e: &ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(n) => {
            format!("the server answered with error {n}. Try again later.")
        }
        e => format!("the server cannot be reached. Is this computer online? ({e})"),
    }
}

fn get(parts: &[Part], data: &Path, mut on: impl FnMut(f32) -> bool) -> Result<(), String> {
    let missing: Vec<&Part> = parts.iter().filter(|p| p.found(data).is_none()).collect();
    let all: u64 = missing.iter().map(|p| p.bytes).sum();
    let mut before = 0;
    for p in missing {
        p.get(data, |n| on((before + n) as f32 / all as f32))?;
        before += p.bytes;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Answers every request with the same bytes. Returns its address and counts the requests.
    fn serve(body: &'static [u8]) -> (&'static str, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model", door.local_addr().unwrap());
        let asked = std::sync::Arc::<std::sync::atomic::AtomicUsize>::default();
        let count = asked.clone();
        std::thread::spawn(move || {
            for mut s in door.incoming().flatten() {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut head = vec![];
                while !head.ends_with(b"\r\n\r\n") {
                    let mut b = [0];
                    s.read_exact(&mut b).unwrap();
                    head.push(b[0]);
                }
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
                let _ = s.write_all(body);
            }
        });
        (url.leak(), asked)
    }

    #[test]
    fn a_model_of_lm_studio_is_found() {
        let home = std::env::temp_dir().join(format!("ct-lm-{}", std::process::id()));
        let write = |path: &str, bytes: &[u8]| {
            let p = home.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
            p
        };
        let find = || gemma(&seen(&lm_studio(&home)?), 5);
        assert_eq!(find(), None);
        write("models/maker/gemma/mmproj-gemma-4-E4B-it.gguf", b"pictures");
        write("models/maker/gemma/gemma-4-E4B-it-Q2.gguf", b"tiny");
        write("models/maker/other/gemma-3-4b-it.gguf", b"another");
        assert_eq!(find(), None);
        let own = write("models/maker/gemma/gemma-4-E4B-it-Q4_K_M.gguf", b"enough");
        // What was seen a moment ago still counts, and a moment later it is looked at again.
        let wait = || {
            (0..60).find_map(|_| {
                find().or_else(|| {
                    std::thread::sleep(Duration::from_millis(100));
                    None
                })
            })
        };
        assert_eq!(wait(), Some(own));
        // The models were moved to another folder.
        let moved = write("elsewhere/maker/gemma/gemma-4-e4b-it-q8_0.gguf", b"enough");
        let folder = serde_json::json!({ "downloadsFolder": home.join("elsewhere") });
        write("settings.json", folder.to_string().as_bytes());
        assert_eq!(find(), Some(moved));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_model_arrives_whole_or_not_at_all() {
        const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        let data = std::env::temp_dir().join(format!("ct-models-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let (url, asked) = serve(b"hello");
        let count = || asked.load(std::sync::atomic::Ordering::SeqCst);
        let part = |path, sha256| Part { path, url, bytes: 5, sha256 };
        let (good, bad) = (part("a.gguf", HELLO), part("b.gguf", "00"));
        let left = |n: usize| assert_eq!(std::fs::read_dir(data.join("models")).unwrap().count(), n);

        // The second file is damaged: the first one stays and is not fetched again.
        assert!(get(&[good, bad], &data, |_| true).unwrap_err().contains("damaged"));
        assert_eq!(count(), 2);
        left(1);
        let mut seen = vec![];
        let parts = [part("a.gguf", HELLO), part("c/d.gguf", HELLO)];
        get(&parts, &data, |d| {
            seen.push(d);
            true
        })
        .unwrap();
        assert_eq!((count(), seen.last()), (3, Some(&1.0)));
        assert!(parts.iter().all(|p| p.found(&data).is_some()));
        // Cancelled: nothing is left behind.
        assert!(get(&[part("e.gguf", HELLO)], &data, |_| false).is_err());
        left(2);
        std::fs::remove_dir_all(data).unwrap();
    }
}
