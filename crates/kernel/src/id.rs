//! Strongly typed identifiers used by the microkernel.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::KernelError;

/// Unique identifier for a plugin within a [`crate::PluginCatalog`] and [`crate::ProfileDocument`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PluginId(String);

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
        if value.is_empty()
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(KernelError::InvalidIdentifier {
                kind: "plugin id",
                value,
            });
        }
        Ok(Self(value))
    }

    /// Creates a plugin identifier from a compile-time static string.
    ///
    /// # Panics
    ///
    /// Panics if `raw` is not a valid plugin identifier.
    #[must_use]
    pub fn from_static(raw: &'static str) -> Self {
        Self::try_new(raw).expect("static plugin id must be valid")
    }

    /// Returns the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for PluginId {
    fn as_ref(&self) -> &str {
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
        value.0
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
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SlotName(String);

impl SlotName {
    /// Creates a validated slot name.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::InvalidIdentifier`] if `raw` is empty or contains disallowed characters.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, KernelError> {
        let value = raw.into();
        if value.is_empty()
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(KernelError::InvalidIdentifier {
                kind: "slot name",
                value,
            });
        }
        Ok(Self(value))
    }

    /// Returns the slot name as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for SlotName {
    fn as_ref(&self) -> &str {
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
        value.0
    }
}

/// Logical key identifying a capability interface and optional named slot for dependency graphs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CapabilityKey {
    interface: String,
    slot: Option<SlotName>,
}

impl CapabilityKey {
    /// Creates a default (unnamed slot) capability key for an interface name.
    #[must_use]
    pub fn new(interface: impl Into<String>) -> Self {
        Self {
            interface: interface.into(),
            slot: None,
        }
    }

    /// Creates a capability key targeting a specific named slot.
    #[must_use]
    pub fn with_slot(interface: impl Into<String>, slot: SlotName) -> Self {
        Self {
            interface: interface.into(),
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
