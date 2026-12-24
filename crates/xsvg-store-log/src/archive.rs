//! The packed representation — `.xsvgproj`, a tar of the piece set
//! (`docs/Store.md` §2.1).
//!
//! Tar, not zip, because the piece set is append-only and tar is the one
//! archive format that appends without rewriting an index. The reader is
//! deliberately narrow and **never touches the filesystem**: entries are
//! decoded into memory and matched against the name grammar, so archive-borne
//! attacks that rely on materializing paths — `../` traversal, absolute paths,
//! symlinks, device nodes — cannot express themselves here. Anything that is
//! not a plain file with a name we recognize is ignored.
//!
//! A `.xsvgproj` arrives by email from anyone. This module is the store's
//! highest-exposure input; it is fuzzed as `archive_ingest`.

use std::io::{self, Read, Seek, SeekFrom};

use serde::{Deserialize, Serialize};

use crate::error::StoreError;

const BLOCK: usize = 512;
/// A single entry larger than this is a corrupt size field, not a piece.
const MAX_ENTRY: u64 = 1 << 32;

/// First entry of a packed document, so `file(1)`-style sniffing works and a
/// reader learns the document id without decoding any piece.
pub const MANIFEST_ENTRY: &str = "xsvgdoc";
/// Optional advisory refs seed (§2.1) — adopted only when the opener has none.
pub const REFS_ENTRY: &str = "refs";
/// Optional embedded assets, for a self-contained document.
pub const ASSET_PREFIX: &str = "assets/";
/// Entry family of bundled islands (`docs/Islands.md` §6): `docs/<id>/…`
/// holds a complete piece set per linked document.
pub const DOCS_PREFIX: &str = "docs/";

pub const MANIFEST_CODEC_VERSION: u8 = 3;

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub doc: u128,
    /// `STORE_FORMAT_VERSION` of the writer.
    pub store_version: u32,
}

impl Manifest {
    pub fn encode(&self) -> Vec<u8> {
        self.encode_raster_tiles(false)
    }

    /// The container pieces remain ordinary assets. Flag projects whose
    /// raster bindings can resolve to a tile recipe rather than an image.
    pub fn encode_raster_tiles(&self, tiled: bool) -> Vec<u8> {
        let out = vec![if tiled { MANIFEST_CODEC_VERSION } else { 1 }];
        postcard::to_extend(self, out).expect("postcard encode of Manifest cannot fail")
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, StoreError> {
        let (&version, rest) = bytes
            .split_first()
            .ok_or_else(|| StoreError::Corrupt("empty manifest".into()))?;
        if version > MANIFEST_CODEC_VERSION {
            return Err(StoreError::FutureCodec {
                kind: "manifest",
                version,
            });
        }
        if version != 1 && version != MANIFEST_CODEC_VERSION {
            return Err(StoreError::Corrupt(format!(
                "unknown manifest version {version}"
            )));
        }
        postcard::from_bytes(rest).map_err(|_| StoreError::Corrupt("malformed manifest".into()))
    }
}

/// One decoded archive entry. Names are raw — callers match them against the
/// grammar and ignore the rest.
pub type Entry = (String, Vec<u8>);

// --------------------------------------------------------------------- read

/// Decode a tar archive into entries, stopping at the first structurally
/// invalid header (a torn tail is recoverable truncation, never fatal).
///
/// Entry names are returned verbatim and are **not** paths: no component is
/// ever resolved, joined, or written. Non-regular entries (directories,
/// symlinks, hardlinks, devices, fifos) are skipped, as are the PAX/GNU
/// metadata entries some writers interleave.
pub fn read_archive(bytes: &[u8]) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut at = 0usize;

