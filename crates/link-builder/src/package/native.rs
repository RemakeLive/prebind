use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use object::read::elf::{Dyn, ElfFile, FileHeader, ProgramHeader};
use object::read::pe::{ImageNtHeaders, PeFile};
use object::{elf, pe, Architecture, FileKind, LittleEndian as LE, Object, ObjectKind};

use crate::{cache, invalid};

use super::bundle::MAX_EXE;

const MAX_IMPORTS: usize = 512;

pub(super) fn imports(path: &Path, target: &str) -> io::Result<Vec<String>> {
    let bytes = cache::read_bounded(path, MAX_EXE)?;
    let data = bytes.as_slice();
    let names = match FileKind::parse(data).map_err(native_error)? {
        FileKind::Elf32 if target.contains("-linux-") => elf_imports(
            object::read::elf::ElfFile32::<object::Endianness>::parse(data)
                .map_err(native_error)?,
        )?,
        FileKind::Elf64 if target.contains("-linux-") => elf_imports(
            object::read::elf::ElfFile64::<object::Endianness>::parse(data)
                .map_err(native_error)?,
        )?,
        FileKind::Pe32 if target.contains("-windows-") => pe_imports(
            object::read::pe::PeFile32::parse(data).map_err(native_error)?,
            data,
        )?,
        FileKind::Pe64 if target.contains("-windows-") => pe_imports(
            object::read::pe::PeFile64::parse(data).map_err(native_error)?,
            data,
        )?,
        _ => {
            return Err(invalid(
                "package executable format does not match native target",
            ))
        }
    };
    Ok(names.into_iter().collect())
}

fn native_error(error: object::Error) -> io::Error {
    invalid(format!("invalid native executable: {error}"))
}

fn header<'a>(file: &impl Object<'a>) -> io::Result<()> {
    let architecture = match std::env::consts::ARCH {
        "x86" => Architecture::I386,
        "x86_64" if cfg!(target_pointer_width = "32") => Architecture::X86_64_X32,
        "x86_64" => Architecture::X86_64,
        "arm" => Architecture::Arm,
        "aarch64" => Architecture::Aarch64,
        "riscv32" => Architecture::Riscv32,
        "riscv64" => Architecture::Riscv64,
        "powerpc" => Architecture::PowerPc,
        "powerpc64" => Architecture::PowerPc64,
        "loongarch64" => Architecture::LoongArch64,
        "s390x" => Architecture::S390x,
        "mips" => Architecture::Mips,
        "mips64" => Architecture::Mips64,
        _ => return Err(invalid("unsupported bundle CPU architecture")),
    };
    if file.architecture() != architecture
        || file.is_little_endian() != cfg!(target_endian = "little")
        || file.entry() == 0
    {
        return Err(invalid(
            "package executable architecture, endian or entry point is invalid",
        ));
    }
    Ok(())
}

fn elf_imports<'a, E: FileHeader>(file: ElfFile<'a, E>) -> io::Result<BTreeSet<String>> {
    header(&file)?;
    if !matches!(file.kind(), ObjectKind::Executable | ObjectKind::Dynamic) {
        return Err(invalid("expected an ELF executable"));
    }
    let endian = file.endian();
    let data = file.data();
    let segments = file.elf_program_headers();
    let mut seen = false;
    let mut imports = BTreeSet::new();
    for segment in segments {
        let Some(entries) = segment.dynamic(endian, data).map_err(native_error)? else {
            continue;
        };
        if seen || entries.len() > 8192 {
            return Err(invalid("invalid ELF dynamic segment count"));
        }
        seen = true;
        let mut address = None;
        let mut length = None;
        let mut needed = Vec::new();
        let mut terminated = false;
        for entry in entries {
            let value = entry.d_val(endian).into();
            match entry.tag32(endian) {
                Some(elf::DT_NULL) => {
                    terminated = true;
                    break;
                }
                Some(elf::DT_NEEDED) if needed.len() < MAX_IMPORTS => needed.push(value),
                Some(elf::DT_NEEDED) => return Err(invalid("too many ELF native imports")),
                Some(elf::DT_STRTAB) if address.replace(value).is_some() => {
                    return Err(invalid("duplicate ELF string table"))
                }
                Some(elf::DT_STRSZ) if length.replace(value).is_some() => {
                    return Err(invalid("duplicate ELF string table size"))
                }
                _ => {}
            }
        }
        if !terminated {
            return Err(invalid("unterminated ELF dynamic segment"));
        }
        if needed.is_empty() {
            continue;
        }
        let address = address.ok_or_else(|| invalid("missing ELF import string table"))?;
        let size = length.ok_or_else(|| invalid("missing ELF import string table size"))?;
        let mut strings = None;
        for segment in segments
            .iter()
            .filter(|segment| segment.p_type(endian) == elf::PT_LOAD)
        {
            if let Some(bytes) = segment
                .data_range(endian, data, address, size)
                .map_err(|()| invalid("invalid ELF string table range"))?
            {
                strings = Some(bytes);
                break;
            }
        }
        let strings =
            strings.ok_or_else(|| invalid("ELF import string table is not file-backed"))?;
        for offset in needed {
            let bytes = usize::try_from(offset)
                .ok()
                .and_then(|offset| strings.get(offset..))
                .ok_or_else(|| invalid("invalid ELF import name offset"))?;
            let end = bytes
                .iter()
                .take(257)
                .position(|&byte| byte == 0)
                .ok_or_else(|| invalid("oversized or unterminated ELF import name"))?;
            insert_name(&mut imports, &bytes[..end])?;
        }
    }
    Ok(imports)
}

fn pe_imports<'a, P: ImageNtHeaders>(
    file: PeFile<'a, P>,
    data: &'a [u8],
) -> io::Result<BTreeSet<String>> {
    header(&file)?;
    if file.kind() != ObjectKind::Executable
        || file.nt_headers().file_header().characteristics.get(LE) & pe::IMAGE_FILE_EXECUTABLE_IMAGE
            == 0
    {
        return Err(invalid("expected a PE executable"));
    }
    let mut names = BTreeSet::new();
    if let Some(imports) = file.import_table().map_err(native_error)? {
        let mut iter = imports.descriptors().map_err(native_error)?;
        for index in 0..=MAX_IMPORTS {
            let Some(descriptor) = iter.next().map_err(native_error)? else {
                break;
            };
            if index == MAX_IMPORTS {
                return Err(invalid("too many PE native imports"));
            }
            insert_name(
                &mut names,
                imports
                    .name(descriptor.name.get(LE))
                    .map_err(native_error)?,
            )?;
        }
    }
    if let Some(imports) = file
        .data_directories()
        .delay_load_import_table(data, &file.section_table())
        .map_err(native_error)?
    {
        let mut iter = imports.descriptors().map_err(native_error)?;
        for index in 0..=MAX_IMPORTS {
            let Some(descriptor) = iter.next().map_err(native_error)? else {
                break;
            };
            if index == MAX_IMPORTS {
                return Err(invalid("too many PE delay-load imports"));
            }
            insert_name(
                &mut names,
                imports
                    .name(descriptor.dll_name_rva.get(LE))
                    .map_err(native_error)?,
            )?;
        }
    }
    Ok(names)
}

fn insert_name(names: &mut BTreeSet<String>, raw: &[u8]) -> io::Result<()> {
    let name =
        std::str::from_utf8(raw).map_err(|_| invalid("invalid native import name encoding"))?;
    if name.len() > 256
        || name.is_empty()
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return Err(invalid("native imports must be library names, not paths"));
    }
    names.insert(name.to_owned());
    Ok(())
}
