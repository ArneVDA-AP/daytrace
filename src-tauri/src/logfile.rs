//! `daytrace.log` with a size limit: when the file would pass `max_bytes`, it is renamed to
//! `daytrace.log.1` (the older `.1` becomes `.2`, and so on) and a new file starts. At most
//! `keep` files exist, so the log never takes more than about `keep * max_bytes`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const MAX_BYTES: u64 = 1_000_000;
/// The live file plus two rotated ones.
pub const KEEP: usize = 3;

pub struct RotatingLog {
    path: PathBuf,
    max_bytes: u64,
    keep: usize,
    file: Option<File>,
    size: u64,
    /// After a rotation that could not proceed: the size at which to try again.
    retry_at: u64,
}

fn rotated(path: &Path, n: usize) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(format!(".{n}"));
    PathBuf::from(s)
}

impl RotatingLog {
    /// Opens `path` for append. A file already at the limit is rotated first.
    pub fn open(path: &Path, max_bytes: u64, keep: usize) -> io::Result<RotatingLog> {
        let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let mut log = RotatingLog { path: path.to_path_buf(), max_bytes: max_bytes.max(1), keep: keep.max(1), file: None, size, retry_at: 0 };
        if size >= log.max_bytes {
            log.rotate()?;
        } else {
            log.file = Some(OpenOptions::new().create(true).append(true).open(path)?);
        }
        Ok(log)
    }

    /// Shifts the rotated files up by one (the oldest is dropped) and starts a new live file.
    ///
    /// The live file is claimed first (renamed to `daytrace.log.rotating`). If that fails, for
    /// example because a reader holds the file open without delete access, nothing else is
    /// touched: the live file keeps growing and rotation is tried again after a bit more
    /// has been written. The rotated files are only shifted once the claim worked, and a shift
    /// that fails puts the claimed file back, so the live log and `.1`/`.2` are never deleted
    /// because a rename did not work.
    fn rotate(&mut self) -> io::Result<()> {
        // Windows cannot rename a file that is still open.
        self.file = None;
        let claimed = self.claim_path();
        if claimed.exists() && !self.shift_and_store(&claimed) {
            // A claimed file left behind by an interrupted rotation is stored as the newest
            // rotated file before a new claim could replace it.
            return self.keep_live_file();
        }
        if self.path.exists() {
            if fs::rename(&self.path, &claimed).is_err() {
                return self.keep_live_file();
            }
            if !self.shift_and_store(&claimed) {
                if fs::rename(&claimed, &self.path).is_err() {
                    // The live name is free but the claimed file cannot move back: keep it as
                    // the newest rotated file when its slot is free, otherwise leave it in place.
                    if !rotated(&self.path, 1).exists() {
                        let _ = fs::rename(&claimed, rotated(&self.path, 1));
                    }
                }
                return self.keep_live_file();
            }
        }
        self.file = Some(OpenOptions::new().create(true).append(true).open(&self.path)?);
        self.size = 0;
        self.retry_at = 0;
        Ok(())
    }

    fn claim_path(&self) -> PathBuf {
        let mut s = self.path.as_os_str().to_owned();
        s.push(".rotating");
        PathBuf::from(s)
    }

    /// Rotation could not proceed: go on writing to the live file and try again later.
    fn keep_live_file(&mut self) -> io::Result<()> {
        self.file = Some(OpenOptions::new().create(true).append(true).open(&self.path)?);
        self.size = fs::metadata(&self.path).map(|m| m.len()).unwrap_or(self.size);
        self.retry_at = self.size + (self.max_bytes / 4).max(1);
        Ok(())
    }

    fn discard_path(&self) -> PathBuf {
        let mut s = self.path.as_os_str().to_owned();
        s.push(".discard");
        PathBuf::from(s)
    }

