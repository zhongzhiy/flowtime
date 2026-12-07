use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::io::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cli::{BackgroundMode, FontPreset, TextEffect, ThemeName};
use crate::timer::{MonitorInfo, TimerSnapshot};

const IO_TIMEOUT: Duration = Duration::from_secs(5);
const AUTOSTART_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Errors produced by the Unix domain socket IPC server and client.
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("Flowtime daemon is already running")]
    AlreadyRunning,
    #[error("Flowtime daemon is not running")]
    NotRunning,
    #[error("Timed out waiting for Flowtime daemon to start")]
    Timeout,
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("IPC JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("IPC protocol error: {0}")]
    Protocol(String),
}

/// Commands sent from CLI / external clients to the Flowtime daemon over NDJSON IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcRequest {
    Flow { tag: Option<String> },
    Stopwatch { tag: Option<String> },
    Countdown { target_secs: u64, tag: Option<String> },
    Pomo { tag: Option<String> },
    Pause,
    Resume,
    Toggle,
    Next,
    Stop,
    Reset,
    SetTag { text: String },
    Show,
    Hide,
    ToggleVisibility,
    SetGhost { enabled: Option<bool> },
    SetBackground { mode: Option<BackgroundMode> },
    SetTheme { theme: ThemeName },
    SetEffect { effect: TextEffect },
    SetFont { font: FontPreset },
    SetOpacity { value: f32 },
    SwitchMonitor { target: String },
    ListMonitors,
    Status,
    Quit,
}

/// Combined timer and window status returned by `flowtime status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusSnapshot {
    #[serde(flatten)]
    pub timer: TimerSnapshot,
    pub visible: bool,
    pub ghost: bool,
    pub background: BackgroundMode,
    pub theme: ThemeName,
    #[serde(default)]
    pub effect: TextEffect,
    #[serde(default)]
    pub font: FontPreset,
    pub opacity: f32,
    pub monitor: Option<String>,
    pub compositor_backend: String,
}

/// Responses returned by the Flowtime daemon over NDJSON IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum IpcResponse {
    Ok,
    Status(StatusSnapshot),
    Monitors(Vec<MonitorInfo>),
    Message(String),
    Error(String),
}

/// Returns the default XDG runtime socket path (`$XDG_RUNTIME_DIR/flowtime.sock`).
pub fn default_socket_path() -> PathBuf {
    if let Some(base_dirs) = directories::BaseDirs::new() {
        if let Some(runtime_dir) = base_dirs.runtime_dir() {
            return runtime_dir.join("flowtime.sock");
        }
    }
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(runtime_dir).join("flowtime.sock");
    }
    std::env::temp_dir().join("flowtime.sock")
}

/// Non-blocking Unix domain socket server for the Flowtime daemon.
#[derive(Debug)]
pub struct IpcServer {
    socket_path: PathBuf,
    listener: UnixListener,
}

impl IpcServer {
    /// Binds a non-blocking Unix domain socket listener at `socket_path`.
    ///
    /// Returns [`IpcError::AlreadyRunning`] if an active daemon is already listening on
    /// `socket_path`, or removes a stale socket file before binding.
    pub fn bind(socket_path: &Path) -> Result<Self, IpcError> {
        if let Some(parent) = socket_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        if std::fs::symlink_metadata(socket_path).is_ok() {
            if UnixStream::connect(socket_path).is_ok() {
                return Err(IpcError::AlreadyRunning);
            }
            match std::fs::remove_file(socket_path) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(IpcError::Io(err)),
            }
        }

        let listener = UnixListener::bind(socket_path)?;
        listener.set_nonblocking(true)?;

