use crate::geometry::Region;

/// Raw pixels of the desktop or of a region of it, 3 bytes per pixel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Frame {
    /// Reads the binary PPM (`P6` with 8-bit samples) that grim writes.
    pub fn from_ppm(bytes: &[u8]) -> Result<Self, String> {
        let invalid = || "grim wrote no binary PPM image".to_string();
        let mut rest = bytes;
        let mut fields = [0usize; 4];
        for (index, field) in fields.iter_mut().enumerate() {
            let start = rest
                .iter()
                .position(|byte| !byte.is_ascii_whitespace())
                .ok_or_else(invalid)?;
            rest = &rest[start..];
            let end = rest
                .iter()
                .position(u8::is_ascii_whitespace)
                .ok_or_else(invalid)?;
            let (word, after) = rest.split_at(end);
            rest = after;
            let word = std::str::from_utf8(word).map_err(|_| invalid())?;
            *field = if index == 0 {
                word.strip_prefix('P').ok_or_else(invalid)?
            } else {
                word
            }
            .parse()
            .map_err(|_| invalid())?;
        }
        let [format, width, height, depth] = fields;
        // One whitespace byte separates the header from the pixels.
        let pixels = rest.get(1..).ok_or_else(invalid)?;
        let size = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(3));
        if format != 6 || depth != 255 || size != Some(pixels.len()) {
            return Err(invalid());
        }
        Ok(Self {
            width,
            height,
            pixels: pixels.to_vec(),
        })
    }

    /// How many pixels differ. Every pixel differs between frames of
    /// different sizes.
    pub fn changed_pixels(&self, other: &Self) -> u64 {
        if (self.width, self.height) != (other.width, other.height) {
            return (self.width * self.height).max(other.width * other.height) as u64;
        }
        if self.pixels == other.pixels {
            return 0;
        }
        let (a, b) = (
            self.pixels.as_chunks::<3>().0,
            other.pixels.as_chunks::<3>().0,
        );
        a.iter().zip(b).filter(|(a, b)| a != b).count() as u64
    }

    /// Whether the region has the same pixels in both frames of the desktop.
    pub fn same_in(&self, other: &Self, region: Region) -> bool {
        if (self.width, self.height) != (other.width, other.height) {
            return false;
        }
        let row = |frame: &Self, y: usize| {
            let start = (y * frame.width + region.x as usize) * 3;
            frame
                .pixels
                .get(start..start + region.width as usize * 3)
                .map(<[u8]>::to_vec)
        };
        (region.y..region.y + region.height).all(|y| {
            let (a, b) = (row(self, y as usize), row(other, y as usize));
            a.is_some() && a == b
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: usize, height: usize, changed: &[(usize, usize)]) -> Frame {
        let mut ppm = format!("P6\n{width} {height}\n255\n").into_bytes();
        let header = ppm.len();
        ppm.resize(header + width * height * 3, b' ');
        for (x, y) in changed {
            ppm[header + (y * width + x) * 3 + 2] = 1;
        }
        Frame::from_ppm(&ppm).unwrap()
    }

    #[test]
    fn counts_changed_pixels_and_compares_regions() {
        let base = frame(8, 4, &[]);
        let changed = frame(8, 4, &[(2, 1), (7, 3)]);
        assert_eq!(base.changed_pixels(&base), 0);
        assert_eq!(base.changed_pixels(&changed), 2);
        assert_eq!(base.changed_pixels(&frame(4, 4, &[])), 32);
        let region = |x, y, width, height| Region::new((8, 4), x, y, width, height).unwrap();
        assert!(base.same_in(&changed, region(3, 0, 5, 3)));
        assert!(base.same_in(&changed, region(0, 2, 7, 2)));
        assert!(!base.same_in(&changed, region(2, 1, 1, 1)));
        assert!(!base.same_in(&changed, region(0, 0, 8, 4)));
        assert!(!base.same_in(&frame(4, 8, &[]), region(0, 0, 1, 1)));
    }

    #[test]
    fn rejects_other_images() {
        for bad in [
            b"".as_slice(),
            b"\x89PNG\r\n\x1a\n",
            b"P6\n1 1\n255\n",
            b"P6\n1 1\n255\n12",
            b"P6\n1 1\n255\n1234",
            b"P5\n1 1\n255\n123",
            b"P6\n1 1\n65535\n123",
            b"P6\n18446744073709551615 3\n255\n123",
        ] {
            assert!(Frame::from_ppm(bad).is_err(), "{bad:?}");
        }
        assert!(Frame::from_ppm(b"P6\n1 1\n255\n123").is_ok());
    }
}
