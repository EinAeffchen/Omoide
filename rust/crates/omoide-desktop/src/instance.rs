//! A kernel-held lock survives stale files and is released even after a crash.
use std::fs::{File, OpenOptions};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

pub struct Instance {
    _lock: File,
    pub listener: TcpListener,
}

impl Instance {
    /// `None`: another instance owns this config directory; ask it to focus.
    pub fn acquire(config_dir: &Path) -> io::Result<Option<Self>> {
        std::fs::create_dir_all(config_dir)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(config_dir.join("desktop.lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                // The first process may still be publishing its control port.
                for _ in 0..20 {
                    // Windows denies reads of a locked file, so control metadata
                    // lives separately from the kernel-held lock.
                    let port = std::fs::read_to_string(config_dir.join("desktop-control-port"))
                        .unwrap_or_default();
                    if let Ok(port) = port.trim().parse::<u16>() {
                        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                        if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() {
                            return Ok(None);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                return Err(io::Error::other(
                    "Omoide is already running, but its window did not answer.",
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        std::fs::write(
            config_dir.join("desktop-control-port"),
            listener.local_addr()?.port().to_string(),
        )?;
        Ok(Some(Self {
            _lock: lock,
            listener,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_launch_wakes_owner_and_crash_leftovers_are_reusable() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Instance::acquire(dir.path()).unwrap().unwrap();
        assert!(Instance::acquire(dir.path()).unwrap().is_none());
        assert!(owner.listener.accept().is_ok());
        drop(owner);
        assert!(Instance::acquire(dir.path()).unwrap().is_some());
    }
}
