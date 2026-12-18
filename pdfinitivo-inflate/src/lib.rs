//! pdfinitivo-inflate: decodificador DEFLATE / zlib propio, sin dependencias.
//!
//! - [`zlib_a_vec`] / [`deflate_a_vec`]: decodificación secuencial rápida a un `Vec`.
//! - [`Inflador`]: streaming con memoria acotada (ventana de 32 KiB + búfer).
//! - [`zlib_paralelo`]: un único stream zlib decodificado con varios hilos (búsqueda de
//!   inicios de bloque a ciegas, ventana desconocida con marcadores y cosido posterior).
//!
//! Tolerante como debe serlo un lector de PDF: cabecera zlib ausente o mala → DEFLATE crudo;
//! adler32 no se comprueba; ante datos truncados o corruptos se devuelve error, pero la salida
//! conserva todo lo decodificado hasta ese punto.

mod buscar;
mod marcas;
mod nucleo;
mod paralelo;
mod tablas;

use nucleo::{inflar, Bloque, Estado, Parada, MARGEN};

pub use paralelo::{zlib_paralelo, zlib_paralelo_a_vec, zlib_paralelo_soltando, Soltar};
#[doc(hidden)]
pub use paralelo::zlib_paralelo_param;
#[doc(hidden)]
pub use paralelo::{CHOQUES, COMPACTAS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Datos DEFLATE inválidos.
    Datos(&'static str),
    /// La entrada se acabó antes del final del stream.
    Truncado,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Datos(m) => write!(f, "deflate: {m}"),
            Error::Truncado => write!(f, "deflate: datos truncados"),
        }
    }
}

impl std::error::Error for Error {}

/// Bytes de cabecera zlib que hay que saltar (0 si no hay una cabecera válida).
pub(crate) fn cabecera_zlib(input: &[u8]) -> usize {
    if input.len() < 2 {
        return 0;
    }
    let (cmf, flg) = (input[0], input[1]);
    if cmf & 0x0f != 8 || cmf >> 4 > 7 || (cmf as u16 * 256 + flg as u16) % 31 != 0 {
        return 0;
    }
    // Diccionario preestablecido: se salta su identificador; las referencias a él fallarán.
    if flg & 0x20 != 0 {
        return 6.min(input.len());
    }
    2
}

/// Decodifica un stream zlib (cabecera de 2 bytes + DEFLATE + adler32) añadiendo a `out`.
///
/// Sin cabecera válida se intenta como DEFLATE crudo. El adler32 no se comprueba. Si hay error,
/// `out` conserva lo decodificado hasta entonces.
pub fn zlib_a_vec(input: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
    let h = cabecera_zlib(input);
    deflate_a_vec(&input[h..], out).map(|_| ())
}

/// Decodifica DEFLATE crudo añadiendo a `out`. Devuelve los bytes de entrada consumidos.
pub fn deflate_a_vec(input: &[u8], out: &mut Vec<u8>) -> Result<usize, Error> {
    let base = out.len();
    // Estimación inicial: la mayoría de streams de PDF comprimen entre 2x y 6x.
    let estimado = input.len().saturating_mul(4).clamp(4096, 1 << 30);
    out.reserve(estimado + MARGEN);
    let mut st = Estado::nuevo(input, 0, Bloque::Cabecera);
    loop {
        match inflar(&mut st, input, out, base, u64::MAX, false)? {
            Parada::FinStream => return Ok(st.bits().div_ceil(8).min(input.len() as u64) as usize),
            Parada::SinEspacio => out.reserve(out.capacity().max(MARGEN * 4)),
            Parada::Limite | Parada::EobDesconocido => unreachable!(),
        }
    }
}

/// Tamaño del búfer de salida del [`Inflador`] (aparte de la ventana).
const INFLADOR_BUF: usize = 256 * 1024;
const VENTANA: usize = 32 * 1024;

/// Decodificador en streaming con memoria acotada: ventana de 32 KiB + un búfer de 256 KiB.
pub struct Inflador<'a> {
    input: &'a [u8],
    st: Estado,
    buf: Vec<u8>,
    leido: usize,
    terminado: bool,
    error: Option<Error>,
}

