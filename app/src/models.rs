//! Models that are too big for the executable. They are fetched only when the user asks.

use ct_speech::who;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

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
    fn parts(self) -> &'static [Part] {
        match self {
            Model::Speakers => &SPEAKERS,
            Model::Voices => &VOICES,
            Model::Writer => &WRITER,
        }
    }

    /// Its files, when all of them are there.
    pub fn files(self, data: &Path) -> Option<Vec<PathBuf>> {
        self.parts().iter().map(|p| p.found(data)).collect::<Option<_>>().or_else(|| Some(vec![self.borrowed()?]))
    }

    /// The same model as another app on this computer keeps it. It is only read, never changed or removed.
    fn borrowed(self) -> Option<PathBuf> {
        let home = std::env::home_dir()?.join(".lmstudio");
        (self == Model::Writer).then(|| lm_studio(&home, 3_500_000_000))?
    }

    /// Whether it works from another app's file.
    pub fn is_borrowed(self, data: &Path) -> bool {
        self.parts().iter().any(|p| p.found(data).is_none()) && self.borrowed().is_some()
    }

    /// Bytes still to download.
    pub fn missing(self, data: &Path) -> u64 {
        if self.borrowed().is_some() {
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

/// Gemma 4 E4B among the models of LM Studio, which keeps them as maker/model/file.
/// A file under `least` bytes is still on its way, or squeezed too hard to translate well.
fn lm_studio(home: &Path, least: u64) -> Option<PathBuf> {
    let settings = std::fs::read(home.join("settings.json")).ok();
    let settings: Option<serde_json::Value> = settings.and_then(|s| serde_json::from_slice(&s).ok());
    let folder = settings.as_ref().and_then(|s| s["downloadsFolder"].as_str()).map_or_else(|| home.join("models"), PathBuf::from);
    let inside = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path());
    let fits = |p: &PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        name.starts_with("gemma-4-e4b-it") && name.ends_with(".gguf") && p.metadata().is_ok_and(|m| m.len() >= least)
    };
    inside(folder).flat_map(inside).flat_map(inside).filter(fits).min()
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
    fn get(&self, data: &Path, mut on: impl FnMut(u64) -> bool) -> Result<(), String> {
        let path = data.join("models").join(self.path);
        let part = path.with_extension("part");
        let done = (|| {
            std::fs::create_dir_all(path.parent().unwrap_or(data)).map_err(|e| e.to_string())?;
            let mut answer = ureq::get(self.url).call().map_err(|e| e.to_string())?;
            let mut from = answer.body_mut().as_reader();
            let mut to = std::fs::File::create(&part).map_err(|e| e.to_string())?;
            let (mut sum, mut buf, mut n) = (Sha256::new(), vec![0; 1 << 16], 0);
            loop {
                let got = from.read(&mut buf).map_err(|e| e.to_string())?;
                if got == 0 {
                    break;
                }
                sum.update(&buf[..got]);
                to.write_all(&buf[..got]).map_err(|e| e.to_string())?;
                n += got as u64;
                if n > self.bytes || !on(n) {
                    return Err("the download was stopped".into());
                }
            }
            let sum: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if sum != self.sha256 {
                return Err("the download is damaged. Try again.".into());
            }
            to.sync_all().map_err(|e| e.to_string())?;
            drop(to);
            std::fs::rename(&part, &path).map_err(|e| e.to_string())
        })();
        if done.is_err() {
            let _ = std::fs::remove_file(part);
        }
        done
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
        assert_eq!(lm_studio(&home, 5), None);
        write("models/maker/gemma/mmproj-gemma-4-E4B-it.gguf", b"pictures");
        write("models/maker/gemma/gemma-4-E4B-it-Q2.gguf", b"tiny");
        write("models/maker/other/gemma-3-4b-it.gguf", b"another");
        assert_eq!(lm_studio(&home, 5), None);
        let own = write("models/maker/gemma/gemma-4-E4B-it-Q4_K_M.gguf", b"enough");
        assert_eq!(lm_studio(&home, 5), Some(own));
        // The models were moved to another folder.
        let moved = write("elsewhere/maker/gemma/gemma-4-e4b-it-q8_0.gguf", b"enough");
        let folder = serde_json::json!({ "downloadsFolder": home.join("elsewhere") });
        write("settings.json", folder.to_string().as_bytes());
        assert_eq!(lm_studio(&home, 5), Some(moved));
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
