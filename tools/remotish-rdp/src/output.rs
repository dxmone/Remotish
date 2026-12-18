//! Utdata till appen (stdout) samt hantering av ändrade skärmregioner.

use std::io::{self, BufWriter, Stdout, Write};

use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_session::image::DecodedImage;

use crate::protocol::{
    self, OUT_CLIPBOARD, OUT_CLOSED, OUT_CONNECTED, OUT_DESKTOP_RESIZE, OUT_POINTER, OUT_RECT, OUT_RESIZE_UNSUPPORTED, OUT_STATUS,
};

pub struct Output {
    w: BufWriter<Stdout>,
    scratch: Vec<u8>,
}

impl Output {
    pub fn new() -> Self {
        Self {
            w: BufWriter::with_capacity(256 * 1024, io::stdout()),
            scratch: Vec::new(),
        }
    }

    pub fn status(&mut self, text: &str) -> io::Result<()> {
        eprintln!("remotish-rdp: {text}");
        protocol::write_frame(&mut self.w, OUT_STATUS, text.as_bytes())?;
        self.w.flush()
    }

    pub fn connected(&mut self, width: u16, height: u16) -> io::Result<()> {
        protocol::write_frame(&mut self.w, OUT_CONNECTED, &protocol::size_payload(width, height))?;
        self.w.flush()
    }

    pub fn desktop_resize(&mut self, width: u16, height: u16) -> io::Result<()> {
        protocol::write_frame(&mut self.w, OUT_DESKTOP_RESIZE, &protocol::size_payload(width, height))?;
        self.w.flush()
    }

    /// Text som fjärrsidan kopierat.
    pub fn clipboard(&mut self, text: &str) -> io::Result<()> {
        protocol::write_frame(&mut self.w, OUT_CLIPBOARD, text.as_bytes())?;
        self.w.flush()
    }

    /// Servern stöder inte storleksbyte under sessionen; appen får ansluta om i stället.
    pub fn resize_unsupported(&mut self, width: u16, height: u16) -> io::Result<()> {
        protocol::write_frame(&mut self.w, OUT_RESIZE_UNSUPPORTED, &protocol::size_payload(width, height))?;
        self.w.flush()
    }

    /// Serverns muspekare (se `protocol::OUT_POINTER`). Spolas direkt så att pekaren byter form
    /// utan att vänta på nästa bild.
    pub fn pointer(&mut self, pointer: &Pointer) -> io::Result<()> {
        self.scratch.clear();
        match pointer {
            Pointer::Default => self.scratch.push(0),
            Pointer::Hidden => self.scratch.push(1),
            Pointer::Bitmap(p) => {
                self.scratch.push(2);
                for v in [p.width, p.height, p.hotspot_x, p.hotspot_y] {
                    self.scratch.extend_from_slice(&v.to_le_bytes());
                }
                self.scratch.extend_from_slice(&p.bitmap_data);
            }
        }
        protocol::write_frame(&mut self.w, OUT_POINTER, &self.scratch)?;
        protocol::write_frame(&mut self.w, protocol::OUT_FRAME_END, &[])?;
        self.w.flush()
    }

    pub fn logged_off(&mut self) -> io::Result<()> {
        protocol::write_frame(&mut self.w, protocol::OUT_LOGGED_OFF, &[])?;
        self.w.flush()
    }

    pub fn closed(&mut self, error: &str) -> io::Result<()> {
        protocol::write_frame(&mut self.w, OUT_CLOSED, error.as_bytes())?;
        self.w.flush()
    }

    /// Skickar en region (exklusiva koordinater x, y, w, h) ur bildbufferten. Spolas inte.
    pub fn rect(&mut self, image: &DecodedImage, r: Region) -> io::Result<()> {
        encode_rect(image.data(), image.width(), r, &mut self.scratch);
        protocol::write_frame(&mut self.w, OUT_RECT, &self.scratch)
    }

    /// Avslutar en omgång områden (`OUT_FRAME_END`) och spolar ut den.
    pub fn end_frame(&mut self) -> io::Result<()> {
        protocol::write_frame(&mut self.w, protocol::OUT_FRAME_END, &[])?;
        self.w.flush()
    }
}

/// Muspekarens utseende enligt servern.
#[derive(Debug, Clone)]
pub enum Pointer {
    Default,
    Hidden,
    Bitmap(std::sync::Arc<ironrdp_graphics::pointer::DecodedPointer>),
}

/// Region med exklusiv höger/nederkant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Region {
    fn right(&self) -> u32 {
        u32::from(self.x) + u32::from(self.w)
    }

    fn bottom(&self) -> u32 {
        u32::from(self.y) + u32::from(self.h)
    }

    fn area(&self) -> u64 {
        u64::from(self.w) * u64::from(self.h)
    }

    fn union(&self, o: &Region) -> Region {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        let r = self.right().max(o.right());
        let b = self.bottom().max(o.bottom());
        Region {
            x,
            y,
            w: u16::try_from(r - u32::from(x)).unwrap_or(u16::MAX),
            h: u16::try_from(b - u32::from(y)).unwrap_or(u16::MAX),
        }
    }

    fn touches(&self, o: &Region) -> bool {
        u32::from(self.x) <= o.right()
            && u32::from(o.x) <= self.right()
            && u32::from(self.y) <= o.bottom()
            && u32::from(o.y) <= self.bottom()
    }

    /// Från IronRDP:s inklusiva rektangel, klippt mot bildens storlek.
    pub fn from_inclusive(r: &InclusiveRectangle, width: u16, height: u16) -> Option<Region> {
        if width == 0 || height == 0 || r.left >= width || r.top >= height || r.right < r.left || r.bottom < r.top {
            return None;
        }
        let right = r.right.min(width - 1);
        let bottom = r.bottom.min(height - 1);
        Some(Region {
            x: r.left,
            y: r.top,
            w: right - r.left + 1,
            h: bottom - r.top + 1,
        })
    }
}

