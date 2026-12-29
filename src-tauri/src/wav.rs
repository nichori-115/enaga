// Writes a recording while it is made. Nothing is dropped silently: what the disk does not take is kept in memory
// and written once it does again.
use std::io::{self, Seek, SeekFrom, Write};
use std::time::{Duration, Instant};

const HEADER: u64 = 44;
/// 16 kHz mono PCM16.
const BYTES_PER_SEC: u64 = 32_000;
/// About ten minutes.
const KEEP: usize = 600 * BYTES_PER_SEC as usize;
const RETRY: Duration = Duration::from_secs(2);

pub struct Wav<F> {
    file: F,
    written: u64,
    waiting: Vec<u8>,
    /// Sound that did not fit into `waiting`. It becomes silence, so that later times stay right.
    lost: u64,
    failed: Option<Instant>,
}

impl<F: Write + Seek> Wav<F> {
    pub fn create(mut file: F) -> io::Result<Self> {
        file.write_all(&wav_header(0))?;
        Ok(Self {
            file,
            written: 0,
            waiting: Vec::new(),
            lost: 0,
            failed: None,
        })
    }

    pub fn seconds(&self) -> f64 {
        (self.written + self.waiting.len() as u64 + self.lost) as f64 / BYTES_PER_SEC as f64
    }

    /// `Some(Err)` when writing stops working, `Some(Ok)` when it works again.
    pub fn put(&mut self, pcm: &[f32]) -> Option<Result<(), io::Error>> {
        if self.lost > 0 || self.waiting.len() + pcm.len() * 2 > KEEP {
            self.lost += pcm.len() as u64 * 2;
        } else {
            self.waiting
                .extend(pcm.iter().flat_map(|&v| pcm16(v).to_le_bytes()));
        }
        if self.failed.is_some_and(|at| at.elapsed() < RETRY) {
            return None;
        }
        let was = self.failed.take().is_some();
        match self.write_waiting() {
            Ok(()) => was.then_some(Ok(())),
            Err(e) => {
                self.failed = Some(Instant::now());
                (!was).then_some(Err(e))
            }
        }
    }

    fn write_waiting(&mut self) -> io::Result<()> {
        // A write that failed may have left a part behind: go back to where the good part ends.
        self.file.seek(SeekFrom::Start(HEADER + self.written))?;
        self.file.write_all(&self.waiting)?;
        self.written += self.waiting.len() as u64;
        self.waiting.clear();
        let silence = [0u8; 32_000];
        while self.lost > 0 {
            let n = self.lost.min(silence.len() as u64);
            self.file.write_all(&silence[..n as usize])?;
            self.written += n;
            self.lost -= n;
        }
        Ok(())
    }

    /// Seconds in the file, and seconds that could not be saved.
    pub fn finish(mut self) -> io::Result<(f64, f64)> {
        let _ = self.write_waiting();
        let missing = self.waiting.len() as u64 + self.lost;
        self.file.seek(SeekFrom::Start(0))?;
        self.file
            .write_all(&wav_header(self.written.min(u32::MAX as u64) as u32))?;
        self.file.flush()?;
        Ok((
            self.written as f64 / BYTES_PER_SEC as f64,
            missing as f64 / BYTES_PER_SEC as f64,
        ))
    }
}

fn pcm16(v: f32) -> i16 {
    let v = v.clamp(-1.0, 1.0);
    (if v < 0.0 { v * 32768.0 } else { v * 32767.0 }) as i16
}

