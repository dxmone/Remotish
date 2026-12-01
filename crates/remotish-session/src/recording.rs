//! Inspelning av grafiska sessioner (automatisk inspelning), utan FFmpeg: bildbufferten
//! fångas med fast bildfrekvens och skrivs som Motion-JPEG i en AVI-fil (RIFF), som Windows
//! spelar upp utan extra codec.

use crate::graphic::Framebuffer;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub struct AviRecorder {
    out: BufWriter<File>,
    path: PathBuf,
    width: u16,
    height: u16,
    fps: u32,
    frames: u32,
    /// (offset i movi, storlek) per bildruta, för idx1.
    index: Vec<(u32, u32)>,
    movi_start: u64,
    max_frame: u32,
    quality: u8,
}

fn w32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

impl AviRecorder {
    /// Skapar filen och skriver huvudet (fylls i vid [`Self::finish`]).
    pub fn create(path: &Path, width: u16, height: u16, fps: u32) -> std::io::Result<Self> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut out = BufWriter::new(File::create(path)?);
        // Platshållare för RIFF/hdrl; skrivs om i finish().
        out.write_all(&Self::header(width, height, fps.max(1), 0, 0))?;
        out.write_all(b"LIST")?;
        out.write_all(&w32(0))?;
        out.write_all(b"movi")?;
        let movi_start = out.stream_position()? - 4;
        Ok(Self { out, path: path.to_path_buf(), width, height, fps: fps.max(1), frames: 0, index: Vec::new(), movi_start, max_frame: 0, quality: 80 })
    }

    fn header(width: u16, height: u16, fps: u32, frames: u32, max_frame: u32) -> Vec<u8> {
        let (w, h) = (u32::from(width), u32::from(height));
        let mut avih = Vec::new();
        avih.extend(w32(1_000_000 / fps)); // mikrosekunder per bildruta
        avih.extend(w32(max_frame * fps)); // max byte/s
        avih.extend(w32(0));
        avih.extend(w32(0x10)); // AVIF_HASINDEX
        avih.extend(w32(frames));
        avih.extend(w32(0));
        avih.extend(w32(1)); // strömmar
        avih.extend(w32(max_frame));
        avih.extend(w32(w));
        avih.extend(w32(h));
        avih.extend([0u8; 16]);

        let mut strh = Vec::new();
        strh.extend(b"vids");
        strh.extend(b"MJPG");
        strh.extend(w32(0));
        strh.extend([0u8; 4]); // prioritet, språk
        strh.extend(w32(0));
        strh.extend(w32(1)); // scale
        strh.extend(w32(fps)); // rate
        strh.extend(w32(0));
        strh.extend(w32(frames));
        strh.extend(w32(max_frame));
        strh.extend(w32(u32::MAX)); // kvalitet: standard
        strh.extend(w32(0));
        strh.extend(0u16.to_le_bytes());
        strh.extend(0u16.to_le_bytes());
        strh.extend((width).to_le_bytes());
        strh.extend((height).to_le_bytes());

        let mut strf = Vec::new(); // BITMAPINFOHEADER
        strf.extend(w32(40));
        strf.extend(w32(w));
        strf.extend(w32(h));
        strf.extend(1u16.to_le_bytes());
        strf.extend(24u16.to_le_bytes());
        strf.extend(b"MJPG");
        strf.extend(w32(w * h * 3));
        strf.extend([0u8; 16]);

        let chunk = |id: &[u8], data: &[u8]| {
            let mut v = id.to_vec();
            v.extend(w32(data.len() as u32));
            v.extend(data);
            v
        };
        let mut strl = b"strl".to_vec();
        strl.extend(chunk(b"strh", &strh));
        strl.extend(chunk(b"strf", &strf));
        let mut hdrl = b"hdrl".to_vec();
        hdrl.extend(chunk(b"avih", &avih));
        hdrl.extend(chunk(b"LIST", &strl));

        let mut v = b"RIFF".to_vec();
        v.extend(w32(0)); // filstorlek, skrivs i finish()
        v.extend(b"AVI ");
        v.extend(chunk(b"LIST", &hdrl));
        v
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn frames(&self) -> u32 {
        self.frames
    }

    /// Lägger till en bildruta från en RGBA-bildbuffert (skalas inte; storleken låses vid start).
    pub fn add_frame(&mut self, fb: &Framebuffer) -> std::io::Result<()> {
        if fb.width != self.width || fb.height != self.height || fb.rgba.is_empty() {
            return Ok(()); // storleksbyte mitt i inspelningen: hoppa över rutan
        }
        let mut jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpeg, self.quality)
            .encode(&fb.rgba, self.width, self.height, jpeg_encoder::ColorType::Rgba)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        if jpeg.len() % 2 == 1 {
            jpeg.push(0); // RIFF-chunkar är jämnt justerade
        }
        let offset = (self.out.stream_position()? - self.movi_start) as u32;
        self.out.write_all(b"00dc")?;
        self.out.write_all(&w32(jpeg.len() as u32))?;
        self.out.write_all(&jpeg)?;
        self.index.push((offset, jpeg.len() as u32));
        self.max_frame = self.max_frame.max(jpeg.len() as u32);
        self.frames += 1;
        Ok(())
    }

    /// Skriver index och fyller i huvudet. Returnerar sökvägen.
    pub fn finish(mut self) -> std::io::Result<PathBuf> {
        let movi_end = self.out.stream_position()?;
        self.out.write_all(b"idx1")?;
        self.out.write_all(&w32(self.index.len() as u32 * 16))?;
        for (off, size) in &self.index {
            self.out.write_all(b"00dc")?;
            self.out.write_all(&w32(0x10))?; // AVIIF_KEYFRAME
            self.out.write_all(&w32(*off))?;
            self.out.write_all(&w32(*size))?;
        }
        let end = self.out.stream_position()?;
        let header = Self::header(self.width, self.height, self.fps, self.frames, self.max_frame);
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&header)?;
        self.out.write_all(b"LIST")?;
        self.out.write_all(&w32((movi_end - self.movi_start) as u32))?;
        self.out.seek(SeekFrom::Start(4))?;
        self.out.write_all(&w32((end - 8) as u32))?;
        self.out.flush()?;
        Ok(self.path)
    }
}

