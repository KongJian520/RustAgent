//! Kernel plugin exposing the blackboard dispatcher as the protocol [`Orchestrator`] capability.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use harness_kernel::{
    define_settings, BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope,
    SettingsScope, SettingsSection, SettingsSectionSchema,
};
use harness_protocol::GoalMonitor;
use harness_protocol::{
    capability, AgentRunner, ParentSessionId, ProtocolError, SessionInbox, WorkspaceAccess,
    WorkspaceView,
};

use crate::{Board, DispatcherConfig, OrchestrationError, Orchestrator, RunReport};

use crate::dispatcher::run;
use crate::executor::RunnerTaskExecutor;

/// Canonical plugin identifier for the blackboard orchestrator plugin.
pub const PLUGIN_ID: &str = "orch.blackboard";

define_settings! {
    /// Configuration for the `orch.blackboard` multi-agent orchestrator plugin.
    pub struct BlackboardConfig {
        plugin = PLUGIN_ID,
        scope = SettingsScope::Workspace,
        fields {}
    }
}

/// Kernel plugin that wires the dispatcher to the scope-resolved [`AgentRunner`].
#[derive(Debug, Default)]
pub struct BlackboardPlugin;

impl BlackboardPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

/// Minimal rooted workspace view used to isolate one challenge project's working directory.
/// `shell_exec` still runs inside the container, but relative paths and default cwd are
/// rooted at the challenge workspace.
struct ChallengeWorkspace {
    root: PathBuf,
}

impl ChallengeWorkspace {
    async fn create(root: &Path) -> Result<Self, OrchestrationError> {
        tokio::fs::create_dir_all(root).await.map_err(|err| {
            OrchestrationError::Board(format!(
                "cannot create challenge workspace `{}`: {err}",
                root.display()
            ))
        })?;
        let root = tokio::fs::canonicalize(root).await.map_err(|err| {
            OrchestrationError::Board(format!(
                "cannot canonicalize challenge workspace `{}`: {err}",
                root.display()
            ))
        })?;
        Ok(Self { root })
    }
}

impl WorkspaceView for ChallengeWorkspace {
    fn root(&self) -> &Path {
        &self.root
    }

    fn access(&self) -> WorkspaceAccess {
        WorkspaceAccess::ReadWrite
    }

    fn resolve_path(&self, candidate: &Path) -> Result<PathBuf, ProtocolError> {
        harness_protocol::resolve_canonical_in_root(&self.root, candidate)
    }
}

struct BlackboardOrchestrator {
    scope: Scope,
    runner: Arc<dyn AgentRunner>,
}

impl Orchestrator for BlackboardOrchestrator {
    fn run<'a>(
        &'a self,
        board: &'a mut Board,
        config: &'a DispatcherConfig,
    ) -> BoxFuture<'a, Result<RunReport, OrchestrationError>> {
        Box::pin(async move {
            let (base_scope, owns_scope) = match (&config.workspace_root, config.parent_session_id)
            {
                (Some(root), parent_sid) => {
                    let workspace = ChallengeWorkspace::create(root).await?;
                    let child = self
                        .scope
                        .fork("orch:challenge")
                        .map_err(ProtocolError::from)?;
                    child
                        .provide_local::<dyn WorkspaceView>(Arc::new(workspace))
                        .map_err(ProtocolError::from)?;
                    if let Some(pid) = parent_sid {
                        child
                            .provide_local::<ParentSessionId>(Arc::new(ParentSessionId(pid)))
                            .map_err(ProtocolError::from)?;
                    }
                    (child, true)
                }
                (None, Some(pid)) => {
                    let child = self
                        .scope
                        .fork("orch:challenge")
                        .map_err(ProtocolError::from)?;
                    child
                        .provide_local::<ParentSessionId>(Arc::new(ParentSessionId(pid)))
                        .map_err(ProtocolError::from)?;
                    (child, true)
                }
                (None, None) => (self.scope.clone(), false),
            };
            let mut effective = config.clone();
            if owns_scope {
                let goal = config.goal_tracker.clone().or_else(|| {
                    base_scope
                        .resolve::<dyn GoalMonitor>()
                        .map(|template| template.fork_isolated())
                });
                if let Some(goal) = goal {
                    base_scope
                        .provide_local::<dyn GoalMonitor>(Arc::clone(&goal))
                        .map_err(ProtocolError::from)?;
                    effective.goal_tracker = Some(goal);
                }
                let inbox = config.inbox.clone().or_else(|| {
                    base_scope
                        .resolve::<SessionInbox>()
                        .map(|_| Arc::new(SessionInbox::default()))
                });
                if let Some(inbox) = inbox {
                    base_scope
                        .provide_local::<SessionInbox>(Arc::clone(&inbox))
                        .map_err(ProtocolError::from)?;
                    effective.inbox = Some(inbox);
                }
            } else {
                if effective.goal_tracker.is_none() {
                    effective.goal_tracker = base_scope.resolve::<dyn GoalMonitor>();
                }
                if effective.inbox.is_none() {
                    effective.inbox = base_scope.resolve::<SessionInbox>();
                }
                if effective.prompt_advisor.is_none() {
                    effective.prompt_advisor =
                        base_scope.resolve::<dyn crate::prompts::PromptAdvisor>();
                }
            }
            let executor = RunnerTaskExecutor::new(base_scope.clone(), Arc::clone(&self.runner));
            let report = run(&executor, &effective, board).await;
            if owns_scope {
                base_scope.dispose().await;
            }
            report
        })
    }
}

