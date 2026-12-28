//! Recoverable multi-file edits. Directory locks serialize cooperating writers.
//! Renames are atomic per file. Readers can observe intermediate states.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::{Builder, NamedTempFile};

const JOURNAL: &str = ".symedit-transaction.json";
const STAGE: &str = ".symedit-stage-";

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Change {
    path: PathBuf,
    before: Option<String>,
    after: Option<String>,
    mode: u32,
    staged: Option<String>,
}

fn canonical(path: &Path) -> Result<PathBuf> {
    let name = path.file_name().context("Expected file name")?;
    ensure!(
        name != JOURNAL && !name.to_string_lossy().starts_with(STAGE),
        "Reserved transaction path"
    );
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(parent.canonicalize()?.join(name))
}

fn mode(path: &Path) -> Result<Option<u32>> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    ensure!(
        meta.is_file(),
        "Expected regular file, refusing symlink or special file: {}",
        path.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.nlink() == 1,
            "Refusing hard-linked file: {}",
            path.display()
        );
        Ok(Some(meta.mode() & 0o777))
    }
    #[cfg(not(unix))]
    Ok(Some(0o600))
}

impl Change {
    pub(crate) fn new(
        path: &Path,
        before: Option<String>,
        after: Option<String>,
        inherit: Option<&Path>,
    ) -> Result<Self> {
        let path = canonical(path)?;
        let current = mode(&path)?;
        ensure!(
            current.is_some() == before.is_some(),
            "File appeared or disappeared: {}",
            path.display()
        );
        let permissions = match inherit {
            Some(src) => mode(src)?.context("Missing move source")?,
            None => current.unwrap_or(0o600),
        };
        Ok(Self {
            path,
            before,
            after,
            mode: permissions,
            staged: None,
        })
    }

    fn matches(&self, expected: &Option<String>) -> Result<bool> {
        Ok(match (mode(&self.path)?, expected) {
            (None, None) => true,
            (Some(m), Some(text)) => m == self.mode && fs::read(&self.path)? == text.as_bytes(),
            _ => false,
        })
    }

