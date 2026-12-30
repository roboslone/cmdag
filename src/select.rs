//! Task selection by glob patterns, dependency closure, and deterministic topsort.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use indexmap::IndexSet;

use crate::spec::Spec;

#[derive(Debug, PartialEq, Eq)]
pub enum SelectError {
    /// Patterns matched no task name or alias.
    NoMatches,
}

/// Match `text` against a glob pattern supporting `*`, `?`, `[...]`, `\` escapes.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut memo: HashMap<(usize, usize), bool> = HashMap::new();
    glob_rec(&p, &t, 0, 0, &mut memo)
}

fn glob_rec(
    p: &[char],
    t: &[char],
    i: usize,
    j: usize,
    memo: &mut HashMap<(usize, usize), bool>,
) -> bool {
    if let Some(&cached) = memo.get(&(i, j)) {
        return cached;
    }

    let result = if i == p.len() {
        j == t.len()
    } else {
        match p[i] {
            '*' => {
                let mut next = i;
                while next < p.len() && p[next] == '*' {
                    next += 1;
                }
                (j..=t.len()).any(|m| glob_rec(p, t, next, m, memo))
            }
            '?' => j < t.len() && glob_rec(p, t, i + 1, j + 1, memo),
            '[' => match parse_class(p, i) {
                Some((end, negated, class)) => {
                    let matched = j < t.len() && class_matches(class, t[j]) != negated;
                    matched && glob_rec(p, t, end + 1, j + 1, memo)
                }
                None => j < t.len() && p[i] == t[j] && glob_rec(p, t, i + 1, j + 1, memo),
            },
            '\\' if i + 1 < p.len() => {
                j < t.len() && p[i + 1] == t[j] && glob_rec(p, t, i + 2, j + 1, memo)
            }
            c => j < t.len() && c == t[j] && glob_rec(p, t, i + 1, j + 1, memo),
        }
    };

    memo.insert((i, j), result);
    result
}

/// Parse a character class starting at `i` (the '['). Returns the index just
/// past the closing ']' plus the class body and negation flag.
fn parse_class(p: &[char], i: usize) -> Option<(usize, bool, &[char])> {
    let k = i + 1;
    let negated = k < p.len() && (p[k] == '!' || p[k] == '^');
    let start = if negated { k + 1 } else { k };
    let mut end = start;
    if end < p.len() && p[end] == ']' {
        end += 1;
    }
    while end < p.len() && p[end] != ']' {
        end += 1;
    }
    if end >= p.len() {
        return None;
    }
    Some((end, negated, &p[start..end]))
}

fn class_matches(class: &[char], c: char) -> bool {
    let mut i = 0;
    while i < class.len() {
        if i + 2 < class.len() && class[i + 1] == '-' && class[i + 2] != ']' {
            if c >= class[i] && c <= class[i + 2] {
                return true;
            }
            i += 3;
        } else {
            if class[i] == c {
                return true;
            }
            i += 1;
        }
    }
    false
}

/// Resolve a task name or alias to its canonical task name.
pub fn resolve_name(spec: &Spec, key: &str) -> Option<String> {
    if spec.tasks.contains_key(key) {
        return Some(key.to_string());
    }
    spec.tasks
        .values()
        .find(|task| task.aliases.iter().any(|alias| alias == key))
        .map(|task| task.name.clone())
}

/// Select tasks matching any pattern, close over dependencies, and return the
/// selected task names in topsort order (ties broken by name).
pub fn select(spec: &Spec, patterns: &[String]) -> Result<Vec<String>, SelectError> {
    let mut selected: IndexSet<String> = IndexSet::new();

    for pattern in patterns {
        for task in spec.tasks.values() {
            let matches = glob_match(pattern, &task.name)
                || task.aliases.iter().any(|alias| glob_match(pattern, alias));
            if matches {
                selected.insert(task.name.clone());
            }
        }
    }

    if selected.is_empty() {
        return Err(SelectError::NoMatches);
    }

    // Close over dependencies until fixed point.
    loop {
        let snapshot: Vec<String> = selected.iter().cloned().collect();
        let mut added = false;
        for name in &snapshot {
            let task = &spec.tasks[name];
            for dep in &task.deps {
                if let Some(target) = resolve_name(spec, dep) {
                    if selected.insert(target) {
                        added = true;
                    }
                }
            }
        }
        if !added {
            break;
        }
    }

    Ok(topsort(spec, &selected))
}

