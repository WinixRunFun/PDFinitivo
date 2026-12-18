//! Decodificador lento y genérico, símbolo a símbolo, para las partes cortas del inflado
//! paralelo: el arranque especulativo con ventana desconocida (salida `u16` con marcadores) y la
//! búsqueda del punto de sincronía con el trozo siguiente.
//!
//! Marcadores: un valor `v` en `256..256 + 32768` es "el byte `v - 256` de la ventana de 32 KiB
//! anterior al trozo" (alineada a su final); `MARCA_MALA` es una referencia más atrás que esa
//! ventana (stream inválido: se detecta al resolver).

use crate::nucleo::{mascara, simbolo_lento, Bloque, Estado, Lector, Simbolo};
use crate::tablas::{fija_combinada, DIST_BASE, FIJA_MASK};
use crate::Error;

pub const VENTANA: usize = 32 * 1024;
pub const MARCA_MALA: u16 = u16::MAX;

pub trait Salida {
    fn progresar_fijo(&mut self, l: &mut Lector, inp: &[u8], limite: u64) -> bool;
    fn len(&self) -> usize;
    /// Entrada de literal(es) de la tabla (1 o 2 literales).
    fn lits(&mut self, e: u32);
    fn copia(&mut self, len: usize, dist: usize) -> Result<(), Error>;
    fn bytes(&mut self, b: &[u8]);
    /// Sitio libre (en símbolos de salida) antes del tope.
    fn libre(&self) -> usize;
    /// Los últimos 32 KiB no tienen marcadores.
    fn limpio(&self) -> bool;
    /// Toca mirar si los marcadores que quedan caben en un byte.
    fn revisar(&self) -> bool {
        false
    }
}

pub struct SalidaU16 {
    pub v: Vec<u16>,
    /// Índice tras el último marcador escrito.
    pub ultima: usize,
    pub tope: usize,
    /// Longitud de salida a partir de la cual se para con `ParadaL::Revisar`.
    pub revisar: usize,
}

