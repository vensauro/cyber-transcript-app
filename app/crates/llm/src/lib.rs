//! A language model on this computer, run by llama.cpp.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;

// Its build brings ggml.
use ct_voice as _;

/// Tokens the model can look at: the question and the answer.
const ROOM: u32 = 8192;

#[repr(C)]
struct Raw {
    _hidden: [u8; 0],
}

type Go = unsafe extern "C" fn(*mut c_void) -> bool;

unsafe extern "C" {
    fn ct_llm_load(path: *const c_char, gpu: bool, room: u32, go: Go, user: *mut c_void, err: *mut c_char, cap: usize) -> *mut Raw;
    fn ct_llm_ask(h: *mut Raw, system: *const c_char, user: *const c_char, most: c_int, go: Go, data: *mut c_void, out: *mut c_char, cap: usize) -> c_int;
    fn ct_llm_free(h: *mut Raw);
}

unsafe extern "C" fn go<F: FnMut() -> bool>(on: *mut c_void) -> bool {
    // SAFETY: `on` is the closure the caller holds for the whole call.
    let on = unsafe { &mut *on.cast::<F>() };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(on)).unwrap_or(false)
}

fn text(s: &[u8]) -> String {
    CStr::from_bytes_until_nul(s).map(|s| s.to_string_lossy().trim().to_owned()).unwrap_or_default()
}

pub struct Writer(*mut Raw);

// SAFETY: one thread at a time uses it, as every call takes `&mut self`.
unsafe impl Send for Writer {}

impl Writer {
    /// Loads a GGUF model, on the graphics card when there is one with room. `on` stops the work by
    /// answering no: then there is no writer.
    pub fn load<F: FnMut() -> bool>(path: &Path, mut on: F) -> Result<Option<Writer>, String> {
        let name = path.to_str().and_then(|p| CString::new(p).ok()).ok_or("the model's folder has a name that cannot be read")?;
        let mut why = vec![0u8; 1024];
        for gpu in [true, false] {
            let mut stopped = false;
            let mut watch = || {
                stopped |= !on();
                !stopped
            };
            let user = (&raw mut watch).cast();
            // SAFETY: the pointers live through the call, and the error fits its room.
            let h = unsafe { ct_llm_load(name.as_ptr(), gpu, ROOM, go_of(&watch), user, why.as_mut_ptr().cast(), why.len()) };
            if !h.is_null() {
                return Ok(Some(Writer(h)));
            }
            if stopped {
                return Ok(None);
            }
        }
        Err(format!("the translation model did not load: {}", text(&why)))
    }

    /// Answers `user` in at most `most` tokens. `on` is asked after every token and stops the work by
    /// answering no: then there is no answer.
    pub fn ask<F: FnMut() -> bool>(&mut self, system: &str, user: &str, most: usize, mut on: F) -> Result<Option<String>, String> {
        let clean = |s: &str| CString::new(s.replace('\0', " ")).map_err(|e| e.to_string());
        let (system, user) = (clean(system)?, clean(user)?);
        let mut out = vec![0u8; most * 32 + 1024];
        let most = c_int::try_from(most).map_err(|e| e.to_string())?;
        // SAFETY: the model is alive, the pointers live through the call and the answer fits its room.
        let r = unsafe { ct_llm_ask(self.0, system.as_ptr(), user.as_ptr(), most, go::<F>, (&raw mut on).cast(), out.as_mut_ptr().cast(), out.len()) };
        match r {
            0 => Ok(Some(text(&out))),
            1 => Ok(None),
            _ => Err(format!("the translation model failed: {}", text(&out))),
        }
    }
}

/// `go` for a closure whose type has no name.
fn go_of<F: FnMut() -> bool>(_: &F) -> Go {
    go::<F>
}

impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: made by `ct_llm_load` and freed once.
        unsafe { ct_llm_free(self.0) }
    }
}