        Ok(Self {
            socket_path: socket_path.to_path_buf(),
            listener,
        })
    }

    /// Returns a reference to the underlying non-blocking [`UnixListener`].
    pub fn listener(&self) -> &UnixListener {
        &self.listener
    }

    /// Returns the filesystem path of the bound Unix socket.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Attempts to accept one pending client connection and read a single NDJSON [`IpcRequest`].
    ///
    /// Returns `Ok(None)` if no connection is currently pending (`WouldBlock`), or if a client
    /// connected and immediately closed without sending data (e.g. a daemon liveness probe).
    pub fn try_accept_request(&self) -> Result<Option<(UnixStream, IpcRequest)>, IpcError> {
        loop {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    // Switch the accepted client stream to blocking with bounded timeouts so partial
                    // line reads do not spuriously fail with `WouldBlock` and stalled clients
                    // cannot wedge the daemon.
                    stream.set_nonblocking(false)?;
                    stream.set_read_timeout(Some(IO_TIMEOUT))?;
                    stream.set_write_timeout(Some(IO_TIMEOUT))?;

                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    let bytes_read = reader.read_line(&mut line)?;
                    if bytes_read == 0 {
                        // Treat 0-byte connect+close as a liveness probe (from `is_daemon_running`
                        // or `IpcServer::bind`) and check for the next pending connection.
                        continue;
                    }

                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                    if trimmed.is_empty() {
                        return Err(IpcError::Protocol("empty IPC request".to_string()));
                    }

                    let request: IpcRequest = serde_json::from_str(trimmed)?;
                    return Ok(Some((stream, request)));
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(err) => return Err(IpcError::Io(err)),
            }
        }
    }

    /// Serializes and writes a single NDJSON [`IpcResponse`] line to the client stream.
    pub fn send_response(mut stream: UnixStream, resp: &IpcResponse) -> Result<(), IpcError> {
        let mut line = serde_json::to_string(resp)?;
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        stream.flush()?;
        Ok(())
    }
}

impl AsRawFd for IpcServer {
    fn as_raw_fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }
}

impl AsFd for IpcServer {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.listener.as_fd()
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        if self.socket_path.exists() {
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }
}

/// Client helpers for communicating with a running Flowtime daemon over NDJSON IPC.
pub struct IpcClient;

impl IpcClient {
    /// Returns `true` if a live daemon is currently accepting connections on `socket_path`.
    pub fn is_daemon_running(socket_path: &Path) -> bool {
        socket_path.exists() && UnixStream::connect(socket_path).is_ok()
    }

    /// Sends one [`IpcRequest`] to the daemon at `socket_path` and awaits its [`IpcResponse`].
    pub fn send(socket_path: &Path, req: &IpcRequest) -> Result<IpcResponse, IpcError> {
        let mut stream = match UnixStream::connect(socket_path) {
            Ok(stream) => stream,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Err(IpcError::NotRunning);
            }
            Err(err) => return Err(IpcError::Io(err)),
        };

        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;

