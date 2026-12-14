//! One blob's download.
use crate::log;
use crate::registry::{Blob, get};
use psboot_images::oci::Sha256;
use std::io::{self, Read};
use std::time::{Duration, Instant};

/// Resumes with Range; gets a new token when the old one expires.
pub struct BlobReader<'a> {
    pub(crate) blob: &'a Blob,
    body: Option<Box<dyn Read + Send>>,
    sha: Sha256,
    fails: u32,
    started: Instant,
    reported: Instant,
    shown: Instant,
    /// The total to show progress against, 0 for none; None: not shown.
    pub show: Option<u64>,
    /// Bytes of that total done before this blob.
    pub before: u64,
    pub pos: u64,
    /// Why the last read failed: the zstd decoder hides it.
    pub(crate) failed: Option<String>,
}

impl<'a> BlobReader<'a> {
    pub fn new(blob: &'a Blob) -> Self {
        let now = Instant::now();
        Self {
            blob,
            body: None,
            sha: Sha256::new(),
            fails: 0,
            started: now,
            reported: now,
            shown: now,
            show: Some(blob.size),
            before: 0,
            pos: 0,
            failed: None,
        }
    }

    pub fn verify(&self) -> Result<(), String> {
        if self.pos != self.blob.size {
            return Err(format!("download stopped at {} of {} bytes", self.pos, self.blob.size));
        }
        let got = self.sha.clone().finish();
        if got != self.blob.digest {
            return Err(format!("digest {got}, expected {}", self.blob.digest));
        }
        Ok(())
    }

    fn rate(&self) -> f64 {
        self.pos as f64 / 1048576.0 / self.started.elapsed().as_secs_f64().max(0.001)
    }

    fn open(&mut self) -> Result<Box<dyn Read + Send>, String> {
        let range = format!("bytes={}-", self.pos);
        let headers: &[(&str, &str)] = if self.pos > 0 { &[("Range", &range)] } else { &[] };
        let r = get(&self.blob.repo, &self.blob.url, headers)?;
        if self.pos > 0 && r.status() != 206 {
            return Err(format!("HTTP {} to a Range request", r.status()));
        }
        Ok(Box::new(r.into_body().into_reader()))
    }

    fn report(&mut self) {
        if let Some(total) = self.show.filter(|_| self.shown.elapsed() >= Duration::from_millis(500)) {
            self.shown = Instant::now();
            crate::progress(self.before + self.pos, total, self.rate());
        }
        if self.reported.elapsed() >= Duration::from_secs(30) {
            self.reported = Instant::now();
            crate::tick();
            log(&format!("{} of {} MiB, {:.1} MiB/s", self.pos >> 20, self.blob.size >> 20, self.rate()));
        }
    }
}

impl Read for BlobReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.pos >= self.blob.size || buf.is_empty() {
                return Ok(0);
            }
            let stop = if crate::CANCEL.load(std::sync::atomic::Ordering::Relaxed) {
                "cancelled"
            } else if self.fails > 5 {
                "the download failed 5 times in a row"
            } else {
                ""
            };
            if !stop.is_empty() {
                self.failed = Some(stop.into());
                return Err(io::Error::other(stop));
            }
            if self.body.is_none() {
                match self.open() {
                    Ok(b) => self.body = Some(b),
                    Err(e) => {
                        self.fails += 1;
                        log(&format!("{e}; retrying"));
                        std::thread::sleep(Duration::from_secs(5));
                        continue;
                    }
                }
            }
            let n = buf.len().min((self.blob.size - self.pos) as usize);
            match self.body.as_mut().unwrap().read(&mut buf[..n]) {
                Ok(0) | Err(_) => {
                    self.body = None;
                    self.fails += 1;
                    log(&format!("the connection ended at {} MiB; resuming", self.pos >> 20));
                }
                Ok(n) => {
                    self.pos += n as u64;
                    self.sha.update(&buf[..n]);
                    self.fails = 0;
                    self.report();
                    return Ok(n);
                }
            }
        }
    }
}
