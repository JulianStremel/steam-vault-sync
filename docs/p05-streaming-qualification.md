# P0.5 streaming storage qualification

V3 rotates immutable packs at 256 MiB of pack body or 65,536 chunk records, whichever comes first. The writer holds one open pack and encodes a chunk once, even when it causes a rotation. Already indexed chunks in the same encoding domain skip encoding and pack writes. The writer checks each newly sealed pack, publishes its immutable table, and makes all tables reachable with one expected-HEAD commit. Only then can it publish the new manifest. V1 and V2 retain their existing formats and single-pack writers.

An interrupted operation can leave unreachable pack and table objects. An unchanged retry uses stable traversal and verifies an identical pack already at its content-addressed path. A pre-HEAD retry can re-encode chunks that were staged but never indexed. A retry after HEAD can reuse them from the committed index. Existing revision IDs continue to resolve. Working copies retain their journal on failure. Process termination and SMB disconnection are covered, while stable-media durability and transparent failover are separate questions.

The independent Claude Code review identified orphan-space growth, incomplete index restoration and a persistent sync journal after unrecoverable failures. `abort-sync STATE` can now abandon an unprepared sync, even while the vault is offline. It retains local files and the previous base. Once a manifest has been prepared, recovery remains required. If a valid immutable manifest survives an older but otherwise readable HEAD, archiving the exact same source can re-establish its missing references without rewriting the manifest. A corrupt object or unreadable HEAD still requires offline repair. Neither automatic object replacement nor orphan deletion is enabled.

## Bounds

The payload working set is independent of total project bytes. It consists of a raw chunk up to 8 MiB, one encoded chunk, the bounded buffers used to verify one pack, and one retained read handle for consecutive chunks of a restore. The pack itself is streamed to disk. Manifests, inventories, and the domain index still scale with metadata cardinality. Index entries share a path allocation per pack rather than holding a complete path per chunk.

The implementation limits canonical manifests to 32 MiB, local journal/state envelopes to 256 MiB, V3 domains to 4,000,000 indexed records and 131,072 pack tables, and individual index objects to 128 MiB. A scan rejects an inventory once its minimum manifest size exceeds the format limit. Full-size chunks permit several TiB per revision within these limits; many small files exhaust the file/manifest budget earlier. A paged index and larger manifest representation remain necessary for datasets outside these limits.

Pack-count capacity is checked before starting each new pack. In the absence of compaction, frequent tiny commits can hit the pack limit well before the chunk limit. Manifest and journal serializers enforce their byte limits while writing. These limits bound accepted metadata sizes, and the measurements show that index working memory still grows with cardinality. Windows directory publication and previous-HEAD retention after power loss have yet to be qualified.

## Method

The host ran Windows build 26200 with Rust 1.100.0, 12 logical CPUs, 64 GiB RAM and an NTFS scratch drive. Sync throughput uses the logical project size divided by the full operation duration, including multiple scan passes.

The generated datasets use four equal logical lanes: compressible unique chunks, seeded random unique chunks, exact duplicates, and another copy in which every tenth chunk is changed before sync. Mode is strict Zstandard level 1. Logical throughput includes all bytes scanned for sync, while changed bytes and new pack bytes are listed separately. Every restored file is checked by SHA-256. CPU is expressed as a percentage of one logical CPU and peak is the CLI process working set. Short-process CPU samples can miss the final scheduling interval. Windows host cache, Docker activity, and scratch drive conditions vary between runs.

The independent index fixture generates 2,048 packs with 2,097,152 distinct 8-byte chunks. Pack bodies, physical checksums and chunk IDs are genuine; the fixture is designed for metadata cardinality rather than realistic compression. A cold refresh fills an empty application cache. A warm refresh reuses cached tables and validates pack metadata. A full scrub then validates every synthetic pack and chunk.

