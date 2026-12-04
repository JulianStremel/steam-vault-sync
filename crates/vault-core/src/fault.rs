//! Test-build-only deterministic I/O faults.
use std::{cell::Cell, io};
thread_local! { static POINT: Cell<Option<(&'static str,i32)>>=const{Cell::new(None)}; }
pub fn inject(point: &'static str, errno: i32) {
    POINT.set(Some((point, errno)));
}
pub fn at(point: &str) -> io::Result<()> {
    if let Some((name, errno)) = POINT.get() {
        if name == point {
            POINT.set(None);
            if matches!(errno, -1 | -2) {
                std::fs::write(
                    std::env::var_os("UV_TEST_KILL_BARRIER").expect("test barrier"),
                    b"ready",
                )?;
                if errno == -1 {
                    if cfg!(windows) && std::env::var_os("UV_NTFS_VM_PHASE").is_some() {
                        use std::io::Write;
                        if let Some(path) = std::env::var_os("UV_NTFS_VM_CONTROL") {
                            let mut marker = std::fs::OpenOptions::new().write(true).open(path)?;
                            writeln!(marker, "UV-CUT-READY {point}")?;
                            marker.sync_all()?;
                        }
                    }
                    loop {
                        std::thread::park();
                    }
                }
                let resume = std::path::PathBuf::from(
                    std::env::var_os("UV_TEST_RESUME_BARRIER").expect("resume barrier"),
                );
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
                while !resume.exists() {
                    if std::time::Instant::now() >= deadline {
                        panic!("timed out waiting for fixture to resume");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                return Ok(());
            }
            return Err(io::Error::from_raw_os_error(errno));
        }
    }
    Ok(())
}
