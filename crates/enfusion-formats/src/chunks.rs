//! What several formats share: a `FORM` file's chunks, and LZ4 data in blocks.

use anyhow::{Context, Result, ensure};

use crate::reader::Reader;

/// The kind and content of each chunk in a `FORM` file of the type `kind`. Chunk lengths are big-endian.
pub(crate) fn form<'a>(data: &'a [u8], kind: &[u8; 4]) -> Result<Vec<([u8; 4], &'a [u8])>> {
    let mut reader = Reader::new(data, 0);
    let is_form = reader.bytes(4)? == b"FORM";
    reader.u32_big_endian()?;
    ensure!(is_form && reader.bytes(4)? == kind, "this is not a {} file", kind.escape_ascii());
    let mut out = Vec::new();
    while !reader.is_at_end() {
        let tag = reader.bytes(4)?.try_into().expect("four bytes");
        let length = reader.u32_big_endian()? as usize;
        out.push((tag, reader.bytes(length)?));
    }
    Ok(out)
}

/// Marks the last LZ4 block, in the length in front of it.
const LAST: u32 = 1 << 31;
/// Bytes that a block makes at most, and how far it may look back.
const WINDOW: usize = 1 << 16;

/// Unpacks LZ4 blocks, each with its length in front (the top bit marks the last one). A block may refer to the 64 KB
/// before it. They have to make exactly `size` bytes and use all of `data`.
pub(crate) fn unpack_lz4(data: &[u8], size: usize) -> Result<Vec<u8>> {
    let mut reader = Reader::new(data, 0);
    let mut out = vec![0; size];
    let mut done = 0;
    loop {
        let head = reader.u32()?;
        let block = reader.bytes((head & !LAST) as usize)?;
        let (before, rest) = out.split_at_mut(done);
        let room = rest.len().min(WINDOW);
        let window = &before[before.len().saturating_sub(WINDOW)..];
        done += lz4_flex::block::decompress_into_with_dict(block, &mut rest[..room], window)
            .context("an LZ4 block is damaged")?;
        if head & LAST != 0 {
            break;
        }
    }
    ensure!(done == size && reader.is_at_end(), "LZ4 data makes {done} bytes, {size} were expected");
    Ok(out)
}

/// Packs data into LZ4 blocks as [`unpack_lz4`] reads them.
pub(crate) fn pack_lz4(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for (number, block) in data.chunks(WINDOW).enumerate() {
        let packed = lz4_flex::block::compress(block);
        let is_last = (number + 1) * WINDOW >= data.len();
        out.extend((packed.len() as u32 | if is_last { LAST } else { 0 }).to_le_bytes());
        out.extend(packed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_what_it_can_unpack() {
        for size in [1, WINDOW - 1, WINDOW, WINDOW + 1, 3 * WINDOW] {
            let data: Vec<u8> = (0..size).map(|i| (i / 7 % 5) as u8).collect();
            assert_eq!(unpack_lz4(&pack_lz4(&data), size).unwrap(), data);
        }
    }

    #[test]
    fn unpacks_blocks_that_refer_to_the_one_before() {
        let first: Vec<u8> = (0..u16::MAX as usize + 1).map(|i| (i * 7 % 251) as u8).collect();
        let second = &first[1000..9000];
        let mut packed = Vec::new();
        for (block, last) in
            [(lz4_flex::block::compress(&first), 0), (lz4_flex::block::compress_with_dict(second, &first), 1 << 31)]
        {
            packed.extend((block.len() as u32 | last).to_le_bytes());
            packed.extend(block);
        }
        assert!(packed.len() < first.len());
        let whole = [&first[..], second].concat();
        assert_eq!(unpack_lz4(&packed, whole.len()).unwrap(), whole);
        assert!(unpack_lz4(&packed, whole.len() + 1).is_err());
        assert!(unpack_lz4(&packed[..packed.len() - 1], whole.len()).is_err());
    }

    #[test]
    fn reads_chunks() {
        let data = b"FORM\0\0\0\x0fTESTHEAD\0\0\0\x03abc";
        assert_eq!(form(data, b"TEST").unwrap(), [(*b"HEAD", &b"abc"[..])]);
        assert!(form(data, b"PAC1").is_err());
        assert!(form(&data[..data.len() - 1], b"TEST").is_err());
    }
}
