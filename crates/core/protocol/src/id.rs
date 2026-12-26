//! Strongly typed `UUIDv7`-backed domain identifiers.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! define_uuid_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// Generates a new time-ordered `UUIDv7` identifier.
            #[must_use]
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }

            /// Wraps an existing [`Uuid`].
            #[must_use]
            pub const fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// Returns the underlying [`Uuid`].
            #[must_use]
            pub const fn as_uuid(self) -> Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}_{}", $prefix, self.0)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                let raw = s
                    .strip_prefix(concat!($prefix, "_"))
                    .unwrap_or(s);
                Uuid::parse_str(raw).map(Self)
            }
        }

        impl From<Uuid> for $name {
            fn from(value: Uuid) -> Self {
                Self(value)
            }
        }

        impl From<$name> for Uuid {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}

define_uuid_id!(
    /// Unique identifier for a conversation session.
    SessionId,
    "sess"
);

define_uuid_id!(
    /// Unique identifier for a persisted event record (forms a Session Tree via `parent_id`).
    EventId,
    "evt"
);

define_uuid_id!(
    /// Unique identifier for a running or historical agent instance.
    AgentId,
    "agt"
);

define_uuid_id!(
    /// Unique identifier for a single user-to-agent turn.
    TurnId,
    "turn"
);

define_uuid_id!(
    /// Unique identifier for a single model+tool step inside a turn.
    StepId,
    "step"
);

define_uuid_id!(
    /// Unique identifier for a single policy approval request.
    ApprovalId,
    "apr"
);

define_uuid_id!(
    /// Unique identifier for a task on the shared multi-agent task board.
    TaskId,
    "task"
);

define_uuid_id!(
    /// Unique identifier for a tracked goal specification.
    GoalId,
    "goal"
);

define_uuid_id!(
    /// Unique identifier for a plan item across lanes and dependencies.
    PlanItemId,
    "plan"
);

define_uuid_id!(
    /// Unique identifier for an explicit background job.
    JobId,
    "job"
);

define_uuid_id!(
    /// Unique identifier for a typed control message in a session inbox.
    ControlMessageId,
    "ctrl"
);

define_uuid_id!(
    /// Unique identifier for a tracked side-effect journal entry.
    EffectId,
    "eff"
);

define_uuid_id!(
    /// Unique identifier for an external wait signal referenced by a plan item.
    WaitSignalId,
    "sig"
);

/// Provider-assigned or harness-assigned identifier for a single tool invocation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolCallId(String);

impl ToolCallId {
    /// Creates a new tool call identifier from an existing string (e.g. from a model API).
    #[must_use]
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// Generates a fresh unique tool call identifier.
    #[must_use]
    pub fn generate() -> Self {
        Self(format!("call_{}", Uuid::now_v7()))
    }

    /// Returns the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ToolCallId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for ToolCallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for ToolCallId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for ToolCallId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}