impl Plugin for BlackboardPlugin {
    fn manifest(&self, _config: &toml::Table) -> Result<PluginManifest, KernelError> {
        Ok(PluginManifest::new(Self::plugin_id())
            .provides(capability::key(capability::ORCHESTRATOR))
            .requires(capability::key(capability::AGENT_RUNNER)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        _config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let runner = scope.require::<dyn AgentRunner>()?;
            scope.provide::<dyn Orchestrator>(Arc::new(BlackboardOrchestrator {
                scope: scope.clone(),
                runner,
            }))?;
            tracing::info!("mounted orch.blackboard");
            Ok(())
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(BlackboardConfig::schema())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use harness_goal::{
        AcceptanceCriterion, BoundedContinuationPolicy, GoalSpec, GoalTracker, VerificationLevel,
    };
    use harness_protocol::{
        AgentContext, GoalId, SessionId, TokenUsage, TurnInput, TurnOutcome, TurnSummary,
    };

    use super::*;

    struct InspectRunner {
        global_goal: Arc<dyn GoalMonitor>,
        global_inbox: Arc<SessionInbox>,
        distinct_goal: AtomicBool,
        distinct_inbox: AtomicBool,
    }

    impl AgentRunner for InspectRunner {
        fn runner_kind(&self) -> &'static str {
            "inspect"
        }

        fn run_turn<'a>(
            &'a self,
            agent: &'a AgentContext,
            _input: TurnInput,
        ) -> BoxFuture<'a, Result<TurnOutcome, ProtocolError>> {
            Box::pin(async move {
                if let Some(goal) = agent.scope.resolve::<dyn GoalMonitor>() {
                    self.distinct_goal
                        .store(!Arc::ptr_eq(&goal, &self.global_goal), Ordering::SeqCst);
                }
                if let Some(inbox) = agent.scope.resolve::<SessionInbox>() {
                    self.distinct_inbox
                        .store(!Arc::ptr_eq(&inbox, &self.global_inbox), Ordering::SeqCst);
                }
                Ok(TurnOutcome::Completed(TurnSummary {
                    final_text: "{}".into(),
                    steps_executed: 1,
                    usage: TokenUsage::default(),
                }))
            })
        }
    }

