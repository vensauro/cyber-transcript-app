use ct_core::*;
use std::{fs, path::PathBuf, sync::Arc};

/// Every frame of the result as (source frame, volume).
fn play(t: &Timeline) -> Vec<(u64, f32)> {
    let mut out = vec![];
    t.each(0..t.len(), |c, r| out.extend(r.map(|f| (f, c.volume(f)))));
    out
}

#[test]
fn edits_do_what_a_plain_list_would() {
    // The same random edits on the clips and on a list of frames.
    let mut t = Timeline::new(vec![Clip::new(0, 200)]);
    let mut list: Vec<u64> = (0..200).collect();
    let (mut seed, mut board, mut board_list) = (7u64, vec![], vec![]);
    let mut rnd = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n.max(1)
    };
    for _ in 0..3000 {
        let n = t.len();
        let (a, b) = (rnd(n + 1), rnd(n + 1));
        let (a, b) = (a.min(b), a.max(b).min(a.min(b) + 30));
        let (ia, ib) = (a as usize, b as usize);
        match rnd(4) {
            0 if n > 40 => {
                t = t.remove(a..b);
                list.drain(ia..ib);
            }
            1 => {
                board = t.slice(a..b);
                board_list = list[ia..ib].to_vec();
            }
            2 if n < 900 => {
                t = t.replace(a..b, &board);
                list.splice(ia..ib, board_list.clone());
            }
            _ => t = t.split(a),
        }
        assert_eq!(play(&t).iter().map(|f| f.0).collect::<Vec<_>>(), list);
        assert_eq!(t.len() as usize, list.len());
    }
}

#[test]
fn fades_survive_cuts() {
    let t = Timeline::new(vec![Clip::new(0, 50), Clip::new(80, 130)]).fade_in(20..70);
    let whole = play(&t);
    assert_eq!((whole[19].1, whole[20].1, whole[45].1, whole[70].1), (1.0, 0.0, 0.5, 1.0));
    let cut = t.split(30).split(60).remove(40..44);
    let mut expect = whole.clone();
    expect.drain(40..44);
    assert_eq!(play(&cut), expect);
    let loud = t.amplify(0..10, 2.0).fade_out(90..100);
    assert_eq!((play(&loud)[5].1, play(&loud)[15].1, play(&loud)[95].1), (2.0, 1.0, 0.5));
}

#[test]
fn takes_source_ranges_out() {
    let t = Timeline::new(vec![Clip::new(10, 50), Clip::new(5, 30)]).without(&[0..12, 20..25, 48..60]);
    let left: Vec<u64> = (12..20).chain(25..48).chain(12..20).chain(25..30).collect();
    assert_eq!(play(&t).iter().map(|f| f.0).collect::<Vec<_>>(), left);
}

fn words() -> Vec<Word> {
    [("Olá,", 0, 10), ("tudo", 12, 20), ("bem?", 21, 30), ("Sim.", 200, 210)]
        .map(|(w, a, b)| Word { text: w.into(), start: a, end: b, ..Default::default() })
        .into()
}

#[test]
fn deleting_words_cuts_their_audio() {
    let w = words();
    let t = Timeline::new(vec![Clip::new(0, 300)]);
    let p = words::place(&t, &w);
    let cut = words::span(&p, 1..2, 100);
    assert_eq!(cut, 12..21);
    let t = t.remove(cut);
    let p = words::place(&t, &w);
    assert_eq!(words::text(&p, &w), "Olá, bem? Sim.");
    assert_eq!((p[1].start, p[1].end), (12, 21));
    assert_eq!(words::inside(&p, &(5..100)), 0..2);
    // the long pause after "bem?" stays
    assert_eq!(words::span(&p, 1..2, 100), 12..21);
    assert_eq!(words::paragraphs(&p, &w, 100), vec![0..2, 2..3]);
    // pasted twice, heard twice
    let twice = t.replace(0..0, &t.slice(0..12));
    assert_eq!(words::text(&words::place(&twice, &w), &w), "Olá, Olá, bem? Sim.");
}

#[test]
fn subtitles_follow_the_edit() {
    let w = words();
    let p = words::place(&Timeline::new(vec![Clip::new(0, 300)]).remove(100..190), &w);
    assert_eq!(
        words::srt(&p, &w, &[], 100),
        "1\n00:00:00,000 --> 00:00:00,300\nOlá, tudo bem?\n\n2\n00:00:01,100 --> 00:00:01,200\nSim.\n\n"
    );
    assert!(words::vtt(&p, &w, &[], 100).starts_with("WEBVTT\n\n00:00:00.000 --> 00:00:00.300\n"));
}

#[test]
fn fillers_depend_on_the_language() {
    assert!(words::is_filler("Um,", "en") && !words::is_filler("um", "pt") && words::is_filler("Hum...", "pt"));
}

