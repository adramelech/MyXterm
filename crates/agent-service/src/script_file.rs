//! Reading the one file an agent's command runs, over MyXterm's own SFTP channel (design MCP_SCRIPT_FILES 5).
//!
//! Read-only, one regular file, at most [`limits::SCRIPT_MAX`] bytes and [`limits::SCRIPT_READ`] in all. Nothing of
//! the server's own words leaves this module: failures are a fixed list, and the resolved path is text from the host
//! that its users sanitise.

use myxterm_agent_policy::approval::FileBinding;
use myxterm_agent_policy::rules::limits;
use myxterm_mcp::wire::ErrorCode;
use myxterm_ssh::Connection;
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::StatusCode;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::io::AsyncReadExt;

/// One read of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFile {
    pub binding: FileBinding,
    /// Seconds since 1970, as the host says; for display only.
    pub modified: Option<u32>,
    /// Exactly the bytes that were hashed.
    pub bytes: Arc<[u8]>,
}

/// Why there is no reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// The host offers no SFTP on this sign-in.
    NoSftp,
    NotFound,
    Denied,
    /// A folder, a device, a pipe.
    NotAFile,
    TooLarge,
    Timeout,
    Other,
    /// The check could not sign in (never from a run: that ends with its own error).
    SignIn(ErrorCode),
}

impl ReadError {
    /// Its name in the audit log.
    pub fn key(self) -> &'static str {
        match self {
            ReadError::NoSftp => "no_sftp",
            ReadError::NotFound => "not_found",
            ReadError::Denied => "denied",
            ReadError::NotAFile => "not_a_file",
            ReadError::TooLarge => "too_large",
            ReadError::Timeout => "timeout",
            ReadError::Other => "other",
            ReadError::SignIn(_) => "sign_in",
        }
    }

    /// Reading again on this profile would fail, or cost its whole time limit, again.
    pub fn no_use_trying_again(self) -> bool {
        matches!(self, ReadError::NoSftp | ReadError::Timeout)
    }
}

impl From<SftpError> for ReadError {
    fn from(e: SftpError) -> ReadError {
        match e {
            SftpError::Status(s) => match s.status_code {
                StatusCode::NoSuchFile => ReadError::NotFound,
                StatusCode::PermissionDenied => ReadError::Denied,
                _ => ReadError::Other,
            },
            SftpError::Timeout => ReadError::Timeout,
            _ => ReadError::Other,
        }
    }
}

/// Reads `target` on `conn`. The SFTP channel is closed before this returns.
pub async fn read(conn: &Connection, target: &str) -> Result<ScriptFile, ReadError> {
    let work = async {
        // Only the host's own refusal is remembered; a connection that ended says nothing about SFTP.
        let sftp = conn.open_sftp().await.map_err(|e| match e {
            myxterm_ssh::Error::SftpUnavailable(_) if !conn.is_closed() => ReadError::NoSftp,
            _ => ReadError::Other,
        })?;
        let r = read_on(&sftp, target).await;
        let _ = sftp.close().await;
        r
    };
    tokio::time::timeout(limits::SCRIPT_READ, work)
        .await
        .unwrap_or(Err(ReadError::Timeout))
}

async fn read_on(sftp: &SftpSession, target: &str) -> Result<ScriptFile, ReadError> {
    let real = sftp.canonicalize(target).await?;
    // Before opening: a pipe would block the server's open, a device could do anything.
    if !sftp.metadata(real.clone()).await?.is_regular() {
        return Err(ReadError::NotAFile);
    }
    let mut file = sftp.open(real.clone()).await?;
    // Of the opened file itself, not of whatever has the name now.
    let meta = file.metadata().await?;
    if !meta.is_regular() {
        return Err(ReadError::NotAFile);
    }
    if meta.size.is_some_and(|s| s > limits::SCRIPT_MAX as u64) {
        return Err(ReadError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(meta.size.unwrap_or(0) as usize);
    // The size is the host's word: read to the end, one byte past the limit at most.
    (&mut file)
        .take(limits::SCRIPT_MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| ReadError::Other)?;
    let _ = file.close().await;
    if bytes.len() > limits::SCRIPT_MAX {
        return Err(ReadError::TooLarge);
    }
    Ok(ScriptFile {
        binding: FileBinding {
            real_path: String::from_utf8_lossy(real.as_bytes()).into_owned(),
            sha256: Sha256::digest(&bytes).into(),
            size: bytes.len() as u64,
        },
        modified: meta.mtime,
        bytes: bytes.into(),
    })
}
