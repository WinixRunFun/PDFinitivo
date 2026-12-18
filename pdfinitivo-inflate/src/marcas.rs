//! Decodificador lento y genérico, símbolo a símbolo, para las partes cortas del inflado
//! paralelo: el arranque especulativo con ventana desconocida (salida `u16` con marcadores) y la
//! búsqueda del punto de sincronía con el trozo siguiente.
//!
//! Marcadores: un valor `v` en `256..256 + 32768` es "el byte `v - 256` de la ventana de 32 KiB
//! anterior al trozo" (alineada a su final); `MARCA_MALA` es una referencia más atrás que esa
//! ventana (stream inválido: se detecta al resolver).

use crate::nucleo::{simbolo_lento, Bloque, Estado, Simbolo};
use crate::Error;

pub const VENTANA: usize = 32 * 1024;
pub const MARCA_MALA: u16 = u16::MAX;

pub trait Salida {
    fn len(&self) -> usize;
    /// Entrada de literal(es) de la tabla (1 o 2 literales).
    fn lits(&mut self, e: u32);
    fn copia(&mut self, len: usize, dist: usize) -> Result<(), Error>;
    fn bytes(&mut self, b: &[u8]);
    /// Sitio libre (en símbolos de salida) antes del tope.
    fn libre(&self) -> usize;
    /// Los últimos 32 KiB no tienen marcadores.
    fn limpio(&self) -> bool;
}

pub struct SalidaU16 {
    pub v: Vec<u16>,
    /// Índice tras el último marcador escrito.
    pub ultima: usize,
    pub tope: usize,
}

impl Salida for SalidaU16 {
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParadaL {
    Limite,
    FinStream,
    SinEspacio,
    /// Ventana limpia de marcadores (solo si se pidió).
    Limpio,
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
