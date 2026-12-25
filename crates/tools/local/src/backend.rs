//! Process execution backends (`Local` host execution and ephemeral `Docker` sandboxes).

use std::path::{Component, Path};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_CONTAINER_SEQ: AtomicU64 = AtomicU64::new(1);

/// Command execution backend for `exec_command` and interactive `session_*` tools.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ExecutionBackend {
    /// Run processes directly on the host OS inside the workspace.
    #[default]
    Local,
    /// Run processes inside an ephemeral Docker container with the workspace mounted at `/workspace`.
    Docker {
        /// Docker image name (e.g. `ubuntu:24.04`, `kalilinux/kali-rolling`).
        image: String,
        /// Docker network mode (e.g. `bridge`, `host`, `none`).
        network: String,
        /// Mount container root filesystem read-only (workspace remains writable).
        read_only_root: bool,
    },
}

impl ExecutionBackend {
    /// Builds a `tokio::process::Command` for either local host execution or Docker sandbox
    /// execution. Returns `(command, optional_container_name)` so callers can force-remove the
    /// container on timeout, cancellation, or session teardown.
    #[must_use]
    pub fn build_command(
        &self,
        workspace_root: &Path,
        cwd: &Path,
        program: &str,
        args: &[String],
        container_prefix: &str,
    ) -> (tokio::process::Command, Option<String>) {
        match self {
            Self::Local => {
                let mut cmd = tokio::process::Command::new(program);
                cmd.args(args).current_dir(cwd);
                (cmd, None)
            }
            Self::Docker {
                image,
                network,
                read_only_root,
            } => {
                let name = Self::next_container_name(container_prefix);
                let workdir = Self::container_workdir(workspace_root, cwd);
                let mut cmd = tokio::process::Command::new("docker");
                cmd.arg("run")
                    .arg("--rm")
                    .arg("-i")
                    .arg("--name")
                    .arg(&name)
                    .arg("--add-host=host.docker.internal:host-gateway");
                if !network.is_empty() {
                    cmd.arg("--network").arg(network);
                }
                if *read_only_root {
                    cmd.arg("--read-only");
                }
                cmd.arg("-v")
                    .arg(format!("{}:/workspace", workspace_root.display()))
                    .arg("-w")
                    .arg(&workdir)
                    .arg(image)
                    .arg(program)
                    .args(args);
                (cmd, Some(name))
            }
        }
    }

    /// Best-effort `docker rm -f <name>` to prevent orphan containers when a `docker run` client
    /// process is killed on timeout, cancellation, or session teardown.
    pub async fn force_remove_container(name: &str) {
        let _ = tokio::process::Command::new("docker")
            .args(["rm", "-f", name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }

    fn next_container_name(prefix: &str) -> String {
        let seq = NEXT_CONTAINER_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        format!("ai-harness-{prefix}-{pid}-{seq}")
    }

    fn container_workdir(workspace_root: &Path, cwd: &Path) -> String {
        match cwd.strip_prefix(workspace_root) {
            Ok(rel) if !rel.as_os_str().is_empty() => {
                let parts: Vec<String> = rel
                    .components()
                    .filter_map(|comp| match comp {
                        Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
                        _ => None,
                    })
                    .collect();
                if parts.is_empty() {
                    "/workspace".to_owned()
                } else {
                    format!("/workspace/{}", parts.join("/"))
                }
            }
            _ => "/workspace".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_workdir_preserves_nested_subdirectories() {
        let root = Path::new("/tmp/ws");
        assert_eq!(
            ExecutionBackend::container_workdir(root, root),
            "/workspace"
        );
        assert_eq!(
            ExecutionBackend::container_workdir(root, Path::new("/tmp/ws/sub/deep")),
            "/workspace/sub/deep"
        );
    }

    #[test]
    fn build_command_docker_mounts_workspace_and_sets_workdir() {
        let backend = ExecutionBackend::Docker {
            image: "tsecbench-base:v1".into(),
            network: "bridge".into(),
            read_only_root: true,
        };
        let (cmd, container_name) = backend.build_command(
            Path::new("/tmp/ws"),
            Path::new("/tmp/ws/exploit"),
            "nmap",
            &["-sV".into(), "127.0.0.1".into()],
            "exec",
        );
        let name = container_name.expect("docker backend should allocate container name");
        assert!(name.starts_with("ai-harness-exec-"));
        let std_cmd = cmd.as_std();
        assert_eq!(std_cmd.get_program(), "docker");
        let argv: Vec<String> = std_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(argv.contains(&"--read-only".to_owned()));
        assert!(argv.contains(&"/tmp/ws:/workspace".to_owned()));
        assert!(argv.contains(&"/workspace/exploit".to_owned()));
        assert!(argv.contains(&"tsecbench-base:v1".to_owned()));
        assert!(argv.ends_with(&["nmap".to_owned(), "-sV".to_owned(), "127.0.0.1".to_owned(),]));
    }
}
