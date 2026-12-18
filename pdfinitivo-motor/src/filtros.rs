//! Filtros de streams (ISO 32000-1 §7.4). Los de imagen (DCT, JPX, JBIG2, CCITT) se dejan al
//! decodificador de imágenes: `decodificar` para en el primero y lo devuelve.

use crate::objetos::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FiltroImagen {
    Dct,
    Jpx,
    Jbig2,
    Ccitt,
}

pub struct Decodificado {
    pub datos: Vec<u8>,
    /// Filtro de imagen pendiente, con sus parámetros.
    pub pendiente: Option<(FiltroImagen, Option<Dic>)>,
    /// Hubo un error y los datos pueden estar incompletos.
    pub incompleto: bool,
}

pub fn nombre_filtro(n: &[u8]) -> &[u8] {
    match n {
        b"Fl" => b"FlateDecode",
        b"LZW" => b"LZWDecode",
        b"AHx" => b"ASCIIHexDecode",
        b"A85" => b"ASCII85Decode",
        b"RL" => b"RunLengthDecode",
        b"DCT" => b"DCTDecode",
        b"CCF" => b"CCITTFaxDecode",
        o => o,
    }
}

/// `filtros`: nombre y parámetros (ya resueltos) de cada filtro, en orden.
pub fn decodificar(crudo: &[u8], filtros: &[(Nombre, Option<Dic>)]) -> Decodificado {
    let mut actual: Option<Vec<u8>> = None;
    let mut incompleto = false;
    for (i, (n, parms)) in filtros.iter().enumerate() {
        let entrada: &[u8] = actual.as_deref().unwrap_or(crudo);
        let fi = match nombre_filtro(n.bytes()) {
            b"DCTDecode" => Some(FiltroImagen::Dct),
            b"JPXDecode" => Some(FiltroImagen::Jpx),
            b"JBIG2Decode" => Some(FiltroImagen::Jbig2),
            b"CCITTFaxDecode" => Some(FiltroImagen::Ccitt),
            _ => None,
        };
        if let Some(fi) = fi {
            let datos = actual.take().unwrap_or_else(|| crudo.to_vec());
            let _ = i;
            return Decodificado { datos, pendiente: Some((fi, parms.clone())), incompleto };
        }
        let salida = match nombre_filtro(n.bytes()) {
            b"FlateDecode" => {
                let mut v = Vec::with_capacity(entrada.len() * 4);
                if crate::zlib::a_vec(entrada, &mut v).is_err() {
                    incompleto = true;
                }
                predictor(v, parms.as_ref())
            }
            b"LZWDecode" => {
                let temprano = parms.as_ref().and_then(|p| p.get(b"EarlyChange")).and_then(|o| o.entero()).unwrap_or(1) != 0;
                predictor(lzw(entrada, temprano), parms.as_ref())
            }
            b"ASCIIHexDecode" => ascii_hex(entrada),
            b"ASCII85Decode" => ascii85(entrada),
            b"RunLengthDecode" => run_length(entrada),
            b"Crypt" => entrada.to_vec(),
            _ => {
                incompleto = true;
                entrada.to_vec()
            }
        };
        actual = Some(salida);
    }
    Decodificado { datos: actual.unwrap_or_else(|| crudo.to_vec()), pendiente: None, incompleto }
}

fn parm(p: Option<&Dic>, k: &[u8], def: i64) -> i64 {
    p.and_then(|d| d.get(k)).and_then(|o| o.entero()).unwrap_or(def)
}

