# Third-party notices

AirPack is distributed under MIT OR Apache-2.0. It links the following crates; their licences
apply to their own code.

| Component | Licence | Use |
|---|---|---|
| cpui, cpui-render, cpui-icons | Apache-2.0 | Desktop interface and icons |
| zip | MIT | ZIP read/write |
| sevenz-rust2 | Apache-2.0 | 7z read/write |
| lzma-rust2 (through sevenz-rust2 and zip) | Apache-2.0 | LZMA/LZMA2 |
| tar | MIT OR Apache-2.0 | tar containers |
| flate2 (miniz_oxide / zlib-rs) | MIT OR Apache-2.0 | gzip/deflate |
| bzip2 (libbz2-rs-sys) | MIT OR Apache-2.0 | bzip2 |
| liblzma, liblzma-sys (bundled xz) | MIT OR Apache-2.0; xz is 0BSD | xz |
| zstd, zstd-sys (bundled zstd) | MIT OR Apache-2.0; zstd is BSD-3-Clause | zstd |
| rar-reader | BSD-2-Clause | RAR read-only |
| cab (and lzxd) | MIT; lzxd MIT | Windows cabinet read-only |
| sha2, crc32fast, thiserror | MIT OR Apache-2.0 | Hashing and errors |
| serde, serde_json | MIT OR Apache-2.0 | Update manifest |
| minisign, minisign-verify, base64 | MIT; MIT; MIT OR Apache-2.0 | Update signing and verification |
| windows-sys | MIT OR Apache-2.0 | Windows file replacement, registry integration and folder picker |
| windows, windows-core | MIT OR Apache-2.0 | Classic context-menu Shell extension |
| embed-resource | MIT | Embedding the application icon in the Windows executable (build time) |

## Test fixtures

`crates/airpack-core/tests/fixtures/rar5_stored.rar` is libarchive's
`test_read_format_rar5_stored.rar` (via the rar-reader crate), under libarchive's 2-clause BSD
licence. `hello-v4.rpm`, `hello-v6.rpm` and `hello-v6-raw.rpm` were generated for the tests with
rpm 6.0.1. See `crates/airpack-core/tests/fixtures/NOTICE.md`.

## Design references

The visual language was informed by Arke (AGPL-3.0-only), but no Arke code, theme file or icon
was copied. AirPack's palette, spacing, icons and implementation are original; see
`crates/airpack-app/src/theme.rs`.
