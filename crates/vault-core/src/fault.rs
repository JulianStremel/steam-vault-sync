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
            if errno == -1 {
                std::fs::write(
                    std::env::var_os("UV_TEST_KILL_BARRIER").expect("test barrier"),
                    b"ready",
                )?;
                loop {
                    std::thread::park();
                }
            }
            return Err(io::Error::from_raw_os_error(errno));
        }
    }
    Ok(())
}
