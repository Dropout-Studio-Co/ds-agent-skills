use std::fs;
use std::io;
use std::path::Path;

use crate::units::format_bytes;

pub fn listing(paths: &[&Path]) -> io::Result<Vec<(String, String)>> {
    let mut rows = Vec::new();
    for path in paths {
        let size = i64::try_from(fs::metadata(path)?.len()).unwrap_or(i64::MAX);
        rows.push((path.display().to_string(), format_bytes(size)));
    }
    Ok(rows)
}
