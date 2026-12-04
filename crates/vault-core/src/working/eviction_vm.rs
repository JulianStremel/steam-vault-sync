//! Harness for a guest process running against a dedicated NTFS test disk.
use super::*;

const FILE: &str = "data/fixture.bin";
const CONTENT: &[u8] = b"universal vault disposable power-cut fixture";
const DISK: &str = "T:\\";
const MARKER: &str = "uv-ntfs-disposable.flag";
const MARKER_BYTES: &[u8] = b"UV-NTFS-VM\r\n";

fn flush_test_volume() -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    if fs::read(Path::new(DISK).join(MARKER))? != MARKER_BYTES {
        return Err(invalid("refusing to flush an unmarked volume"));
    }
    fs::OpenOptions::new()
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(r"\\.\T:")?
        .sync_all()
}

// WinPE SYSTEM can flush this dedicated volume. The normal Windows client
// has no such privilege requirement and never enters this fixture path.
pub(super) fn fence_state(state: &Path) -> io::Result<()> {
    if std::env::var("UV_NTFS_VM_FENCE").as_deref() != Ok("volume") {
        return Ok(());
    }
    if state.canonicalize()? != Path::new(DISK).join("uv-p06-power/state").canonicalize()? {
        return Err(invalid(
            "volume fence is restricted to the disposable VM state",
        ));
    }
    flush_test_volume()
}

#[test]
#[ignore = "run only on the dedicated NTFS disk inside the disposable VM"]
fn disposable_ntfs_power_cycle() {
    let phase = std::env::var("UV_NTFS_VM_PHASE").expect("guest-only test phase");
    let case = std::env::var("UV_NTFS_VM_CASE").expect("guest-only test case");
    assert!(matches!(
        case.as_str(),
        "evict-before-rename"
            | "evict-after-rename"
            | "evict-after-disposition"
            | "evict-after-rollback"
    ));
    let disk = Path::new(DISK);
    assert_eq!(fs::read(disk.join(MARKER)).unwrap(), MARKER_BYTES);
    local_mount(disk).unwrap();
    let fixture = disk.join("uv-p06-power");
    let work = fixture.join("work");
    let state = fixture.join("state");
    let repository = fixture.join("vault");
    let source = work.join(FILE);
    if phase == "prepare" {
        fs::create_dir(&fixture).unwrap();
        fs::create_dir_all(work.join("data")).unwrap();
        let mut file = File::create_new(&source).unwrap();
        file.write_all(CONTENT).unwrap();
        file.sync_all().unwrap();
        drop(file);
        let vault = Vault::init_indexed(&repository).unwrap();
        vault.add_workspace("w", &work, 1).unwrap();
        vault.add_project("p", "w", None, &["data".into()]).unwrap();
        bind(&repository, &work, "p", &state, None).unwrap();
        run("sync", &state, None).unwrap();
        // Establish an already committed starting point on this new disk.
        flush_test_volume().unwrap();
        if case == "evict-after-disposition" {
            let path = eviction_windows::quarantine_fixture(&state, FILE).unwrap();
            let token = path.file_name().unwrap().to_str().unwrap();
            fault::inject("evict-after-disposition", -1);
            eviction_windows::purge_fixture(&state, token).unwrap();
        } else if case == "evict-after-rollback" {
            fault::inject("evict-after-rename", 5);
            assert!(eviction_windows::quarantine_fixture(&state, FILE).is_err());
            fault::inject("evict-after-rollback", -1);
            eviction_windows::rollback_fixture(&state).unwrap();
        } else {
            fault::inject(
                if case == "evict-before-rename" {
                    "evict-before-rename"
                } else {
                    "evict-after-rename"
                },
                -1,
            );
            eviction_windows::quarantine_fixture(&state, FILE).unwrap();
        }
        panic!("test missed the power-cut barrier");
    }
    assert_eq!(phase, "recover");
    let saved: State = read_checked(&state.join("state")).unwrap();
    let revision = saved.base.unwrap();
    Vault::open(&repository).unwrap().verify(&revision).unwrap();
    if case == "evict-after-disposition" {
        let Some(Operation::Purge(intent)) = saved.journal else {
            panic!("purge intent lost");
        };
        eviction_windows::purge_fixture(&state, &intent.token).unwrap();
        eviction_windows::purge_fixture(&state, &intent.token).unwrap();
        run("hydrate", &state, Some(&revision)).unwrap();
    } else {
        assert!(
            matches!(saved.journal, Some(Operation::Evict(_))),
            "eviction intent lost"
        );
        eviction_windows::rollback_fixture(&state).unwrap();
        eviction_windows::rollback_fixture(&state).unwrap();
    }
    assert!(!inspect(&state).unwrap().recovery_required);
    assert_eq!(fs::read(&source).unwrap(), CONTENT);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&run("sync", &state, None).unwrap()).unwrap()
            ["revision"],
        revision
    );
    println!("UV-RECOVERY-PASS {case}");
}
