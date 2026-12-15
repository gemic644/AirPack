# Test fixtures

`rar5_stored.rar` is `test_read_format_rar5_stored.rar` from libarchive's test suite, copied
from the `rar-reader` crate's fixtures. libarchive is distributed under the 2-clause BSD
license (Copyright (c) 2003-2018 the libarchive contributors). It contains one file,
`helloworld.txt`, with the text `hello libarchive test suite!\n`.

`test.iso` is the ISO 9660 test image shipped with the `iso9660` crate (MIT OR Apache-2.0).
It contains a small tree `A/B/C/` with numbered text files.
