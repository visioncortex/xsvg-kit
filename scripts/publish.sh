#!/usr/bin/env bash
#
# publish.sh: release xsvg-kit in two parts:
#
#   1. rust     cargo-publish every publishable workspace crate, in dependency order
#   2. release  build the two WebAssembly modules and attach them, with their
#               JavaScript bindings, to a GitHub release (via gh)
#
# Which Rust crates ship is read from the Cargo manifests themselves: a crate with
# `publish = false` is skipped, and the rest go to crates.io in dependency order,
# so a crate added to the workspace is released without touching this script.
# Today that is every crate but the two -wasm crates, which ship as built
# modules on the GitHub release instead (see their manifests).
#
# Both phases are the release.
#
# Usage:
#   scripts/publish.sh                 # both phases
#   scripts/publish.sh --rust
#   scripts/publish.sh --release
#   scripts/publish.sh --tag v0.3.0    # override the GitHub release tag
#   scripts/publish.sh --dry-run       # print every command, run nothing
#
# Flags: --rust  --release              (pick any subset; default = both)
#        --tag <tag>                    GitHub release tag (default: v<crate version>)
#        --dry-run                      show the plan without executing
#        --allow-dirty                  pass --allow-dirty to cargo publish
#        -h | --help

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [[ -t 1 ]]; then
  BOLD=$'\033[1m'; DIM=$'\033[2m'; RED=$'\033[31m'; GRN=$'\033[32m'; YEL=$'\033[33m'; BLU=$'\033[34m'; RST=$'\033[0m'
else
  BOLD=''; DIM=''; RED=''; GRN=''; YEL=''; BLU=''; RST=''
fi
step() { printf '\n%s▶ %s%s\n' "$BOLD$BLU" "$*" "$RST"; }
info() { printf '%s  %s%s\n' "$DIM" "$*" "$RST"; }
ok()   { printf '%s✓ %s%s\n' "$GRN" "$*" "$RST"; }
warn() { printf '%s! %s%s\n' "$YEL" "$*" "$RST" >&2; }
die()  { printf '%s✗ %s%s\n' "$RED" "$*" "$RST" >&2; exit 1; }

DRY_RUN=0
run() {
  printf '%s$ %s%s\n' "$DIM" "$*" "$RST"
  if (( ! DRY_RUN )); then "$@"; fi
}

DO_RUST=0; DO_RELEASE=0; ANY=0
TAG=""; ALLOW_DIRTY=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --rust)        DO_RUST=1; ANY=1 ;;
    --release)     DO_RELEASE=1; ANY=1 ;;
    --all)         DO_RUST=1; DO_RELEASE=1; ANY=1 ;;
    --tag)         TAG="${2:-}"; [[ -n "$TAG" ]] || die "--tag needs a value"; shift ;;
    --tag=*)       TAG="${1#*=}" ;;
    --dry-run)     DRY_RUN=1 ;;
    --allow-dirty) ALLOW_DIRTY=1 ;;
    -h|--help)     sed -n '3,30p' "$0" | sed 's/^#\{0,1\} \{0,1\}//'; exit 0 ;;
    *)             die "unknown argument: $1 (try --help)" ;;
  esac
  shift
done
if (( ! ANY )); then DO_RUST=1; DO_RELEASE=1; fi

need() { command -v "$1" >/dev/null 2>&1 || die "missing required tool: $1"; }
need node; need cargo
(( DO_RELEASE )) && { need wasm-pack; need gh; need tar; }

VERSION="$(cargo metadata --no-deps --format-version 1 | node -e '
  const m = JSON.parse(require("fs").readFileSync(0, "utf8"));
  const vs = [...new Set(m.packages.filter(p => p.name !== "xsvg-kit-fuzz").map(p => p.version))];
  if (vs.length !== 1) { console.error("crates disagree on the version: " + vs.join(", ")); process.exit(1); }
  console.log(vs[0]);
')" || die "every crate must share one version (scripts/bump.mjs)"
: "${TAG:=v${VERSION}}"

printf '%srelease plan%s  version=%s  rust=%d  release=%d  tag=%s  dry-run=%d\n' \
  "$BOLD" "$RST" "$VERSION" "$DO_RUST" "$DO_RELEASE" "$TAG" "$DRY_RUN"

