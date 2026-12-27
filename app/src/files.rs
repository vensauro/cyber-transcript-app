//! Puts a file on the clipboard, so it can be pasted into a chat or a folder.

use std::path::Path;

#[cfg(windows)]
pub fn copy(path: &Path) -> Result<(), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(owner: *mut c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, data: *mut c_void) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(h: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h: *mut c_void) -> i32;
        fn GlobalFree(h: *mut c_void) -> *mut c_void;
    }
    const FILES: u32 = 15; // CF_HDROP
    // DROPFILES: where the names start, a point, a flag, and 1 for wide letters. Then the names,
    // each ended by a zero, and one more zero.
    let mut data: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
    data.extend(path.as_os_str().encode_wide().chain([0, 0]).flat_map(u16::to_le_bytes));
    // SAFETY: the block is as long as the data; the clipboard owns it once it was accepted.
    unsafe {
        let block = GlobalAlloc(2, data.len());
        if block.is_null() {
            return Err("no memory".into());
        }
        let to = GlobalLock(block);
        if to.is_null() {
            GlobalFree(block);
            return Err("no memory".into());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), to.cast(), data.len());
        GlobalUnlock(block);
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            GlobalFree(block);
            return Err("another program is using the clipboard".into());
        }
        EmptyClipboard();
        let taken = !SetClipboardData(FILES, block).is_null();
        CloseClipboard();
        if !taken {
            GlobalFree(block);
            return Err("the clipboard did not take the file".into());
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn copy(_: &Path) -> Result<(), String> {
    Err("Copying audio files works only on Windows for now. Export the selection instead.".into())
}
