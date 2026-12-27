//! Other programs that this app starts. They show no window and cannot outlive the app, however it ends.

use std::io;
use std::process::{Child, Command};

/// A program that runs. It ends when this is dropped, with the programs that it started itself on Windows.
pub struct Tied {
    pub process: Child,
    #[cfg(windows)]
    _leash: leash::Leash,
}

impl Tied {
    /// On Linux it also ends with the thread that calls this, so that has to be one that waits for it.
    pub fn start(c: &mut Command) -> io::Result<Tied> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            let app = std::process::id();
            // SAFETY: only calls that are allowed between fork and exec.
            unsafe {
                c.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    // The app may have ended just before.
                    if libc::getppid() as u32 != app { Err(io::ErrorKind::Interrupted.into()) } else { Ok(()) }
                });
            }
        }
        #[allow(unused_mut)]
        let mut process = c.spawn()?;
        #[cfg(windows)]
        let _leash = leash::Leash::hold(&process).map_err(|e| {
            let _ = process.kill();
            io::Error::other(format!("Windows did not let the app keep hold of it: {e}"))
        })?;
        Ok(Tied {
            process,
            #[cfg(windows)]
            _leash,
        })
    }
}

impl Drop for Tied {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Windows ends every process in a job when the last handle to the job closes, and an app that ends, even
/// by breaking, closes all of its handles.
#[cfg(windows)]
mod leash {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(security: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, size: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
    }

    /// JOBOBJECT_EXTENDED_LIMIT_INFORMATION.
    #[repr(C)]
    #[derive(Default)]
    struct Limits {
        times: [i64; 2],
        flags: u32,
        sets: [usize; 2],
        processes: u32,
        affinity: usize,
        classes: [u32; 2],
        io: [u64; 6],
        memory: [usize; 4],
    }

    pub struct Leash(*mut c_void);

    // SAFETY: a handle may be used and closed on any thread.
    unsafe impl Send for Leash {}

    impl Leash {
        pub fn hold(p: &std::process::Child) -> io::Result<Leash> {
            let limits = Limits { flags: 0x2000, ..Default::default() }; // KILL_ON_JOB_CLOSE
            // SAFETY: the struct has the size it is said to have, and the handles are open.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = Leash(job);
                let size = size_of::<Limits>() as u32;
                if SetInformationJobObject(job.0, 9, (&raw const limits).cast(), size) == 0 || AssignProcessToJobObject(job.0, p.as_raw_handle()) == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(job)
            }
        }
    }

    impl Drop for Leash {
        fn drop(&mut self) {
            // SAFETY: closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(size_of::<Limits>() == 144);
}
