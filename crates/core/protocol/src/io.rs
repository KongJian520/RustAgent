//! Shared bounded async stream I/O helpers.

use tokio::io::{AsyncRead, AsyncReadExt};

/// Reads an optional async stream to EOF, retaining at most `cap` bytes in memory.
///
/// Bytes beyond `cap` are drained and discarded so child processes never block on a full pipe.
pub async fn read_stream_capped<R: AsyncRead + Unpin>(stream: Option<R>, cap: usize) -> Vec<u8> {
    let Some(mut reader) = stream else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.len() < cap {
                    let remain = cap - out.len();
                    out.extend_from_slice(&buf[..n.min(remain)]);
                }
            }
        }
    }
    out
}
