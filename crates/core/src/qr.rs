//! Minimal, zero-dependency ISO/IEC 18004 QR code encoder (Versions 1-4, Byte mode, ECC Level L).
//!
//! Covers payloads up to 78 UTF-8 bytes — plenty for local setup URLs like
//! `http://192.168.137.1:8899` or `http://192.168.137.1:8899/proxy.pac`.

/// A square QR code matrix (`true` = dark module, `false` = light module).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCode {
    size: usize,
    modules: Vec<bool>,
}

struct VersionSpec {
    size: usize,
    data_codewords: usize,
    ec_codewords: usize,
    align_center: Option<usize>,
}

/// Versions 1-4 at ECC Level L all use a single Reed-Solomon block.
const VERSIONS: [VersionSpec; 4] = [
    VersionSpec { size: 21, data_codewords: 19, ec_codewords: 7, align_center: None },
    VersionSpec { size: 25, data_codewords: 34, ec_codewords: 10, align_center: Some(18) },
    VersionSpec { size: 29, data_codewords: 55, ec_codewords: 15, align_center: Some(22) },
    VersionSpec { size: 33, data_codewords: 80, ec_codewords: 20, align_center: Some(26) },
];

impl QrCode {
    /// Encodes `text` into a QR code, or returns `None` if it is empty or longer than 78 bytes.
    pub fn encode(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.is_empty() {
            return None;
        }
        // Byte mode header is 4 bits mode + 8 bits length; 4-bit terminator fits in 2 overhead bytes.
        let spec = VERSIONS.iter().find(|v| bytes.len() + 2 <= v.data_codewords)?;

        let data = encode_data(bytes, spec.data_codewords);
        let ec = reed_solomon(&data, spec.ec_codewords);
        let mut codewords = Vec::with_capacity(data.len() + ec.len());
        codewords.extend_from_slice(&data);
        codewords.extend_from_slice(&ec);

        let size = spec.size;
        let mut base = vec![false; size * size];
        let mut reserved = vec![false; size * size];

        draw_function_patterns(size, spec.align_center, &mut base, &mut reserved);
        place_codewords(size, &codewords, &mut base, &reserved);

        let mut best_modules = Vec::new();
        let mut best_penalty = u32::MAX;
        for mask in 0u8..8 {
            let mut candidate = base.clone();
            apply_mask(size, mask, &mut candidate, &reserved);
            draw_format(size, format_bits(mask), &mut candidate);
            let penalty = penalty_score(size, &candidate);
            if penalty < best_penalty {
                best_penalty = penalty;
                best_modules = candidate;
            }
        }

        Some(Self { size, modules: best_modules })
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        self.modules[y * self.size + x]
    }

    /// Renders the QR code to an RGBA pixel buffer with a 4-module white quiet zone.
    pub fn to_rgba(&self, scale: usize) -> (u32, u32, Vec<u8>) {
        let quiet = 4;
        let total = self.size + quiet * 2;
        let px = total * scale;
        let mut rgba = vec![255u8; px * px * 4];
        for y in 0..self.size {
            for x in 0..self.size {
                if !self.is_dark(x, y) {
                    continue;
                }
                let start_y = (y + quiet) * scale;
                let start_x = (x + quiet) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        let offset = ((start_y + dy) * px + (start_x + dx)) * 4;
                        rgba[offset] = 10;
                        rgba[offset + 1] = 10;
                        rgba[offset + 2] = 10;
                        rgba[offset + 3] = 255;
                    }
                }
            }
        }
        (px as u32, px as u32, rgba)
    }
}

fn encode_data(bytes: &[u8], capacity: usize) -> Vec<u8> {
    let mut bits = Vec::with_capacity(capacity * 8);
    // Mode indicator: Byte = 0100.
    push_bits(&mut bits, 0b0100, 4);
    // Character count indicator: 8 bits for Versions 1-9.
    push_bits(&mut bits, bytes.len() as u32, 8);
    for &byte in bytes {
        push_bits(&mut bits, u32::from(byte), 8);
    }
    // Terminator (up to 4 zero bits) and byte alignment.
    let max_bits = capacity * 8;
    bits.resize(bits.len() + 4.min(max_bits - bits.len()), false);
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }

    let mut out = Vec::with_capacity(capacity);
    for chunk in bits.as_chunks::<8>().0 {
        let mut byte = 0u8;
        for &bit in chunk {
            byte = (byte << 1) | u8::from(bit);
        }
        out.push(byte);
    }
    let pad = [0xEC, 0x11];
    let mut pad_i = 0;
    while out.len() < capacity {
        out.push(pad[pad_i % 2]);
        pad_i += 1;
    }
    out
}

