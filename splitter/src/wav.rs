//! Streaming access to the splitter's output: 32-bit float stereo WAV.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

pub struct Wav {
    file: File,
    start: u64,
    pub frames: usize,
    pub rate: u32,
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

impl Wav {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        let (mut at, mut rate) = (12u64, None);
        let mut head = [0u8; 8];
        while at + 8 <= size {
            file.read_exact_at(&mut head, at)?;
            let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as u64;
            match &head[..4] {
                b"fmt " => {
                    let mut f = [0u8; 16];
                    file.read_exact_at(&mut f, at + 8)?;
                    if f[..4] != [3, 0, 2, 0] || f[14] != 32 {
                        return Err(bad("not a 32-bit float stereo WAV"));
                    }
                    rate = Some(u32::from_le_bytes([f[4], f[5], f[6], f[7]]));
                }
                b"data" => {
                    let start = at + 8;
                    let frames = (len.min(size - start) / 8) as usize;
                    let rate = rate.filter(|&r| r > 0).ok_or_else(|| bad("no format"))?;
                    return Ok(Self { file, start, frames, rate });
                }
                _ => {}
            }
            at += 8 + len + (len & 1);
        }
        Err(bad("no audio data"))
    }

    /// Fill `out` (interleaved) from `frame` on; past the end is silence.
    pub fn read(&self, frame: usize, out: &mut [f32], bytes: &mut Vec<u8>) -> io::Result<()> {
        out.fill(0.0);
        let n = (out.len() / 2).min(self.frames.saturating_sub(frame));
        bytes.resize(n * 8, 0);
        self.file.read_exact_at(bytes, self.start + frame as u64 * 8)?;
        for (o, b) in out.iter_mut().zip(bytes.chunks_exact(4)) {
            *o = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        Ok(())
    }

    /// Lowest and highest sample of each of `columns` equal slices.
    pub fn overview(&self, columns: usize) -> io::Result<Vec<[f32; 2]>> {
        let mut peaks = vec![[0f32; 2]; columns];
        let (mut block, mut bytes) = (vec![0f32; 65536], Vec::new());
        let mut at = 0;
        while at < self.frames {
            self.read(at, &mut block, &mut bytes)?;
            let n = (self.frames - at).min(block.len() / 2);
            for (i, s) in block[..n * 2].chunks_exact(2).enumerate() {
                let p = &mut peaks[((at + i) as u64 * columns as u64 / self.frames as u64) as usize];
                p[0] = p[0].min(s[0]).min(s[1]);
                p[1] = p[1].max(s[0]).max(s[1]);
            }
            at += n;
        }
        Ok(peaks)
    }
}
