use crate::error::{CoreError, Result};

/// Maximum accepted path length in bytes.
pub const MAX_PATH_LEN: usize = 4096;

/// Validate a client-supplied repository-relative path.
///
/// Paths are always interpreted relative to the repository root. Absolute
/// paths, parent-directory traversal, empty components, backslashes, NUL
/// bytes and control characters are rejected outright — nothing is ever
/// normalized into something the caller did not literally ask for.
pub fn validate_rel_path(path: &str) -> Result<String> {
    if path.is_empty() {
        return Err(CoreError::InvalidPath(
            path.to_string(),
            "path is empty".into(),
        ));
    }
    if path.len() > MAX_PATH_LEN {
        return Err(CoreError::InvalidPath(
            path.to_string(),
            "path too long".into(),
        ));
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(CoreError::InvalidPath(
            path.to_string(),
            "absolute paths are not allowed".into(),
        ));
    }
    // Reject Windows drive prefixes and UNC-style paths.
    if path.len() >= 2 && path.as_bytes()[1] == b':' {
        return Err(CoreError::InvalidPath(
            path.to_string(),
            "drive-letter paths are not allowed".into(),
        ));
    }
    for ch in path.chars() {
        if ch == '\0' || ch.is_control() {
            return Err(CoreError::InvalidPath(
                path.to_string(),
                "control characters are not allowed".into(),
            ));
        }
        if ch == '\\' {
            return Err(CoreError::InvalidPath(
                path.to_string(),
                "backslashes are not allowed; use '/' as separator".into(),
            ));
        }
    }
    for component in path.split('/') {
        match component {
            "" => {
                return Err(CoreError::InvalidPath(
                    path.to_string(),
                    "empty path component (leading, trailing or duplicate '/')".into(),
                ))
            }
            "." | ".." => {
                return Err(CoreError::InvalidPath(
                    path.to_string(),
                    format!("`{component}` path components are not allowed"),
                ))
            }
            _ => {}
        }
    }
    Ok(path.to_string())
}

/// Validate a repository or branch name (used as a single path component).
pub fn validate_name(name: &str, what: &str) -> Result<String> {
    validate_rel_path(name).map_err(|e| match e {
        CoreError::InvalidPath(_, msg) => CoreError::InvalidPath(name.to_string(), msg),
        other => other,
    })?;
    if name.contains('/') {
        return Err(CoreError::InvalidPath(
            name.to_string(),
            format!("{what} names may not contain '/'"),
        ));
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normal_paths() {
        assert!(validate_rel_path("src/main.rs").is_ok());
        assert!(validate_rel_path("README.md").is_ok());
        assert!(validate_rel_path("a/b/c/d.txt").is_ok());
        assert!(validate_rel_path("file with spaces.txt").is_ok());
        assert!(validate_rel_path("ünïcode.rs").is_ok());
    }

    #[test]
    fn rejects_traversal() {
        for p in [
            "../etc/passwd",
            "a/../../b",
            "..",
            ".",
            "/etc/passwd",
            "a//b",
            "a/",
            "/a",
            "a/./b",
            "C:/windows/system32",
            "C:\\win",
            "a\\b",
            "a\u{0}b",
        ] {
            assert!(validate_rel_path(p).is_err(), "should reject {p:?}");
        }
    }
}
