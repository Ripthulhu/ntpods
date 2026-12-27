use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Default)]
enum Storage {
    #[default]
    Memory,
    Directory(PathBuf),
    Unreadable,
}

#[derive(Default)]
pub(crate) struct ManualDisconnect {
    storage: Storage,
    // If the directory was unreadable, only explicit Connects in this session are allowed.
    exceptions: HashSet<u64>,
}

impl ManualDisconnect {
    pub(crate) fn load() -> Self {
        let directory = std::env::var_os("LOCALAPPDATA")
            .filter(|root| !root.is_empty())
            .map(|root| PathBuf::from(root).join("NTPods/manual-disconnect"));
        Self::load_at(directory)
    }

    fn load_at(directory: Option<PathBuf>) -> Self {
        if let Some(path) = directory {
            if let Ok(exceptions) = read_markers(&path) {
                return Self {
                    storage: Storage::Directory(path),
                    exceptions,
                };
            }
        }
        crate::log("Manual disconnect settings unavailable. Automatic reconnect paused.");
        Self {
            storage: Storage::Unreadable,
            exceptions: HashSet::new(),
        }
    }

    pub(crate) fn blocked(&self, address: u64) -> bool {
        valid(address)
            && (self.exceptions.contains(&address) != matches!(self.storage, Storage::Unreadable))
    }

    pub(crate) fn set(&mut self, address: u64, blocked: bool) -> io::Result<()> {
        if !valid(address) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid device address",
            ));
        }
        // A failed save must not undo the user's choice for the running session.
        if blocked != matches!(self.storage, Storage::Unreadable) {
            self.exceptions.insert(address);
        } else {
            self.exceptions.remove(&address);
        }
        let path = match &self.storage {
            Storage::Memory => return Ok(()),
            Storage::Unreadable => return Err(io::Error::other("Disconnect settings unavailable")),
            Storage::Directory(directory) => directory.join(format!("{address:012x}")),
        };
        let result = if blocked {
            crate::atomic_file::write(&path, b"disconnected")
        } else {
            match std::fs::remove_file(path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        };
        result.map_err(|error| io::Error::new(error.kind(), "Could not save disconnect settings"))
    }
}

fn valid(address: u64) -> bool {
    (1..0xffff_ffff_ffff).contains(&address)
}

fn read_markers(directory: &Path) -> io::Result<HashSet<u64>> {
    let mut addresses = HashSet::new();
    let entries = match std::fs::read_dir(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && !directory.try_exists()? => {
            return Ok(addresses);
        }
        result => result?,
    };
    for entry in entries {
        // The filename alone holds the pair, even if the contents were truncated.
        let name = entry?.file_name();
        if let Some(address) = name.to_str().and_then(crate::bt::parse_pairing_address) {
            addresses.insert(address);
        }
    }
    Ok(addresses)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ntpods-disconnect-{name}-{}", std::process::id()))
    }

    #[test]
    fn only_connecting_the_same_pair_clears_its_marker() {
        let path = directory("pairs");
        let load = || ManualDisconnect::load_at(Some(path.clone()));
        let mut choices = load();
        assert!(!choices.blocked(17));
        choices.set(17, true).unwrap();
        choices.set(26, true).unwrap();
        let mut restarted = load();
        assert!(restarted.blocked(17) && restarted.blocked(26));
        assert!(!restarted.blocked(27));
        restarted.set(17, false).unwrap();
        restarted.set(17, false).unwrap();
        let mut again = load();
        assert!(!again.blocked(17) && again.blocked(26));
        again.set(26, false).unwrap();
        let empty = load();
        assert!(!empty.blocked(17) && !empty.blocked(26));
        std::fs::remove_dir(path).unwrap();
    }

    #[test]
    fn damaged_marker_blocks_only_its_pair_and_checks_use_the_cache() {
        let path = directory("damaged");
        std::fs::create_dir(&path).unwrap();
        let marker = path.join("00000000001a");
        std::fs::write(&marker, []).unwrap();
        let choices = ManualDisconnect::load_at(Some(path.clone()));
        std::fs::remove_file(marker).unwrap();
        std::fs::remove_dir(path).unwrap();
        assert!(choices.blocked(26));
        assert!(!choices.blocked(17));
    }

    #[test]
    fn unavailable_storage_blocks_automatic_connections_but_honors_session_choices() {
        let mut choices = ManualDisconnect::load_at(None);
        assert!(choices.blocked(17));
        assert!(choices.set(17, false).is_err());
        assert!(!choices.blocked(17) && choices.blocked(26));
        assert!(choices.set(17, true).is_err());
        assert!(choices.blocked(17));
    }

    #[test]
    fn save_failure_keeps_the_hold_and_can_be_retried() {
        let path = directory("retry");
        let mut choices = ManualDisconnect::load_at(Some(path.clone()));
        std::fs::write(&path, b"not a directory").unwrap();
        assert!(choices.set(17, true).is_err());
        assert!(choices.blocked(17));
        assert!(ManualDisconnect::load_at(Some(path.clone())).blocked(26));
        std::fs::remove_file(&path).unwrap();
        choices.set(17, true).unwrap();
        let mut restarted = ManualDisconnect::load_at(Some(path.clone()));
        assert!(restarted.blocked(17) && !restarted.blocked(26));
        restarted.set(17, false).unwrap();
        std::fs::remove_dir(path).unwrap();
    }

    #[test]
    fn memory_only_choices_reject_missing_and_invalid_addresses() {
        let mut choices = ManualDisconnect::default();
        for invalid in [0, 0xffff_ffff_ffff, 1 << 48] {
            assert!(choices.set(invalid, true).is_err());
            assert!(!choices.blocked(invalid));
        }
        choices.set(17, true).unwrap();
        assert!(choices.blocked(17) && !choices.blocked(26));
        choices.set(17, false).unwrap();
        assert!(!choices.blocked(17));
    }
}