    while at + BLOCK <= bytes.len() {
        let header = &bytes[at..at + BLOCK];
        if header.iter().all(|&b| b == 0) {
            break; // end-of-archive marker (or zero padding)
        }
        if !checksum_ok(header) {
            break; // not a header: stop rather than guess
        }
        let Some(size) = octal(&header[124..136]).filter(|s| *s <= MAX_ENTRY) else {
            break;
        };
        let size = size as usize;
        let data_start = at + BLOCK;
        let Some(data_end) = data_start.checked_add(size).filter(|e| *e <= bytes.len()) else {
            break; // truncated payload
        };

        let typeflag = header[156];
        // '0' and NUL are regular files; everything else (dirs, links, devices,
        // PAX 'x'/'g', GNU 'L'/'K') is not a piece and is skipped.
        if typeflag == b'0' || typeflag == 0 {
            if let Some(name) = entry_name(header) {
                out.push((name, bytes[data_start..data_end].to_vec()));
            }
        }
        at = data_end + padding(size);
    }
    out
}

// ------------------------------------------------------------ stream read

/// Historical spelling in existing .xsvgproj files.
pub const PROJECT_JOURNAL_ENTRY: &str = "stylus.json";

/// Read the requested projection of the project journal, skipping artwork
/// payloads. Hosts that write it back must retain unfamiliar fields.
pub fn read_project_journal<T: serde::de::DeserializeOwned>(
    reader: impl Read + Seek,
) -> io::Result<Option<T>> {
    let mut archive = ArchiveReader::new(reader);
    while let Some((name, _)) = archive.next_entry()? {
        if name == PROJECT_JOURNAL_ENTRY {
            let mut bytes = Vec::new();
            archive.payload().read_to_end(&mut bytes)?;
            return serde_json::from_slice(&bytes).map(Some).map_err(Into::into);
        }
    }
    Ok(None)
}

/// Walks a packed file's entries header by header from a seekable reader,
/// reading no payload it is not asked for: a listing of large documents
/// touches a few blocks per file. The rules are [`read_archive`]'s — it stops
/// at the end marker or the first invalid header and skips non-regular
/// entries — except that a truncated payload is only noticed by whoever
/// reads it (the [`ArchiveReader::payload`] reader ends early).
pub struct ArchiveReader<R> {
    inner: R,
    next: u64,
    size: u64,
}

impl<R: Read + Seek> ArchiveReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            next: 0,
            size: 0,
        }
    }

    /// The next regular entry's name and payload size, or `None` at the end
    /// of the archive (or of its intact prefix).
    pub fn next_entry(&mut self) -> io::Result<Option<(String, u64)>> {
        loop {
            self.inner.seek(SeekFrom::Start(self.next))?;
            let mut header = [0u8; BLOCK];
            match self.inner.read_exact(&mut header) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e),
            }
            if header.iter().all(|&b| b == 0) || !checksum_ok(&header) {
                return Ok(None);
            }
            let Some(size) = octal(&header[124..136]).filter(|s| *s <= MAX_ENTRY) else {
                return Ok(None);
            };
            self.next += (BLOCK + size as usize + padding(size as usize)) as u64;
            let typeflag = header[156];
            if typeflag == b'0' || typeflag == 0 {
                if let Some(name) = entry_name(&header) {
                    self.size = size;
                    return Ok(Some((name, size)));
                }
            }
        }
    }

    /// The payload of the entry [`ArchiveReader::next_entry`] just returned.
    pub fn payload(&mut self) -> io::Take<&mut R> {
        (&mut self.inner).take(self.size)
    }
}

/// USTAR splits long names across `prefix` + `name`; ours are short, but read
/// both so a foreign writer's archive still decodes.
fn entry_name(header: &[u8]) -> Option<String> {
    let name = cstr(&header[0..100])?;
    let prefix = if &header[257..262] == b"ustar" {
        cstr(&header[345..500])
    } else {
        None
    };
    let full = match prefix {
        Some(p) if !p.is_empty() => format!("{p}/{name}"),
        _ => name,
    };
    (!full.is_empty()).then_some(full)
}

fn cstr(field: &[u8]) -> Option<String> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    std::str::from_utf8(&field[..end])
        .ok()
        .map(|s| s.to_owned())
}

