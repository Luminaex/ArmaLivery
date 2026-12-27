//! PBO archives: the header table. Files are then read straight from the archive by offset.

use std::io::BufRead;

use crate::reader::latin1;
use crate::{Error, Result};

/// `Vers`: the method field of the first entry, which carries the archive's properties.
const METHOD_PROPERTIES: u32 = 0x5665_7273;
/// `Cprs`: an LZSS-compressed entry.
const METHOD_COMPRESSED: u32 = 0x4370_7273;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// The virtual folder of the archive's files, as written in its `prefix` property.
    pub prefix: Option<String>,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Path inside the archive, as written.
    pub name: String,
    /// Position of the first byte in the archive.
    pub offset: u64,
    pub size: u32,
    pub compressed: bool,
}

/// Reads the header table from the start of an archive; nothing after it is touched.
pub fn read_header(source: &mut impl BufRead) -> Result<Header> {
    let mut input = Counted { source, read: 0 };
    let mut prefix = None;
    let mut entries = Vec::new();
    let mut first = true;
    loop {
        let name = input.text()?;
        let [method, original_size, _reserved, _time, size] = input.words()?;
        let is_first = std::mem::replace(&mut first, false);
        if name.is_empty() && is_first && method == METHOD_PROPERTIES {
            loop {
                let key = input.text()?;
                if key.is_empty() {
                    break;
                }
                let value = input.text()?;
                if key.eq_ignore_ascii_case("prefix") {
                    prefix = Some(value);
                }
            }
            continue;
        }
        if name.is_empty() {
            break;
        }
        let compressed = method == METHOD_COMPRESSED || (original_size != 0 && original_size != size);
        entries.push(Entry { name, offset: 0, size, compressed });
    }
    let mut offset = input.read;
    for entry in &mut entries {
        entry.offset = offset;
        offset += u64::from(entry.size);
    }
    Ok(Header { prefix, entries })
}

/// A stream that knows how many bytes were taken from it.
struct Counted<'a, R> {
    source: &'a mut R,
    read: u64,
}

impl<R: BufRead> Counted<'_, R> {
    fn text(&mut self) -> Result<String> {
        let mut bytes = Vec::new();
        let n = self.source.read_until(0, &mut bytes).map_err(|e| Error::new(format!("PBO header: {e}")))?;
        self.read += n as u64;
        if bytes.pop() != Some(0) {
            return Err(Error::new("the PBO header table has no end"));
        }
        Ok(latin1(&bytes))
    }

    fn words(&mut self) -> Result<[u32; 5]> {
        let mut bytes = [0; 20];
        self.source.read_exact(&mut bytes).map_err(|e| Error::new(format!("PBO header: {e}")))?;
        self.read += 20;
        Ok(std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..][..4].try_into().expect("4 bytes"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, method: u32, original: u32, size: u32) -> Vec<u8> {
        let mut out = [name.as_bytes(), b"\0"].concat();
        for word in [method, original, 0, 0, size] {
            out.extend(word.to_le_bytes());
        }
        out
    }

    #[test]
    fn reads_the_prefix_and_places_each_entry_after_the_header() {
        let mut pbo = entry("", METHOD_PROPERTIES, 0, 0);
        pbo.extend(b"prefix\0a3\\thing_f\0version\x001\0\0");
        pbo.extend(entry("config.bin", 0, 0, 5));
        pbo.extend(entry("Data\\a.paa", 0, 3, 3));
        pbo.extend(entry("packed.txt", METHOD_COMPRESSED, 90, 7));
        pbo.extend(entry("", 0, 0, 0));
        let header_len = pbo.len() as u64;
        pbo.extend(b"helloabc1234567");

        let header = read_header(&mut pbo.as_slice()).unwrap();
        assert_eq!(header.prefix.as_deref(), Some("a3\\thing_f"));
        let found: Vec<_> =
            header.entries.iter().map(|e| (e.name.as_str(), e.offset - header_len, e.size, e.compressed)).collect();
        assert_eq!(found, [("config.bin", 0, 5, false), ("Data\\a.paa", 5, 3, false), ("packed.txt", 8, 7, true)]);
    }

    #[test]
    fn a_cut_off_header_is_an_error() {
        let pbo = entry("config.bin", 0, 0, 5);
        assert!(read_header(&mut pbo.as_slice()).is_err());
    }
}
