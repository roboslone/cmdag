//! Effective options: CLI > spec > defaults, and UI mode auto-selection.

use crate::cli::Cli;
use crate::spec::{Options, Spec};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMode {
    Plain,
    Tui,
}

pub fn effective_options(spec: &Spec, cli: &Cli) -> Options {
    Options {
        ui: cli.ui.clone().or_else(|| spec.options.ui.clone()),
        show_tree: cli.show_tree.unwrap_or(spec.options.show_tree),
        show_output: cli.show_output.unwrap_or(spec.options.show_output),
        progress: cli.progress.unwrap_or(spec.options.progress),
        concurrency: cli.concurrency.unwrap_or(spec.options.concurrency),
        log_dir: cli
            .log_dir
            .clone()
            .unwrap_or_else(|| spec.options.log_dir.clone()),
        tail_lines: cli.tail_lines.unwrap_or(spec.options.tail_lines),
        dir: cli
            .dir
            .as_ref()
            .map(|path| path.display().to_string())
            .or_else(|| spec.options.dir.clone()),
        env: spec.options.env.clone(),
    }
}

pub fn ui_mode(ui: &Option<String>, stdout_is_tty: bool) -> UiMode {
    match ui {
        Some(value) if value == "tui" => UiMode::Tui,
        Some(_) => UiMode::Plain,
        None => {
            let dumb = std::env::var("TERM")
                .map(|term| term == "dumb")
                .unwrap_or(false);
            if stdout_is_tty && !dumb {
                UiMode::Tui
            } else {
                UiMode::Plain
            }
        }
    }
}
