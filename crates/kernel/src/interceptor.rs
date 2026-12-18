//! Ordered async interceptor pipelines for mutating, short-circuiting, or aborting operations.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use crate::future::BoxFuture;
use crate::id::{InterceptorId, Priority};

/// Marker trait defining a typed interception point in the kernel or protocol layer.
pub trait HookPoint: Send + Sync + 'static {
    /// Mutable payload flowing through the interceptor pipeline.
    type Payload: Send + 'static;
    /// Value produced when an interceptor short-circuits the pipeline.
    type ShortCircuit: Send + 'static;
    /// Domain error returned when an interceptor aborts the operation.
    type Error: std::error::Error + Send + Sync + 'static;
}

/// Result produced by a single [`Interceptor`] invocation.
#[derive(Debug)]
pub enum InterceptOutcome<P, R> {
    /// Pass the (possibly modified) payload to the next interceptor.
    Continue(P),
    /// Stop running further interceptors and return a short-circuited value.
    ShortCircuit(R),
}

/// Outcome result type for a [`HookPoint`] interception step.
pub type InterceptResult<H> = Result<
    InterceptOutcome<<H as HookPoint>::Payload, <H as HookPoint>::ShortCircuit>,
    <H as HookPoint>::Error,
>;

/// Object-safe async interceptor attached to a [`HookPoint`].
pub trait Interceptor<H: HookPoint>: Send + Sync + 'static {
    /// Inspects or transforms `payload`, optionally short-circuiting or aborting.
    fn intercept(&self, payload: H::Payload) -> BoxFuture<'_, InterceptResult<H>>;
}

/// Wrapper turning an async closure into an [`Interceptor`].
pub struct FnInterceptor<F>(F);

impl<F> std::fmt::Debug for FnInterceptor<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("FnInterceptor").finish()
    }
}

impl<H, F> Interceptor<H> for FnInterceptor<F>
where
    H: HookPoint,
    F: Fn(H::Payload) -> BoxFuture<'static, InterceptResult<H>> + Send + Sync + 'static,
{
    fn intercept(&self, payload: H::Payload) -> BoxFuture<'_, InterceptResult<H>> {
        (self.0)(payload)
    }
}

/// Constructs an [`Interceptor`] from a closure returning a boxed future.
#[must_use]
pub fn fn_interceptor<H, F>(func: F) -> FnInterceptor<F>
where
    H: HookPoint,
    F: Fn(H::Payload) -> BoxFuture<'static, InterceptResult<H>> + Send + Sync + 'static,
{
    FnInterceptor(func)
}

/// Cloneable registry managing type-keyed ordered interceptor chains.
#[derive(Debug, Clone)]
pub struct InterceptorRegistry {
    inner: Arc<InterceptorRegistryInner>,
}

#[derive(Debug)]
struct InterceptorRegistryInner {
    next_id: AtomicU64,
    chains: RwLock<HashMap<TypeId, Box<dyn Any + Send + Sync>>>,
}

struct RegisteredEntry<H: HookPoint> {
    id: InterceptorId,
    priority: Priority,
    handler: Arc<dyn Interceptor<H>>,
}

struct TypedChain<H: HookPoint> {
    entries: Vec<RegisteredEntry<H>>,
}

impl<H: HookPoint> Default for TypedChain<H> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl Default for InterceptorRegistry {
    fn default() -> Self {
        Self::new()
    }
}

fn downcast_chain_mut<H: HookPoint>(entry: &mut Box<dyn Any + Send + Sync>) -> &mut TypedChain<H> {
    entry
        .downcast_mut::<TypedChain<H>>()
        .expect("interceptor chain keyed by TypeId::<H>")
}

impl InterceptorRegistry {
    /// Creates an empty interceptor registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(InterceptorRegistryInner {
                next_id: AtomicU64::new(1),
                chains: RwLock::new(HashMap::new()),
            }),
        }
    }

    fn read_chains(
        &self,
    ) -> std::sync::RwLockReadGuard<'_, HashMap<TypeId, Box<dyn Any + Send + Sync>>> {
        self.inner
            .chains
            .read()
            .expect("interceptor registry lock poisoned")
    }

    fn write_chains(
        &self,
    ) -> std::sync::RwLockWriteGuard<'_, HashMap<TypeId, Box<dyn Any + Send + Sync>>> {
        self.inner
            .chains
            .write()
            .expect("interceptor registry lock poisoned")
    }

    /// Registers an interceptor at `priority` for hook point `H`.
    ///
    /// Interceptors with equal priority execute in registration order.
    #[must_use]
    pub fn register<H: HookPoint>(
        &self,
        priority: Priority,
        handler: Arc<dyn Interceptor<H>>,
    ) -> InterceptorId {
        let id = InterceptorId(self.inner.next_id.fetch_add(1, Ordering::Relaxed));
        let mut chains = self.write_chains();
        let entry = chains
            .entry(TypeId::of::<H>())
            .or_insert_with(|| Box::new(TypedChain::<H>::default()));
        let chain = downcast_chain_mut::<H>(entry);
        chain.entries.push(RegisteredEntry {
            id,
            priority,
            handler,
        });
        chain.entries.sort_by_key(|item| (item.priority, item.id));
        id
    }

    /// Removes a previously registered interceptor by identifier.
    ///
    /// Returns `true` if an entry was removed.
    #[must_use]
    pub fn unregister<H: HookPoint>(&self, id: InterceptorId) -> bool {
        let mut chains = self.write_chains();
        let Some(entry) = chains.get_mut(&TypeId::of::<H>()) else {
            return false;
        };
        let chain = downcast_chain_mut::<H>(entry);
        let before = chain.entries.len();
        chain.entries.retain(|item| item.id != id);
        chain.entries.len() != before
    }

    /// Returns the number of interceptors currently registered for hook point `H`.
    #[must_use]
    pub fn len<H: HookPoint>(&self) -> usize {
        let chains = self.read_chains();
        chains
            .get(&TypeId::of::<H>())
            .and_then(|entry| entry.downcast_ref::<TypedChain<H>>())
            .map_or(0, |chain| chain.entries.len())
    }

    /// Returns `true` if no interceptors are registered for hook point `H`.
    #[must_use]
    pub fn is_empty<H: HookPoint>(&self) -> bool {
        self.len::<H>() == 0
    }

    /// Runs all interceptors registered for hook point `H` in priority order.
    ///
    /// The internal registry lock is released before awaiting any interceptor.
    ///
    /// # Errors
    ///
    /// Propagates the first `H::Error` returned by an interceptor, stopping the chain.
    pub async fn run<H: HookPoint>(&self, mut payload: H::Payload) -> InterceptResult<H> {
        let snapshot: Vec<Arc<dyn Interceptor<H>>> = {
            let chains = self.read_chains();
            chains
                .get(&TypeId::of::<H>())
                .and_then(|entry| entry.downcast_ref::<TypedChain<H>>())
                .map(|chain| {
                    chain
                        .entries
                        .iter()
                        .map(|e| Arc::clone(&e.handler))
                        .collect()
                })
                .unwrap_or_default()
        };

        for interceptor in snapshot {
            match interceptor.intercept(payload).await? {
                InterceptOutcome::Continue(next) => payload = next,
                InterceptOutcome::ShortCircuit(value) => {
                    return Ok(InterceptOutcome::ShortCircuit(value));
                }
            }
        }

        Ok(InterceptOutcome::Continue(payload))
    }
}