fn push_bits(bits: &mut Vec<bool>, value: u32, count: usize) {
    for shift in (0..count).rev() {
        bits.push(((value >> shift) & 1) != 0);
    }
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut result = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            result ^= a;
        }
        let carry = (a & 0x80) != 0;
        a <<= 1;
        if carry {
            // Primitive polynomial x^8 + x^4 + x^3 + x^2 + 1 (0x11D).
            a ^= 0x1D;
        }
        b >>= 1;
    }
    result
}

fn reed_solomon(data: &[u8], ec_len: usize) -> Vec<u8> {
    // Generator polynomial: product of (x - alpha^i) for i in 0..ec_len, stored without leading 1.
    let mut poly = vec![0u8; ec_len];
    poly[ec_len - 1] = 1;
    let mut root = 1u8;
    for _ in 0..ec_len {
        for j in 0..ec_len {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < ec_len {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 2);
    }

    let mut rem = vec![0u8; ec_len];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.copy_within(1.., 0);
        rem[ec_len - 1] = 0;
        for (r, &g) in rem.iter_mut().zip(&poly) {
            *r ^= gf_mul(g, factor);
        }
    }
    rem
}

fn draw_function_patterns(
    size: usize,
    align_center: Option<usize>,
    grid: &mut [bool],
    reserved: &mut [bool],
) {
    let set = |x: usize, y: usize, dark: bool, grid: &mut [bool], reserved: &mut [bool]| {
        grid[y * size + x] = dark;
        reserved[y * size + x] = true;
    };

    // Finder patterns (7x7) plus 1-module light separators.
    for (ox, oy) in [(0isize, 0isize), ((size - 7) as isize, 0), (0, (size - 7) as isize)] {
        for dy in -1isize..=7 {
            for dx in -1isize..=7 {
                let (x, y) = (ox + dx, oy + dy);
                if x < 0 || y < 0 || x >= size as isize || y >= size as isize {
                    continue;
                }
                let dist = (dx - 3).abs().max((dy - 3).abs());
                let dark = dist != 2 && dist != 4;
                set(x as usize, y as usize, dark, grid, reserved);
            }
        }
    }

    // Alignment pattern (5x5) for Versions 2-4.
    if let Some(c) = align_center {
        for dy in -2isize..=2 {
            for dx in -2isize..=2 {
                let dist = dx.abs().max(dy.abs());
                let dark = dist != 1;
                set((c as isize + dx) as usize, (c as isize + dy) as usize, dark, grid, reserved);
            }
        }
    }

    // Timing patterns on row 6 and column 6.
    for i in 8..(size - 8) {
        let dark = i.is_multiple_of(2);
        set(i, 6, dark, grid, reserved);
        set(6, i, dark, grid, reserved);
    }

    // Reserve format information strips and place the fixed dark module.
    for i in 0..9 {
        if i != 6 {
            reserved[8 * size + i] = true;
            reserved[i * size + 8] = true;
        }
    }
    for i in (size - 8)..size {
        reserved[8 * size + i] = true;
        reserved[i * size + 8] = true;
    }
    set(8, size - 8, true, grid, reserved);
}

fn place_codewords(size: usize, codewords: &[u8], grid: &mut [bool], reserved: &[bool]) {
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0usize;
    let mut upward = true;
    let mut right = (size - 1) as isize;
    while right >= 1 {
        if right == 6 {
            right -= 1;
        }
        for step in 0..size {
            let y = if upward { size - 1 - step } else { step };
            for dx in 0..2 {
                let x = (right - dx) as usize;
                let idx = y * size + x;
                if reserved[idx] {
                    continue;
                }
                let dark = if bit_idx < total_bits {
                    ((codewords[bit_idx / 8] >> (7 - (bit_idx % 8))) & 1) != 0
                } else {
                    false
                };
                grid[idx] = dark;
                bit_idx += 1;
            }
        }
        upward = !upward;
        right -= 2;
    }
}

fn apply_mask(size: usize, mask: u8, grid: &mut [bool], reserved: &[bool]) {
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if reserved[idx] {
                continue;
            }
            let flip = match mask {
                0 => (y + x).is_multiple_of(2),
                1 => y.is_multiple_of(2),
                2 => x.is_multiple_of(3),
                3 => (y + x).is_multiple_of(3),
                4 => (y / 2 + x / 3).is_multiple_of(2),
                5 => (y * x).is_multiple_of(2) && (y * x).is_multiple_of(3),
                6 => ((y * x) % 2 + (y * x) % 3).is_multiple_of(2),
                _ => ((y + x) % 2 + (y * x) % 3).is_multiple_of(2),
            };
            if flip {
                grid[idx] = !grid[idx];
            }
        }
    }
}

