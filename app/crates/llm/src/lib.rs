//! A language model on this computer. llama.cpp's own `llama-server` runs it, as a program of its own:
//! when that breaks the app goes on, and ending it gives all its memory back.

mod child;
mod http;

use child::Child;
pub use child::{END, end, end_all};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

/// Tokens the model can look at: the question and the answer.
const ROOM: usize = 8192;

pub struct Writer {
    child: Child,
    port: u16,
    key: String,
    /// The words around a question, as tokens: before the rules, before the question, before the answer.
    frame: [Vec<u64>; 3],
}

enum Failure {
    Stopped,
    Broken(String),
}

impl From<String> for Failure {
    fn from(s: String) -> Failure {
        Failure::Broken(s)
    }
}

impl Writer {
    /// Starts `server`, the `llama-server` program, with a GGUF model: on the graphics card when there is
    /// one with room. `on` stops the work by answering no: then there is no writer.
    pub fn load<F: FnMut() -> bool>(server: &Path, model: &Path, mut on: F) -> Result<Option<Writer>, String> {
        let mut why = String::new();
        for gpu in [true, false] {
            match Writer::start(server, model, gpu, &mut on) {
                Ok(w) => return Ok(Some(w)),
                Err(Failure::Stopped) => return Ok(None),
                Err(Failure::Broken(e)) => why = e,
            }
        }
        Err(format!("the language model did not load: {why}"))
    }

    fn start(server: &Path, model: &Path, gpu: bool, on: &mut impl FnMut() -> bool) -> Result<Writer, Failure> {
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|e| e.to_string())?;
        let key: String = key.iter().map(|b| format!("{b:02x}")).collect();
        let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(1, 8));
        let (room, threads) = (ROOM.to_string(), threads.to_string());
        let mut args = vec!["--host", "127.0.0.1", "--port", "0", "--offline", "--no-ui", "--no-slots", "--cors-origins", "localhost"];
        args.extend(["--ctx-size", &room, "--batch-size", "512", "--ubatch-size", "512", "--threads", &threads, "--parallel", "1", "--fit", "off"]);
        // So the shared start of two questions is kept, in the model's own memory only.
        args.extend(["--swa-full", "--cache-ram", "0", "--ctx-checkpoints", "0"]);
        // An answer often repeats the question. So the tokens that followed the same three there are tried
        // together, and those that are not what the model says are taken back: the answer is the same, sooner.
        args.extend(["--spec-type", "ngram-simple", "--spec-ngram-simple-size-n", "3", "--spec-ngram-simple-size-m", "48", "--spec-draft-n-max", "48"]);
        args.extend(if gpu { ["--n-gpu-layers", "all"] } else { ["--device", "none"] });
        let mut w = Writer { child: Child::start(server, model, &args, &key)?, port: 0, key, frame: Default::default() };
        // It says which port it took: nobody else can have taken that one before it.
        loop {
            if !on() {
                return Err(Failure::Stopped);
            }
            if let Some(why) = w.child.ended() {
                return Err(why.into());
            }
            // Opening a big file from a slow disk is quiet too, but not for this long.
            if w.child.silent().is_some_and(|t| t > Duration::from_secs(300)) {
                return Err("it went quiet while it was starting".to_owned().into());
            }
            if let Some(port) = w.child.port() {
                w.port = port;
                if matches!(w.call("GET", "/health", "", on), Ok(Some((200, _)))) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        w.child.opened();
        // Only the frame may hold special tokens: a transcript cannot end its turn by itself.
        let gemma = w.tokens("<|turn>", true, on)?.len() == 1;
        let (open, close) = if gemma { ("<|turn>", "<turn|>\n") } else { ("<|im_start|>", "<|im_end|>\n") };
        let (start, me) = if gemma { ("<bos>", "model") } else { ("", "assistant") };
        w.frame =
            [w.tokens(&format!("{start}{open}system\n"), true, on)?, w.tokens(&format!("{close}{open}user\n"), true, on)?, w.tokens(&format!("{close}{open}{me}\n"), true, on)?];
        Ok(w)
    }

    /// Answers `user` in at most `most` tokens. `on` is asked all the while and stops the work by
    /// answering no: then there is no answer.
    pub fn ask<F: FnMut() -> bool>(&mut self, system: &str, user: &str, most: usize, mut on: F) -> Result<Option<String>, String> {
        match self.answer(system, user, most, &mut on) {
            Ok(s) => Ok(Some(s)),
            Err(Failure::Stopped) => Ok(None),
            Err(Failure::Broken(e)) => Err(format!("the language model failed: {e}")),
        }
    }

    fn answer(&mut self, system: &str, user: &str, most: usize, on: &mut impl FnMut() -> bool) -> Result<String, Failure> {
        let (system, user) = (self.tokens(system, false, on)?, self.tokens(user, false, on)?);
        let [a, b, c] = &self.frame;
        let all: Vec<u64> = [a, &system, b, &user, c].into_iter().flatten().copied().collect();
        if all.len() + most > ROOM {
            return Err("the text is too long for the model".to_owned().into());
        }
        // Always the likeliest token, with nothing that changes how likely one is.
        let ask = json!({ "prompt": all, "n_predict": most, "temperature": 0.0, "samplers": ["top_k"], "top_k": 1, "cache_prompt": true });
        let answer = self.post("/completion", &ask, on)?;
        Ok(answer["content"].as_str().ok_or_else(|| "it gave no answer".to_owned())?.trim().to_owned())
    }

    fn tokens(&mut self, text: &str, special: bool, on: &mut impl FnMut() -> bool) -> Result<Vec<u64>, Failure> {
        let answer = self.post("/tokenize", &json!({ "content": text, "add_special": false, "parse_special": special }), on)?;
        let all = answer["tokens"].as_array().and_then(|t| t.iter().map(Value::as_u64).collect());
        Ok(all.ok_or_else(|| "it did not understand the text".to_owned())?)
    }

    fn post(&mut self, path: &str, body: &Value, on: &mut impl FnMut() -> bool) -> Result<Value, Failure> {
        let (code, answer) = self.call("POST", path, &body.to_string(), on)?.ok_or(Failure::Stopped)?;
        let answer: Value = serde_json::from_slice(&answer).unwrap_or_default();
        if code != 200 {
            let why = answer["error"]["message"].as_str().map_or_else(|| format!("error {code}"), str::to_owned);
            return Err(why.into());
        }
        Ok(answer)
    }

    fn call(&mut self, method: &str, path: &str, body: &str, on: &mut impl FnMut() -> bool) -> Result<Option<(u16, Vec<u8>)>, String> {
        http::call(self.port, &self.key, method, path, body, on).map_err(|e| {
            // Its end closes the connection a moment before it is seen to have ended.
            for _ in 0..20 {
                if let Some(why) = self.child.ended() {
                    return why;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            e.to_string()
        })
    }
}
