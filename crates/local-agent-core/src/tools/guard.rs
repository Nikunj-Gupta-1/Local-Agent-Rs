use crate::config::expand_tilde;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GuardError {
    #[error("No workspace roots configured")]
    NoRoots,
    #[error("Path '{path}' is outside allowed workspace roots ({})", format_roots_brief(roots))]
    OutsideRoots { path: String, roots: Vec<String> },
    #[error("Invalid path traversal in '{0}'")]
    InvalidTraversal(String),
}

fn format_roots_brief(roots: &[String]) -> String {
    if roots.len() <= 3 {
        roots.join(", ")
    } else {
        let head = roots[..2].join(", ");
        let extra = roots.len() - 2;
        format!("{head} (+{extra} read-only skill/observation dirs)")
    }
}

/// Strip Windows extended-length verbatim path prefixes (`\\?\C:\...` -> `C:\...`,
/// `\\?\UNC\server\share` -> `\\server\share`) returned by `std::fs::canonicalize()`.
#[cfg(windows)]
pub fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        let bytes = stripped.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return PathBuf::from(stripped);
        }
    }
    path
}

#[cfg(not(windows))]
pub fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    path
}

fn canonicalize_clean(path: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path).map(strip_windows_verbatim)
}

/// Canonicalize an existing path, or canonicalize its nearest existing ancestor and append
/// remaining normalized components (explicitly rejecting `..` segments and dangling symlink escapes).
pub fn resolve_canonical(raw_path: &Path, default_base: Option<&Path>) -> Result<PathBuf, GuardError> {
    resolve_canonical_inner(raw_path, default_base, 0)
}

fn resolve_canonical_inner(
    raw_path: &Path,
    default_base: Option<&Path>,
    depth: usize,
) -> Result<PathBuf, GuardError> {
    if depth > 16 {
        return Err(GuardError::InvalidTraversal(format!(
            "Symlink loop detected in '{}'",
            raw_path.display()
        )));
    }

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

    if let Ok(canon) = canonicalize_clean(&candidate) {
        return Ok(canon);
    }

    // Walk up using symlink_metadata (does NOT follow symlinks) so dangling symlinks are detected.
    let mut existing = candidate.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::symlink_metadata(existing) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    let link_target = std::fs::read_link(existing).map_err(|_| {
                        GuardError::InvalidTraversal(raw_path.to_string_lossy().to_string())
                    })?;
                    let mut resolved = if link_target.is_absolute() {
                        link_target
                    } else {
                        existing
                            .parent()
                            .unwrap_or_else(|| Path::new("."))
                            .join(link_target)
                    };
                    for seg in tail.into_iter().rev() {
                        resolved.push(seg);
                    }
                    return resolve_canonical_inner(&resolved, None, depth + 1);
                }
                break;
            }
            Err(_) => {
                let Some(name) = existing.file_name() else {
                    break;
                };
                tail.push(name.to_os_string());
                let Some(parent) = existing.parent() else {
                    break;
                };
                existing = parent;
            }
        }
    }

    // Normalize lexical `..` segments if present in non-existent candidate tails.
    if candidate.components().any(|c| matches!(c, Component::ParentDir)) {
        let normalized = lexical_normalize(&candidate);
        if normalized != candidate {
            return resolve_canonical_inner(&normalized, None, depth + 1);
        }
    }

    let mut base = canonicalize_clean(existing)
        .unwrap_or_else(|_| strip_windows_verbatim(lexical_normalize(existing)));
    for seg in tail.into_iter().rev() {
        if seg == ".." {
            return Err(GuardError::InvalidTraversal(
                raw_path.to_string_lossy().to_string(),
            ));
        }
        base.push(seg);
    }
    Ok(strip_windows_verbatim(base))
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
            canonicalize_clean(&expanded)
                .or_else(|_| resolve_canonical(&expanded, None).map_err(|_| std::io::Error::other("guard")))
                .unwrap_or_else(|_| strip_windows_verbatim(lexical_normalize(&expanded)))
        })
        .collect()
}

#[allow(clippy::needless_bool)]
fn path_is_within(target: &Path, root: &Path) -> bool {
    if target == root || target.starts_with(root) {
        return true;
    }
    #[cfg(windows)]
    {
        let target_comps: Vec<String> = target
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect();
        let root_comps: Vec<String> = root
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect();
        if target_comps.len() >= root_comps.len()
            && target_comps[..root_comps.len()] == root_comps[..]
        {
            return true;
        }
    }
    false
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
        if path_is_within(&target, root) {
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

        #[cfg(windows)]
        {
            assert_eq!(
                strip_windows_verbatim(PathBuf::from(r"\\?\C:\Users\demo\project")),
                PathBuf::from(r"C:\Users\demo\project")
            );
            assert_eq!(
                strip_windows_verbatim(PathBuf::from(r"\\?\UNC\server\share\file.txt")),
                PathBuf::from(r"\\server\share\file.txt")
            );
            let guarded = guard_path("hello.txt", &roots).unwrap();
            assert!(
                !guarded.to_string_lossy().starts_with(r"\\?\"),
                "guard_path must strip Windows verbatim prefix: {}",
                guarded.display()
            );
        }

        // Verify OutsideRoots error stays compact even when 150+ skill read_roots are attached
        let many_roots: Vec<String> = (0..155).map(|i| format!(r"C:\skills\skill_{i}")).collect();
        let err = GuardError::OutsideRoots {
            path: r"C:\Windows\System32\drivers\etc\hosts".into(),
            roots: many_roots,
        };
        let msg = err.to_string();
        assert!(msg.len() < 300, "OutsideRoots message must stay compact, got {} bytes: {msg}", msg.len());
        assert!(msg.contains("+153 read-only skill/observation dirs"));
    }
}
