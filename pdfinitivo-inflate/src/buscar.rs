//! Búsqueda a ciegas de un punto desde el que empezar a decodificar un trozo del stream.
//!
//! Dos estrategias, en este orden:
//!
//! 1. **Dentro de un bloque con Huffman fijo.** El código fijo no depende del bloque, así que se
//!    puede decodificar desde cualquier bit: tras unos pocos símbolos basura el decodificador cae
//!    en sincronía con los símbolos de verdad (los códigos de Huffman se resincronizan solos).
//!    Se lanzan `CAMINOS` decodificaciones desde bits consecutivos y se avanzan hasta que todas
//!    pasan por la misma posición; desde ahí son idénticas. Se toma como arranque una posición
//!    `TRAS_FUSION` símbolos más adelante en ese camino común (para entonces el camino verdadero
//!    también se ha fundido con él, salvo mala suerte que el cosido detecta) y se exige que siga
//!    `VALIDAR` símbolos sin códigos inválidos: en datos que no son Huffman fijo aparecen enseguida
//!    distancias 30/31 o longitudes 286/287.
//! 2. **Cabecera de bloque dinámico** (validación completa: código de longitudes completo,
//!    longitudes coherentes, códigos de literales y distancias completos y con fin de bloque) o
//!    **bloque almacenado** (LEN/NLEN y cabecera plausible del bloque siguiente).
//!
//! El trozo anterior, al decodificar, para justo en el arranque elegido (o lo rebasa, y entonces
//! el cosido rehace este trozo desde el estado verdadero).

use crate::nucleo::{leer_longitudes, Lector};
use crate::tablas::*;

/// Decodificaciones de prueba (una por bit de arranque consecutivo).
const CAMINOS: u64 = 8;
/// Símbolos tras la fusión de todos los caminos hasta el arranque elegido.
const TRAS_FUSION: usize = 48;
/// Símbolos válidos exigidos tras el arranque.
const VALIDAR: usize = 1024;
/// Bits como mucho para que los caminos se fundan.
const FUSION_MAX: u64 = 1 << 14;
/// Hasta dónde se busca una cabecera dinámica o almacenada (bytes desde el inicio del trozo).
const BUSQUEDA_MAX: usize = 4 << 20;

#[derive(Debug)]
pub enum Analisis {
    /// Nada utilizable: el trozo anterior debe seguir hasta cubrirlo.
    Nada,
    /// Frontera de bloque (cabecera dinámica u otra tras un fin de bloque) en este bit.
    Cabecera(u64),
    /// Bloque almacenado (no final) cuyo LEN empieza en este byte.
    Almacenado(usize),
    /// Inicio de símbolo a mitad de un bloque con Huffman fijo, en este bit.
    Fijo(u64),
}

pub fn analizar(inp: &[u8], desde: usize, hasta: usize) -> Analisis {
    if let Some(a) = probar_fijo(inp, desde) {
        return a;
    }
    // Un primer intento fallido puede deberse a la posición elegida dentro
    // de un símbolo. Probar otra zona antes del barrido bit a bit. Aceptar
    // solo un camino fijo validado y mantener la verificación al coser.
    for salto in [256, 4096] {
        if hasta.saturating_sub(desde) > salto {
            if let Some(Analisis::Fijo(b)) = probar_fijo(inp, desde + salto) {
                if b < hasta as u64 * 8 {
                    return Analisis::Fijo(b);
                }
            }
        }
    }
    buscar_cabecera(inp, desde, hasta.min(desde + BUSQUEDA_MAX))
}

enum Paso {
    /// Bits del símbolo.
    Simbolo(u64),
    Fin(u64),
    Malo,
}

/// Un símbolo del Huffman fijo en el bit `b` (sin mirar la ventana).
#[inline]
fn paso_fijo(inp: &[u8], b: u64) -> Paso {
    let f = fijas();
    let w = palabra(inp, b);
    let e = f.lit[(w & LIT_MASK) as usize];
    if e & LIT != 0 {
        return Paso::Simbolo((e & 0xff) as u64);
    }
    if e & MALO != 0 {
        return Paso::Malo;
    }
    if e & FIN != 0 {
        return Paso::Fin((e & 0xff) as u64);
    }
    let tl = e & 0xff;
    let d = f.dist[((w >> tl) & DIST_MASK) as usize];
    if d & D_MALO != 0 {
        return Paso::Malo;
    }
    Paso::Simbolo((tl + (d & 0xff)) as u64)
}

fn probar_fijo(inp: &[u8], desde: usize) -> Option<Analisis> {
    let fin = (inp.len() as u64).saturating_sub(16) * 8;
    let b0 = desde as u64 * 8;
    // Caminos vivos (posición actual); los que dan un código inválido se descartan.
    let mut c: Vec<u64> = (0..CAMINOS).map(|k| b0 + k).collect();
    while c.len() > 1 {
        // Avanzar el más retrasado; si coincide con otro, se funden.
        let (i, &b) = c.iter().enumerate().min_by_key(|x| x.1)?;
        if b >= fin || b > b0 + FUSION_MAX {
            return None;
        }
        match paso_fijo(inp, b) {
            Paso::Simbolo(n) => c[i] = b + n,
            Paso::Fin(_) | Paso::Malo => {
                c.swap_remove(i);
                continue;
            }
        }
        let nb = c[i];
        if c.iter().filter(|&&x| x == nb).count() > 1 {
            c.swap_remove(i);
        }
    }
    let mut b = *c.first()?;
    let mut elegido = None;
    for n in 0..TRAS_FUSION + VALIDAR {
        if b >= fin {
            return None;
        }
        if n == TRAS_FUSION {
            elegido = Some(Analisis::Fijo(b));
        }
        match paso_fijo(inp, b) {
            Paso::Simbolo(k) => b += k,
            Paso::Malo => return None,
            // Un fin de bloque en el camino común: la frontera siguiente es un arranque mejor.
            Paso::Fin(k) => return if n >= 16 { Some(Analisis::Cabecera(b + k)) } else { None },
        }
    }
    elegido
}

