//! A plugin's information record, read from the file without loading it
//! (FR-39, FR-40): the file is parsed as ELF data only, so none of the
//! plugin's code runs before the user agrees to install it.

use std::fmt;
use std::path::Path;

use crate::{INFO_MAGIC, INFO_SECTION, INTERFACE_VERSION, abi};

/// What a plugin says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// Unique and stable, e.g. `mcp`; an installed plugin is replaced by one
    /// with the same id.
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    /// What it provides, e.g. `mcp`; an app loads a plugin for a feature.
    pub feature: String,
    /// The interface version it implements.
    pub interface: u32,
}

/// Why a file is not a usable plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InfoError {
    /// The file could not be read.
    Unreadable(String),
    /// Not a shared library at all.
    NotLibrary,
    /// A library, but not for Linux x86_64.
    WrongPlatform,
    /// A Linux library without the information record.
    NoRecord,
    /// The record is there but incomplete or malformed.
    BadRecord(String),
    /// An entry point is missing.
    MissingEntryPoint(&'static str),
    /// It implements another interface version.
    WrongInterface(u32),
}

impl fmt::Display for InfoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InfoError::Unreadable(why) => write!(f, "The file can't be read: {why}"),
            InfoError::NotLibrary => write!(f, "This file is not a plugin (not a shared library)."),
            InfoError::WrongPlatform => write!(f, "This plugin is not for Linux x86_64."),
            InfoError::NoRecord => write!(f, "This file is not a plugin (it has no plugin information)."),
            InfoError::BadRecord(why) => write!(f, "This plugin's information is broken: {why}."),
            InfoError::MissingEntryPoint(name) => {
                write!(f, "This file is not a usable plugin (it doesn't export {name}).")
            }
            InfoError::WrongInterface(v) => write!(
                f,
                "This plugin is for plugin interface version {v}; this app uses version {INTERFACE_VERSION}."
            ),
        }
    }
}

impl std::error::Error for InfoError {}

/// Checks a plugin file and reads its record, without loading it.
pub fn read_file(path: &Path) -> Result<Info, InfoError> {
    let data = std::fs::read(path).map_err(|e| InfoError::Unreadable(e.to_string()))?;
    read_bytes(&data)
}

/// Checks a plugin file's bytes (FR-40): a Linux x86_64 shared library with
/// the information record, the required entry points and this interface
/// version.
pub fn read_bytes(data: &[u8]) -> Result<Info, InfoError> {
    let elf = Elf::parse(data)?;
    let bytes = elf.section(INFO_SECTION).ok_or(InfoError::NoRecord)?;
    let text = std::str::from_utf8(bytes)
        .map_err(|_| InfoError::BadRecord("not UTF-8".into()))?
        .trim_end_matches('\0');
    let info = parse(text)?;
    let exports = elf.exported_functions();
    for name in abi::REQUIRED_SYMBOLS {
        if !exports.contains(&name.as_bytes()) {
            return Err(InfoError::MissingEntryPoint(name));
        }
    }
    if info.interface != INTERFACE_VERSION {
        return Err(InfoError::WrongInterface(info.interface));
    }
    Ok(info)
}

/// Just enough of an ELF64 little-endian reader for the checks above: the
/// header, the section headers and the dynamic symbol table. Every read is
/// bounds-checked; anything out of range counts as "not a library".
struct Elf<'a> {
    data: &'a [u8],
    /// (name offset, type, file offset, size, link) of each section.
    sections: Vec<(u32, u32, usize, usize, u32)>,
    names: &'a [u8],
}

const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const SHT_DYNSYM: u32 = 11;
const STT_FUNC: u8 = 2;

impl<'a> Elf<'a> {
    fn parse(data: &'a [u8]) -> Result<Self, InfoError> {
        if data.get(..4) != Some(b"\x7fELF") {
            return Err(InfoError::NotLibrary);
        }
        // 64-bit, little-endian, x86_64: anything else is another platform.
        if data.get(4) != Some(&2) || data.get(5) != Some(&1) || u16_at(data, 18) != Some(EM_X86_64) {
            return Err(InfoError::WrongPlatform);
        }
        if u16_at(data, 16) != Some(ET_DYN) {
            return Err(InfoError::NotLibrary);
        }
        let bad = || InfoError::NotLibrary;
        let shoff = u64_at(data, 0x28).ok_or_else(bad)? as usize;
        let shentsize = u16_at(data, 0x3a).ok_or_else(bad)? as usize;
        let shnum = u16_at(data, 0x3c).ok_or_else(bad)? as usize;
        let shstrndx = u16_at(data, 0x3e).ok_or_else(bad)? as usize;
        if shentsize < 64 {
            return Err(bad());
        }
        let mut sections = Vec::with_capacity(shnum);
        for i in 0..shnum {
            let at = shoff.checked_add(i.checked_mul(shentsize).ok_or_else(bad)?).ok_or_else(bad)?;
            let name = u32_at(data, at).ok_or_else(bad)?;
            let kind = u32_at(data, at + 4).ok_or_else(bad)?;
            let offset = u64_at(data, at + 0x18).ok_or_else(bad)? as usize;
            let size = u64_at(data, at + 0x20).ok_or_else(bad)? as usize;
            let link = u32_at(data, at + 0x28).ok_or_else(bad)?;
            sections.push((name, kind, offset, size, link));
        }
        let names = sections
            .get(shstrndx)
            .and_then(|&(_, _, offset, size, _)| data.get(offset..offset.checked_add(size)?))
            .ok_or_else(bad)?;
        Ok(Self { data, sections, names })
    }

