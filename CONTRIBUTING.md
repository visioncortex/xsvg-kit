# Contributing to xsvg-kit

Thanks for your interest! Two things to know before opening a PR:

## License and CLA

xsvg-kit is **GPL-3.0-only** (© Seafire Software Limited). Contributions go
through a lightweight Contributor License Agreement. The CLA keeps the
project's copyright in one place, which lets Seafire accommodate users the GPL
doesn't fit. It will be linked from the PR template. Until then, open an issue
before starting significant work.

Contributions to the [xsvg](https://github.com/visioncortex/xsvg) repo (the MIT-licensed format/compiler) are
under that repo's own terms. Upstream extensions driven by kit work (e.g. the
NodeKeys seam) land there as MIT.

## Ground rules

- **Docs first**: the `docs/` set is normative. A change that alters an interface or
  format guarantee updates the doc in the same PR ([docs/Vision.md](docs/Vision.md)
  lists which doc owns which layer).
- **File format changes**: anything touching op encoding, the schema, or the
  degradation rules in [docs/Format.md](docs/Format.md) §9 needs a migration, a
  `schema_version`/epoch decision, and fuzz coverage
  ([docs/Testing.md](docs/Testing.md)).
- **Every mutation is an op**: no write path may bypass the transaction layer.
- Commit style: plain messages, no `Co-Authored-By` trailers.
