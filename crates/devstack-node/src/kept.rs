//! A file the coordinator, a node or a hub keeps and changes (a list of
//! upstreams, skill sets, machines; #708): read whole before a change, or
//! not changed at all.
//!
//! A change reads the file, changes what it read and writes it back. A file
//! that cannot be read, taken for an empty one, is written over with the
//! one change, and every other entry (an upstream's client secret, a
//! machine's token) is gone. So a change reads with [`read`], which names a
//! file it cannot read; only what shows the file may take it for empty
//! (`read(path).unwrap_or_default()`).

use std::path::Path;

use serde::de::DeserializeOwned;

/// The JSON file at `path`: `T::default()` without one, `Err` naming the
/// file for one that cannot be read or parsed.
pub fn read<T: DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| {
            format!(
                "{} cannot be read: {e}; repair or remove it",
                path.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn none_is_the_default_and_a_broken_file_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.json");
        assert_eq!(read::<Vec<String>>(&path), Ok(Vec::new()));
        std::fs::write(&path, "[\"a\", \"b\"]").unwrap();
        assert_eq!(read::<Vec<String>>(&path).unwrap(), ["a", "b"]);
        std::fs::write(&path, "[\"a\", ").unwrap();
        let why = read::<Vec<String>>(&path).unwrap_err();
        assert!(why.contains("list.json") && why.contains("repair"), "{why}");
    }
}