impl<'a> Inflador<'a> {
    /// Stream zlib (si la cabecera no es válida, DEFLATE crudo).
    pub fn zlib(input: &'a [u8]) -> Self {
        let h = cabecera_zlib(input);
        Self::deflate(&input[h..])
    }

    /// Stream DEFLATE crudo.
    pub fn deflate(input: &'a [u8]) -> Self {
        Inflador {
            input,
            st: Estado::nuevo(input, 0, Bloque::Cabecera),
            buf: Vec::with_capacity(VENTANA + INFLADOR_BUF + MARGEN),
            leido: 0,
            terminado: false,
            error: None,
        }
    }

    /// Bytes de entrada consumidos hasta ahora.
    pub fn consumidos(&self) -> usize {
        (self.st.bits().div_ceil(8) as usize).min(self.input.len())
    }

    /// Llena `buf` con los siguientes bytes. `Ok(0)` = fin del stream (o `buf` vacío).
    /// Tras un error, primero se entregan los bytes decodificados antes de él.
    pub fn leer(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.leido < self.buf.len() {
                let n = (self.buf.len() - self.leido).min(buf.len());
                buf[..n].copy_from_slice(&self.buf[self.leido..self.leido + n]);
                self.leido += n;
                return Ok(n);
            }
            if self.terminado {
                return match self.error {
                    Some(e) => Err(e),
                    None => Ok(0),
                };
            }
            if self.buf.capacity() - self.buf.len() < MARGEN * 4 {
                // Deslizar: se quedan los últimos 32 KiB como ventana.
                let n = self.buf.len();
                self.buf.copy_within(n - VENTANA..n, 0);
                self.buf.truncate(VENTANA);
                self.leido = VENTANA;
            }
            match inflar(&mut self.st, self.input, &mut self.buf, 0, u64::MAX, false) {
                Ok(Parada::FinStream) => self.terminado = true,
                Ok(_) => {}
                Err(e) => {
                    self.terminado = true;
                    self.error = Some(e);
                }
            }
        }
    }
}

impl std::io::Read for Inflador<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.leer(buf).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }
}

/// Diagnóstico interno (estadísticas de un stream). No es API estable.
#[doc(hidden)]
pub mod diag {
    use crate::nucleo::*;
    use crate::tablas::*;

    #[derive(Default, Debug)]
    pub struct Stats {
        pub bloques: [u64; 3],
        pub bits_bloques: u64,
        pub literales: u64,
        pub entradas_lit: u64,
        pub pares: u64,
        pub sub: u64,
        pub copias: u64,
        pub bytes_copia: u64,
        pub dist_cortas: [u64; 17],
        pub dist_log: [u64; 17],
        pub len_hist: Vec<u64>,
        pub hist_lit_len: [u64; 16],
    }

    /// Recorre el stream DEFLATE con el camino lento y cuenta.
    pub fn estadisticas(inp: &[u8], max_bloques: usize) -> Stats {
        let mut s = Stats { len_hist: vec![0; 260], ..Default::default() };
        let mut st = Estado::nuevo(inp, 0, Bloque::Cabecera);
        let mut n = 0;
        while n < max_bloques && !st.final_ {
            let b0 = st.bits();
            if st.leer_cabecera(inp).is_err() {
                break;
            }
            match st.bloque {
                Bloque::Huffman => s.bloques[if st.fijas { 1 } else { 2 }] += 1,
                _ => {
                    s.bloques[0] += 1;
                    break;
                }
            }
            loop {
                let (l, t) = st.partes();
                let e = t.lit[(l.bb & LIT_MASK) as usize];
                if e & SUB != 0 {
                    s.sub += 1;
                }
                if e & LIT != 0 {
                    s.hist_lit_len[(e & 0xff) as usize] += 1;
                }
                match simbolo_lento(l, inp, t) {
                    Ok(Simbolo::Lits(e)) => {
                        s.entradas_lit += 1;
                        s.literales += 1 + ((e >> 30) & 1) as u64;
                        s.pares += ((e >> 30) & 1) as u64;
                    }
                    Ok(Simbolo::Copia { len, dist }) => {
                        s.copias += 1;
                        s.bytes_copia += len as u64;
                        s.dist_cortas[dist.min(16)] += 1;
                        s.dist_log[(64 - (dist as u64).leading_zeros()) as usize] += 1;
                        s.len_hist[len] += 1;
                    }
                    Ok(Simbolo::FinBloque) => break,
                    Err(_) => return s,
                }
            }
            s.bits_bloques += st.bits() - b0;
            st.bloque = Bloque::Cabecera;
            n += 1;
        }
        s
    }
}

