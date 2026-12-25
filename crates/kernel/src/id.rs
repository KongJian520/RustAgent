//! Strongly typed identifiers used by the microkernel.

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::KernelError;

fn validate_ident(kind: &'static str, value: &str) -> Result<(), KernelError> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(KernelError::InvalidIdentifier {
            kind,
            value: value.to_owned(),
        });
    }
    Ok(())
}

mod serde_arc_str {
    use std::sync::Arc;

    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S>(value: &Arc<str>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(value)
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Arc<str>, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer).map(Arc::from)
    }
}

/// Unique identifier for a plugin within a [`crate::PluginCatalog`] and [`crate::ProfileDocument`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PluginId(Arc<str>);

impl PluginId {
    /// Creates a validated plugin identifier.
    ///
    /// Identifiers must be non-empty and contain only ASCII alphanumeric characters,
    /// `.`, `-`, or `_`.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::InvalidIdentifier`] if `raw` is empty or contains disallowed characters.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, KernelError> {
        let value = raw.into();
        validate_ident("plugin id", &value)?;
        Ok(Self(Arc::from(value)))
    }

    /// Creates a plugin identifier from a compile-time static string.
    ///
    /// # Panics
    ///
    /// Panics if `raw` is not a valid plugin identifier.
    #[must_use]
    pub fn from_static(raw: &'static str) -> Self {
        validate_ident("plugin id", raw).expect("static plugin id must be valid");
        Self(Arc::from(raw))
    }

    /// Returns the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Serialize for PluginId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for PluginId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

impl AsRef<str> for PluginId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for PluginId {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PluginId {
    type Err = KernelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::try_new(s)
    }
}

impl TryFrom<String> for PluginId {
    type Error = KernelError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<PluginId> for String {
    fn from(value: PluginId) -> Self {
        value.0.to_string()
    }
}

/// Monotonically assigned identifier for a [`crate::Scope`] in the scope tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ScopeId(u64);

impl ScopeId {
    /// Constructs a scope identifier from its numeric value.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the numeric value of this scope identifier.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ScopeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "scope-{}", self.0)
    }
}

/// Optional named slot distinguishing multiple providers of the same capability interface.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SlotName(Arc<str>);

impl SlotName {
    /// Creates a validated slot name.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::InvalidIdentifier`] if `raw` is empty or contains disallowed characters.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, KernelError> {
        let value = raw.into();
        validate_ident("slot name", &value)?;
        Ok(Self(Arc::from(value)))
    }

    /// Returns the slot name as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Serialize for SlotName {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SlotName {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

impl AsRef<str> for SlotName {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for SlotName {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for SlotName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for SlotName {
    type Err = KernelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::try_new(s)
    }
}

impl TryFrom<String> for SlotName {
    type Error = KernelError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<SlotName> for String {
    fn from(value: SlotName) -> Self {
        value.0.to_string()
    }
}

/// Logical key identifying a capability interface and optional named slot for dependency graphs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CapabilityKey {
    #[serde(with = "serde_arc_str")]
    interface: Arc<str>,
    slot: Option<SlotName>,
}

impl CapabilityKey {
    /// Creates a default (unnamed slot) capability key for an interface name.
    #[must_use]
    pub fn new(interface: impl Into<String>) -> Self {
        Self {
            interface: Arc::from(interface.into()),
            slot: None,
        }
    }

    /// Creates a capability key targeting a specific named slot.
    #[must_use]
    pub fn with_slot(interface: impl Into<String>, slot: SlotName) -> Self {
        Self {
            interface: Arc::from(interface.into()),
            slot: Some(slot),
        }
    }

    /// Returns the interface name.
    #[must_use]
    pub fn interface(&self) -> &str {
        &self.interface
    }

    /// Returns the optional slot name.
    #[must_use]
    pub fn slot(&self) -> Option<&SlotName> {
        self.slot.as_ref()
    }
}

impl fmt::Display for CapabilityKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.slot {
            Some(slot) => write!(f, "{}[{}]", self.interface, slot),
            None => f.write_str(&self.interface),
        }
    }
}

/// Unique registration handle for an interceptor entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InterceptorId(pub(crate) u64);

/// Execution priority for interceptors. Lower numeric values execute earlier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Priority(pub i32);

impl Priority {
    /// Highest standard priority (e.g. hard security deny rules).
    pub const CRITICAL: Self = Self(-200);
    /// High priority (e.g. policy gate and authentication).
    pub const HIGH: Self = Self(-100);
    /// Normal default priority.
    pub const NORMAL: Self = Self(0);
    /// Low priority (e.g. post-processing, fallback transforms).
    pub const LOW: Self = Self(100);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct Wrapper {
        plugin: PluginId,
        slot: SlotName,
        capability: CapabilityKey,
        capability_with_slot: CapabilityKey,
    }

    #[test]
    fn clones_share_arc_allocation() {
        let plugin = PluginId::from_static("core.runtime");
        let plugin_clone = plugin.clone();
        assert!(Arc::ptr_eq(&plugin.0, &plugin_clone.0));

        let slot = SlotName::try_new("primary-01").expect("valid slot name");
        let slot_clone = slot.clone();
        assert!(Arc::ptr_eq(&slot.0, &slot_clone.0));

        let cap = CapabilityKey::with_slot("harness.provider", slot);
        let cap_clone = cap.clone();
        assert!(Arc::ptr_eq(&cap.interface, &cap_clone.interface));
        assert_eq!(cap, cap_clone);
        assert_eq!(String::from(plugin_clone), "core.runtime");
        assert_eq!(String::from(slot_clone), "primary-01");
    }

    #[test]
    fn btreemap_lookup_by_str_via_borrow() {
        let mut plugins = BTreeMap::new();
        plugins.insert(PluginId::from_static("alpha"), 1_usize);
        plugins.insert(PluginId::from_static("beta"), 2_usize);
        assert_eq!(plugins.get("alpha"), Some(&1));
        assert_eq!(plugins.get("beta"), Some(&2));
        assert_eq!(plugins.get("gamma"), None);

        let mut slots = BTreeMap::new();
        slots.insert(SlotName::try_new("default").expect("valid slot"), 10_usize);
        slots.insert(SlotName::try_new("fallback").expect("valid slot"), 20_usize);
        assert_eq!(slots.get("default"), Some(&10));
        assert_eq!(slots.get("fallback"), Some(&20));
        assert_eq!(slots.get("missing"), None);
    }

    #[test]
    fn toml_roundtrip_and_validation() {
        let slot = SlotName::try_new("fast_slot").expect("valid slot");
        let value = Wrapper {
            plugin: PluginId::from_static("plugin.a"),
            slot: slot.clone(),
            capability: CapabilityKey::new("harness.tools"),
            capability_with_slot: CapabilityKey::with_slot("harness.provider", slot),
        };

        let encoded = toml::to_string(&value).expect("toml serialize");
        let decoded: Wrapper = toml::from_str(&encoded).expect("toml deserialize");
        assert_eq!(decoded, value);

        let bad_plugin = toml::from_str::<Wrapper>(
            r#"
plugin = "bad plugin!"
slot = "ok"
[capability]
interface = "harness.tools"
[capability_with_slot]
interface = "harness.provider"
"#,
        );
        assert!(bad_plugin.is_err());

        let bad_slot = toml::from_str::<Wrapper>(
            r#"
plugin = "ok"
slot = ""
[capability]
interface = "harness.tools"
[capability_with_slot]
interface = "harness.provider"
"#,
        );
        assert!(bad_slot.is_err());
    }
}
