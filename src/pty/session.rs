use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use nix::sys::signal::{kill as nix_kill, Signal};

use crate::context::sanitizer::Sanitizer;
use nix::sys::wait;
use nix::unistd::Pid;

/// A single PTY session wrapping a forked child process.
///
/// The session spawns a blocking reader task that continuously reads
/// from the PTY master fd, appends raw bytes to `output_buffer`, and
/// echoes them to stdout in real time.
pub struct PtySession {
    #[allow(dead_code)]
    pub id: String,
    pub cmd: String,
    master_fd: Option<OwnedFd>,
    child_pid: Pid,
    pub output_buffer: Arc<Mutex<Vec<u8>>>,
    _reader_task: tokio::task::JoinHandle<()>,
}

impl PtySession {
    /// Create a new PTY session by forking and executing `cmd`.
    ///
    /// `cols` and `rows` set the initial terminal window size.
    pub fn spawn(id: &str, cmd: &str, cols: u16, rows: u16) -> anyhow::Result<Self> {
        let winsize = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };

        let result = unsafe { nix::pty::forkpty(Some(&winsize), None) }
            .context("forkpty failed")?;

        match result {
            nix::pty::ForkptyResult::Parent { master, child } => {
                let output_buffer = Arc::new(Mutex::new(Vec::new()));
                let master_fd: OwnedFd = {
                    #[allow(clippy::useless_conversion)]
                    let fd: OwnedFd = master.into();
                    fd
                };
                let raw_fd = master_fd.as_raw_fd();

                // Spawn a blocking reader task
                let buf = output_buffer.clone();
                let session_id = id.to_string();
                let reader_task = tokio::task::spawn_blocking(move || {
                    let mut read_buf = [0u8; 4096];
                    loop {
                        match nix::unistd::read(raw_fd, &mut read_buf) {
                            Ok(0) => break, // EOF — child exited
                            Ok(n) => {
                                let data = read_buf[..n].to_vec();
                                // Echo to stdout
                                use std::io::Write;
                                let _ = std::io::stdout().write_all(&data);
                                let _ = std::io::stdout().flush();
                                // Append to buffer
                                if let Ok(mut guard) = buf.lock() {
                                    guard.extend_from_slice(&data);
                                }
                            }
                            Err(e) => {
                                tracing::error!(
                                    session_id = %session_id,
                                    error = %e,
                                    "PTY read error"
                                );
                                break;
                            }
                        }
                    }
                });

                Ok(Self {
                    id: id.to_string(),
                    cmd: cmd.to_string(),
                    master_fd: Some(master_fd),
                    child_pid: child,
                    output_buffer,
                    _reader_task: reader_task,
                })
            }
            nix::pty::ForkptyResult::Child => {
                // In child: exec the requested command
                let parts: Vec<&str> = cmd.split_whitespace().collect();
                if parts.is_empty() {
                    std::process::exit(1);
                }
                let prog = std::ffi::CString::new(parts[0])
                    .unwrap_or_else(|_| std::process::exit(1));
                let args: Vec<std::ffi::CString> = parts
                    .iter()
                    .map(|s| std::ffi::CString::new(*s).unwrap())
                    .collect();

                let _ = nix::unistd::execvp(&prog, &args);
                // If execvp returns, it failed
                let _ = nix::unistd::write(
                    unsafe { std::os::fd::BorrowedFd::borrow_raw(libc::STDERR_FILENO) },
                    b"openterm: failed to exec command\n",
                );
                std::process::exit(1);
            }
        }
    }

    /// Write data to the session's stdin (via the PTY master).
    pub fn write_stdin(&self, data: &[u8]) -> anyhow::Result<usize> {
        let fd = self
            .master_fd
            .as_ref()
            .context("session master fd already closed")?;
        let n = nix::unistd::write(fd, data)?;
        Ok(n)
    }

    /// Send a signal to the child process.
    pub fn send_signal(&self, sig: Signal) -> anyhow::Result<()> {
        nix_kill(self.child_pid, sig).context("failed to send signal")?;
        Ok(())
    }

    /// Resize the PTY window.
    pub fn resize(&self, cols: u16, rows: u16) -> anyhow::Result<()> {
        let fd = self
            .master_fd
            .as_ref()
            .context("session master fd already closed")?;
        let winsize = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe {
            if libc::ioctl(fd.as_raw_fd(), libc::TIOCSWINSZ, &winsize) < 0 {
                return Err(anyhow::anyhow!(
                    "TIOCSWINSZ ioctl failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        Ok(())
    }

    /// Get a cleaned, truncated snapshot of the session output.
    pub fn get_snapshot(
        &self,
        window: &crate::context::window::ContextWindow,
    ) -> String {
        let raw = self
            .output_buffer
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let cleaned = Sanitizer::clean(&raw);
        window.truncate(&cleaned)
    }

    /// Terminate the session: send SIGTERM, wait, SIGKILL, reap.
    #[allow(dead_code)]
    pub fn terminate(&mut self) -> anyhow::Result<()> {
        // Send SIGTERM
        let _ = self.send_signal(Signal::SIGTERM);
        // Wait up to 2 s
        std::thread::sleep(std::time::Duration::from_secs(2));
        // Force kill
        let _ = self.send_signal(Signal::SIGKILL);
        // Reap child
        let _ = wait::waitpid(self.child_pid, None);
        // Close master fd
        self.master_fd.take();
        tracing::info!(session_id = %self.id, "Session terminated");
        Ok(())
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        let _ = self.send_signal(Signal::SIGKILL);
        let _ = wait::waitpid(self.child_pid, Some(wait::WaitPidFlag::WNOHANG));
        // master_fd closed via Option<OwnedFd> drop
    }
}

// Safety: PtySession is Send + Sync because all interior mutability
// is protected by Arc<Mutex<>> and JoinHandle is Send+Sync for ().
// RawFd (i32) and Pid are plain integers.
