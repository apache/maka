//! The versions a Linux executable needs of its shared libraries
//! (`.gnu.version_r`, what `readelf -V` prints): `ld.so` refuses to start it
//! where a library lacks one of them, however little the app uses of it.

use std::ops::Range;

const SHT_DYNSYM: usize = 11;
const SHT_GNU_VERNEED: usize = 0x6fff_fffe;
const SHT_GNU_VERSYM: usize = 0x6fff_ffff;
/// `vna_flags`: `ld.so` starts the executable without the version, and the
/// symbols it wants of it are absent.
const VER_FLG_WEAK: usize = 0x2;

/// A 64-bit little-endian ELF file, all NSH packages.
#[derive(Clone, Copy)]
struct Elf<'a>(&'a [u8]);

impl<'a> Elf<'a> {
    /// The bytes of the field at `offset` of what starts at `base`.
    fn field<const N: usize>(self, base: usize, offset: usize) -> Option<[u8; N]> {
        let at = base.checked_add(offset)?;
        self.0.get(at..at.checked_add(N)?)?.try_into().ok()
    }

    fn half(self, base: usize, offset: usize) -> Option<usize> {
        Some(u16::from_le_bytes(self.field(base, offset)?).into())
    }

    fn word(self, base: usize, offset: usize) -> Option<usize> {
        usize::try_from(u32::from_le_bytes(self.field(base, offset)?)).ok()
    }

    fn long(self, base: usize, offset: usize) -> Option<usize> {
        usize::try_from(u64::from_le_bytes(self.field(base, offset)?)).ok()
    }

    /// Where the header of section `i` starts.
    fn section(self, i: usize) -> Option<usize> {
        // `e_shoff` and `e_shentsize`.
        self.long(0, 0x28)?
            .checked_add(i.checked_mul(self.half(0, 0x3a)?)?)
    }

    /// Where the header of the first section of `kind` starts.
    fn section_of(self, kind: usize) -> Option<usize> {
        // `e_shnum` and `sh_type`.
        (0..self.half(0, 0x3c)?)
            .filter_map(|i| self.section(i))
            .find(|header| self.word(*header, 4) == Some(kind))
    }

    /// The bytes of the file the section of `header` takes.
    fn contents(self, header: usize) -> Option<Range<usize>> {
        // `sh_offset` and `sh_size`.
        let start = self.long(header, 0x18)?;
        let end = start.checked_add(self.long(header, 0x20)?)?;
        (end <= self.0.len()).then_some(start..end)
    }

    /// The versions the file needs, of all its libraries.
    fn needed(self) -> Option<Vec<Needed<'a>>> {
        let section = self.section_of(SHT_GNU_VERNEED)?;
        let mut library = self.long(section, 0x18)?;
        // The section of the names, by `sh_link`.
        let strings = self.long(self.section(self.word(section, 0x28)?)?, 0x18)?;
        let mut out = Vec::new();
        // `sh_info` counts the libraries.
        for _ in 0..self.word(section, 0x2c)? {
            // `Elf64_Verneed`: `vn_cnt`, `vn_aux` and `vn_next`.
            let mut at = library.checked_add(self.word(library, 8)?)?;
            for _ in 0..self.half(library, 2)? {
                // `Elf64_Vernaux`: `vna_flags`, `vna_other`, `vna_name` and
                // `vna_next`.
                let name = self.0.get(strings.checked_add(self.word(at, 8)?)?..)?;
                out.push(Needed {
                    name: name.split(|b| *b == 0).next()?,
                    weak: self.half(at, 4)? & VER_FLG_WEAK != 0,
                    index: self.half(at, 6)?,
                    flags_at: at.checked_add(4)?,
                });
                match self.word(at, 12)? {
                    0 => break,
                    next => at = at.checked_add(next)?,
                }
            }
            match self.word(library, 12)? {
                0 => break,
                next => library = library.checked_add(next)?,
            }
        }
        Some(out)
    }

    /// The versions (by index, as `.gnu.version` names them) of the file's
    /// symbols, and whether it does without each.
    fn wanted(self) -> Option<Vec<(usize, bool)>> {
        let symbols = self.contents(self.section_of(SHT_DYNSYM)?)?;
        let versions = self.contents(self.section_of(SHT_GNU_VERSYM)?)?;
        symbols
            .step_by(24)
            .zip(versions.step_by(2))
            .map(|(symbol, version)| {
                // `st_info`: the binding is `STB_WEAK`; `st_shndx`: undefined
                // (a library's variable the file has a copy of is not, and
                // it needs its version). A version's top bit hides it.
                let weak = self.field::<1>(symbol, 4)?[0] >> 4 == 2 && self.half(symbol, 6)? == 0;
                Some((self.half(version, 0)? & 0x7fff, weak))
            })
            .collect()
    }
}

