//! Integration tests verifying L0 microkernel invariants:
//! LIFO effect unwinding, scoped DI shadowing, topological mount/dispose,
//! Cordis-style minimal cascade hot-reload, capability swapping, atomic mount rollback,
//! interceptor pipelines, and layered TOML profile deep-merging.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use harness_kernel::{
    BoxFuture, CapabilityKey, HookPoint, InterceptOutcome, Kernel, KernelError, KernelEvent,
    Plugin, PluginCatalog, PluginConfigEntry, PluginId, PluginManifest, Priority, ProfileDocument,
    ReloadMode, Scope, SlotName, fn_interceptor,
};
use thiserror::Error;

trait GreetingService: Send + Sync + 'static {
    fn greet(&self) -> String;
}

struct StaticGreeting(String);

impl GreetingService for StaticGreeting {
    fn greet(&self) -> String {
        self.0.clone()
    }
}

#[derive(Debug, Error)]
#[error("hook aborted: {0}")]
struct TestHookError(String);

struct TextTransformHook;

impl HookPoint for TextTransformHook {
    type Payload = String;
    type ShortCircuit = String;
    type Error = TestHookError;
}

fn pid(raw: &str) -> PluginId {
    PluginId::try_new(raw).expect("valid test plugin id")
}

fn slot(raw: &str) -> SlotName {
    SlotName::try_new(raw).expect("valid test slot name")
}

#[tokio::test]
async fn scope_disposes_effects_in_lifo_order_and_detaches_from_parent() {
    let root = Scope::root("root");
    let child = root.fork("child").expect("fork child");
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));

    // Register shared service, interceptor, background task, and sync/async cleanups.
    child
        .provide::<dyn GreetingService>(Arc::new(StaticGreeting("hello".into())))
        .expect("provide greeting");
    assert_eq!(
        root.require::<dyn GreetingService>()
            .expect("resolve from root")
            .greet(),
        "hello"
    );

    child
        .intercept::<TextTransformHook>(
            Priority::NORMAL,
            Arc::new(fn_interceptor::<TextTransformHook, _>(|s| {
                Box::pin(async move { Ok(InterceptOutcome::Continue(format!("{s}!"))) })
            })),
        )
        .expect("register interceptor");
    assert_eq!(child.interceptors().len::<TextTransformHook>(), 1);
    assert_eq!(
        root.interceptors().len::<TextTransformHook>(),
        0,
        "child interceptors must not leak to the parent"
    );

    let o1 = Arc::clone(&order);
    child
        .on_dispose(move || {
            o1.lock().expect("lock").push("sync-1");
        })
        .expect("on_dispose 1");

    let o2 = Arc::clone(&order);
    child
        .on_dispose_async(move || async move {
            tokio::task::yield_now().await;
            o2.lock().expect("lock").push("async-2");
        })
        .expect("on_dispose 2");

    let task_cancelled = Arc::new(AtomicUsize::new(0));
    let tc = Arc::clone(&task_cancelled);
    child
        .spawn_task(move |cancel| async move {
            cancel.cancelled().await;
            tc.fetch_add(1, Ordering::SeqCst);
        })
        .expect("spawn task");

    let events_seen = Arc::new(AtomicUsize::new(0));
    let es = Arc::clone(&events_seen);
    child
        .on_event::<u32, _, _>(move |_| {
            let es = Arc::clone(&es);
            async move {
                es.fetch_add(1, Ordering::SeqCst);
            }
        })
        .expect("on_event");

    root.bus().publish(42_u32);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(events_seen.load(Ordering::SeqCst), 1);
    assert_eq!(root.snapshot().children.len(), 1);

    // Dispose child and confirm complete cleanup.
    child
        .dispose_with(ReloadMode::Drain(Duration::from_secs(1)))
        .await;

    assert!(child.is_disposed());
    assert_eq!(task_cancelled.load(Ordering::SeqCst), 1);
    assert!(root.resolve::<dyn GreetingService>().is_none());
    assert_eq!(root.interceptors().len::<TextTransformHook>(), 0);
    assert_eq!(
        child.interceptors().len::<TextTransformHook>(),
        0,
        "disposed child must drop its own interceptors"
    );
    assert!(
        root.snapshot().children.is_empty(),
        "disposed child should detach from parent"
    );

    // Subsequent events must not be observed by disposed listener.
    root.bus().publish(99_u32);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(events_seen.load(Ordering::SeqCst), 1);

    // LIFO order check: async-2 registered after sync-1 must run before sync-1.
    let recorded = order.lock().expect("lock").clone();
    assert_eq!(recorded, vec!["async-2", "sync-1"]);

    // Subsequent mutations on disposed scope fail with ScopeDisposed.
    assert!(matches!(
        child.fork("grandchild"),
        Err(KernelError::ScopeDisposed { .. })
    ));
}

