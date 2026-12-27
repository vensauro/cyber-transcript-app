use ct_audio::{Peak, Peaks, Wav};
use std::{fs, path::PathBuf};

fn header(tag: u16, ch: u16, rate: u32, bits: u16, data: &[u8], junk: bool) -> Vec<u8> {
    let mut v = b"RIFF\0\0\0\0WAVE".to_vec();
    if junk {
        v.extend(b"LIST\x03\0\0\0abc\0"); // odd size, padded
    }
    v.extend(b"fmt \x10\0\0\0");
    v.extend(tag.to_le_bytes());
    v.extend(ch.to_le_bytes());
    v.extend(rate.to_le_bytes());
    v.extend((rate * u32::from(ch * bits / 8)).to_le_bytes());
    v.extend((ch * bits / 8).to_le_bytes());
    v.extend(bits.to_le_bytes());
    v.extend(b"data");
    v.extend((data.len() as u32).to_le_bytes());
    v.extend(data);
    v
}

fn file(name: &str, bytes: &[u8]) -> PathBuf {
    let p = std::env::temp_dir().join(format!("ct-audio-{}-{name}.wav", std::process::id()));
    fs::write(&p, bytes).unwrap();
    p
}

fn open(name: &str, bytes: &[u8]) -> std::io::Result<Wav> {
    let p = file(name, bytes);
    let w = Wav::open(&p);
    #[cfg(not(windows))]
    fs::remove_file(p).unwrap();
    w
}

fn pcm(s: &[i16]) -> Vec<u8> {
    s.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Deterministic noise with a few spikes.
fn noise(n: usize) -> Vec<i16> {
    let mut x = 12345u32;
    (0..n)
        .map(|i| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            if i % 77_777 == 0 { 32_000 } else { (x >> 19) as i16 - 4096 }
        })
        .collect()
}

#[test]
fn reads_layouts() {
    let w = open("st", &header(1, 2, 48_000, 16, &pcm(&[16384, 0, -32768, -32768]), true)).unwrap();
    assert_eq!((w.frames(), w.channels(), w.rate()), (2, 2, 48_000));
    assert_eq!((w.mono(0), w.mono(1), w.mono(9)), (0.25, -1.0, 0.0));
    let f: Vec<u8> = [0.5f32, -0.5].iter().flat_map(|x| x.to_le_bytes()).collect();
    let w = open("f32", &header(3, 1, 16_000, 32, &f, false)).unwrap();
    assert_eq!((w.frames(), w.mono(1)), (2, -0.5));
}

#[test]
fn rejects_what_it_cannot_read() {
    assert!(open("x", b"hello").is_err());
    assert!(open("8", &header(1, 1, 48_000, 8, &[0; 6], false)).is_err());
    assert!(open("ch0", &header(1, 0, 48_000, 16, &[0; 4], false)).is_err());
}

#[test]
fn takes_what_is_there_when_cut_short() {
    let mut b = header(1, 1, 8_000, 16, &pcm(&[1; 100]), false);
    b.truncate(b.len() - 101); // half a sample missing too
    assert_eq!(open("cut", &b).unwrap().frames(), 49);
}

#[test]
fn query_covers_the_true_range_at_every_zoom() {
    let s = noise(1_000_003);
    let w = open("noise", &header(1, 1, 48_000, 16, &pcm(&s), false)).unwrap();
    let p = Peaks::build(&w);
    for len in [1, 7, 300, 511, 512, 5_000, 48_000, 400_000, 1_000_003] {
        for start in [0, 1, 255, 77_000, 500_001, 999_999] {
            let end = (start + len).min(s.len());
            let exact = |a: usize, b: usize| {
                s[a..b].iter().fold(Peak { min: 9.0, max: -9.0, power: 0.0 }, |p, &x| {
                    let x = f32::from(x) / 32768.0;
                    Peak { min: p.min.min(x), max: p.max.max(x), power: 0.0 }
                })
            };
            let got = p.query(&w, start..start + len);
            let want = exact(start, end);
            assert!(got.min <= want.min && got.max >= want.max, "lost a peak at {start}+{len}");
            // never reaches further than half the asked length
            let wide = exact(start.saturating_sub(len / 2), (end + len / 2 + 1).min(s.len()));
            assert!(got.min >= wide.min && got.max <= wide.max, "too wide at {start}+{len}");
        }
    }
    assert_eq!(p.query(&w, 2_000_000..3_000_000), Peak::SILENCE);
}

