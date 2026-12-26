//! Zero-privilege, Cordis-inspired plugin microkernel for `ai-harness-rs`.
//!
//! `harness-kernel` intentionally contains no AI, prompt, model, or tool logic. It provides:
//!
//! - [`Scope`]: hierarchical lifecycle scopes with scoped dependency injection and LIFO effect unwinding.
//! - [`EventBus`]: type-keyed broadcast channel for read-only facts and [`KernelEvent`]s.
//! - [`InterceptorRegistry`]: priority-ordered async pipelines for mutating, short-circuiting, or aborting calls.
//! - [`ProfileDocument`]: layered TOML configuration with deterministic deep-merge semantics.
//! - [`Kernel`]: dependency-aware plugin reconciler enabling runtime hot-swapping and cascade reloads.

mod bus;
mod error;
mod future;
mod id;
mod interceptor;
mod kernel;
mod plugin;
mod profile;
mod scope;
mod settings;

pub use bus::{BusRecvError, DEFAULT_CHANNEL_CAPACITY, EventBus, EventSubscription, KernelEvent};
pub use error::KernelError;
pub use future::BoxFuture;
pub use id::{CapabilityKey, InterceptorId, PluginId, Priority, ScopeId, SlotName};
pub use interceptor::{
    FnInterceptor, HookPoint, InterceptOutcome, InterceptResult, Interceptor, InterceptorRegistry,
    fn_interceptor,
};
pub use kernel::{Kernel, KernelSnapshot, MountedPluginSnapshot, ReconcileReport};
pub use plugin::{Plugin, PluginCatalog, PluginFactory, PluginManifest};
pub use profile::{PluginConfigEntry, ProfileDocument};
pub use scope::{ReloadMode, Scope, ScopeSnapshot};
pub use settings::{
    __join_doc_lines, __setting_default_json, SettingFieldSchema, SettingValueKind,
    SettingValueType, SettingsRegistry, SettingsScope, SettingsSection, SettingsSectionSchema,
    TypedPlugin, TypedPluginAdapter,
};

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<EventBus>();
    assert_send_sync::<InterceptorRegistry>();
    assert_send_sync::<Scope>();
    assert_send_sync::<Kernel>();
    assert_send_sync::<KernelError>();
    assert_send_sync::<SettingsRegistry>();
};
