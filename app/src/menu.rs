//! "Install": an entry for the app where the system shows its programs, the Start menu or the app menu. It
//! leads to the program where it is. Nothing is copied and nothing else is changed.

use std::path::{Path, PathBuf};

const NAME: &str = "Cyber Transcript";

/// The files of the entry, whether they are there or not.
pub fn files() -> Vec<PathBuf> {
    if cfg!(windows) {
        let menu = std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs"));
        return menu.map(|m| m.join(format!("{NAME}.lnk"))).into_iter().collect();
    }
    let home = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map(PathBuf::from);
    let home = home.or_else(|| Some(std::env::home_dir()?.join(".local/share")));
    home.map_or(vec![], |h| vec![h.join("applications/cyber-transcript.desktop"), h.join("icons/hicolor/256x256/apps/cyber-transcript.png")])
}

/// Whether the entry is there and leads to this program.
pub fn is_there() -> bool {
    let (files, exe) = (files(), crate::remove::program());
    files.first().filter(|f| f.is_file()).and_then(|f| target(f)).is_some_and(|t| Some(t) == exe)
}

pub fn install() -> Result<(), String> {
    let exe = crate::remove::program().ok_or("the app does not know where its program is")?;
    write(&files(), &exe)
}

pub fn uninstall() -> Result<(), String> {
    files().iter().try_for_each(|f| crate::remove::delete(f)).map_err(|e| e.to_string())
}

#[cfg(windows)]
fn with_link<T>(f: impl FnOnce(&windows::Win32::UI::Shell::IShellLinkW, &windows::Win32::System::Com::IPersistFile) -> windows::core::Result<T>) -> Result<T, String> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::Interface;
    // SAFETY: COM is ready on this thread while the link lives, and left as it was.
    unsafe {
        let ready = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let done = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER).and_then(|link| f(&link, &link.cast()?));
        if ready {
            CoUninitialize();
        }
        done.map_err(|e| e.message())
    }
}

#[cfg(windows)]
fn write(files: &[PathBuf], exe: &Path) -> Result<(), String> {
    use windows::core::HSTRING;
    let file = files.first().ok_or("the Start menu was not found")?;
    // SAFETY: plain calls with text that lives through them.
    with_link(|link, disk| unsafe {
        link.SetPath(&HSTRING::from(exe))?;
        link.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap_or(exe)))?;
        link.SetDescription(&HSTRING::from("Transcribe, edit, clone and dub recordings"))?;
        disk.Save(&HSTRING::from(file.as_path()), true)
    })
}

#[cfg(windows)]
fn target(file: &Path) -> Option<PathBuf> {
    use windows::Win32::System::Com::STGM_READ;
    use windows::core::HSTRING;
    let mut path = [0u16; 1024];
    // SAFETY: the path fits its room and ends with a zero.
    let read = with_link(|link, disk| unsafe {
        disk.Load(&HSTRING::from(file), STGM_READ)?;
        link.GetPath(&mut path, std::ptr::null_mut(), 0)
    });
    read.ok()?;
    let end = path.iter().position(|c| *c == 0)?;
    Some(PathBuf::from(String::from_utf16(&path[..end]).ok()?)).filter(|p| !p.as_os_str().is_empty())
}

#[cfg(not(windows))]
fn write(files: &[PathBuf], exe: &Path) -> Result<(), String> {
    let [entry, icon] = files else { return Err("the app menu was not found".into()) };
    let text = format!(
        "[Desktop Entry]\nType=Application\nName={NAME}\nComment=Transcribe, edit, clone and dub recordings\nExec={}\nIcon=cyber-transcript\nCategories=AudioVideo;Audio;\nTerminal=false\n",
        quote(exe)
    );
    for (file, bytes) in [(icon, include_bytes!("../assets/icon/cyber-transcript.png").as_slice()), (entry, text.as_bytes())] {
        file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(file, bytes)).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(())
}

/// A path as the entry's `Exec` wants it.
#[cfg(not(windows))]
fn quote(exe: &Path) -> String {
    let inner = exe.display().to_string().replace('\\', r"\\\\").replace('"', r#"\\""#).replace('`', r"\\`").replace('$', r"\\$").replace('%', "%%");
    format!("\"{inner}\"")
}

#[cfg(not(windows))]
fn target(file: &Path) -> Option<PathBuf> {
    let (text, exe) = (std::fs::read_to_string(file).ok()?, crate::remove::program()?);
    text.lines().any(|l| l == format!("Exec={}", quote(&exe))).then_some(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_leads_to_the_program() {
        let dir = std::env::temp_dir().join(format!("ct-menu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = [dir.join("Reunião.lnk"), dir.join("icon.png")];
        let exe = crate::remove::program().unwrap();
        assert_eq!(target(&files[0]), None);
        write(&files, &exe).unwrap();
        assert_eq!(target(&files[0]).unwrap().as_os_str().to_ascii_lowercase(), exe.as_os_str().to_ascii_lowercase());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
