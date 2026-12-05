use crate::AppResult;
use std::path::Path;

#[cfg(unix)]
pub struct InstanceGuard(std::fs::File);
#[cfg(unix)]
impl InstanceGuard {
    pub fn acquire(path: &Path, _: &str) -> AppResult<Self> {
        use std::os::fd::AsRawFd;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        // SAFETY: fd belongs to `file`, held for the lifetime of the guard.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("Another DisplayMQTT instance is using this configuration".into());
        }
        Ok(Self(file))
    }
}
#[cfg(unix)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(windows)]
pub struct InstanceGuard(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
impl InstanceGuard {
    pub fn acquire(_: &Path, instance: &str) -> AppResult<Self> {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS},
            System::Threading::CreateMutexW,
        };
        let name: Vec<u16> = format!(
            "Global\\DisplayMQTT-{}",
            crate::identity::stable_hash(instance)
        )
        .encode_utf16()
        .chain(Some(0))
        .collect();
        // SAFETY: NUL-terminated name and no custom security attributes.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            return Err("Another DisplayMQTT process is using this InstanceId".into());
        }
        Ok(Self(handle))
    }
}
#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}
