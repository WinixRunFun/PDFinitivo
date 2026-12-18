//! Lectura big-endian con comprobación de límites. Nada aquí puede entrar en pánico.

use crate::Error;

#[inline]
pub fn u8_(d: &[u8], o: usize) -> Result<u8, Error> {
    d.get(o).copied().ok_or(Error::Truncado)
}

#[inline]
pub fn u16_(d: &[u8], o: usize) -> Result<u16, Error> {
    match d.get(o..o.wrapping_add(2)) {
        Some(b) => Ok(u16::from_be_bytes([b[0], b[1]])),
        None => Err(Error::Truncado),
    }
}

#[inline]
pub fn i16_(d: &[u8], o: usize) -> Result<i16, Error> {
    u16_(d, o).map(|v| v as i16)
}

#[inline]
pub fn u32_(d: &[u8], o: usize) -> Result<u32, Error> {
    match d.get(o..o.wrapping_add(4)) {
        Some(b) => Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]])),
        None => Err(Error::Truncado),
    }
}

/// Entero sin signo de `n` bytes (1..=4), como los offsets de CFF.
#[inline]
pub fn un(d: &[u8], o: usize, n: usize) -> Result<u32, Error> {
    let b = d.get(o..o.wrapping_add(n)).ok_or(Error::Truncado)?;
    let mut v = 0u32;
    for &x in b {
        v = (v << 8) | x as u32;
    }
    Ok(v)
}

/// Subslice con comprobación.
#[inline]
pub fn trozo(d: &[u8], o: usize, n: usize) -> Result<&[u8], Error> {
    d.get(o..o.checked_add(n).ok_or(Error::Truncado)?)
        .ok_or(Error::Truncado)
}
