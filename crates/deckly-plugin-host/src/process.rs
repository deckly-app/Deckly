//! What the standard library cannot do for the processes of plugins: hear of
//! an exit without owning the process, and, on Windows, end what a plugin
//! left running.

use std::io;
use std::process::Child;
use std::time::Duration;

/// How long after an exit it is reported, so that what the plugin wrote
/// last is read first.
const AFTER_EXIT: Duration = Duration::from_millis(300);

/// Calls `report` once the process has exited. The end of its output does
/// not always say so: a program that the plugin started may have inherited
/// that and hold it open. On Windows it always inherits it.
pub(crate) fn watch(child: &Child, report: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let exit = sys::Exit::of(child)?;
    std::thread::Builder::new()
        .name("deckly-plugin-exit".into())
        .spawn(move || {
            if exit.wait() {
                std::thread::sleep(AFTER_EXIT);
                report();
            }
        })
        .map(|_| ())
}

/// The processes of one plugin over all of its starts, and what they started.
///
/// Windows does not move a folder in which a program runs, has a file open or
/// has its working directory. A program that a plugin leaves behind has at
/// least the last of these, so the plugin could be neither updated nor
/// removed until that program ends. Elsewhere such files can be moved, and
/// this does nothing.
#[derive(Default)]
pub(crate) struct Family(sys::Group);

impl Family {
    /// Adds a process that was just started, and with it all that it starts
    /// from then on.
    pub fn add(&mut self, child: &Child) -> io::Result<()> {
        self.0.add(child)
    }

    /// Ends all that still runs.
    pub fn end(&self) {
        self.0.end();
    }
}

#[cfg(unix)]
mod sys {
    use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
    use std::io;
    use std::process::Child;

    pub struct Exit(Pid);

    impl Exit {
        pub fn of(child: &Child) -> io::Result<Self> {
            let pid = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
            pid.map(Self).ok_or_else(|| io::Error::other("no process"))
        }

        /// Leaves the exit code to the owner of the process. An error means
        /// that the owner has it already.
        pub fn wait(&self) -> bool {
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            loop {
                match waitid(WaitId::Pid(self.0), options) {
                    Err(rustix::io::Errno::INTR) => {}
                    result => return result.is_ok(),
                }
            }
        }
    }

    #[derive(Default)]
    pub struct Group;

    impl Group {
        pub fn add(&mut self, _: &Child) -> io::Result<()> {
            Ok(())
        }

        pub fn end(&self) {}
    }
}

/// Job objects and process handles need Windows calls that the standard
/// library does not have.
#[cfg(windows)]
mod sys {
    use std::io;
    use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };
    use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};

    fn raw(handle: BorrowedHandle<'_>) -> HANDLE {
        HANDLE(handle.as_raw_handle())
    }

    pub struct Exit(OwnedHandle);

    impl Exit {
        pub fn of(child: &Child) -> io::Result<Self> {
            child.as_handle().try_clone_to_owned().map(Self)
        }

        pub fn wait(&self) -> bool {
            // SAFETY: the handle is open for as long as `self` lives.
            unsafe { WaitForSingleObject(raw(self.0.as_handle()), INFINITE) == WAIT_OBJECT_0 }
        }
    }

    /// A job object, made with the first process. Dropping it ends nothing.
    #[derive(Default)]
    pub struct Group(Option<OwnedHandle>);

    impl Group {
        pub fn add(&mut self, child: &Child) -> io::Result<()> {
            let job = match &self.0 {
                Some(job) => job,
                None => self.0.insert(create()?),
            };
            // SAFETY: both handles are open during the call.
            unsafe { AssignProcessToJobObject(raw(job.as_handle()), raw(child.as_handle())) }?;
            Ok(())
        }

        pub fn end(&self) {
            if let Some(job) = &self.0 {
                // SAFETY: the handle is open during the call. It is a job
                // of ours that holds only plugin processes.
                let _ = unsafe { TerminateJobObject(raw(job.as_handle()), 1) };
            }
        }
    }

    fn create() -> io::Result<OwnedHandle> {
        // SAFETY: no pointers are passed; the new handle is ours alone.
        let job = unsafe {
            let job = CreateJobObjectW(None, None)?;
            OwnedHandle::from_raw_handle(job.0)
        };
        // A plugin can start a program that is to outlive it with
        // `CREATE_BREAKAWAY_FROM_JOB`.
        let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                LimitFlags: JOB_OBJECT_LIMIT_BREAKAWAY_OK,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: the pointer and the size are those of `limits`, which is
        // the structure that this class of information takes.
        unsafe {
            SetInformationJobObject(
                raw(job.as_handle()),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        }?;
        Ok(job)
    }
}