#[tokio::test]
async fn local_service_overrides_shadow_parent_without_mutating_siblings() {
    let root = Scope::root("root");
    root.provide::<dyn GreetingService>(Arc::new(StaticGreeting("global".into())))
        .expect("provide global");
    root.provide_named::<dyn GreetingService>(
        slot("alt"),
        Arc::new(StaticGreeting("global-alt".into())),
    )
    .expect("provide global alt");

    let agent_a = root.fork("agent:a").expect("fork a");
    let agent_b = root.fork("agent:b").expect("fork b");
    let subagent_a1 = agent_a.fork("agent:a1").expect("fork a1");

    agent_a
        .provide_local::<dyn GreetingService>(Arc::new(StaticGreeting("scoped-a".into())))
        .expect("override in a");

    assert_eq!(
        agent_a
            .require::<dyn GreetingService>()
            .expect("resolve a")
            .greet(),
        "scoped-a"
    );
    assert_eq!(
        subagent_a1
            .require::<dyn GreetingService>()
            .expect("inherit from a")
            .greet(),
        "scoped-a"
    );
    assert_eq!(
        agent_b
            .require::<dyn GreetingService>()
            .expect("sibling b unaffected")
            .greet(),
        "global"
    );

    let all_in_a = agent_a.resolve_all::<dyn GreetingService>();
    assert_eq!(all_in_a.len(), 2);
    assert_eq!(all_in_a[&None].greet(), "scoped-a");
    assert_eq!(all_in_a[&Some(slot("alt"))].greet(), "global-alt");
}

#[tokio::test]
async fn interceptors_run_in_priority_order_and_short_circuit() {
    let root = Scope::root("root");
    let scope = root.fork("interceptors").expect("fork");

    scope
        .intercept::<TextTransformHook>(
            Priority::LOW,
            Arc::new(fn_interceptor::<TextTransformHook, _>(|s| {
                Box::pin(async move { Ok(InterceptOutcome::Continue(format!("{s}-low"))) })
            })),
        )
        .expect("low");

    scope
        .intercept::<TextTransformHook>(
            Priority::HIGH,
            Arc::new(fn_interceptor::<TextTransformHook, _>(|s| {
                Box::pin(async move {
                    if s == "block" {
                        return Ok(InterceptOutcome::ShortCircuit("short-circuited".into()));
                    }
                    Ok(InterceptOutcome::Continue(format!("{s}-high")))
                })
            })),
        )
        .expect("high");

    scope
        .intercept::<TextTransformHook>(
            Priority::NORMAL,
            Arc::new(fn_interceptor::<TextTransformHook, _>(|s| {
                Box::pin(async move { Ok(InterceptOutcome::Continue(format!("{s}-normal"))) })
            })),
        )
        .expect("normal");

    let passed = scope
        .interceptors()
        .run::<TextTransformHook>("start".into())
        .await
        .expect("run");
    match passed {
        InterceptOutcome::Continue(val) => assert_eq!(val, "start-high-normal-low"),
        InterceptOutcome::ShortCircuit(other) => panic!("unexpected short-circuit: {other}"),
    }

    let blocked = scope
        .interceptors()
        .run::<TextTransformHook>("block".into())
        .await
        .expect("run block");
    match blocked {
        InterceptOutcome::ShortCircuit(val) => assert_eq!(val, "short-circuited"),
        InterceptOutcome::Continue(other) => panic!("expected short-circuit, got {other}"),
    }

    scope.dispose().await;
    assert!(scope.interceptors().is_empty::<TextTransformHook>());
    assert!(root.interceptors().is_empty::<TextTransformHook>());
}

struct RecordingPlugin {
    id: PluginId,
    provides: Vec<CapabilityKey>,
    requires: Vec<CapabilityKey>,
    log: Arc<Mutex<Vec<String>>>,
    fail_on_mount: bool,
}

