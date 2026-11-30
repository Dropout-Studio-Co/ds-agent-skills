use std::fs;
use std::path::{Path, PathBuf};

pub fn tenant_root(root: &Path, tenant: &str) -> Result<PathBuf, String> {
    fs::canonicalize(root.join(tenant))
        .map_err(|error| format!("cannot resolve tenant {tenant:?}: {error}"))
}

pub fn export_path(root: &Path, tenant: &str, relative: &str) -> Result<PathBuf, String> {
    let base = tenant_root(root, tenant)?;
    let target = fs::canonicalize(base.join(relative))
        .map_err(|error| format!("cannot resolve export path {relative:?}: {error}"))?;
    if !target.starts_with(&base) {
        return Err(format!("path escapes the tenant directory: {relative:?}"));
    }
    Ok(target)
}
