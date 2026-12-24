# Testing & Fuzzing

**Status: normative** for what CI must enforce. Fuzz targets live in-repo and run
nightly, time-boxed.

## 1. Layer map

| Layer | Technique | Where |
|---|---|---|
| op codec, snapshot codec, batch codec | cargo-fuzz (decode) | `fuzz/` targets in `xsvg-edit` / `xsvg-store` |
| apply/invert/replay/linearization | proptest + cargo-fuzz (streams) | `xsvg-edit`, `xsvg-history` |
| store: segment/baseline/refs/archive codecs | cargo-fuzz (decode, untrusted input) | `xsvg-store-log` |
| store: union, compaction, crash recovery | proptest + fault injection + suite | `xsvg-store-log` |
| DOM parse/serialize | corpus + proptest | `xsvg-dom` |
| compile parity | corpus vs `xsvg-core` (test-doubles seams) | `xsvg-dom` dev-deps |
| incremental deltas | seeded mutation fuzz + byte-identity verify | `xsvg-render` |
| host reconcile | vitest + linkedom + nodejs wasm | `../Stylus/frontend/host` |
| host in a real engine: layout, scene index, commands | vitest browser mode, headless Edge | `../Stylus/frontend/host/headless` |

## 2. Fuzz targets (cargo-fuzz, nightly CI job, time-boxed; corpora committed)

1. **`op_decode`**: arbitrary bytes into the op codec. Never panics; returns a
   typed error or a value that re-encodes canonically.
2. **`snapshot_decode`**, **`batch_decode`**: same contract, other two codecs.
3. **`op_stream_apply`**: op streams against total-apply: valid, mutated, or
   adversarial (dangling anchors, deleted parents, cycles, duplicate inserts).
   Apply never panics; replay is deterministic. The oracle (`xsvg_edit::oracle`,
   an independent re-implementation of the [Format.md](Format.md) §9.2 table)
   checks every op:
   - the outcome predicted from pre-state reads matches `apply`'s reported
     outcome;
   - per-rule postconditions:
     - no-ops leave state bit-identical;
     - inserts and moves land at their anchor (or fallback anchor), subtree
       intact;
     - removes take the whole remaining subtree;
     - attr edits preserve order and positions per Dom.md §1.2;
     - splices match the re-derived clamping rule.

   The oracle also runs on stable CI via proptest over adversarial and valid
   streams. Valid streams must never degrade.
4. **`linearization_convergence`**: one commit set in many shuffled arrival
   orders yields an identical structural hash after canonical replay.
5. **`segment_decode`**, **`baseline_decode`**, **`refs_decode`**: arbitrary bytes
   through the store's file codecs ([Store.md](Store.md) §4.2, §6.1, §7.3). Typed
   errors, no panic or UB; a decoded value re-encodes canonically (the name's
   hash must reproduce).
6. **`archive_ingest`**: arbitrary bytes as a packed `.xsvgproj`
   ([Store.md](Store.md) §2.1): tar header parsing, hostile entry names
   (traversal, absolute paths, symlinks: all MUST be ignored, never
   materialized), size lies, truncated trailers, entry-name/content-hash
   mismatch.
7. **`store_ingest`**: an arbitrary *directory* of grammar-matching and
   non-matching files, valid, corrupt and truncated pieces, and torn
   `pending.log` tails. Load never panics, quarantines what it cannot decode, and
   salvages the union of the rest ([Store.md](Store.md) §11).
8. **`lifecycle`**: arbitrary interleavings of edit / undo / redo / branch /
   checkout / publish (± baseline) / reopen against one store, then recovery of
   EVERY published commit with its SHA-1 pin verified, and `load()` materializing
   the persisted head.

Failing inputs are committed as regression seeds in `fuzz/regressions/`.

## 3. Property suites (proptest, every CI run)

- **Invert round-trip**: random tree, random valid op sequence: apply then invert
  in reverse is structurally equal to the original.
- **Failed-txn atomicity**: a transaction closure failing at a random step leaves
  the document bit-identical.
- **Replay determinism**: random op logs replay from empty to the same structural
  hash, repeatedly, equal to the incrementally maintained document.
- **Snapshot equivalence**: snapshot plus replay equals full replay at every
  commit of a random DAG.
- **Undo/redo/fork**: random interleavings of edit/undo/redo never lose a commit;
  edit-after-undo preserves the old tip under a ref.
