//! PE files (EFI programs, unified kernel images) as their headers lay them out.

/// Where the PE32+ file `b` ends, as uboot-shim finds it (psboot's uefi/, pe_end): its last section or its
/// signature, the headers in its first page. None for another file, or one whose headers are not there.
pub fn end(b: &[u8]) -> Option<usize> {
    let u16 = |at: usize| Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize);
    let u32 = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize);
    let pe = u32(0x3c)?;
    if u16(0)? != 0x5a4d || pe + 0x108 > 0x1000 || u32(pe)? != 0x4550 || u16(pe + 0x18)? != 0x20b {
        return None;
    }
    let (n, opt) = (u16(pe + 6)?, u16(pe + 0x14)?);
    let sections = pe + 0x18 + opt;
    if sections + n * 40 > 0x1000 {
        return None;
    }
    let signature = if opt >= 0x98 { u32(pe + 0x18 + 0x90)? + u32(pe + 0x18 + 0x94)? } else { 0 };
    (0..n).try_fold(signature, |end, i| {
        let s = sections + i * 40;
        Some(end.max(u32(s + 20)? + u32(s + 16)?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_a_pe_file() {
        // An EFI binary whose one section ends it.
        let mut uki = vec![9; 0x1235];
        uki[..0x200].fill(0);
        uki[..2].copy_from_slice(b"MZ");
        uki[0x3c] = 0x40;
        uki[0x40..0x44].copy_from_slice(b"PE\0\0");
        (uki[0x46], uki[0x54]) = (1, 0xf0);
        uki[0x58..0x5a].copy_from_slice(&[0x0b, 2]);
        uki[0x158..0x160].copy_from_slice(&[0x35, 0x10, 0, 0, 0, 2, 0, 0]);
        assert_eq!(end(&uki), Some(uki.len()));
        assert_eq!(end(&[&uki[..], b"more"].concat()), Some(uki.len()), "what follows is not its own");
        assert_eq!(end(&uki[..0x150]), None);
        assert_eq!(end(b"MZ"), None);
        // Its signature, when that is further.
        uki[0x58 + 0x90..0x58 + 0x98].copy_from_slice(&[0x40, 0x12, 0, 0, 0x10, 0, 0, 0]);
        assert_eq!(end(&uki), Some(0x1250));
        // A PE32 file, and a section table past the first page.
        uki[0x58] = 0x0b;
        uki[0x59] = 1;
        assert_eq!(end(&uki), None);
        uki[0x59] = 2;
        uki[0x46] = 99;
        assert_eq!(end(&uki), None);
    }
}
