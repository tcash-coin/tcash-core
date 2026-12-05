# Upstream pins (Phase 1 recon)

Recorded 2026-12-02. All clones live in ./upstream and are checked out detached at these commits.

| Repo | Ref | Commit | Notes |
|---|---|---|---|
| ZcashFoundation/zebra | v7.2.0 | d4f8d4cf8c94eab88d6e3dc54c24dbaea8db7d7a | Latest release (2026-12-01) |
| zcash/librustzcash | zcash_primitives-0.31.1 | 420736442861b499a465387d75049db0e42d8246 | Matches Zebra Cargo.lock for zcash_protocol 0.11.0, zcash_address 0.14.0, zcash_keys 0.17.0, zcash_primitives 0.31.1, zcash_proofs 0.31.0, zcash_history 0.6.0, zcash_client_backend 0.25.0. Zebra locks zcash_transparent 0.11.1 / equihash 0.3.1 (patch releases after this tag). |
| zcash/orchard | 0.16.0 | 8190e4d9b7e9c0140964e88b71f95276d2b50470 | Matches Zebra lock |
| zcash/halo2 | (untagged) release/halo2_proofs-0.4.2 merge | 2e58ffaf159e4f3e8a5983991ba99c0acf9e85b0 | halo2_proofs 0.4.2 / halo2_gadgets 0.6.0 per Zebra lock; no git tag exists for 0.4.2 |
| zcash/wallet (Zallet) | v0.1.0-beta.4 | 7b0622451382be32754699420e0e71b1b1c2bd98 | Latest release; still beta |
| zingolabs/zaino | 0.10.2 | 5ced0ae83df1f873274332dc2e6bc25acb856a62 | Imported as `zaino/` (PLAN-PHASE4 Q1 = (a); recon was against 0.10.1, 3244a74bb09fa6a09a4b2deeb6be53bab0890747) |

## Imported infrastructure (testnet blockers)

Imported with `git subtree add` (full history, no squash) under `infra/`. Licences checked in each project's own files.

