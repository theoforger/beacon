// SPDX-License-Identifier: GPL-3.0-or-later

//! The space Beacon takes on disk, and the Data page's resets that work on
//! whole folders: emptying the cache, and Erase All Data, which happens at
//! the next start, before the library is open.

use std::io;
use std::path::Path;

/// The file whose presence in the data folder asks the next start to erase
/// everything.
const ERASE_MARKER: &str = "erase-pending";

/// The bytes the files under `dir` take, counting what can be read. A
/// missing folder takes none.
pub fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_size(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

/// Delete everything in `dir`, keeping the folder. A missing folder is
/// already empty.
pub fn empty_dir(dir: &Path) -> io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Ask the next start to erase everything under `data_dir` and
/// `cache_dir` (Erase All Data). Nothing is deleted while the library is
/// open.
pub fn request_erase(data_dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    std::fs::write(data_dir.join(ERASE_MARKER), b"")
}

/// Whether an erase waits for the next start.
pub fn erase_pending(data_dir: &Path) -> bool {
    data_dir.join(ERASE_MARKER).exists()
}

/// At start, before the library opens: if an erase was asked for, delete
/// `data_dir` and `cache_dir` whole. Returns whether it did.
pub fn erase_if_pending(data_dir: &Path, cache_dir: &Path) -> io::Result<bool> {
    if !erase_pending(data_dir) {
        return Ok(false);
    }
    for dir in [cache_dir, data_dir] {
        match std::fs::remove_dir_all(dir) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_takes_the_size_of_its_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), [0; 100]).unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub").join("b"), [0; 23]).unwrap();
        assert_eq!(dir_size(dir.path()), 123);
        assert_eq!(dir_size(&dir.path().join("missing")), 0);
    }

    #[test]
    fn emptying_a_folder_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub").join("b"), b"y").unwrap();
        empty_dir(dir.path()).unwrap();
        assert!(dir.path().is_dir());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        empty_dir(&dir.path().join("missing")).unwrap();
    }

    #[test]
    fn an_erase_waits_for_the_next_start() {
        let root = tempfile::tempdir().unwrap();
        let (data, cache) = (root.path().join("data"), root.path().join("cache"));
        for dir in [&data, &cache] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("file"), b"x").unwrap();
        }
        assert!(!erase_if_pending(&data, &cache).unwrap(), "none asked for");
        assert!(data.join("file").exists());

        request_erase(&data).unwrap();
        assert!(erase_pending(&data));
        assert!(data.join("file").exists(), "nothing goes until the start");

        assert!(erase_if_pending(&data, &cache).unwrap());
        assert!(!data.exists() && !cache.exists());
        assert!(!erase_pending(&data));
        assert!(!erase_if_pending(&data, &cache).unwrap(), "once only");
    }
}