    fn stage(&self, text: &Option<String>) -> Result<Option<NamedTempFile>> {
        let Some(data) = text else { return Ok(None) };
        let mut file = Builder::new()
            .prefix(STAGE)
            .tempfile_in(self.path.parent().unwrap())?;
        file.write_all(data.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(self.mode))?;
        }
        file.as_file().sync_all()?;
        Ok(Some(file))
    }

    fn publish(&self, file: Option<NamedTempFile>, expected: &Option<String>) -> Result<()> {
        ensure!(
            self.matches(expected)?,
            "Concurrent edit: {}",
            self.path.display()
        );
        match file {
            Some(f) if expected.is_none() => {
                f.persist_noclobber(&self.path).map_err(|e| e.error)?;
            }
            Some(f) => {
                f.persist(&self.path).map_err(|e| e.error)?;
            }
            None => fs::remove_file(&self.path)?,
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Phase {
    Preparing,
    Applying,
    Committed,
    Restored,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    phase: Phase,
    changes: Vec<Change>,
}

type Locks = BTreeMap<PathBuf, File>;

fn lock(changes: &[Change]) -> Result<Locks> {
    let mut seen = BTreeSet::new();
    let mut dirs = BTreeSet::new();
    for change in changes {
        ensure!(
            canonical(&change.path)? == change.path && seen.insert(&change.path),
            "Duplicate or noncanonical path: {}",
            change.path.display()
        );
        ensure!(
            change.mode <= 0o777 && (change.before.is_some() || change.after.is_some()),
            "Invalid transaction entry"
        );
        dirs.insert(change.path.parent().unwrap());
    }
    let mut locks = Locks::new();
    for dir in dirs {
        let handle = File::open(dir)?;
        handle
            .try_lock()
            .with_context(|| format!("Transaction busy: {}", dir.display()))?;
        locks.insert(dir.to_owned(), handle);
    }
    Ok(locks)
}

fn sync_dirs(locks: &Locks) -> Result<()> {
    for dir in locks.values() {
        dir.sync_all()?;
    }
    Ok(())
}

fn write_record(path: &Path, value: &impl Serialize, replace: bool) -> Result<()> {
    let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
    {
        let mut writer = std::io::BufWriter::new(temp.as_file_mut());
        serde_json::to_writer(&mut writer, value)?;
        writer.flush()?;
    }
    temp.as_file().sync_all()?;
    if replace {
        temp.persist(path).map_err(|e| e.error)?;
    } else {
        temp.persist_noclobber(path).map_err(|e| e.error)?;
    }
    File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}

fn record_bytes(path: &Path) -> Result<Vec<u8>> {
    ensure!(
        mode(path)?.is_some(),
        "Missing transaction marker: {}",
        path.display()
    );
    Ok(fs::read(path)?)
}

impl Journal {
    fn coordinator(&self) -> PathBuf {
        self.changes[0].path.parent().unwrap().join(JOURNAL)
    }

    fn check_peers(&self, locks: &Locks) -> Result<()> {
        let primary = self.coordinator();
        for dir in locks.keys() {
            let peer = dir.join(JOURNAL);
            if peer == primary {
                continue;
            }
            if !peer.try_exists()? && self.phase != Phase::Applying {
                continue;
            }
            let pointer: PathBuf = serde_json::from_slice(&record_bytes(&peer)?)?;
            ensure!(
                pointer == primary,
                "Unrelated transaction in {}",
                dir.display()
            );
        }
        Ok(())
    }

    fn set_phase(&mut self, phase: Phase) -> Result<()> {
        self.phase = phase;
        write_record(&self.coordinator(), self, true)
    }

    fn cleanup(&self, locks: &Locks) -> Result<()> {
        self.check_peers(locks)?;
        for c in &self.changes {
            if let Some(name) = &c.staged {
                ensure!(
                    name.starts_with(STAGE) && Path::new(name).components().count() == 1,
                    "Invalid stage name"
                );
                let stage = c.path.parent().unwrap().join(name);
                if stage.try_exists()? {
                    ensure!(
                        mode(&stage)?.is_some() && Some(fs::read_to_string(&stage)?) == c.after,
                        "Unexpected staging file: {}",
                        stage.display()
                    );
                    fs::remove_file(stage)?;
                }
            }
        }
        let primary = self.coordinator();
        for dir in locks.keys() {
            let marker = dir.join(JOURNAL);
            if marker != primary && marker.try_exists()? {
                fs::remove_file(marker)?;
            }
        }
        sync_dirs(locks)?;
        fs::remove_file(primary)?;
        sync_dirs(locks)
    }

    fn restore(&mut self, locks: &Locks, count: usize, dry_run: bool) -> Result<()> {
        if self.phase == Phase::Applying {
            // Check the entire restore set before replacing any file. A second
            // interruption can resume because restored paths are recognized.
            let mut undo = Vec::new();
            for c in self.changes[..count].iter().rev() {
                if c.matches(&c.before)? {
                    continue;
                }
                ensure!(
                    c.matches(&c.after)?,
                    "Recovery conflict, preserve external edit: {}",
                    c.path.display()
                );
                if !dry_run {
                    undo.push((c, c.stage(&c.before)?));
                }
            }
            if !dry_run {
                for (c, temp) in undo {
                    c.publish(temp, &c.after)?;
                }
                sync_dirs(locks)?;
                self.set_phase(Phase::Restored)?;
            }
        }
        if !dry_run {
            self.cleanup(locks)?;
        }
        Ok(())
    }
}

pub(crate) fn commit(changes: Vec<Change>) -> Result<()> {
    commit_with(changes, |_| Ok(()))
}

fn commit_with(mut changes: Vec<Change>, after_write: impl Fn(usize) -> Result<()>) -> Result<()> {
    ensure!(!changes.is_empty(), "Empty transaction");
    let locks = lock(&changes)?;
    for dir in locks.keys() {
        let marker = dir.join(JOURNAL);
        ensure!(
            !marker.try_exists()?,
            "Pending transaction. Inspect with symedit recover '{}' --dry-run",
            dir.display()
        );
    }
    let mut files = Vec::new();
    for c in &mut changes {
        ensure!(
            c.matches(&c.before)?,
            "File changed during edit: {}",
            c.path.display()
        );
        let staged = c.stage(&c.after)?;
        c.staged = staged
            .as_ref()
            .map(|f| f.path().file_name().unwrap().to_string_lossy().into_owned());
        files.push(staged);
    }
    if changes.len() == 1 {
        changes[0].publish(files.pop().unwrap(), &changes[0].before)?;
        return sync_dirs(&locks);
    }
    let mut tx = Journal {
        changes,
        phase: Phase::Preparing,
    };
    let primary = tx.coordinator();
    write_record(&primary, &tx, false)?;
    let mut written = 0;
    let result = (|| -> Result<()> {
        for dir in locks.keys() {
            let marker = dir.join(JOURNAL);
            if marker != primary {
                write_record(&marker, &primary, false)?;
            }
        }
        tx.set_phase(Phase::Applying)?;
        for (c, file) in tx.changes.iter().zip(files) {
            c.publish(file, &c.before)?;
            written += 1;
            after_write(written)?;
        }
        // Also catch edits to earlier files while publishing later ones.
        for c in &tx.changes {
            ensure!(
                c.matches(&c.after)?,
                "Concurrent edit after publication: {}",
                c.path.display()
            );
        }
        sync_dirs(&locks)
    })();
    if let Err(error) = result {
        if let Err(rollback) = tx.restore(&locks, written, false) {
            bail!(
                "{error:#}. Rollback incomplete: {rollback:#}. Journal: {}",
                primary.display()
            );
        }
        return Err(error.context("Transaction rolled back"));
    }
    tx.set_phase(Phase::Committed)
        .with_context(|| format!("Cannot confirm commit. Inspect {}", primary.display()))?;
    tx.cleanup(&locks)
        .context("Committed, journal cleanup pending")
}

#[derive(Debug, Serialize)]
pub struct Recovery {
    pub action: &'static str,
    pub dry_run: bool,
    pub files: Vec<PathBuf>,
}

/// Recovery is explicit. Never interpret untrusted journal files on startup.
pub fn recover(dir: &Path, dry_run: bool) -> Result<Recovery> {
    let primary = dir.canonicalize()?.join(JOURNAL);
    let bytes = record_bytes(&primary)?;
    if let Ok(pointer) = serde_json::from_slice::<PathBuf>(&bytes) {
        bail!(
            "Run recovery from the coordinator directory: {}",
            pointer
                .parent()
                .context("Invalid coordinator pointer")?
                .display()
        );
    }
    let mut tx: Journal = serde_json::from_slice(&bytes)?;
    ensure!(!tx.changes.is_empty(), "Empty journal");
    let locks = lock(&tx.changes)?;
    ensure!(
        primary == tx.coordinator() && record_bytes(&primary)? == bytes,
        "Journal changed"
    );
    tx.check_peers(&locks)?;
    let action = if tx.phase == Phase::Applying {
        "rollback"
    } else {
        "cleanup"
    };
    tx.restore(&locks, tx.changes.len(), dry_run)?;
    Ok(Recovery {
        action,
        dry_run,
        files: tx.changes.into_iter().map(|c| c.path).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn pair(root: &Path) -> Vec<Change> {
        ["first.py", "nested/second.py"]
            .into_iter()
            .map(|file| {
                Change::new(
                    &root.join(file),
                    Some("old".into()),
                    Some("new".into()),
                    None,
                )
                .unwrap()
            })
            .collect()
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("nested")).unwrap();
        fs::write(root.join("first.py"), "old").unwrap();
        fs::write(root.join("nested/second.py"), "old").unwrap();
        dir
    }

    #[test]
    fn abrupt_exit_recovery_and_conflict() {
        const CHILD: &str = "SYMEDIT_TEST_INTERRUPT_DIR";
        if let Some(dir) = std::env::var_os(CHILD) {
            commit_with(pair(Path::new(&dir)), |_| std::process::exit(77)).unwrap();
            unreachable!();
        }
        let dir = fixture();
        let root = dir.path();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "transaction::tests::abrupt_exit_recovery_and_conflict",
            ])
            .env(CHILD, root)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(77));
        let first = root.join("first.py");
        let second = root.join("nested/second.py");
        assert_eq!(fs::read_to_string(&first).unwrap(), "new");
        assert_eq!(fs::read_to_string(&second).unwrap(), "old");
        assert!(commit(pair(root))
            .unwrap_err()
            .to_string()
            .contains("Pending"));
        assert_eq!(recover(root, true).unwrap().action, "rollback");
        assert_eq!(fs::read_to_string(&first).unwrap(), "new");
        fs::write(&second, "external").unwrap();
        assert!(recover(root, false).is_err());
        assert_eq!(fs::read_to_string(&second).unwrap(), "external");
        assert_eq!(fs::read_to_string(&first).unwrap(), "new");
        fs::write(&second, "old").unwrap();
        recover(root, false).unwrap();
        assert_eq!(fs::read_to_string(&first).unwrap(), "old");
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
        assert_eq!(fs::read_dir(root.join("nested")).unwrap().count(), 1);
        commit(pair(root)).unwrap();
    }

    #[test]
    fn failure_rolls_back_a_new_destination_and_locks_out_other_writers() {
        let dir = fixture();
        let root = dir.path();
        let dst = root.join("created.py");
        let source = root.join("first.py");
        let changes = vec![
            Change::new(&dst, None, Some("old".into()), Some(&source)).unwrap(),
            Change::new(&source, Some("old".into()), None, None).unwrap(),
        ];
        let failure = commit_with(changes, |n| {
            assert_eq!(n, 1);
            assert!(commit(pair(root)).unwrap_err().to_string().contains("busy"));
            bail!("injected failure")
        })
        .unwrap_err();
        assert!(format!("{failure:#}").contains("injected failure"));
        assert!(!dst.exists());
        assert_eq!(fs::read_to_string(source).unwrap(), "old");
        assert!(!root.join(JOURNAL).exists());
    }

    #[test]
    fn a_late_edit_is_reported_and_the_journal_stays_recoverable() {
        let dir = fixture();
        let root = dir.path();
        let first = root.join("first.py");
        let failure = commit_with(pair(root), |count| {
            if count == 2 {
                fs::write(&first, "other")?;
            }
            Ok(())
        })
        .unwrap_err();
        assert!(format!("{failure:#}").contains("Rollback incomplete"));
        assert_eq!(fs::read_to_string(&first).unwrap(), "other");
        assert!(recover(root, true).is_err());
        assert!(recover(&root.join("nested"), false)
            .unwrap_err()
            .to_string()
            .contains("coordinator"));
        fs::write(&first, "new").unwrap();
        recover(root, false).unwrap();
        assert_eq!(fs::read_to_string(&first).unwrap(), "old");
        assert_eq!(
            fs::read_to_string(root.join("nested/second.py")).unwrap(),
            "old"
        );
    }

    #[test]
    fn a_committed_journal_only_needs_cleanup() {
        let dir = fixture();
        let root = dir.path();
        let tx = Journal {
            phase: Phase::Committed,
            changes: pair(root),
        };
        for c in &tx.changes {
            fs::write(&c.path, "new").unwrap();
        }
        write_record(&tx.coordinator(), &tx, false).unwrap();
        assert_eq!(recover(root, false).unwrap().action, "cleanup");
        for c in &tx.changes {
            assert!(c.matches(&c.after).unwrap());
        }
    }

    #[test]
    fn external_write_during_commit_is_preserved() {
        let dir = fixture();
        let root = dir.path();
        let other = root.join("nested/second.py");
        let failure = commit_with(pair(root), |_| {
            fs::write(&other, "theirs")?;
            Ok(())
        })
        .unwrap_err();
        assert!(format!("{failure:#}").contains("Concurrent edit"));
        assert_eq!(fs::read_to_string(root.join("first.py")).unwrap(), "old");
        assert_eq!(fs::read_to_string(other).unwrap(), "theirs");
        assert!(!root.join(JOURNAL).exists());
    }
}