    /// Makes room for `claimed` as the newest rotated file. The oldest rotated file is only
    /// set aside (renamed) first and deleted once every other rename worked; when one fails,
    /// the renames done so far are undone. False in that case; `claimed` is then untouched.
    fn shift_and_store(&self, claimed: &Path) -> bool {
        if self.keep <= 1 {
            let _ = fs::remove_file(claimed);
            return true;
        }
        let oldest = rotated(&self.path, self.keep - 1);
        let discard = self.discard_path();
        if discard.exists() {
            // Left behind by an interrupted rotation: put it back when its slot is free.
            if oldest.exists() {
                let _ = fs::remove_file(&discard);
            } else if fs::rename(&discard, &oldest).is_err() {
                return false;
            }
        }
        let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
        // Only the files below the first free slot move up; files above it stay where they are.
        // The oldest file is only dropped when every slot is taken, so a rotation that was cut
        // off between renames never deletes a file while a slot is free.
        let first_free = (1..self.keep).find(|&n| !rotated(&self.path, n).exists());
        let mut steps: Vec<(PathBuf, PathBuf)> = Vec::new();
        match first_free {
            None => {
                steps.push((oldest, discard.clone()));
                for n in (1..self.keep - 1).rev() {
                    steps.push((rotated(&self.path, n), rotated(&self.path, n + 1)));
                }
            }
            Some(free) => {
                for n in (1..free).rev() {
                    steps.push((rotated(&self.path, n), rotated(&self.path, n + 1)));
                }
            }
        }
        steps.push((claimed.to_path_buf(), rotated(&self.path, 1)));
        for (from, to) in steps {
            if !from.exists() {
                continue;
            }
            if fs::rename(&from, &to).is_err() {
                for (f, t) in done.iter().rev() {
                    let _ = fs::rename(t, f);
                }
                return false;
            }
            done.push((from, to));
        }
        let _ = fs::remove_file(&discard);
        true
    }
}