impl Salida for SalidaU16 {
    // Un marcador es un símbolo literal en un alfabeto más grande. LZ77
    // solo copia símbolos. Podemos retrasar la comprobación de si ya es
    // posible volver a bytes hasta después de un lote de copias.
    fn progresar_fijo(&mut self, l: &mut Lector, inp: &[u8], limite: u64) -> bool {
        let ini = self.v.len();
        if ini < VENTANA || self.libre() < 1024 || l.pos + 8 > inp.len() {
            return false;
        }
        let t = fija_combinada();
        let hasta = (ini + VENTANA).min(self.tope - 260);
        self.v.resize(hasta + 260, 0);
        let v = &mut self.v[..];
        let mut p = ini;
        while p < hasta && l.bits() < limite && l.pos + 8 <= inp.len() {
            l.rellenar(inp);
            let bits = l.bb;
            let e = t[(bits & FIJA_MASK) as usize];
            let n = ((e >> 15) & 511) as usize;
            if n == 0 {
                let mut prueba = *l;
                let Ok(Simbolo::Copia { len, dist }) =
                    simbolo_lento(&mut prueba, inp, crate::tablas::fijas()) else { break };
                *l = prueba;
                if dist >= len {
                    v.copy_within(p-dist..p-dist+len, p);
                } else {
                    for j in 0..len { v[p+j] = v[p+j-dist]; }
                }
                p += len;
                continue;
            }
            let total = e & 31;
            let shift = (e >> 5) & 31;
            let d = DIST_BASE[((e >> 10) & 31) as usize] as usize
                + ((bits >> shift) & mascara(total - shift)) as usize;
            l.consumir(total);
            if n == 1 {
                v[p] = (e >> 24) as u16;
            } else if d >= 8 && n <= 8 {
                v.copy_within(p-d..p-d+8, p);
            } else {
                for j in 0..n { v[p+j] = v[p+j-d]; }
            }
            p += n;
        }
        self.v.truncate(p);
        if let Some(i) = self.v[ini..].iter().rposition(|&x| x >= 256) {
            self.ultima = ini + i + 1;
        }
        p != ini
    }
    fn len(&self) -> usize {
        self.v.len()
    }
    #[inline]
    fn lits(&mut self, e: u32) {
        self.v.push(((e >> 8) & 0xff) as u16);
        if e & crate::tablas::LIT2 != 0 {
            self.v.push(((e >> 16) & 0xff) as u16);
        }
    }
    fn copia(&mut self, len: usize, dist: usize) -> Result<(), Error> {
        let n = self.v.len();
        self.v.reserve(len);
        if dist <= n {
            let mut marca = false;
            for i in 0..len {
                let x = self.v[n - dist + i];
                marca |= x >= 256;
                self.v.push(x);
            }
            if marca {
                // El último marcador copiado: basta con una cota (el final de la copia).
                let mut k = n + len;
                while k > n && self.v[k - 1] < 256 {
                    k -= 1;
                }
                self.ultima = self.ultima.max(k);
            }
        } else {
            for i in 0..len {
                let q = n + i;
                let x = if q >= dist {
                    self.v[q - dist]
                } else {
                    let atras = dist - q; // 1..
                    if atras <= VENTANA {
                        (256 + VENTANA - atras) as u16
                    } else {
                        MARCA_MALA
                    }
                };
                self.v.push(x);
            }
            let mut k = n + len;
            while k > n && self.v[k - 1] < 256 {
                k -= 1;
            }
            self.ultima = self.ultima.max(k);
        }
        Ok(())
    }
    fn bytes(&mut self, b: &[u8]) {
        self.v.extend(b.iter().map(|&x| x as u16));
    }
    fn libre(&self) -> usize {
        self.tope.saturating_sub(self.v.len())
    }
    fn limpio(&self) -> bool {
        self.v.len() >= self.ultima + VENTANA
    }
    fn revisar(&self) -> bool {
        self.v.len() >= self.revisar
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParadaL {
    Limite,
    FinStream,
    SinEspacio,
    /// Ventana limpia de marcadores (solo si se pidió).
    Limpio,
    /// La salida ha llegado a la longitud pedida para revisar los marcadores.
    Revisar,
    EobDesconocido,
}

/// Decodificación lenta y genérica. Para en una frontera (de símbolo si `por_simbolo`, si no de
/// bloque) en o tras el bit `limite`; con `parar_limpio`, en cuanto la ventana no tiene marcadores.
pub fn inflar_lento<S: Salida>(
    st: &mut Estado,
    inp: &[u8],
    out: &mut S,
    limite: u64,
    por_simbolo: bool,
    parar_limpio: bool,
) -> Result<ParadaL, Error> {
    let lim_simbolo = if por_simbolo { limite } else { u64::MAX };
    loop {
        match st.bloque {
            Bloque::Cabecera => {
                if st.final_ {
                    st.bloque = Bloque::Fin;
                    continue;
                }
                if st.bits() >= limite {
                    return Ok(ParadaL::Limite);
                }
                st.leer_cabecera(inp)?;
            }
            Bloque::LenAlmacenado => st.leer_len_almacenado(inp)?,
            Bloque::Almacenado(n) => {
                let b = st.bits();
                if b >= lim_simbolo {
                    return Ok(ParadaL::Limite);
                }
                let libre = out.libre();
                if libre == 0 {
                    return Ok(ParadaL::SinEspacio);
                }
                let hasta_lim = ((lim_simbolo - b).div_ceil(8)).min(usize::MAX as u64) as usize;
                let disp = inp.len().saturating_sub(st.l.pos);
                let c = (n as usize).min(libre).min(disp).min(hasta_lim);
                out.bytes(&inp[st.l.pos..st.l.pos + c]);
                st.l.pos += c;
                let resto = n - c as u32;
                st.bloque = if resto == 0 { Bloque::Cabecera } else { Bloque::Almacenado(resto) };
                if resto != 0 && c == disp {
                    return Err(Error::Truncado);
                }
            }
            Bloque::Huffman => loop {
                if st.bits() >= lim_simbolo {
                    return Ok(ParadaL::Limite);
                }
                if out.libre() < 260 {
                    return Ok(ParadaL::SinEspacio);
                }
                if parar_limpio && out.limpio() {
                    return Ok(ParadaL::Limpio);
                }
                if out.revisar() {
                    return Ok(ParadaL::Revisar);
                }
                if st.fijas && out.progresar_fijo(&mut st.l, inp, lim_simbolo) {
                    continue;
                }
                let (l, t) = st.partes();
                let s = simbolo_lento(l, inp, t)?;
                if st.l.rebasado(inp) {
                    return Err(Error::Truncado);
                }
                match s {
                    Simbolo::Lits(e) => out.lits(e),
                    Simbolo::Copia { len, dist } => out.copia(len, dist)?,
                    Simbolo::FinBloque => {
                        st.bloque = Bloque::Cabecera;
                        if st.final_desconocido {
                            st.final_desconocido = false;
                            st.final_ = false;
                            return Ok(ParadaL::EobDesconocido);
                        }
                        break;
                    }
                }
            },
            Bloque::Fin => return Ok(ParadaL::FinStream),
        }
    }
}

#[cfg(test)]
mod pruebas_fijas {
    use super::*;

    #[test]
    fn copias_fijas_con_marcadores_limite_y_solapamiento() {
        // Símbolos de un bloque fijo, sin cabecera. La primera copia lee
        // desde 32 KiB atrás. La segunda repite el último símbolo.
        let mut entrada = Vec::new();
        let mut bit = 0usize;
        let mut poner = |codigo: u32, n: usize| {
            for j in (0..n).rev() {
                if bit % 8 == 0 { entrada.push(0u8); }
                entrada[bit / 8] |= (((codigo >> j) & 1) as u8) << (bit % 8);
                bit += 1;
            }
        };
        poner(4, 7); // longitud 6
        poner(29, 5);
        poner(8191, 13); // distancia 32768
        poner(197, 8); // longitud 258
        poner(0, 5); // distancia 1
        poner(48 + 65, 8); // A
        poner(400 + 111, 9); // 255
        poner(0, 7); // fin de bloque
        entrada.extend_from_slice(&[0; 16]);
        let mut l = Lector { bb: 0, nb: 0, pos: 0 };
        let mut out = SalidaU16 { v: vec![1; VENTANA], ultima: 6, tope: VENTANA + 2048, revisar: usize::MAX };
        out.v[5] = 1234;
        assert!(out.progresar_fijo(&mut l, &entrada, 24));
        assert_eq!(l.bits(), 25);
        assert_eq!(&out.v[VENTANA..], &[1, 1, 1, 1, 1, 1234]);
        assert_eq!(out.ultima, VENTANA + 6);
        assert!(out.progresar_fijo(&mut l, &entrada, u64::MAX));
        assert_eq!(l.bits(), 55);
        assert_eq!(out.ultima, VENTANA + 264);
        assert_eq!(&out.v[VENTANA + 6..out.ultima], &[1234; 258]);
        assert_eq!(&out.v[out.ultima..], &[65, 255]);
        assert!(!out.progresar_fijo(&mut l, &entrada, u64::MAX));
        assert_eq!(l.bits(), 55);
    }
}
