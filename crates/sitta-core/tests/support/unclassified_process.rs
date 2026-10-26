use anyhow::{ensure, Result};
 use std::io::Read;
 use std::os::fd::OwnedFd;
 use std::os::unix::net::UnixStream;
 use std::process::{Command, Stdio};
 use std::time::Duration;

// Create an unrelated orphan after the command's initial process snapshot.
// A private socket keeps it alive through shutdown and closes it on every exit
// path, without signalling a PID that could have been reused.
pub(super) struct UnclassifiedProcess(UnixStream);
impl UnclassifiedProcess {
    pub(super) fn start() -> Result<Self> {
        let (stream, child) = UnixStream::pair()?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut process = Self(stream);
        let status = Command::new("/usr/bin/python3")
            .args([
                "-B",
                "-c",
                r#"
import os, select, time
if os.fork():
    os._exit(0)
os.setsid()
deadline = time.monotonic() + 5
while os.getppid() != 1:
    if time.monotonic() > deadline:
        os._exit(1)
    time.sleep(.001)
os.write(1, b'R')
if select.select([0], [], [], 30)[0]:
    os.read(0, 1)
os._exit(0)
"#,
            ])
            .stdin(Stdio::from(OwnedFd::from(child.try_clone()?)))
            .stdout(Stdio::from(OwnedFd::from(child)))
            .stderr(Stdio::null())
            .status()?;
        ensure!(status.success(), "orphan launcher failed: {status}");
        let mut ready = [0];
        process.0.read_exact(&mut ready)?;
        ensure!(&ready == b"R", "orphan did not become ready");
        Ok(process)
    }

    pub(super) fn finish(mut self) -> Result<()> {
        self.0.shutdown(std::net::Shutdown::Write)?;
        ensure!(self.0.read(&mut [0])? == 0, "orphan did not exit");
        Ok(())
    }
}
impl Drop for UnclassifiedProcess {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Write);
        // Also clean up on assertion failure. The socket timeout bounds this wait.
        let _ = self.0.read(&mut [0]);
    }
}
