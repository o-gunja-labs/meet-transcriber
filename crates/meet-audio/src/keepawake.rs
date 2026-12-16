//! Запрет перехода системы в сон на время активной записи встречи (`keepawake`).
//!
//! - macOS: удерживает `/usr/bin/caffeinate -i -w <pid>` (разрешает гасить экран,
//!   запрещает системный idle sleep; автоматически завершается при падении процесса или `Drop`).
//! - Windows: фоновый поток вызывает `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)`
//!   и сбрасывает флаг при `Drop`.

#[cfg(target_os = "macos")]
use std::process::{Child, Command, Stdio};

#[cfg(target_os = "windows")]
use std::sync::mpsc;

pub struct KeepAwakeGuard {
    #[cfg(target_os = "macos")]
    child: Option<Child>,
    #[cfg(target_os = "windows")]
    stop_tx: Option<mpsc::Sender<()>>,
    #[cfg(target_os = "windows")]
    handle: Option<std::thread::JoinHandle<()>>,
}

impl KeepAwakeGuard {
    pub fn acquire() -> Self {
        #[cfg(target_os = "macos")]
        {
            let pid = std::process::id().to_string();
            let child = Command::new("/usr/bin/caffeinate")
                .args(["-i", "-w", &pid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
            Self { child }
        }

        #[cfg(target_os = "windows")]
        {
            const ES_CONTINUOUS: u32 = 0x8000_0000;
            const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
            #[link(name = "kernel32")]
            extern "system" {
                fn SetThreadExecutionState(es_flags: u32) -> u32;
            }
            let (tx, rx) = mpsc::channel::<()>();
            let handle = std::thread::Builder::new()
                .name("meet-keepawake".into())
                .spawn(move || {
                    unsafe {
                        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
                    }
                    let _ = rx.recv();
                    unsafe {
                        SetThreadExecutionState(ES_CONTINUOUS);
                    }
                })
                .ok();
            Self {
                stop_tx: Some(tx),
                handle,
            }
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self {}
        }
    }
}

impl Drop for KeepAwakeGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        {
            if let Some(mut c) = self.child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }

        #[cfg(target_os = "windows")]
        {
            if let Some(tx) = self.stop_tx.take() {
                let _ = tx.send(());
            }
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keepawake_acquires_and_drops_cleanly() {
        let guard = KeepAwakeGuard::acquire();
        drop(guard);
    }
}