#[inline]
pub(crate) fn palabra(inp: &[u8], bit: u64) -> u64 {
    let i = (bit / 8) as usize;
    let mut a = [0u8; 8];
    let n = inp.len().saturating_sub(i).min(8);
    a[..n].copy_from_slice(&inp[i..i + n]);
    u64::from_le_bytes(a) >> (bit % 8)
}

/// Validación completa de una cabecera de bloque dinámico (sin el bit BFINAL/BTYPE) en `bit`
/// (el bit tras los 3 de cabecera).
pub fn dinamico_valido(inp: &[u8], bit: u64) -> bool {
    let mut l = Lector { bb: 0, nb: 0, pos: (bit / 8) as usize };
    l.rellenar(inp);
    l.consumir((bit % 8) as u32);
    let mut lens = [0u8; 320];
    let Ok((nlit, ndist)) = leer_longitudes(&mut l, inp, &mut lens) else {
        return false;
    };
    completo(&lens[..nlit], false) && completo(&lens[nlit..nlit + ndist], true)
}

/// ¿Código completo? (o, para distancias, vacío o de un solo código de longitud 1).
fn completo(lens: &[u8], dist: bool) -> bool {
    let mut cuenta = [0u32; 16];
    for &x in lens {
        cuenta[x as usize] += 1;
    }
    let mut kraft = 0u32;
    let mut n = 0;
    for (l, &c) in cuenta.iter().enumerate().skip(1) {
        kraft += c << (15 - l);
        n += c;
    }
    kraft == 1 << 15 || (dist && (n == 0 || (n == 1 && cuenta[1] == 1)))
}

/// Contribuciones de Kraft (sobre 128) de las longitudes 0..7 del código de longitudes.
const KR: [u32; 8] = [0, 64, 32, 16, 8, 4, 2, 1];

/// ¿Hay una cabecera dinámica no final plausible en `b`? (filtro rápido + validación completa)
#[inline]
fn cabecera_dinamica(inp: &[u8], b: u64) -> bool {
    let w = palabra(inp, b);
    if w & 7 != 4 {
        return false;
    }
    let hlit = (w >> 3) & 31;
    let hdist = (w >> 8) & 31;
    if hlit > 29 || hdist > 29 {
        return false;
    }
    let ncl = ((w >> 13) & 15) as usize + 4;
    let w2 = palabra(inp, b + 17);
    let mut k = 0u32;
    for i in 0..ncl {
        k += KR[((w2 >> (3 * i)) & 7) as usize];
    }
    if k != 128 {
        return false;
    }
    dinamico_valido(inp, b + 3)
}

/// ¿Bloque almacenado no final con LEN en el byte `p`? Se exige LEN/NLEN y que el bloque
/// siguiente tenga una cabecera plausible (almacenado o dinámico válidos).
fn almacenado(inp: &[u8], p: usize) -> bool {
    if p == 0 || p + 4 > inp.len() {
        return false;
    }
    let len = u16::from_le_bytes([inp[p], inp[p + 1]]) as usize;
    let nlen = u16::from_le_bytes([inp[p + 2], inp[p + 3]]) as usize;
    if len != !nlen & 0xffff {
        return false;
    }
    // La cabecera (3 bits a cero y relleno) se comprueba al coser, cuando se sabe dónde acaba
    // el bloque anterior.
    let sig = p + 4 + len;
    if sig + 8 > inp.len() {
        return false;
    }
    let w = palabra(inp, sig as u64 * 8);
    match (w >> 1) & 3 {
        0 => {
            let q = sig + 1;
            q + 4 <= inp.len() && u16::from_le_bytes([inp[q], inp[q + 1]]) == !u16::from_le_bytes([inp[q + 2], inp[q + 3]])
        }
        2 => dinamico_valido(inp, sig as u64 * 8 + 3),
        _ => false,
    }
}

fn buscar_cabecera(inp: &[u8], desde: usize, hasta: usize) -> Analisis {
    let hasta = hasta.min(inp.len().saturating_sub(8));
    let mut p = desde;
    while p < hasta {
        // Candidatos dinámicos en los 8 bits de este byte (filtro por palabras).
        let w = palabra(inp, p as u64 * 8);
        // Bits b con (b, b+1, b+2) = (0, 0, 1).
        let mut m = !w & !(w >> 1) & (w >> 2) & 0xff;
        while m != 0 {
            let k = m.trailing_zeros() as u64;
            m &= m - 1;
            let b = p as u64 * 8 + k;
            if cabecera_dinamica(inp, b) {
                return Analisis::Cabecera(b);
            }
        }
        // Un almacenado cuyo LEN empieza en p + 1 tiene la cabecera en este byte o el anterior.
        if almacenado(inp, p + 1) {
            return Analisis::Almacenado(p + 1);
        }
        p += 1;
    }
    Analisis::Nada
}
