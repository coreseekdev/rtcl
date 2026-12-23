//! Stored (uncompressed) ZIP writer shared by `zipfs` (runtime custom
//! stdlib overrides) and `build.rs` (build-time AOT stdlib container).
//! Pure std — no crate deps — so the build script can `#[path]`-include it.

const fn crc_tables() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut k = 1;
    while k < 8 {
        let mut i = 0;
        while i < 256 {
            let prev = t[k - 1][i];
            t[k][i] = (prev >> 8) ^ t[0][(prev & 0xff) as usize];
            i += 1;
        }
        k += 1;
    }
    t
}
static CRC_TABLES: [[u32; 256]; 8] = crc_tables();

fn crc32(data: &[u8], seed: u32) -> u32 {
    let t = &CRC_TABLES;
    let mut crc = !seed;
    let mut it = data.chunks_exact(8);
    for c in &mut it {
        crc ^= u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        crc = t[7][(crc & 0xff) as usize]
            ^ t[6][((crc >> 8) & 0xff) as usize]
            ^ t[5][((crc >> 16) & 0xff) as usize]
            ^ t[4][(crc >> 24) as usize]
            ^ t[3][c[4] as usize]
            ^ t[2][c[5] as usize]
            ^ t[1][c[6] as usize]
            ^ t[0][c[7] as usize];
    }
    for &b in it.remainder() {
        crc = t[0][((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

/// Build a simple stored ZIP appended to `out` (first byte = zip start).
/// Offsets are recorded relative to `out.len()` at entry (`data_start`), so a
/// prefix (the 64-byte zipfs image header) can sit in front without a second
/// copy of the payload.
pub fn build_stored_zip_into(out: &mut Vec<u8>, entries: &[(String, &[u8])]) {
    let data_start = out.len();
    let mut recs: Vec<(String, u32, usize, usize)> = Vec::with_capacity(entries.len());
    for (name, data) in entries {
        let crc = crc32(data, 0);
        let header_pos = out.len() - data_start;
        let mut h = [0u8; 30];
        h[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
        h[4..6].copy_from_slice(&20u16.to_le_bytes());
        h[6..8].copy_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
        h[14..18].copy_from_slice(&crc.to_le_bytes());
        h[18..22].copy_from_slice(&(data.len() as u32).to_le_bytes());
        h[22..26].copy_from_slice(&(data.len() as u32).to_le_bytes());
        h[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        recs.push((name.clone(), crc, data.len(), header_pos));
    }
    let dir_start = out.len() - data_start;
    for (name, crc, size, header_pos) in &recs {
        let nb = name.as_bytes();
        let mut h = [0u8; 46];
        h[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
        h[4..6].copy_from_slice(&20u16.to_le_bytes());
        h[6..8].copy_from_slice(&20u16.to_le_bytes());
        h[8..10].copy_from_slice(&0x0800u16.to_le_bytes());
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h[20..24].copy_from_slice(&(*size as u32).to_le_bytes());
        h[24..28].copy_from_slice(&(*size as u32).to_le_bytes());
        h[28..30].copy_from_slice(&(nb.len() as u16).to_le_bytes());
        h[42..46].copy_from_slice(&(*header_pos as u32).to_le_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(nb);
    }
    let dir_size = (out.len() - data_start - dir_start) as u32;
    let count = recs.len() as u16;
    let mut h = [0u8; 22];
    h[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
    h[8..10].copy_from_slice(&count.to_le_bytes());
    h[10..12].copy_from_slice(&count.to_le_bytes());
    h[12..16].copy_from_slice(&dir_size.to_le_bytes());
    h[16..20].copy_from_slice(&(dir_start as u32).to_le_bytes());
    out.extend_from_slice(&h);
}

/// Build a ZIP appended to `out` with optional per-entry raw-DEFLATE payloads
/// (`Some(compressed)` selects method 8; `None` = stored method 0). Offsets
/// are relative to the zip start, so a prefix can sit in front.
pub fn build_zip_into(out: &mut Vec<u8>, entries: &[(String, &[u8], Option<Vec<u8>>)]) {
    let data_start = out.len();
    // (name, crc, comp_size, uncomp_size, method, header_pos)
    let mut recs: Vec<(String, u32, usize, usize, u16, usize)> = Vec::with_capacity(entries.len());
    for (name, data, comp) in entries {
        let crc = crc32(data, 0);
        let method: u16 = if comp.is_some() { 8 } else { 0 };
        let payload: &[u8] = comp.as_deref().unwrap_or(data);
        let header_pos = out.len() - data_start;
        let mut h = [0u8; 30];
        h[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
        h[4..6].copy_from_slice(&20u16.to_le_bytes());
        h[6..8].copy_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
        h[8..10].copy_from_slice(&method.to_le_bytes());
        h[14..18].copy_from_slice(&crc.to_le_bytes());
        h[18..22].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        h[22..26].copy_from_slice(&(data.len() as u32).to_le_bytes());
        h[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(payload);
        recs.push((
            name.clone(),
            crc,
            payload.len(),
            data.len(),
            method,
            header_pos,
        ));
    }
    let dir_start = out.len() - data_start;
    for (name, crc, csize, usize_, method, header_pos) in &recs {
        let nb = name.as_bytes();
        let mut h = [0u8; 46];
        h[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
        h[4..6].copy_from_slice(&20u16.to_le_bytes());
        h[6..8].copy_from_slice(&20u16.to_le_bytes());
        h[8..10].copy_from_slice(&0x0800u16.to_le_bytes());
        h[10..12].copy_from_slice(&method.to_le_bytes());
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h[20..24].copy_from_slice(&(*csize as u32).to_le_bytes());
        h[24..28].copy_from_slice(&(*usize_ as u32).to_le_bytes());
        h[28..30].copy_from_slice(&(nb.len() as u16).to_le_bytes());
        h[42..46].copy_from_slice(&(*header_pos as u32).to_le_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(nb);
    }
    let dir_size = (out.len() - data_start - dir_start) as u32;
    let count = recs.len() as u16;
    let mut h = [0u8; 22];
    h[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
    h[8..10].copy_from_slice(&count.to_le_bytes());
    h[10..12].copy_from_slice(&count.to_le_bytes());
    h[12..16].copy_from_slice(&dir_size.to_le_bytes());
    h[16..20].copy_from_slice(&(dir_start as u32).to_le_bytes());
    out.extend_from_slice(&h);
}
