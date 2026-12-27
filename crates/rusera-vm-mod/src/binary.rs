//! Big-endian cursor primitives shared by the `ByteReader`/`ByteWriter` ports.

use crate::error::{ErrorKind, ModCompatError};
use crate::utf16::{decode_modified_utf8_strict, JStr};

#[derive(Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    pub fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], ModCompatError> {
        if len > self.remaining() {
            return Err(ModCompatError::at(
                ErrorKind::Truncated,
                self.pos,
                format!("ByteReader out of bounds: need {len}, {} remain", self.remaining()),
            ));
        }
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    pub fn read_u8(&mut self) -> Result<u8, ModCompatError> {
        Ok(self.read_bytes(1)?[0])
    }

    pub fn read_u16(&mut self) -> Result<u16, ModCompatError> {
        let bytes = self.read_bytes(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    pub fn read_i32(&mut self) -> Result<i32, ModCompatError> {
        let bytes = self.read_bytes(4)?;
        Ok(i32::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ]))
    }

    pub fn read_i64(&mut self) -> Result<i64, ModCompatError> {
        let bytes = self.read_bytes(8)?;
        Ok(i64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    pub fn read_bool(&mut self) -> Result<bool, ModCompatError> {
        Ok(self.read_u8()? != 0)
    }

    pub fn read_jstr(&mut self) -> Result<JStr, ModCompatError> {
        let len = usize::from(self.read_u16()?);
        let raw = self.read_bytes(len)?;
        decode_modified_utf8_strict(raw)
    }
}

#[derive(Default, Clone)]
pub struct Writer {
    data: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self { data: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.data
    }

    pub fn write_u8(&mut self, value: u8) {
        self.data.push(value);
    }

    pub fn write_bool(&mut self, value: bool) {
        self.data.push(u8::from(value));
    }

    pub fn write_u16(&mut self, value: u16) {
        self.data.extend_from_slice(&value.to_be_bytes());
    }

    pub fn write_i32(&mut self, value: i32) {
        self.data.extend_from_slice(&value.to_be_bytes());
    }

    pub fn write_i64(&mut self, value: i64) {
        self.data.extend_from_slice(&value.to_be_bytes());
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }

    pub fn write_jstr(&mut self, value: &JStr) -> Result<(), ModCompatError> {
        value.write_modified_utf8(&mut self.data)
    }
}
