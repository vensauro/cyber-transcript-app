//! Times the model: ask <llama-server> <model.gguf> <question>…
use std::path::PathBuf;
use std::time::Instant;
fn main() {
    let mut a = std::env::args().skip(1).peekable();
    if a.peek().is_some_and(|w| w == ct_llm::END) {
        return ct_llm::end(a.nth(1).unwrap().parse().unwrap());
    }
    let mut file = || PathBuf::from(a.next().unwrap());
    let (server, model) = (file(), file());
    let t = Instant::now();
    let mut w = ct_llm::Writer::load(&server, &model, || true).unwrap().unwrap();
    println!("load {:.2} s", t.elapsed().as_secs_f32());
    for q in a {
        let t = Instant::now();
        let r = w.ask("You translate from English into Brazilian Portuguese. Answer with the translation only.", &q, 200, || true).unwrap().unwrap();
        println!("{:.2} s: {r}", t.elapsed().as_secs_f32());
    }
}
