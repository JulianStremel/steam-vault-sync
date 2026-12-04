# Repository assessment and P0 plan

## Baseline

Reviewed `JulianStremel/steam-vault-sync` at `ee8e2ea` (v0.3.0). The architecture attachment proposes a target system. The following capabilities come from the checkout.

| Area | Confirmed in the checkout | Direction |
| --- | --- | --- |
| License | PolyForm Noncommercial 1.0.0, copyright Leandro Sanchez. The license text directs commercial users to the author. | Keep the license. Any commercial derivative needs appropriate rights. If unavailable, assess a separate authorized implementation as its own project. |
| Build and UI | Tauri 2 with React 18, TypeScript, Vite, Tailwind, Zustand, and TanStack Query. npm and Rust lockfiles are checked in. The README documents Windows, MSVC and WebView2. No CI workflow or frontend test script was found. | Keep the UI and command surface for legacy users. Extract a headless Rust core and wire it to a new workflow only after its contracts stabilize. |
| Catalog | `catalog.rs` opens `<letter>:\vaultsync.db` with bundled SQLite. `games` stores a unique folder name, App ID, title, size, cover URL, build ID and timestamp. `ssd_meta` stores key/value metadata such as `ssd_uuid`. Startup attempts an additive `build_id` migration and discards the resulting error. | Preserve the legacy catalog for legacy mode and later read-only import. Keep future SQLite state client-local. The repository must be recoverable without it. |
| Discovery | `drives.rs` probes A–Z for vaults and reads a Windows Steam VDF path. Helpers construct drive-letter paths under `SteamLibrary\steamapps\common`. | Reuse parsing and metadata where verified. Split platform discovery from project mappings. No UNC or Linux integration is established by the current implementation. |
| Storage and transfer | Normal Steam directories and ACF files. Copy code offers progress, pause and cancel. `copy_game` and the copy-back commands use ordinary file I/O. `push_to_vault` and `copy_to_vault` stage to `.partial` and remove an existing destination before renaming. Manifest copies can fail independently. Explicit removal commands recursively delete game or related files. | Reuse progress and cancellation concepts. Replace the storage and destructive-operation semantics for the universal lifecycle. The remove/rename gap can leave the old copy missing. Staging alone provides neither verified durability nor recoverable history. |
| Steam lifecycle | The app parses VDF, reads ACF and build IDs, registers games, and launches via Steam URI. Staged updates hide a vault ACF, back up/edit `libraryfolders.vdf`, use a Windows exit URI and polling, and later restore state and allow copy-back. Steam Store metadata fetches are separate. | Reuse ACF/VDF fixtures, discovery and launch adapters behind an integration boundary. Process exit and manifest state require stronger coordination before use as eviction guards. |
| Sync, history and safety | Manual whole-directory copy-back exists. There is no generic three-way merge, durable operation journal, deduplicating pack store, snapshot history, portable project ownership, or automatic file-level reconciliation. | Implement these independently of Steam. Fail closed on ambiguous local data. Test new behavior with generated fixtures. |

### Baseline verification

- `npm run build` passed on Debian 13 with Node 24 and the lockfile-installed dependencies. The preceding onboarding also verified the empty library and Settings in Chromium on this checkout.
- `cargo test --locked --manifest-path src-tauri/Cargo.toml` stopped at `glib-sys` because `pkg-config` could not find `glib-2.0`. Tauri's environment check also reported missing WebKitGTK 4.1 and librsvg prerequisites. The documented native Windows application and its Steam lifecycle have not run here.
- The unchanged pure VDF helper and its three existing tests were extracted to a temporary Rust harness and passed 3/3. That verifies the fixture behavior only. The Tauri test binary never ran.

## Repository engines evaluated

