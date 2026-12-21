use super::*;
use recovery::{recover_with, Platform};
use std::{
    cell::{Cell, RefCell},
    os::windows::fs::OpenOptionsExt,
};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

const OLD: [&[u8]; 3] = [b"MZ-old-app", b"MZ-old-service", b"MZ-old-remove"];
const NEW: &[u8] = b"MZ-new";
const DB: &[u8] = b"test backup";

struct Fixture {
    root: PathBuf,
    state: PathBuf,
    journal: Journal,
    calls: RefCell<Vec<&'static str>>,
    failure: Cell<&'static str>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn lock(path: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .unwrap()
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("repair-{}", uuid::Uuid::new_v4()));
        let state = root.join("service").join("installation");
        let target = root.join("应用");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir(&target).unwrap();
        let old = Installation {
            schema: 1,
            directory: target.clone(),
            generation: uuid::Uuid::new_v4().to_string(),
            version: "2.1.0".into(),
            sha256: digest(OLD[0]),
            files: vec![NAMES[0].into()],
            previous_directories: vec![],
        };
        let next = Installation {
            generation: uuid::Uuid::new_v4().to_string(),
            sha256: digest(NEW),
            ..old.clone()
        };
        let registration = serde_json::from_value(serde_json::json!({
            "product":"original", "uninstall":["custom",null,null,null,null,null,null]
        }))
        .unwrap();
        let fixture = Self {
            root,
            state,
            calls: RefCell::default(),
            failure: Cell::new(""),
            journal: Journal {
                old: Some(old),
                target,
                existing: [true; 3],
                database: true,
                registration,
                proof: Some(RecoveryProof {
                    next,
                    files: OLD.map(digest),
                    database: Some(digest(DB)),
                }),
            },
        };
        fixture.save();
        atomic_json(
            &fixture.state.join("active.json"),
            fixture.journal.old.as_ref().unwrap(),
        )
        .unwrap();
        fs::write(fixture.database_backup().unwrap(), DB).unwrap();
        for (index, bytes) in OLD.iter().enumerate() {
            backup(&fixture.state, index, bytes).unwrap();
            fs::write(fixture.program(index), NEW).unwrap();
        }
        fixture
    }

    fn program(&self, index: usize) -> PathBuf {
        let dir = if index == 0 {
            self.journal.target.clone()
        } else {
            self.service_directory().unwrap()
        };
        dir.join(NAMES[index])
    }

    fn save(&self) {
        atomic_json(&self.state.join("transaction.json"), &self.journal).unwrap();
    }

    fn recover(&self) -> crate::Result<()> {
        recover_with(&self.state, self)
    }

    fn check_programs(&self, expected: [&[u8]; 3]) {
        for (index, bytes) in expected.iter().enumerate() {
            assert_eq!(fs::read(self.program(index)).unwrap(), *bytes);
        }
    }
    fn call(&self, name: &'static str) -> crate::Result<()> {
        self.calls.borrow_mut().push(name);
        if self.failure.get() == name {
            Err(name.into())
        } else {
            Ok(())
        }
    }
}

impl Platform for Fixture {
    fn active(&self) -> crate::Result<Option<Installation>> {
        let path = self.state.join("active.json");
        Ok(path
            .exists()
            .then(|| serde_json::from_slice(&fs::read(path).unwrap()).unwrap()))
    }
    fn service_directory(&self) -> crate::Result<PathBuf> {
        Ok(self.root.join("service"))
    }
    fn database_backup(&self) -> crate::Result<PathBuf> {
        Ok(self.root.join("credentials.rollback.db"))
    }
    fn stop(&self) -> crate::Result<()> {
        self.call("stop")
    }
    fn restore_retained_database(&self) -> crate::Result<()> {
        self.call("retained")?;
        windows::restore_database_files(&self.root)
    }
    fn restore_service(&self, existing: bool, database: bool) -> crate::Result<()> {
        if !existing {
            return self.call("remove");
        }
        assert!(database);
        let path = self.database_backup()?;
        assert!(fs::write(&path, b"overwrite").is_err());
        fs::copy(path, self.root.join("restored.db")).unwrap();
        self.call("health")
    }
    fn restore_registration(&self, snapshot: &registry::Snapshot) -> crate::Result<()> {
        assert_eq!(
            serde_json::to_value(snapshot).unwrap(),
            serde_json::to_value(&self.journal.registration).unwrap()
        );
        self.call("registry")
    }
}