impl Plugin for RecordingPlugin {
    fn manifest(&self, _config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let mut manifest = PluginManifest::new(self.id.clone());
        for cap in &self.provides {
            manifest = manifest.provides(cap.clone());
        }
        for req in &self.requires {
            manifest = manifest.requires(req.clone());
        }
        Ok(manifest)
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        let id = self.id.clone();
        let log = Arc::clone(&self.log);
        let provides_greeting = self
            .provides
            .iter()
            .any(|cap| cap.interface() == "test.greeting");
        let requires_greeting = self
            .requires
            .iter()
            .any(|cap| cap.interface() == "test.greeting");
        let fail = self.fail_on_mount;
        let label = config
            .get("label")
            .and_then(toml::Value::as_str)
            .unwrap_or("default")
            .to_owned();

        Box::pin(async move {
            if provides_greeting {
                scope.provide::<dyn GreetingService>(Arc::new(StaticGreeting(format!(
                    "{id}:{label}"
                ))))?;
            }

            if fail {
                return Err(KernelError::PluginMountFailed {
                    plugin_id: id,
                    message: "intentional failure".into(),
                    source: None,
                });
            }

            let observed = if requires_greeting {
                let svc = scope.require::<dyn GreetingService>()?;
                format!("->{}", svc.greet())
            } else {
                String::new()
            };

            log.lock()
                .expect("lock")
                .push(format!("mount:{id}:{label}{observed}"));

            let dispose_log = Arc::clone(&log);
            let dispose_id = id.clone();
            scope.on_dispose(move || {
                dispose_log
                    .lock()
                    .expect("lock")
                    .push(format!("dispose:{dispose_id}"));
            })?;

            Ok(())
        })
    }
}

fn build_swap_test_catalog(log: &Arc<Mutex<Vec<String>>>) -> PluginCatalog {
    let mut catalog = PluginCatalog::new();
    let specs: [(&str, Option<&str>, Option<&str>); 4] = [
        ("provider.v1", Some("test.greeting"), None),
        ("provider.v2", Some("test.greeting"), None),
        ("consumer", None, Some("test.greeting")),
        ("independent", Some("test.other"), None),
    ];

    for (name, provides, requires) in specs {
        let log = Arc::clone(log);
        let id = pid(name);
        let provides_vec: Vec<_> = provides.into_iter().map(CapabilityKey::new).collect();
        let requires_vec: Vec<_> = requires.into_iter().map(CapabilityKey::new).collect();
        catalog
            .register_fn(id.clone(), move || {
                Box::new(RecordingPlugin {
                    id: id.clone(),
                    provides: provides_vec.clone(),
                    requires: requires_vec.clone(),
                    log: Arc::clone(&log),
                    fail_on_mount: false,
                })
            })
            .expect("register plugin");
    }

    catalog
}

fn profile_with_provider(active: &str, label: &str, disabled: Option<&str>) -> ProfileDocument {
    let mut doc = ProfileDocument::new();
    if let Some(off) = disabled {
        doc.insert(pid(off), PluginConfigEntry::disabled());
    }
    let mut active_settings = toml::Table::new();
    active_settings.insert("label".into(), toml::Value::String(label.into()));
    doc.insert(
        pid(active),
        PluginConfigEntry::with_settings(active_settings),
    );

    let mut consumer_settings = toml::Table::new();
    consumer_settings.insert("label".into(), toml::Value::String("c1".into()));
    doc.insert(
        pid("consumer"),
        PluginConfigEntry::with_settings(consumer_settings),
    );

    let mut indep_settings = toml::Table::new();
    indep_settings.insert("label".into(), toml::Value::String("stay".into()));
    doc.insert(
        pid("independent"),
        PluginConfigEntry::with_settings(indep_settings),
    );
    doc
}