/// 15-bit BCH(15, 5) format word for ECC Level L (`0b01`) and `mask` (0..8), XOR 0x5412.
fn format_bits(mask: u8) -> u16 {
    let data = (0b01u16 << 3) | u16::from(mask & 7);
    let mut rem = data << 10;
    for shift in (0..5).rev() {
        if (rem & (1 << (shift + 10))) != 0 {
            rem ^= 0x537 << shift;
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

fn draw_format(size: usize, bits: u16, grid: &mut [bool]) {
    let bit = |i: u16| ((bits >> i) & 1) != 0;
    // Copy 1: around the top-left finder pattern.
    let copy1 = [
        (8, 0),
        (8, 1),
        (8, 2),
        (8, 3),
        (8, 4),
        (8, 5),
        (8, 7),
        (8, 8),
        (7, 8),
        (5, 8),
        (4, 8),
        (3, 8),
        (2, 8),
        (1, 8),
        (0, 8),
    ];
    for (i, (x, y)) in copy1.into_iter().enumerate() {
        grid[y * size + x] = bit(i as u16);
    }
    // Copy 2: bottom-left (bits 14..8) and top-right (bits 7..0).
    for i in 0..7 {
        grid[(size - 1 - i) * size + 8] = bit(14 - i as u16);
    }
    for i in 0..8 {
        grid[8 * size + (size - 8 + i)] = bit(7 - i as u16);
    }
}

fn penalty_score(size: usize, grid: &[bool]) -> u32 {
    let at = |x: usize, y: usize| grid[y * size + x];
    let mut score = 0u32;

    // Rule 1: runs of 5 or more same-color modules in rows and columns.
    for y in 0..size {
        let (mut run_color, mut run_len) = (at(0, y), 1u32);
        for x in 1..size {
            if at(x, y) == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    score += run_len - 2;
                }
                run_color = at(x, y);
                run_len = 1;
            }
        }
        if run_len >= 5 {
            score += run_len - 2;
        }
    }
    for x in 0..size {
        let (mut run_color, mut run_len) = (at(x, 0), 1u32);
        for y in 1..size {
            if at(x, y) == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    score += run_len - 2;
                }
                run_color = at(x, y);
                run_len = 1;
            }
        }
        if run_len >= 5 {
            score += run_len - 2;
        }
    }

    // Rule 2: 2x2 same-color blocks.
    for y in 0..(size - 1) {
        for x in 0..(size - 1) {
            let c = at(x, y);
            if c == at(x + 1, y) && c == at(x, y + 1) && c == at(x + 1, y + 1) {
                score += 3;
            }
        }
    }

    // Rule 4: balance of dark vs light modules.
    let dark = grid.iter().filter(|&&m| m).count() as i32;
    let total = (size * size) as i32;
    let k = ((dark * 20 - total * 10).abs() + total - 1) / total - 1;
    score += (k.max(0) as u32) * 10;

    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bits_match_iso_18004_table() {
        // Known ISO/IEC 18004 Table C.1 values for ECC Level L (masks 0..4).
        assert_eq!(format_bits(0), 0x77C4);
        assert_eq!(format_bits(1), 0x72F3);
        assert_eq!(format_bits(2), 0x7DAA);
        assert_eq!(format_bits(3), 0x789D);
    }

    #[test]
    fn reed_solomon_syndromes_are_zero() {
        for spec in VERSIONS {
            let payload = if spec.data_codewords < 27 {
                b"http://10.0.0.1".as_slice()
            } else {
                b"http://192.168.137.1:8899".as_slice()
            };
            let data = encode_data(payload, spec.data_codewords);
            let ec = reed_solomon(&data, spec.ec_codewords);
            let mut full = data;
            full.extend_from_slice(&ec);

            let mut alpha = 1u8;
            for _ in 0..spec.ec_codewords {
                let mut acc = 0u8;
                for &coeff in &full {
                    acc = gf_mul(acc, alpha) ^ coeff;
                }
                assert_eq!(acc, 0, "non-zero RS syndrome for size {}", spec.size);
                alpha = gf_mul(alpha, 2);
            }
        }
    }

    #[test]
    fn encodes_setup_urls_and_renders_rgba() {
        let qr = QrCode::encode("http://192.168.137.1:8899").unwrap();
        assert_eq!(qr.size(), 25); // Version 2 (25 bytes <= 32)
        // Top-left finder corners and center must be dark; separator must be light.
        assert!(qr.is_dark(0, 0) && qr.is_dark(3, 3) && qr.is_dark(6, 6));
        assert!(!qr.is_dark(7, 0) && !qr.is_dark(0, 7));
        // Fixed dark module at (8, size - 8).
        assert!(qr.is_dark(8, qr.size() - 8));

        let (w, h, rgba) = qr.to_rgba(4);
        assert_eq!((w, h), (132, 132));
        assert_eq!(rgba.len(), (w * h * 4) as usize);

        let pac_qr = QrCode::encode("http://192.168.137.1:8899/proxy.pac").unwrap();
        assert_eq!(pac_qr.size(), 29); // Version 3 (35 bytes <= 53)
        assert!(QrCode::encode("").is_none());
        assert!(QrCode::encode(&"a".repeat(79)).is_none());
    }
}