/// Samlar ändrade regioner mellan två utskick.
#[derive(Default)]
pub struct Damage {
    regions: Vec<Region>,
}

/// Fler regioner än så slås ihop till en omslutande rektangel.
const MAX_REGIONS: usize = 32;

impl Damage {
    pub fn add(&mut self, r: Region) {
        self.regions.push(r);
    }

    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    pub fn clear(&mut self) {
        self.regions.clear();
    }

    /// Slår ihop överlappande/angränsande regioner och returnerar resultatet.
    pub fn take(&mut self) -> Vec<Region> {
        let mut rs = std::mem::take(&mut self.regions);
        // Upprepad parvis sammanslagning; antalet regioner per utskick är litet.
        let mut merged = true;
        while merged {
            merged = false;
            let mut i = 0;
            while i < rs.len() {
                let mut j = i + 1;
                while j < rs.len() {
                    let u = rs[i].union(&rs[j]);
                    // Slå ihop om de rör varandra och sammanslagningen inte blåser upp ytan för mycket.
                    if rs[i].touches(&rs[j]) && u.area() <= (rs[i].area() + rs[j].area()) * 2 {
                        rs[i] = u;
                        rs.swap_remove(j);
                        merged = true;
                    } else {
                        j += 1;
                    }
                }
                i += 1;
            }
        }
        if rs.len() > MAX_REGIONS
            && let Some(first) = rs.first().copied()
        {
            let bbox = rs.iter().fold(first, |acc, r| acc.union(r));
            return vec![bbox];
        }
        rs
    }
}

/// Kodar Rect-nyttolasten: huvud + RGBA-rader, med alfa tvingad till 255.
pub fn encode_rect(data: &[u8], image_width: u16, r: Region, out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(&protocol::rect_header(r.x, r.y, r.w, r.h));
    let stride = usize::from(image_width) * 4;
    let row_len = usize::from(r.w) * 4;
    out.reserve(row_len * usize::from(r.h));
    for row in 0..usize::from(r.h) {
        let start = (usize::from(r.y) + row) * stride + usize::from(r.x) * 4;
        let src = data.get(start..start + row_len);
        match src {
            Some(src) => {
                let base = out.len();
                out.extend_from_slice(src);
                for px in out[base..].as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
            // Ska inte hända efter klippning, men skicka svart hellre än att krascha.
            None => {
                for _ in 0..r.w {
                    out.extend_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(x: u16, y: u16, w: u16, h: u16) -> Region {
        Region { x, y, w, h }
    }

    #[test]
    fn inclusive_conversion_clips() {
        let r = InclusiveRectangle {
            left: 10,
            top: 20,
            right: 2000,
            bottom: 29,
        };
        assert_eq!(Region::from_inclusive(&r, 100, 100), Some(reg(10, 20, 90, 10)));
        let outside = InclusiveRectangle {
            left: 100,
            top: 0,
            right: 120,
            bottom: 5,
        };
        assert_eq!(Region::from_inclusive(&outside, 100, 100), None);
    }

    #[test]
    fn damage_merges_overlapping() {
        let mut d = Damage::default();
        d.add(reg(0, 0, 10, 10));
        d.add(reg(5, 5, 10, 10));
        d.add(reg(500, 500, 4, 4));
        let mut out = d.take();
        out.sort_by_key(|r| r.x);
        assert_eq!(out, vec![reg(0, 0, 15, 15), reg(500, 500, 4, 4)]);
        assert!(d.is_empty());
    }

    #[test]
    fn damage_collapses_many_regions() {
        let mut d = Damage::default();
        for i in 0..100u16 {
            d.add(reg(i * 10, i * 3, 2, 2));
        }
        assert_eq!(d.take(), vec![reg(0, 0, 992, 299)]);
    }

    #[test]
    fn rect_encoding() {
        // 3x2-bild, pixel (x,y) = [x, y, 7, 0].
        let mut data = Vec::new();
        for y in 0..2u8 {
            for x in 0..3u8 {
                data.extend_from_slice(&[x, y, 7, 0]);
            }
        }
        let mut out = Vec::new();
        encode_rect(&data, 3, reg(1, 0, 2, 2), &mut out);
        assert_eq!(&out[..8], &[1, 0, 0, 0, 2, 0, 2, 0]);
        assert_eq!(
            &out[8..],
            &[1, 0, 7, 255, 2, 0, 7, 255, 1, 1, 7, 255, 2, 1, 7, 255]
        );
    }
}