pub fn wav_header(data_bytes: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36u32.saturating_add(data_bytes)).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&1u16.to_le_bytes());
    h[24..28].copy_from_slice(&16_000u32.to_le_bytes());
    h[28..32].copy_from_slice(&(BYTES_PER_SEC as u32).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    /// A disk with limited room, which also takes a part of what no longer fits.
    #[derive(Clone)]
    struct Disk(Arc<Mutex<(Cursor<Vec<u8>>, u64)>>);
    impl Disk {
        fn new(room: u64) -> Self {
            Self(Arc::new(Mutex::new((Cursor::new(Vec::new()), room))))
        }
        fn room(&self, n: u64) {
            self.0.lock().unwrap().1 = n;
        }
        fn samples(&self) -> Vec<i16> {
            let d = self.0.lock().unwrap();
            let b = d.0.get_ref();
            let n = u32::from_le_bytes(b[40..44].try_into().unwrap()) as usize;
            b[44..44 + n]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| i16::from_le_bytes(c))
                .collect()
        }
    }
    impl Write for Disk {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            let mut d = self.0.lock().unwrap();
            let free = d.1.saturating_sub(d.0.position()) as usize;
            if free == 0 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            let n = b.len().min(free);
            d.0.write(&b[..n])
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Seek for Disk {
        fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
            self.0.lock().unwrap().0.seek(p)
        }
    }

    fn at(n: usize) -> f32 {
        (n % 30_000) as f32 / 32767.0 + 1e-5
    }
    fn sound(from: usize, n: usize) -> Vec<f32> {
        (from..from + n).map(at).collect()
    }
    fn retry_now(w: &mut Wav<Disk>) {
        w.failed = Some(Instant::now() - RETRY);
    }

    #[test]
    fn sound_survives_a_full_disk() {
        let disk = Disk::new(44 + 2_001);
        let mut w = Wav::create(disk.clone()).unwrap();
        assert!(w.put(&sound(0, 1_000)).is_none());
        assert!(
            matches!(w.put(&sound(1_000, 1_000)), Some(Err(e)) if e.kind() == io::ErrorKind::StorageFull)
        );
        assert!(w.put(&sound(2_000, 1_000)).is_none(), "told once");
        retry_now(&mut w);
        assert!(w.put(&sound(3_000, 1_000)).is_none(), "still full");
        disk.room(1 << 30);
        retry_now(&mut w);
        assert!(matches!(w.put(&sound(4_000, 1_000)), Some(Ok(()))));
        assert!(w.put(&sound(5_000, 1_000)).is_none());
        let (secs, missing) = w.finish().unwrap();
        assert_eq!((secs, missing), (6_000.0 / 16_000.0, 0.0));
        let want: Vec<i16> = sound(0, 6_000).into_iter().map(pcm16).collect();
        assert_eq!(disk.samples(), want);
    }

    #[test]
    fn what_no_longer_fits_in_memory_becomes_silence() {
        let disk = Disk::new(44);
        let mut w = Wav::create(disk.clone()).unwrap();
        let (chunk, chunks) = (KEEP / 2 / 10, 13);
        for i in 0..chunks {
            let _ = w.put(&sound(i * chunk, chunk));
        }
        assert_eq!(w.seconds(), 780.0);
        disk.room(1 << 30);
        retry_now(&mut w);
        assert!(matches!(w.put(&[0.5; 160]), Some(Ok(()))));
        assert!(w.put(&[0.5; 160]).is_none());
        assert_eq!(w.finish().unwrap(), (780.02, 0.0));
        let s = disk.samples();
        assert_eq!(s[600 * 16_000 - 1], pcm16(at(600 * 16_000 - 1)));
        assert!(s[600 * 16_000..s.len() - 160].iter().all(|&v| v == 0));
        assert_eq!(s[s.len() - 1], pcm16(0.5));
    }

    #[test]
    fn a_disk_that_stays_full_is_reported_at_the_end() {
        let disk = Disk::new(44 + 32_000);
        let mut w = Wav::create(disk.clone()).unwrap();
        let _ = w.put(&sound(0, 16_000));
        let _ = w.put(&sound(16_000, 32_000));
        assert_eq!(w.finish().unwrap(), (1.0, 2.0));
        assert_eq!(disk.samples().len(), 16_000);
    }
}