fn octal(field: &[u8]) -> Option<u64> {
    let s = cstr(field)?;
    let s = s.trim();
    if s.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(s, 8).ok()
}

fn checksum_ok(header: &[u8]) -> bool {
    let Some(stored) = octal(&header[148..156]) else {
        return false;
    };
    let sum: u64 = header
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            if (148..156).contains(&i) {
                b' ' as u64
            } else {
                b as u64
            }
        })
        .sum();
    sum == stored
}

fn padding(size: usize) -> usize {
    (BLOCK - size % BLOCK) % BLOCK
}

// -------------------------------------------------------------------- write

/// Encode entries as a USTAR archive. Deterministic: no timestamps, no uid/gid,
/// no uname/gname — the same piece set always produces the same bytes, which
/// keeps a packed document diffable and its own hash stable.
pub fn write_archive(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in entries {
        out.extend_from_slice(&header_for(name, data.len()));
        out.extend_from_slice(data);
        out.resize(out.len() + padding(data.len()), 0);
    }
    out.resize(out.len() + 2 * BLOCK, 0); // end-of-archive
    out
}

fn header_for(name: &str, size: usize) -> [u8; BLOCK] {
    let mut h = [0u8; BLOCK];
    let name_bytes = name.as_bytes();
    let n = name_bytes.len().min(100);
    h[..n].copy_from_slice(&name_bytes[..n]);

    write_octal(&mut h[100..108], 0o644); // mode
    write_octal(&mut h[108..116], 0); // uid
    write_octal(&mut h[116..124], 0); // gid
    write_octal(&mut h[124..136], size as u64);
    write_octal(&mut h[136..148], 0); // mtime — always 0, for determinism
    h[156] = b'0'; // regular file
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");

    // Checksum last, over a header whose checksum field reads as spaces.
    h[148..156].fill(b' ');
    let sum: u64 = h.iter().map(|&b| b as u64).sum();
    write_octal(&mut h[148..155], sum);
    h[155] = b' ';
    h
}

