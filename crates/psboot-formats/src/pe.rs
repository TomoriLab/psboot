//! PE files (EFI programs, unified kernel images) as their headers lay them out.
use std::io;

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

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("not a UKI: {what}"))
}

/// The section that holds psbootctl, gzipped. A UKI [`build`] makes with it is a shell script too, which puts
/// psbootctl in /usr/local/bin (as root, else ~/.local/bin, or PSBOOTCTL_DIR) and runs it.
pub const CTL: &str = ".psbctl";

/// How such a UKI starts: a shell sees an assignment whose quote takes in the DOS header.
const SH: &[u8] = b"MZqFpD='\n";

/// What follows the DOS header of such a UKI: the quote closed, and a line that runs the script at `at`, `len`
/// bytes, which is after the section table. U-Boot copies only as much of the headers as there is with the PE
/// header at 0x40, so that cannot move far.
fn boot(at: usize, len: usize) -> String {
    format!("'\neval \"$(head -c{:<5} \"$0\"|tail -c{len:<4})\";exit 1\n", at + len)
}

/// The script that puts psbootctl (gzipped, at `at`, `len` bytes) in place and runs it.
fn script(at: usize, len: usize) -> String {
    format!(
        "d=${{PSBOOTCTL_DIR:-/usr/local/bin}};[ \"$(id -u)\" = 0 ]||d=${{PSBOOTCTL_DIR:-$HOME/.local/bin}};t=$d/.psbootctl.$$\n\
         mkdir -p \"$d\"&&tail -c+{:<10} \"$0\"|head -c{len:<10}|gzip -dc>\"$t\"&&chmod 755 \"$t\"&&\
         mv -f \"$t\" \"$d/psbootctl\"&&PSBOOT_EFI=$0 exec \"$d/psbootctl\" \"$@\"\n\
         rm -f \"$t\";echo \"psboot: psbootctl was not put in $d\" >&2;exit 1\n",
        at + 1
    )
}

/// `stub` with its PE header after room for [`boot`], room in its headers for `more` sections and then for
/// [`script`], and where that goes.
fn rehead(stub: &[u8], more: usize) -> io::Result<(Vec<u8>, usize)> {
    let field = |i: usize| stub.get(i..i + 4).map(|_| u32_at(stub, i) as usize).ok_or_else(|| bad("short stub"));
    let pe = field(0x3c)?;
    if stub.get(pe..pe + 24).is_none_or(|h| &h[..4] != b"PE\0\0") {
        return Err(bad("stub is not a PE32+ file"));
    }
    let (count, opt, optsz) = (u16_at(stub, pe + 6) as usize, pe + 24, u16_at(stub, pe + 20) as usize);
    let end = opt + optsz + count * 40;
    let (falign, headers) = (field(opt + 36)?, field(opt + 60)?);
    let to = (0x40 + boot(0, 0).len()).next_multiple_of(8);
    let sh = to + end - pe + more * 40;
    let size = (sh + script(0, 0).len()).next_multiple_of(falign.max(1)).max(headers);
    let first =
        (0..count).map(|i| field(end - (count - i) * 40 + 12)).try_fold(usize::MAX, |m, v| v.map(|v| m.min(v)))?;
    // U-Boot copies the DOS header, NT headers and section table from where they are with the PE header at 0x40;
    // the uboot-shim looks for the end of a PE file in its first page.
    if to + 24 > 0x40 + 264 || end > headers || size > first || size > 0x1000 || stub.len() < headers {
        return Err(bad("no room for psbootctl's script in the stub's headers"));
    }
    let shift = (size - headers) as u32;
    let mut out = vec![0; size];
    out[..SH.len()].copy_from_slice(SH);
    out[0x3c..0x40].copy_from_slice(&(to as u32).to_le_bytes());
    out[to..to + end - pe].copy_from_slice(&stub[pe..end]);
    let (opt, table) = (to + 24, to + end - pe - count * 40);
    out[opt + 60..opt + 64].copy_from_slice(&(size as u32).to_le_bytes());
    let moved = |at: usize, out: &mut Vec<u8>| {
        let v = u32_at(out, at);
        if v != 0 {
            out[at..at + 4].copy_from_slice(&(v + shift).to_le_bytes());
        }
    };
    for s in (0..count).map(|i| table + i * 40) {
        moved(s + 20, &mut out);
    }
    out.extend_from_slice(&stub[headers..]);
    // The debug directory's entries name their data by file offset too.
    let (rva, len) = match optsz >= 168 {
        true => (u32_at(&out, opt + 160) as usize, u32_at(&out, opt + 164) as usize),
        false => (0, 0),
    };
    let sect = (0..count).map(|i| table + i * 40).find(|&s| {
        let va = u32_at(&out, s + 12) as usize;
        rva >= va && rva + len <= va + u32_at(&out, s + 16) as usize
    });
    if let Some(s) = sect.filter(|_| len > 0) {
        let at = rva - u32_at(&out, s + 12) as usize + u32_at(&out, s + 20) as usize;
        for e in (at..(at + len).min(out.len().saturating_sub(27))).step_by(28) {
            moved(e + 24, &mut out);
        }
    }
    Ok((out, sh))
}