/// Experimentos de lectura de bits sobre un bloque fijo (solo recorre símbolos).
#[doc(hidden)]
pub mod experimento {
    use crate::nucleo::mascara;
    use crate::tablas::*;

    #[inline(always)]
    fn excepcional(bits: u64) -> u32 {
        // Consumo de un símbolo excepcional con las tablas generales del Huffman fijo.
        let f = fijas();
        let e = f.lit[(bits & LIT_MASK) as usize];
        if e & FIN != 0 || e & MALO != 0 {
            return 0;
        }
        let tot = e & 0xff;
        let d = f.dist[((bits >> tot) & DIST_MASK) as usize];
        tot + (d & 0xff)
    }

    /// Variante A: búfer de bits con desplazamiento (la del decodificador).
    pub fn variante_a(inp: &[u8], max: usize) -> (u64, usize) {
        let ct = fija_combinada();
        let (mut bb, mut nb, mut pos) = (0u64, 0u32, 0usize);
        let mut suma = 0u64;
        let mut n = 0;
        let rell = |bb: &mut u64, nb: &mut u32, pos: &mut usize| {
            let w = u64::from_le_bytes(inp[*pos..*pos + 8].try_into().unwrap());
            *bb |= w << *nb;
            *pos += 7 - ((*nb >> 3) & 7) as usize;
            *nb |= 56;
        };
        rell(&mut bb, &mut nb, &mut pos);
        bb >>= 3;
        nb -= 3;
        while n < max && pos + 16 < inp.len() {
            rell(&mut bb, &mut nb, &mut pos);
            let e = ct[(bb & FIJA_MASK) as usize];
            let tot = if (e >> 15) & 0x1ff == 0 { excepcional(bb) } else { e & 31 };
            if tot == 0 {
                break;
            }
            suma = suma.wrapping_add(e as u64);
            bb >>= tot;
            nb -= tot;
            n += 1;
        }
        (suma, n)
    }

    /// Variante B: posición absoluta de bit; cada símbolo usa la palabra cargada en la
    /// posición del símbolo anterior (la carga sale de la cadena crítica).
    pub fn variante_b(inp: &[u8], max: usize) -> (u64, usize) {
        let ct = fija_combinada();
        let ip = inp.as_ptr();
        let mut p: usize = 3; // bit absoluto
        let mut w = u64::from_le_bytes(inp[0..8].try_into().unwrap());
        let mut off: u32 = 3; // p - 8 * byte de w
        let mut suma = 0u64;
        let mut n = 0;
        let lim = (inp.len() - 16) * 8;
        while n < max && p < lim {
            let bits = w >> off;
            // Palabra para el símbolo siguiente, cargada ya desde la posición actual.
            let w2 = unsafe { u64::from_le(std::ptr::read_unaligned(ip.add(p >> 3) as *const u64)) };
            let e = ct[(bits & FIJA_MASK) as usize];
            let tot = if (e >> 15) & 0x1ff == 0 { excepcional(bits) } else { e & 31 };
            if tot == 0 {
                break;
            }
            suma = suma.wrapping_add(e as u64);
            off = (p & 7) as u32 + tot;
            p += tot as usize;
            w = w2;
            n += 1;
        }
        let _ = mascara(1);
        (suma, n)
    }
}
