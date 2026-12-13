use crate::config::expand_tilde;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GuardError {
    #[error("No workspace roots configured")]
    NoRoots,
    #[error("Path '{path}' is outside allowed workspace roots: {roots:?}")]
    OutsideRoots { path: String, roots: Vec<String> },
    #[error("Invalid path traversal in '{0}'")]
    InvalidTraversal(String),
}

/// Canonicalize an existing path, or canonicalize its nearest existing ancestor and append
/// remaining normalized components (explicitly rejecting `..` segments in non-existent tails).
pub fn resolve_canonical(raw_path: &Path, default_base: Option<&Path>) -> Result<PathBuf, GuardError> {
    let expanded = expand_tilde(raw_path);
    let candidate = if expanded.is_absolute() {
        expanded
    } else if let Some(base) = default_base {
        base.join(expanded)
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(expanded)
    };

    if let Ok(canon) = std::fs::canonicalize(&candidate) {
        return Ok(canon);
    }

    // Walk up until we find an existing ancestor to canonicalize, collecting trailing segments.
    let mut existing = candidate.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }

    // Reject unresolvable parent traversal (`..`) in the raw candidate tail.
    for comp in candidate.components() {
        if matches!(comp, Component::ParentDir) {
            // Normalize lexical components only if canonicalizing the existing prefix resolves cleanly.
            let normalized = lexical_normalize(&candidate);
            if let Ok(canon) = std::fs::canonicalize(&normalized) {
                return Ok(canon);
            }
            return resolve_canonical(&normalized, None);
        }
    }

    let mut base = std::fs::canonicalize(existing).unwrap_or_else(|_| lexical_normalize(existing));
    for seg in tail.into_iter().rev() {
        if seg == ".." {
            return Err(GuardError::InvalidTraversal(
                raw_path.to_string_lossy().to_string(),
            ));
        }
        base.push(seg);
    }
    Ok(base)
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn canonical_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .map(|r| {
            let expanded = expand_tilde(r);
            std::fs::canonicalize(&expanded).unwrap_or_else(|_| lexical_normalize(&expanded))
        })
        .collect()
}

/// Check if `raw_path` resolves inside any allowed root (component-wise `Path::starts_with`,
/// blocking both symlink escapes and sibling-prefix attacks like `/workspace` vs `/workspace-evil`).
pub fn guard_path(raw_path: &str, roots: &[PathBuf]) -> Result<PathBuf, GuardError> {
    if roots.is_empty() {
        return Err(GuardError::NoRoots);
    }
    let canon_roots = canonical_roots(roots);
    let default_base = canon_roots.first().map(PathBuf::as_path);
    let target = resolve_canonical(Path::new(raw_path), default_base)?;

    for root in &canon_roots {
        if target == *root || target.starts_with(root) {
            return Ok(target);
        }
    }

    Err(GuardError::OutsideRoots {
        path: raw_path.to_string(),
        roots: canon_roots
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
    })
}

pub fn is_path_allowed(raw_path: &str, roots: &[PathBuf]) -> bool {
    guard_path(raw_path, roots).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_sibling_prefix_and_parent_traversal_and_symlinks() {
        let td = tempfile::tempdir().unwrap();
        let allowed = td.path().join("workspace");
        let evil = td.path().join("workspace-evil");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&evil).unwrap();

        let inside = allowed.join("hello.txt");
        let secret = evil.join("secret.txt");
        std::fs::write(&inside, "ok").unwrap();
        std::fs::write(&secret, "nope").unwrap();

        let roots = vec![allowed.clone()];
        assert!(is_path_allowed(&inside.to_string_lossy(), &roots));
        assert!(is_path_allowed("hello.txt", &roots));
        assert!(is_path_allowed("sub/new_file.rs", &roots));
        assert!(!is_path_allowed(&secret.to_string_lossy(), &roots));
        assert!(!is_path_allowed("../workspace-evil/secret.txt", &roots));

        #[cfg(unix)]
        {
            let link = allowed.join("escape_link.txt");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            assert!(!is_path_allowed(&link.to_string_lossy(), &roots));
        }
    }
}