- **Checkout fidelity**: every travel verifies against the commit's recorded SHA-1
  state hash (Format.md §4.1).
  - The pin is re-asserted for every recorded commit.
  - A tamper test: forged history *fails*.
  - Store suite: a mid-undo detached head resumes, and every commit of every
    branch is reproduced from the file.
  - A golden-digest test pins the canonical hash encoding.
- **Anchor semantics**: document-order stability under arbitrary interleaving;
  build-time cycle rejection; id-attr index parity with v1 `resolve_ref`
  (first-in-document-order, including under moves).
- **Restack replication**: the kit's order computation equals `compile_impl` output
  order on layered documents.

## 4. Corpus parity (every CI run)

For every `fixtures/dataset/*.xsvg` (52 files, the xsvg-core 0.3.2 dataset):

1. model round-trip: `parse(serialize(parse(f))) ≡ parse(f)` (content hash, id-free);
2. **compile parity**: keyed compiles (keys by document order, sourcemap on) of
   original vs serialized text are **byte-equal**, using the upstream
   `test-doubles` seams (`Mono`, `BoxShaper`, …);
3. fragment-span parity: every reported top-level span fragment-compiles to a
   byte-verbatim slice of the full compile (in document order for non-restacked
   docs; placement-free for `x:layer`/`x:order` docs, per Incremental.md §4).

**`xml_import`** fuzz target: arbitrary text through import never panics, and
whatever imports serializes and reimports to the identical content model.

## 5. Store suite

Every store test runs against real files on disk (tempdirs).

### 5.1 Durability & fidelity

- Open/save/reopen round-trips in both representations ([Store.md](Store.md) §2),
  exploded directory and packed `.xsvgproj`; `pack`/`explode` round-trips preserve
  the piece set.
- One batch = one CRC-framed, fsynced `pending.log` frame.
- Ack watermark correctness.
- Publish (pending → segment) truncates the log to the unpublished suffix.
- **Kill -9**: a child appends through the store, then SIGABRTs mid-session (no
  Drop, no flush). The parent recovers and SHA-1-verifies every acked commit.
- **Torn-tail recovery**: a frame truncated at every byte offset, and a corrupted
  CRC at each frame, recover to the last good frame, never to a wrong state.
- **Crash-image recovery**: the store directory, copied while the writer holds it,
  replays to the identical content hash.
- **Single-writer discipline**: a second opener observes published segments
  consistently, and MUST NOT read a foreign `cache/` ([Store.md](Store.md) §7.1).
- Codec/epoch refusal gates (`FutureCodec`/`FutureEpoch`).
- Frontier coverage queries ([Store.md](Store.md) §5).

**Assets** ([Assets.md](Assets.md) §2):

- A packed document carries its `assets/*` entries through explode and in-place
  open.
- `import_archive` unions assets idempotently.
- An entry whose name lies about its content is stored under its true hash and
  reported.
- Liveness spans pending, published and compacted history (a compacted-away
  mention becomes a candidate).

**Bundles** ([Islands.md](Islands.md) §6, `tests/bundle.rs`):

- An island is a document with its own history, tree and cache.
- A bundle packs and explodes losslessly; assets sit at bundle root and island
  refs seeds travel.
- A packed bundle edits every member in place through one shared archive; an
  island publish leaves the root's entries byte-identical.
- A single-document reader writing through a bundle leaves its islands intact.
- A mailed bundle unions member by member, creating islands it has never seen.
- Reachability is transitive, survives deletion of the last link, and reports
  missing islands.

**Islands in the render layer** ([Islands.md](Islands.md) §7,
`xsvg-render/tests/delta.rs`):

- A leaf island bakes through a middle island via the resolver.
- Changing the leaf and reporting it re-emits only the referring fragment.
- An unknown island is a no-op.
- Without a resolver the link degrades with upstream's marker, and the attempt is
  recorded for late arrival.
- A top-level drawing is a keyed fragment with nothing keyed inside.

### 5.2 Model properties (proptest)

The obligations of [Store.md](Store.md) §8, over generated piece sets:

- **Load order-independence**: any enumeration order of the same pieces yields
  identical state. **Idempotence**: `load(S ∪ S) == load(S)`.
- **Union commutativity**: `load(A ∪ B) == load(B ∪ A)`, including across
  representations (a directory + an archive of the same document).
