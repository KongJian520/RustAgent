//! Tiny atomic JSON persistence for board snapshots.

use std::path::Path;

use harness_protocol::Board;

/// Writes `board` to `path` atomically (temp file + rename), creating parent directories.
///
/// # Errors
///
/// Returns filesystem or serialization errors.
pub fn save_board(path: &Path, board: &Board) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(board).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Reads a board snapshot previously written by [`save_board`].
///
/// # Errors
///
/// Returns filesystem or deserialization errors.
pub fn load_board(path: &Path) -> std::io::Result<Board> {
    let data = std::fs::read(path)?;
    serde_json::from_slice(&data).map_err(std::io::Error::other)
}
