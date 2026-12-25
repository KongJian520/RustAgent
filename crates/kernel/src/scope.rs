//! Hierarchical lifecycle scopes with scoped dependency injection and reversible effects.

use std::any::{Any, TypeId, type_name};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::bus::{BusRecvError, EventBus, KernelEvent};
use crate::error::KernelError;
use crate::future::BoxFuture;
use crate::id::{InterceptorId, Priority, ScopeId, SlotName};
use crate::interceptor::{HookPoint, Interceptor, InterceptorRegistry};

/// Policy governing how in-flight scoped tasks are torn down during disposal or reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadMode {
    /// Cancel scope tokens and allow tracked tasks up to the grace window to exit cleanly
    /// before aborting remaining handles.
    Drain(Duration),
    /// Cancel scope tokens and immediately abort all tracked tasks.
    Immediate,
}

impl Default for ReloadMode {
    fn default() -> Self {
        Self::Drain(Duration::from_secs(5))
    }
}

/// Serializable point-in-time snapshot of a [`Scope`] subtree for runtime inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeSnapshot {
    /// Scope identifier.
    pub id: ScopeId,
    /// Human-readable scope label.
    pub label: String,
    /// Whether this scope has been disposed.
    pub disposed: bool,
    /// Number of currently tracked background tasks owned by this scope.
    pub active_tasks: usize,
    /// Names of local capability overrides installed on this scope.
    pub local_capabilities: Vec<String>,
    /// Active child scopes in creation order.
    pub children: Vec<Self>,
}

type ServiceLookupKey = (TypeId, Option<SlotName>);

struct StoredService {
    token: u64,
    label: String,
    value: Box<dyn Any + Send + Sync>,
}

struct SharedCapabilities {
    next_scope_id: AtomicU64,
    next_token: AtomicU64,
    services: RwLock<HashMap<ServiceLookupKey, StoredService>>,
}

impl SharedCapabilities {
    fn new() -> Self {
        Self {
            next_scope_id: AtomicU64::new(1),
            next_token: AtomicU64::new(1),
            services: RwLock::new(HashMap::new()),
        }
    }

    fn alloc_scope_id(&self) -> ScopeId {
        ScopeId::new(self.next_scope_id.fetch_add(1, Ordering::Relaxed))
    }

    fn alloc_token(&self) -> u64 {
        self.next_token.fetch_add(1, Ordering::Relaxed)
    }
}

enum CleanupAction {
    Sync(Box<dyn FnOnce() + Send>),
    Async(Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>),
}

struct ScopeState {
    disposed: bool,
    children: Vec<Scope>,
    local_services: HashMap<ServiceLookupKey, StoredService>,
    cleanups: Vec<CleanupAction>,
    tasks: HashMap<u64, JoinHandle<()>>,
}

impl ScopeState {
    fn new() -> Self {
        Self {
            disposed: false,
            children: Vec::new(),
            local_services: HashMap::new(),
            cleanups: Vec::new(),
            tasks: HashMap::new(),
        }
    }
}

struct ScopeInner {
    id: ScopeId,
    label: String,
    parent: Option<Weak<Self>>,
    shared: Arc<SharedCapabilities>,
    bus: EventBus,
    interceptors: InterceptorRegistry,
    cancel: CancellationToken,
    state: Mutex<ScopeState>,
}

impl ScopeInner {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, ScopeState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for ScopeInner {
    fn drop(&mut self) {
        // Destructors never block or panic; cancel token as best-effort fallback.
        self.cancel.cancel();
    }
}

/// Cloneable handle to a node in the microkernel's lifecycle and dependency-injection tree.
///
/// Every plugin, session, or spawned agent owns a `Scope`. Any service, event listener,
/// interceptor, or background task registered on a `Scope` is automatically unwound in
/// LIFO order when [`Scope::dispose`] is awaited.
#[derive(Clone)]
pub struct Scope {
    inner: Arc<ScopeInner>,
}

impl fmt::Debug for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scope")
            .field("id", &self.inner.id)
            .field("label", &self.inner.label)
            .field("disposed", &self.is_disposed())
            .finish()
    }
}