pub fn predictor(datos: Vec<u8>, parms: Option<&Dic>) -> Vec<u8> {
    let pred = parm(parms, b"Predictor", 1);
    if pred < 2 {
        return datos;
    }
    let colores = parm(parms, b"Colors", 1).clamp(1, 64) as usize;
    let bpc = parm(parms, b"BitsPerComponent", 8).clamp(1, 16) as usize;
    let columnas = parm(parms, b"Columns", 1).max(1) as usize;
    let bpp = ((colores * bpc) + 7) / 8;
    let fila = (colores * bpc * columnas + 7) / 8;
    if pred == 2 {
        // TIFF: diferencia horizontal.
        let mut d = datos;
        if bpc == 8 {
            for f in d.chunks_mut(fila) {
                for i in bpp..f.len() {
                    f[i] = f[i].wrapping_add(f[i - bpp]);
                }
            }
        } else if bpc == 16 {
            for f in d.chunks_mut(fila) {
                let mut i = colores * 2;
                while i + 1 < f.len() {
                    let v = u16::from_be_bytes([f[i], f[i + 1]]).wrapping_add(u16::from_be_bytes([f[i - colores * 2], f[i + 1 - colores * 2]]));
                    f[i..i + 2].copy_from_slice(&v.to_be_bytes());
                    i += 2;
                }
            }
        } else {
            // Componentes de menos de 8 bits.
            let mascara = (1u32 << bpc) - 1;
            for f in d.chunks_mut(fila) {
                let mut prev = vec![0u32; colores];
                for x in 0..columnas {
                    for c in 0..colores {
                        let bit = (x * colores + c) * bpc;
                        let v = leer_bits(f, bit, bpc);
                        let n = (v + prev[c]) & mascara;
                        prev[c] = n;
                        escribir_bits(f, bit, bpc, n);
                    }
                }
            }
        }
        return d;
    }
    // PNG: cada fila lleva un byte con su tipo de filtro.
    let mut sal = Vec::with_capacity(datos.len());
    let mut previa = vec![0u8; fila];
    let mut actual = vec![0u8; fila];
    let mut p = 0;
    while p < datos.len() {
        let tipo = datos[p];
        p += 1;
        let n = fila.min(datos.len() - p);
        actual[..n].copy_from_slice(&datos[p..p + n]);
        for b in &mut actual[n..] {
            *b = 0;
        }
        p += n;
        match tipo {
            1 => {
                for i in bpp..fila {
                    actual[i] = actual[i].wrapping_add(actual[i - bpp]);
                }
            }
            2 => {
                for i in 0..fila {
                    actual[i] = actual[i].wrapping_add(previa[i]);
                }
            }
            3 => {
                for i in 0..fila {
                    let a = if i >= bpp { actual[i - bpp] as u16 } else { 0 };
                    actual[i] = actual[i].wrapping_add(((a + previa[i] as u16) / 2) as u8);
                }
            }
            4 => {
                for i in 0..fila {
                    let a = if i >= bpp { actual[i - bpp] as i16 } else { 0 };
                    let b = previa[i] as i16;
                    let c = if i >= bpp { previa[i - bpp] as i16 } else { 0 };
                    let pp = a + b - c;
                    let (pa, pb, pc) = ((pp - a).abs(), (pp - b).abs(), (pp - c).abs());
                    let pr = if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c };
                    actual[i] = actual[i].wrapping_add(pr as u8);
                }
            }
            _ => {}
        }
        sal.extend_from_slice(&actual[..n]);
        std::mem::swap(&mut previa, &mut actual);
    }
    sal
}

fn leer_bits(d: &[u8], bit: usize, n: usize) -> u32 {
    let mut v = 0u32;
    for k in 0..n {
        let b = bit + k;
        let byte = d.get(b / 8).copied().unwrap_or(0);
        v = (v << 1) | ((byte >> (7 - b % 8)) & 1) as u32;
    }
    v
}

fn escribir_bits(d: &mut [u8], bit: usize, n: usize, v: u32) {
    for k in 0..n {
        let b = bit + k;
        if b / 8 >= d.len() {
            return;
        }
        let m = 1u8 << (7 - b % 8);
        if (v >> (n - 1 - k)) & 1 != 0 {
            d[b / 8] |= m;
        } else {
            d[b / 8] &= !m;
        }
    }
}

pub fn ascii_hex(d: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(d.len() / 2);
    let mut alto: Option<u8> = None;
    for &c in d {
        if c == b'>' {
            break;
        }
        let h = crate::lexico::hex(c);
        if h == 255 {
            continue;
        }
        match alto {
            None => alto = Some(h),
            Some(a) => {
                v.push(a * 16 + h);
                alto = None
            }
        }
    }
    if let Some(a) = alto {
        v.push(a * 16);
    }
    v
}

