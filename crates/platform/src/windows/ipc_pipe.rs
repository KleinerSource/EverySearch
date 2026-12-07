//! Named Pipe IPC server & client (`\\.\pipe\everysearch-ipc`) for single-instance & `es.exe`.

use std::fs::OpenOptions;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use everysearch_engine::wide;
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT, WaitNamedPipeW,
};
use windows::core::PCWSTR;

use crate::ipc::{IPC_PIPE_NAME, IpcRequest, IpcResponse, read_frame, write_frame};

const PIPE_BUFFER: u32 = 64 * 1024;
const UNLIMITED_INSTANCES: u32 = 255;

/// Request handler implemented by `everysearch-app`.
pub type IpcHandler = Arc<dyn Fn(IpcRequest) -> IpcResponse + Send + Sync>;

/// Running IPC pipe listener; stopping on drop.
pub struct IpcServer {
    stop: Arc<AtomicBool>,
    pipe_name: String,
}

impl IpcServer {
    /// Starts listening on `pipe_name` (defaults to [`IPC_PIPE_NAME`]).
    pub fn start(pipe_name: impl Into<String>, handler: IpcHandler) -> Self {
        let pipe_name = pipe_name.into();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let name_bg = pipe_name.clone();
        crate::spawn_thread("everysearch-ipc-accept", move || {
            accept_loop(&name_bg, &stop_bg, &handler);
        });
        Self { stop, pipe_name }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake blocking ConnectNamedPipe by performing a quick dummy connect if needed.
        let _ = send_request_to(&self.pipe_name, &IpcRequest::Status, Duration::from_millis(50));
    }
}

fn accept_loop(pipe_name: &str, stop: &AtomicBool, handler: &IpcHandler) {
    let w_name = wide(pipe_name);
    while !stop.load(Ordering::Acquire) {
        // SAFETY: `w_name` is NUL-terminated.
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(w_name.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                UNLIMITED_INSTANCES,
                PIPE_BUFFER,
                PIPE_BUFFER,
                0,
                None,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            log::warn!("everysearch-ipc CreateNamedPipeW failed");
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        // SAFETY: `handle` is a valid newly created pipe handle.
        let connected = unsafe { ConnectNamedPipe(handle, None) };
        let ok = connected.is_ok()
            || windows::core::Error::from_thread().code() == ERROR_PIPE_CONNECTED.to_hresult();
        if !ok || stop.load(Ordering::Acquire) {
            // SAFETY: `handle` is valid and unused on error/shutdown.
            let _ = unsafe { CloseHandle(handle) };
            continue;
        }
        let h = Arc::clone(handler);
        let raw_handle = handle.0 as usize;
        crate::spawn_thread("everysearch-ipc-client", move || {
            handle_client(HANDLE(raw_handle as *mut std::ffi::c_void), &h);
        });
    }
}

fn handle_client(handle: HANDLE, handler: &IpcHandler) {
    // SAFETY: `handle` is an open connected pipe handle; File closes it on drop.
    let mut file = unsafe { std::fs::File::from_raw_handle(handle.0) };
    while let Ok(req) = read_frame::<IpcRequest>(&mut file) {
        let resp = handler(req);
        if write_frame(&mut file, &resp).is_err() {
            break;
        }
    }
    // SAFETY: disconnects client before File::drop closes handle.
    let _ = unsafe { DisconnectNamedPipe(handle) };
}

/// Sends a single request to the running EverySearch instance on the default IPC pipe.
pub fn send_request(req: &IpcRequest, timeout: Duration) -> io::Result<IpcResponse> {
    send_request_to(IPC_PIPE_NAME, req, timeout)
}

/// Sends a single request to a named IPC pipe.
pub fn send_request_to(
    pipe_name: &str,
    req: &IpcRequest,
    timeout: Duration,
) -> io::Result<IpcResponse> {
    let w_name: Vec<u16> = std::ffi::OsStr::new(pipe_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ms = u32::try_from(timeout.as_millis()).unwrap_or(5000).max(1);
    // SAFETY: `w_name` is NUL-terminated.
    let _ = unsafe { WaitNamedPipeW(PCWSTR(w_name.as_ptr()), ms) };
    let mut file = OpenOptions::new().read(true).write(true).open(pipe_name)?;
    write_frame(&mut file, req)?;
    read_frame(&mut file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_server_and_client_round_trip() {
        let pipe = format!(r"\\.\pipe\everysearch-ipc-test.{}", std::process::id());
        let server = IpcServer::start(
            pipe.clone(),
            Arc::new(|req| match req {
                IpcRequest::Status => IpcResponse::Status {
                    count: Some(1234),
                    scanning: None,
                    live: true,
                },
                _ => IpcResponse::Ack,
            }),
        );
        std::thread::sleep(Duration::from_millis(40));
        let resp = send_request_to(&pipe, &IpcRequest::Status, Duration::from_secs(2)).unwrap();
        assert_eq!(
            resp,
            IpcResponse::Status {
                count: Some(1234),
                scanning: None,
                live: true
            }
        );
        drop(server);
    }
}
