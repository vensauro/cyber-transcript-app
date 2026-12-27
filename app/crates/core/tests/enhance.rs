use ct_core::enhance::{Stand, apply, compare, find, is_named, lines, note, support, text};
use ct_core::{Change, Enhanced, Item, Notes, Word};

/// Words of a second each. One that begins with "+" is written without a space before it.
fn said(s: &str) -> Vec<Word> {
    let word = |(i, w): (usize, &str)| Word { text: w.trim_start_matches('+').into(), start: i as u64 * 100, end: i as u64 * 100 + 90, join: w.starts_with('+'), who: 1 };
    s.split(' ').enumerate().map(word).collect()
}

fn good(words: &[Word], new: &str) -> Vec<Change> {
    compare(words, new).into_iter().filter(|c| c.doubt().is_none()).collect()
}

#[test]
fn only_what_was_misheard_changes_and_times_stay() {
    let old = said("em armamento o corpo para um progético com cabe de fibra , ponto");
    let c = good(&old, "Em armamento, o corpo para um projétil com cabo de fibra , ponto");
    let all: Vec<_> = c.iter().map(|c| (text(&c.old), c.new.as_str(), c.small)).collect();
    assert_eq!(all, [("em".into(), "Em", true), ("armamento".into(), "armamento,", true), ("progético".into(), "projétil", false), ("cabe".into(), "cabo", false)]);
    let new = apply(&old, &c, false);
    assert_eq!(text(&new), "Em armamento, o corpo para um projétil com cabo de fibra , ponto");
    assert!(new.iter().zip(&old).all(|(a, b)| (a.start, a.end, a.who) == (b.start, b.end, b.who)));
    assert_eq!(apply(&new, &c, true), old);
}

#[test]
fn a_model_cannot_add_drop_or_turn_around_what_was_said() {
    let old = said("a gente não vai pagar 300 reais para o fornecedor amanhã cedo");
    for bad in [
        "a gente não vai pagar 300 reais para o fornecedor amanhã bem cedo", // added
        "a gente não vai pagar 300 reais para o fornecedor amanhã",          // dropped
        "a gente vai pagar 300 reais para o fornecedor amanhã cedo",         // turned around
        "a gente já vai pagar 300 reais para o fornecedor amanhã cedo",
        "a gente não vai pagar 3000 reais para o fornecedor amanhã cedo", // another number
        "a gente não vai pagar 300 reais para o cliente amanhã cedo",     // another word
        "",
        "Claro! Aqui está o texto corrigido:",
    ] {
        assert_eq!(good(&old, bad), [], "{bad}");
    }
    let en = said("we don't sign it");
    assert_eq!(good(&en, "we do sign it"), []);
    assert_eq!(good(&en, "we don’t sign it").len(), 1); // another apostrophe is no other word
}

#[test]
fn one_word_becomes_two_and_two_become_one() {
    let old = said("the wash dog and the guarda +-chuva is redy now");
    let c = good(&old, "the watchdog and the guarda-chuva is ready now");
    assert_eq!(c.len(), 2);
    let new = apply(&old, &c, false);
    assert_eq!(text(&new), "the watchdog and the guarda-chuva is ready now");
    assert_eq!((new[1].start, new[1].end), (100, 290)); // the time of both
    assert_eq!(apply(&new, &c, true), old);

    let old = said("falou abessa hoje");
    let c = good(&old, "falou à beça hoje");
    let new = apply(&old, &c, false);
    assert_eq!((new.len(), new[1].start, new[2].end), (4, 100, 190));
    assert!(new.windows(2).all(|w| w[0].end <= w[1].start));
    assert_eq!(apply(&new, &c, true), old);
}

#[test]
fn a_change_knows_where_it_stands() {
    let old = said("um progético e um progético no cabe");
    let c = good(&old, "um projétil e um projétil no cabo");
    let state = |w: &[Word]| find(w, &c).into_iter().map(|f| f.0).collect::<Vec<_>>();
    assert_eq!(state(&old), [Stand::Open; 3]);
    let mut new = apply(&old, &c[1..2], false);
    assert_eq!(state(&new), [Stand::Open, Stand::Taken, Stand::Open]);
    // Corrected by hand, and given to someone else.
    new[1].text = "míssil".into();
    new[4].who = 2;
    assert_eq!(state(&new), [Stand::Gone, Stand::Taken, Stand::Open]);
    let back = apply(&new, &c, true);
    assert_eq!((back[1].text.as_str(), back[4].text.as_str(), back[4].who), ("míssil", "progético", 2));
}

