use ct_core::dub::{BRISK, Room, budget, fit, natural, pace, sample, split, weight};
use ct_core::{Dub, Made, Word};

/// Words with a start and an end in tenths of a second, at 1000 frames a second.
fn said(who: u8, words: &[(&str, u64, u64)]) -> Vec<Word> {
    words.iter().map(|(t, a, b)| Word { text: (*t).into(), start: a * 100, end: b * 100, who, ..Default::default() }).collect()
}

#[test]
fn lines_are_sentences_that_can_be_spoken() {
    let mut w = said(1, &[("Good", 0, 3), ("morning.", 3, 8), ("Today", 10, 14), ("we", 14, 16), ("talk", 16, 20), ("about", 20, 24), ("bees.", 24, 30)]);
    w.extend(said(2, &[("Yes.", 31, 34), ("They", 60, 63), ("fly", 63, 70), ("far", 90, 95), ("away.", 95, 99)]));
    let lines = split(&w, 1000);
    let got: Vec<_> = lines.iter().map(|l| (l.who, l.from, l.to, l.text.as_str())).collect();
    // The short greeting goes with what follows. The other person and a long pause begin new lines.
    assert_eq!(got, [(1, 0, 3000, "Good morning. Today we talk about bees."), (2, 3100, 3400, "Yes."), (2, 6000, 7000, "They fly"), (2, 9000, 9900, "far away.")]);
    assert!(split(&[], 1000).is_empty());
}

#[test]
fn speech_without_full_stops_is_still_cut() {
    let w: Vec<Word> = (0..200).map(|i| Word { text: "la".into(), start: i * 300, end: i * 300 + 300, ..Default::default() }).collect();
    let lines = split(&w, 1000);
    assert!(lines.len() >= 4 && lines.iter().all(|l| l.to - l.from <= 14_600), "{lines:?}");
    assert_eq!(lines.iter().map(|l| l.text.split(' ').count()).sum::<usize>(), 200);
}

#[test]
fn a_line_uses_the_pause_after_it_before_it_hurries() {
    let room = Room { slot: 2.0, most: 3.0 };
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert_eq!(fit(2.0, room), (2.0, 1.0));
    assert!(fit(1.0, room).0 < 1.2); // short: a pause, not a drawl
    assert_eq!(fit(2.2, room).0, 2.0); // a little faster is not heard
    assert!(near(fit(3.0, room).1, BRISK) && fit(3.0, room).0 < 3.0);
    assert_eq!(fit(3.6, room).0, 3.0);
    assert!(fit(9.0, room).0 > 3.0); // past any sense: it runs over instead
}

#[test]
fn room_ends_where_someone_speaks() {
    let mut w = said(1, &[("One.", 0, 20), ("Two.", 25, 45)]);
    w.extend(said(2, &[("Three.", 40, 60)]));
    let d = Dub { lines: split(&w, 1000), ..Default::default() };
    assert_eq!(d.lines.len(), 3);
    let near = |r: Room, slot: f64, most: f64| assert!((r.slot - slot).abs() < 1e-6 && (r.most - most).abs() < 1e-6, "{r:?}");
    near(d.room(0, 1000, 9000), 2.0, 2.42);
    near(d.room(1, 1000, 9000), 2.0, 2.0); // they talked at once
    near(d.room(2, 1000, 9000), 2.0, 3.0);
    near(d.room(2, 1000, 6500), 2.0, 2.5); // the recording ends
}

#[test]
fn a_correction_changes_only_its_line() {
    let words = |b: &str| said(1, &[("One", 0, 10), ("thing.", 10, 20), (b, 30, 40), ("thing.", 40, 50)]);
    let mut d = Dub { to: "pt".into(), lines: split(&words("Other"), 1000), ..Default::default() };
    for l in &mut d.lines {
        l.said = format!("[{}]", l.text);
        l.made = Some(Made { file: format!("{}.wav", l.id), said: l.said.clone(), ..Default::default() });
    }
    assert!(d.fresh(&d.lines[1]));
    d.renew(&words("Another"), 1000);
    assert_eq!((d.lines[0].said.as_str(), d.lines[1].said.as_str()), ("[One thing.]", ""));
    assert!(d.fresh(&d.lines[0]) && d.lines[1].made.is_none() && d.lines[1].id == 2);
    d.cast(1, Some("Ana".into()));
    assert!(!d.fresh(&d.lines[0]));
    d.cast(1, None);
    assert!(d.fresh(&d.lines[0]));

    let dir = std::env::temp_dir().join(format!("ct-dub-{}", std::process::id()));
    assert_eq!(Dub::load(&dir, "pt").unwrap(), None);
    d.save(&dir).unwrap();
    assert_eq!(Dub::load(&dir, "pt").unwrap(), Some(d.clone()));
    assert_eq!(Dub::latest(&dir).as_deref(), Some("pt"));
    d.lines[0].made.as_mut().unwrap().file = "../x.wav".into();
    d.save(&dir).unwrap();
    assert!(Dub::load(&dir, "pt").is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_voice_comes_from_where_one_person_speaks_alone() {
    let mut w = said(1, &[("Short.", 0, 15), ("Long.", 30, 90), ("Both.", 120, 200)]);
    w.extend(said(2, &[("Over.", 150, 190)]));
    w.extend(said(1, &[("More.", 300, 340)]));
    let lines = split(&w, 1000);
    let texts: Vec<_> = sample(&lines, 1, 1000).into_iter().map(|i| lines[i].text.as_str()).collect();
    assert_eq!(texts, ["Long.", "More."]);
    assert!(sample(&lines, 2, 1000).is_empty());
    // Slow words stay within a natural pace, and a text of the budget fits.
    assert_eq!(pace(&lines, 1, 1000), 12.0);
    let room = Room { slot: 3.0, most: 3.5 };
    let text = "abelha ".repeat(budget(room, 14.0) / 7);
    assert!(fit(natural(&text, 14.0), room).1 <= BRISK + 1e-9);
    assert!(weight("um 2") > 5.0 && weight("Olá, você!") < 9.0);
}
