use super::*;
use serde_json::Value;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

const ACTION: &str = "UV_UNC_TEST_ACTION";

fn docker(args: &[&str]) {
    let output = Command::new("docker").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn report(json: &str) -> Value {
    serde_json::from_str(json).unwrap()
}

struct RestoreServer<'a>(&'a str);
impl Drop for RestoreServer<'_> {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["start", self.0]).output();
    }
}

struct TestChild(Child);
impl Drop for TestChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn wait_child(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        let status = child.try_wait().unwrap();
        if status.is_some() || Instant::now() >= deadline {
            return status;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn interrupt(case: &str, container: &str, state: &Path, action: &str, revision: &str, temp: &Path) {
    let ready = temp.join(format!("{action}-ready"));
    let resume = temp.join(format!("{action}-resume"));
    let mut child = TestChild(
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", case, "--nocapture"])
            .env(ACTION, action)
            .env("UV_UNC_TEST_STATE", state)
            .env("UV_UNC_TEST_REVISION", revision)
            .env("UV_TEST_KILL_BARRIER", &ready)
            .env("UV_TEST_RESUME_BARRIER", &resume)
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready.exists() && Instant::now() < deadline {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "{action} exited before barrier"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(ready.exists(), "{action} did not reach barrier");

    // Keep the endpoint down until the native filesystem call has failed.
    // The test hook only schedules the interruption. It supplies no I/O error.
    let server = RestoreServer(container);
    docker(&["kill", container]);
    fs::write(resume, b"continue").unwrap();
    let status = wait_child(&mut child.0, Duration::from_secs(90))
        .unwrap_or_else(|| panic!("{action} did not return after disconnect"));
    assert!(
        status.success(),
        "{action} child did not observe a native I/O error"
    );
    drop(server);
}

fn reopen(repo: &Path) -> Vault {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match Vault::open(repo) {
            Ok(vault) => return vault,
            Err(error) if Instant::now() >= deadline => panic!("Samba did not reconnect: {error}"),
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

#[test]
#[ignore = "requires a disposable authenticated Samba Docker fixture; see qualification README"]
fn samba_unc_disconnect_and_recovery() {
    disconnect_and_recover(
        "working::windows_unc_test::samba_unc_disconnect_and_recovery",
        false,
    );
}

#[test]
#[ignore = "requires a disposable authenticated Samba Docker fixture; see qualification README"]
fn samba_unc_multi_pack_disconnect_and_recovery() {
    disconnect_and_recover(
        "working::windows_unc_test::samba_unc_multi_pack_disconnect_and_recovery",
        true,
    );
}

fn disconnect_and_recover(case: &str, multi_pack: bool) {
    if multi_pack {
        pack_set::TEST_TARGET.set(format::CHUNK_SIZE as u64 + 128);
    }
    if let Ok(action) = std::env::var(ACTION) {
        let state = PathBuf::from(std::env::var_os("UV_UNC_TEST_STATE").unwrap());
        let revision = std::env::var("UV_UNC_TEST_REVISION").unwrap();
        let point = match action.as_str() {
            "sync" if multi_pack => "pack-table-staged",
            "sync" => "pack-publish",
            "hydrate" => "hydration-installed",
            "evict" => "evict-before-verify",
            _ => panic!("unknown fixture action"),
        };
        fault::inject(point, -2);
        let error = if action == "evict" {
            eviction_windows::quarantine_fixture(&state, "data/a").unwrap_err()
        } else {
            run(&action, &state, Some(&revision)).unwrap_err()
        };
        // tempfile may wrap the native error with a staging pathname and
        // retain the Win32 code only in its diagnostic.
        assert!(
            error.raw_os_error().is_some() || error.to_string().contains("(os error 53)"),
            "{action}: {error}"
        );
        println!("{action} observed native SMB error {error}");
        return;
    }
    let share = PathBuf::from(std::env::var_os("UV_UNC_TEST_SHARE").expect("fixture UNC share"));
    let container = std::env::var("UV_UNC_TEST_CONTAINER").expect("fixture container");
    let temp = tempfile::tempdir().unwrap();
    let repo = share.join(format!(
        "repo-{}",
        temp.path().file_name().unwrap().to_string_lossy()
    ));
    let work = temp.path().join("work");
    fs::create_dir_all(work.join("data")).unwrap();
    let state = temp.path().join("state");
    let fresh = temp.path().join("fresh");
    let output = temp.path().join("restore");
    fs::create_dir(&output).unwrap();
    let vault = Vault::init_indexed(&repo).unwrap();
    vault.add_workspace("w", &work, 1).unwrap();
    vault.add_project("p", "w", None, &["data".into()]).unwrap();
    bind(&repo, &work, "p", &state, None).unwrap();
    fs::write(work.join("data/a"), b"original").unwrap();
    let old = report(&run("sync", &state, None).unwrap());
    let old = old["revision"].as_str().unwrap();
    let lock = vault.writer_lock().unwrap();
    assert!(Vault::open(&repo).unwrap().writer_lock().is_err());
    drop(lock);

    // New content belongs to a separate pack from the first hydration file.
    let mut sample = 1u32;
    let payload_mib = if multi_pack { 12 } else { 4 };
    let bytes: Vec<_> = (0..payload_mib * 1024 * 1024)
        .map(|_| {
            sample ^= sample << 13;
            sample ^= sample >> 17;
            sample ^= sample << 5;
            sample as u8
        })
        .collect();
    fs::write(work.join("data/b"), &bytes).unwrap();
    interrupt(case, &container, &state, "sync", "", temp.path());
    let vault = reopen(&repo);
    assert_eq!(
        report(&run("status", &state, None).unwrap())["recovery_required"],
        true
    );
    assert_eq!(fs::read(work.join("data/b")).unwrap(), bytes);
    let prior = vault.restore(old, &output).unwrap();
    assert_eq!(
        fs::read_dir(vault.root.join("manifests")).unwrap().count(),
        1
    );
    assert_eq!(fs::read(prior.join("data/a")).unwrap(), b"original");
    assert!(!prior.join("data/b").exists());
    let next = report(&run("recover", &state, None).unwrap());
    let next = next["revision"].as_str().unwrap();
    assert_ne!(old, next);
    vault.verify(next).unwrap();
    assert_eq!(
        report(&vault.index_report(1, None, false).unwrap())["domain_generation"],
        if multi_pack { 3 } else { 2 }
    );
    assert_eq!(run("recover", &state, None).unwrap(), "idle");

    fs::rename(work.join("data"), temp.path().join("originals")).unwrap();
    bind(&repo, &work, "p", &fresh, None).unwrap();
    interrupt(case, &container, &fresh, "hydrate", next, temp.path());
    let vault = reopen(&repo);
    assert_eq!(
        report(&run("status", &fresh, None).unwrap())["recovery_required"],
        true
    );
    assert_eq!(fs::read(work.join("data/a")).unwrap(), b"original");
    assert!(!work.join("data/b").exists());
    assert_eq!(run("recover", &fresh, None).unwrap(), next);
    assert_eq!(fs::read(work.join("data/b")).unwrap(), bytes);
    assert_eq!(fs::read(temp.path().join("originals/b")).unwrap(), bytes);
    assert_eq!(
        report(&run("status", &fresh, None).unwrap())["dirty"],
        false
    );
    vault.verify(old).unwrap();
    vault.verify(next).unwrap();
    if multi_pack {
        interrupt(case, &container, &fresh, "evict", next, temp.path());
        reopen(&repo);
        assert_eq!(fs::read(work.join("data/a")).unwrap(), b"original");
        assert!(!inspect(&fresh).unwrap().recovery_required);
        let quarantined = eviction_windows::quarantine_fixture(&fresh, "data/a").unwrap();
        assert_eq!(fs::read(quarantined).unwrap(), b"original");
        assert!(!work.join("data/a").exists());
        run("hydrate", &fresh, Some(next)).unwrap();
        assert_eq!(fs::read(work.join("data/a")).unwrap(), b"original");
    }
    println!("Windows SMB UNC disconnect, history, and journal recovery passed");
}