/// Zero-padded octal, NUL-terminated — the tar convention.
fn write_octal(field: &mut [u8], value: u64) {
    let digits = field.len() - 1;
    let s = format!("{value:0digits$o}", digits = digits);
    let bytes = s.as_bytes();
    let take = bytes.len().min(digits);
    field[..take].copy_from_slice(&bytes[bytes.len() - take..]);
    field[digits] = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<Entry> {
        vec![
            (
                MANIFEST_ENTRY.into(),
                Manifest {
                    doc: 42,
                    store_version: 1,
                }
                .encode(),
            ),
            (
                "00000001-00000000-0102030405060708.seg".into(),
                vec![1, 2, 3],
            ),
            ("base-ffffffffffffffff.seg".into(), vec![9; 700]), // spans blocks
        ]
    }

    #[test]
    fn archives_round_trip() {
        let e = entries();
        let bytes = write_archive(&e);
        assert_eq!(bytes.len() % BLOCK, 0, "tar is block-aligned");
        assert_eq!(read_archive(&bytes), e);
    }

    #[test]
    fn writing_is_deterministic() {
        assert_eq!(write_archive(&entries()), write_archive(&entries()));
    }

    #[test]
    fn the_manifest_leads_so_sniffing_works() {
        let bytes = write_archive(&entries());
        assert_eq!(&bytes[..MANIFEST_ENTRY.len()], MANIFEST_ENTRY.as_bytes());
        assert_eq!(read_archive(&bytes)[0].0, MANIFEST_ENTRY);
    }

    #[test]
    fn a_truncated_archive_yields_its_intact_prefix() {
        let bytes = write_archive(&entries());
        for cut in 0..bytes.len() {
            let got = read_archive(&bytes[..cut]);
            assert!(got.len() <= 3, "never invents entries");
            // Whatever survived must be a prefix of the original.
            assert!(
                got.iter().zip(entries().iter()).all(|(a, b)| a == b),
                "cut {cut}"
            );
        }
    }

    #[test]
    fn hostile_entry_names_are_data_not_paths() {
        // The reader hands names back verbatim; it never joins or writes them.
        // Callers match the grammar, which none of these can satisfy.
        let hostile = vec![
            ("../../etc/passwd".to_string(), b"x".to_vec()),
            ("/absolute/path".to_string(), b"x".to_vec()),
            ("cache/refs.bin".to_string(), b"x".to_vec()),
            ("..".to_string(), b"x".to_vec()),
        ];
        let got = read_archive(&write_archive(&hostile));
        assert_eq!(got.len(), 4, "decoded as names");
        for (name, _) in &got {
            assert!(
                crate::name::PieceName::parse(name).is_none(),
                "{name} must never be mistaken for a piece"
            );
        }
    }

    #[test]
    fn non_regular_entries_are_skipped() {
        let mut bytes = write_archive(&[("evil".into(), b"x".to_vec())]);
        bytes[156] = b'2'; // symlink typeflag
        let sum: u64 = bytes[..BLOCK]
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                if (148..156).contains(&i) {
                    b' ' as u64
                } else {
                    b as u64
                }
            })
            .sum();
        write_octal(&mut bytes[148..155], sum);
        bytes[155] = b' ';
        assert!(
            read_archive(&bytes).is_empty(),
            "a symlink entry is not a piece"
        );
    }

    #[test]
    fn junk_never_panics() {
        let mut seed = 0xdead_beef_1234_5678u64;
        for len in [0usize, 1, 7, BLOCK - 1, BLOCK, BLOCK + 3, 2 * BLOCK] {
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    (seed >> 33) as u8
                })
                .collect();
            let _ = read_archive(&bytes);
        }
        let _ = read_archive(&[0xff; BLOCK]);
        let _ = read_archive(&[0x00; BLOCK]);
    }

    #[test]
    fn a_lying_size_field_cannot_over_read() {
        let mut bytes = write_archive(&[("x".into(), b"data".to_vec())]);
        write_octal(&mut bytes[124..136], u64::MAX / 2);
        let sum: u64 = bytes[..BLOCK]
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                if (148..156).contains(&i) {
                    b' ' as u64
                } else {
                    b as u64
                }
            })
            .sum();
        write_octal(&mut bytes[148..155], sum);
        bytes[155] = b' ';
        assert!(
            read_archive(&bytes).is_empty(),
            "an impossible size stops the read"
        );
    }

    #[test]
    fn the_stream_reader_agrees_with_the_whole_archive_reader() {
        let e = entries();
        let bytes = write_archive(&e);
        let mut reader = ArchiveReader::new(io::Cursor::new(&bytes));
        let mut seen = Vec::new();
        while let Some((name, size)) = reader.next_entry().unwrap() {
            let mut data = Vec::new();
            reader.payload().read_to_end(&mut data).unwrap();
            assert_eq!(data.len() as u64, size);
            seen.push((name, data));
        }
        assert_eq!(seen, e);
    }

    #[test]
    fn the_stream_reader_skips_payloads_it_is_not_asked_for() {
        let bytes = write_archive(&entries());
        let mut reader = ArchiveReader::new(io::Cursor::new(&bytes));
        let names: Vec<_> = std::iter::from_fn(|| reader.next_entry().unwrap())
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names.len(), 3);
        assert_eq!(names[2], "base-ffffffffffffffff.seg");
    }

    #[test]
    fn the_stream_reader_stops_at_truncation_and_junk() {
        let bytes = write_archive(&entries());
        let mut reader = ArchiveReader::new(io::Cursor::new(&bytes[..BLOCK + 10]));
        assert_eq!(reader.next_entry().unwrap().unwrap().0, MANIFEST_ENTRY);
        assert!(reader.next_entry().unwrap().is_none());
        for junk in [vec![], vec![0xff; BLOCK], vec![0x00; 3 * BLOCK]] {
            assert!(ArchiveReader::new(io::Cursor::new(junk))
                .next_entry()
                .unwrap()
                .is_none());
        }
    }
}
