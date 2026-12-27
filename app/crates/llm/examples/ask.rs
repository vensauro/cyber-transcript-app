//! Times the model: ask <model.gguf> <question>…
use std::time::Instant;
fn main() {
    let mut a = std::env::args().skip(1);
    let t = Instant::now();
    let mut w = ct_llm::Writer::load(std::path::Path::new(&a.next().unwrap()), || true).unwrap().unwrap();
    println!("load {:.2} s", t.elapsed().as_secs_f32());
    for q in a {
        let (t, mut n, mut first) = (Instant::now(), 0, 0.0);
        let r = w.ask("You translate from English into Brazilian Portuguese. Answer with the translation only.", &q, 200, || { n += 1; if n == 2 { first = t.elapsed().as_secs_f32() } true }).unwrap().unwrap();
        println!("{:.2} s, first at {first:.2}, {n} tokens: {r}", t.elapsed().as_secs_f32());
    }
}
