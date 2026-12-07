//! HTTPS GET error types for platform HTTP requests.

/// Errors returned by [`crate::windows::http`] requests.
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    /// Only `https://` URLs are permitted.
    #[error("only https URLs are supported: {url}")]
    NotHttps {
        /// Rejected URL.
        url: String,
    },
    /// URL could not be parsed.
    #[error("invalid URL: {url}")]
    BadUrl {
        /// Rejected URL.
        url: String,
    },
    /// Windows WinHTTP failure.
    #[error("HTTP error: {0}")]
    System(String),
    /// Server responded with non-200 HTTP status.
    #[error("HTTP {0}")]
    Status(u32),
    /// Writing response to disk failed.
    #[error("I/O error: {0}")]
    Write(#[from] std::io::Error),
    /// Response body was not valid UTF-8 text.
    #[error("invalid UTF-8 response: {0}")]
    NotText(#[from] std::string::FromUtf8Error),
    /// Download was cancelled by caller.
    #[error("cancelled")]
    Cancelled,
}
