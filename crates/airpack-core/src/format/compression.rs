//! Compression wrappers shared by stream sniffing and compressed payloads.

use std::io::{self, BufRead, BufReader, Read};

use crate::model::FormatId;

/// A compression algorithm used by a compressed archive or payload stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Compression {
    /// gzip.
    Gzip,
    /// bzip2.
    Bzip2,
    /// xz.
    Xz,
    /// zstd.
    Zstd,
    /// The legacy standalone LZMA stream used by old RPM payloads.
    Lzma,
}

impl Compression {
    /// The compression a single-stream or compressed-archive format uses, if any.
    pub(super) fn of_format(format: FormatId) -> Option<Self> {
        match format {
            FormatId::Gz | FormatId::TarGz | FormatId::CpioGz => Some(Self::Gzip),
            FormatId::Bz2 | FormatId::TarBz2 | FormatId::CpioBz2 => Some(Self::Bzip2),
            FormatId::Xz | FormatId::TarXz | FormatId::CpioXz => Some(Self::Xz),
            FormatId::Zstd | FormatId::TarZstd | FormatId::CpioZstd => Some(Self::Zstd),
            _ => None,
        }
    }

    /// Recognizes the compressor name stored in an RPM payload header.
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "gzip" | "gz" => Some(Self::Gzip),
            "bzip2" | "bz2" => Some(Self::Bzip2),
            "xz" => Some(Self::Xz),
            "zstd" | "zst" => Some(Self::Zstd),
            "lzma" => Some(Self::Lzma),
            _ => None,
        }
    }

    /// Recognizes a compressed stream from its first bytes.
    pub(super) fn from_magic(head: &[u8]) -> Option<Self> {
        if head.starts_with(&[0x1f, 0x8b, 0x08]) {
            Some(Self::Gzip)
        } else if head.starts_with(b"BZh") && head.get(3).is_some_and(|b| (b'1'..=b'9').contains(b))
        {
            Some(Self::Bzip2)
        } else if head.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0x00]) {
            Some(Self::Xz)
        } else if head.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
            Some(Self::Zstd)
        } else if head.len() >= 4
            && (0x50..=0x5f).contains(&head[0])
            && head[1] == 0x2a
            && head[2] == 0x4d
            && head[3] == 0x18
        {
            // Zstandard skippable frames share the prefix with real frames.
            Some(Self::Zstd)
        } else if head.len() >= 3 && head[0] == 0x5d && head[1] == 0 && head[2] == 0 {
            Some(Self::Lzma)
        } else {
            None
        }
    }

    /// Wraps `reader` in a decoder for this compression.
    ///
    /// Every decoder reads concatenated members, and gzip, bzip2 and zstd tolerate zero
    /// padding after the last member, as padded initramfs images do.
    pub(super) fn decoder<R: Read + 'static>(self, reader: R) -> io::Result<Box<dyn Read>> {
        Ok(match self {
            Self::Gzip => Box::new(GzipReader::new(reader)),
            Self::Bzip2 => Box::new(Bzip2Reader::new(reader)),
            Self::Xz => Box::new(liblzma::read::XzDecoder::new_multi_decoder(reader)),
            Self::Zstd => Box::new(ZstdReader::new(reader)?),
            Self::Lzma => {
                let stream = liblzma::stream::Stream::new_lzma_decoder(u64::MAX)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
                Box::new(liblzma::read::XzDecoder::new_stream(reader, stream))
            }
        })
    }
}

/// Consumes zero padding and reports whether any non-zero data follows.
fn skip_zero_padding<R: BufRead>(reader: &mut R) -> io::Result<bool> {
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(false);
        }
        if let Some(pos) = buf.iter().position(|&b| b != 0) {
            if pos > 0 {
                reader.consume(pos);
            }
            return Ok(true);
        }
        let len = buf.len();
        reader.consume(len);
    }
}

/// A gzip stream made of one or more members, with zero padding allowed between and after.
struct GzipReader<R> {
    inner: Option<flate2::bufread::GzDecoder<BufReader<R>>>,
}

impl<R: Read> GzipReader<R> {
    fn new(reader: R) -> Self {
        Self {
            inner: Some(flate2::bufread::GzDecoder::new(BufReader::new(reader))),
        }
    }
}

impl<R: Read> Read for GzipReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let Some(decoder) = self.inner.as_mut() else {
                return Ok(0);
            };
            let n = decoder.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            let mut reader = self.inner.take().expect("decoder present").into_inner();
            if skip_zero_padding(&mut reader)? {
                self.inner = Some(flate2::bufread::GzDecoder::new(reader));
            } else {
                return Ok(0);
            }
        }
    }
}

/// A bzip2 stream made of one or more members, with zero padding allowed after the last.
struct Bzip2Reader<R> {
    inner: Option<bzip2::bufread::BzDecoder<BufReader<R>>>,
}

impl<R: Read> Bzip2Reader<R> {
    fn new(reader: R) -> Self {
        Self {
            inner: Some(bzip2::bufread::BzDecoder::new(BufReader::new(reader))),
        }
    }
}

impl<R: Read> Read for Bzip2Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let Some(decoder) = self.inner.as_mut() else {
                return Ok(0);
            };
            let n = decoder.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            let mut reader = self.inner.take().expect("decoder present").into_inner();
            if skip_zero_padding(&mut reader)? {
                self.inner = Some(bzip2::bufread::BzDecoder::new(reader));
            } else {
                return Ok(0);
            }
        }
    }
}

/// A zstd stream made of frames, with zero padding allowed after the last frame.
struct ZstdReader<R> {
    inner: Option<zstd::stream::read::Decoder<'static, BufReader<R>>>,
}

impl<R: Read> ZstdReader<R> {
    fn new(reader: R) -> io::Result<Self> {
        Ok(Self {
            inner: Some(
                zstd::stream::read::Decoder::with_buffer(BufReader::new(reader))?.single_frame(),
            ),
        })
    }
}

impl<R: Read> Read for ZstdReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let Some(decoder) = self.inner.as_mut() else {
                return Ok(0);
            };
            let n = decoder.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            let mut decoder = self.inner.take().expect("decoder present");
            decoder.finish_frame()?;
            let mut reader = decoder.into_inner();
            if skip_zero_padding(&mut reader)? {
                self.inner = Some(zstd::stream::read::Decoder::with_buffer(reader)?.single_frame());
            } else {
                return Ok(0);
            }
        }
    }
}
