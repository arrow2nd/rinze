//! 中間ツリーを確保せず `Write` へ直接 msgpack を書き出す最小エンコーダ。

use std::io::{self, Write};

pub fn write_nil(w: &mut impl Write) -> io::Result<()> {
    w.write_all(&[0xc0])
}

pub fn write_bool(w: &mut impl Write, v: bool) -> io::Result<()> {
    w.write_all(&[if v { 0xc3 } else { 0xc2 }])
}

pub fn write_u64(w: &mut impl Write, v: u64) -> io::Result<()> {
    if v <= 0x7f {
        w.write_all(&[v as u8])
    } else if v <= u8::MAX as u64 {
        w.write_all(&[0xcc, v as u8])
    } else if v <= u16::MAX as u64 {
        let b = (v as u16).to_be_bytes();
        w.write_all(&[0xcd, b[0], b[1]])
    } else if v <= u32::MAX as u64 {
        let b = (v as u32).to_be_bytes();
        w.write_all(&[0xce, b[0], b[1], b[2], b[3]])
    } else {
        let b = v.to_be_bytes();
        w.write_all(&[0xcf, b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    }
}

pub fn write_str(w: &mut impl Write, s: &str) -> io::Result<()> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    if len <= 31 {
        w.write_all(&[0xa0 | len as u8])?;
    } else if len <= u8::MAX as usize {
        w.write_all(&[0xd9, len as u8])?;
    } else if len <= u16::MAX as usize {
        let b = (len as u16).to_be_bytes();
        w.write_all(&[0xda, b[0], b[1]])?;
    } else {
        let b = u32::try_from(len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "文字列が長すぎる"))?
            .to_be_bytes();
        w.write_all(&[0xdb, b[0], b[1], b[2], b[3]])?;
    }
    w.write_all(bytes)
}

pub fn write_opt_str(w: &mut impl Write, s: Option<&str>) -> io::Result<()> {
    match s {
        Some(s) => write_str(w, s),
        None => write_nil(w),
    }
}

pub fn write_array_len(w: &mut impl Write, len: usize) -> io::Result<()> {
    if len <= 15 {
        w.write_all(&[0x90 | len as u8])
    } else if len <= u16::MAX as usize {
        let b = (len as u16).to_be_bytes();
        w.write_all(&[0xdc, b[0], b[1]])
    } else {
        let b = u32::try_from(len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "配列が長すぎる"))?
            .to_be_bytes();
        w.write_all(&[0xdd, b[0], b[1], b[2], b[3]])
    }
}

pub fn write_map_len(w: &mut impl Write, len: usize) -> io::Result<()> {
    if len <= 15 {
        w.write_all(&[0x80 | len as u8])
    } else if len <= u16::MAX as usize {
        let b = (len as u16).to_be_bytes();
        w.write_all(&[0xde, b[0], b[1]])
    } else {
        let b = u32::try_from(len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "マップが長すぎる"))?
            .to_be_bytes();
        w.write_all(&[0xdf, b[0], b[1], b[2], b[3]])
    }
}
