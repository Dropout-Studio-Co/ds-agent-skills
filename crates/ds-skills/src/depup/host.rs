//! The injectable boundary for toolchain and network access.
//!
//! Production uses [`RealHost`]; tests substitute a fake so registry calls and
//! toolchain subprocesses stay offline and deterministic. Every path that
//! shells out to npm/pnpm/yarn/bun/cargo/go/uv goes through [`Host::run`], and
//! every `shutil.which` lookup goes through [`Host::which`].

use std::fs;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::task_protocol::{self, CmdResult};

/// Toolchain and network access used by the dependency helpers.
pub trait Host: Send + Sync {
    /// `shutil.which(name)`.
    fn which(&self, name: &str) -> Option<PathBuf>;
    /// `subprocess.run(..., capture_output=True, text=True)`.
    fn run(
        &self,
        argv: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
        env: Option<&[(&str, &str)]>,
        input: Option<&str>,
    ) -> CmdResult;
    /// `socket.create_connection((host, port), timeout=...)`.
    fn network_ok(&self, host: &str, port: u16, timeout: Duration) -> bool;
}

/// The real machine.
pub struct RealHost;

impl Host for RealHost {
    fn which(&self, name: &str) -> Option<PathBuf> {
        which(name)
    }

    fn run(
        &self,
        argv: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
        env: Option<&[(&str, &str)]>,
        input: Option<&str>,
    ) -> CmdResult {
        task_protocol::run_cmd(argv, cwd, timeout, env, input)
    }

    fn network_ok(&self, host: &str, port: u16, timeout: Duration) -> bool {
        let Ok(addresses) = (host, port).to_socket_addrs() else {
            return false;
        };
        for address in addresses {
            if TcpStream::connect_timeout(&address, timeout).is_ok() {
                return true;
            }
        }
        false
    }
}

/// `shutil.which`: PATH lookup with an executable-bit check.
pub fn which(name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        let candidate = Path::new(name);
        return is_executable(candidate).then(|| candidate.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// `socket.gethostname()` without libc: the login shell/scutil environment or
/// `/etc/hostname`, which is what the mutation-lock payload records.
pub fn hostname() -> String {
    for key in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(value) = std::env::var(key)
            && !value.is_empty()
        {
            return value;
        }
    }
    if let Ok(text) = fs::read_to_string("/etc/hostname")
        && let Some(line) = text.lines().find(|line| !line.trim().is_empty())
    {
        return line.trim().to_string();
    }
    "localhost".to_string()
}
