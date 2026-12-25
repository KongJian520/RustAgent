//! Core microkernel runtime and dependency-aware profile reconciler.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

use crate::bus::{EventBus, KernelEvent};
use crate::error::KernelError;
use crate::id::{CapabilityKey, PluginId, ScopeId};
use crate::interceptor::InterceptorRegistry;
use crate::plugin::{PluginCatalog, PluginManifest};
use crate::profile::{PluginConfigEntry, ProfileDocument};
use crate::scope::{ReloadMode, Scope, ScopeSnapshot};
use crate::settings::SettingsRegistry;

/// Summary returned after reconciling the kernel to a new [`ProfileDocument`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileReport {
    /// Plugins mounted for the first time in this reconciliation.
    pub added: Vec<PluginId>,
    /// Plugins removed and disposed in this reconciliation.
    pub removed: Vec<PluginId>,
    /// Plugins disposed and re-mounted due to config changes or upstream dependency changes.
    pub reloaded: Vec<PluginId>,
    /// Plugins that remained mounted untouched.
    pub unchanged: Vec<PluginId>,
}

/// Snapshot metadata for a single mounted plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountedPluginSnapshot {
    /// Plugin identifier.
    pub id: PluginId,
    /// Scope assigned to this mounted plugin.
    pub scope_id: ScopeId,
    /// Capabilities provided by this plugin.
    pub provides: Vec<CapabilityKey>,
    /// Required capabilities declared by this plugin.
    pub requires: Vec<CapabilityKey>,
    /// Optional capabilities declared by this plugin.
    pub optional: Vec<CapabilityKey>,
}

/// Complete live runtime snapshot of the kernel for inspection and UI rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelSnapshot {
    /// Currently mounted plugins in mount order.
    pub mounted_plugins: Vec<MountedPluginSnapshot>,
    /// Root scope tree snapshot.
    pub root_scope: ScopeSnapshot,
}

struct MountedPlugin {
    scope: Scope,
    manifest: PluginManifest,
    config: PluginConfigEntry,
    mount_order: usize,
}

/// Zero-privilege microkernel managing plugin scopes, dependency topology, and hot reconfiguration.
pub struct Kernel {
    root_scope: Scope,
    catalog: PluginCatalog,
    settings_registry: Arc<SettingsRegistry>,
    active_profile: RwLock<ProfileDocument>,
    mounted: RwLock<BTreeMap<PluginId, MountedPlugin>>,
    reconcile_gate: AsyncMutex<()>,
}

impl fmt::Debug for Kernel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kernel")
            .field("root_scope", &self.root_scope)
            .field("catalog", &self.catalog)
            .finish_non_exhaustive()
    }
}

impl Kernel {
    /// Creates a new kernel instance backed by the provided [`PluginCatalog`].
    #[must_use]
    pub fn new(catalog: PluginCatalog) -> Self {
        let root_scope = Scope::root("kernel");
        let settings_registry = Arc::new(SettingsRegistry::new());
        for schema in catalog.settings_schemas() {
            settings_registry.register_schema(schema);
        }
        let _ = root_scope.provide_local::<SettingsRegistry>(Arc::clone(&settings_registry));
        Self {
            root_scope,
            catalog,
            settings_registry,
            active_profile: RwLock::new(ProfileDocument::new()),
            mounted: RwLock::new(BTreeMap::new()),
            reconcile_gate: AsyncMutex::new(()),
        }
    }

    /// Returns a handle to the kernel's [`SettingsRegistry`].
    #[must_use]
    pub fn settings_registry(&self) -> Arc<SettingsRegistry> {
        Arc::clone(&self.settings_registry)
    }

    /// Returns a clone of the kernel's root [`Scope`].
    #[must_use]
    pub fn root_scope(&self) -> Scope {
        self.root_scope.clone()
    }

    /// Returns a clone of the kernel's [`EventBus`].
    #[must_use]
    pub fn bus(&self) -> EventBus {
        self.root_scope.bus()
    }

    /// Returns a clone of the kernel's [`InterceptorRegistry`].
    #[must_use]
    pub fn interceptors(&self) -> InterceptorRegistry {
        self.root_scope.interceptors()
    }

