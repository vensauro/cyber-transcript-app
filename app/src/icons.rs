//! The toolkit's own icons plus the ones only this app uses.

use gpui_kit::{AssetSource, Result, SharedString, assets::Assets};
use std::borrow::Cow;

gpui_kit::assets::icon_assets!(Extra, [
    Mic, AudioLines, AudioWaveform, Library, Cpu, Settings, Undo2, Redo2, Play, Pause, Repeat, Scissors, Crop,
    SquareSplitHorizontal, Pencil, TrendingUp, TrendingDown, Volume1, Volume2, Copy, FileText, Trash, Search, Languages, Check, X
]);

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match Extra.load(path)? {
            Some(found) => Ok(Some(found)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut all = Assets.list(path)?;
        all.extend(Extra.list(path)?);
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_in_the_window_is_bundled() {
        let source = [
            include_str!("shell.rs"),
            include_str!("shell/system.rs"),
            include_str!("editor.rs"),
            include_str!("recording.rs"),
            include_str!("voices.rs"),
            include_str!("dub.rs"),
            include_str!("editor/review.rs"),
        ]
        .concat();
        let used: Vec<_> = source.split('"').filter(|s| s.starts_with("icons/") && s.ends_with(".svg")).collect();
        assert!(used.len() >= 28);
        for path in used {
            assert!(Icons.load(path).ok().flatten().is_some(), "{path} is missing");
        }
    }
}
