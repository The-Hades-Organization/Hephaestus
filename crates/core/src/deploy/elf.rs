//! Confere o cabeçalho ELF do artefato: o binário precisa ser da arquitetura declarada.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::app::Arch;
use crate::error::CoreError;
use hephaestus_api::tr;

const ELF_MAGIC: [u8; 4] = *b"\x7fELF";
const CLASS_64: u8 = 2;
const DATA_LITTLE_ENDIAN: u8 = 1;
const TYPE_EXEC: u16 = 2;
const TYPE_DYN: u16 = 3;
/// `e_machine` (System V ABI, tabela de máquinas ELF).
const MACHINE_X86_64: u16 = 62;
const MACHINE_AARCH64: u16 = 183;
const TYPE_OFFSET: usize = 16;
const MACHINE_OFFSET: usize = 18;
const HEADER_LEN: usize = 20;
const CLASS_OFFSET: usize = 4;
const DATA_OFFSET: usize = 5;

/// Arquitetura do executável ELF de 64 bits little-endian em `path`.
pub fn elf_arch(path: &Path) -> Result<Arch, CoreError> {
    let mut header = [0_u8; HEADER_LEN];
    File::open(path)?.read_exact(&mut header).map_err(|_| {
        CoreError::invalid(tr(
            "the artifact is not an ELF executable",
            "o artefato não é um executável ELF",
        ))
    })?;
    parse_header(&header)
}

fn parse_header(header: &[u8; HEADER_LEN]) -> Result<Arch, CoreError> {
    if header[..4] != ELF_MAGIC {
        return Err(CoreError::invalid(tr(
            "the artifact is not an ELF executable",
            "o artefato não é um executável ELF",
        )));
    }
    if header[CLASS_OFFSET] != CLASS_64 || header[DATA_OFFSET] != DATA_LITTLE_ENDIAN {
        return Err(CoreError::invalid(tr(
            "the ELF must be 64-bit little-endian",
            "o ELF precisa ser de 64 bits little-endian",
        )));
    }
    let word = |offset: usize| u16::from_le_bytes([header[offset], header[offset + 1]]);
    if !matches!(word(TYPE_OFFSET), TYPE_EXEC | TYPE_DYN) {
        return Err(CoreError::invalid(tr(
            "the ELF is not an executable",
            "o ELF não é um executável",
        )));
    }
    match word(MACHINE_OFFSET) {
        MACHINE_X86_64 => Ok(Arch::X86_64),
        MACHINE_AARCH64 => Ok(Arch::Aarch64),
        _ => Err(CoreError::invalid(tr(
            "unsupported ELF architecture",
            "arquitetura do ELF não suportada",
        ))),
    }
}

/// Cabeçalho ELF mínimo para os testes de várias camadas.
#[cfg(test)]
pub fn fake_elf(arch: Arch) -> Vec<u8> {
    let machine = match arch {
        Arch::X86_64 => MACHINE_X86_64,
        Arch::Aarch64 => MACHINE_AARCH64,
    };
    let mut bytes = vec![0_u8; 64];
    bytes[..4].copy_from_slice(&ELF_MAGIC);
    bytes[CLASS_OFFSET] = CLASS_64;
    bytes[DATA_OFFSET] = DATA_LITTLE_ENDIAN;
    bytes[TYPE_OFFSET..TYPE_OFFSET + 2].copy_from_slice(&TYPE_DYN.to_le_bytes());
    bytes[MACHINE_OFFSET..MACHINE_OFFSET + 2].copy_from_slice(&machine.to_le_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(arch: Arch) -> [u8; HEADER_LEN] {
        let mut out = [0_u8; HEADER_LEN];
        out.copy_from_slice(&fake_elf(arch)[..HEADER_LEN]);
        out
    }

    #[test]
    fn both_supported_machines_are_recognised() {
        assert_eq!(parse_header(&header(Arch::X86_64)).unwrap(), Arch::X86_64);
        assert_eq!(parse_header(&header(Arch::Aarch64)).unwrap(), Arch::Aarch64);
    }

    #[test]
    fn non_elf_and_other_machines_are_refused() {
        let mut script = header(Arch::X86_64);
        script[..4].copy_from_slice(b"#!/b");
        assert!(parse_header(&script).is_err());

        let mut riscv = header(Arch::X86_64);
        riscv[MACHINE_OFFSET..MACHINE_OFFSET + 2].copy_from_slice(&243_u16.to_le_bytes());
        assert!(parse_header(&riscv).is_err());

        let mut object = header(Arch::X86_64);
        object[TYPE_OFFSET..TYPE_OFFSET + 2].copy_from_slice(&1_u16.to_le_bytes());
        assert!(parse_header(&object).is_err());

        let mut thirty_two = header(Arch::X86_64);
        thirty_two[CLASS_OFFSET] = 1;
        assert!(parse_header(&thirty_two).is_err());
    }

    #[test]
    fn truncated_file_is_refused() {
        let path = std::env::temp_dir().join(format!("hph-elf-short-{}", std::process::id()));
        std::fs::write(&path, b"\x7fELF").unwrap();
        assert!(elf_arch(&path).is_err());
        std::fs::remove_file(&path).ok();
    }
}