#[tokio::test]
async fn reconciler_cascades_reloads_swaps_providers_and_leaves_unrelated_plugins_untouched() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let kernel = Kernel::new(build_swap_test_catalog(&log));
    let mut events = kernel.bus().subscribe::<KernelEvent>();

    // Step 1: Initial boot: provider.v1 + consumer + independent
    let r1 = kernel
        .reconcile(
            profile_with_provider("provider.v1", "alpha", None),
            ReloadMode::Immediate,
        )
        .await
        .expect("reconcile p1");
    assert_eq!(
        r1.added,
        vec![pid("independent"), pid("provider.v1"), pid("consumer")]
    );
    assert_eq!(r1.removed, Vec::<PluginId>::new());
    assert_eq!(r1.reloaded, Vec::<PluginId>::new());

    // Step 2: Change provider.v1 config -> consumer cascades, independent stays untouched!
    let r2 = kernel
        .reconcile(
            profile_with_provider("provider.v1", "beta", None),
            ReloadMode::Immediate,
        )
        .await
        .expect("reconcile p2");
    assert_eq!(r2.added, Vec::<PluginId>::new());
    assert_eq!(r2.removed, Vec::<PluginId>::new());
    assert_eq!(r2.reloaded, vec![pid("provider.v1"), pid("consumer")]);
    assert_eq!(r2.unchanged, vec![pid("independent")]);

    // Step 3: Swap provider.v1 -> provider.v2 at runtime!
    let r3 = kernel
        .reconcile(
            profile_with_provider("provider.v2", "gamma", Some("provider.v1")),
            ReloadMode::Immediate,
        )
        .await
        .expect("reconcile p3");
    assert_eq!(r3.added, vec![pid("provider.v2")]);
    assert_eq!(r3.removed, vec![pid("provider.v1")]);
    assert_eq!(r3.reloaded, vec![pid("consumer")]);
    assert_eq!(r3.unchanged, vec![pid("independent")]);

    assert_eq!(kernel.inspect().mounted_plugins.len(), 3);
    kernel.shutdown(ReloadMode::Immediate).await;

    let recorded = log.lock().expect("lock").clone();
    assert_eq!(
        recorded,
        vec![
            "mount:independent:stay",
            "mount:provider.v1:alpha",
            "mount:consumer:c1->provider.v1:alpha",
            "dispose:consumer",
            "dispose:provider.v1",
            "mount:provider.v1:beta",
            "mount:consumer:c1->provider.v1:beta",
            "dispose:consumer",
            "dispose:provider.v1",
            "mount:provider.v2:gamma",
            "mount:consumer:c1->provider.v2:gamma",
            "dispose:consumer",
            "dispose:provider.v2",
            "dispose:independent",
        ]
    );

    let mut saw_reconciled = 0;
    while let Ok(Some(evt)) = events.try_recv() {
        if matches!(*evt, KernelEvent::ProfileReconciled { .. }) {
            saw_reconciled += 1;
        }
    }
    assert_eq!(saw_reconciled, 3);
}

#[tokio::test]
async fn reconciler_rejects_cycles_missing_caps_and_rolls_back_failed_mounts() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut catalog = PluginCatalog::new();

    for (name, prov, req, fail) in [
        ("cycle.a", "cap.a", "cap.b", false),
        ("cycle.b", "cap.b", "cap.a", false),
        ("broken.provider", "test.greeting", "", true),
        ("orphan.consumer", "", "cap.nonexistent", false),
    ] {
        let log = Arc::clone(&log);
        let id = pid(name);
        let provides = if prov.is_empty() {
            vec![]
        } else {
            vec![CapabilityKey::new(prov)]
        };
        let requires = if req.is_empty() {
            vec![]
        } else {
            vec![CapabilityKey::new(req)]
        };
        catalog
            .register_fn(id.clone(), move || {
                Box::new(RecordingPlugin {
                    id: id.clone(),
                    provides: provides.clone(),
                    requires: requires.clone(),
                    log: Arc::clone(&log),
                    fail_on_mount: fail,
                })
            })
            .expect("register");
    }

    let kernel = Kernel::new(catalog);

    // 1. Cycle rejected before mounting anything.
    let mut cycle_profile = ProfileDocument::new();
    cycle_profile.insert(pid("cycle.a"), PluginConfigEntry::enabled());
    cycle_profile.insert(pid("cycle.b"), PluginConfigEntry::enabled());
    assert!(matches!(
        kernel.reconcile(cycle_profile, ReloadMode::Immediate).await,
        Err(KernelError::DependencyCycle { .. })
    ));

    // 2. Missing capability rejected.
    let mut missing_profile = ProfileDocument::new();
    missing_profile.insert(pid("orphan.consumer"), PluginConfigEntry::enabled());
    assert!(matches!(
        kernel
            .reconcile(missing_profile, ReloadMode::Immediate)
            .await,
        Err(KernelError::MissingCapability { .. })
    ));

    // 3. Partial mount failure rolls back already-registered service cleanly.
    let mut fail_profile = ProfileDocument::new();
    fail_profile.insert(pid("broken.provider"), PluginConfigEntry::enabled());
    assert!(matches!(
        kernel.reconcile(fail_profile, ReloadMode::Immediate).await,
        Err(KernelError::PluginMountFailed { .. })
    ));
    assert!(
        kernel
            .root_scope()
            .resolve::<dyn GreetingService>()
            .is_none(),
        "service registered before mount error must be rolled back"
    );
}