#[test]
fn interrupted_replacement_recovers_exact_snapshot_at_every_file_boundary() {
    for count in 0..=3 {
        let f = Fixture::new();
        for (index, bytes) in OLD.iter().enumerate().skip(count) {
            fs::write(f.program(index), bytes).unwrap();
        }
        f.recover().unwrap();
        f.recover().unwrap();
        f.check_programs(OLD);
        assert_eq!(f.active().unwrap(), f.journal.old);
        assert_eq!(fs::read(f.root.join("restored.db")).unwrap(), DB);
        assert_eq!(*f.calls.borrow(), ["stop", "health", "registry"]);
        assert!(!f.state.join("transaction.json").exists());
    }
}

#[test]
fn committed_cleanup_retries_without_downgrade_or_suppressing_launch() {
    let f = Fixture::new();
    let next = &f.journal.proof.as_ref().unwrap().next;
    atomic_json(&f.state.join("active.json"), next).unwrap();
    let path = f.state.join("transaction.json");
    let guard = lock(&path);
    let error = finish_commit(&f.state, || f.call("launch")).unwrap_err();
    assert_eq!(
        super::super::classify_failure("--deploy-desktop", &error).code,
        "cleanup_pending"
    );
    assert!(!f.state.join("rollback-0.bin").exists());
    assert!(f.recover().is_err());
    drop(guard);
    f.recover().unwrap();
    assert!(!path.exists());
    f.check_programs([NEW; 3]);
    assert_eq!(f.active().unwrap().as_ref(), Some(next));
    assert_eq!(*f.calls.borrow(), ["launch"]);
}

#[test]
fn failed_launch_does_not_trigger_rollback() {
    let f = Fixture::new();
    atomic_json(
        &f.state.join("active.json"),
        &f.journal.proof.as_ref().unwrap().next,
    )
    .unwrap();
    let error = finish_commit(&f.state, || Err("原调用进程已退出".into())).unwrap_err();
    assert_eq!(
        super::super::classify_failure("--deploy-desktop", &error).code,
        "launch_failed"
    );
    f.recover().unwrap();
    f.check_programs([NEW; 3]);
    assert!(f.calls.borrow().is_empty());
}

#[test]
fn invalid_last_backup_or_database_never_stops_service_or_rewrites_files() {
    for index in 0..4 {
        let f = Fixture::new();
        let path = if index < 2 {
            f.state.join("rollback-2.bin")
        } else {
            f.database_backup().unwrap()
        };
        if index % 2 == 0 {
            fs::remove_file(path).unwrap();
        } else {
            fs::write(path, b"MZ-corrupt").unwrap();
        }
        assert!(f.recover().is_err());
        assert!(f.calls.borrow().is_empty());
        f.check_programs([NEW; 3]);
        assert!(f.state.join("transaction.json").exists());
    }
}

#[test]
fn retries_keep_material_after_service_or_registration_failure() {
    for failure in ["stop", "health", "registry"] {
        let f = Fixture::new();
        f.failure.set(failure);
        assert_eq!(f.recover().unwrap_err(), failure);
        assert!(f.state.join("transaction.json").exists());
        assert!(f.state.join("rollback-2.bin").exists());
        f.failure.set("");
        f.recover().unwrap();
        f.check_programs(OLD);
    }
}

#[test]
fn mismatched_generation_or_invalid_registration_blocks_recovery() {
    let mut f = Fixture::new();
    let old = f.journal.old.as_ref().unwrap().clone();
    let unrelated = Installation {
        generation: uuid::Uuid::new_v4().to_string(),
        ..old.clone()
    };
    atomic_json(&f.state.join("active.json"), &unrelated).unwrap();
    assert!(f.recover().is_err());
    atomic_json(&f.state.join("active.json"), &old).unwrap();
    f.journal.registration =
        serde_json::from_value(serde_json::json!({"product":null,"uninstall":[]})).unwrap();
    f.save();
    assert!(f.recover().is_err());
    assert!(f.calls.borrow().is_empty());
    f.check_programs([NEW; 3]);
}