#[test]
fn undo_and_redo() {
    let s = State { timeline: Arc::new(Timeline::new(vec![Clip::new(0, 100)])), words: Arc::new(words()) };
    let mut h = History::new(s.clone());
    assert!(!h.cut(Timeline::new(vec![Clip::new(0, 100)])) && !h.can_undo());
    assert!(h.cut(s.timeline.remove(0..50)));
    let after = h.now().clone();
    assert!(h.undo() && *h.now() == s && !h.undo());
    assert!(h.redo() && *h.now() == after && !h.redo());
    h.undo();
    h.rewrite(vec![]);
    assert!(!h.can_redo());
}

#[test]
fn library_round_trip() {
    let root = std::env::temp_dir().join(format!("ct-library-{}", std::process::id()));
    let (dir, old) = (root.join("library"), root.join("old"));
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("a.wav"), b"x").unwrap();
    fs::write(old.join("a.json"), r#"{"date":"d","source":"s","text":"Reunião de segunda"}"#).unwrap();
    let lib = Library { dir, old: old.clone() };
    let folder = lib.folder().unwrap();
    assert_ne!(folder, lib.folder().unwrap());
    let p = Project {
        version: 1,
        name: "Aula".into(),
        audio: "audio.wav".into(),
        origin: PathBuf::from("C:/x.mp3"),
        created: 5,
        rate: 100,
        frames: 300,
        lang: "pt".into(),
        transcribed: true,
        words: words(),
        clips: vec![Clip::new(0, 40)],
        ..Default::default()
    };
    Library::save(&folder, &p).unwrap();
    assert_eq!(Library::load(&folder).unwrap(), p);
    let all = lib.list();
    assert_eq!(all.len(), 2);
    let hit = |q: &str| all.iter().filter_map(|e| e.find(&library::fold(q))).collect::<Vec<_>>();
    assert_eq!(hit("REUNIAO"), ["Reunião de segunda"]);
    assert_eq!(hit("aula"), ["Olá, tudo bem?"]);
    assert!(hit("sim").is_empty());
    // only its own folders can be deleted
    assert!(lib.delete(&old).is_err() && lib.delete(&root).is_err());
    lib.delete(&folder).unwrap();
    assert!(old.join("a.wav").exists() && lib.list().len() == 1);
    // opened once, the old recording is not listed twice
    let folder = lib.folder().unwrap();
    Library::save(&folder, &Project { origin: old.join("a.wav"), ..p }).unwrap();
    assert_eq!(lib.list().len(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn corrections_keep_the_times() {
    let w = words();
    let same = words::correct(&w, 1..3, "todo bien?");
    assert_eq!((same[1].text.as_str(), same[1].start, same[2].end), ("todo", 12, 30));
    let more = words::correct(&w, 1..2, "tu do");
    assert_eq!(more.len(), 5);
    assert_eq!((more[1].start, more[2].end, more[2].text.as_str()), (12, 20, "do"));
    assert!(more.windows(2).all(|p| p[0].start <= p[1].start));
    assert_eq!(words::correct(&w, 0..1, " ").len(), 3);
}

/// Words of a tenth of a second, five in a second.
fn said(text: &str, at: u64, who: u8) -> Vec<Word> {
    let word = |(i, w): (usize, &str)| Word { text: w.into(), start: at + i as u64 * 20, end: at + i as u64 * 20 + 10, join: false, who };
    text.split_whitespace().enumerate().map(word).collect()
}

#[test]
fn people_who_talk_at_once_keep_their_sentences() {
    let a = said("Eu acho que a gente devia começar agora. Certo?", 0, 1);
    let b = said("Sim, pode ser.", 55, 2);
    let all = words::weave(&a, &b, 100);
    let t = Timeline::new(vec![Clip::new(0, 400)]);
    let p = words::place(&t, &all);
    let people = ["Me".to_string(), "Ana".into()];
    assert_eq!(words::txt(&p, &all, &people, 100), "Me: Eu acho que a gente devia começar agora.\n\nAna: Sim, pode ser.\n\nMe: Certo?\n");
    assert!(words::vtt(&p, &all, &people, 100).contains("<v Ana>Sim, pode ser."));
    // A cut in the middle keeps what is left of both.
    let p = words::place(&t.remove(0..100), &all);
    assert_eq!(words::text(&p, &all), "devia começar agora. ser. Certo?");
    assert_eq!(words::inside(&p, &(0..100)), 0..5);
}

#[test]
fn an_echo_goes_and_ones_own_words_stay() {
    let pc = said("Vamos voltar agora para os drones porque isso importa muito. O que você entende? Sim.", 100, 2);
    let mut mic = said("Vamos votar agora para drones porque isso importa muito.", 106, 1);
    mic.extend(said("Eu entendo que é difícil. Sim.", 320, 1));
    let left = words::without_echo(&mic, &pc, 100);
    assert_eq!(left.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "), "Eu entendo que é difícil. Sim.");
    // With headphones two people may say the same short thing at once.
    let mic = said("O que? Sim.", 300, 1);
    assert_eq!(words::without_echo(&mic, &pc, 100), mic);
}
