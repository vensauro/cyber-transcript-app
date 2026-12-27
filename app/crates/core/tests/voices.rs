use ct_core::*;
use std::path::PathBuf;
use std::{fs, io};

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ct-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn voices_are_kept_as_the_bot_keeps_them() {
    let v = Voices { dir: folder("voices") };
    assert!(v.list().is_empty());
    let sound = |s: &'static [u8]| move |p: &std::path::Path| fs::write(p, s);
    assert_eq!(v.add("Dr. Ana", " Olá, tudo bem? \n", sound(b"ana")).unwrap(), "Dr. Ana");
    assert_eq!(fs::read(v.dir.join("Dr. Ana.wav")).unwrap(), b"ana");
    assert_eq!(fs::read_to_string(v.dir.join("Dr. Ana.txt")).unwrap(), "Olá, tudo bem?");

    // A name is never taken twice, whatever its capitals, and never lost.
    assert!(v.add("dr. ana", "x", sound(b"other")).is_err());
    assert!(v.add(" ?* ", "x", sound(b"other")).is_err());
    assert_eq!(v.add("Bia", "Oi.", sound(b"bia")).unwrap(), "Bia");
    assert!(v.rename("Bia", "DR. ANA").is_err());
    assert_eq!(v.rename("Bia", "bia").unwrap(), "bia");
    assert_eq!(v.rename("bia", "Zé/Bia").unwrap(), "Zé Bia");
    assert_eq!(fs::read(v.sound("Zé Bia")).unwrap(), b"bia");

    // What fails leaves nothing behind.
    assert!(v.add("Caio", "x", |p| fs::write(p, "half").and(Err(io::Error::other("full")))).is_err());
    assert_eq!(fs::read_dir(&v.dir).unwrap().count(), 4);

    // The bot's files are voices too; a sound without its text is not.
    fs::write(v.dir.join("lobo.wav"), "w").unwrap();
    assert_eq!(v.list().len(), 2);
    fs::write(v.dir.join("lobo.txt"), "Uivo.\r\n").unwrap();
    let names: Vec<_> = v.list().into_iter().map(|v| (v.name, v.text)).collect();
    let is = |n: &str, t: &str| (n.to_string(), t.to_string());
    assert_eq!(names, [is("Dr. Ana", "Olá, tudo bem?"), is("lobo", "Uivo."), is("Zé Bia", "Oi.")]);
    v.delete("lobo").unwrap();
    assert_eq!(fs::read_dir(&v.dir).unwrap().count(), 4);
    fs::remove_dir_all(v.dir).unwrap();
}

#[test]
fn names_fit_both_systems() {
    let clean = voices::clean;
    assert_eq!(clean("  a:b\\c\n d.. "), "a b c d");
    assert_eq!(clean("../../x"), "x");
    assert_eq!(clean("con"), "Voice con");
    assert_eq!(clean("COM1.x"), "Voice COM1.x");
    assert_eq!(clean("Conrado"), "Conrado");
    assert_eq!(clean(&"é".repeat(99)).chars().count(), 60);
    assert_eq!(clean(" . "), "");
}

#[test]
fn speech_is_kept_newest_first() {
    let t = Takes { dir: folder("takes") };
    let take = |text: &str| Take { voice: "Ana".into(), text: text.into(), seconds: 1.5, ..Default::default() };
    let a = t.add(take("um"), |p| fs::write(p, "1")).unwrap();
    let b = t.add(take("dois"), |p| fs::write(p, "2")).unwrap();
    assert!(t.add(take("três"), |_| Err(io::Error::other("full"))).is_err());
    assert_eq!(t.list(), [b.clone(), a.clone()]);
    t.delete(b.id).unwrap();
    assert_eq!(t.list(), [a]);
    fs::remove_dir_all(t.dir).unwrap();
}

#[test]
fn a_sample_has_no_half_words() {
    // Words of 0.4 s with 0.1 s between them, at 1000 frames a second.
    let placed: Vec<Placed> = (0..10).map(|i| Placed { word: i, start: i as u64 * 500, end: i as u64 * 500 + 400 }).collect();
    let whole = |r| words::whole(&placed, &r, 1000);
    // Both edges are inside words 1 and 6.
    assert_eq!(whole(600..3300), (2..6, 900..3000));
    // Edges on the words, give or take what a hand misses.
    assert_eq!(whole(1000..2400), (2..5, 1000..2400));
    assert_eq!(whole(1030..2370), (2..5, 1000..2400));
    // Quiet around them stays, but not much of it.
    assert_eq!(words::whole(&placed[4..5], &(0..9000), 1000), (0..1, 1850..2550));
    assert_eq!(whole(9_000..9_900), (0..0, 9_000..9_900));
}
