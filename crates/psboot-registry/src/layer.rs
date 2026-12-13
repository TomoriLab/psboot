//! A layer downloaded to a file and checked, then read as its zstd stream.
use crate::blob::BlobReader;
use crate::registry::Blob;
use ruzstd::decoding::{FrameDecoder, StreamingDecoder};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// One zstd frame after another, from a file.
struct Frames<R: BufRead>(Option<StreamingDecoder<R, FrameDecoder>>);

impl<R: BufRead> Frames<R> {
    fn new(mut src: R) -> io::Result<Self> {
        let more = !src.fill_buf()?.is_empty();
        Ok(Self(if more { Some(StreamingDecoder::new(src).map_err(io::Error::other)?) } else { None }))
    }
}

impl<R: BufRead> Read for Frames<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(d) = &mut self.0 else { return Ok(0) };
            let n = d.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            *self = Self::new(self.0.take().unwrap().into_inner())?;
        }
    }
}

/// A zstd stream, one frame after another, from a file.
pub fn unzstd(f: File) -> io::Result<impl Read> {
    Frames::new(BufReader::new(f))
}

/// The blob downloaded to `file` and checked against its digest, then its zstd stream from there: nothing of it
/// is read before the check.
pub fn checked(blob: &Blob, file: &Path) -> Result<impl Read, String> {
    let io = |e: io::Error| format!("{}: {e}", file.display());
    let mut src = BlobReader::new(blob);
    src.show = None;
    let mut f = File::options().read(true).write(true).create(true).truncate(true).open(file).map_err(io)?;
    io::copy(&mut src, &mut f).map_err(|e| src.failed.clone().unwrap_or_else(|| e.to_string()))?;
    src.verify()?;
    f.seek(SeekFrom::Start(0)).map_err(io)?;
    Frames::new(BufReader::new(f)).map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};

    #[test]
    fn frames() {
        let (a, b) = (vec![7u8; 300_000], b"the end".to_vec());
        let mut packed = compress_to_vec(&a[..], CompressionLevel::Fastest);
        packed.extend(compress_to_vec(&b[..], CompressionLevel::Fastest));
        let mut out = vec![];
        Frames::new(&packed[..]).unwrap().read_to_end(&mut out).unwrap();
        assert!(out == [a, b].concat());
        assert_eq!(Frames::new(&b""[..]).unwrap().read(&mut [0; 8]).unwrap(), 0);
        assert!(Frames::new(&b"not zstd"[..]).is_err());
    }
}