    #[tokio::test]
    async fn workspace_scoped_runs_take_isolated_goal_and_inbox_from_global_capabilities() {
        let root = Scope::root("blackboard-isolation-test");
        let global_goal: Arc<dyn GoalMonitor> = Arc::new(GoalTracker::with_system_clock(
            GoalSpec {
                id: GoalId::new(),
                statement: "shared template".into(),
                acceptance: vec![AcceptanceCriterion {
                    id: "done".into(),
                    description: "done".into(),
                    verification: VerificationLevel::Required,
                }],
            },
            Arc::new(BoundedContinuationPolicy::default()),
            None,
        ));
        let global_inbox = Arc::new(SessionInbox::new(8));
        root.provide::<dyn GoalMonitor>(Arc::clone(&global_goal))
            .expect("global goal");
        root.provide::<SessionInbox>(Arc::clone(&global_inbox))
            .expect("global inbox");
        let runner = Arc::new(InspectRunner {
            global_goal,
            global_inbox,
            distinct_goal: AtomicBool::new(false),
            distinct_inbox: AtomicBool::new(false),
        });
        let orchestrator = BlackboardOrchestrator {
            scope: root.clone(),
            runner: Arc::clone(&runner) as Arc<dyn AgentRunner>,
        };
        let workspace =
            std::env::temp_dir().join(format!("blackboard-isolation-{}", SessionId::new()));
        let mut board = Board::new("p", "origin", "goal");
        let config = DispatcherConfig {
            bootstrap_enabled: false,
            max_iterations: 1,
            workspace_root: Some(workspace.clone()),
            ..DispatcherConfig::default()
        };
        orchestrator
            .run(&mut board, &config)
            .await
            .expect("orchestrator run");
        assert!(runner.distinct_goal.load(Ordering::SeqCst));
        assert!(runner.distinct_inbox.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(workspace);
        root.dispose().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn challenge_workspace_rejects_symlink_escape() {
        let base =
            std::env::temp_dir().join(format!("blackboard-symlink-escape-{}", SessionId::new()));
        let ws_root = base.join("ws");
        let outside_dir = base.join("outside");
        std::fs::create_dir_all(&outside_dir).expect("mkdir outside");
        let outside_file = outside_dir.join("secret.txt");
        std::fs::write(&outside_file, "secret").expect("write secret");

        let ws = ChallengeWorkspace::create(&ws_root)
            .await
            .expect("create ws");
        let link_file = ws.root().join("escape_file");
        std::os::unix::fs::symlink(&outside_file, &link_file).expect("symlink file");
        let err = ws
            .resolve_path(Path::new("escape_file"))
            .expect_err("symlink file must be rejected");
        assert!(matches!(err, ProtocolError::WorkspaceBoundary { .. }));

        let link_dir = ws.root().join("escape_dir");
        std::os::unix::fs::symlink(&outside_dir, &link_dir).expect("symlink dir");
        let err = ws
            .resolve_path(Path::new("escape_dir/new_file.txt"))
            .expect_err("non-existent path under symlinked dir must be rejected");
        assert!(matches!(err, ProtocolError::WorkspaceBoundary { .. }));

        // Dangling symlink pointing to a non-existent file outside the root must also be rejected.
        let dangling_target = outside_dir.join("will_be_created.txt");
        let dangling_link = ws.root().join("dangling_escape");
        std::os::unix::fs::symlink(&dangling_target, &dangling_link).expect("dangling symlink");
        let err = ws
            .resolve_path(Path::new("dangling_escape"))
            .expect_err("dangling symlink must be rejected");
        assert!(matches!(err, ProtocolError::WorkspaceBoundary { .. }));

        // Non-existent child under a dangling symlinked directory must also be rejected.
        let dangling_dir_target = outside_dir.join("missing_dir");
        let dangling_dir_link = ws.root().join("dangling_dir");
        std::os::unix::fs::symlink(&dangling_dir_target, &dangling_dir_link)
            .expect("dangling dir symlink");
        let err = ws
            .resolve_path(Path::new("dangling_dir/child.txt"))
            .expect_err("child under dangling dir symlink must be rejected");
        assert!(matches!(err, ProtocolError::WorkspaceBoundary { .. }));

        let safe = ws
            .resolve_path(Path::new("subdir/ok.txt"))
            .expect("safe relative path inside root");
        assert!(safe.starts_with(ws.root()));

        let _ = std::fs::remove_dir_all(base);
    }
}
