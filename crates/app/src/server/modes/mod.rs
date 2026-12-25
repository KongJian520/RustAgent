//! Built-in workbench session mode drivers.

pub(crate) mod chat;
pub(crate) mod solve;

use super::driver::ModeRegistry;

/// Registers the default workbench modes (`chat` and `solve`).
pub(crate) fn register_default_modes(registry: &mut ModeRegistry) {
    registry.register(chat::ChatDriver);
    registry.register(solve::SolveDriver);
}
