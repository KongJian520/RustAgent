//! Built-in core workbench session mode drivers (`chat`).

pub(crate) mod chat;

use super::driver::ModeRegistry;

/// Registers the built-in core workbench mode (`chat`).
///
/// Domain-specific modes (such as Cyber `solve`) are registered externally via
/// [`super::WorkbenchBuilder::with_driver`].
pub(crate) fn register_default_modes(registry: &mut ModeRegistry) {
    registry.register(chat::ChatDriver);
}