# ════════════════════════════════════════════════════════════════════════════════
# 1. RUST: publish the publishable workspace crates to crates.io, in dependency order
# ════════════════════════════════════════════════════════════════════════════════
publish_rust() {
  step "Rust: cargo publish"
  run node scripts/sync-readme.mjs

  local crates
  crates="$(cargo metadata --no-deps --format-version 1 | node -e '
    const m = JSON.parse(require("fs").readFileSync(0, "utf8"));
    const members = new Set(m.packages.map(p => p.name));
    const byName  = Object.fromEntries(m.packages.map(p => [p.name, p]));
    // publish === [] means publish = false
    const publishable = p => !(Array.isArray(p.publish) && p.publish.length === 0);
    const order = [], seen = new Set();
    const visit = name => {
      if (seen.has(name)) return; seen.add(name);
      const p = byName[name]; if (!p) return;
      for (const d of p.dependencies)
        if (d.kind !== "dev" && members.has(d.name)) visit(d.name);   // deps first
      order.push(p);
    };
    m.packages.map(p => p.name).sort().forEach(visit);
    for (const p of order) if (publishable(p)) console.log(p.name);
  ')"

  [[ -n "$crates" ]] || { warn "no publishable crates; skipping crates.io"; return; }
  info "publishable, in order: $(echo "$crates" | tr '\n' ' ')"
  local dirty_flag=(); (( ALLOW_DIRTY )) && dirty_flag=(--allow-dirty)

  while IFS= read -r crate; do
    [[ -n "$crate" ]] || continue
    step "cargo publish -p $crate"
    # a rerun after an interrupted release skips what is already up
    if curl -sf -H "User-Agent: xsvg-kit-publish" "https://crates.io/api/v1/crates/$crate/$VERSION" >/dev/null; then
      ok "$crate $VERSION is already on crates.io"
      continue
    fi
    if (( DRY_RUN )); then run cargo publish -p "$crate" ${dirty_flag[@]+"${dirty_flag[@]}"}; continue; fi
    # crates.io limits how many new crates an account creates in a burst
    # (then about one per ten minutes): on a 429, wait and try again
    local attempt log done=0
    for attempt in $(seq 1 20); do
      log="$(mktemp)"
      printf '%s$ cargo publish -p %s%s\n' "$DIM" "$crate" "$RST"
      if cargo publish -p "$crate" ${dirty_flag[@]+"${dirty_flag[@]}"} 2>&1 | tee "$log"; [[ ${PIPESTATUS[0]} -eq 0 ]]; then
        rm -f "$log"; done=1; break
      fi
      if grep -q "429" "$log"; then
        rm -f "$log"
        warn "crates.io rate limit; trying $crate again in 2 minutes (attempt $attempt of 20)"
        sleep 120
        continue
      fi
      rm -f "$log"; die "cargo publish -p $crate failed"
    done
    (( done )) || die "crates.io still rate-limits $crate; rerun scripts/publish.sh later"
    # crates.io needs a moment to index a new version before a dependent can build
    info "waiting for the index to settle…"; sleep 15
  done <<< "$crates"

  ok "Rust crates published"
}

# ════════════════════════════════════════════════════════════════════════════════
# 2. RELEASE: build the WebAssembly modules and attach them to a GitHub release
# ════════════════════════════════════════════════════════════════════════════════
publish_release() {
  step "GitHub release: WebAssembly modules ($TAG)"

  local stage="target/release-assets"
  run rm -rf "$stage"
  run mkdir -p "$stage"

  # release builds of both modules, web target (an ES module with its .wasm)
  run wasm-pack build crates/xsvg-kit-wasm --release --target web --out-dir "$ROOT/$stage/xsvg-kit-wasm"
  run wasm-pack build crates/xsvg-pathops-wasm --release --target web --out-dir "$ROOT/$stage/xsvg-pathops-wasm"

  local assets=(
    "$stage/xsvg-kit-wasm-$TAG.tar.gz"
    "$stage/xsvg-pathops-wasm-$TAG.tar.gz"
    "$stage/SHA256SUMS.txt"
  )
  if (( ! DRY_RUN )); then
    for m in xsvg-kit-wasm xsvg-pathops-wasm; do
      rm -f "$stage/$m/.gitignore" "$stage/$m/package.json" "$stage/$m/README.md"
      tar -czf "$stage/$m-$TAG.tar.gz" -C "$stage" "$m"
    done
    ( cd "$stage" && shasum -a 256 ./*.tar.gz | sed 's# \./# #' > SHA256SUMS.txt )
  fi

  # notes: this version's CHANGELOG entry, then what the attachments are
  local notes="$stage/NOTES.md"
  if (( ! DRY_RUN )); then
    TAG="$TAG" node -e '
      const fs = require("fs");
      const v = process.env.TAG.replace(/^v/, "");
      const lines = fs.readFileSync("CHANGELOG.md", "utf8").split("\n");
      const from = lines.findIndex(l => l.startsWith(`## [${v}]`));
      const to = lines.findIndex((l, i) => i > from && l.startsWith("## ["));
      const body = from < 0 ? "" : lines.slice(from + 1, to < 0 ? lines.length : to).join("\n").trim();
      if (!body) console.error(`  ! no CHANGELOG entry for ${v}; notes will be the asset note alone`);
      fs.writeFileSync(process.argv[1], (body ? body + "\n\n---\n\n" : "") +
        "**Attached modules**: `xsvg-kit-wasm` is the document engine for JavaScript hosts " +
        "(an ES module, its `.wasm` and TypeScript declarations); `xsvg-pathops-wasm` is the " +
        "boolean path engine, meant to run in a Worker. `SHA256SUMS.txt` lists their checksums. " +
        "The Rust crates are on crates.io.\n");
    ' "$notes"
  fi

  if (( DRY_RUN )); then
    info "would ensure release $TAG exists with notes from the CHANGELOG, then upload:"
    printf '    %s\n' "${assets[@]}"
  elif gh release view "$TAG" >/dev/null 2>&1; then
    info "release $TAG exists; refreshing notes and assets"
    run gh release edit "$TAG" --notes-file "$notes"
    run gh release upload "$TAG" "${assets[@]}" --clobber
  else
    info "creating release $TAG"
    run gh release create "$TAG" "${assets[@]}" --title "xsvg-kit $TAG" --notes-file "$notes"
  fi

  ok "GitHub release $TAG updated"
}

(( DO_RUST ))    && publish_rust
(( DO_RELEASE )) && publish_release

step "done"
if (( DRY_RUN )); then
  ok "publish complete (dry-run: nothing was published)"
else
  ok "publish complete: crates.io and the GitHub release are live"
fi