#[test]
fn empty_audio_is_silent() {
    let w = open("empty", &header(1, 1, 48_000, 16, &[], false)).unwrap();
    assert_eq!(Peaks::build(&w).query(&w, 0..100), Peak::SILENCE);
}

fn tone(hz: f64, rate: u32, n: usize) -> Vec<f32> {
    (0..n).map(|i| (0.5 * (std::f64::consts::TAU * hz * i as f64 / f64::from(rate)).sin()) as f32).collect()
}

#[test]
fn resampling_keeps_speech_and_drops_what_would_fold_back() {
    let got = ct_audio::resample(&tone(1000.0, 48_000, 48_000), 48_000, 24_000);
    assert_eq!(got.len(), 24_000);
    let worst = got.iter().zip(tone(1000.0, 24_000, 24_000)).skip(100).take(23_800);
    assert!(worst.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) < 0.005);
    let high = ct_audio::resample(&tone(18_000.0, 48_000, 48_000), 48_000, 24_000);
    assert!(high[100..23_900].iter().fold(0.0f32, |m, s| m.max(s.abs())) < 0.005);
}

#[test]
fn written_files_read_back() {
    let p = file("out", b"");
    ct_audio::write_wav(&p, &[0.5, -1.0, 3.0], 24_000).unwrap();
    let w = Wav::open(&p).unwrap();
    assert_eq!((w.frames(), w.rate(), w.channels()), (3, 24_000, 1));
    assert!((w.mono(0) - 0.5).abs() < 1e-4 && w.mono(2) > 0.999);
}

#[test]
fn loudness_is_right_at_every_zoom() {
    // half a second loud, half a second quiet, over and over
    let s: Vec<i16> = (0..960_000)
        .map(|i| {
            let a = if i / 24_000 % 2 == 0 { 16_384.0 } else { 1_638.4 };
            (a * (i as f64 * 0.05).sin()) as i16
        })
        .collect();
    let w = open("loud", &header(1, 2, 48_000, 16, &pcm(&s.iter().flat_map(|&x| [x, x]).collect::<Vec<_>>()), false)).unwrap();
    let p = Peaks::build(&w);
    let near = |r: std::ops::Range<usize>, want: f32| {
        let got = p.query(&w, r.clone()).rms();
        assert!((got - want).abs() < want * 0.08, "{got} instead of {want} in {r:?}");
    };
    near(1_000..1_400, 0.3536);
    near(4_096..20_480, 0.3536);
    near(28_672..45_056, 0.03536);
    near(0..960_000, 0.2513);
}

#[test]
fn reads_24_bits() {
    let data = [[0, 0, 0x40], [0, 0, 0xC0], [1, 0, 0]].concat();
    let w = open("24", &header(1, 1, 48_000, 24, &data, false)).unwrap();
    let mut x = vec![];
    w.each(0..9, |s| x.push(s));
    assert_eq!((w.frames(), x), (3, vec![0.5, -0.5, 1.0 / 8_388_608.0]));
}

#[test]
fn empty_channels_do_not_make_a_voice_quiet() {
    let p = file("eight", &header(1, 8, 48_000, 16, &pcm(&[13_107, 6_554, 0, 0, 0, 0, 0, 0].repeat(48_000)), false));
    let x = ct_audio::voice(&p, 24_000).unwrap();
    assert!(x.len() == 24_000 && (x[12_000] - 0.3).abs() < 0.01, "{}", x[12_000]);
    fs::remove_file(p).unwrap();
}