/// A UKI: `stub` (a PE32+ EFI application, unsigned) with `parts` as sections after its own, as ukify lays them out;
/// with [`CTL`] a shell script too.
pub fn build(stub: &[u8], parts: &[(&str, &[u8])]) -> io::Result<Vec<u8>> {
    let ctl = parts.iter().any(|(n, _)| *n == CTL);
    let (moved, sh) = if ctl { rehead(stub, parts.len())? } else { (vec![], 0) };
    let stub = if ctl { &moved[..] } else { stub };
    let field = |i: usize| stub.get(i..i + 4).map(|_| u32_at(stub, i) as usize).ok_or_else(|| bad("short stub"));
    let pe = field(0x3c)?;
    if stub.get(pe..pe + 4) != Some(b"PE\0\0") || stub.get(pe + 24..pe + 26) != Some(&[0x0b, 2]) {
        return Err(bad("stub is not a PE32+ file"));
    }
    let (count, opt) = (u16_at(stub, pe + 6) as usize, pe + 24);
    let table = opt + u16_at(stub, pe + 20) as usize;
    let (salign, falign, headers) = (field(opt + 32)?, field(opt + 36)?, field(opt + 60)?);
    // Up to the security directory (its certificates), which must be empty.
    if table < opt + 152 || salign == 0 || falign == 0 {
        return Err(bad("stub's optional header is short, or has no alignment"));
    }
    if table + (count + parts.len()) * 40 > headers || field(opt + 144)? != 0 {
        return Err(bad("no room in the stub's headers, or the stub is signed"));
    }
    let sections = u16::try_from(count + parts.len()).map_err(|_| bad("too many sections"))?;
    let (mut va, mut raw) = (0, 0);
    for s in (0..count).map(|i| table + i * 40) {
        va = va.max(field(s + 12)? + field(s + 8)?);
        raw = raw.max(field(s + 20)? + field(s + 16)?);
    }
    let mut out = stub.get(..raw.max(headers)).ok_or_else(|| bad("stub shorter than its headers say"))?.to_vec();
    let mut ctl_at = None;
    for (i, (name, data)) in parts.iter().enumerate() {
        let s = table + (count + i) * 40;
        va = va.next_multiple_of(salign);
        let at = out.len().next_multiple_of(falign);
        let size = data.len().next_multiple_of(falign);
        out[s..s + 40].fill(0);
        out[s..s + name.len().min(8)].copy_from_slice(&name.as_bytes()[..name.len().min(8)]);
        for (o, v) in [(8, data.len()), (12, va), (16, size), (20, at), (36, 0x4000_0040)] {
            out[s + o..s + o + 4].copy_from_slice(&u32::try_from(v).map_err(|_| bad("too big"))?.to_le_bytes());
        }
        out.resize(at, 0);
        out.extend_from_slice(data);
        out.resize(at + size, 0);
        if *name == CTL {
            ctl_at = Some((at, data.len()));
        }
        va += data.len();
    }
    out[pe + 6..pe + 8].copy_from_slice(&sections.to_le_bytes());
    let image = u32::try_from(va.next_multiple_of(salign)).map_err(|_| bad("too big"))?;
    out[opt + 56..opt + 60].copy_from_slice(&image.to_le_bytes());
    out[opt + 64..opt + 68].fill(0);
    if let Some((at, len)) = ctl_at {
        let s = script(at, len);
        out[sh..sh + s.len()].copy_from_slice(s.as_bytes());
        let b = boot(sh, s.len());
        out[0x40..0x40 + b.len()].copy_from_slice(b.as_bytes());
    }
    Ok(out)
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