/// Filnamn för en inspelning: `<mapp>\<namn>_<ÅÅÅÅMMDD_TTMMSS>.avi`.
pub fn recording_path(dir: &Path, name: &str) -> PathBuf {
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    dir.join(format!("{safe}_{stamp}.avi"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: u16, h: u16, shade: u8) -> Framebuffer {
        let mut f = Framebuffer::default();
        f.resize(w, h);
        for (i, px) in f.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = (i % w as usize) as u8;
            px.copy_from_slice(&[shade, x, 255 - shade, 255]);
        }
        f
    }

    /// Läser tillbaka filen: RIFF-struktur, antal rutor i huvud och index, och avkodar en ruta.
    #[test]
    fn writes_valid_mjpeg_avi() {
        let path = std::env::temp_dir().join(format!("remotish-rec-{}.avi", std::process::id()));
        let mut rec = AviRecorder::create(&path, 64, 48, 5).unwrap();
        for i in 0..10u8 {
            rec.add_frame(&frame(64, 48, i * 20)).unwrap();
        }
        rec.add_frame(&frame(32, 32, 0)).unwrap(); // fel storlek hoppas över
        assert_eq!(rec.frames(), 10);
        let p = rec.finish().unwrap();
        let data = std::fs::read(&p).unwrap();
        let u32at = |i: usize| u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
        assert_eq!(&data[0..4], b"RIFF");
        assert_eq!(u32at(4) as usize, data.len() - 8);
        assert_eq!(&data[8..12], b"AVI ");
        // avih: total frames på offset 12+12+8+16
        let avih = data.windows(4).position(|w| w == b"avih").unwrap();
        assert_eq!(u32at(avih + 8 + 16), 10, "antal rutor i avih");
        assert_eq!((u32at(avih + 8 + 32), u32at(avih + 8 + 36)), (64, 48));
        let idx = data.windows(4).rposition(|w| w == b"idx1").unwrap();
        assert_eq!(u32at(idx + 4), 10 * 16);
        // Första rutan avkodas som en riktig JPEG med rätt storlek och ungefär rätt färg.
        let first = data.windows(4).position(|w| w == b"00dc").unwrap();
        let len = u32at(first + 4) as usize;
        let mut dec = jpeg_decoder::Decoder::new(&data[first + 8..first + 8 + len]);
        let pixels = dec.decode().unwrap();
        let info = dec.info().unwrap();
        assert_eq!((info.width, info.height), (64, 48));
        assert!(pixels[2] > 200, "blått i första rutan: {:?}", &pixels[..3]);
        std::fs::remove_file(p).unwrap();
    }
}

/// Oberoende kontroll: Windows egen videoegenskapshanterare (Shell) läser filen.
#[cfg(all(test, windows))]
mod windows_shell_check {
    use super::*;

    #[test]
    fn windows_reads_recording_properties() {
        let dir = std::env::temp_dir().join(format!("remotish-rec-shell-{}", std::process::id()));
        let path = dir.join("test.avi");
        let mut rec = AviRecorder::create(&path, 320, 240, 5).unwrap();
        let mut f = Framebuffer::default();
        f.resize(320, 240);
        for i in 0..25u8 {
            f.rgba.iter_mut().step_by(4).for_each(|p| *p = i * 10);
            rec.add_frame(&f).unwrap();
        }
        rec.finish().unwrap();
        let script = format!(
            "$sh = New-Object -ComObject Shell.Application; $it = $sh.Namespace('{}').ParseName('test.avi'); \
             '{{0}}|{{1}}|{{2}}' -f $it.ExtendedProperty('System.Video.FrameWidth'), $it.ExtendedProperty('System.Video.FrameHeight'), $it.ExtendedProperty('System.Media.Duration')",
            dir.display()
        );
        let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &script]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let parts: Vec<&str> = text.split('|').collect();
        assert_eq!(parts.get(..2), Some(&["320", "240"][..]), "Windows läste: {text:?}");
        // 25 rutor i 5 fps = 5 s; Duration är i 100-ns-enheter.
        let duration: u64 = parts.get(2).and_then(|d| d.parse().ok()).unwrap_or(0);
        assert!((45_000_000..=55_000_000).contains(&duration), "längd {duration} (100 ns)");
        let _ = std::fs::remove_dir_all(dir);
    }
}
