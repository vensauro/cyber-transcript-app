use ct_audio::*;
use ct_core::{Clip, Timeline};
use std::{path::PathBuf, sync::Arc};

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ct-mix-{}-{name}", std::process::id()))
}

fn mix(name: &str, x: &[f32], rate: u32, clips: Vec<Clip>) -> Mix {
    let p = temp(name);
    write_wav(&p, x, rate).unwrap();
    Mix { wav: Arc::new(Wav::open(p).unwrap()), timeline: Arc::new(Timeline::new(clips)), tracks: false }
}

fn tone(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.5 * (i as f32 * 0.03).sin()).collect()
}

#[test]
fn a_cut_does_not_click() {
    let x = vec![0.8; 9_600];
    let m = mix("dc", &x, 48_000, vec![Clip::new(0, 2_000), Clip::new(5_000, 9_000)]);
    let mut out = vec![9.0; 7_000];
    m.read(0, &mut out);
    assert!((out[1_000] - 0.8).abs() < 1e-3 && out[2_000].abs() < 0.01 && out[6_500] == 0.0);
    assert!(out[..5_900].windows(2).all(|w| (w[0] - w[1]).abs() < 0.01));
    // read in small pieces, it is the same
    let mut again = vec![];
    for at in (0..7_000).step_by(70) {
        let mut b = [0.0; 70];
        m.read(at, &mut b);
        again.extend(b);
    }
    assert_eq!(out, again);
}

#[test]
fn draws_what_it_plays() {
    let x = tone(200_000);
    let mut half = Clip::new(50_000, 90_000);
    half.gain = 0.5;
    let m = mix("draw", &x, 48_000, vec![Clip::new(0, 30_000), half, Clip::new(100_000, 180_000)]);
    let peaks = Peaks::build(&m.wav);
    for r in [0..150_000, 29_000..31_000, 35_000..60_000, 10..200] {
        let mut out = vec![0.0; (r.end - r.start) as usize];
        m.read(r.start, &mut out);
        let p = m.peak(&peaks, r.clone());
        let max = out.iter().fold(0f32, |m, s| m.max(*s));
        let rms = (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32).sqrt();
        assert!((p.max - max).abs() < 0.03, "{r:?}: {} {max}", p.max);
        assert!((p.rms() - rms).abs() < 0.03, "{r:?}: {} {rms}", p.rms());
    }
}

#[test]
fn exports_wav_and_mp3_that_open_again() {
    let m = mix("src", &tone(96_000), 48_000, vec![Clip::new(0, 24_000), Clip::new(48_000, 96_000)]);
    let (wav, mp3, back) = (temp("o.wav"), temp("o.mp3"), temp("back.wav"));
    m.export(12_000..60_000, &wav, |_| true).unwrap();
    assert_eq!(Wav::open(&wav).unwrap().frames(), 48_000);
    assert_eq!(import(&wav, &back, &[], |_| true).unwrap(), Imported::AsItIs);
    m.export(0..72_000, &mp3, |_| true).unwrap();
    assert_eq!(import(&mp3, &back, &[], |_| true).unwrap(), Imported::Written);
    let w = Wav::open(&back).unwrap();
    assert!((w.seconds() - 1.5).abs() < 0.08, "{}", w.seconds());
    let p = Peaks::build(&w).query(&w, 20_000..60_000);
    assert!((p.rms() - 0.3536).abs() < 0.02, "{}", p.rms());
    // a stopped export leaves nothing behind
    let gone = temp("gone.wav");
    assert!(m.export(0..72_000, &gone, |_| false).is_err());
    assert!(!gone.exists() && !gone.with_extension("part").exists());
    assert!(import(&PathBuf::from(file!()), &gone, &[], |_| true).is_err());
}

#[test]
fn finds_pauses_but_not_short_gaps() {
    let mut x: Vec<f32> = tone(48_000 * 10);
    for (i, s) in x.iter_mut().enumerate() {
        let t = i as f32 / 48_000.0;
        if (2.0..4.0).contains(&t) || (6.0..6.3).contains(&t) {
            *s *= 0.001;
        }
    }
    let m = mix("quiet", &x, 48_000, vec![]);
    let got = silences(&m.wav, &Peaks::build(&m.wav), 0.6, 0.3);
    assert_eq!(got.len(), 1);
    let at = |f: u64| f as f64 / 48_000.0;
    assert!((at(got[0].start) - 2.15).abs() < 0.05 && (at(got[0].end) - 3.85).abs() < 0.05, "{got:?}");
}

#[test]
fn a_file_converts_the_same_in_pieces() {
    let x = tone(100_000);
    let m = mix("rate", &x, 44_100, vec![]);
    let r = Resampler::new(44_100, 16_000);
    let whole = resample(&x, 44_100, 16_000);
    let mut pieces = vec![];
    for at in (0..40_000).step_by(5_000) {
        pieces.extend(r.file(&m.wav, None, at..at + 5_000));
    }
    assert_eq!(whole.len(), pieces.len());
    assert!(whole.iter().zip(&pieces).all(|(a, b)| (a - b).abs() < 1e-3));
}

#[test]
fn both_people_are_heard_in_both_ears() {
    let x: Vec<f32> = (0..2000).map(|i| if i % 2 == 0 { 0.25 } else { -0.5 }).collect();
    let p = std::env::temp_dir().join(format!("ct-mix-{}-two.wav", std::process::id()));
    let mut w = WavWriter::create(&p, 48_000, 2).unwrap();
    w.write(&x).unwrap();
    w.finish().unwrap();
    let m = Mix { wav: Arc::new(Wav::open(p).unwrap()), timeline: Arc::new(Timeline::new(vec![Clip::new(0, 1000)])), tracks: true };
    let mut out = [0.0; 100];
    m.read(950, &mut out);
    assert!(m.channels() == 1 && (out[10] + 0.25).abs() < 1e-3 && out[60] == 0.0);
}
