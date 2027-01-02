//! Spec-specific expansion of `${NAME}` / `${NAME:-default}` and `dir`/`env`.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use crate::spec::Task;

/// Expand `${NAME}` and `${NAME:-default}` using the given environment.
///
/// Defaults apply only when the variable is unset; an empty-but-set value is
/// kept. Unset variables without a default expand to the empty string. This
/// is deliberately not a shell expansion.
pub fn expand(value: &str, env: &IndexMap<String, String>) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1] == '{' {
            if let Some(close) = chars[i + 1..]
                .iter()
                .position(|c| *c == '}')
                .map(|p| p + i + 1)
            {
                let inner: String = chars[i + 2..close].iter().collect();
                if let Some((name, default)) = inner.split_once(":-") {
                    if let Some(value) = env.get(name) {
                        out.push_str(value);
                    } else {
                        out.push_str(default);
                    }
                } else if let Some(value) = env.get(inner.as_str()) {
                    out.push_str(value);
                }
                i = close + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    out
}

/// Expand a directory value: `${...}` plus a leading `~` (to $HOME), then make
/// it absolute relative to `base_dir` (the spec file's directory).
pub fn expand_dir(value: &str, env: &IndexMap<String, String>, base_dir: &Path) -> PathBuf {
    let expanded = expand(value, env);
    let expanded = if let Some(rest) = expanded.strip_prefix('~') {
        let home = env
            .get("HOME")
            .cloned()
            .or_else(|| std::env::var_os("HOME").map(|p| p.to_string_lossy().into_owned()))
            .unwrap_or_default();
        if rest.is_empty() {
            home
        } else if rest.starts_with('/') {
            format!("{home}{rest}")
        } else {
            format!("{home}/{rest}")
        }
    } else {
        expanded
    };

    let path = PathBuf::from(expanded);
    if path.is_absolute() {
        path
    } else {
        base_dir.join(path)
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedTask {
    pub task: Task,
    pub env: IndexMap<String, String>,
    pub dir: PathBuf,
    pub shell: String,
}

/// Resolve a task's effective env, cwd, and shell.
///
/// Precedence (individual keys): process < global env < task env. Expansion
/// order: global env, global dir, task env, task dir.
///
/// `global_dir` is the effective default task directory: an absolute CLI
/// `--dir` when provided, otherwise the spec's global `dir` already resolved
/// against the spec directory. Relative values are expanded against `spec_dir`.
pub fn resolve_task(
    task: &Task,
    process_env: &IndexMap<String, String>,
    global_env: &IndexMap<String, String>,
    global_dir: Option<&Path>,
    spec_dir: &Path,
) -> ResolvedTask {
    // Process env base, then global env expanded in definition order.
    let mut base = process_env.clone();
    for (key, value) in global_env {
        let expanded = expand(value, &base);
        base.insert(key.clone(), expanded);
    }
    let global_dir = global_dir.map(|dir| {
        if dir.is_absolute() {
            dir.to_path_buf()
        } else {
            expand_dir(&dir.to_string_lossy(), &base, spec_dir)
        }
    });

    // Task env expanded against process+global env, in definition order.
    for (key, value) in &task.env {
        let expanded = expand(value, &base);
        base.insert(key.clone(), expanded);
    }

    let dir = match &task.dir {
        Some(dir) => expand_dir(dir, &base, spec_dir),
        None => global_dir.unwrap_or_else(|| spec_dir.to_path_buf()),
    };

    let shell = base
        .get("SHELL")
        .filter(|shell| !shell.is_empty())
        .cloned()
        .unwrap_or_else(|| "/bin/sh".to_string());

    ResolvedTask {
        task: task.clone(),
        env: base,
        dir,
        shell,
    }
}
