//! Minimal HTTPS GET client over Windows WinHTTP (inherits system TLS & proxy settings).

use std::borrow::Cow;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use everysearch_engine::wide;
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::PCWSTR;

use crate::http::HttpError;

struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn new(raw: *mut core::ffi::c_void) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: `self.0` was returned by WinHttpOpen/Connect/OpenRequest and not yet closed.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

#[derive(Debug, PartialEq, Eq)]
struct HttpsUrl<'a> {
    host: &'a str,
    port: u16,
    path: Cow<'a, str>,
}

fn parse_https_url(url: &str) -> Result<HttpsUrl<'_>, HttpError> {
    if url.starts_with("http://") {
        return Err(HttpError::NotHttps {
            url: url.to_owned(),
        });
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err(HttpError::BadUrl {
            url: url.to_owned(),
        });
    };
    let rest = rest.split_once('#').map_or(rest, |(before, _)| before);
    let (authority, tail) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let path = match tail.as_bytes().first() {
        None => Cow::Borrowed("/"),
        Some(b'/') => Cow::Borrowed(tail),
        Some(_) => Cow::Owned(format!("/{tail}")),
    };
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let Some((host, tail)) = v6.split_once(']') else {
            return Err(HttpError::BadUrl {
                url: url.to_owned(),
            });
        };
        (host, tail.strip_prefix(':'))
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, Some(p))
    } else {
        (authority, None)
    };
    if host.is_empty() {
        return Err(HttpError::BadUrl {
            url: url.to_owned(),
        });
    }
    let port = match port {
        Some(p) => p.parse().map_err(|_e| HttpError::BadUrl {
            url: url.to_owned(),
        })?,
        None => 443,
    };
    Ok(HttpsUrl { host, port, path })
}

struct OpenRequest {
    request: Handle,
    _connect: Handle,
    _session: Handle,
}

impl OpenRequest {
    fn start(url: &str, user_agent: &str, accept: Option<&str>) -> Result<Self, HttpError> {
        let parsed = parse_https_url(url)?;
        let w_agent = wide(user_agent);
        // SAFETY: `w_agent` is NUL-terminated and outlives the call.
        let session_raw = unsafe {
            WinHttpOpen(
                PCWSTR(w_agent.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        let session = Handle::new(session_raw)
            .ok_or_else(|| HttpError::System(windows::core::Error::from_thread().to_string()))?;

        // SAFETY: `session.0` is a valid WinHTTP session handle.
        let _ = unsafe { WinHttpSetTimeouts(session.0, 10_000, 15_000, 30_000, 60_000) };

        let w_host = wide(parsed.host);
        // SAFETY: `session.0` is valid and `w_host` is NUL-terminated.
        let connect_raw = unsafe { WinHttpConnect(session.0, PCWSTR(w_host.as_ptr()), parsed.port, 0) };
        let connect = Handle::new(connect_raw)
            .ok_or_else(|| HttpError::System(windows::core::Error::from_thread().to_string()))?;

        let w_get = wide("GET");
        let w_path = wide(&*parsed.path);
        // SAFETY: `connect.0` is valid and wide strings are NUL-terminated.
        let req_raw = unsafe {
            WinHttpOpenRequest(
                connect.0,
                PCWSTR(w_get.as_ptr()),
                PCWSTR(w_path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        let request = Handle::new(req_raw)
            .ok_or_else(|| HttpError::System(windows::core::Error::from_thread().to_string()))?;

        if let Some(acc) = accept {
            let line: Vec<u16> = format!("Accept: {acc}\r\n").encode_utf16().collect();
            // SAFETY: `request.0` is valid and `line` is valid for its full slice length.
            let _ = unsafe { WinHttpAddRequestHeaders(request.0, &line, WINHTTP_ADDREQ_FLAG_ADD) };
        }

        // SAFETY: `request.0` is valid; sends an empty GET request.
        unsafe { WinHttpSendRequest(request.0, None, None, 0, 0, 0) }
            .map_err(|e| HttpError::System(e.to_string()))?;
        // SAFETY: `request.0` is valid and sent; receives response headers.
        unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) }
            .map_err(|e| HttpError::System(e.to_string()))?;

        Ok(Self {
            request,
            _connect: connect,
            _session: session,
        })
    }

    fn query_u32(&self, flags: u32) -> Option<u32> {
        let mut value = 0u32;
        let mut size = u32::try_from(size_of::<u32>()).unwrap_or(4);
        // SAFETY: `self.request.0` is valid and `value` holds 4 writable bytes matching `size`.
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                flags,
                PCWSTR::null(),
                Some((&raw mut value).cast()),
                &raw mut size,
                std::ptr::null_mut(),
            )
        }
        .ok()
        .map(|()| value)
    }

    fn status(&self) -> Result<u32, HttpError> {
        self.query_u32(WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER)
            .ok_or_else(|| HttpError::System("missing HTTP status code".to_owned()))
    }

    fn content_length(&self) -> Option<u64> {
        self.query_u32(WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER)
            .map(u64::from)
    }

    fn read_chunk(&self, buf: &mut [u8]) -> Result<usize, HttpError> {
        let mut read = 0u32;
        // SAFETY: `self.request.0` is valid and `buf` is writable for `buf.len()` bytes.
        unsafe {
            WinHttpReadData(
                self.request.0,
                buf.as_mut_ptr().cast(),
                u32::try_from(buf.len()).unwrap_or(u32::MAX),
                &raw mut read,
            )
        }
        .map_err(|e| HttpError::System(e.to_string()))?;
        Ok(read as usize)
    }
}

/// Performs a blocking HTTPS GET and returns the UTF-8 response body.
pub fn https_get_text(
    url: &str,
    user_agent: &str,
    accept: Option<&str>,
) -> Result<String, HttpError> {
    let req = OpenRequest::start(url, user_agent, accept)?;
    let status = req.status()?;
    if status != 200 {
        return Err(HttpError::Status(status));
    }
    let mut body = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = req.read_chunk(&mut buf)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
    }
    Ok(String::from_utf8(body)?)
}

/// Downloads an HTTPS resource to `dest`, reporting `(bytes_done, total_bytes)`.
pub fn https_download_file(
    url: &str,
    user_agent: &str,
    dest: &Path,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<u64, HttpError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let req = OpenRequest::start(url, user_agent, None)?;
    let status = req.status()?;
    if status != 200 {
        return Err(HttpError::Status(status));
    }
    let total = req.content_length();
    let mut file = std::fs::File::create(dest)?;
    let mut done = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(HttpError::Cancelled);
        }
        let n = req.read_chunk(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        done += n as u64;
        on_progress(done, total);
    }
    file.flush()?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_https_urls_and_rejects_http() {
        assert!(matches!(
            parse_https_url("http://example.com/a"),
            Err(HttpError::NotHttps { .. })
        ));
        let u = parse_https_url("https://api.github.com/repos/a/b/releases/latest?foo=1").unwrap();
        assert_eq!(u.host, "api.github.com");
        assert_eq!(u.port, 443);
        assert_eq!(u.path, "/repos/a/b/releases/latest?foo=1");
    }
}
