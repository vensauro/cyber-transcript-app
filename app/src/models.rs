//! Models that are too big for the executable. They are fetched only when the user asks.

use ct_speech::who::{BYTES, SHA256, URL};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

fn speakers_path(data: &Path) -> PathBuf {
    data.join("models").join("speakers").join("step_int8.onnx")
}

/// The model that tells speakers apart, when it is there.
pub fn speakers(data: &Path) -> Option<PathBuf> {
    let p = speakers_path(data);
    p.metadata().is_ok_and(|m| m.len() == BYTES).then_some(p)
}

/// Downloads it. The file appears only when it is complete and right. `on` gets the part done and
/// stops the work by answering no.
pub fn get_speakers(data: &Path, mut on: impl FnMut(f32) -> bool) -> Result<(), String> {
    let path = speakers_path(data);
    let part = path.with_extension("part");
    let done = (|| {
        std::fs::create_dir_all(path.parent().unwrap_or(data)).map_err(|e| e.to_string())?;
        let mut answer = ureq::get(URL).call().map_err(|e| e.to_string())?;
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
            if n > BYTES || !on(n as f32 / BYTES as f32) {
                return Err("the download was stopped".into());
            }
        }
        let sum: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if sum != SHA256 {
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

pub fn remove_speakers(data: &Path) -> std::io::Result<()> {
    std::fs::remove_file(speakers_path(data))
}

#[cfg(test)]
mod tests {
    /// Fetches 103 MB, so only on request: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn the_speaker_model_arrives_whole() {
        let dir = std::env::temp_dir().join(format!("ct-model-{}", std::process::id()));
        let mut last = 0.0;
        super::get_speakers(&dir, |d| {
            last = d;
            true
        })
        .unwrap();
        assert!(last == 1.0 && super::speakers(&dir).is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
