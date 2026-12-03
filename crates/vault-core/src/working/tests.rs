use super::*;
use serde_json::{json, Value};
use std::cell::Cell;

thread_local! { static STOP:Cell<Option<&'static str>>=const {Cell::new(None)}; }
pub(super) fn interrupt(point: &str) -> io::Result<()> {
    if STOP.get() == Some(point) {
        STOP.set(None);
        return Err(io::Error::other("injected interruption"));
    }
    Ok(())
}

struct Fixture {
    temp: tempfile::TempDir,
    work: PathBuf,
    state: PathBuf,
    vault: Vault,
    policy: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        Self::with_format(false)
    }
    fn with_format(indexed: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        fs::create_dir_all(work.join("data")).unwrap();
        let vault = if indexed {
            Vault::init_indexed(&temp.path().join("vault"))
        } else {
            Vault::init_strict(&temp.path().join("vault"))
        }
        .unwrap();
        vault.add_workspace("w", &work, 1).unwrap();
        vault.add_project("p", "w", None, &["data".into()]).unwrap();
        let state = temp.path().join("state");
        let policy = temp.path().join("policy.json");
        fs::write(&policy, "{}").unwrap();
        bind(&vault.root, &work, "p", &state, Some(&policy)).unwrap();
        Self {
            temp,
            work,
            state,
            vault,
            policy,
        }
    }
    fn put(&self, name: &str, data: &str) {
        fs::write(self.work.join("data").join(name), data).unwrap();
    }
    fn sync(&self) -> Value {
        serde_json::from_str(&run("sync", &self.state, None).unwrap()).unwrap()
    }
    fn fresh(&self) -> PathBuf {
        let path = self.temp.path().join("fresh");
        bind(&self.vault.root, &self.work, "p", &path, Some(&self.policy)).unwrap();
        path
    }
    fn restored(&self, id: &str) -> PathBuf {
        let out = self.temp.path().join("out");
        fs::create_dir_all(&out).unwrap();
        self.vault.verify(id).unwrap();
        self.vault.restore(id, &out).unwrap()
    }
}
#[test]
fn incremental_history_and_cache() {
    let f = Fixture::new();
    for (name, data) in [
        ("keep", "keep"),
        ("edit", "one"),
        ("move", "move"),
        ("del", "delete"),
    ] {
        f.put(name, data);
    }
    let one = f.sync();
    let first = one["revision"].as_str().unwrap();
    let client = Copy::open(&f.state).unwrap();
    let packs = f.vault.packs(Some(client.profile)).unwrap();
    drop(client);
    let initial = cache::generation(&packs).unwrap();
    format::DECODES.set(0);
    assert_eq!(f.sync()["revision"], first);
    assert_eq!(
        format::DECODES.get(),
        0,
        "warm sync transferred pack payload"
    );
    assert_eq!(cache::generation(&packs).unwrap(), initial);
    fs::rename(f.work.join("data/move"), f.work.join("data/moved")).unwrap();
    fs::remove_file(f.work.join("data/del")).unwrap();
    f.put("edit", "two");
    f.put("added", "new");
    let two = f.sync();
    assert_eq!(two["changes"]["data/keep"], "unchanged");
    assert_eq!(two["changes"]["data/del"], "deleted");
    assert_eq!(two["changes"]["data/edit"], "modified");
    assert_eq!(two["changes"]["data/added"], "created");
    assert_eq!(two["changes"]["data/moved"], "renamed from data/move");
    for (id, files) in [
        (
            first,
            vec![
                ("keep", "keep"),
                ("edit", "one"),
                ("move", "move"),
                ("del", "delete"),
            ],
        ),
        (
            two["revision"].as_str().unwrap(),
            vec![
                ("keep", "keep"),
                ("edit", "two"),
                ("added", "new"),
                ("moved", "move"),
            ],
        ),
    ] {
        let out = f.restored(id).join("data");
        assert_eq!(fs::read_dir(&out).unwrap().count(), files.len());
        for (p, s) in files {
            assert_eq!(fs::read_to_string(out.join(p)).unwrap(), s);
        }
    }
    // A changed physical pack invalidates the previously verified cached record.
    let pack = fs::read_dir(packs).unwrap().next().unwrap().unwrap().path();
    let mut bytes = fs::read(&pack).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(pack, bytes).unwrap();
    assert!(run("evict-plan", &f.state, None).is_err());
    assert!(run("sync", &f.state, None).is_err());
    assert_eq!(fs::read_to_string(f.work.join("data/edit")).unwrap(), "two");
}