#[test]
fn profile_deep_merges_nested_tables_deterministically() {
    let base = ProfileDocument::from_toml_str(
        r#"
[plugins."provider.openai"]
enabled = true
base_url = "https://api.deepseek.com/v1"
[plugins."provider.openai".retry]
max_attempts = 3
backoff_ms = 500

[plugins."tools.local"]
enabled = true
workspace_root = "."
"#,
    )
    .expect("base");

    let overlay = ProfileDocument::from_toml_str(
        r#"
[plugins."provider.openai"]
enabled = true
default_model = "deepseek-chat"
[plugins."provider.openai".retry]
max_attempts = 5

[plugins."tools.local"]
enabled = false
"#,
    )
    .expect("overlay");

    let merged = base.merge(&overlay);

    let model = &merged.plugins[&pid("provider.openai")];
    assert!(model.enabled);
    assert_eq!(
        model.settings["base_url"].as_str(),
        Some("https://api.deepseek.com/v1")
    );
    assert_eq!(
        model.settings["default_model"].as_str(),
        Some("deepseek-chat")
    );
    let retry = model.settings["retry"].as_table().expect("retry table");
    assert_eq!(retry["max_attempts"].as_integer(), Some(5));
    assert_eq!(retry["backoff_ms"].as_integer(), Some(500));

    let tools = &merged.plugins[&pid("tools.local")];
    assert!(!tools.enabled);
    assert_eq!(tools.settings["workspace_root"].as_str(), Some("."));
}

#[tokio::test]
async fn child_scope_interceptor_registration_is_removed_when_scope_disposes() {
    use harness_kernel::{BoxFuture, HookPoint, InterceptOutcome, Priority, Scope, fn_interceptor};

    struct ProbeHook;
    impl HookPoint for ProbeHook {
        type Payload = u32;
        type ShortCircuit = u32;
        type Error = std::io::Error;
    }

    let root = Scope::root("root");
    let child = root.fork("child").expect("fork");
    child
        .intercept::<ProbeHook>(
            Priority::HIGH,
            std::sync::Arc::new(fn_interceptor::<ProbeHook, _>(|value| {
                Box::pin(async move { Ok(InterceptOutcome::ShortCircuit(value + 1)) })
                    as BoxFuture<'_, _>
            })),
        )
        .expect("intercept");
    assert_eq!(child.interceptors().len::<ProbeHook>(), 1);
    assert_eq!(
        root.interceptors().len::<ProbeHook>(),
        0,
        "child interceptors must not leak to the parent"
    );
    child.dispose().await;
    assert_eq!(
        child.interceptors().len::<ProbeHook>(),
        0,
        "disposing a child scope must unregister its own interceptors"
    );
    assert_eq!(root.interceptors().len::<ProbeHook>(), 0);
    root.dispose().await;
}

#[tokio::test]
async fn child_inherits_parent_interceptors_but_siblings_are_isolated() {
    let root = Scope::root("inherit-root");
    root.intercept::<TextTransformHook>(
        Priority::NORMAL,
        Arc::new(fn_interceptor::<TextTransformHook, _>(|value| {
            Box::pin(async move { Ok(InterceptOutcome::Continue(format!("{value}-root"))) })
        })),
    )
    .expect("root hook");
    let child = root.fork("inherit-child").expect("child");
    let sibling = root.fork("inherit-sibling").expect("sibling");
    child
        .intercept::<TextTransformHook>(
            Priority::NORMAL,
            Arc::new(fn_interceptor::<TextTransformHook, _>(|value| {
                Box::pin(async move { Ok(InterceptOutcome::Continue(format!("{value}-child"))) })
            })),
        )
        .expect("child hook");

    let child_result = child
        .interceptors()
        .run::<TextTransformHook>("start".into())
        .await
        .expect("child run");
    let sibling_result = sibling
        .interceptors()
        .run::<TextTransformHook>("start".into())
        .await
        .expect("sibling run");
    let root_result = root
        .interceptors()
        .run::<TextTransformHook>("start".into())
        .await
        .expect("root run");

    assert!(matches!(child_result, InterceptOutcome::Continue(v) if v == "start-root-child"));
    assert!(matches!(sibling_result, InterceptOutcome::Continue(v) if v == "start-root"));
    assert!(matches!(root_result, InterceptOutcome::Continue(v) if v == "start-root"));
    assert_eq!(child.interceptors().len::<TextTransformHook>(), 2);
    assert_eq!(sibling.interceptors().len::<TextTransformHook>(), 1);

    child.dispose().await;
    assert_eq!(child.interceptors().len::<TextTransformHook>(), 1);
    let after_dispose = sibling
        .interceptors()
        .run::<TextTransformHook>("start".into())
        .await
        .expect("sibling after child dispose");
    assert!(matches!(after_dispose, InterceptOutcome::Continue(v) if v == "start-root"));
}
