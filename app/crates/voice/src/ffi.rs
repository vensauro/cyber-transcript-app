//! `omnivoice.h`, ABI version 5. Field order must match the header exactly.

use std::ffi::{c_char, c_int, c_void};

pub const ABI: c_int = 5;

#[repr(C)]
pub struct Audio {
    pub samples: *mut f32,
    pub n_samples: c_int,
    pub sample_rate: c_int,
    pub channels: c_int,
}

#[repr(C)]
pub struct Init {
    pub abi_version: c_int,
    pub model_path: *const c_char,
    pub codec_path: *const c_char,
    pub use_fa: bool,
    pub clamp_fp16: bool,
    pub device: *const c_char,
}

#[repr(C)]
pub struct Tts {
    pub abi_version: c_int,
    pub text: *const c_char,
    pub lang: *const c_char,
    pub instruct: *const c_char,
    pub t_override: c_int,
    pub chunk_duration_sec: f32,
    pub chunk_threshold_sec: f32,
    pub denoise: bool,
    pub preprocess_prompt: bool,
    pub mg_num_step: c_int,
    pub mg_guidance_scale: f32,
    pub mg_t_shift: f32,
    pub mg_layer_penalty_factor: f32,
    pub mg_position_temperature: f32,
    pub mg_class_temperature: f32,
    pub mg_seed: u64,
    pub ref_audio_tokens: *const i32,
    pub ref_t: c_int,
    pub ref_audio_24k: *const f32,
    pub ref_n_samples: c_int,
    pub ref_text: *const c_char,
    pub dump_dir: *const c_char,
    pub cancel: Option<unsafe extern "C" fn(*mut c_void) -> bool>,
    pub cancel_user_data: *mut c_void,
    pub on_chunk: Option<unsafe extern "C" fn(*const f32, c_int, *mut c_void) -> bool>,
    pub on_chunk_user_data: *mut c_void,
    pub postproc: bool,
    pub part: *mut f32,
}

/// `OV_STATUS_CANCELLED`.
pub const CANCELLED: c_int = -5;

/// `ggml_backend_dev_type`.
pub const GPU: c_int = 1;
pub const IGPU: c_int = 2;

unsafe extern "C" {
    pub fn ggml_backend_dev_by_type(kind: c_int) -> *mut c_void;
    pub fn ggml_backend_dev_description(dev: *mut c_void) -> *const c_char;
    pub fn ov_last_error() -> *const c_char;
    pub fn ov_audio_free(a: *mut Audio);
    pub fn ov_init_default_params(p: *mut Init);
    pub fn ov_init(p: *const Init) -> *mut c_void;
    pub fn ov_free(ov: *mut c_void);
    pub fn ov_tts_default_params(p: *mut Tts);
    pub fn ov_synthesize(ov: *mut c_void, p: *const Tts, out: *mut Audio) -> c_int;
    pub fn ov_duration_sec_to_tokens(ov: *const c_void, seconds: f32) -> c_int;
    pub fn ov_log_set(
        cb: Option<unsafe extern "C" fn(c_int, *const c_char, *mut c_void)>,
        user: *mut c_void,
    );
}
