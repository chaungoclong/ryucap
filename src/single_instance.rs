use std::path::Path;

/// OS-level single-instance guard ensuring only one RyuCap tray daemon runs at a time.
pub struct SingleInstanceGuard {
    #[cfg(target_os = "windows")]
    handle: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(not(target_os = "windows"))]
    _file: std::fs::File,
}

#[cfg(target_os = "windows")]
impl SingleInstanceGuard {
    pub fn acquire(_lock_path: &Path) -> Result<Option<Self>, std::io::Error> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let name: Vec<u16> = "Local\\RyuCapSingleInstanceMutex"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if handle.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return Ok(None);
            }
            Ok(Some(Self { handle }))
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(not(target_os = "windows"))]
impl SingleInstanceGuard {
    pub fn acquire(lock_path: &Path) -> Result<Option<Self>, std::io::Error> {
        if let Some(parent) = lock_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(err)) => Err(err),
        }
    }
}

#[cfg(all(test, not(target_os = "windows")))]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn single_instance_lock_prevents_duplicates_and_releases_on_drop() {
        let dir = tempdir().expect("tempdir");
        let lock_path = dir.path().join("ryucap.lock");

        let first = SingleInstanceGuard::acquire(&lock_path)
            .expect("acquire first")
            .expect("first acquires lock");
        let second = SingleInstanceGuard::acquire(&lock_path).expect("acquire second");
        assert!(second.is_none());

        drop(first);

        let third = SingleInstanceGuard::acquire(&lock_path).expect("acquire third");
        assert!(third.is_some());
    }
}