    fn bytes(&self, offset: usize, size: usize) -> Option<&'a [u8]> {
        self.data.get(offset..offset.checked_add(size)?)
    }

    /// The contents of the section called `name`.
    fn section(&self, name: &str) -> Option<&'a [u8]> {
        self.sections
            .iter()
            .find(|&&(n, ..)| c_str(self.names, n as usize) == Some(name.as_bytes()))
            .and_then(|&(_, _, offset, size, _)| self.bytes(offset, size))
    }

    /// Names of the functions the library exports (defined global or weak
    /// functions in its dynamic symbol table).
    fn exported_functions(&self) -> Vec<&'a [u8]> {
        let mut out = Vec::new();
        for &(_, kind, offset, size, link) in &self.sections {
            if kind != SHT_DYNSYM {
                continue;
            }
            let (Some(symbols), Some(strings)) = (
                self.bytes(offset, size),
                self.sections
                    .get(link as usize)
                    .and_then(|&(_, _, o, s, _)| self.bytes(o, s)),
            ) else {
                continue;
            };
            for symbol in symbols.as_chunks::<24>().0 {
                let name = u32::from_le_bytes([symbol[0], symbol[1], symbol[2], symbol[3]]);
                let info = symbol[4];
                let section = u16::from_le_bytes([symbol[6], symbol[7]]);
                let binding = info >> 4;
                if section != 0
                    && (binding == 1 || binding == 2)
                    && info & 0xf == STT_FUNC
                    && let Some(name) = c_str(strings, name as usize)
                {
                    out.push(name);
                }
            }
        }
        out
    }
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

/// The NUL-terminated string at `at` in a string table.
fn c_str(table: &[u8], at: usize) -> Option<&[u8]> {
    let rest = table.get(at..)?;
    Some(&rest[..rest.iter().position(|&b| b == 0)?])
}

/// Parses the record: the magic line, then one `key=value` per line.
pub fn parse(text: &str) -> Result<Info, InfoError> {
    let mut lines = text.lines();
    if lines.next() != Some(INFO_MAGIC) {
        return Err(InfoError::NoRecord);
    }
    let mut get = std::collections::HashMap::new();
    for line in lines {
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| InfoError::BadRecord(format!("line \"{line}\" has no '='")))?;
        get.insert(key, value);
    }
    let field = |key: &str| -> Result<String, InfoError> {
        match get.get(key) {
            Some(v) if !v.trim().is_empty() => Ok(v.trim().to_owned()),
            _ => Err(InfoError::BadRecord(format!("no {key}"))),
        }
    };
    let interface = field("interface")?
        .parse()
        .map_err(|_| InfoError::BadRecord("interface is not a number".into()))?;
    let id = field("id")?;
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(InfoError::BadRecord("id may only use letters, digits, - and _".into()));
    }
    Ok(Info {
        id,
        name: field("name")?,
        version: field("version")?,
        author: field("author")?,
        description: field("description")?,
        feature: field("feature")?,
        interface,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "egui-plugin-info\ninterface=1\nid=mcp\nname=MCP server\nversion=0.1.0\n\
        author=NAVAMA.xyz\ndescription=Lets AI agents drive the app. a=b is fine.\nfeature=mcp\n";

    #[test]
    fn parses_a_record() {
        let info = parse(GOOD).unwrap();
        assert_eq!(info.id, "mcp");
        assert_eq!(info.name, "MCP server");
        assert_eq!(info.description, "Lets AI agents drive the app. a=b is fine.");
        assert_eq!((info.feature.as_str(), info.interface), ("mcp", 1));
    }

    #[test]
    fn refuses_broken_records() {
        assert_eq!(parse("hello"), Err(InfoError::NoRecord));
        assert!(matches!(parse(&GOOD.replace("name=MCP server\n", "")), Err(InfoError::BadRecord(_))));
        assert!(matches!(parse(&GOOD.replace("id=mcp", "id=../evil")), Err(InfoError::BadRecord(_))));
        assert!(matches!(parse(&GOOD.replace("interface=1", "interface=x")), Err(InfoError::BadRecord(_))));
    }

    #[test]
    fn refuses_files_that_are_not_libraries() {
        assert_eq!(read_bytes(b"just text"), Err(InfoError::NotLibrary));
        // This test binary is ELF x86_64 but an executable, not a plugin.
        let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        assert!(matches!(read_bytes(&me), Err(InfoError::NotLibrary | InfoError::NoRecord)));
    }
}