impl Write for RotatingLog {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.file.is_none() || (self.size > 0 && self.size + buf.len() as u64 > self.max_bytes && self.size >= self.retry_at) {
            self.rotate()?;
        }
        let f = self.file.as_mut().expect("log file is open after rotate");
        let n = f.write(buf)?;
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(f) => f.flush(),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_at_the_limit_and_keeps_a_fixed_number_of_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daytrace.log");
        let mut log = RotatingLog::open(&path, 100, 3).unwrap();
        // 10 lines of 30 bytes: 3 fit in a file of 100 bytes.
        for i in 0..10 {
            let line = format!("line {i:02} {}\n", "x".repeat(21));
            assert_eq!(line.len(), 30);
            log.write_all(line.as_bytes()).unwrap();
        }
        log.flush().unwrap();
        let names: std::collections::BTreeSet<String> =
            fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["daytrace.log", "daytrace.log.1", "daytrace.log.2"].iter().map(|s| s.to_string()).collect());
        for n in &names {
            assert!(fs::metadata(dir.path().join(n)).unwrap().len() <= 100, "{n} is over the limit");
        }
        // The newest line is in the live file, and the oldest lines are gone.
        let live = fs::read_to_string(&path).unwrap();
        assert!(live.contains("line 09"));
        let all: String = names.iter().map(|n| fs::read_to_string(dir.path().join(n)).unwrap()).collect();
        assert!(!all.contains("line 00"));
    }

    #[test]
    fn an_old_file_over_the_limit_is_rotated_when_opened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daytrace.log");
        fs::write(&path, vec![b'a'; 500]).unwrap();
        let mut log = RotatingLog::open(&path, 100, 3).unwrap();
        log.write_all(b"fresh\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "fresh\n");
        assert_eq!(fs::metadata(rotated(&path, 1)).unwrap().len(), 500);
    }

    #[test]
    fn a_file_under_the_limit_is_appended_to() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daytrace.log");
        fs::write(&path, b"old\n").unwrap();
        let mut log = RotatingLog::open(&path, 100, 3).unwrap();
        log.write_all(b"new\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "old\nnew\n");
        assert!(!rotated(&path, 1).exists());
    }

    /// Opens `path` for reading without delete access, like a CRT `fopen` reader does.
    #[cfg(windows)]
    fn hold_without_delete_share(path: &Path) -> File {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;
        OpenOptions::new().read(true).share_mode(FILE_SHARE_READ_WRITE).open(path).unwrap()
    }

    fn write_lines(log: &mut RotatingLog, range: std::ops::Range<u32>) {
        for i in range {
            log.write_all(format!("line {i:03} {}
", "x".repeat(20)).as_bytes()).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_live_file_that_cannot_be_renamed_is_kept_and_the_rotated_files_survive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daytrace.log");
        fs::write(rotated(&path, 1), "older one
").unwrap();
        fs::write(rotated(&path, 2), "older two
").unwrap();
        let mut log = RotatingLog::open(&path, 100, 3).unwrap();
        write_lines(&mut log, 0..1);
        let holder = hold_without_delete_share(&path);
        write_lines(&mut log, 1..16);
        log.flush().unwrap();
        // Every line is still in the live file; .1 and .2 are untouched; no stray claim file.
        let live = fs::read_to_string(&path).unwrap();
        for i in 0..16 {
            assert!(live.contains(&format!("line {i:03}")), "line {i} is missing");
        }
        assert_eq!(fs::read_to_string(rotated(&path, 1)).unwrap(), "older one
");
        assert_eq!(fs::read_to_string(rotated(&path, 2)).unwrap(), "older two
");
        assert!(!log.claim_path().exists());
        // Once the reader lets go, rotation works again and the history moves up.
        drop(holder);
        write_lines(&mut log, 16..40);
        log.flush().unwrap();
        assert!(fs::metadata(&path).unwrap().len() <= 100);
        assert!(fs::read_to_string(rotated(&path, 1)).unwrap().contains("line 0"));
        assert!(fs::read_to_string(&path).unwrap().contains("line 039"));
    }

    #[cfg(windows)]
    #[test]
    fn a_rotated_file_that_cannot_be_moved_stops_the_rotation_without_losing_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daytrace.log");
        fs::write(rotated(&path, 1), "older one
").unwrap();
        fs::write(rotated(&path, 2), "older two
").unwrap();
        let _holder = hold_without_delete_share(&rotated(&path, 1));
        let mut log = RotatingLog::open(&path, 100, 3).unwrap();
        write_lines(&mut log, 0..12);
        log.flush().unwrap();
        let live = fs::read_to_string(&path).unwrap();
        for i in 0..12 {
            assert!(live.contains(&format!("line {i:03}")), "line {i} is missing");
        }
        assert_eq!(fs::read_to_string(rotated(&path, 1)).unwrap(), "older one
");
        assert_eq!(fs::read_to_string(rotated(&path, 2)).unwrap(), "older two
");
        assert!(!log.claim_path().exists());
        assert!(!log.discard_path().exists());
    }

    /// A rotation cut off after `.2` was moved to `.discard` and before the claimed file got its
    /// slot: `.3` is not the oldest file of a full set, a slot below it is free, so it must stay.
    #[test]
    fn recovery_keeps_an_older_file_while_a_slot_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daytrace.log");
        let mut s = path.as_os_str().to_owned();
        s.push(".rotating");
        fs::write(PathBuf::from(s), "left behind").unwrap();
        fs::write(rotated(&path, 3), "older three").unwrap();
        fs::write(&path, vec![b'a'; 500]).unwrap();
        let _log = RotatingLog::open(&path, 100, 4).unwrap();
        assert_eq!(fs::metadata(rotated(&path, 1)).unwrap().len(), 500);
        assert_eq!(fs::read_to_string(rotated(&path, 2)).unwrap(), "left behind");
        assert_eq!(fs::read_to_string(rotated(&path, 3)).unwrap(), "older three");
    }

    /// The cut-off rotation of the review probe: `.discard` holds the file that was to go, `.2`
    /// holds the file that moved up, `.1` is free. The live file cannot be renamed (a reader holds
    /// it), so nothing but the old `.discard` may be deleted.
    #[cfg(windows)]
    #[test]
    fn recovery_after_a_cut_off_rotation_deletes_only_the_discard_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daytrace.log");
        let mut s = path.as_os_str().to_owned();
        s.push(".rotating");
        fs::write(PathBuf::from(s), "L-old-live").unwrap();
        let mut d = path.as_os_str().to_owned();
        d.push(".discard");
        let discard = PathBuf::from(d);
        fs::write(&discard, "C-old-two").unwrap();
        fs::write(rotated(&path, 2), "B-old-one").unwrap();
        fs::write(&path, vec![b'a'; 500]).unwrap();
        let _holder = hold_without_delete_share(&path);
        let mut log = RotatingLog::open(&path, 100, 3).unwrap();
        log.write_all(b"fresh\n").unwrap();
        assert_eq!(fs::read_to_string(rotated(&path, 1)).unwrap(), "L-old-live");
        assert_eq!(fs::read_to_string(rotated(&path, 2)).unwrap(), "B-old-one");
        assert!(!discard.exists());
        assert_eq!(fs::metadata(&path).unwrap().len(), 500 + 6, "the held live file keeps growing");
    }

    /// A `.discard` file left behind goes back to its slot when that slot is free, and is
    /// deleted when the slot is taken.
    #[test]
    fn a_discard_file_left_behind_is_put_back_or_deleted() {
        let discard_of = |path: &Path| {
            let mut d = path.as_os_str().to_owned();
            d.push(".discard");
            PathBuf::from(d)
        };
        // Slot .2 is free: the file comes back as .2 and the live file becomes .1.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daytrace.log");
        fs::write(discard_of(&path), "kept").unwrap();
        fs::write(&path, vec![b'a'; 500]).unwrap();
        let _log = RotatingLog::open(&path, 100, 3).unwrap();
        assert_eq!(fs::read_to_string(rotated(&path, 2)).unwrap(), "kept");
        assert_eq!(fs::metadata(rotated(&path, 1)).unwrap().len(), 500);
        assert!(!discard_of(&path).exists());
        // Slot .2 is taken: the leftover is deleted and .2 is only dropped by the shift itself.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daytrace.log");
        fs::write(discard_of(&path), "stale").unwrap();
        fs::write(rotated(&path, 1), "one").unwrap();
        fs::write(rotated(&path, 2), "two").unwrap();
        fs::write(&path, vec![b'a'; 500]).unwrap();
        let _log = RotatingLog::open(&path, 100, 3).unwrap();
        assert!(!discard_of(&path).exists());
        assert_eq!(fs::read_to_string(rotated(&path, 2)).unwrap(), "one");
        assert_eq!(fs::metadata(rotated(&path, 1)).unwrap().len(), 500);
    }

    #[test]
    fn a_claimed_file_left_behind_is_stored_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daytrace.log");
        let mut s = path.as_os_str().to_owned();
        s.push(".rotating");
        let leftover = PathBuf::from(s);
        fs::write(&leftover, "left behind
").unwrap();
        fs::write(&path, vec![b'a'; 500]).unwrap();
        let mut log = RotatingLog::open(&path, 100, 3).unwrap();
        log.write_all(b"fresh
").unwrap();
        log.flush().unwrap();
        assert!(!leftover.exists());
        let all: String = (1..3).map(|n| fs::read_to_string(rotated(&path, n)).unwrap()).collect();
        assert!(all.contains("left behind"), "{all}");
        assert_eq!(fs::metadata(rotated(&path, 1)).unwrap().len(), 500);
        assert_eq!(fs::read_to_string(&path).unwrap(), "fresh
");
    }
}
