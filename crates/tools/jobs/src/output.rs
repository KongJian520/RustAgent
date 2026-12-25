//! Stdout/stderr merging and artifact spilling for background jobs.

use std::path::{Path, PathBuf};

use harness_protocol::JobId;

/// Stateless helper formatting and spilling background job output streams.
pub(crate) struct JobOutputCapture;

impl JobOutputCapture {
    pub(crate) fn combine_streams(stdout: &[u8], stderr: &[u8], note: Option<&str>) -> String {
        let mut out = String::new();
        let s_out = String::from_utf8_lossy(stdout);
        let s_err = String::from_utf8_lossy(stderr);
        if !s_out.is_empty() {
            out.push_str(&s_out);
        }
        if !s_err.is_empty() {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("[stderr]\n");
            out.push_str(&s_err);
        }
        if let Some(n) = note {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(n);
        }
        out
    }

    pub(crate) fn bound_and_spill(
        id: JobId,
        combined: &str,
        max_inline: usize,
        artifact_dir: Option<&Path>,
    ) -> (String, Option<PathBuf>) {
        if combined.len() <= max_inline {
            return (combined.to_owned(), None);
        }
        let artifact_path = artifact_dir.and_then(|dir| {
            std::fs::create_dir_all(dir).ok()?;
            let path = dir.join(format!("job-{id}.log"));
            std::fs::write(&path, combined).ok()?;
            Some(path)
        });
        let mut end = max_inline.min(combined.len());
        while end > 0 && !combined.is_char_boundary(end) {
            end -= 1;
        }
        let mut bounded = combined[..end].to_owned();
        bounded.push_str("\n...[output truncated]");
        (bounded, artifact_path)
    }
}
