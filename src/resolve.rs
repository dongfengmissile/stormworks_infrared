//! Runtime PE64 section, MSVC RTTI vtable, IAT, GLEW, and masked byte-pattern resolution.
//!
//! Platform-independent: works identically against a live mapped Windows module (`from_loaded`)
//! and raw PE file bytes on disk (`from_file`) so resolution can be verified in host tests.

use std::slice;

pub struct Section<'a> {
    pub name: [u8; 8],
    pub va: usize,
    pub vsz: usize,
    pub bytes: &'a [u8],
}

pub struct PeImage<'a> {
    secs: Vec<Section<'a>>,
    /// Base subtracted from 64-bit pointers stored in `.rdata` (live load base in memory,
    /// or `OptionalHeader.ImageBase` for an unmapped file on disk).
    ptr_base: usize,
    /// Import directory `(va, size)` from PE DataDirectory[1].
    import_dir: (usize, usize),
}

impl<'a> PeImage<'a> {
    /// Parses a PE64 image already mapped into memory at `base`.
    ///
    /// # Safety
    /// `base` must point to a valid mapped PE64 module that stays mapped for `'a`.
    pub unsafe fn from_loaded(base: usize) -> Option<Self> {
        let hdr = slice::from_raw_parts(base as *const u8, 0x1000);
        let (nsec, sec_off, _, import_dir) = parse_nt_headers(hdr)?;
        let table_end = sec_off.checked_add(nsec.checked_mul(40)?)?;
        let full_hdr = slice::from_raw_parts(base as *const u8, table_end);
        let mut secs = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let s = &full_hdr[sec_off + i * 40..sec_off + (i + 1) * 40];
            let name: [u8; 8] = s[0..8].try_into().ok()?;
            let vsz = u32::from_le_bytes(s[8..12].try_into().ok()?) as usize;
            let va = u32::from_le_bytes(s[12..16].try_into().ok()?) as usize;
            if va != 0 && vsz != 0 {
                let bytes = slice::from_raw_parts((base + va) as *const u8, vsz);
                secs.push(Section { name, va, vsz, bytes });
            }
        }
        Some(Self { secs, ptr_base: base, import_dir })
    }

    /// Parses a raw PE64 file from disk (used by offline verification tests and clean on-disk scans).
    pub fn from_file(data: &'a [u8]) -> Option<Self> {
        let (nsec, sec_off, image_base, import_dir) = parse_nt_headers(data)?;
        let table_end = sec_off.checked_add(nsec.checked_mul(40)?)?;
        if table_end > data.len() {
            return None;
        }
        let mut secs = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let s = &data[sec_off + i * 40..sec_off + (i + 1) * 40];
            let name: [u8; 8] = s[0..8].try_into().ok()?;
            let vsz = u32::from_le_bytes(s[8..12].try_into().ok()?) as usize;
            let va = u32::from_le_bytes(s[12..16].try_into().ok()?) as usize;
            let rsz = u32::from_le_bytes(s[16..20].try_into().ok()?) as usize;
            let raw = u32::from_le_bytes(s[20..24].try_into().ok()?) as usize;
            let end = raw.checked_add(rsz)?.min(data.len());
            if va != 0 && raw < end {
                secs.push(Section { name, va, vsz, bytes: &data[raw..end] });
            }
        }
        Some(Self { secs, ptr_base: image_base, import_dir })
    }

    pub fn section(&self, name: &[u8]) -> Option<&Section<'a>> {
        self.secs.iter().find(|s| s.name.split(|&b| b == 0).next().unwrap_or(&[]) == name)
    }

    pub fn in_section(&self, name: &[u8], rva: usize) -> bool {
        self.section(name).is_some_and(|s| rva >= s.va && rva < s.va + s.vsz.max(s.bytes.len()))
    }

    pub fn rva_bytes(&self, rva: usize, len: usize) -> Option<&'a [u8]> {
        for s in &self.secs {
            if rva >= s.va {
                let off = rva - s.va;
                if let Some(end) = off.checked_add(len) {
                    if end <= s.bytes.len() {
                        return Some(&s.bytes[off..end]);
                    }
                }
            }
        }
        None
    }

    pub fn read_u32(&self, rva: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.rva_bytes(rva, 4)?.try_into().ok()?))
    }

    pub fn read_i32(&self, rva: usize) -> Option<i32> {
        Some(i32::from_le_bytes(self.rva_bytes(rva, 4)?.try_into().ok()?))
    }

    pub fn read_u64(&self, rva: usize) -> Option<u64> {
        Some(u64::from_le_bytes(self.rva_bytes(rva, 8)?.try_into().ok()?))
    }

    /// Reads a 64-bit absolute pointer stored at `rva` and converts it to an RVA.
    pub fn read_ptr_rva(&self, rva: usize) -> Option<usize> {
        let ptr = self.read_u64(rva)? as usize;
        ptr.checked_sub(self.ptr_base)
    }

    pub fn cstr(&self, rva: usize) -> Option<&'a [u8]> {
        for s in &self.secs {
            if rva >= s.va && rva < s.va + s.bytes.len() {
                let slice = &s.bytes[rva - s.va..];
                let cap = slice.len().min(256);
                let nul = slice[..cap].iter().position(|&b| b == 0)?;
                return Some(&slice[..nul]);
            }
        }
        None
    }

    /// Resolves a RIP-relative 32-bit signed displacement located at `disp_rva`.
    pub fn rip_target(&self, disp_rva: usize) -> Option<usize> {
        let disp = self.read_i32(disp_rva)? as isize;
        Some(disp_rva.wrapping_add(4).wrapping_add(disp as usize))
    }

    /// Finds the unique MSVC x64 vtable RVA for `class_name` (e.g. `b".?AUfoo@@"`) and
    /// CompleteObjectLocator `col_offset` (0 for primary vtable).
    pub fn find_vtable(&self, class_name: &[u8], col_offset: u32) -> Option<usize> {
        let rdata = self.section(b".rdata")?;
        let d = rdata.bytes;
        let mut cols = Vec::new();
        let mut off = 0usize;
        while off + 24 <= d.len() {
            let sig = u32::from_le_bytes(d[off..off + 4].try_into().unwrap());
            if sig == 1 {
                let c_off = u32::from_le_bytes(d[off + 4..off + 8].try_into().unwrap());
                let td = u32::from_le_bytes(d[off + 12..off + 16].try_into().unwrap()) as usize;
                let self_rva = u32::from_le_bytes(d[off + 20..off + 24].try_into().unwrap()) as usize;
                let rva = rdata.va + off;
                if c_off == col_offset
                    && self_rva == rva
                    && self.in_section(b".data", td)
                    && self.cstr(td + 0x10) == Some(class_name)
                {
                    cols.push(rva);
                }
            }
            off += 4;
        }
        if cols.is_empty() {
            return None;
        }
        let mut vtables = Vec::new();
        let mut q = 0usize;
        while q + 8 <= d.len() {
            let val = u64::from_le_bytes(d[q..q + 8].try_into().unwrap()) as usize;
            if let Some(rva) = val.checked_sub(self.ptr_base) {
                if cols.contains(&rva) {
                    vtables.push(rdata.va + q + 8);
                }
            }
            q += 8;
        }
        (vtables.len() == 1).then(|| vtables[0])
    }

    /// Reads vtable slot `slot` of a vtable at `vt_rva`, verifying it points into `.text`.
    pub fn vtable_slot(&self, vt_rva: usize, slot: usize) -> Option<usize> {
        let rva = self.read_ptr_rva(vt_rva + slot * 8)?;
        self.in_section(b".text", rva).then_some(rva)
    }

    /// Finds an IAT slot RVA for `dll_lower` (case-insensitive) and `func_name`.
    pub fn find_iat_slot(&self, dll_lower: &[u8], func_name: &[u8]) -> Option<usize> {
        let (mut desc_rva, _) = self.import_dir;
        if desc_rva == 0 {
            return None;
        }
        loop {
            let oft = self.read_u32(desc_rva)? as usize;
            let name_rva = self.read_u32(desc_rva + 12)? as usize;
            let ft = self.read_u32(desc_rva + 16)? as usize;
            if ft == 0 {
                return None;
            }
            desc_rva += 20;
            let dll = self.cstr(name_rva)?;
            if !dll.eq_ignore_ascii_case(dll_lower) {
                continue;
            }
            let thunk = if oft != 0 { oft } else { ft };
            let mut idx = 0usize;
            loop {
                let entry = self.read_u64(thunk + idx * 8)?;
                if entry == 0 {
                    break;
                }
                if (entry >> 63) == 0 {
                    let hint_name = (entry & 0x7fff_ffff) as usize;
                    if self.cstr(hint_name + 2) == Some(func_name) {
                        return Some(ft + idx * 8);
                    }
                }
                idx += 1;
            }
        }
    }

    /// Finds a GLEW function-pointer slot RVA by locating `lea rcx/rdx, ["glName"]; ...; mov [slot], rax`.
    pub fn find_glew_slot(&self, gl_name: &[u8]) -> Option<usize> {
        let rdata = self.section(b".rdata")?;
        let text = self.section(b".text")?;
        let mut needle = Vec::with_capacity(gl_name.len() + 2);
        needle.push(0);
        needle.extend_from_slice(gl_name);
        needle.push(0);
        let pos = rdata.bytes.windows(needle.len()).position(|w| w == needle.as_slice())?;
        let str_rva = rdata.va + pos + 1;
        let d = text.bytes;
        for i in 0..d.len().saturating_sub(48) {
            if d[i] == 0x48 && d[i + 1] == 0x8D && (d[i + 2] == 0x0D || d[i + 2] == 0x15) {
                let disp = i32::from_le_bytes(d[i + 3..i + 7].try_into().unwrap()) as isize;
                let tgt = (text.va + i + 7).wrapping_add(disp as usize);
                if tgt == str_rva {
                    for k in (i + 7)..(i + 48).min(d.len() - 7) {
                        if d[k] == 0x48 && d[k + 1] == 0x89 && d[k + 2] == 0x05 {
                            let sdisp = i32::from_le_bytes(d[k + 3..k + 7].try_into().unwrap()) as isize;
                            let slot = (text.va + k + 7).wrapping_add(sdisp as usize);
                            if self.in_section(b".data", slot) {
                                return Some(slot);
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// Single-pass 2-byte-bucketed batch scan over `.text` for many masked AOB patterns at once.
    pub fn find_batch(&self, pats: &[Vec<Option<u8>>]) -> Vec<Vec<usize>> {
        let mut out = vec![Vec::new(); pats.len()];
        let Some(text) = self.section(b".text") else { return out };
        let hay = text.bytes;
        let mut buckets: Vec<Vec<(usize, usize, u8)>> = vec![Vec::new(); 256];
        let mut fallback = Vec::new();
        for (idx, pat) in pats.iter().enumerate() {
            if pat.is_empty() || hay.len() < pat.len() {
                continue;
            }
            let pair = pat.windows(2).enumerate().find_map(|(k, w)| match (w[0], w[1]) {
                (Some(b0), Some(b1)) => Some((k, b0, b1)),
                _ => None,
            });
            if let Some((k, b0, b1)) = pair {
                buckets[b0 as usize].push((idx, k, b1));
            } else {
                fallback.push(idx);
            }
        }
        for i in 0..hay.len().saturating_sub(1) {
            let b0 = hay[i];
            let list = &buckets[b0 as usize];
            if list.is_empty() {
                continue;
            }
            let b1 = hay[i + 1];
            for &(pat_idx, anchor_off, want_b1) in list {
                if b1 != want_b1 || i < anchor_off {
                    continue;
                }
                let start = i - anchor_off;
                let pat = &pats[pat_idx];
                if start + pat.len() > hay.len() {
                    continue;
                }
                let mut ok = true;
                for (k, &want) in pat.iter().enumerate() {
                    if let Some(wb) = want {
                        if hay[start + k] != wb {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    out[pat_idx].push(text.va + start);
                }
            }
        }
        for idx in fallback {
            out[idx] = find_in_slice(text.va, hay, &pats[idx]);
        }
        out
    }

    pub fn find_in_range(&self, start: usize, len: usize, pat: &[Option<u8>]) -> Vec<usize> {
        let Some(bytes) = self.rva_bytes(start, len) else { return Vec::new() };
        find_in_slice(start, bytes, pat)
    }

    /// Scans `start..start+len` for `0xE8 rel32` calls whose target is inside `.text`,
    /// returning `(call_site_rva, target_rva)`.
    pub fn find_calls(&self, start: usize, len: usize) -> Vec<(usize, usize)> {
        let Some(bytes) = self.rva_bytes(start, len) else { return Vec::new() };
        let mut out = Vec::new();
        for i in 0..bytes.len().saturating_sub(5) {
            if bytes[i] == 0xE8 {
                let disp = i32::from_le_bytes(bytes[i + 1..i + 5].try_into().unwrap()) as isize;
                let tgt = (start + i + 5).wrapping_add(disp as usize);
                if self.in_section(b".text", tgt) {
                    out.push((start + i, tgt));
                }
            }
        }
        out
    }

    /// Scans `start..start+len` for `FF 15 rel32` indirect calls (`call qword ptr [rip+disp32]`)
    /// whose target equals `want_slot`.
    pub fn find_indirect_calls_to(&self, start: usize, len: usize, want_slot: usize) -> Vec<usize> {
        let Some(bytes) = self.rva_bytes(start, len) else { return Vec::new() };
        let mut out = Vec::new();
        for i in 0..bytes.len().saturating_sub(6) {
            if bytes[i] == 0xFF && bytes[i + 1] == 0x15 {
                let disp = i32::from_le_bytes(bytes[i + 2..i + 6].try_into().unwrap()) as isize;
                let tgt = (start + i + 6).wrapping_add(disp as usize);
                if tgt == want_slot {
                    out.push(start + i);
                }
            }
        }
        out
    }

    /// Binary-searches `.pdata` for `begin == start_rva`, then walks forward while the next
    /// entry's `begin == cur_end` (handling MSVC shrink-wrapped functions), returning `cur_end`.
    pub fn pdata_contiguous_end(&self, start_rva: usize) -> Option<usize> {
        let pdata = self.section(b".pdata")?;
        let count = pdata.bytes.len() / 12;
        if count == 0 {
            return None;
        }
        let entry = |idx: usize| -> (usize, usize) {
            let off = idx * 12;
            let b = u32::from_le_bytes(pdata.bytes[off..off + 4].try_into().unwrap()) as usize;
            let e = u32::from_le_bytes(pdata.bytes[off + 4..off + 8].try_into().unwrap()) as usize;
            (b, e)
        };
        let mut lo = 0usize;
        let mut hi = count;
        let mut found = None;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let (b, _) = entry(mid);
            if b < start_rva {
                lo = mid + 1;
            } else if b > start_rva {
                hi = mid;
            } else {
                found = Some(mid);
                break;
            }
        }
        let mut idx = found?;
        let (_, mut cur_end) = entry(idx);
        while idx + 1 < count {
            let (next_b, next_e) = entry(idx + 1);
            if next_b == cur_end {
                cur_end = next_e;
                idx += 1;
            } else {
                break;
            }
        }
        Some(cur_end)
    }
}

/// Parses a space-separated masked signature like `"48 89 5C ?? ?? 48 83 EC 20"`.
pub fn parse_sig(s: &str) -> Vec<Option<u8>> {
    s.split_whitespace()
        .map(|tok| if tok == "??" || tok == "?" { None } else { u8::from_str_radix(tok, 16).ok() })
        .collect()
}

fn parse_nt_headers(data: &[u8]) -> Option<(usize, usize, usize, (usize, usize))> {
    if data.len() < 0x40 || &data[0..2] != b"MZ" {
        return None;
    }
    let e_lfanew = u32::from_le_bytes(data[0x3c..0x40].try_into().ok()?) as usize;
    let opt = e_lfanew.checked_add(24)?;
    if data.len() < opt + 128 || &data[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return None;
    }
    let magic = u16::from_le_bytes(data[opt..opt + 2].try_into().ok()?);
    if magic != 0x20b {
        return None; // PE32+ only
    }
    let nsec = u16::from_le_bytes(data[e_lfanew + 6..e_lfanew + 8].try_into().ok()?) as usize;
    let opt_size = u16::from_le_bytes(data[e_lfanew + 20..e_lfanew + 22].try_into().ok()?) as usize;
    let image_base = u64::from_le_bytes(data[opt + 24..opt + 32].try_into().ok()?) as usize;
    let imp_va = u32::from_le_bytes(data[opt + 112 + 8..opt + 112 + 12].try_into().ok()?) as usize;
    let imp_sz = u32::from_le_bytes(data[opt + 112 + 12..opt + 112 + 16].try_into().ok()?) as usize;
    Some((nsec, opt.checked_add(opt_size)?, image_base, (imp_va, imp_sz)))
}

fn find_in_slice(base_va: usize, hay: &[u8], pat: &[Option<u8>]) -> Vec<usize> {
    if pat.is_empty() || hay.len() < pat.len() {
        return Vec::new();
    }
    let Some((anchor_idx, anchor_byte)) = pat.iter().enumerate().find_map(|(i, &b)| b.map(|v| (i, v))) else {
        return Vec::new();
    };
    let last = hay.len() - pat.len();
    let mut hits = Vec::new();
    for i in 0..=last {
        if hay[i + anchor_idx] == anchor_byte {
            let mut ok = true;
            for (k, &want) in pat.iter().enumerate() {
                if let Some(wb) = want {
                    if hay[i + k] != wb {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                hits.push(base_va + i);
            }
        }
    }
    hits
}
