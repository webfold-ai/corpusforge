# Verified shard synchronization and virtual array views

The existing tokshard manifest, full SHA-256 identifiers (Apeiron), byte encoding, split, and token-index semantics remain authoritative. The optional Rust tool directly compiles the existing `src/tokshard.rs` verifier rather than creating a separate manifest format. Negentropy 0.5.3 compares content inventories using full 32-byte IDs and timestamp 0 for stable set identity. FastCDC 4.0.1 is included only as a benchmark of candidate chunk boundaries; it does not change token or corpus boundaries. Results are advisory: never treat reconciliation as authorization, deletion permission, a trusted revision, or a replacement for verifying the full content. The command exchanges messages in-process, not over a network service. Full local file verification still reads all bytes; preparation must be measured separately.

```sh
cargo test --manifest-path tools/shard-sync/Cargo.toml --locked
cargo build --release --manifest-path tools/shard-sync/Cargo.toml --locked
SYNC=tools/shard-sync/target/release/corpusforge-shard-sync
"$SYNC" verify SHARDS
"$SYNC" diff LOCAL_SHARDS REMOTE_SHARDS
"$SYNC" bench 1000000 100
"$SYNC" bench-chunk
"$SYNC" bench-fixture /tmp/synthetic-shards
python -m pip install icechunk==2.6.1 zarr==3.5.0
python tools/virtual-shards.py /tmp/synthetic-shards /tmp/new-virtual-repo --verifier "$SYNC"
``

The virtual-shards tool uses actual Icechunk local virtual references to verified little-endian token and index arrays. The original immutable files must remain accessible; the view does not copy their payload. Local Icechunk is single-writer only. Direct unverified Zarr access trusts the source: use `verified_read` with the expected SHA from the trusted manifest to verify complete bounded arrays. This is a derivative analytical view, not a new durable source of truth. No remote file/URL discovery or outbound credentials. Do not use a mutable or untrusted source directory. Future R2 virtual references require separately scoped immutable origins and byte-level verification.

## Native synthetic evidence

| Test | Baseline | Measured |
| --- | ---: | ---: |
| 1M IDs per peer, 100 changed each | 64,000,000 B bidirectional IDs | 314,695 B reconciliation messages (5 rounds), 63.63 ms after 2.03 s preparation |
| 100k identical IDs per peer | 6,400,000 B | 343 B (1 round), 1.25 ms |
| 16 MiB with 17-byte insertion | 16,711,697 B new fixed chunks | 151,088 B new FastCDC chunks (hash+split 240.36 ms vs 209.49 ms fixed) |
| Verified 8 MiB token fixture | 8,389,184 B referenced payload | 8,333 B local Icechunk repository; no source payload copies; build 162.20 ms; verify full read 64.53 ms |

10 Rust tests passed (existing tokshard tests and exact reconciliation). Actual same-directory verified diff and corrupt-shard rejection passed. Actual upstream Icechunk 2.6.1 reproduced all array digests. A local Apeiron checkout of the pinned tag was used because the git source was not available to offline cargo; the lock records the same tag commit. Full root Cargo workspace, remote protocol, cloud operations and multiwriter virtual storage are not qualified. See the [machine-readable results](shard-sync-results.json).


### Export to a private SHA-256-addressed Hub

The unchanged token-shard filenames and manifest can be passed to an operator's SHA-256 Hub publisher. Use `verify DIR`; pass the reviewed manifest SHA-256 and a distinct source binding. Do not use Negentropy's advisory difference as write/deletion authority. In a separate native consumer test, these exact writer-produced fixtures were imported using a parent-fenced commit, with 4,197,055 B initial / 526,660 B updated / 0 B replay, identical revision IDs across native and two local Worker engines. The publisher itself is external to this repository. Reproduce the fixtures with `bench-fixture DIR --publish` and `bench-fixture OTHER_DIR --publish-changed`; the second changes one source byte. Full remote deployment is not included.


### Opt-in content-defined transfer plans

`shard-sync chunk-plan FILE` exports an ordered FastCDC 4.0.1 v2020 plan (16/64/256 KiB min/target/max), original byte length and SHA-256, then offset, size and SHA-256 per chunk. Input is bounded to 64 MiB and tiling is checked. The same chunk helper drives the existing benchmark; no new dependency or canonical tokshard format change. Use only for an immutable authorized source; independently verify chunks and full reconstructed object before accepting. Reconciliation IDs do not confer authorization. The prior 16 MiB insertion benchmark reduced changed payload from 16,711,697 to 151,088 bytes (~110.6x), but hash+split took 240.36 ms vs 209.49 ms. This new CLI and its tiling test have not been compiled in the current toolchain-less environment; no new timing or remote/native production use claimed.


### Shared native plan consumer

`shard-sync chunk-plan FILE WIREFOLD_INVENTORY` now delegates the bounded ordered JSON plan to the explicitly selected shared native tool (built with `fastcdc-transfer`). The local FastCDC helper remains solely for the existing independent benchmark oracle. No new dependency or format change. This supersedes the previous text plan CLI; no compiled/integrated run in the current toolchain-less executor.
