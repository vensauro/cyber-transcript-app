//! Sound: files on disk, the peak pyramid that draws them, the edited result, and playing it.

mod convert;
pub mod dub;
mod echo;
pub mod ffmpeg;
mod fit;
mod import;
mod mix;
mod peaks;
mod play;
mod record;
pub mod video;
mod wav;

pub use convert::{Resampler, WavWriter, resample, voice, write_wav};
pub use import::{ENDINGS, Imported, import};
pub use fit::{fit, silences};
pub use echo::Echo;
pub use mix::Mix;
pub use peaks::{Peak, Peaks};
pub use play::Player;
pub use record::{Flow, RATE as RECORD_RATE, Recorder, Source, device_name, pretend};
pub use wav::Wav;