/// A version an executable needs of one of its libraries.
struct Needed<'a> {
    name: &'a [u8],
    weak: bool,
    /// What `.gnu.version` calls it.
    index: usize,
    /// Where its flags are in the file.
    flags_at: usize,
}

/// The oldest glibc `ld.so` starts the executable `exe` with: the newest
/// `GLIBC_x.y` it needs. `None` when it names none.
pub(crate) fn glibc_needed(exe: &[u8]) -> Option<(u32, u32)> {
    let needed = Elf(exe).needed()?;
    let versions = needed.iter().filter(|n| !n.weak);
    versions.filter_map(|n| glibc_version(n.name)).max()
}

/// `(2, 39)` of `GLIBC_2.39`; `None` of another library's version.
fn glibc_version(name: &[u8]) -> Option<(u32, u32)> {
    if name == b"GLIBC_ABI_DT_RELR" {
        // Packed relocations, which glibc reads since 2.36.
        return Some((2, 36));
    }
    let version = std::str::from_utf8(name).ok()?.strip_prefix("GLIBC_")?;
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// Marks the versions the executable `exe` wants only weak symbols of as
/// weakly needed, and returns whether it changed. `rust-lld` does so itself;
/// GNU `ld`, which links the runner of a machine with Rust, records them as
/// any other, and `ld.so` of an older library then refuses an executable
/// that does without those symbols. Rust's standard library refers to two
/// functions of glibc 2.39 this way (`pidfd_spawnp` and `pidfd_getpid`,
/// #7726), which it still uses where they are.
pub(crate) fn weaken_optional_versions(exe: &mut [u8]) -> bool {
    let elf = Elf(exe);
    let (Some(needed), Some(wanted)) = (elf.needed(), elf.wanted()) else {
        return false;
    };
    let optional: Vec<usize> = needed
        .iter()
        .filter(|n| !n.weak)
        .filter(|n| {
            let mut symbols = wanted.iter().filter(|(index, _)| *index == n.index);
            let first = symbols.next();
            first.is_some_and(|(_, weak)| *weak) && symbols.all(|(_, weak)| *weak)
        })
        .map(|n| n.flags_at)
        .collect();
    for at in &optional {
        // The low byte of the flags, read from there above.
        exe[*at] |= VER_FLG_WEAK as u8;
    }
    !optional.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ELF file of nothing but the versions it needs, per library (their
    /// names, numbered from 2 on), and the symbols it wants (a version's
    /// number and whether the symbol is weak).
    fn elf(libraries: &[&[&str]], symbols: &[(u16, bool)]) -> Vec<u8> {
        let (mut needed, mut strings) = (Vec::new(), vec![0u8]);
        let mut index = 2u16;
        for (i, versions) in libraries.iter().enumerate() {
            let next = match i + 1 < libraries.len() {
                true => 16 + 16 * versions.len() as u32,
                false => 0,
            };
            needed.extend(1u16.to_le_bytes());
            needed.extend((versions.len() as u16).to_le_bytes());
            for word in [0, 16, next] {
                needed.extend(word.to_le_bytes());
            }
            for (j, name) in versions.iter().enumerate() {
                let next = if j + 1 < versions.len() { 16u32 } else { 0 };
                needed.extend(0u32.to_le_bytes());
                needed.extend(0u16.to_le_bytes());
                needed.extend(index.to_le_bytes());
                needed.extend((strings.len() as u32).to_le_bytes());
                needed.extend(next.to_le_bytes());
                strings.extend(name.as_bytes());
                strings.push(0);
                index += 1;
            }
        }
        let (mut table, mut versions) = (vec![0u8; 24], vec![0u8; 2]);
        for (version, weak) in symbols {
            let mut symbol = [0u8; 24];
            symbol[4] = if *weak { 0x20 } else { 0x10 };
            table.extend(symbol);
            versions.extend(version.to_le_bytes());
        }
        let sections = [
            (0, Vec::new(), 0, 0),
            (SHT_GNU_VERNEED, needed, 2, libraries.len()),
            (3, strings, 0, 0),
            (SHT_DYNSYM, table, 2, 1),
            (SHT_GNU_VERSYM, versions, 3, 0),
        ];
        let mut out = vec![0u8; 0x40 * (1 + sections.len())];
        out[..6].copy_from_slice(b"\x7fELF\x02\x01");
        out[0x28..0x30].copy_from_slice(&0x40u64.to_le_bytes());
        out[0x3a..0x3c].copy_from_slice(&0x40u16.to_le_bytes());
        out[0x3c..0x3e].copy_from_slice(&(sections.len() as u16).to_le_bytes());
        for (i, (kind, contents, link, info)) in sections.into_iter().enumerate() {
            let (offset, size) = (out.len() as u64, contents.len() as u64);
            let header = &mut out[0x40 * (1 + i)..][..0x40];
            header[4..8].copy_from_slice(&(kind as u32).to_le_bytes());
            header[0x18..0x20].copy_from_slice(&offset.to_le_bytes());
            header[0x20..0x28].copy_from_slice(&size.to_le_bytes());
            header[0x28..0x2c].copy_from_slice(&(link as u32).to_le_bytes());
            header[0x2c..0x30].copy_from_slice(&(info as u32).to_le_bytes());
            out.extend(contents);
        }
        out
    }

    #[test]
    fn the_glibc_needed_is_the_newest_version_named() {
        let exe = elf(
            &[
                &["GLIBC_2.34", "LIBFOO_9.1"],
                &["GLIBC_2.9", "GLIBC_2.35", "GLIBC_PRIVATE"],
            ],
            &[],
        );
        assert_eq!(glibc_needed(&exe), Some((2, 35)));
        let packed = elf(&[&["GLIBC_2.35", "GLIBC_ABI_DT_RELR"]], &[]);
        assert_eq!(glibc_needed(&packed), Some((2, 36)));
        assert_eq!(glibc_needed(&elf(&[&["LIBFOO_1.0"]], &[])), None);
    }

    #[test]
    fn a_version_of_weak_symbols_only_is_needed_weakly() {
        // 2.35 and 2.40 have a symbol the executable cannot do without.
        let mut exe = elf(
            &[&["GLIBC_2.35", "GLIBC_2.39", "GLIBC_2.40"]],
            &[
                (2, true),
                (2, false),
                (3, true),
                (3, true),
                (4, true),
                (4, false),
            ],
        );
        assert!(weaken_optional_versions(&mut exe));
        let weak: Vec<bool> = Elf(&exe).needed().unwrap().iter().map(|n| n.weak).collect();
        assert_eq!(weak, [false, true, false]);
        assert!(!weaken_optional_versions(&mut exe), "once");
        let mut exe = elf(&[&["GLIBC_2.35", "GLIBC_2.39"]], &[(2, false), (3, true)]);
        assert_eq!(glibc_needed(&exe), Some((2, 39)));
        weaken_optional_versions(&mut exe);
        assert_eq!(glibc_needed(&exe), Some((2, 35)));
        // No symbol names the version: it stays as the linker wrote it.
        assert!(!weaken_optional_versions(&mut elf(&[&["GLIBC_2.39"]], &[])));
    }

    /// Cut short anywhere, a file is no executable, and no panic.
    #[test]
    fn a_file_cut_short_is_left_as_it_is() {
        let exe = elf(&[&["GLIBC_2.35", "GLIBC_2.39"]], &[(2, false), (3, true)]);
        for end in 0..exe.len() {
            let mut cut = exe[..end].to_vec();
            let _ = glibc_needed(&cut);
            weaken_optional_versions(&mut cut);
        }
        assert_eq!(glibc_needed(b"\x7fELF"), None);
        assert!(!weaken_optional_versions(&mut b"#!/bin/sh\n".to_vec()));
    }
}