#[test]
fn partial_checkout_conflicts_and_unmaterialized_absence() {
    let f = Fixture::new();
    f.put("a", "original");
    f.put("b", "payload");
    let first = f.sync()["revision"].as_str().unwrap().to_string();
    fs::remove_file(f.work.join("data/b")).unwrap();
    let fresh = f.fresh();
    run("bind-base", &fresh, Some(&first)).unwrap();
    let synced = run("sync", &fresh, None).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&synced).unwrap()["revision"],
        first
    );
    f.put("extra", "keep");
    run("hydrate", &fresh, Some(&first)).unwrap();
    assert_eq!(fs::read(f.work.join("data/b")).unwrap(), b"payload");
    assert_eq!(fs::read(f.work.join("data/extra")).unwrap(), b"keep");
    f.put("a", "target");
    f.put("c", "another");
    let second = f.sync()["revision"].as_str().unwrap().to_owned();
    f.put("a", "diverged");
    fs::remove_file(f.work.join("data/c")).unwrap();
    assert!(run("hydrate", &fresh, Some(&second))
        .unwrap_err()
        .to_string()
        .contains("conflict"));
    assert_eq!(fs::read(f.work.join("data/a")).unwrap(), b"diverged");
    assert!(!f.work.join("data/c").exists());
}

#[test]
fn replay_publication_and_hydration_and_interrupt_plan() {
    let f = Fixture::new();
    f.put("x", "old");
    f.put("y", "other");
    STOP.set(Some("after-publish"));
    assert!(run("sync", &f.state, None).is_err());
    f.put("x", "new user data");
    let report: Value = serde_json::from_str(&run("recover", &f.state, None).unwrap()).unwrap();
    let id = report["revision"].as_str().unwrap();
    assert_eq!(fs::read(f.restored(id).join("data/x")).unwrap(), b"old");
    assert!(read_checked::<State>(&f.state.join("state")).unwrap().dirty);
    // Keep originals outside the workspace while exercising an empty checkout.
    fs::rename(f.work.join("data"), f.temp.path().join("originals")).unwrap();
    let fresh = f.fresh();
    STOP.set(Some("after-install"));
    assert!(run("hydrate", &fresh, Some(id)).is_err());
    run("recover", &fresh, None).unwrap();
    assert_eq!(fs::read(f.work.join("data/x")).unwrap(), b"old");
    assert_eq!(fs::read(f.work.join("data/y")).unwrap(), b"other");
    STOP.set(Some("evict-plan"));
    assert!(run("evict-plan", &fresh, None).is_err());
    assert_eq!(fs::read(f.work.join("data/y")).unwrap(), b"other");
    assert!(run("evict-plan", &fresh, None).unwrap().contains("data/x"));
    assert_eq!(
        fs::read(f.temp.path().join("originals/x")).unwrap(),
        b"new user data"
    );
}

