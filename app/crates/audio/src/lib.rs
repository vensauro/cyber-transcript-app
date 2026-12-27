//! Sound: files on disk, the peak pyramid that draws them, the edited result, and playing it.

mod convert;
mod echo;
mod fit;
mod import;
mod mix;
mod peaks;
mod play;
mod record;
mod wav;

pub use convert::{Resampler, WavWriter, resample, write_wav};
pub use import::{ENDINGS, import};
pub use fit::{fit, silences};
pub use echo::Echo;
pub use mix::Mix;
pub use peaks::{Peak, Peaks};
pub use play::Player;
pub use record::{Flow, RATE as RECORD_RATE, Recorder, Source, device_name, pretend};
pub use wav::Wav;
