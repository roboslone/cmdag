//! Interactive TUI: live task graph, O/T toggles, scrolling, and a colored
//! summary after execution. The engine runs silently in a worker thread; this
//! module polls its snapshot and renders with ratatui.

pub(crate) mod graph;
mod model;
pub(crate) mod render;
pub(crate) mod state;
pub(crate) mod terminal;
pub use terminal::run_tui;

#[cfg(test)]
mod tests;
