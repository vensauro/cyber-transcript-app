//! Voice cloning with OmniVoice, linked into the executable.

mod ffi;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::mem::MaybeUninit;
use std::path::Path;
use std::ptr;

/// Sample rate of the reference voice and of the speech made.
pub const RATE: u32 = 24_000;

/// A voice to clone: mono audio at [`RATE`] and the words spoken in it. Without audio, the model
/// makes a voice up.
pub struct Voice {
    pub audio: Vec<f32>,
    pub text: String,
}

pub struct Speech<'a> {
    pub text: &'a str,
    /// ISO code such as `pt`, or empty to let the model decide.
    pub lang: &'a str,
    /// Refinement steps: 32 is best, 12 is much faster.
    pub steps: u32,
    /// Exact length to fill, for dubbing. `None` lets the model choose.
    pub seconds: Option<f32>,
    /// Another number says the same text a little differently.
    pub seed: u64,
}

pub struct Engine(*mut c_void);

// SAFETY: the handle owns its state and has no thread affinity. It is not `Sync`: one call at a time.
unsafe impl Send for Engine {}

fn c(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| "the text has a zero byte".into())
}

fn last_error() -> String {
    // SAFETY: returns a valid string for this thread.
    unsafe { CStr::from_ptr(ffi::ov_last_error()) }.to_string_lossy().into_owned()
}

unsafe extern "C" fn quiet(level: c_int, msg: *const c_char, _: *mut c_void) {
    if level >= 2 {
        // SAFETY: the library passes a valid string.
        eprintln!("omnivoice: {}", unsafe { CStr::from_ptr(msg) }.to_string_lossy());
    }
}

/// What the library tells and asks while it works.
struct Work<'a> {
    part: f32,
    on: &'a mut dyn FnMut(f32) -> bool,
}

unsafe extern "C" fn stop(work: *mut c_void) -> bool {
    // SAFETY: the `Work` given to the call that polls this, on the same thread.
    let w = unsafe { &mut *work.cast::<Work>() };
    !(w.on)(w.part)
}

/// Whether the Vulkan loader is installed. The executable loads it late, and the first call would
/// end the process without it.
#[cfg(all(windows, feature = "vulkan"))]
fn vulkan_installed() -> bool {
    unsafe extern "system" {
        fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    }
    // SAFETY: a valid name; the library stays loaded for the life of the process.
    unsafe { !LoadLibraryA(c"vulkan-1.dll".as_ptr()).is_null() }
}

/// The graphics card that the engine takes when none is named. `None`: it works on the processor.
pub fn card() -> Option<String> {
    #[cfg(all(windows, feature = "vulkan"))]
    if !vulkan_installed() {
        return None;
    }
    // SAFETY: devices and their descriptions live as long as the process.
    unsafe {
        let mut dev = ffi::ggml_backend_dev_by_type(ffi::GPU);
        if dev.is_null() {
            dev = ffi::ggml_backend_dev_by_type(ffi::IGPU);
        }
        (!dev.is_null()).then(|| CStr::from_ptr(ffi::ggml_backend_dev_description(dev)).to_string_lossy().into_owned())
    }
}

impl Engine {
    /// Loads the model and its codec. `device` names a ggml device such as `Vulkan0` or `CPU`;
    /// `None` takes the best one.
    pub fn load(model: &Path, codec: &Path, device: Option<&str>) -> Result<Engine, String> {
        #[cfg(all(windows, feature = "vulkan"))]
        if !vulkan_installed() {
            return Err("Voice cloning needs a graphics driver with Vulkan.".into());
        }
        let (model, codec) = (c(&model.to_string_lossy())?, c(&codec.to_string_lossy())?);
        let device = device.map(c).transpose()?;
        let mut p = MaybeUninit::<ffi::Init>::zeroed();
        // SAFETY: the library fills the struct; every string outlives the call.
        let handle = unsafe {
            ffi::ov_log_set(Some(quiet), ptr::null_mut());
            ffi::ov_init_default_params(p.as_mut_ptr());
            let mut p = p.assume_init();
            if p.abi_version != ffi::ABI {
                return Err(format!("omnivoice ABI {} instead of {}", p.abi_version, ffi::ABI));
            }
            p.model_path = model.as_ptr();
            p.codec_path = codec.as_ptr();
            p.device = device.as_ref().map_or(ptr::null(), |d| d.as_ptr());
            ffi::ov_init(&p)
        };
        if handle.is_null() { Err(last_error()) } else { Ok(Engine(handle)) }
    }

    /// Loads the model from the folder that has both of its files.
    pub fn open(folder: &Path, device: Option<&str>) -> Result<Engine, String> {
        Engine::load(&folder.join("omnivoice-base-Q8_0.gguf"), &folder.join("omnivoice-tokenizer-Q8_0.gguf"), device)
    }

    /// Speaks in the given voice. Returns mono audio at [`RATE`]. `on` gets the part done, many
    /// times a second, and stops the work by answering no. Then there is no audio.
    pub fn speak(&mut self, voice: &Voice, s: &Speech, mut on: impl FnMut(f32) -> bool) -> Result<Option<Vec<f32>>, String> {
        let (text, lang, words) = (c(s.text)?, c(s.lang)?, c(&voice.text)?);
        let samples = c_int::try_from(voice.audio.len()).map_err(|_| "the voice sample is too long")?;
        let mut p = MaybeUninit::<ffi::Tts>::zeroed();
        let mut work = Work { part: 0.0, on: &mut on };
        let work: *mut Work = &mut work;
        let mut out = ffi::Audio { samples: ptr::null_mut(), n_samples: 0, sample_rate: 0, channels: 0 };
        // SAFETY: the library fills the struct; every pointer outlives the call; `out` is copied
        // before the library frees it.
        unsafe {
            ffi::ov_tts_default_params(p.as_mut_ptr());
            let mut p = p.assume_init();
            p.text = text.as_ptr();
            p.lang = lang.as_ptr();
            p.mg_num_step = s.steps as c_int;
            if samples > 0 {
                p.ref_audio_24k = voice.audio.as_ptr();
                p.ref_n_samples = samples;
                p.ref_text = words.as_ptr();
            }
            p.mg_seed = s.seed;
            p.cancel = Some(stop);
            p.cancel_user_data = work.cast();
            p.part = &raw mut (*work).part;
            if let Some(seconds) = s.seconds {
                p.t_override = ffi::ov_duration_sec_to_tokens(self.0, seconds);
                p.postproc = false;
            }
            let status = ffi::ov_synthesize(self.0, &p, &mut out);
            let made = if status == 0 && !out.samples.is_null() {
                Ok(Some(std::slice::from_raw_parts(out.samples, out.n_samples as usize).to_vec()))
            } else if status == ffi::CANCELLED {
                Ok(None)
            } else {
                Err(last_error())
            };
            ffi::ov_audio_free(&mut out);
            made
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: made by `ov_init`, freed once.
        unsafe { ffi::ov_free(self.0) }
    }
}