#[test]
fn legacy_journal_recovers_only_when_previous_install_is_still_active() {
    let mut f = Fixture::new();
    let proof = f.journal.proof.take().unwrap();
    f.save();
    atomic_json(&f.state.join("active.json"), &proof.next).unwrap();
    assert!(f.recover().is_err());
    assert!(f.calls.borrow().is_empty());
    atomic_json(
        &f.state.join("active.json"),
        f.journal.old.as_ref().unwrap(),
    )
    .unwrap();
    f.recover().unwrap();
    f.check_programs(OLD);
}

#[test]
fn fresh_install_occupied_last_target_leaves_all_files_until_retry() {
    let mut f = Fixture::new();
    fs::remove_file(f.state.join("active.json")).unwrap();
    f.journal.old = None;
    f.journal.existing = [false; 3];
    f.journal.proof.as_mut().unwrap().files = std::array::from_fn(|_| digest(&[]));
    f.journal.database = false;
    f.journal.proof.as_mut().unwrap().database = None;
    f.save();
    let user = f.journal.target.join("keep.txt");
    fs::write(&user, b"keep").unwrap();
    let guard = lock(&f.program(2));
    assert!(f.recover().is_err());
    f.check_programs([NEW; 3]);
    drop(guard);
    f.recover().unwrap();
    for i in 0..3 {
        assert!(!f.program(i).exists());
    }
    assert_eq!(fs::read(user).unwrap(), b"keep");
    assert_eq!(*f.calls.borrow(), ["stop", "stop", "remove", "registry"]);
}

#[test]
fn failed_atomic_replace_keeps_original_and_only_discards_own_pending_file() {
    let f = Fixture::new();
    let existing = f.state.join("unrelated.pending");
    fs::write(&existing, b"keep").unwrap();
    for name in ["active.json", "fstty-update-helper-test.exe"] {
        let target = f.state.join(name);
        fs::write(&target, b"original").unwrap();
        let guard = lock(&target);
        assert!(atomic_replace(&target, b"replacement", name).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"original");
        drop(guard);
        atomic_replace(&target, b"replacement", name).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"replacement");
    }
    let pending: Vec<_> = fs::read_dir(&f.state)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "pending"))
        .collect();
    assert_eq!(pending, std::slice::from_ref(&existing));
    assert_eq!(fs::read(existing).unwrap(), b"keep");
}

#[test]
fn read_only_sharing_rejects_each_replacement_before_writing() {
    let f = Fixture::new();
    for (index, name) in NAMES.iter().enumerate() {
        let target = f.program(index);
        let directory = DirectoryLock::open(target.parent().unwrap(), false).unwrap();
        let guard = lock(&target);
        let error = directory.file_for_delete(name).err().unwrap();
        assert_eq!(
            super::super::classify_failure("--deploy-desktop", &error).code,
            "target_busy"
        );
        drop(guard);
        directory.file_for_delete(name).unwrap();
        f.check_programs([NEW; 3]);
    }
}

#[test]
fn existing_read_locked_uninstaller_blocks_before_first_replacement() {
    let f = Fixture::new();
    let guard = lock(&f.program(2));
    assert!(f.recover().is_err());
    f.check_programs([NEW; 3]);
    drop(guard);
    f.recover().unwrap();
    f.check_programs(OLD);
}

#[test]
fn reinstall_after_uninstall_recovers_retained_database_without_old_service() {
    let mut f = Fixture::new();
    fs::remove_file(f.state.join("active.json")).unwrap();
    f.journal.old = None;
    f.journal.existing = [false; 3];
    f.journal.proof.as_mut().unwrap().files = std::array::from_fn(|_| digest(&[]));
    f.save();
    let db = f.root.join("credentials.v1.db");
    let journal = f.root.join("credentials.v1.db-journal");
    fs::write(&db, b"new").unwrap();
    fs::write(&journal, b"pending").unwrap();
    f.failure.set("retained");
    assert!(f.recover().is_err());
    assert!(f.state.join("transaction.json").exists());
    assert_eq!(fs::read(&db).unwrap(), b"new");
    f.failure.set("");
    f.recover().unwrap();
    assert_eq!(fs::read(db).unwrap(), DB);
    assert!(!journal.exists());
    assert_eq!(
        *f.calls.borrow(),
        ["stop", "retained", "stop", "retained", "remove", "registry"]
    );
}