    fn read_active_profile(&self) -> std::sync::RwLockReadGuard<'_, ProfileDocument> {
        self.active_profile
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_active_profile(&self) -> std::sync::RwLockWriteGuard<'_, ProfileDocument> {
        self.active_profile
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn read_mounted(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<PluginId, MountedPlugin>> {
        self.mounted
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_mounted(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<PluginId, MountedPlugin>> {
        self.mounted
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns the currently active [`ProfileDocument`].
    #[must_use]
    pub fn active_profile(&self) -> ProfileDocument {
        self.read_active_profile().clone()
    }

    /// Returns a live [`KernelSnapshot`] of mounted plugins and the full scope tree.
    #[must_use]
    pub fn inspect(&self) -> KernelSnapshot {
        let mut mounted_list: Vec<(usize, MountedPluginSnapshot)> = {
            let mounted = self.read_mounted();
            mounted
                .values()
                .map(|entry| {
                    (
                        entry.mount_order,
                        MountedPluginSnapshot {
                            id: entry.manifest.id.clone(),
                            scope_id: entry.scope.id(),
                            provides: entry.manifest.provides.clone(),
                            requires: entry.manifest.requires.clone(),
                            optional: entry.manifest.optional.clone(),
                        },
                    )
                })
                .collect()
        };
        mounted_list.sort_by_key(|(order, _)| *order);

        KernelSnapshot {
            mounted_plugins: mounted_list.into_iter().map(|(_, snap)| snap).collect(),
            root_scope: self.root_scope.snapshot(),
        }
    }

    /// Reconciles the running plugin set to match `target`, disposing removed or impacted
    /// plugins in reverse dependency order and mounting new or reloaded plugins in topological order.
    ///
    /// Untouched plugins whose configuration and transitive dependencies did not change stay
    /// running without interruption.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError`] if a referenced plugin is unknown, a capability is missing or
    /// duplicated, a dependency cycle exists, or a plugin fails during `mount`.
    pub async fn reconcile(
        &self,
        target: ProfileDocument,
        mode: ReloadMode,
    ) -> Result<ReconcileReport, KernelError> {
        let _reconcile_guard = self.reconcile_gate.lock().await;

        let previous_profile = self.active_profile();
        let plan = self.build_reconcile_plan(&target)?;
        self.dispose_plugin_ids(&plan.to_dispose, mode).await;
        let report = match self.mount_planned_plugins(&plan).await {
            Ok(report) => report,
            Err(err) => {
                // Best-effort rollback: dispose any new plugins that did mount, then
                // re-apply the previous profile through the same plan/mount machinery.
                if let Ok(rollback_plan) = self.build_reconcile_plan(&previous_profile) {
                    self.dispose_plugin_ids(&rollback_plan.to_dispose, mode)
                        .await;
                    if let Err(rollback_err) = self.mount_planned_plugins(&rollback_plan).await {
                        tracing::error!(
                            error = %rollback_err,
                            "reconcile rollback after failed mount also failed"
                        );
                    }
                }
                return Err(err);
            }
        };

        *self.write_active_profile() = target;

        self.root_scope
            .bus()
            .publish(KernelEvent::ProfileReconciled {
                added: report.added.clone(),
                removed: report.removed.clone(),
                reloaded: report.reloaded.clone(),
            });

        Ok(report)
    }

    /// Gracefully shuts down all mounted plugins in reverse mount order and disposes the root scope.
    pub async fn shutdown(&self, mode: ReloadMode) {
        let _reconcile_guard = self.reconcile_gate.lock().await;

        let mut to_dispose: Vec<(usize, PluginId, MountedPlugin)> = {
            let mut mounted = self.write_mounted();
            std::mem::take(&mut *mounted)
                .into_iter()
                .map(|(id, item)| (item.mount_order, id, item))
                .collect()
        };
        to_dispose.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

        for (_, plugin_id, entry) in to_dispose {
            let scope_id = entry.scope.id();
            entry.scope.dispose_with(mode).await;
            self.root_scope.bus().publish(KernelEvent::PluginDisposed {
                plugin_id,
                scope_id,
            });
        }

        self.root_scope.dispose_with(mode).await;
    }

    fn build_reconcile_plan(&self, target: &ProfileDocument) -> Result<ReconcilePlan, KernelError> {
        let enabled_target: BTreeMap<PluginId, PluginConfigEntry> = target
            .enabled_plugins()
            .map(|(id, cfg)| (id.clone(), cfg.clone()))
            .collect();

        let mut target_manifests: BTreeMap<PluginId, PluginManifest> = BTreeMap::new();
        for (plugin_id, cfg) in &enabled_target {
            let factory =
                self.catalog
                    .get(plugin_id)
                    .ok_or_else(|| KernelError::UnknownPlugin {
                        plugin_id: plugin_id.clone(),
                    })?;
            target_manifests.insert(plugin_id.clone(), factory.manifest(&cfg.settings)?);
        }

        let target_graph = DependencyGraph::build(&target_manifests)?;
        let topo_order = target_graph.topological_order()?;

        let current_snapshot: BTreeMap<PluginId, (PluginManifest, PluginConfigEntry, usize)> = {
            let mounted = self.read_mounted();
            mounted
                .iter()
                .map(|(id, item)| {
                    (
                        id.clone(),
                        (item.manifest.clone(), item.config.clone(), item.mount_order),
                    )
                })
                .collect()
        };

        let mut directly_removed = BTreeSet::new();
        let mut seeds = BTreeSet::new();
        for id in current_snapshot.keys() {
            if !enabled_target.contains_key(id) {
                directly_removed.insert(id.clone());
                seeds.insert(id.clone());
            }
        }
        for (id, new_cfg) in &enabled_target {
            match current_snapshot.get(id) {
                None => {
                    seeds.insert(id.clone());
                }
                Some((_, old_cfg, _)) if old_cfg != new_cfg => {
                    seeds.insert(id.clone());
                }
                Some(_) => {}
            }
        }

        let old_manifests: BTreeMap<PluginId, PluginManifest> = current_snapshot
            .iter()
            .map(|(id, (manifest, _, _))| (id.clone(), manifest.clone()))
            .collect();
        let old_dependents = build_reverse_edges(&old_manifests);
        let impacted = propagate_impact(&seeds, &old_dependents, &target_graph.dependents);

        let mut dispose_ordered: Vec<(usize, PluginId)> = current_snapshot
            .iter()
            .filter(|(id, _)| impacted.contains(*id))
            .map(|(id, (_, _, order))| (*order, id.clone()))
            .collect();
        dispose_ordered.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

        let previously_mounted = current_snapshot.into_keys().collect();
        Ok(ReconcilePlan {
            enabled_target,
            topo_order,
            to_dispose: dispose_ordered.into_iter().map(|(_, id)| id).collect(),
            removed: directly_removed.into_iter().collect(),
            impacted,
            previously_mounted,
        })
    }

    async fn dispose_plugin_ids(&self, plugin_ids: &[PluginId], mode: ReloadMode) {
        for plugin_id in plugin_ids {
            let removed_entry = self.write_mounted().remove(plugin_id);
            if let Some(entry) = removed_entry {
                let scope_id = entry.scope.id();
                entry.scope.dispose_with(mode).await;
                self.root_scope.bus().publish(KernelEvent::PluginDisposed {
                    plugin_id: plugin_id.clone(),
                    scope_id,
                });
            }
        }
    }

    async fn mount_planned_plugins(
        &self,
        plan: &ReconcilePlan,
    ) -> Result<ReconcileReport, KernelError> {
        let mut added = Vec::new();
        let mut reloaded = Vec::new();
        let mut unchanged = Vec::new();

        for (order_index, plugin_id) in plan.topo_order.iter().enumerate() {
            let was_mounted = plan.previously_mounted.contains(plugin_id);
            if was_mounted && !plan.impacted.contains(plugin_id) {
                if let Some(existing) = self.write_mounted().get_mut(plugin_id) {
                    existing.mount_order = order_index;
                }
                unchanged.push(plugin_id.clone());
                continue;
            }

            let factory =
                self.catalog
                    .get(plugin_id)
                    .ok_or_else(|| KernelError::UnknownPlugin {
                        plugin_id: plugin_id.clone(),
                    })?;
            let config = plan
                .enabled_target
                .get(plugin_id)
                .expect("enabled plugin config must exist")
                .clone();
            let plugin = factory.create();
            let manifest = plugin.manifest(&config.settings)?;

            let plugin_scope = self.root_scope.fork(format!("plugin:{plugin_id}"))?;
            if let Err(err) = plugin.mount(&plugin_scope, &config.settings).await {
                plugin_scope.dispose_with(ReloadMode::Immediate).await;
                return Err(err);
            }

            let scope_id = plugin_scope.id();
            self.write_mounted().insert(
                plugin_id.clone(),
                MountedPlugin {
                    scope: plugin_scope,
                    manifest,
                    config,
                    mount_order: order_index,
                },
            );

            self.root_scope.bus().publish(KernelEvent::PluginMounted {
                plugin_id: plugin_id.clone(),
                scope_id,
            });

            if was_mounted {
                reloaded.push(plugin_id.clone());
            } else {
                added.push(plugin_id.clone());
            }
        }

        Ok(ReconcileReport {
            added,
            removed: plan.removed.clone(),
            reloaded,
            unchanged,
        })
    }
}

struct ReconcilePlan {
    enabled_target: BTreeMap<PluginId, PluginConfigEntry>,
    topo_order: Vec<PluginId>,
    to_dispose: Vec<PluginId>,
    removed: Vec<PluginId>,
    impacted: BTreeSet<PluginId>,
    previously_mounted: BTreeSet<PluginId>,
}

struct DependencyGraph {
    nodes: BTreeSet<PluginId>,
    dependents: BTreeMap<PluginId, BTreeSet<PluginId>>,
    in_degree: BTreeMap<PluginId, usize>,
}

impl DependencyGraph {
    fn build(manifests: &BTreeMap<PluginId, PluginManifest>) -> Result<Self, KernelError> {
        let mut providers: BTreeMap<CapabilityKey, PluginId> = BTreeMap::new();
        let mut nodes = BTreeSet::new();
        let mut dependents: BTreeMap<PluginId, BTreeSet<PluginId>> = BTreeMap::new();
        let mut in_degree: BTreeMap<PluginId, usize> = BTreeMap::new();

        for (plugin_id, manifest) in manifests {
            nodes.insert(plugin_id.clone());
            dependents.entry(plugin_id.clone()).or_default();
            in_degree.entry(plugin_id.clone()).or_insert(0);

            for cap in &manifest.provides {
                if let Some(existing) = providers.insert(cap.clone(), plugin_id.clone()) {
                    return Err(KernelError::DuplicateCapability {
                        capability: format!("{cap} (provided by `{existing}` and `{plugin_id}`)"),
                    });
                }
            }
        }

        for (consumer_id, manifest) in manifests {
            for req in &manifest.requires {
                let provider_id =
                    providers
                        .get(req)
                        .ok_or_else(|| KernelError::MissingCapability {
                            plugin_id: consumer_id.clone(),
                            capability: req.clone(),
                        })?;
                if provider_id == consumer_id {
                    return Err(KernelError::DependencyCycle {
                        plugins: vec![consumer_id.to_string(), consumer_id.to_string()],
                    });
                }
                if dependents
                    .entry(provider_id.clone())
                    .or_default()
                    .insert(consumer_id.clone())
                {
                    *in_degree.entry(consumer_id.clone()).or_insert(0) += 1;
                }
            }

            for opt in &manifest.optional {
                if let Some(provider_id) = providers.get(opt)
                    && provider_id != consumer_id
                    && dependents
                        .entry(provider_id.clone())
                        .or_default()
                        .insert(consumer_id.clone())
                {
                    *in_degree.entry(consumer_id.clone()).or_insert(0) += 1;
                }
            }
        }

        Ok(Self {
            nodes,
            dependents,
            in_degree,
        })
    }

    fn topological_order(&self) -> Result<Vec<PluginId>, KernelError> {
        let mut in_degree = self.in_degree.clone();
        let mut ready: BTreeSet<PluginId> = in_degree
            .iter()
            .filter(|&(_, &deg)| deg == 0)
            .map(|(id, _)| id.clone())
            .collect();
        let mut order = Vec::with_capacity(self.nodes.len());

        while let Some(next) = ready.pop_first() {
            order.push(next.clone());
            if let Some(children) = self.dependents.get(&next) {
                for child in children {
                    if let Some(deg) = in_degree.get_mut(child) {
                        *deg -= 1;
                        if *deg == 0 {
                            ready.insert(child.clone());
                        }
                    }
                }
            }
        }

        if order.len() != self.nodes.len() {
            let cycle_nodes: Vec<String> = in_degree
                .into_iter()
                .filter(|&(_, deg)| deg > 0)
                .map(|(id, _)| id.to_string())
                .collect();
            return Err(KernelError::DependencyCycle {
                plugins: cycle_nodes,
            });
        }

        Ok(order)
    }
}

fn build_reverse_edges(
    manifests: &BTreeMap<PluginId, PluginManifest>,
) -> BTreeMap<PluginId, BTreeSet<PluginId>> {
    let mut providers: BTreeMap<CapabilityKey, PluginId> = BTreeMap::new();
    for (id, manifest) in manifests {
        for cap in &manifest.provides {
            providers.insert(cap.clone(), id.clone());
        }
    }

    let mut dependents: BTreeMap<PluginId, BTreeSet<PluginId>> = BTreeMap::new();
    for (consumer_id, manifest) in manifests {
        for cap in manifest.requires.iter().chain(&manifest.optional) {
            if let Some(provider_id) = providers.get(cap)
                && provider_id != consumer_id
            {
                dependents
                    .entry(provider_id.clone())
                    .or_default()
                    .insert(consumer_id.clone());
            }
        }
    }
    dependents
}

fn propagate_impact(
    seeds: &BTreeSet<PluginId>,
    old_dependents: &BTreeMap<PluginId, BTreeSet<PluginId>>,
    new_dependents: &BTreeMap<PluginId, BTreeSet<PluginId>>,
) -> BTreeSet<PluginId> {
    let mut impacted = BTreeSet::new();
    let mut queue = VecDeque::new();

    for seed in seeds {
        if impacted.insert(seed.clone()) {
            queue.push_back(seed.clone());
        }
    }

    while let Some(node) = queue.pop_front() {
        for graph in [old_dependents, new_dependents] {
            if let Some(children) = graph.get(&node) {
                for child in children {
                    if impacted.insert(child.clone()) {
                        queue.push_back(child.clone());
                    }
                }
            }
        }
    }

    impacted
}