        let mut payload = serde_json::to_string(req)?;
        payload.push('\n');
        stream.write_all(payload.as_bytes())?;
        stream.flush()?;

        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        let bytes_read = reader.read_line(&mut line)?;
        if bytes_read == 0 {
            return Err(IpcError::Protocol(
                "daemon closed connection without sending a response".to_string(),
            ));
        }

        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        let response: IpcResponse = serde_json::from_str(trimmed)?;
        Ok(response)
    }

    /// Sends `req` to the daemon, automatically spawning `exe_path daemon` in the background if
    /// the daemon is not running and polling up to 2 seconds for it to become ready.
    pub fn send_or_autostart(
        socket_path: &Path,
        exe_path: &Path,
        req: &IpcRequest,
    ) -> Result<IpcResponse, IpcError> {
        match Self::send(socket_path, req) {
            Ok(resp) => Ok(resp),
            Err(IpcError::NotRunning) => {
                let _child = Command::new(exe_path)
                    .arg("daemon")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;

                let deadline = Instant::now() + AUTOSTART_TIMEOUT;
                loop {
                    std::thread::sleep(POLL_INTERVAL);
                    match Self::send(socket_path, req) {
                        Ok(resp) => return Ok(resp),
                        Err(IpcError::NotRunning) => {
                            if Instant::now() >= deadline {
                                return Err(IpcError::Timeout);
                            }
                        }
                        Err(err) => return Err(err),
                    }
                }
            }
            Err(err) => Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::{TimerPhase, TimerRunState};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tempfile::TempDir;

    fn sample_status() -> StatusSnapshot {
        StatusSnapshot {
            timer: TimerSnapshot {
                state: TimerRunState::Running,
                mode_name: "Flowtime".to_string(),
                phase: TimerPhase::Focus,
                tag: Some("写Rust".to_string()),
                display_time: "12:34".to_string(),
                elapsed_secs: 754,
                remaining_secs: None,
                progress: 0.56,
                cycle_label: None,
            },
            visible: true,
            ghost: false,
            background: BackgroundMode::Blur,
            theme: ThemeName::Obsidian,
            effect: TextEffect::Glow,
            font: FontPreset::Wallpoet,
            opacity: 0.72,
            monitor: Some("eDP-1".to_string()),
            compositor_backend: "wlr-layer-shell".to_string(),
        }
    }

    fn sample_monitors() -> Vec<MonitorInfo> {
        vec![
            MonitorInfo {
                name: "eDP-1".to_string(),
                width: 1920,
                height: 1080,
                scale: 1.5,
                active: true,
            },
            MonitorInfo {
                name: "HDMI-A-1".to_string(),
                width: 2560,
                height: 1440,
                scale: 1.0,
                active: false,
            },
        ]
    }

    #[test]
    fn roundtrip_status_set_ghost_list_monitors_and_quit() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("flowtime.sock");
        let server = IpcServer::bind(&sock_path).unwrap();
        assert_eq!(server.socket_path(), sock_path.as_path());
        assert!(IpcClient::is_daemon_running(&sock_path));

        let expected_status = sample_status();
        let expected_monitors = sample_monitors();

        let status_clone = expected_status.clone();
        let monitors_clone = expected_monitors.clone();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);

        let handle = std::thread::spawn(move || {
            let mut ghost_enabled = false;
            while !stop_clone.load(Ordering::Relaxed) {
                match server.try_accept_request().unwrap() {
                    Some((stream, req)) => match req {
                        IpcRequest::Status => {
                            let mut s = status_clone.clone();
                            s.ghost = ghost_enabled;
                            IpcServer::send_response(stream, &IpcResponse::Status(s)).unwrap();
                        }
                        IpcRequest::SetGhost { enabled } => {
                            ghost_enabled = enabled.unwrap_or(!ghost_enabled);
                            IpcServer::send_response(
                                stream,
                                &IpcResponse::Message(format!("ghost={ghost_enabled}")),
                            )
                            .unwrap();
                        }
                        IpcRequest::ListMonitors => {
                            IpcServer::send_response(
                                stream,
                                &IpcResponse::Monitors(monitors_clone.clone()),
                            )
                            .unwrap();
                        }
                        IpcRequest::Quit => {
                            IpcServer::send_response(stream, &IpcResponse::Ok).unwrap();
                            break;
                        }
                        other => panic!("unexpected request in test: {other:?}"),
                    },
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });

        let resp_status = IpcClient::send(&sock_path, &IpcRequest::Status).unwrap();
        assert_eq!(resp_status, IpcResponse::Status(expected_status.clone()));

        let resp_ghost =
            IpcClient::send(&sock_path, &IpcRequest::SetGhost { enabled: Some(true) }).unwrap();
        assert_eq!(resp_ghost, IpcResponse::Message("ghost=true".to_string()));

        let resp_monitors = IpcClient::send(&sock_path, &IpcRequest::ListMonitors).unwrap();
        assert_eq!(resp_monitors, IpcResponse::Monitors(expected_monitors));

        let resp_quit = IpcClient::send(&sock_path, &IpcRequest::Quit).unwrap();
        assert_eq!(resp_quit, IpcResponse::Ok);

        stop_flag.store(true, Ordering::Relaxed);
        handle.join().unwrap();
        assert!(!sock_path.exists());
    }

    #[test]
    fn bind_cleans_up_stale_socket() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("nested").join("stale.sock");

        // Create and immediately drop a raw UnixListener so the socket file stays behind.
        std::fs::create_dir_all(sock_path.parent().unwrap()).unwrap();
        {
            let _dead_listener = UnixListener::bind(&sock_path).unwrap();
        }
        assert!(sock_path.exists());
        assert!(!IpcClient::is_daemon_running(&sock_path));

        let server = IpcServer::bind(&sock_path).unwrap();
        assert!(IpcClient::is_daemon_running(&sock_path));
        drop(server);
        assert!(!sock_path.exists());
    }

    #[test]
    fn bind_detects_already_running_daemon() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("live.sock");

        let _live_server = IpcServer::bind(&sock_path).unwrap();
        let err = IpcServer::bind(&sock_path).unwrap_err();
        assert!(matches!(err, IpcError::AlreadyRunning));
    }

    #[test]
    fn client_reports_not_running_when_socket_missing() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("missing.sock");

        assert!(!IpcClient::is_daemon_running(&sock_path));
        let err = IpcClient::send(&sock_path, &IpcRequest::Status).unwrap_err();
        assert!(matches!(err, IpcError::NotRunning));
    }

    #[test]
    fn status_snapshot_flattens_timer_fields_for_waybar() {
        let snap = sample_status();
        let val = serde_json::to_value(&snap).unwrap();
        let obj = val.as_object().unwrap();

        assert_eq!(obj.get("state").and_then(|v| v.as_str()), Some("running"));
        assert_eq!(
            obj.get("mode_name").and_then(|v| v.as_str()),
            Some("Flowtime")
        );
        assert_eq!(obj.get("display_time").and_then(|v| v.as_str()), Some("12:34"));
        assert_eq!(obj.get("visible").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(obj.get("ghost").and_then(|v| v.as_bool()), Some(false));
        assert_eq!(obj.get("background").and_then(|v| v.as_str()), Some("blur"));
        assert_eq!(obj.get("theme").and_then(|v| v.as_str()), Some("obsidian"));
        assert_eq!(obj.get("effect").and_then(|v| v.as_str()), Some("glow"));
        assert_eq!(obj.get("font").and_then(|v| v.as_str()), Some("wallpoet"));
        assert_eq!(obj.get("monitor").and_then(|v| v.as_str()), Some("eDP-1"));
        assert_eq!(
            obj.get("compositor_backend").and_then(|v| v.as_str()),
            Some("wlr-layer-shell")
        );
        assert!(!obj.contains_key("timer"));
    }

    #[test]
    fn send_or_autostart_times_out_if_daemon_never_binds_socket() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("never_ready.sock");
        let err =
            IpcClient::send_or_autostart(&sock_path, Path::new("/bin/true"), &IpcRequest::Status)
                .unwrap_err();
        assert!(matches!(err, IpcError::Timeout));
    }

    #[test]
    fn all_ipc_requests_and_responses_roundtrip_json() {
        let requests = vec![
            IpcRequest::Flow {
                tag: Some("study".to_string()),
            },
            IpcRequest::Stopwatch { tag: None },
            IpcRequest::Countdown {
                target_secs: 1500,
                tag: Some("Rust".to_string()),
            },
            IpcRequest::Pomo { tag: None },
            IpcRequest::Pause,
            IpcRequest::Resume,
            IpcRequest::Toggle,
            IpcRequest::Next,
            IpcRequest::Stop,
            IpcRequest::Reset,
            IpcRequest::SetTag {
                text: "deep work".to_string(),
            },
            IpcRequest::Show,
            IpcRequest::Hide,
            IpcRequest::ToggleVisibility,
            IpcRequest::SetGhost { enabled: None },
            IpcRequest::SetBackground {
                mode: Some(BackgroundMode::Transparent),
            },
            IpcRequest::SetTheme {
                theme: ThemeName::Catppuccin,
            },
            IpcRequest::SetEffect {
                effect: TextEffect::Neon,
            },
            IpcRequest::SetFont {
                font: FontPreset::Jacquard,
            },
            IpcRequest::SetOpacity { value: 0.85 },
            IpcRequest::SwitchMonitor {
                target: "next".to_string(),
            },
            IpcRequest::ListMonitors,
            IpcRequest::Status,
            IpcRequest::Quit,
        ];
        for req in requests {
            let json = serde_json::to_string(&req).unwrap();
            let decoded: IpcRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, req);
        }

        let responses = vec![
            IpcResponse::Ok,
            IpcResponse::Status(sample_status()),
            IpcResponse::Monitors(sample_monitors()),
            IpcResponse::Message("updated".to_string()),
            IpcResponse::Error("invalid opacity".to_string()),
        ];
        for resp in responses {
            let json = serde_json::to_string(&resp).unwrap();
            let decoded: IpcResponse = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, resp);
        }
    }
}