#[test]
fn hierarchy_preserves_excluded_and_protected_paths() {
    let f = Fixture::new();
    let rule = |p: &str, m: &str| json!({"path":format!("data/{p}"),"mode":m});
    let policy = json!({"global":[rule("local","local-only"),rule("over","local-only")],
        "vaults":{f.vault.root.to_str().unwrap():{"rules":[rule("junk","disposable"),rule("over","managed")],
            "workspaces":{"w":{"rules":[rule("backup","backup-only"),rule("over","local-only")],
                "projects":{"p":[rule("guard","protected"),rule("over","managed")]}}}}}});
    fs::write(&f.policy, policy.to_string()).unwrap();
    for p in ["local", "over", "guard", "junk", "backup"] {
        f.put(p, p);
    }
    let id = f.sync()["revision"].as_str().unwrap().to_string();
    let restored = f.restored(&id).join("data");
    for p in ["over", "backup", "guard"] {
        assert_eq!(fs::read(restored.join(p)).unwrap(), p.as_bytes());
    }
    for p in ["local", "junk"] {
        assert!(!restored.join(p).exists());
    }
    let plan: Value = serde_json::from_str(&run("evict-plan", &f.state, None).unwrap()).unwrap();
    assert_eq!(plan["eligible_after_qualification"], json!(["data/over"]));
    for p in ["local", "junk", "guard", "backup"] {
        f.put(p, "preserve");
    }
    run("hydrate", &f.state, Some(&id)).unwrap();
    for p in ["local", "junk", "guard", "backup"] {
        assert_eq!(fs::read(f.work.join("data").join(p)).unwrap(), b"preserve");
    }
}

#[test]
fn refuses_symlinks_and_cross_project_restore() {
    let f = Fixture::new();
    f.put("x", "safe");
    let outside = f.temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, f.work.join("data/link")).unwrap();
    assert!(run("sync", &f.state, None).is_err());
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
    fs::remove_file(f.work.join("data/link")).unwrap();
    run("recover", &f.state, None).unwrap();
    f.vault
        .add_project("other", "w", None, &["other".into()])
        .unwrap();
    fs::write(f.work.join("other"), "foreign").unwrap();
    let id = f
        .vault
        .archive(&f.work, "other", &["other".into()])
        .unwrap();
    assert!(run("hydrate", &f.state, Some(&id)).is_err());
}

#[test]
fn missing_pack_blocks_commit_and_retry_keeps_old_revision() {
    let f = Fixture::new();
    f.put("x", "old");
    let id = f.sync()["revision"].as_str().unwrap().to_string();
    let client = Copy::open(&f.state).unwrap();
    let packs = f.vault.packs(Some(client.profile)).unwrap();
    drop(client);
    let pack = fs::read_dir(packs).unwrap().next().unwrap().unwrap().path();
    let offline = f.temp.path().join("offline-pack");
    fs::rename(&pack, &offline).unwrap();
    f.put("x", "new");
    assert!(run("sync", &f.state, None)
        .unwrap_err()
        .to_string()
        .contains("invalid physical reference"));
    assert_eq!(
        fs::read_dir(f.vault.root.join("manifests"))
            .unwrap()
            .count(),
        1
    );
    fs::rename(offline, pack).unwrap();
    let result: Value = serde_json::from_str(&run("recover", &f.state, None).unwrap()).unwrap();
    assert_eq!(fs::read(f.restored(&id).join("data/x")).unwrap(), b"old");
    assert_eq!(
        fs::read(
            f.restored(result["revision"].as_str().unwrap())
                .join("data/x")
        )
        .unwrap(),
        b"new"
    );
}

#[test]
fn scan_refuses_mount_crossing() {
    // Read-only boundary probe; the kernel rejects traversal before reading data.
    let root = File::open("/").unwrap();
    let binding = Binding {
        root: PathBuf::from("/"),
        vault: PathBuf::from("/"),
        project: "p".into(),
        paths: vec![],
        policy: None,
    };
    let policy = Policy::load(&binding, "w").unwrap();
    let err = tree::scan(
        &root,
        &["proc/version".into()],
        &policy,
        None,
        None,
        |_, _| panic!("crossed mount"),
    )
    .unwrap_err();
    assert_eq!(
        err.raw_os_error(),
        Some(rustix::io::Errno::XDEV.raw_os_error())
    );
}