impl Scope {
    /// Creates a new root scope with fresh [`EventBus`], [`InterceptorRegistry`], and shared
    /// capability table.
    #[must_use]
    pub fn root(label: impl Into<String>) -> Self {
        let shared = Arc::new(SharedCapabilities::new());
        let id = shared.alloc_scope_id();
        Self {
            inner: Arc::new(ScopeInner {
                id,
                label: label.into(),
                parent: None,
                shared,
                bus: EventBus::new(),
                interceptors: InterceptorRegistry::new(),
                cancel: CancellationToken::new(),
                state: Mutex::new(ScopeState::new()),
            }),
        }
    }

    /// Returns this scope's unique identifier.
    #[must_use]
    pub fn id(&self) -> ScopeId {
        self.inner.id
    }

    /// Returns this scope's human-readable label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.inner.label
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ScopeState> {
        self.inner.lock_state()
    }

    fn read_shared(
        &self,
    ) -> std::sync::RwLockReadGuard<'_, HashMap<ServiceLookupKey, StoredService>> {
        self.inner
            .shared
            .services
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_shared(
        &self,
    ) -> std::sync::RwLockWriteGuard<'_, HashMap<ServiceLookupKey, StoredService>> {
        self.inner
            .shared
            .services
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns `true` if this scope has been disposed.
    #[must_use]
    pub fn is_disposed(&self) -> bool {
        self.lock_state().disposed
    }

    /// Returns a clone of this scope's cancellation token.
    #[must_use]
    pub fn cancel_token(&self) -> CancellationToken {
        self.inner.cancel.clone()
    }

    /// Returns a cloneable handle to the kernel's [`EventBus`].
    #[must_use]
    pub fn bus(&self) -> EventBus {
        self.inner.bus.clone()
    }

    /// Returns a cloneable handle to this scope's [`InterceptorRegistry`], which runs
    /// inherited ancestor interceptors and this scope's own registrations.
    #[must_use]
    pub fn interceptors(&self) -> InterceptorRegistry {
        self.inner.interceptors.clone()
    }

    /// Forks a child scope inheriting cancellation, event bus, interceptors, and ancestor services.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if the parent scope is already disposed.
    pub fn fork(&self, label: impl Into<String>) -> Result<Self, KernelError> {
        let child_label = label.into();
        let child_id = self.inner.shared.alloc_scope_id();
        let child = Self {
            inner: Arc::new(ScopeInner {
                id: child_id,
                label: child_label.clone(),
                parent: Some(Arc::downgrade(&self.inner)),
                shared: Arc::clone(&self.inner.shared),
                bus: self.inner.bus.clone(),
                interceptors: self.inner.interceptors.child(),
                cancel: self.inner.cancel.child_token(),
                state: Mutex::new(ScopeState::new()),
            }),
        };

        {
            let mut state = self.lock_state();
            if state.disposed {
                return Err(KernelError::ScopeDisposed {
                    scope_id: self.inner.id,
                });
            }
            state.children.push(child.clone());
        }

        self.inner.bus.publish(KernelEvent::ScopeForked {
            scope_id: child_id,
            parent_id: self.inner.id,
            label: child_label,
        });

        Ok(child)
    }

