//! Application IPC protocol (`\\.\pipe\everysearch-ipc`) shared by single-instance activation and `es.exe`.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Pipe name for the running EverySearch desktop app.
pub const IPC_PIPE_NAME: &str = r"\\.\pipe\everysearch-ipc";

/// Maximum IPC message payload size (64 MiB for large CLI result sets).
pub const MAX_IPC_FRAME: usize = 64 * 1024 * 1024;

/// Request sent to the running EverySearch instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpcRequest {
    /// Bring the main window (or quick launcher) to front, optionally pre-filling search query.
    Activate {
        /// Optional search text to populate.
        query: Option<String>,
        /// Open quick launcher instead of main window.
        launcher: bool,
    },
    /// Query the live index + overlay.
    Search {
        /// Everything query text.
        query: String,
        /// Optional offset into sorted results.
        offset: usize,
        /// Maximum items to return (`None` = all).
        limit: Option<usize>,
        /// Sort column (`"name"`, `"path"`, `"ext"`, `"size"`, `"dm"`).
        sort: String,
        /// Descending order.
        desc: bool,
        /// Case-sensitive default.
        case_sensitive: bool,
        /// Whole-word default.
        whole_word: bool,
        /// Match full path default.
        match_path: bool,
        /// Regex default.
        regex: bool,
        /// Include hidden items.
        show_hidden: bool,
    },
    /// Query current index status.
    Status,
    /// Trigger an index rebuild.
    Rebuild,
    /// Request the resident desktop process to exit cleanly (used by Setup/updater).
    Quit,
}

/// One matched entry returned over IPC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcHit {
    /// Full path.
    pub path: String,
    /// Leaf filename.
    pub name: String,
    /// True for directories.
    pub is_dir: bool,
    /// Byte size (0 for directories).
    pub size: u64,
    /// Unix modification timestamp in seconds (0 if unknown).
    pub modified_secs: u64,
    /// Windows attributes bitmask.
    pub attrs: u32,
}

/// Response from the running EverySearch instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IpcResponse {
    /// Acknowledgement for `Activate` / `Rebuild`.
    Ack,
    /// Search results.
    SearchResults {
        /// Total matched count before `offset`/`limit`.
        total: usize,
        /// Query execution time in microseconds.
        elapsed_us: u64,
        /// Slice of hits.
        hits: Vec<IpcHit>,
    },
    /// Current indexing status.
    Status {
        /// Total indexed items (`None` if initial scan still empty).
        count: Option<usize>,
        /// Items scanned so far if scanning.
        scanning: Option<usize>,
        /// True if any drive is backed by live NTFS/ReFS USN journal.
        live: bool,
    },
    /// Error message.
    Error(String),
}

/// Writes a 4-byte little-endian length-prefixed JSON frame.
pub fn write_frame<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let payload = serde_json::to_vec(msg).map_err(io::Error::other)?;
    let len = u32::try_from(payload.len()).map_err(io::Error::other)?;
    if payload.len() > MAX_IPC_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "IPC frame too large"));
    }
    w.write_all(&len.to_le_bytes())?;
    w.write_all(&payload)?;
    w.flush()
}

/// Reads a 4-byte little-endian length-prefixed JSON frame.
pub fn read_frame<T: for<'de> Deserialize<'de>>(r: &mut impl Read) -> io::Result<T> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_IPC_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "IPC frame exceeds limit"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    serde_json::from_slice(&buf).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_frames_round_trip() {
        let req = IpcRequest::Search {
            query: "ext:rs !target\\".into(),
            offset: 0,
            limit: Some(50),
            sort: "name".into(),
            desc: false,
            case_sensitive: false,
            whole_word: false,
            match_path: false,
            regex: false,
            show_hidden: false,
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &req).unwrap();
        let decoded: IpcRequest = read_frame(&mut buf.as_slice()).unwrap();
        assert_eq!(decoded, req);

        let resp = IpcResponse::SearchResults {
            total: 1,
            elapsed_us: 420,
            hits: vec![IpcHit {
                path: r"C:\work\main.rs".into(),
                name: "main.rs".into(),
                is_dir: false,
                size: 123,
                modified_secs: 1_700_000_000,
                attrs: 0x20,
            }],
        };
        let mut rbuf = Vec::new();
        write_frame(&mut rbuf, &resp).unwrap();
        let rdec: IpcResponse = read_frame(&mut rbuf.as_slice()).unwrap();
        assert_eq!(rdec, resp);
    }
}
