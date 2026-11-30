use std::fs;
use std::io;
use std::path::Path;

pub fn listing(paths: &[&Path]) -> io::Result<Vec<(String, i64)>> {
    let mut rows = Vec::new();
    for path in paths {
        let size = i64::try_from(fs::metadata(path)?.len()).unwrap_or(i64::MAX);
        rows.push((path.display().to_string(), size));
    }
    Ok(rows)
}