pub fn ascii85(d: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(d.len() * 4 / 5);
    let mut grupo = [0u32; 5];
    let mut n = 0;
    let mut i = 0;
    // Se tolera el prefijo <~
    if d.starts_with(b"<~") {
        i = 2;
    }
    while i < d.len() {
        let c = d[i];
        i += 1;
        if c == b'~' {
            break;
        }
        if c == b'z' && n == 0 {
            v.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&c) {
            continue;
        }
        grupo[n] = (c - b'!') as u32;
        n += 1;
        if n == 5 {
            let x = grupo.iter().fold(0u32, |a, &g| a.wrapping_mul(85).wrapping_add(g));
            v.extend_from_slice(&x.to_be_bytes());
            n = 0;
        }
    }
    if n > 1 {
        for k in n..5 {
            grupo[k] = 84;
        }
        let x = grupo.iter().fold(0u32, |a, &g| a.wrapping_mul(85).wrapping_add(g));
        v.extend_from_slice(&x.to_be_bytes()[..n - 1]);
    }
    v
}

pub fn run_length(d: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(d.len() * 2);
    let mut i = 0;
    while i < d.len() {
        let l = d[i];
        i += 1;
        if l == 128 {
            break;
        }
        if l < 128 {
            let n = (l as usize + 1).min(d.len() - i);
            v.extend_from_slice(&d[i..i + n]);
            i += n;
        } else if i < d.len() {
            let n = 257 - l as usize;
            v.extend(std::iter::repeat(d[i]).take(n));
            i += 1;
        }
    }
    v
}

pub fn lzw(d: &[u8], temprano: bool) -> Vec<u8> {
    let mut sal = Vec::with_capacity(d.len() * 3);
    // Tabla: (prefijo, último byte, longitud). Se reconstruye hacia atrás.
    let mut pref: Vec<u16> = vec![0; 4096];
    let mut ult: Vec<u8> = vec![0; 4096];
    let mut long: Vec<u16> = vec![0; 4096];
    for i in 0..256 {
        ult[i] = i as u8;
        long[i] = 1;
    }
    let mut siguiente = 258usize;
    let mut ancho = 9;
    let mut previo: Option<u16> = None;
    let mut buf: u32 = 0;
    let mut nbits = 0;
    let mut p = 0;
    let mut tmp = Vec::new();
    loop {
        while nbits < ancho {
            if p >= d.len() {
                return sal;
            }
            buf = (buf << 8) | d[p] as u32;
            p += 1;
            nbits += 8;
        }
        let codigo = ((buf >> (nbits - ancho)) & ((1 << ancho) - 1)) as usize;
        nbits -= ancho;
        if codigo == 256 {
            siguiente = 258;
            ancho = 9;
            previo = None;
            continue;
        }
        if codigo == 257 {
            break;
        }
        let emitir = |c: usize, tmp: &mut Vec<u8>| {
            tmp.clear();
            let mut c = c;
            loop {
                tmp.push(ult[c]);
                if long[c] <= 1 {
                    break;
                }
                c = pref[c] as usize;
            }
            tmp.reverse();
        };
        if codigo < siguiente && (codigo < 256 || long[codigo] > 0) {
            emitir(codigo, &mut tmp);
            if let Some(pv) = previo {
                if siguiente < 4096 {
                    pref[siguiente] = pv;
                    ult[siguiente] = tmp[0];
                    long[siguiente] = long[pv as usize] + 1;
                    siguiente += 1;
                }
            }
        } else if let Some(pv) = previo {
            // KwKwK
            emitir(pv as usize, &mut tmp);
            let primero = tmp[0];
            tmp.push(primero);
            if siguiente < 4096 {
                pref[siguiente] = pv;
                ult[siguiente] = primero;
                long[siguiente] = long[pv as usize] + 1;
                siguiente += 1;
            }
        } else {
            break;
        }
        sal.extend_from_slice(&tmp);
        previo = Some(codigo as u16);
        let umbral = if temprano { siguiente + 1 } else { siguiente };
        ancho = if umbral > 2048 { 12 } else if umbral > 1024 { 11 } else if umbral > 512 { 10 } else { 9 };
    }
    sal
}

#[cfg(test)]
mod pruebas {
    use super::*;
    #[test]
    fn a85() {
        assert_eq!(ascii85(b"87cURD]j7BEbo80~>"), b"Hello world!".to_vec());
        assert_eq!(ascii85(b"<~z~>"), vec![0, 0, 0, 0]);
    }
    #[test]
    fn rl() {
        assert_eq!(run_length(&[2, b'a', b'b', b'c', 254, b'x', 128]), b"abcxxx".to_vec());
    }
}
