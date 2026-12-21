//! One capture per inherited stdio pair. Only the caller knows the final destination.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    target: RecordingTarget,
    output: PathBuf,
    max_seconds: u32,
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Displays(Result<Vec<u32>, String>),
    Rejected(String),
    Unknown(String),
    Progress {
        state: RecordingState,
        duration_ms: u64,
        bytes: u64,
        reason: String,
    },
}

fn line(input: &mut impl BufRead) -> io::Result<String> {
    let mut s = String::new();
    input.take(65537).read_line(&mut s)?;
    if !s.ends_with('\n') || s.len() > 65536 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid or disconnected recording stream",
        ));
    }
    s.pop();
    Ok(s)
}

pub fn serve_recording(on_rejection: impl FnOnce()) -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut send = |reply: Reply| -> io::Result<()> {
        writeln!(output, "{}", serde_json::to_string(&reply)?)?;
        output.flush()
    };
    let request = line(&mut input)?;
    if request == "displays" {
        return send(Reply::Displays(displays()));
    }
    let start: Start = serde_json::from_str(&request)?;
    let session = match RecordingSession::start_with_lease(
        start.target,
        &start.output,
        start.max_seconds,
        Arc::new(AtomicBool::new(false)),
        None,
    ) {
        Ok(s) => s,
        Err(Rejected(e)) => {
            on_rejection();
            return send(Reply::Rejected(e));
        }
        Err(Unknown(e)) => return send(Reply::Unknown(e)),
    };
    let mut status = session.status();
    loop {
        send(Reply::Progress {
            state: status.state,
            duration_ms: status.duration_ms,
            bytes: status.bytes,
            reason: status.reason,
        })?;
        match line(&mut input)?.as_str() {
            "status" => status = session.status(),
            "stop" => {
                let s = session.stop();
                return send(Reply::Progress {
                    state: s.state,
                    duration_ms: s.duration_ms,
                    bytes: s.bytes,
                    reason: s.reason,
                });
            }

            _ => return Err(io::Error::other("invalid recording command")),
        }
    }
}

pub(super) struct Remote {
    child: Child,
    stream: BufReader<UnixStream>,
}

impl Remote {
    fn spawn(host: &Path) -> io::Result<Self> {
        let (local, peer) = UnixStream::pair()?;
        local.set_write_timeout(Some(Duration::from_secs(2)))?;
        let child = Command::new(host)
            .arg("__record")
            .stdin(Stdio::from(OwnedFd::from(peer.try_clone()?)))
            .stdout(Stdio::from(OwnedFd::from(peer)))
            .spawn()?;
        Ok(Self {
            child,
            stream: BufReader::new(local),
        })
    }

    fn request(&mut self, command: &str, seconds: u64) -> io::Result<Reply> {
        self.stream
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(seconds)))?;
        writeln!(self.stream.get_mut(), "{command}")?;
        Ok(serde_json::from_str(&line(&mut self.stream)?)?)
    }

    pub(super) fn begin(
        host: &Path,
        target: RecordingTarget,
        output: &Path,
        max_seconds: u32,
        cancel: &AtomicBool,
    ) -> Result<Capture, RecordingStartError> {
        let request = serde_json::to_string(&Start {
            target,
            output: output.to_owned(),
            max_seconds,
        })
        .map_err(|e| Rejected(e.to_string()))?;
        let mut remote = Self::spawn(host)
            .map_err(|e| Rejected(format!("cannot launch recording host: {e}")))?;
        if cancel.load(Ordering::Acquire) {
            return Err(Rejected("recording startup cancelled".into()));
        }
        match remote
            .request(&request, 24)
            .map_err(|e| Unknown(format!("Companion recording startup failed: {e}")))?
        {
            Reply::Rejected(e) => Err(Rejected(e)),
            Reply::Unknown(e) => Err(Unknown(e)),
            Reply::Progress {
                state: RecordingState::Recording,
                ..
            } if !cancel.load(Ordering::Acquire) => Ok(Capture::Companion(remote)),
            _ => Err(Unknown("recording startup interrupted".into())),
        }
    }

    pub(super) fn check(&mut self) -> (u64, u64, Option<String>) {
        match self.request("status", 2) {
            Ok(Reply::Progress {
                state,
                duration_ms,
                bytes,
                reason,
            }) => (
                duration_ms,
                bytes,
                (!matches!(
                    state,
                    RecordingState::Recording
                        | RecordingState::Stopping
                        | RecordingState::Completed
                ))
                .then_some(reason),
            ),
            _ => (0, 0, Some("lost Companion recording status".into())),
        }
    }

    pub(super) fn finish(mut self, interrupted: &mut bool) -> Option<String> {
        match self.request("stop", 19) {
            Ok(Reply::Progress {
                state: RecordingState::Completed,
                ..
            }) => None,
            Ok(Reply::Progress {
                state: RecordingState::Partial,
                ..
            }) => {
                *interrupted = true;
                None
            }
            Ok(Reply::Progress { reason, .. }) => Some(reason),
            _ => Some("Companion did not confirm finalization".into()),
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        // EOF asks the host to discard an unfinished capture. Bound cleanup if it stalls.
        let _ = self.stream.get_ref().shutdown(std::net::Shutdown::Write);
        if self
            .stream
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(2)))
            .is_ok()
        {
            let _ = self.stream.read(&mut [0u8; 1]);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn host_displays(host: &Path) -> Result<Vec<u32>, String> {
    let mut remote = Remote::spawn(host).map_err(|e| e.to_string())?;
    match remote.request("displays", 5).map_err(|e| e.to_string())? {
        Reply::Displays(result) => result,
        _ => Err("invalid Companion display response".into()),
    }
}