The signed Samba benchmark observes TCP payload through a loopback relay. READ and WRITE sizes identify file bytes, including index metadata. Pack file bytes include record headers and footers. An SMB CREATE request for a pack name can be a metadata probe, so that count is distinct from core index pack opens. The operating system can read ahead on SMB even when the core asks only for 72 bytes of metadata per pack. This explains why transport and core counters can differ.

## Measured results

Throughput is in logical MiB/s. CPU and memory entries list archive, sync, then restore.

| Workload | Archive | Sync | Restore | Peak working set MiB | CPU % of one core | Initial / added packs | Cold / warm core index |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1 GiB local NTFS | 592 | 616 | 624 | 21.0 / 21.1 / 12.7 | 91 / 96 / 67 | 2 / 1 | 6.9 / 1.6 ms |
| 10 GiB local NTFS | 420 | 581 | 132 | 21.2 / 21.7 / 13.2 | 52 / 94 / 16 | 11 / 2 | 21.8 / 5.2 ms |
| 100 GiB local NTFS | 251 | 334 | 123 | 22.1 / 25.6 / 16.1 | 37 / 57 / 14 | 104 / 11 | 162.1 / 58.9 ms |
| 1 GiB signed Samba, attributed wire run | 50 | 61 | 11 | 21.9 / 21.9 / 13.4 | 8 / 13 / 2 | 2 / 1 | 10,554 / 23.5 ms |

The initial fixture deduplication ratio was **2:1** and compression of unique bytes was **approximately 2:1**, including the initial pack overhead. Together they yielded approximately 4:1 logical to stored bytes. The local 10 GiB sync modified 256 MiB and added 256 MiB of pack data plus about 1.4 KiB of pack overhead. The 1 GiB core opened two packs per index refresh and the 10 GiB core opened eleven. Application chunk payload read was zero in both cold and warm refreshes.

The 100 GiB run completed archive in 407.8 s, incremental sync in 306.4 s, and restore in 830.9 s. Its 104 initial packs stored 26,846,420,032 bytes. The 2.5 GiB edit added 11 packs containing 2,684,368,472 bytes. The index allocated entries for 6,400 chunks and opened 104 packs per refresh, reading 894,575 index bytes cold and 1,043 index bytes warm. The independent SHA-256 comparison matched all four restored files. These measurements were taken without the opt-in live sampler.

The independent index run with shared pack paths took **29.80 s cold and 10.35 s warm**. It opened **2,048 packs** per refresh and requested **147,456 bytes** of pack headers/footers. Cold read about **246 MiB** of index objects. Warm reused that data locally and read **510 index bytes** from the repository. The test process peaked at **464 MiB** across generation, two loads and scrub, compared with **974 MiB** in an earlier run with one path allocation per record. These runs overlapped different host I/O, so their elapsed times cannot establish speedup. Full scrub read and checked **16 MiB** of synthetic chunk payload.

Signed SMB wire counters for the attributed run below are actual bytes at the relay. Each pair is client transmit / receive. Other file bytes include repository metadata. Protocol bytes are frame and control bytes after excluding classified READ and WRITE data.

| Operation | Pack file bytes | Other file bytes | Protocol bytes | SMB pack CREATEs |
|---|---:|---:|---:|---:|
| Archive | 268,468,384 / 225,392 | 18,591 / 10,691 | 101,796 / 89,324 | 4 |
| Cold index | 0 / 225,392 | 0 / 9,301 | 23,639 / 21,647 | 6 |
| Warm index | 0 / 0 | 0 / 0 | 16,432 / 15,304 | 2 |
| Incremental sync | 33,554,872 / 131,308 | 10,410 / 10,410 | 64,843 / 56,781 | 10 |
| Restore | 0 / 562,643,989 | 0 / 19,713 | 260,014 / 190,916 | 19 |