#[test]
fn indexed_fault_matrix_preserves_old_and_retries() {
    for (point, errno) in [
        ("local-state", 28),
        ("pack-publish", 28),
        ("index-head", 107),
        ("manifest-publish", 28),
    ] {
        let f = Fixture::with_format(true);
        f.put("x", "old");
        let old = f.sync()["revision"].as_str().unwrap().to_owned();
        f.put("x", "new");
        crate::fault::inject(point, errno);
        let err = run("sync", &f.state, None).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(errno), "{point}");
        assert_eq!(fs::read(f.restored(&old).join("data/x")).unwrap(), b"old");
        run("recover", &f.state, None).unwrap();
        let new = f.sync()["revision"].as_str().unwrap().to_owned();
        assert_eq!(fs::read(f.restored(&new).join("data/x")).unwrap(), b"new");
    }
    let f = Fixture::with_format(true);
    f.put("x", "safe");
    let old = f.sync()["revision"].as_str().unwrap().to_owned();
    fs::rename(f.work.join("data"), f.temp.path().join("original")).unwrap();
    let fresh = f.fresh();
    crate::fault::inject("hydration-flush", 28);
    assert!(run("hydrate", &fresh, Some(&old)).is_err());
    assert!(!f.work.join("data/x").exists());
    run("recover", &fresh, None).unwrap();
    assert_eq!(fs::read(f.work.join("data/x")).unwrap(), b"safe");
}

#[test]
fn previous_v2_empty_manifests_remain_readable() {
    let f = Fixture::new();
    fs::remove_dir(f.work.join("data")).unwrap();
    assert!(run("sync", &f.state, None).is_err());
    let profile = Profile::from_level(1).unwrap();
    let legacy = Manifest {
        version: 2,
        project: "p".into(),
        domain: Some(profile.hash().to_hex().to_string()),
        entries: Inventory::new(),
    };
    let raw = serde_json::to_vec(&legacy).unwrap();
    let id = blake3::hash(&raw).to_hex().to_string();
    fs::write(f.vault.manifest_path(&id).unwrap(), &raw).unwrap();
    f.vault.verify(&id).unwrap();
    run("recover", &f.state, None).unwrap();
    assert_eq!(fs::read(f.vault.manifest_path(&id).unwrap()).unwrap(), raw);
    let indexed = Fixture::with_format(true);
    fs::remove_dir(indexed.work.join("data")).unwrap();
    indexed
        .vault
        .verify(indexed.sync()["revision"].as_str().unwrap())
        .unwrap();
}

#[test]
fn process_kill_before_index_head_recovers() {
    const VAR: &str = "UV_TEST_KILL_CLIENT_STATE";
    if let Some(state) = std::env::var_os(VAR) {
        crate::fault::inject("index-head", -1);
        run("sync", Path::new(&state), None).unwrap();
        panic!("child missed index publication barrier");
    }
    let f = Fixture::with_format(true);
    f.put("x", "old");
    let old = f.sync()["revision"].as_str().unwrap().to_owned();
    f.put("x", "new");
    let barrier = f.temp.path().join("barrier");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "working::tests::process_kill_before_index_head_recovers",
        ])
        .env(VAR, &f.state)
        .env("UV_TEST_KILL_BARRIER", &barrier)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !barrier.exists() && std::time::Instant::now() < deadline {
        assert!(child.try_wait().unwrap().is_none(), "child exited early");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(barrier.exists());
    assert_eq!(fs::read(f.restored(&old).join("data/x")).unwrap(), b"old");
    let result: Value = serde_json::from_str(&run("recover", &f.state, None).unwrap()).unwrap();
    assert_eq!(
        fs::read(
            f.restored(result["revision"].as_str().unwrap())
                .join("data/x")
        )
        .unwrap(),
        b"new"
    );
}
