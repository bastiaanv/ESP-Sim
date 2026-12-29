//! Non-invasive USB Serial/JTAG JSON-Lines client for detecting running
//! ESP-Sim boards and triggering LED identification without resetting them.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use espsim_core::capabilities::Chip;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningBoardInfo {
    pub chip: Option<Chip>,
    pub firmware_version: Option<String>,
    pub pump: Option<String>,
    pub ip: Option<String>,
    pub supports_identify: bool,
}

#[cfg(unix)]
mod unix_impl {
    use std::ffi::CString;
    use std::time::{Duration, Instant};

    use espsim_core::capabilities::Chip;
    use serde_json::Value;

    use super::RunningBoardInfo;

    struct Fd(libc::c_int);

    impl Drop for Fd {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }

    fn open_raw(port: &str) -> Option<Fd> {
        let cpath = CString::new(port).ok()?;
        let fd = unsafe {
            libc::open(
                cpath.as_ptr(),
                libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            return None;
        }
        let guard = Fd(fd);
        unsafe {
            let mut tio: libc::termios = core::mem::zeroed();
            if libc::tcgetattr(guard.0, &mut tio) != 0 {
                return None;
            }
            libc::cfmakeraw(&mut tio);
            let _ = libc::cfsetispeed(&mut tio, libc::B115200);
            let _ = libc::cfsetospeed(&mut tio, libc::B115200);
            tio.c_cflag |= libc::CLOCAL | libc::CREAD;
            tio.c_cflag &= !(libc::CSIZE | libc::PARENB | libc::CSTOPB);
            tio.c_cflag |= libc::CS8;
            tio.c_cc[libc::VMIN] = 0;
            tio.c_cc[libc::VTIME] = 0;
            // Deliberately do NOT toggle DTR/RTS so running boards stay up.
            if libc::tcsetattr(guard.0, libc::TCSANOW, &tio) != 0 {
                return None;
            }
            let _ = libc::tcflush(guard.0, libc::TCIFLUSH);
        }
        Some(guard)
    }

    fn write_all(fd: libc::c_int, data: &[u8], timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut off = 0usize;
        while off < data.len() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let n = unsafe {
                libc::write(
                    fd,
                    data[off..].as_ptr() as *const libc::c_void,
                    data.len() - off,
                )
            };
            if n > 0 {
                off += n as usize;
                continue;
            }
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::EAGAIN || err == libc::EWOULDBLOCK || err == libc::EINTR {
                let mut pfd = libc::pollfd {
                    fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                let wait_ms = remaining.as_millis().min(50) as libc::c_int;
                unsafe {
                    libc::poll(&mut pfd, 1, wait_ms);
                }
                continue;
            }
            return false;
        }
        true
    }

    fn rpc(
        fd: libc::c_int,
        id: u64,
        cmd: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Option<Value> {
        let mut msg = serde_json::json!({ "id": id, "cmd": cmd });
        if let Some(p) = params {
            msg["params"] = p;
        }
        let mut line = serde_json::to_vec(&msg).ok()?;
        line.push(b'\n');
        if !write_all(fd, &line, Duration::from_millis(200)) {
            return None;
        }

        let deadline = Instant::now() + timeout;
        let mut buf = Vec::with_capacity(512);
        let mut chunk = [0u8; 256];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let wait_ms = remaining.as_millis().min(50) as libc::c_int;
            let pr = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
            if pr <= 0 {
                continue;
            }
            let n = unsafe { libc::read(fd, chunk.as_mut_ptr() as *mut libc::c_void, chunk.len()) };
            if n <= 0 {
                let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if err == libc::EAGAIN || err == libc::EWOULDBLOCK || err == libc::EINTR {
                    continue;
                }
                return None;
            }
            buf.extend_from_slice(&chunk[..n as usize]);
            if buf.len() > 16_384 {
                buf.drain(..buf.len() - 4096);
            }
            while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                let raw: Vec<u8> = buf.drain(..=pos).collect();
                let Ok(text) = core::str::from_utf8(&raw) else {
                    continue;
                };
                let trimmed = text.trim();
                if !trimmed.starts_with('{') {
                    continue;
                }
                let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if obj.get("id").and_then(Value::as_u64) == Some(id) {
                    return Some(obj);
                }
            }
        }
    }

    fn parse_chip_str(s: &str) -> Option<Chip> {
        let low = s.to_ascii_lowercase();
        if low.contains("s3") {
            Some(Chip::Esp32S3)
        } else if low.contains("c3") {
            Some(Chip::Esp32C3)
        } else {
            None
        }
    }

    pub fn probe_running_board(port: &str) -> Option<RunningBoardInfo> {
        let fd = open_raw(port)?;
        let hello = rpc(fd.0, 1, "hello", None, Duration::from_millis(450))?;
        if hello.get("ok").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let data = hello.get("data")?;
        let caps = data.get("capabilities")?;
        let chip = caps
            .get("chip")
            .and_then(Value::as_str)
            .and_then(parse_chip_str);
        let firmware_version = caps
            .get("firmware_version")
            .and_then(Value::as_str)
            .map(String::from);
        let supports_identify = data
            .get("commands")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("board.identify")));

        let (mut pump, mut ip) = (None, None);
        if let Some(status) = rpc(fd.0, 2, "settings.status", None, Duration::from_millis(350)) {
            if status.get("ok").and_then(Value::as_bool) == Some(true) {
                if let Some(sd) = status.get("data") {
                    pump = sd
                        .get("pumpName")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    ip = sd
                        .get("ip")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                }
            }
        }

        Some(RunningBoardInfo {
            chip,
            firmware_version,
            pump,
            ip,
            supports_identify,
        })
    }

    pub fn send_identify(port: &str, blinks: u8, duration_s: u8, color: Option<&str>) -> bool {
        let Some(fd) = open_raw(port) else {
            return false;
        };
        let mut params = serde_json::json!({
            "blinks": blinks,
            "duration_s": duration_s,
        });
        if let Some(c) = color {
            params["color"] = Value::String(c.to_string());
        }
        rpc(
            fd.0,
            3,
            "board.identify",
            Some(params),
            Duration::from_millis(450),
        )
        .and_then(|v| v.get("ok").and_then(Value::as_bool))
            == Some(true)
    }
}

#[cfg(unix)]
pub use unix_impl::{probe_running_board, send_identify};

#[cfg(not(unix))]
pub fn probe_running_board(_port: &str) -> Option<RunningBoardInfo> {
    None
}

#[cfg(not(unix))]
pub fn send_identify(_port: &str, _blinks: u8, _duration_s: u8, _color: Option<&str>) -> bool {
    false
}