The attributed run saw SMB read-ahead on cold pack metadata reads. The core asks for header/footer bytes and retrieves dedup hits from the index. The Win32 metadata opener now supplies a random-access hint to limit speculative reads. The numbers above predate that hint. A follow-up 1 GiB probe with the hint observed zero pack file bytes on the wire during both index refreshes and 38.2 / 19.7 ms cold / warm core index, with the Windows filesystem cache left intact. This is an observed run, and does not guarantee that another server or cache state eliminates speculative reads. An earlier loopback run measured 22 / 310 / 149 MiB/s for archive, sync and restore, respectively, and 32.6 / 23.5 ms cold / warm core index. This variability is why the measurements qualify operation and traffic patterns rather than NAS throughput.

## Validation and follow-up

The real Samba fixture interrupts a sync after the first pack and table are staged but before the full batch is committed. A second interruption occurs after hydration publishes its first file. Recovery reopens the repository, preserves the earlier revision and local files, and completes the pending operation. The local archive fixture covers failed batch HEAD publication, checkpoint rollover, cross-pack deduplication and strict domain isolation. The legacy golden fixture, strict profiles, NTFS and Linux working-copy suites remain in the test matrix.

The final regression runs passed 31 ordinary Windows tests, 29 ordinary Linux tests and Windows Clippy with warnings denied. The original Windows-to-Samba recovery fixture and the added multi-pack fixture also passed. The native NTFS PowerShell fixture passed with file symlink creation skipped for the unelevated account.

