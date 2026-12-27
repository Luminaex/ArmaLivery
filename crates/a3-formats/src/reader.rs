use crate::{Error, Result};

/// Little-endian cursor over a byte slice. Reading past the end is an error, never a panic.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n);
        let slice = end.and_then(|end| self.data.get(self.pos..end));
        let slice = slice.ok_or_else(|| {
            Error::new(format!(
                "the data ends early: {n} bytes wanted at offset {}, {} in total",
                self.pos,
                self.data.len()
            ))
        })?;
        self.pos += n;
        Ok(slice)
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.bytes(n).map(|_| ())
    }

    /// Everything from the current position to the end.
    pub fn rest(&self) -> &'a [u8] {
        self.data.get(self.pos..).unwrap_or(&[])
    }

    fn array_of<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.bytes(N)?.try_into().expect("bytes(N) returns N bytes"))
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array_of::<1>()?[0])
    }

    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    pub fn u16(&mut self) -> Result<u16> {
        self.array_of().map(u16::from_le_bytes)
    }

    pub fn i16(&mut self) -> Result<i16> {
        self.array_of().map(i16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.array_of().map(u32::from_le_bytes)
    }

    pub fn i32(&mut self) -> Result<i32> {
        self.array_of().map(i32::from_le_bytes)
    }

    pub fn i64(&mut self) -> Result<i64> {
        self.array_of().map(i64::from_le_bytes)
    }

    pub fn f32(&mut self) -> Result<f32> {
        self.array_of().map(f32::from_le_bytes)
    }

    pub fn f32s<const N: usize>(&mut self) -> Result<[f32; N]> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = self.f32()?;
        }
        Ok(out)
    }

    /// A 32-bit element count.
    pub fn count(&mut self) -> Result<usize> {
        let at = self.pos;
        let n = self.i32()?;
        usize::try_from(n).map_err(|_| Error::new(format!("negative element count {n} at offset {at}")))
    }

    /// The bytes of a zero-terminated string.
    pub fn cstr_bytes(&mut self) -> Result<&'a [u8]> {
        let len = self.rest().iter().position(|&b| b == 0);
        let len = len.ok_or_else(|| Error::new(format!("unterminated text at offset {}", self.pos)))?;
        let text = self.bytes(len)?;
        self.pos += 1;
        Ok(text)
    }

    /// A zero-terminated Latin-1 string.
    pub fn latin1(&mut self) -> Result<String> {
        self.cstr_bytes().map(latin1)
    }
}

pub(crate) fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}
