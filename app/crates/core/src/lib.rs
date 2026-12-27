//! What a project is and how it is edited. No sound card, no window.

mod edit;
mod history;
pub mod library;
pub mod voices;
pub mod words;

pub use edit::{Clip, Timeline};
pub use history::{History, State};
pub use library::{Entry, Library, Place, Project};
pub use voices::{Take, Takes, Voice, Voices};
pub use words::{Placed, Word};