| Engine | Applicable capabilities | Fit for this project |
| --- | --- | --- |
| Restic (BSD 2-Clause) | Documented format with variable chunking, deduplication, encrypted pack/index/tree objects, zstd in v2, snapshots and locks. Local and remote backing stores. | Strong candidate for a subprocess-backed snapshot engine. Its SHA-256 IDs, encryption/key setup and Go CLI format differ from the proposed BLAKE3 format. A wrapper would still own project mapping, local consistency, conflict planning and safe eviction. |
| Kopia (Apache 2.0) | Encrypted, compressed and deduplicated snapshots, local/network/cloud repositories, user-facing CLI and maintenance tooling. | Strong alternative for snapshot retention and repository maintenance. Integration would require a Go process or Go embedding boundary and a compatibility contract for keys, management, restore and repository checks. It does not supply the proposed workspace lifecycle directly. |

Sources reviewed were the upstream [Restic design](https://github.com/restic/restic/blob/master/doc/design.rst), [Restic license](https://github.com/restic/restic/blob/master/LICENSE), [Kopia README](https://github.com/kopia/kopia/blob/master/README.md), and [Kopia license](https://github.com/kopia/kopia/blob/master/LICENSE).

The first slice uses Rust libraries for BLAKE3, zstd, serialization, temporary publication, and advisory locking. It tests the proposed passive, self-describing repository without committing the project to a production storage engine. No Restic or Kopia source was imported, and this evaluation did not benchmark or run either engine. Before stabilizing the format or implementing retention and GC, compare the prototype with a subprocess spike using the same multi-path fixtures. Measure changed-byte transfer and restore, and test repository verification, locking and recovery. If a mature engine meets those gates, keep the workspace layer and adopt that engine's repository semantics explicitly.

## Incremental milestones

| Milestone | Scope | Independent acceptance check |
| --- | --- | --- |
| M0 | Inventory, baseline, license analysis, engine evaluation and provisional format. | Reproduce the frontend build, record the desktop blocker and run the pure parser tests. Keep golden bytes for the headless prototype. |
| M1a | Standalone archive, verify and restore commands for explicit paths in a caller-supplied workspace. Versioned RAW/zstd packs, BLAKE3 chunks, portable manifests, reconstructed index and writer exclusion. | Run the headless suite. Restore two generated revisions byte-for-byte, check physical deduplication across revisions and projects, and test corruption and incomplete publication. |
| M1b | Persist workspace/project ownership and client root bindings. Add pack rotation, capability negotiation and index scaling. Resolve the engine choice before format freeze. | Reject cross-project overlap and unsafe path aliases. Restore the same fixture on Windows and Linux. Exercise mounted SMB and UNC separately with controlled writer and flush/rename failures. |
| M2a | Add expected-HEAD commit, snapshot refs, persistent base and recovery journal, preflight plans and ignore/protection policy. | Inject interruption at each commit/restore boundary. Reopen to a complete revision and keep prior refs. Validate a three-way matrix including tombstones, unhydrated paths and untracked data. |
| M2b | Implement verified hydration of existing workspaces and explicit eviction after durability and usage checks. Add retention dry-run. | Divergent and unknown files remain intact. Test full disks, race conditions, disconnections and interrupted eviction with generated fixtures. Keep destructive GC disabled. |
| M3 | Add cache budget, pinning, scheduler, dirty queue and Steam hooks. Connect CLI/GUI and add Windows/Linux checks. | Hydrate, launch, update, rearchive and evict an isolated test project. Run guarded Steam checks only in a dedicated test library. |

Legacy mode continues to read the old layout. A future importer should read legacy metadata and files without mutation, create a separately selected destination vault, then verify every imported project through an independent restore before presenting the result for review. Keep the original data. Treat missing manifest/build information as an import report item.

## Running M1a

Use stable Rust plus a C toolchain for the zstd dependency. Run from the repository root:

```sh
cargo test --locked --manifest-path crates/vault-core/Cargo.toml
cargo build --locked --manifest-path crates/vault-core/Cargo.toml
```

The following example works with disposable files and a separate output parent:

```sh
vault_cli="$PWD/crates/vault-core/target/debug/universal-vault"
demo=$(mktemp -d)
mkdir -p "$demo/workspace/data" "$demo/output"
printf 'sample bytes' > "$demo/workspace/data/file"
printf 'settings' > "$demo/workspace/config.txt"
"$vault_cli" init "$demo/vault"
revision=$("$vault_cli" archive "$demo/vault" "$demo/workspace" demo data config.txt)
"$vault_cli" verify "$demo/vault" "$revision"
restored=$("$vault_cli" restore "$demo/vault" "$revision" "$demo/output")
cmp "$demo/workspace/data/file" "$restored/data/file"
cmp "$demo/workspace/config.txt" "$restored/config.txt"
```

The CLI prints a revision ID on archive and a generated directory path on successful restore. Keep revision IDs to retrieve history. See the [architecture implementation note](VAULT_ARCHITECTURE.md#17-implementierungsstand-m1a) for format and safety limits.

On Debian 13 with Rust 1.100.1, the locked core build, all seven integration tests, Clippy with warnings denied, and the documented CLI example passed. The tests cover old and new revisions, cross-project and cross-revision deduplication, RAW and ZSTD data, corrupt chunks, a forged manifest, unsafe paths, writer exclusion and simulated interruption. Interruption tests model on-disk states and I/O errors. They do not establish power-loss safety, ENOSPC recovery or network-share behavior. Windows and SMB execution remain unverified.

## Strict profile and ownership milestone

Inspection confirmed that v1 indexes by original BLAKE3 alone and rejects duplicate records across its flat pack directory. Its record header stores a codec flag and lengths. Its manifest hashes the complete project and file map to form the revision ID. Those properties motivated a separate v2 marker, a domain-local index, an explicit pack domain, and a manifest-bound physical namespace. Chunk splitting, checksummed decoding, writer locking, publication order and the restore path are shared. Historical v1 parameters remain unspecified. The existing writer's settings are documented in the [updated architecture](VAULT_ARCHITECTURE.md#18-strict-profile-prototyp-v2).

With a fresh vault path and an existing workspace containing two disjoint directories, the strict CLI workflow is:

```sh
universal-vault init-strict "$vault"
universal-vault workspace-add "$vault" development "$workspace" 1
universal-vault project-add "$vault" development tools inherit tools
universal-vault project-add "$vault" development models 9 models
revision=$(universal-vault archive "$vault" "$workspace" models models)
universal-vault verify "$vault" "$revision"
universal-vault restore "$vault" "$revision" "$output_parent"
```

All ten locked integration tests passed on Linux, including the seven original tests without changes. Two archive orders gave the same pinned profile IDs. In each order four projects shared two logical payloads and produced exactly one pack in each domain, with one compressed and one RAW record apiece. All five revisions in each order verified and restored after removing access to the project registrations. Tests also rejected a foreign header, changed profile definition, missing decoder descriptor, overlapping ownership, concurrent writer and attempted project re-registration. Clippy with warnings denied and the frontend production build passed.

**Backend qualification.** On the local Linux overlay filesystem the tests exercised no-clobber publication, lock contention across processes, successful retry after release, reopening, range reads and restoration of earlier revisions. This qualifies the tested operations on that mount. Power loss, network partitions, disk-full recovery, Windows and SMB/UNC still require dedicated fixtures. The historical Tauri baseline remains limited by missing GLib/WebKit development packages.

The explicit strict initializer preserves the v1 CLI and golden bytes. The two built-in profiles are a finite allowlist. Workspace registration targets one trusted writer with quiescent roots. Cross-client rebinding, aliases, pack rotation, journaled history-preserving migration, and qualification for eviction remain open. No dynamic module loading or routing policy is present. The addendum records the contracts for these later milestones. [Encoding addendum](VAULT_ENCODING_ADDENDUM.md)

One parallel test run observed a transient busy lock immediately after an operation returned. The writer guard now explicitly unlocks at the end of each operation. The full suite and ten consecutive additional runs of the strict suite passed with this change.

## P0.3 local working copies

The new Linux commands use the registered v2 ownership and strict profile checks, immutable manifest IDs, existing pack codec and identical hash/length validation. The v1 commands and golden fixtures still run. The working-copy path introduces a private state directory per binding, a verified local domain index and a replayable local journal. A versioned JSON envelope keeps the initial implementation independent of SQLite and services. The existing per-archive pack limit still applies.

For a registered project, specify an existing workspace root and a fresh local state path outside the workspace and vault:

```sh
universal-vault bind "$vault" "$workspace" models "$state" # optional final argument: policy file
universal-vault sync "$state"                            # JSON with revision ID and changes
universal-vault status "$state"
universal-vault hydrate "$state" "$revision"
universal-vault evict-plan "$state"
universal-vault recover "$state"
```

On a fresh binding, `bind-base STATE REVISION` checks existing file identities and records missing managed entries as unmaterialized. A later sync retains those references until the files have been materialized. An intentional deletion after materialization can produce a new revision. Sync publishes a snapshot relative to the client's base. Hydration takes an explicit target revision. Independent clients do not negotiate a shared HEAD in this milestone.

A policy document can be shared locally by multiple bindings. Replace the vault key with the canonical vault path. Within each scope later matching entries take precedence. Paths are literal workspace-relative names or directory prefixes.

```json
{
  "global": [{"path":"models/local.env","mode":"local-only"}],
  "vaults": {
    "/absolute/vault": {
      "rules": [{"path":"models/cache","mode":"disposable"}],
      "workspaces": {
        "development": {
          "rules": [{"path":"models/input","mode":"backup-only"}],
          "projects": {"models":[{"path":"models/reference","mode":"protected"}]}
        }
      }
    }
  }
}
```

**Validation on Linux overlayfs.** The seven new working-copy tests and ten pre-existing integration tests passed. Tests exercised create/edit/delete/rename, immutable historical byte restores, zero pack payload decodes or additional packs on a warm unchanged sync, stale and missing packs, exclusive ownership, foreign revisions, symlink rejection and a read-only mount crossing. Hydration covered empty and partial roots, an untracked file, local edits, protected and excluded files, and preflight refusal before writing another path. Injected interruptions exercised manifest publication, partially installed hydration and eviction planning. Recovery retained newer local edits and reused already published data. The CLI bind/sync/hydrate round trip also ran as an ordinary user. These were process-level tests. Power-loss behavior, ENOSPC, Linux filesystems other than the tested overlay mount, NTFS and SMB require separate validation.

**Current operating limits.** A cold or invalidated pack index reads and verifies the pack payload once. A warm sync checks pack metadata and uses its local index. This generation scheme depends on immutable packs and reliable inode/change metadata under the repository writer lock. Local state and repository access for these commands are gated to selected Linux filesystem types. A mounted SMB repository needs a separately qualified generation protocol. New client operations require Linux `openat2`, procfs and anonymous temporary file support for hydration. Concurrent renames of trusted roots and live application-consistent snapshots remain outside qualification. Clean replacements and removals require explicit resolution, as do conflicting edits. Backup-only and protected entries are archived and retained locally. Eviction planning identifies managed files only in a clean, fully materialized project, and exposes no delete operation. The native Tauri prerequisites and Windows test environment from the baseline remain outstanding.

The locked core build, Clippy with warnings denied, frontend production build and all three isolated legacy VDF parser tests also passed in the P0.3 validation run.

## P0.4 filesystem qualification and index scalability

**Cold initialization.** Opening the vault handle for any version reads its marker and checks the directory layout. The expensive P0.3 operation was the first working-copy domain lookup. Its v2 cache uses a verified sequential scan of each uncached pack, including all encoded payloads. A warm v2 cache uses pack filesystem metadata. The separate v2 archive path scans buffered record headers and verifies reused chunks. These paths remain available for existing repositories.

**New storage contract.** An explicit `init-indexed` creates a v3 repo. `index-refresh VAULT LEVEL [EXISTING_LOCAL_CACHE_DIR]` initializes or refreshes one domain. `scrub VAULT LEVEL` reads and validates the entire domain, including the physical checksums, compressed records, decoded byte lengths and content hashes. Working-copy sync uses the new index automatically on v3. A cached observation of a newer generation causes a stale server response to fail closed. A new client has no independent history against which to check rollback. The model assumes cooperating writers, immutable published objects, trusted roots and a server honoring the writer lock. Checksums detect corruption and supply content identities. They do not authenticate an untrusted repository owner.

The authoritative HEAD is published after immutable pack and index objects. The commit path rechecks the exact HEAD observed by the writer and validates the references used by the manifest. Cold loading checks one header/footer pair per pack. A warm cache reads HEAD, checks the remote existence and size of referenced index objects, and validates locally cached content hashes. Missing or relocated packs fail until restored to the expected domain path. Same-length payload corruption can pass ordinary initialization. Full scrub and revision verification read the payload to diagnose it. There are no per-chunk remote lookups or payload uploads on valid dedup hits. Refresh still reopens every referenced pack once and rebuilds the in-memory domain map. Very large domain cardinalities, pack rotation, paged local lookup and high-latency production NAS throughput need separate testing.

**Compatibility.** Earlier v2 readers reject empty manifests and compare the vault marker exactly. A required feature on a new major marker protects both readers and writers. V3 requires `domain-index-v1` and `empty-manifest`; an unknown marker or feature fails at open. The new reader can restore existing empty v2 revisions. Creating a previously unseen empty revision requires explicit v3 initialization. There is no conversion or rewrite of an existing vault. The historical golden tests and the two strict domain definitions remain in place.

### Observed read costs

The first table uses the Rust CLI through Linux CIFS 3.1.1 on a disposable QEMU guest, with two independently mounted connections to Samba 4.12.2, strict caching and a 2 MiB incompressible working file. The cache was initially empty. A second publication added one small pack. CLI times cover the domain load and optional scrub. Guest RX/TX cover all traffic on the guest network interface during each complete CLI invocation, including metadata operations and protocol overhead. Kernel caching and read-ahead affect these counters.

| Operation | Domain generation | Repository index bytes | Local cached bytes | Pack opens | Pack metadata bytes | Encoded payload bytes read by Rust | Guest RX / TX bytes | Index time |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Cold | 1 | 1,017 | 0 | 1 | 72 | 0 | 67,580 / 48,736 | 80.5 ms |
| Warm | 1 | 570 | 447 | 1 | 72 | 0 | 65,386 / 46,824 | 41.8 ms |
| Incremental | 2 | 943 | 447 | 2 | 144 | 0 | 184,629 / 73,197 | 141.5 ms |
| Full scrub | 2 | 1,390 | 0 | 4 | 411 | 2,097,176 | 78,766 / 56,314 | 260.0 ms |

A separate wire probe issued explicit SMB range reads on two sessions against a 4 MiB RAW fixture. It counted NetBIOS-framed bytes at the TCP socket after negotiation and confirmed the requested pack ranges contained zero payload bytes. The mounted CLI's interface totals above do not separately identify read-ahead bytes.

| Wire probe | Index bytes | Pack opens | Pack metadata bytes | Payload transferred | TCP RX / TX bytes | Duration |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Cold | 894 | 1 | 72 | 0 | 2,753 / 2,658 | 18.6 ms |
| Warm | 570 | 1 | 72 | 0 | 1,539 / 1,338 | 9.4 ms |
| Incremental | 943 | 2 | 144 | 0 | 2,881 / 2,796 | 23.7 ms |

### Acceptance evidence and remaining gates

| Area | Evidence | Remaining qualification |
| --- | --- | --- |
| Index and history | 17 successive revisions restored byte-for-byte across a checkpoint rollover. Tests exercise stale generations, missing cached remote metadata, unsupported features, misplaced packs and payload corruption. | Production index sizes and memory limits. Repair of lost authoritative metadata needs a separately designed offline operation. |
| Process failure | Deterministic errors during journal, pack, index, manifest and hydration publication. A real child process was killed before index HEAD replacement. Retry preserved earlier revisions and working bytes. | Other kill timings, actual client/server power interruption and journal persistence on target hardware. |
| Exhausted storage | Separate 4 MiB client and repository volumes returned real ENOSPC. A 12 MiB Samba share also filled during a 16 MiB sync. Both prior revisions verified. SHA-256 confirmed the local uncommitted file survived. Releasing reserved space allowed replay and retry. | On the tested server the recycle bin retained the discarded partial staging file. An administrator may need to free capacity before retry on such a NAS. |
| SMB semantics | The mounted CLI bound and synchronized as UID 1000. A lock on one mount excluded a writer on the other. The second connection observed the new generation, verified both revisions and restored old bytes. Independent SMB sessions also checked simultaneous reads, no-clobber creation, byte-range exclusion, range reads, visibility across rename/replacement, a flush ACK, socket interruption, reconnect and rejection of the old handle. | Both connections were on one physical test host. Independent machines, a mounted client interrupted mid-commit, server restart, NAS firmware and stable-media durability remain open. |
| Windows/NTFS | Native archive/restore and the unelevated PowerShell fixture passed on NTFS; the follow-up below records 16 Rust tests, publication interruption/retry and Windows file-sharing checks. | File symlink creation was unavailable to the test account. Working-copy hydration and journal operations still require Linux. Windows SMB/UNC, actual full NTFS volumes and directory/power-loss durability remain unqualified. |
| Eviction | Planning checks ownership, policy and the working tree. V3 additionally verifies the committed base revision's contents before listing eligible files. | Actual removal remains disabled. No backend has passed power-loss qualification. A persistent eviction journal, identity-checked race-safe unlink and partial-eviction replay must precede any destructive fixture trial. |

The locked Rust suite passed all 22 tests, including the seven original prototype tests and three strict-profile tests. The locked core build, Clippy with warnings denied and the frontend production build passed. Full native Tauri compilation still requires the system libraries listed in the original assessment. The next independent qualification target is a native NTFS archive/restore run followed by the Windows working-copy port. [Fixture instructions](../crates/vault-core/qualification/README.md)

## P0.4 follow-up: native Windows archive qualification (2026-12-03)

**Executed environment.** Windows build 26200, x86-64 MSVC Rust 1.100.0 and PowerShell 7.6.9. The Rust suite and CLI fixture ran as an unelevated sandbox user with generated source/repository/output directories on the local NTFS TEMP volume. This is native Windows evidence, separate from the preceding Linux/CIFS runs.

**Implementation.** Archive source files now use Windows `FILE_SHARE_READ`: concurrent readers are allowed, while existing write handles cause a sharing error and new writers or replacement are blocked for the lifetime of the read handle. Unix opening behavior is unchanged. This protects the individual file being streamed; it does not make a multi-file application snapshot consistent or qualify concurrent renames of trusted roots. Applications must still be quiescent. No repository format, profile identity or stored revision changes are introduced.

The NTFS fixture now detects the filesystem using .NET `DriveInfo`, without requiring the CIM storage provider. It additionally checks a shared source writer, cold/warm cached index refresh with zero payload reads, and full scrub. It retains its non-administrator guard. Junction rejection, ownership/case overlap, invalid names, a path longer than 260 characters, exclusive writer locking, and old/new revision restoration passed. File symlink creation was unavailable for this account and is reported as a skip, not a passed assertion.

**Publication failure coverage.** Test-only hooks surround indexed pack publication, index HEAD replacement and manifest publication. A platform-independent archive suite injects two native OS error codes at each of six boundaries (12 error cases), and kills a real child process at the same six boundaries. Assertions check the visible index generation and manifest count before retry, restore the previous revision byte-for-byte, preserve local new bytes, then reopen/retry and restore the new revision. Full scrub and exactly two final packs confirm that retries do not duplicate published payloads. These error codes simulate disk-full/disconnection; they are not native NTFS disk-full or Windows SMB disconnection tests.

Three Windows-only tests also check rejection of an existing shared writer, prevention of writes/replacement during the source read, and a HEAD reader denying delete sharing. A blocked HEAD replacement leaves the original HEAD and prior revision intact; retry succeeds once the reader closes.

**Validation performed on this checkout:**

```powershell
cargo test --locked --manifest-path crates/vault-core/Cargo.toml
cargo clippy --locked --manifest-path crates/vault-core/Cargo.toml --all-targets -- -D warnings
cargo build --locked --manifest-path crates/vault-core/Cargo.toml
& ./crates/vault-core/qualification/windows.ps1 -VaultCli ./crates/vault-core/target/debug/universal-vault.exe
```

All 16 native Rust tests passed (5 new unit tests, 2 indexed tests, 6 portable legacy prototype tests and 3 strict-profile tests). Clippy with warnings denied, the locked core build and the NTFS CLI fixture passed. The Linux-only working-copy suite and Unix symlink test are excluded by platform configuration; they were not run in this follow-up. Neither the frontend nor full Tauri desktop was rebuilt for these core changes.

**Next increment.** Port the working-copy filesystem operations, local index generation and journal persistence behind Windows-specific implementations, retaining the current Linux contracts. The Windows archive gate is now exercised, but Windows working copies, native UNC/SMB, full-volume recovery and stable-media durability remain open. `sync`, `hydrate`, `bind` and `recover` are still Linux-only. Eviction execution remains disabled.

## Windows working copies on local NTFS

Windows now uses the shared binding, policy, revision and journal logic for `bind`, `bind-base`, `sync`, `status`, `hydrate`, `recover` and `evict-plan`. Windows requires a v3 repository and checks that the repository, workspace and state live on fixed local NTFS drives. The state directory inherits its parent ACLs. Use a user-controlled workspace and a private state parent. Applications should be quiescent during sync. There is no conversion of existing repositories.

The Windows scan hashes local files on both confirmation passes and reuses the v3 repository index and existing chunks. Windows directory handles block replacement of opened directories. File read handles deny concurrent write and delete access. Existing reparse points and Windows name aliases are rejected. The adapter assumes caller-controlled roots and does not provide application snapshots or protection from hostile simultaneous namespace changes. Hydration checks destinations before changing the project, verifies and flushes file contents in workspace-root staging, then uses a same-volume publication that refuses existing destinations. An interrupted process can leave a `~uv-hydrate-` file outside the registered project paths. Recovery resumes from the local journal and does not remove these staging remnants automatically.

The native NTFS fixture exercises the CLI with generated files, including a long path. The Rust suite covers journal recovery after a real process kill during sync and after one file is published during hydration, as well as conflicts, blocked aliases, reparse points, and injected publication errors. See the [fixture commands](../crates/vault-core/qualification/README.md). Local process recovery does not qualify Windows UNC/SMB, actual full-volume recovery or stable-media durability. Eviction is a dry run.

The Linux regression checks use Docker Desktop with fixtures on tmpfs, which supports the anonymous files used by Linux hydration. The checks exposed a tmpfs limitation: same-size writes in one clock tick can leave ctime unchanged. On that filesystem the working-copy scan rehashes local files and the v2 index verifies pack contents again. The v3 index still uses published generations.

## Windows working copies with an SMB 3 UNC repository

The Windows client now accepts an indexed v3 repository on a UNC share. It queries the Windows redirector using the repository marker's handle and requires SMB 3. It reads UNC path metadata through handles opened without following the final reparse point. The workspace and journal remain on fixed local NTFS drives. Windows handles authentication and signing according to its configured policy.

The native Windows test uses Debian Samba 4.17.12 in Docker Desktop on WSL 2, with signed SMB and an authenticated loopback share. A real container kill interrupts sync before pack publication and interrupts hydration after the first file has been installed. The native Windows calls returned error 53 in both cases. After Samba restarted, recovery preserved local and historical bytes, completed the pending operations and cleared the journal. The test pauses only in the Rust test build and uses no injected I/O error for these interruptions. The older Samba 4.12.2 test image exhibited inconsistent Windows metadata and was not qualified for these operations.

This qualifies process-level recovery for the tested Samba configuration and one cooperating writer. The test deliberately waits for the failed operation to return before restarting the endpoint. Other servers, transparent failover during an active call, stable-media durability and destructive eviction remain outside this qualification. See the [reproduction commands](../crates/vault-core/qualification/README.md#windows-unc-disconnect-and-recovery).

## P0.5 large-scale storage and streaming

V3 archive and sync now publish batches of rotated packs without changing the persistent format. The [P0.5 qualification report](p05-streaming-qualification.md) records memory bounds, measured benchmarks, interruption coverage and remaining limits.