| Repo | Ref | Commit | Path | Licence | Notes |
|---|---|---|---|---|---|
| ZcashFoundation/zeeder | v1.9.1 (latest release, 2026-12-02) | 5d312b8ecea1ce7022244093a52623274a59888b | `infra/zeeder` | MIT OR Apache-2.0 (`Cargo.toml`, `LICENSE-MIT`, `LICENSE-APACHE`, README; GitHub's API reports only Apache-2.0). Compatible: permissive, keep both licence files and the copyright notice | DNS seeder; upstream builds against crates.io `zebra-network 17.0.0` / `zebra-chain 16.1.0`, the versions in our `zebra/`. Tree hash at import verified identical to the tag |
| ZcashFoundation/nheqminer | branch `zebra-mining` head (the repo has **no releases or tags**; pushed 2026-11-09, "mine any Equihash parameters") | d570393367cb5e18f02a1d2351d7a9f83baf8bc2 | `infra/nheqminer` | **Mixed; checked per component.** MIT: root `LICENSE_MIT` (John Tromp: `cpu_tromp`, `cuda_tromp`), NiceHash nheqminer (GitHub: MIT), `nheqminer/COPYING` (Zcash/Bitcoin Core code), `nheqminer/json` (json_spirit), `cpu_generic` (ZF, MIT headers), xenoncat's solver (upstream repo xenoncat/equihash-xenon: MIT). CC0: `blake2/`. **GPL-3.0: `cuda_djezo/` (`cuda_djezo/LICENSE`, © NiceHash)**: a binary built with `USE_CUDA_DJEZO` is GPL-3.0 as a whole, so whoever receives that binary must be offered its source (owner's decision 2026-12-03: the miner's source is published in a public repo before any GPU binary goes to testers; `docs/tcash/mining.md`) | **Imported squashed, as one commit without upstream history, and without upstream's `3rdparty/` directory** (owner's decision 2026-12-03). Why: it is not consensus code, and the history and that directory are ~390 MB of Windows-only material (prebuilt Boost 1.62 `.lib` files for Visual Studio, 276 MB, and a bundled copy of the Boost headers, 112 MB) that only the `.vcxproj` files reference; the CMake (Linux) build uses system Boost. Everything else is byte-identical: the imported tree is upstream's root tree minus the `3rdparty` entry (upstream `3rdparty` tree `7dc76ab2173efa61b4a9275ddb1711711311f22b`; check with `git ls-tree d570393 \| grep -v 3rdparty \| git mktree` = `11c98da37ad6c0e2ab4bbf44c8fb3d3a6fdedfdb` = `git rev-parse <import commit>:infra/nheqminer`). A Windows build would need Boost installed separately. Bundled `fasm`/`FASM.EXE` and the unused `silentarmy_gpu0.bin` were imported, then removed by FA-18 (CHANGES): no build step needs them (fasm comes from the system), so the tree now also differs from upstream by those three files (SHA-256 of the removed upstream files: `cpu_xenoncat/asm_linux/fasm` `54009814f5f322bfc39f9aa048cb01b8ad1ce1a685ba78a25031b192e5da52c6`, `cpu_xenoncat/asm/FASM.EXE` `453cc9bed15af8950f791aa0e5b12b84a3ceed758b39d133d14319aa3c465d5c`, `nheqminer/silentarmy_gpu0.bin` `4fb7601711aca2d343eb0ca89f809ac8fb4d7fa713d816e6e946bd4ac1bd5f97`). `.gitmodules` names `equihash-xenon` but the tree has no submodule entry |
| ZcashFoundation/s-nomp | branch `zebra-mining` head (no releases or tags for this branch; pushed 2026-11-15, Zallet payouts and NU6.3 long-poll) | 33e8f547a21ab1f7eddee03ea5bcf0cab0c34eeb | `infra/s-nomp` | **GPL-2.0, checked 2026-12-03.** The repository's `LICENSE` file is the GPL-2.0 text and GitHub reports GPL-2.0; its README ("Released under the MIT License. See LICENSE file.") and `package.json` (`"license": "MIT"`) disagree, and they point at that same LICENSE file. We follow the LICENSE file and the stricter reading: GPL-2.0 lets us modify and publish, and obliges us to publish the source of whatever we distribute (P16 publishes it anyway). Kept apart from GPL-incompatible code: the pool is a separate program that talks to zebrad over JSON-RPC | The reference TCASH pool (testnet-blocker plan §1.3). Full history (1,004 commits, ~2 MB). Tree hash at import verified identical to the commit. Dependencies: `stratum-pool` (below, replacing upstream's git URL to a personal fork), and npm packages (`bignum`, `redis`, `express`, … all MIT or similar per npm metadata) |
| upbqdn/node-stratum-pool (fork of ZcashFoundation/node-stratum-pool) | the exact commit s-nomp `zebra-mining` pins in its `package.json` (branch `zebra-mining`, 2026-11-04, "fix: preserve mining work across idle rebroadcasts") | 1f0726f5c3e3b0652a6e0ca0f9abb127c4828dcd | `infra/node-stratum-pool` | **GPL-2.0** (`LICENSE`, `package.json`, README and GitHub agree) | Stratum (ZIP 301) server and share validation for s-nomp. Full history (557 commits). Tree hash at import verified identical to the commit. It is 10 commits ahead of / 6 behind `ZcashFoundation/node-stratum-pool` `zebra-mining`, and those 10 are what s-nomp needs (Zebra daemon coinbase, NU6.3 commitments, long poll, `verushash` removed). Dependencies: `equihashverify` (below), `bignum`, `base58-native`, `async` (MIT) |
| upbqdn/equihashverify (fork of s-nomp/equihashverify) | branch `master` head, the dependency of the pinned node-stratum-pool (2024-08-29) | bdd4a788924f2c51799664a09c54c0af2ac4ea10 | `infra/equihashverify` | **MIT** (`LICENSE`: Joshua Yabut, the Zcash developers, the Bitcoin Core developers, Zen Blockchain Foundation; `package.json` and GitHub agree). Links libsodium (ISC) | Native Node.js addon: zcashd's Equihash verifier (C++). Full history (54 commits). Tree hash at import verified identical to the commit |

## Post-quantum crypto dependencies (Phase PQ, PQ-D1)

Recorded 2026-12-03. Pinned with `=` in `librustzcash/Cargo.toml` `[workspace.dependencies]`. **Unaudited** (the
RustCrypto README says so); in TCASH's audit scope (PLAN-PQ §7, R2). Any version change needs the ACVP tests in
`librustzcash/zcash_transparent/tests/slh_dsa_acvp.rs` to pass and a review of the upstream diff.

| Crate | Version | crates.io checksum (SHA-256) | Reason |
|---|---|---|---|
| `slh-dsa` (RustCrypto) | 0.2.0-rc.5 | `371c02fe34044d8866ddf7cb0e8204a87ef31a39f0408bed41c4253ea9dd61ed` | SLH-DSA-SHA2-128s (FIPS 205) for PQ3 (decisions Q9a, Q15a). Chosen over 0.1.0 (2024-08-18) because 0.1.0 depends on pre-release `hybrid-array 0.2.0-rc` and `signature 2.3.0-pre` and on `rand_core 0.6`, while this workspace uses `rand_core 0.10`; 0.2.0-rc.5 (2026-04-28) is the latest release and supports FIPS 205 context strings. It is a release candidate: see the open question in the PQ3 report. KeyGen/sign "internal" functions used for KATs (and later for seed-derived keys) are `#[doc(hidden)]` upstream, so their API may change between versions |
| transitive, new to the lock | `const-oid` 0.10.3, `der` 0.8.3, `keccak` 0.2.2, `pkcs8` 0.11.0, `sha3` 0.11.0, `signature` 3.0.0, `spki` 0.8.1, `zerocopy` 0.8.66, `zerocopy-derive` 0.8.66 | see `librustzcash/Cargo.lock` | pulled in by `slh-dsa` (its default `alloc` feature needs `pkcs8/alloc`) |
| transitive, already in the lock | `sha2` 0.11.0, `digest` 0.11.3, `hmac` 0.13.0, `hybrid-array` 0.4.10, `rand_core` 0.10.1 | | shared with existing dependencies |
| transitive, bumped | `typenum` 1.17.0 → 1.20.1 | | `slh-dsa` requires `typenum ^1.20`; type-level arithmetic only, used by every RustCrypto crate in the workspace |

PQ-L5 (2026-12-03) made `slh-dsa` a normal dependency of `zcash_transparent` (signing and verification in
`zcash_transparent::pq`), so it is now also in `zebra/Cargo.lock` (adding `slh-dsa`, `sha3`, `keccak`; Zebra already
locks the other dependencies, `typenum` at 1.20.0).

Known-answer vectors: NIST ACVP-Server (`usnistgov/ACVP-Server`) commit `c719d09ba78c58c8a2083f0967c23fafb2e088bc`
(2026-12-01), `gen-val/json-files/SLH-DSA-{keyGen,sigGen,sigVer}-FIPS205/internalProjection.json`, every
SLH-DSA-SHA2-128s case except the HashSLH-DSA (pre-hash) groups, extracted unchanged into
`librustzcash/zcash_transparent/tests/data/slh-dsa-sha2-128s-acvp.json`.

PQ3-interface vectors (audit FA-19, 2026-12-03): `pq3_interface_vectors` in the same test file covers the exact
interface consensus uses (pure SLH-DSA, empty context, 32-byte message) with ACVP keys, checks each signature against
FIPS 205 Algorithm 22 built from the ACVP-validated internal functions, pins the signature digests, and has wrong-key,
wrong-message and wrong-context negatives. These are regression vectors from this crate, not independent ones.

**Before TCASH Mainnet (consensus-critical; audit FA-19):**
1. **Freeze the exact `slh-dsa` version** used at Mainnet genesis. After Mainnet, any version change is a consensus
   change: an accept/reject difference between versions forks the chain. Q-PQ3-9 (a) plans 0.2.0 final; the swap must
   happen before Mainnet, with the ACVP and PQ3-interface tests re-run and the upstream diff reviewed.
2. **Differential testing against an independent FIPS 205 implementation** (for example the NIST reference code or
   another audited library): random and edge-case keys, messages and malformed signatures, comparing accept/reject on
   the PQ3 interface. Four positive ACVP verification vectors can't show that two implementations agree.
3. The constant-time check and `cargo vet` items of PQ-D1.
