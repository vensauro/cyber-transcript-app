//! Files that only ffmpeg opens. Without ffmpeg on the computer these tests say so and pass.

use ct_audio::ffmpeg::{Ffmpeg, find};
use ct_audio::video::{Picture, picture, with_sound};
use ct_audio::*;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Place {
    dir: PathBuf,
    ffmpeg: Ffmpeg,
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A folder with a silent video, and a sound of 4 s with a click at 1 s and a tone on the left from 2 s on.
fn place(name: &str) -> Option<Place> {
    let Some(ffmpeg) = find(&[], None) else {
        eprintln!("SKIPPED: there is no ffmpeg on this computer");
        return None;
    };
    let dir = std::env::temp_dir().join(format!("ct-ff-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tone = |i: usize, hz: f32| 0.5 * (i as f32 * hz * std::f32::consts::TAU / 48_000.0).sin();
    let x = (0..192_000).flat_map(|i| match i {
        48_000..48_960 => [0.8 * tone(i, 1000.0) * 2.0; 2],
        96_000.. => [tone(i, 440.0), 0.0],
        _ => [0.0; 2],
    });
    let mut w = WavWriter::create(dir.join("a.wav"), 48_000, 2).unwrap();
    w.write(&x.collect::<Vec<_>>()).unwrap();
    w.finish().unwrap();
    let p = Place { dir, ffmpeg };
    assert!(p.run(&["-f", "lavfi", "-i", "color=black:s=160x90:r=25:d=4", "-c:v", "mpeg4", "v.mp4"]));
    Some(p)
}

impl Place {
    fn run(&self, args: &[&str]) -> bool {
        Command::new(&self.ffmpeg.path).current_dir(&self.dir).args(["-loglevel", "error", "-nostdin", "-y"]).args(args).status().unwrap().success()
    }

    /// A video of the silent one and the sound. Not every ffmpeg can write every kind.
    fn video(&self, name: &str, before: &[&str], how: &[&str]) -> Option<PathBuf> {
        let name = format!("./{name}");
        if self.run(&[&["-i", "v.mp4"], before, &["-i", "a.wav", "-map", "0:v", "-map", "1:a"], how, &[name.as_str()]].concat()) {
            return Some(self.dir.join(name));
        }
        eprintln!("SKIPPED: this ffmpeg cannot write {name}");
        None
    }

    fn click(&self, wav: &Path) -> f64 {
        let w = Wav::open(wav).unwrap();
        (0..w.frames()).find(|i| w.mono(*i).abs() > 0.2).expect("a click") as f64 / f64::from(w.rate())
    }
}

#[test]
fn other_kinds_keep_their_rate_their_channels_and_their_time() {
    let Some(p) = place("kinds") else { return };
    let kinds: [(&str, &[&str]); 9] = [
        ("a.avi", &["-c:v", "mpeg4", "-c:a", "ac3"]),
        ("b.wmv", &["-c:v", "wmv2", "-c:a", "wmav2"]),
        ("c.flv", &["-c:v", "flv1", "-c:a", "aac"]),
        ("d.mpg", &["-c:v", "mpeg2video", "-c:a", "mp2"]),
        ("e.ts", &["-c:v", "mpeg2video", "-c:a", "aac"]),
        ("f.mkv", &["-c:v", "copy", "-c:a", "ac3"]),
        ("g.mp4", &["-c:v", "copy", "-c:a", "ac3"]),
        // Names that look like something else.
        ("-y olá, “vídeo” 100% %d.avi", &["-c:v", "mpeg4", "-c:a", "mp2"]),
        ("ação & 'fim'.mkv", &["-c:v", "copy", "-c:a", "ac3"]),
    ];
    for (name, how) in kinds {
        let Some(file) = p.video(name, &[], how) else { continue };
        let out = p.dir.join("out.wav");
        assert_eq!(import(&file, &out, &[], |_| true).unwrap(), Imported::InTime, "{name}");
        let w = Wav::open(&out).unwrap();
        assert_eq!((w.rate(), w.channels()), (48_000, 2), "{name}");
        assert!((w.seconds() - 4.0).abs() < 0.08, "{name}: {} s", w.seconds());
        // AAC may be written 21 ms late and WMA 43 ms, and every player hears them so.
        let late = if name == "b.wmv" { 0.043 } else { 0.0 };
        assert!((p.click(&out) - 1.0 - late).abs() < 0.025, "{name}: {}", p.click(&out));
    }
}

#[test]
fn a_dub_of_sound_from_ffmpeg_goes_back_in_time() {
    let Some(p) = place("dub") else { return };
    // The clock of the last one begins after two hours.
    assert!(p.run(&["-i", "v.mp4", "-itsoffset", "0.7", "-i", "a.wav", "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "ac3", "-output_ts_offset", "7200", "hours.mkv"]));
    let hours = p.dir.join("hours.mkv");
    let (wav, out) = (p.dir.join("hours.wav"), p.dir.join("hours-new.mkv"));
    import(&hours, &wav, &[], |_| true).unwrap();
    assert!((p.click(&wav) - 1.7).abs() < 0.012, "{}", p.click(&wav));
    with_sound(&hours, &Wav::open(&wav).unwrap(), true, "por", &out, |_| true).unwrap();
    assert!(p.run(&["-i", "hours-new.mkv", "-vn", "-af", "aresample=async=1:first_pts=0", "back.wav"]));
    assert!((p.click(&p.dir.join("back.wav")) - 1.7).abs() < 0.03, "{}", p.click(&p.dir.join("back.wav")));

    for (from, to) in [("late.mkv", "new.mkv"), ("late.mp4", "new.mp4")] {
        // The sound begins 0.7 s after the picture.
        let Some(file) = p.video(from, &["-itsoffset", "0.7"], &["-c:v", "copy", "-c:a", "ac3"]) else { continue };
        let (wav, out, back) = (p.dir.join("sound.wav"), p.dir.join(to), p.dir.join("back.wav"));
        assert_eq!(import(&file, &wav, &[], |_| true).unwrap(), Imported::InTime);
        assert!((p.click(&wav) - 1.7).abs() < 0.012, "{from}: {}", p.click(&wav));
        assert_eq!(picture(&file), Picture::Copied);
        with_sound(&file, &Wav::open(&wav).unwrap(), true, "por", &out, |_| true).unwrap();
        assert!(p.run(&["-copyts", "-i", to, "-vn", "-af", "aresample=async=1:first_pts=0", "back.wav"]));
        assert!((p.click(&back) - 1.7).abs() < 0.012, "{to}: {}", p.click(&back));
    }
}

#[test]
fn what_has_no_sound_or_is_a_list_of_addresses_is_refused() {
    let Some(p) = place("refused") else { return };
    let out = p.dir.join("out.wav");
    assert!(p.run(&["-i", "v.mp4", "-c", "copy", "silent.avi"]));
    for name in ["v.mp4", "silent.avi"] {
        let e = import(&p.dir.join(name), &out, &[], |_| true).unwrap_err();
        assert_eq!(e.to_string(), "the file has no sound", "{name}");
    }
    // Playlists that call themselves videos. They could make ffmpeg open other files, or the network.
    let sound = p.dir.join("a.wav").display().to_string().replace('\\', "/");
    std::fs::write(p.dir.join("hls.avi"), format!("#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\n{sound}\n#EXT-X-ENDLIST\n")).unwrap();
    std::fs::write(p.dir.join("concat.avi"), format!("ffconcat version 1.0\nfile '{sound}'\n")).unwrap();
    for name in ["hls.avi", "concat.avi"] {
        let e = import(&p.dir.join(name), &out, &[], |_| true).unwrap_err();
        assert!(e.to_string().starts_with("neither"), "{name}: {e}");
    }
    assert!(!out.exists() && !out.with_extension("part").exists());
}

#[test]
fn holes_are_filled_and_sound_without_times_is_kept_whole() {
    let Some(p) = place("times") else { return };
    let out = p.dir.join("out.wav");
    // From 2 s on, the sound comes 1.5 s later.
    let hole = "asetpts=PTS+if(gte(T\\,2)\\,1.5/TB\\,0)";
    assert!(p.run(&["-i", "a.wav", "-af", hole, "-c:a", "ac3", "hole.mka"]));
    import(&p.dir.join("hole.mka"), &out, &[], |_| true).unwrap();
    let w = Wav::open(&out).unwrap();
    assert!((w.seconds() - 5.5).abs() < 0.08, "{}", w.seconds());
    let tone = (105_000..w.frames()).find(|i| w.mono(*i).abs() > 0.1).unwrap() as f64 / 48_000.0;
    assert!((3.49..3.6).contains(&tone), "{tone}"); // the hole begins with a block of 85 ms
    drop(w);
    // RealAudio, as ffmpeg writes it, says that all of it is heard at 0 s.
    if p.run(&["-i", "a.wav", "-ar", "8000", "-ac", "1", "-c:a", "real_144", "old.rm"]) {
        import(&p.dir.join("old.rm"), &out, &[], |_| true).unwrap();
        assert!((Wav::open(&out).unwrap().seconds() - 4.0).abs() < 0.08, "{}", Wav::open(&out).unwrap().seconds());
    }
}

#[test]
fn stopping_ends_ffmpeg_and_leaves_nothing() {
    let Some(p) = place("stop") else { return };
    // Much longer than what is taken before it is stopped.
    assert!(p.run(&["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo:d=900", "-c:a", "ac3", "-b:a", "96k", "long.avi"]));
    let (out, asked) = (p.dir.join("out.wav"), Cell::new(0));
    let began = std::time::Instant::now();
    let done = import(&p.dir.join("long.avi"), &out, &[], |s| {
        asked.set(asked.get() + 1);
        s < 20.0
    });
    assert_eq!(done.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
    assert!(asked.get() > 1 && began.elapsed().as_secs() < 5);
    assert!(!out.exists() && !out.with_extension("part").exists());
    // Windows would refuse this while ffmpeg still had it open.
    std::fs::remove_file(p.dir.join("long.avi")).unwrap();
}

#[test]
fn of_several_sounds_the_main_one_is_taken() {
    let Some(p) = place("several") else { return };
    for codec in ["aac", "ac3"] {
        let name = format!("two-{codec}.mkv");
        let made = p.run(&["-i", "v.mp4", "-f", "lavfi", "-i", "sine=300:d=4:r=44100", "-i", "a.wav", "-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "copy", "-c:a", codec, "-disposition:a:0", "0", "-disposition:a:1", "default", &name]);
        assert!(made);
        let out = p.dir.join("out.wav");
        import(&p.dir.join(&name), &out, &[], |_| true).unwrap();
        assert_eq!((Wav::open(&out).unwrap().rate(), video::sounds(&p.dir.join(&name))), (48_000, Some(2)), "{name}");
        assert!((p.click(&out) - 1.0).abs() < 0.03);
    }
}