Destructive eviction remains disabled. The architecture records the metadata that would block it and the planned separation between stable logical snapshots and physical storage mappings. [Architecture decisions](VAULT_ARCHITECTURE.md#p05--pack-rotation-und-spätere-snapshot-identität) · [Fixture commands](../crates/vault-core/qualification/README.md#p05-streaming-and-index-benchmarks)

## Live bottleneck diagnostics

The CLI can emit JSON progress on standard error and the library exposes the same samples through `progress::observe`. The sampler runs independently of foreground I/O, so a UI can show where an operation is waiting even when no new bytes are completed. It reports process CPU time and cumulative local and vault I/O, flush, metadata, hash, compression and decode/verification time.

A separate native Windows debug smoke test archived and restored 128 MiB of seeded random data on local NTFS. Archive produced five samples over 1,174 ms. The longest named stages were vault flush (351 ms), pack verification read/hash (222 ms), and compression (178 ms). Restore produced three samples over 643 ms. The largest stage was local flush (424 ms), followed by decode/verify (74 ms), vault reads (70 ms), and local writes (50 ms). Source and vault in that fixture shared one physical drive. The stages identify the side of the operation where time accumulated; physical USB or NAS attribution needs operating-system and server counters. [Telemetry commands and field definitions](../crates/vault-core/qualification/README.md#live-transfer-telemetry)

## Physical 1 Gbit/s Samba test on V:

The native Windows client used the authenticated UNC path behind `V:`. Each release run created its own isolated fixture folder, processed the same 1 GiB generated dataset, checked every restored file by SHA-256, and removed the fixture folder. The client route used Ethernet. Adapter totals include possible background traffic, and the 1 Gbit/s NAS link speed comes from the operator.

Telemetry showed that a second repository read pass to calculate physical pack checksums took 15.3 of 24.1 seconds during the initial archive. Pack publication now computes the checksum of encoded bytes while reading the same stream for record decoding and content verification. The format and both integrity checks are preserved. Reopening an existing orphan pack still verifies its physical checksum.

| Operation | Two verification reads | One verification read | Adapter RX before / after |
|---|---:|---:|---:|
| Archive | 24.15 s | 7.40 s | 568 / 282 MB |
| Incremental sync | 5.16 s | 2.96 s | 72 / 36 MB |
| Restore | 9.11 s | 10.23 s | 839 / 838 MB |

These are paired runs with fresh fixture directories, rather than a statistical throughput guarantee. After the change, the archive spent 3.14 s writing packs and 2.52 s reading staged pack data for integrity verification. The restore spent 7.71 s in vault reads, 0.96 s in local writes and flushes, and 0.42 s decoding and verifying. It received 838 MB over 10.23 s at the Ethernet adapter, approximately 656 Mbit/s over the whole invocation. The read stage processed about 836 Mbit/s of application pack bytes while active. This identifies the NAS/network read path as the main wait in that run. It does not isolate the NAS disks from the network itself. Logical throughput includes decompressed and deduplicated bytes and is different from link throughput.

## Compact runtime digest keys

The Windows release fixture rebuilt and scrubbed a separate V3 repository in each run, with 2,048 packs and 2,097,152 synthetic records. Peak working set comes from Windows process counters across fixture generation, cold refresh, warm refresh and scrub. The two runs were sequential and used the same fixture inputs. The operating-system cache and other host activity were not controlled.

| Runtime index keys | Peak working set | Cold refresh | Warm refresh | Scrub |
|---|---:|---:|---:|---:|
| Hex strings | 493.7 MiB | 41.82 s | 18.87 s | 14.23 s |
| 32-byte digests | 399.1 MiB | 45.60 s | 18.45 s | 13.64 s |

The measured peak fell by 94.6 MiB (19.2%). Both runs opened 2,048 packs and read zero pack payload bytes during index refresh. Both scrubs checked every physical pack and decoded 16 MiB of synthetic payload. Catalog and manifest encoding are unchanged. Metadata memory still grows with the number of indexed chunks, so this is not a paged index.

## Compact manifest references

A separate Windows metadata fixture generated one canonical V3 manifest with 475,000 chunk references for a synthetic 3.62 TiB file. The manifest contains references only. The test did not store or restore the logical payload. Both executables parsed the same bytes and reported the same revision ID. Each result is the median of six alternating release runs on the same host.

| Runtime manifest references | Peak working set | Inspection time |
|---|---:|---:|
| Hex strings and canonical copy | 116.68 MiB | 199.2 ms |
| 32-byte digests and streamed comparison | 66.93 MiB | 202.7 ms |

Peak working set fell by 42.6%. Serialized IDs remain lowercase hex, and canonical manifest validation still compares every byte. A working copy and revision written by the previous executable were reopened unchanged by the new build. Repeating sync returned the original ID, then a later change published a new revision and the old revision still restored byte-for-byte.

## Restore publication and pack-handle telemetry

Windows and Linux use a sibling staging directory and publish the completed restore under its final name without replacing an existing directory. A process killed during restore can leave a `~uv-restore-*` staging directory. A normal failed or cancelled restore cleans its staging directory. A fresh retry uses a new directory. This was qualified with process termination, without claiming physical durability after power loss.

The sampler counts completed pack metadata, payload and verification opens and staged pack creations at the engine. A handle may serve multiple chunks and files. Windows and Linux hydration retain one payload handle while reading consecutive files from the same pack. SMB can issue more protocol requests than the engine opens. The UI shows total-window rates and, for SMB, the rate during the read or write stage itself.

## NTFS rerun with compact runtime index keys

These single reruns used the same seeded fixtures and local NTFS storage. The release executable included the compact domain index and still used the earlier direct restore output directory. Machine activity and the OS cache varied during the runs. All four restored files at each size matched independent SHA-256 digests.

| Generated logical size | Archive MiB/s | Sync MiB/s | Restore MiB/s | Peak MiB | CPU % of one logical CPU | Initial / added packs | Cold / warm core index |
|---|---:|---:|---:|---:|---:|---:|---:|
| 10 GiB | 718.8 | 616.0 | 570.0 | 22.1 / 22.7 / 13.7 | 87.9 / 97.3 / 65.1 | 11 / 2 | 23.8 / 5.9 ms |
| 100 GiB | 271.3 | 301.1 | 124.9 | 23.1 / 26.8 / 15.5 | 34.8 / 53.1 / 13.1 | 104 / 11 | 163.3 / 44.3 ms |

The 100 GiB run changed 2.5 GiB and added 2,684,368,472 pack bytes to the 26,846,420,032 initial stored bytes. Initial deduplication and compression were each approximately 2:1, yielding 4:1 logical to stored bytes. The two 100 GiB index refreshes opened 104 packs, read 7,488 pack metadata bytes, and transferred zero pack payload bytes. Core index bytes from the repository were 894,575 cold and 1,043 warm.

## 10 GiB on the physical V: share and native Workbench

The Windows release CLI used a fresh fixture directory on the SMB share mapped as V:. Windows reported 2.5 Gbit/s for the client Ethernet link. The NAS uplink was reported as 1 Gbit/s. Ethernet adapter totals include protocol and any other traffic during each operation. The engine counts its own file I/O separately. The four restored files matched independent SHA-256 digests.

| Operation | Time | Logical MiB/s | Peak MiB | CPU % of one logical CPU | Adapter TX / RX decimal MB | Engine pack handles metadata / payload / verification / created |
|---|---:|---:|---:|---:|---:|---:|
| Initial archive | 74.16 s | 138.1 | 22.2 | 14.9 | 2730 / 2811 | 11 / 0 / 11 / 11 |
| Incremental sync | 68.61 s | 149.2 | 22.8 | 22.9 | 273 / 285 | 24 / 0 / 2 / 2 |
| Restore | 93.11 s | 110.0 | 13.9 | 10.4 | 78 / 8368 | 13 / 94 / 0 / 0 |

Cold and warm index refresh took 346.4 and 216.9 ms inside the engine. Each opened 11 pack headers and footers and read zero engine pack payload bytes. Adapter RX was 1.79 and 1.57 MB respectively. Restore spent 77.19 s reading the vault, 7.52 s writing and flushing local files, and 4.10 s decoding and verifying. It averaged 719 Mbit/s at the adapter and 835 Mbit/s for engine data while vault reads were active. The archive spent 36.02 s writing and 25.36 s reading packs. The first incremental sync left about 46.4 s outside the measured stages, so its I/O lane proportions cannot explain the whole run. The later instrumented build added timings for journal flushes, lock and manifest reads, and pack and index publication.

In a separate native Tauri test, a 768 MiB random source was synced and restored from V:. The Workbench identified the vault/network path during both transfers. Sync took 21.54 s, with 18.25 s in the vault lane and 671 Mbit/s during vault writes. Restore took 10.27 s, with 77% in the vault lane, 847 Mbit/s during vault reads across the run, and 922 Mbit/s in one live window. The restored file matched SHA-256. A repeated sync produced the same revision ID after 2.02 s and opened eight pack metadata handles, with zero payload reads, zero payload writes, zero compression and zero new packs.

The multi-pack and single-pack interruption suites ran separately against the Windows SMB redirector and a disposable authenticated Samba container. Both preserved earlier revisions and completed Sync and Hydration after reconnecting.

The follow-up 10 GiB run on V: with the added probes took 73.56 s to archive, 22.46 s to sync and 92.36 s to restore. SHA-256 again matched every restored file. The previously unmeasured delay did not recur. Sync spent 8.19 s hashing, 6.98 s reading local files, 5.89 s reading or writing vault payload, 0.85 s in vault metadata, and about 0.31 s outside named stages. Restore read vault payload at about 847 Mbit/s while active. Ethernet RX averaged about 725 Mbit/s over the full restore. Both benchmark repositories and the separate Workbench test fixture were removed after verification.

## Cardinality qualification

Each workload isolates a different pressure. File and manifest runs used local NTFS and the Windows release CLI. Files contain distinct eight-byte values. A retained revision changes the namespace while referencing the same genuine chunk and pack. The unique-chunk and pack-count fixtures generate real checksummed indexed packs with eight-byte records, independent of the working directory. Runs shared the machine and did not clear the OS page cache.

| Files | Archive wall / process peak | Manifest inspection wall / process peak | Restore wall / process peak | Application index cold / warm |
|---|---:|---:|---:|---:|
| 10,000 | 9.27 s / 16.4 MiB | 42.4 ms / 9.3 MiB | 38.67 s / 12.3 MiB | 44.1 / 13.5 ms |
| 100,000 | 108.02 s / 96.8 MiB | 358.3 ms / 48.1 MiB | 484.58 s / 74.4 MiB | 188.5 / 162.7 ms |

The file-heavy fixture isolates namespace and per-file publication costs. The 100,000-file restore yielded about 206 files/s at 800,000 logical bytes total. The metadata-only manifest inspection peak includes the process baseline, parsed metadata and parser buffers. The cold 100,000-chunk index subprocess peaked at 38.9 MiB. Both of its refreshes opened two pack handles and requested 144 pack-metadata bytes. The engine fetched 12,455,679 index bytes cold and 637 warm. It read zero pack payload bytes.

| Synthetic indexed workload | Application cold / warm | Full scrub | Peak working set across generation, two loads and scrub |
|---|---:|---:|---:|
| 3,900 packs, 3,993,600 unique chunks | 95.41 / 34.66 s | 29.98 s | 788.8 MiB |
| 8,192 packs, 8,192 unique chunks | 149.57 / 51.43 s | 1.08 s | 10.1 MiB |

Each refresh opened every pack. Both cold and warm runs read zero pack payload bytes. Scrub decoded 31,948,800 and 65,536 payload bytes respectively. In this workload, more pack objects increased initialization time even with very few chunks. More unique entries drove the larger process working set. The data support investigating paged metadata and reducing per-pack open costs independently.

With 10,000 retained names and distinct manifests sharing one pack, the CLI visited all names over 50 pages, inspected sampled manifests and restored three historical revisions. First-page wall time was 2.19 s. The sum of page calls was 88.16 s at up to 5.0 MiB sampled process peak. The bounded page implementation scans all names for each page, making directory traversal a time bottleneck as retention grows.

Process working set (Windows) and sampled RSS (Linux, when using the portable driver) report resident process pages. They include the executable, allocator and metadata and do not identify their individual sizes. The independently timed inspections above are metadata-only process peaks. OS page cache is separate, host-wide and uncontrolled here. Cold and warm refer to the application's index-object cache. Logical restore throughput counts bytes written to restored files. Encoded-stage throughput counts engine pack bytes over its I/O stage. Ethernet counters in the SMB qualification measure adapter traffic, including protocol overhead and possible background traffic. The signed relay experiment separately classified SMB pack payload, other file bytes and protocol traffic. These metrics have different denominators and should be compared only within their own categories.

An additional 100,000-entry index probe sampled Windows' system-wide cache counter with GetPerformanceInfo. The empty application-cache refresh used 38.9 MiB peak process working set while the host's system-cache counter went from 19,770,556,416 to 19,802,177,536 bytes. The subsequent warm refresh used 38.9 MiB peak process working set while the host counter changed by approximately 1.1 MiB. The host samples are observations of shared cache activity. They do not attribute any number of pages to the Vault process or establish a cold disk cache. [Windows memory counters](https://learn.microsoft.com/en-us/windows/win32/memory/memory-performance-information)

The checked-in single-process retained-revision reproducer also passed. It measured 52.5 ms for the first page and 2.845 s inside the engine across all 50 page calls. These times omit independent CLI process startup, fixture generation and sampled revision verification. Host load and application/OS caches differed between runs, so the two timings are not a controlled speed comparison.

## Bounded V3 refresh pack probes

Cache-backed refreshes with at least 64 packs use two concurrent metadata probes on Linux CIFS and Windows UNC or mapped network paths. A batch holds at most 32 pack descriptors, with one scoped worker in addition to the calling thread. Tables are read and validated one at a time. Local paths, small indexes and cacheless refreshes use serial probes. The cache refresh lock covers the full operation. The receipt is eligible for publication after all probes and index checks succeed, with a cancellation checkpoint immediately before publication. Pack open telemetry covers both lanes and the outer vault metadata stage measures elapsed time. Each successful pack probe checks the opened file's size, header, encoding domain and footer using 72 metadata bytes.

### Reproduce

The measurements use the existing generated one-record packs, release builds, Rust 1.100.1, and Linux 7.0.0-44 with four logical CPUs. Set `TMPDIR` to an ext4 scratch directory or a tmpfs directory to select the fixture filesystem. Use separate Cargo target directories for the base and candidate builds. Run the reported unit-test executable directly to measure process RSS separately from Cargo. Cold and warm refer to the application's cache. The OS page cache was left intact.

```sh
cargo test --release --locked --manifest-path crates/vault-core/Cargo.toml --lib --no-run
export UV_BENCH_PACKS=8192 UV_BENCH_RECORDS_PER_PACK=1
/usr/bin/time -f 'peak RSS %M KiB' "$INDEX_TEST_BIN" \
  --exact catalog::index_scale_two_million --ignored --nocapture
UV_BENCH_PROBE_DELAY_MS=2 /usr/bin/time -f 'peak RSS %M KiB' "$INDEX_TEST_BIN" \
  --exact catalog::index_scale_two_million --ignored --nocapture
```

The first invocation can run on either revision. The second runs on the candidate and executes serial, overlapped, overlapped, and serial warm loads in one process against the same generated repository and populated cache. It inserts a 2 ms wait before each real size/header/footer probe and keeps real file reads and validation. This models independent probe latency. The Windows 51.43 s warm result above is historical. Windows and live SMB timing, server concurrency, and redirector wait behavior still require measurement. Cancellation takes effect between probes and before receipt publication. A filesystem call already in progress can delay the result.

### Measured results

All warm rows opened **8,192** packs, read **589,824 bytes** of pack headers and footers, **510 bytes** of repository index metadata, and **3,055,617 bytes** from the application cache. Refresh payload reads were **0 bytes**. The benchmark scrub separately decoded **65,536 bytes**.

| Linux run | Cold refresh (s) | Warm refresh (s) | Process memory (KiB) |
|---|---:|---:|---:|
| ext4, original base | 0.562 | 0.172 | 8,664 peak RSS |
| ext4, candidate with native serial selection | 0.522 | 0.162 | 9,764 peak RSS including the model below |
| tmpfs, original base, two runs | 0.307 / 0.284 | 0.154 / 0.127 | 8,616 / 8,608 peak RSS |
| tmpfs, candidate with native serial selection, two runs | 0.267 / 0.273 | 0.119 / 0.122 | 8,760 / 8,812 peak RSS |
| ext4 plus modeled delay, serial warm loads | | 17.542 / 17.512 | 10,024 / 10,164 cumulative VmHWM |
| ext4 plus modeled delay, overlapped warm loads | | 9.256 / 8.981 | 10,148 / 10,164 cumulative VmHWM |

Native binaries generated separate repositories with the same deterministic pack and table inputs. The tmpfs runs alternated base, candidate, candidate, base. Native peak RSS includes fixture generation, refresh and scrub. The model's `/proc/self/status` high-water samples are cumulative within one process, so the final serial sample includes both earlier overlapped loads. The model reduced mean warm elapsed time by about 48%. Native local timings varied across runs and showed no regression in these samples. The native ext4 base row uses the completed run. A repeat hit the initial 45-second whole-fixture timeout before reporting refresh timings.

### Checks

```sh
cargo test --locked --manifest-path crates/vault-core/Cargo.toml
cargo test --locked --manifest-path crates/vault-core/Cargo.toml --test indexed --test prototype --test strict
cargo clippy --locked --manifest-path crates/vault-core/Cargo.toml --all-targets -- -D warnings
```

The candidate's two new unit regressions and all 13 separately run integration tests passed. Locked Clippy passed with warnings denied. The full unit run reported 13 passed, 14 failed and two ignored. The untouched base reported 11 passed, the same 14 failed and two ignored. The host returns `ENOSYS` for `openat2`, which the Linux working-copy implementation uses. New coverage exercised missing packs, wrong sizes, damaged headers, wrong encoding domains and damaged footers on warm loads, including a stale cached table. Each failing refresh left the prior receipt byte-for-byte intact. The regressions also verified that cancellation stops additional probes and that a successful refresh publishes the newer receipt with matching telemetry.
