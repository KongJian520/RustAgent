//! Type-keyed broadcast event bus for read-only fact propagation.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::broadcast;

use crate::id::{PluginId, ScopeId};

/// Default per-channel broadcast capacity for [`EventBus`].
pub const DEFAULT_CHANNEL_CAPACITY: usize = 512;

/// Errors returned when receiving events from an [`EventSubscription`].
#[non_exhaustive]
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum BusRecvError {
    /// The subscriber fell behind and missed `skipped` events.
    #[error("event subscriber lagged behind by {skipped} events")]
    Lagged {
        /// Number of dropped events.
        skipped: u64,
    },

    /// The underlying event bus channel was closed.
    #[error("event bus channel closed")]
    Closed,
}

/// Typed receiver subscribed to events of type `E` on an [`EventBus`].
#[derive(Debug)]
pub struct EventSubscription<E> {
    rx: broadcast::Receiver<Arc<E>>,
}

impl<E: Send + Sync + 'static> EventSubscription<E> {
    /// Awaits the next published event of type `E`.
    ///
    /// # Errors
    ///
    /// Returns [`BusRecvError::Lagged`] if the subscriber fell behind the ring buffer, or
    /// [`BusRecvError::Closed`] if the channel has closed.
    pub async fn recv(&mut self) -> Result<Arc<E>, BusRecvError> {
        match self.rx.recv().await {
            Ok(event) => Ok(event),
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                Err(BusRecvError::Lagged { skipped })
            }
            Err(broadcast::error::RecvError::Closed) => Err(BusRecvError::Closed),
        }
    }

    /// Attempts to receive the next event without blocking.
    ///
    /// Returns `Ok(None)` when no event is currently queued.
    ///
    /// # Errors
    ///
    /// Returns [`BusRecvError::Lagged`] or [`BusRecvError::Closed`] on ring overflow or closure.
    pub fn try_recv(&mut self) -> Result<Option<Arc<E>>, BusRecvError> {
        match self.rx.try_recv() {
            Ok(event) => Ok(Some(event)),
            Err(broadcast::error::TryRecvError::Empty) => Ok(None),
            Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                Err(BusRecvError::Lagged { skipped })
            }
            Err(broadcast::error::TryRecvError::Closed) => Err(BusRecvError::Closed),
        }
    }
}

/// Cloneable handle to the kernel's type-keyed publish/subscribe event bus.
///
/// Any `Send + Sync + 'static` type `E` automatically gets its own isolated broadcast channel
/// without requiring the kernel to know about downstream domain event types.
#[derive(Debug, Clone)]
pub struct EventBus {
    inner: Arc<EventBusInner>,
}

#[derive(Debug)]
struct EventBusInner {
    capacity: usize,
    channels: RwLock<HashMap<TypeId, Box<dyn Any + Send + Sync>>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    /// Creates an event bus using [`DEFAULT_CHANNEL_CAPACITY`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CHANNEL_CAPACITY)
    }

    /// Creates an event bus with an explicit per-type broadcast ring capacity.
    ///
    /// # Panics
    ///
    /// Panics if `capacity` is zero.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        assert!(capacity > 0, "event bus channel capacity must be non-zero");
        Self {
            inner: Arc::new(EventBusInner {
                capacity,
                channels: RwLock::new(HashMap::new()),
            }),
        }
    }

    /// Publishes an event to all active subscribers of type `E`.
    ///
    /// Returns the number of active subscribers that received the event.
    pub fn publish<E: Send + Sync + 'static>(&self, event: E) -> usize {
        let sender = self.sender_for::<E>();
        sender.send(Arc::new(event)).unwrap_or(0)
    }

    /// Subscribes to future events of type `E`.
    #[must_use]
    pub fn subscribe<E: Send + Sync + 'static>(&self) -> EventSubscription<E> {
        let sender = self.sender_for::<E>();
        EventSubscription {
            rx: sender.subscribe(),
        }
    }

    /// Returns the current number of active subscribers for event type `E`.
    #[must_use]
    pub fn subscriber_count<E: Send + Sync + 'static>(&self) -> usize {
        let channels = self.read_channels();
        channels
            .get(&TypeId::of::<E>())
            .and_then(|boxed| boxed.downcast_ref::<broadcast::Sender<Arc<E>>>())
            .map_or(0, broadcast::Sender::receiver_count)
    }

    fn read_channels(
        &self,
    ) -> std::sync::RwLockReadGuard<'_, HashMap<TypeId, Box<dyn Any + Send + Sync>>> {
        self.inner
            .channels
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_channels(
        &self,
    ) -> std::sync::RwLockWriteGuard<'_, HashMap<TypeId, Box<dyn Any + Send + Sync>>> {
        self.inner
            .channels
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn sender_for<E: Send + Sync + 'static>(&self) -> broadcast::Sender<Arc<E>> {
        let type_id = TypeId::of::<E>();
        {
            let channels = self.read_channels();
            if let Some(existing) = channels.get(&type_id) {
                return existing
                    .downcast_ref::<broadcast::Sender<Arc<E>>>()
                    .expect("event bus type mismatch")
                    .clone();
            }
        }

        let mut channels = self.write_channels();
        let entry = channels.entry(type_id).or_insert_with(|| {
            let (tx, _rx) = broadcast::channel::<Arc<E>>(self.inner.capacity);
            Box::new(tx)
        });
        entry
            .downcast_ref::<broadcast::Sender<Arc<E>>>()
            .expect("event bus type mismatch")
            .clone()
    }
}

/// Lifecycle facts emitted by `harness-kernel` itself onto its [`EventBus`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum KernelEvent {
    /// A new child scope was forked in the scope tree.
    ScopeForked {
        /// Identifier of the newly created child scope.
        scope_id: ScopeId,
        /// Identifier of its parent scope.
        parent_id: ScopeId,
        /// Human-readable label for inspection.
        label: String,
    },

    /// A scope completed disposal and effect unwinding.
    ScopeDisposed {
        /// Identifier of the disposed scope.
        scope_id: ScopeId,
        /// Human-readable label for inspection.
        label: String,
    },

    /// A plugin was successfully mounted into its own scope.
    PluginMounted {
        /// Identifier of the mounted plugin.
        plugin_id: PluginId,
        /// Scope assigned to the plugin.
        scope_id: ScopeId,
    },

    /// A plugin and its bound scope were disposed.
    PluginDisposed {
        /// Identifier of the disposed plugin.
        plugin_id: PluginId,
        /// Scope that was disposed.
        scope_id: ScopeId,
    },

    /// A profile reconciliation completed.
    ProfileReconciled {
        /// Newly mounted plugins.
        added: Vec<PluginId>,
        /// Removed plugins.
        removed: Vec<PluginId>,
        /// Reloaded plugins (changed config or cascaded dependency).
        reloaded: Vec<PluginId>,
    },
}