- **Compaction equivalence**: `load(compact(S)) == load(S)`.
- **Concurrent-compaction convergence**: two copies compacting to incomparable
  frontiers, plus re-emission ([Store.md](Store.md) §6.3 rule 3), reach the state
  of the uncompacted union; no commit held by a live copy is lost.
- **Resurrection-safety**: re-adding a covered segment changes nothing.
- **Site identity**: duplicated-cache and random-collision detection both force a
  re-roll; re-minted unpublished commits keep intra-batch id references
  consistent ([Store.md](Store.md) §3.2).
- **Crash-at-any-syscall**: fault injection at every write/rename/fsync leaves a
  loadable store.
- **Representation equivalence**:
  - `explode(pack(S))` preserves the piece set;
  - a packed document edits in place and reopens;
  - a mailed copy merges back by union;
  - a packed document carries no private state (no pending log, no site claim,
    no install id; the refs seed is names only);
  - a hostile archive writes nothing outside the store;
  - a truncated document opens to what survived.
- **Data-loss hazards**:
  - a commit that cannot be published (id taken by a different published commit)
    is retained, not dropped with the log;
  - a damaged frame with whole frames behind it reports what it discarded;
  - compaction underneath unpublished work strands nothing;
  - a corrupt `refs.bin` costs names only;
  - an unreadable piece degrades the load, not refuses it.

### 5.3 Bridge

`scripts/bridge-roundtrip.mjs` edits a document in the nodejs wasm build and
exports batch bytes. The ignored `bridge` test decodes them natively, appends to
a real store, reloads, and verifies the SHA-1 and every commit's pin. Run both:
`npm run test:bridge --prefix packages/wasm`.

## 5.1 Host unit tests (vitest)

`npm test` in `../Stylus/frontend/host` covers pure logic:

- the SceneIndex rect predicates (inclusive edges, zero-area bboxes);
- the exact-marquee narrow-phase decision tree (`hitLeaves`): box/outline/fill
  ordering, stroke inflation, the probe schedule, unfilled shapes never
  fill-probed.

Layout-dependent behavior (outline sampling, `isPointInFill`, screen CTMs) is NOT
emulated; §5.2 covers it.

## 5.2 Headless browser suite (2026-11-18)

`npm run test:headless` in `../Stylus/frontend/host` runs `headless/*.browser.ts` in a
real browser engine with no surface, against the contract of
[Architecture.md](Architecture.md) §4. Vitest's browser mode drives the installed
Microsoft Edge through Playwright (no browser is downloaded);
`XSVG_BROWSER_CHANNEL=chrome` picks another. Needs the web wasm
(`npm run wasm:dev`). `headless/kit.ts` opens a document mounted with
`{ overlay: false }` and a command registry over it.

- `smoke.browser.ts`: render, no input taken (a wheel and a drag leave the camera
  alone), geometry through transforms, a geometry command and its undo, and a
  gesture preview, with `requestAnimationFrame` stubbed never to fire.
- `scene.browser.ts`: the incremental scene index against its full-rebuild oracle
  (Rendering.md §5.2.1), every node of the sample deck dragged inside an open
  transaction.

Not part of `npm test`; CI runs it as its own job.

## 6. Incremental byte-identity fuzz (from the incremental milestone on)

The `render_incremental` cargo-fuzz target generates seeded random transaction
streams (attr perturbation, reorder, insert/delete top-level,
`x:layer`/`x:order`/`x:hidden` flips, theme edits, text splices). After every
flush, debug-verify asserts the patched assembly equals the full compile byte for
byte ([Rendering.md](Rendering.md) §6). Failures dump the seed and a minimized
transaction script. Host side: linkedom reconcile asserts the DOM child sequence
equals the bookkeeping after every delta.

## 7. CI matrix

- `cargo test` workspace (native): suites §3–§5.
- `cargo llvm-cov --workspace`: line coverage tracked; in the format crates every
  semantic branch (error paths, degradation rules, refusal gates) is exercised.
- `cargo test --target wasm32-unknown-unknown` smoke via wasm-bindgen-test (handles,
  BigInt ids, event delivery).
- `wasm-pack build` web + nodejs; vitest (host reconcile, linkedom).
- Nightly: fuzz job (§2, time-boxed per target), corpus mutation fuzz (§6, larger
  budget), drift check of vendored modules against xsvg.
- Upstream extensions land with their own tests in xsvg's CI (keyed canary
  variant, `dependents_multi` == union property, fragment theme fix regression).