#[test]
fn looking_again_keeps_what_was_decided() {
    let dir = std::env::temp_dir().join(format!("ct-enhance-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(Enhanced::load(&dir).unwrap(), Enhanced::default());
    let old = said("progético cabe confultoria");
    let c = good(&old, "projétil cabo consultoria");
    // Next to each other they are one: they are told apart here.
    assert_eq!(c.len(), 1);
    let c: Vec<Change> = ["projétil", "cabo", "consultoria"].iter().zip(&old).map(|(n, o)| Change { old: vec![o.clone()], new: n.to_string(), ..Default::default() }).collect();
    let mut e = Enhanced { version: 1, changes: c.clone(), checked: true, ..Default::default() };
    e.changes[1].refused = true;
    e.save(&dir).unwrap();
    assert_eq!(Enhanced::load(&dir).unwrap(), e);
    e.again(&apply(&old, &c[..1], false));
    assert_eq!((e.changes.len(), e.checked), (3, false)); // stopped now, nothing is lost
    c.iter().for_each(|c| e.propose(c.clone()));
    assert_eq!(e.changes.len(), 3); // the refused one is not proposed anew
    e.again(&apply(&old, &c[..1], false));
    e.propose(Change { new: "consultorias".into(), ..c[2].clone() });
    assert_eq!(e.changes.iter().map(|c| c.new.as_str()).collect::<Vec<_>>(), ["projétil", "cabo", "consultorias"]);
    e.again(&apply(&old, &c[..1], false));
    e.finish();
    assert_eq!((e.changes.len(), e.checked), (2, true)); // what was not found again goes in the end
    std::fs::write(dir.join("enhance.json"), r#"{"version":2}"#).unwrap();
    assert!(Enhanced::load(&dir).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn notes_must_be_in_the_transcript() {
    let words = said("a migração levou 47 minutos. a conta subiu para 1.800 reais por mês. o Heitor entrega a limpeza até quinta. eu cortaria o congresso em Florianópolis porque a acessibilidade vem antes.");
    let parts: Vec<_> = words.split_inclusive(|w| w.text.ends_with('.')).map(<[Word]>::len).collect();
    let mut at = 0;
    let lines: Vec<_> = parts.into_iter().map(|n| { at += n; at - n..at }).collect();
    assert_eq!(support(&words, &lines, 2, "Heitor vai entregar a limpeza até quinta-feira", 0.4), Some(2));
    assert!(support(&words, &lines, 99, "A conta subiu para 1800 reais", 0.4).is_some()); // a wrong line is found again
    assert_eq!(support(&words, &lines, 1, "A conta subiu para 2.800 reais", 0.4), None);
    assert_eq!(support(&words, &lines, 0, "Contratar três engenheiros novos em Lisboa", 0.4), None);
    let people = vec!["Speaker 1".to_string()];
    assert!(is_named("Heitor", &people, &words) && is_named("Speaker 1", &people, &words));
    assert!(!is_named("Marcos", &people, &words) && !is_named("", &people, &words) && !is_named("limpeza", &people, &words));

    // A capital at the beginning of a sentence is not a name.
    let words = said("Agreed. We go. I will tell Nikhil. He knows.");
    assert!(is_named("Nikhil", &[], &words) && !is_named("We", &[], &words) && !is_named("I", &[], &words) && !is_named("He", &[], &words));

    let item = |t: &str, at| Item { text: t.into(), who: "Heitor".into(), at };
    let mut list = vec![];
    note(&mut list, item("entregar a limpeza dos registros até quinta", 1));
    note(&mut list, item("Entregar a limpeza dos registros até quinta-feira", 2));
    note(&mut list, item("ligar para a companhia", 3));
    assert_eq!(list.len(), 2);
    let n = Notes { actions: list, ..Default::default() };
    assert_eq!(n.markdown("Reunião", "pt", |f| format!("0:0{f}")), "# Reunião\n\n## Tarefas\n\n- **Heitor**: entregar a limpeza dos registros até quinta (0:01)\n- **Heitor**: ligar para a companhia (0:03)\n");
}

#[test]
fn lines_end_with_sentences_and_people() {
    let mut words = said("sim. a b c d e f g h i j k. l m n o");
    words[0].who = 2;
    let parts = lines(&words);
    assert_eq!(parts, [0..1, 1..16]);
    let long = said(&"palavra ".repeat(150).trim());
    assert_eq!(lines(&long).iter().map(|r| r.len()).collect::<Vec<_>>(), [60, 60, 30]);
}