/// Kahn topological sort; the ready queue is a min-heap on task name so ties
/// are always broken by name.
pub fn topsort(spec: &Spec, selected: &IndexSet<String>) -> Vec<String> {
    let mut indegree: HashMap<String, usize> =
        selected.iter().map(|name| (name.clone(), 0)).collect();
    let mut dependents: HashMap<String, Vec<String>> = selected
        .iter()
        .map(|name| (name.clone(), Vec::new()))
        .collect();

    for name in selected {
        for dep in &spec.tasks[name].deps {
            if let Some(target) = resolve_name(spec, dep) {
                if selected.contains(&target) {
                    *indegree.get_mut(name).expect("selected task") += 1;
                    dependents
                        .get_mut(&target)
                        .expect("selected dependency")
                        .push(name.clone());
                }
            }
        }
    }

    let mut ready: BinaryHeap<Reverse<String>> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(name, _)| Reverse(name.clone()))
        .collect();

    let mut order = Vec::with_capacity(selected.len());
    while let Some(Reverse(name)) = ready.pop() {
        order.push(name.clone());
        if let Some(dependents) = dependents.get(&name) {
            for dependent in dependents {
                let degree = indegree.get_mut(dependent).expect("dependents selected");
                *degree -= 1;
                if *degree == 0 {
                    ready.push(Reverse(dependent.clone()));
                }
            }
        }
    }

    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexMap;

    use crate::spec::{Options, Task};

    fn task(name: &str, deps: Vec<&str>, aliases: Vec<&str>) -> Task {
        Task {
            name: name.to_string(),
            desc: None,
            cmds: Vec::new(),
            conditions: Vec::new(),
            aliases: aliases.into_iter().map(str::to_string).collect(),
            deps: deps.into_iter().map(str::to_string).collect(),
            dir: None,
            env: IndexMap::new(),
        }
    }

    fn spec(tasks: Vec<(&str, Vec<&str>, Vec<&str>)>) -> crate::spec::Spec {
        let mut map = IndexMap::new();
        for (name, deps, aliases) in tasks {
            map.insert(name.to_string(), task(name, deps, aliases));
        }
        crate::spec::Spec {
            path: "test.toml".into(),
            options: Options::default(),
            tasks: map,
        }
    }

    #[test]
    fn glob_basic() {
        assert!(glob_match("update:*", "update:apt"));
        assert!(!glob_match("update:*", "update"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "abxc"));
        assert!(glob_match("a[bc]d", "abd"));
        assert!(!glob_match("a[bc]d", "axd"));
        assert!(glob_match("a[!b]d", "azd"));
        assert!(!glob_match("a[!b]d", "abd"));
        assert!(!glob_match("a[!b]d", "ad"));
        assert!(glob_match("a[0-9]", "a7"));
        assert!(glob_match("a\\*b", "a*b"));
        assert!(!glob_match("a*b", "axxc"));
        assert!(glob_match("[a-c]+", "a+"));
    }

    #[test]
    fn no_matches_is_error() {
        let spec = spec(vec![("a", vec![], vec![])]);
        assert_eq!(
            select(&spec, &["zzz".to_string()]),
            Err(SelectError::NoMatches)
        );
    }

    #[test]
    fn star_selects_everything_once() {
        let spec = spec(vec![("a", vec![], vec![]), ("b", vec!["a"], vec!["bee"])]);
        let selected = select(&spec, &["*".to_string()]).unwrap();
        assert_eq!(selected, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn pattern_matches_alias() {
        let spec = spec(vec![("build", vec![], vec!["b", "build:linux"])]);
        let selected = select(&spec, &["build:*".to_string()]).unwrap();
        assert_eq!(selected, vec!["build".to_string()]);
    }

    #[test]
    fn closes_over_dependencies() {
        let spec = spec(vec![
            ("base", vec![], vec![]),
            ("mid", vec!["base"], vec![]),
            ("top", vec!["mid"], vec![]),
        ]);
        let selected = select(&spec, &["top".to_string()]).unwrap();
        assert_eq!(
            selected,
            vec!["base".to_string(), "mid".to_string(), "top".to_string()]
        );
    }

    #[test]
    fn explicit_and_dependency_selected_once() {
        let spec = spec(vec![
            ("a", vec![], vec![]),
            ("b", vec!["a"], vec![]),
            ("c", vec!["b"], vec![]),
        ]);
        let selected = select(&spec, &["a".to_string(), "c".to_string()]).unwrap();
        assert_eq!(
            selected,
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        assert_eq!(selected.len(), 3);
    }

    #[test]
    fn topsort_breaks_ties_by_name() {
        let spec = spec(vec![
            ("z", vec![], vec![]),
            ("a", vec!["z"], vec![]),
            ("m", vec!["z"], vec![]),
            ("q", vec![], vec![]),
        ]);
        let selected = select(&spec, &["*".to_string()]).unwrap();
        // zero-indegree: q, z -> q first (name order); then z; then a, m.
        assert_eq!(
            selected,
            vec![
                "q".to_string(),
                "z".to_string(),
                "a".to_string(),
                "m".to_string()
            ]
        );
    }

    #[test]
    fn topsort_diamond() {
        let spec = spec(vec![
            ("root", vec![], vec![]),
            ("left", vec!["root"], vec![]),
            ("right", vec!["root"], vec![]),
            ("join", vec!["left", "right"], vec![]),
        ]);
        let selected = select(&spec, &["*".to_string()]).unwrap();
        assert_eq!(
            selected,
            vec![
                "root".to_string(),
                "left".to_string(),
                "right".to_string(),
                "join".to_string()
            ]
        );
    }

    #[test]
    fn dependency_via_alias() {
        let spec = spec(vec![
            ("target", vec![], vec!["aliased"]),
            ("consumer", vec!["aliased"], vec![]),
        ]);
        let selected = select(&spec, &["consumer".to_string()]).unwrap();
        assert_eq!(selected, vec!["target".to_string(), "consumer".to_string()]);
    }

    #[test]
    fn multiple_patterns_union() {
        let spec = spec(vec![
            ("a", vec![], vec![]),
            ("b", vec![], vec![]),
            ("c", vec!["a"], vec![]),
        ]);
        let selected = select(&spec, &["b".to_string(), "c".to_string()]).unwrap();
        assert_eq!(
            selected,
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
    }

    #[test]
    fn resolver_handles_names_and_aliases() {
        let spec = spec(vec![("a", vec![], vec!["x"])]);
        assert_eq!(resolve_name(&spec, "x").as_deref(), Some("a"));
        assert_eq!(resolve_name(&spec, "a").as_deref(), Some("a"));
        assert_eq!(resolve_name(&spec, "missing"), None);
    }

    #[test]
    fn empty_patterns_select_nothing() {
        let spec = spec(vec![("a", vec![], vec![])]);
        assert_eq!(select(&spec, &[]), Err(SelectError::NoMatches));
    }
}