    /// Registers a service in the kernel-wide shared capability table (unnamed default slot)
    /// bound to this scope's lifecycle.
    ///
    /// When this scope is disposed, the service is automatically unregistered.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if this scope is disposed, or
    /// [`KernelError::DuplicateCapability`] if the slot is already occupied.
    pub fn provide<T: ?Sized + Send + Sync + 'static>(
        &self,
        service: Arc<T>,
    ) -> Result<(), KernelError> {
        self.provide_shared_impl(None, service)
    }

    /// Registers a service in the kernel-wide shared capability table under a named slot,
    /// bound to this scope's lifecycle.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if this scope is disposed, or
    /// [`KernelError::DuplicateCapability`] if the slot is already occupied.
    pub fn provide_named<T: ?Sized + Send + Sync + 'static>(
        &self,
        slot: SlotName,
        service: Arc<T>,
    ) -> Result<(), KernelError> {
        self.provide_shared_impl(Some(slot), service)
    }

    /// Registers a local service override visible only to this scope and its descendants.
    ///
    /// Child overrides shadow parent and kernel-wide providers for the same `(TypeId, slot)`.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if this scope is already disposed.
    pub fn provide_local<T: ?Sized + Send + Sync + 'static>(
        &self,
        service: Arc<T>,
    ) -> Result<(), KernelError> {
        self.provide_local_impl(None, service)
    }

    /// Registers a named local service override visible only to this scope and its descendants.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if this scope is already disposed.
    pub fn provide_local_named<T: ?Sized + Send + Sync + 'static>(
        &self,
        slot: SlotName,
        service: Arc<T>,
    ) -> Result<(), KernelError> {
        self.provide_local_impl(Some(slot), service)
    }

    /// Resolves a default-slot service by walking local overrides up the scope chain and then
    /// checking the shared kernel capability table.
    #[must_use]
    pub fn resolve<T: ?Sized + Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.resolve_impl(None)
    }

    /// Resolves a named-slot service by walking local overrides up the scope chain and then
    /// checking the shared kernel capability table.
    #[must_use]
    pub fn resolve_named<T: ?Sized + Send + Sync + 'static>(
        &self,
        slot: &SlotName,
    ) -> Option<Arc<T>> {
        self.resolve_impl(Some(slot))
    }

    /// Resolves a default-slot service or returns [`KernelError::ServiceNotFound`].
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ServiceNotFound`] if no provider is active.
    pub fn require<T: ?Sized + Send + Sync + 'static>(&self) -> Result<Arc<T>, KernelError> {
        self.resolve::<T>()
            .ok_or_else(|| KernelError::ServiceNotFound {
                service: type_name::<T>().to_owned(),
            })
    }

    /// Resolves a named-slot service or returns [`KernelError::ServiceNotFound`].
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ServiceNotFound`] if no provider is active for `slot`.
    pub fn require_named<T: ?Sized + Send + Sync + 'static>(
        &self,
        slot: &SlotName,
    ) -> Result<Arc<T>, KernelError> {
        self.resolve_named::<T>(slot)
            .ok_or_else(|| KernelError::ServiceNotFound {
                service: format!("{}[{slot}]", type_name::<T>()),
            })
    }

    /// Collects all active providers of interface `T` visible from this scope.
    ///
    /// More specific local overrides shadow ancestor and global entries sharing the same slot.
    #[must_use]
    pub fn resolve_all<T: ?Sized + Send + Sync + 'static>(
        &self,
    ) -> BTreeMap<Option<SlotName>, Arc<T>> {
        let target_type = TypeId::of::<Arc<T>>();
        let mut results: BTreeMap<Option<SlotName>, Arc<T>> = BTreeMap::new();

        // Start from shared root services (lowest precedence).
        {
            let shared = self.read_shared();
            for ((ty, slot), stored) in shared.iter() {
                if *ty == target_type
                    && let Some(svc) = stored.value.downcast_ref::<Arc<T>>()
                {
                    results.insert(slot.clone(), Arc::clone(svc));
                }
            }
        }

        // Collect ancestor chain from root down to `self` so closer scopes shadow ancestors.
        let mut chain = Vec::new();
        let mut current = Some(Arc::clone(&self.inner));
        while let Some(node) = current {
            let parent = node.parent.as_ref().and_then(Weak::upgrade);
            chain.push(node);
            current = parent;
        }
        chain.reverse();

        for node in chain {
            let state = node.lock_state();
            for ((ty, slot), stored) in &state.local_services {
                if *ty == target_type
                    && let Some(svc) = stored.value.downcast_ref::<Arc<T>>()
                {
                    results.insert(slot.clone(), Arc::clone(svc));
                }
            }
        }

        results
    }

    /// Registers a synchronous cleanup callback executed in LIFO order when this scope disposes.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if this scope is already disposed.
    pub fn on_dispose(&self, cleanup: impl FnOnce() + Send + 'static) -> Result<(), KernelError> {
        let mut state = self.lock_state();
        if state.disposed {
            return Err(KernelError::ScopeDisposed {
                scope_id: self.inner.id,
            });
        }
        state.cleanups.push(CleanupAction::Sync(Box::new(cleanup)));
        Ok(())
    }

    /// Registers an asynchronous cleanup callback executed in LIFO order when this scope disposes.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if this scope is already disposed.
    pub fn on_dispose_async<F, Fut>(&self, cleanup: F) -> Result<(), KernelError>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut state = self.lock_state();
        if state.disposed {
            return Err(KernelError::ScopeDisposed {
                scope_id: self.inner.id,
            });
        }
        state
            .cleanups
            .push(CleanupAction::Async(Box::new(move || Box::pin(cleanup()))));
        Ok(())
    }

    /// Registers an interceptor for hook point `H` that is automatically removed on scope disposal.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if this scope is already disposed.
    pub fn intercept<H: HookPoint>(
        &self,
        priority: Priority,
        handler: Arc<dyn Interceptor<H>>,
    ) -> Result<InterceptorId, KernelError> {
        if self.is_disposed() {
            return Err(KernelError::ScopeDisposed {
                scope_id: self.inner.id,
            });
        }

        let id = self.inner.interceptors.register::<H>(priority, handler);
        let registry = self.inner.interceptors.clone();
        if let Err(err) = self.on_dispose(move || {
            let _ = registry.unregister::<H>(id);
        }) {
            // Roll back immediately if scope raced into disposal.
            let _ = self.inner.interceptors.unregister::<H>(id);
            return Err(err);
        }

        Ok(id)
    }

    /// Registers an interceptor on the **root** scope's registry so it applies to every scope
    /// in the kernel, while binding its cleanup to this scope's disposal.
    ///
    /// Use this for cross-cutting gates such as policy; ordinary [`intercept`](Self::intercept)
    /// registrations stay local to this scope and its descendants.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if this scope is already disposed.
    pub fn intercept_global<H: HookPoint>(
        &self,
        priority: Priority,
        handler: Arc<dyn Interceptor<H>>,
    ) -> Result<InterceptorId, KernelError> {
        if self.is_disposed() {
            return Err(KernelError::ScopeDisposed {
                scope_id: self.inner.id,
            });
        }
        let root = self.root_scope();
        let registry = root.inner.interceptors.clone();
        let id = registry.register::<H>(priority, handler);
        let cleanup_registry = registry.clone();
        if let Err(err) = self.on_dispose(move || {
            let _ = cleanup_registry.unregister::<H>(id);
        }) {
            // Roll back immediately if this scope raced into disposal.
            let _ = registry.unregister::<H>(id);
            return Err(err);
        }
        Ok(id)
    }

    fn root_scope(&self) -> Self {
        let mut current = self.clone();
        loop {
            let parent = current
                .inner
                .parent
                .as_ref()
                .and_then(std::sync::Weak::upgrade);
            match parent {
                Some(parent) => current = Self { inner: parent },
                None => return current,
            }
        }
    }

    /// Spawns a background task bound to this scope's lifecycle and cancellation token.
    ///
    /// Completed tasks automatically remove themselves from tracking. On scope disposal,
    /// remaining tasks are cancelled and drained or aborted according to [`ReloadMode`].
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if this scope is already disposed.
    pub fn spawn_task<F, Fut>(&self, task_fn: F) -> Result<(), KernelError>
    where
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let task_id = self.inner.shared.alloc_token();
        let cancel = self.inner.cancel.child_token();
        let weak_inner = Arc::downgrade(&self.inner);

        let mut state = self.lock_state();
        if state.disposed {
            return Err(KernelError::ScopeDisposed {
                scope_id: self.inner.id,
            });
        }

        let handle = tokio::spawn(async move {
            task_fn(cancel).await;
            if let Some(inner) = weak_inner.upgrade() {
                let mut state = inner.lock_state();
                state.tasks.remove(&task_id);
            }
        });
        state.tasks.insert(task_id, handle);
        Ok(())
    }

    /// Subscribes to events of type `E` in a scoped background task that stops on disposal.
    ///
    /// Subscription happens synchronously before returning so immediately published events are
    /// never missed.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ScopeDisposed`] if this scope is already disposed.
    pub fn on_event<E, F, Fut>(&self, handler: F) -> Result<(), KernelError>
    where
        E: Send + Sync + 'static,
        F: Fn(Arc<E>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut sub = self.inner.bus.subscribe::<E>();
        self.spawn_task(move |cancel| async move {
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    received = sub.recv() => match received {
                        Ok(event) => handler(event).await,
                        Err(BusRecvError::Lagged { skipped }) => {
                            tracing::warn!(skipped, event_type = type_name::<E>(), "scoped event listener lagged");
                        }
                        Err(BusRecvError::Closed) => break,
                    }
                }
            }
        })
    }

    /// Captures a point-in-time [`ScopeSnapshot`] of this scope and its active subtree.
    #[must_use]
    pub fn snapshot(&self) -> ScopeSnapshot {
        let (disposed, active_tasks, local_capabilities, children) = {
            let state = self.lock_state();
            let mut local_capabilities: Vec<String> = state
                .local_services
                .values()
                .map(|svc| svc.label.clone())
                .collect();
            local_capabilities.sort();
            (
                state.disposed,
                state.tasks.len(),
                local_capabilities,
                state.children.clone(),
            )
        };

        ScopeSnapshot {
            id: self.inner.id,
            label: self.inner.label.clone(),
            disposed,
            active_tasks,
            local_capabilities,
            children: children.iter().map(Self::snapshot).collect(),
        }
    }

    /// Disposes this scope using [`ReloadMode::default`].
    pub async fn dispose(&self) {
        self.dispose_with(ReloadMode::default()).await;
    }

    /// Disposes this scope, all descendant scopes, tracked tasks, and LIFO cleanup callbacks.
    ///
    /// Calling `dispose_with` multiple times is idempotent.
    pub fn dispose_with(&self, mode: ReloadMode) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let (children, tasks, cleanups) = {
                let mut state = self.lock_state();
                if state.disposed {
                    return;
                }
                state.disposed = true;
                state.local_services.clear();
                (
                    std::mem::take(&mut state.children),
                    std::mem::take(&mut state.tasks),
                    std::mem::take(&mut state.cleanups),
                )
            };

            // Signal cancellation to this scope and all child scopes first.
            self.inner.cancel.cancel();

            // Dispose children in reverse creation order.
            for child in children.into_iter().rev() {
                child.dispose_with(mode).await;
            }

            // Tear down tracked tasks owned directly by this scope.
            teardown_tasks(tasks, mode).await;

            // Execute cleanup actions in LIFO order.
            for action in cleanups.into_iter().rev() {
                match action {
                    CleanupAction::Sync(func) => func(),
                    CleanupAction::Async(func) => func().await,
                }
            }

            // Detach from parent scope to avoid retaining disposed sub-scopes.
            self.detach_from_parent();

            self.inner.bus.publish(KernelEvent::ScopeDisposed {
                scope_id: self.inner.id,
                label: self.inner.label.clone(),
            });
        })
    }

    fn detach_from_parent(&self) {
        if let Some(parent_weak) = &self.inner.parent
            && let Some(parent) = parent_weak.upgrade()
        {
            let mut parent_state = parent
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            parent_state
                .children
                .retain(|sibling| sibling.inner.id != self.inner.id);
        }
    }

    fn provide_shared_impl<T: ?Sized + Send + Sync + 'static>(
        &self,
        slot: Option<SlotName>,
        service: Arc<T>,
    ) -> Result<(), KernelError> {
        if self.is_disposed() {
            return Err(KernelError::ScopeDisposed {
                scope_id: self.inner.id,
            });
        }

        let label = format_service_label::<T>(slot.as_ref());
        let key = (TypeId::of::<Arc<T>>(), slot);
        let token = self.inner.shared.alloc_token();

        {
            let mut shared = self.write_shared();
            if shared.contains_key(&key) {
                return Err(KernelError::DuplicateCapability { capability: label });
            }
            shared.insert(
                key.clone(),
                StoredService {
                    token,
                    label,
                    value: Box::new(service),
                },
            );
        }

        let shared_ref = Arc::clone(&self.inner.shared);
        let cleanup_key = key.clone();
        if let Err(err) = self.on_dispose(move || {
            let mut shared = shared_ref
                .services
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if shared
                .get(&cleanup_key)
                .is_some_and(|existing| existing.token == token)
            {
                shared.remove(&cleanup_key);
            }
        }) {
            let mut shared = self.write_shared();
            if shared
                .get(&key)
                .is_some_and(|existing| existing.token == token)
            {
                shared.remove(&key);
            }
            return Err(err);
        }

        Ok(())
    }

    fn provide_local_impl<T: ?Sized + Send + Sync + 'static>(
        &self,
        slot: Option<SlotName>,
        service: Arc<T>,
    ) -> Result<(), KernelError> {
        let label = format_service_label::<T>(slot.as_ref());
        let key = (TypeId::of::<Arc<T>>(), slot);
        let token = self.inner.shared.alloc_token();

        let mut state = self.lock_state();
        if state.disposed {
            return Err(KernelError::ScopeDisposed {
                scope_id: self.inner.id,
            });
        }
        state.local_services.insert(
            key,
            StoredService {
                token,
                label,
                value: Box::new(service),
            },
        );
        Ok(())
    }

    fn resolve_impl<T: ?Sized + Send + Sync + 'static>(
        &self,
        slot: Option<&SlotName>,
    ) -> Option<Arc<T>> {
        let key = (TypeId::of::<Arc<T>>(), slot.cloned());

        let mut current = Some(Arc::clone(&self.inner));
        while let Some(node) = current {
            let found = {
                let state = node
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state
                    .local_services
                    .get(&key)
                    .and_then(|stored| stored.value.downcast_ref::<Arc<T>>())
                    .map(Arc::clone)
            };
            if found.is_some() {
                return found;
            }
            current = node.parent.as_ref().and_then(Weak::upgrade);
        }

        let shared = self.read_shared();
        shared
            .get(&key)
            .and_then(|stored| stored.value.downcast_ref::<Arc<T>>())
            .map(Arc::clone)
    }
}

fn format_service_label<T: ?Sized>(slot: Option<&SlotName>) -> String {
    match slot {
        Some(name) => format!("{}[{name}]", type_name::<T>()),
        None => type_name::<T>().to_owned(),
    }
}

async fn teardown_tasks(tasks: HashMap<u64, JoinHandle<()>>, mode: ReloadMode) {
    if tasks.is_empty() {
        return;
    }

    let handles: Vec<JoinHandle<()>> = tasks.into_values().collect();
    match mode {
        ReloadMode::Immediate => {
            for handle in &handles {
                handle.abort();
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
        ReloadMode::Drain(grace) => {
            let deadline = tokio::time::Instant::now() + grace;
            for mut handle in handles {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero()
                    || tokio::time::timeout(remaining, &mut handle).await.is_err()
                {
                    handle.abort();
                    let _ = handle.await;
                }
            }
        }
    }
}
