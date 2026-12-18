//! Núcleo del decodificador: estado reanudable, lector de bits, cabeceras de bloque y el bucle
//! rápido que escribe bytes.
//!
//! El estado solo se detiene entre símbolos (o dentro de un bloque almacenado), así que se puede
//! reanudar con otro búfer de salida: así funcionan el modo streaming, el crecimiento de `Vec` y
//! los trozos del decodificador paralelo.

use crate::tablas::*;
use crate::Error;

/// Holgura que el bucle rápido necesita al final de la salida: una copia de 258 bytes más las
/// escrituras por palabras que se pasan del final y los literales previos de la misma vuelta.
pub const MARGEN: usize = 320;

/// `MASCARAS[n] == (1 << n) - 1`.
static MASCARAS: [usize; 33] = {
    let mut m = [0usize; 33];
    let mut i = 0;
    while i < 33 {
        m[i] = if i == 0 { 0 } else { (u64::MAX >> (64 - i)) as usize };
        i += 1;
    }
    m
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bloque {
    /// Al principio de un bloque: toca leer la cabecera.
    Cabecera,
    /// Bloque almacenado alineado a byte, a punto de leer LEN/NLEN.
    LenAlmacenado,
    /// Dentro de un bloque almacenado con estos bytes por copiar.
    Almacenado(u32),
    /// Dentro de un bloque con Huffman.
    Huffman,
    /// Terminado el bloque final.
    Fin,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Parada {
    /// Se llegó a una frontera de bloque en o tras el límite de bits pedido.
    Limite,
    /// Fin del stream DEFLATE.
    FinStream,
    /// No queda sitio en la salida (quedan menos de `MARGEN` bytes libres).
    SinEspacio,
    /// Fin de un bloque cuya finalidad no se conocía (se sigue como si no fuera el final).
    EobDesconocido,
}

#[inline(always)]
pub fn mascara(n: u32) -> u64 {
    (1u64 << n) - 1
}

/// Lector de bits LSB primero sobre la entrada completa.
#[derive(Clone, Copy)]
pub struct Lector {
    /// Búfer de bits. Por encima de `nb` puede haber bits ya cargados que coinciden con los
    /// siguientes del flujo, o ceros.
    pub bb: u64,
    pub nb: u32,
    /// Siguiente byte de entrada por cargar (puede pasar del final: se leen ceros).
    pub pos: usize,
}

impl Lector {
    /// Bits consumidos desde el principio de la entrada.
    #[inline(always)]
    pub fn bits(&self) -> u64 {
        self.pos as u64 * 8 - self.nb as u64
    }

    #[inline(always)]
    pub fn rebasado(&self, inp: &[u8]) -> bool {
        self.bits() > inp.len() as u64 * 8
    }

    /// Deja al menos 57 bits en el búfer (ceros más allá del final de la entrada).
    #[inline(always)]
    pub fn rellenar(&mut self, inp: &[u8]) {
        if self.pos + 8 <= inp.len() {
            let w = u64::from_le_bytes(inp[self.pos..self.pos + 8].try_into().unwrap());
            self.bb |= w << self.nb;
            self.pos += 7 - ((self.nb >> 3) & 7) as usize;
            self.nb |= 56;
        } else {
            self.rellenar_final(inp);
        }
    }

    #[cold]
    fn rellenar_final(&mut self, inp: &[u8]) {
        self.bb &= mascara(self.nb);
        while self.nb <= 56 {
            let b = if self.pos < inp.len() { inp[self.pos] } else { 0 };
            self.bb |= (b as u64) << self.nb;
            self.nb += 8;
            self.pos += 1;
        }
    }

    #[inline(always)]
    pub fn consumir(&mut self, n: u32) {
        self.bb >>= n;
        self.nb -= n;
    }

    /// Lee `n` ≤ 32 bits.
    #[inline]
    pub fn leer(&mut self, inp: &[u8], n: u32) -> u32 {
        if self.nb < n {
            self.rellenar(inp);
        }
        let v = (self.bb & mascara(n)) as u32;
        self.consumir(n);
        v
    }

    /// Descarta los bits hasta la siguiente frontera de byte y devuelve los bytes enteros que
    /// quedaban en el búfer a la entrada (deja `nb == 0`).
    pub fn alinear(&mut self) {
        let r = self.nb % 8;
        self.consumir(r);
        self.pos -= (self.nb / 8) as usize;
        self.bb = 0;
        self.nb = 0;
    }
}

pub struct Estado {
    pub l: Lector,
    pub bloque: Bloque,
    pub final_: bool,
    /// No se sabe si el bloque en curso es el final (se empezó a mitad de un bloque fijo).
    /// Se supone que no; al llegar a su fin se avisa con `Parada::EobDesconocido`.
    pub final_desconocido: bool,
    pub fijas: bool,
    pub t: Box<Tablas>,
}

impl Estado {
    /// Estado al principio de un bloque (`Cabecera`) o de LEN/NLEN (`LenAlmacenado`, alineado)
    /// en el bit `bit` de la entrada.
    pub fn nuevo(inp: &[u8], bit: u64, bloque: Bloque) -> Estado {
        let mut e = Estado {
            l: Lector { bb: 0, nb: 0, pos: (bit / 8) as usize },
            bloque,
            final_: false,
            final_desconocido: false,
            fijas: false,
            t: Tablas::nuevas(),
        };
        let sobra = (bit % 8) as u32;
        if sobra != 0 {
            e.l.rellenar(inp);
            e.l.consumir(sobra);
        }
        e
    }

    #[inline]
    pub fn bits(&self) -> u64 {
        self.l.bits()
    }

    /// Lee la cabecera del bloque siguiente y prepara el estado.
    pub fn leer_cabecera(&mut self, inp: &[u8]) -> Result<(), Error> {
        let h = self.l.leer(inp, 3);
        if self.l.rebasado(inp) {
            return Err(Error::Truncado);
        }
        self.final_ = h & 1 != 0;
        match h >> 1 {
            0 => {
                self.l.alinear();
                self.bloque = Bloque::LenAlmacenado;
                self.leer_len_almacenado(inp)
            }
            1 => {
                self.fijas = true;
                self.bloque = Bloque::Huffman;
                Ok(())
            }
            2 => {
                let mut lens = [0u8; 320];
                let (nlit, ndist) = leer_longitudes(&mut self.l, inp, &mut lens)?;
                self.t.construir(&lens[..nlit], &lens[nlit..nlit + ndist]).map_err(Error::Datos)?;
                self.fijas = false;
                self.bloque = Bloque::Huffman;
                Ok(())
            }
            _ => Err(Error::Datos("tipo de bloque inválido")),
        }
    }

    /// Con `nb == 0` y alineado: lee LEN/NLEN.
    pub fn leer_len_almacenado(&mut self, inp: &[u8]) -> Result<(), Error> {
        debug_assert_eq!(self.l.nb, 0);
        let p = self.l.pos;
        if p + 4 > inp.len() {
            return Err(Error::Truncado);
        }
        let len = u16::from_le_bytes([inp[p], inp[p + 1]]);
        let nlen = u16::from_le_bytes([inp[p + 2], inp[p + 3]]);
        if len != !nlen {
            return Err(Error::Datos("bloque almacenado con LEN/NLEN incoherentes"));
        }
        self.l.pos += 4;
        self.bloque = Bloque::Almacenado(len as u32);
        Ok(())
    }

    /// Tablas del bloque en curso.
    #[inline(always)]
    pub fn partes(&mut self) -> (&mut Lector, &Tablas) {
        let t: &Tablas = if self.fijas { fijas() } else { &self.t };
        (&mut self.l, t)
    }
}

/// Lee HLIT/HDIST/HCLEN y las longitudes de código de un bloque dinámico.
/// Devuelve (nlit, ndist). Las longitudes quedan en `lens[..nlit + ndist]`.
pub fn leer_longitudes(l: &mut Lector, inp: &[u8], lens: &mut [u8; 320]) -> Result<(usize, usize), Error> {
    let h = l.leer(inp, 14);
    let nlit = (h & 31) as usize + 257;
    let ndist = ((h >> 5) & 31) as usize + 1;
    let ncl = (h >> 10) as usize + 4;
    if nlit > 286 || ndist > 30 {
        return Err(Error::Datos("demasiados símbolos de longitud o distancia"));
    }
    let mut cl = [0u8; 19];
    for &o in ORDEN_CL.iter().take(ncl) {
        cl[o] = l.leer(inp, 3) as u8;
    }
    if l.rebasado(inp) {
        return Err(Error::Truncado);
    }
    let mut tcl = [0u16; 1 << CL_BITS];
    construir_cl(&mut tcl, &cl).map_err(Error::Datos)?;
    let total = nlit + ndist;
    let mut i = 0;
    while i < total {
        if l.nb < 7 + 7 {
            l.rellenar(inp);
        }
        let e = tcl[(l.bb & ((1 << CL_BITS) - 1)) as usize];
        let s = (e >> 8) as u8;
        l.consumir((e & 0xff) as u32);
        let (n, v) = match s {
            0..=15 => {
                lens[i] = s;
                i += 1;
                continue;
            }
            16 => {
                if i == 0 {
                    return Err(Error::Datos("repetición sin longitud previa"));
                }
                let n = 3 + (l.bb & 3) as usize;
                l.consumir(2);
                (n, lens[i - 1])
            }
            17 => {
                let n = 3 + (l.bb & 7) as usize;
                l.consumir(3);
                (n, 0)
            }
            _ => {
                let n = 11 + (l.bb & 127) as usize;
                l.consumir(7);
                (n, 0)
            }
        };
        if i + n > total {
            return Err(Error::Datos("repetición demasiado larga"));
        }
        lens[i..i + n].fill(v);
        i += n;
    }
    if l.rebasado(inp) {
        return Err(Error::Truncado);
    }
    if lens[256] == 0 {
        return Err(Error::Datos("falta el código de fin de bloque"));
    }
    Ok((nlit, ndist))
}

/// Un símbolo decodificado por el camino lento.
pub enum Simbolo {
    /// Entrada de literal(es) tal cual (1 o 2 literales).
    Lits(u32),
    Copia { len: usize, dist: usize },
    FinBloque,
}

/// Decodifica un símbolo con relleno comprobado. No comprueba el rebase de la entrada.
#[inline]
pub fn simbolo_lento(l: &mut Lector, inp: &[u8], t: &Tablas) -> Result<Simbolo, Error> {
    l.rellenar(inp);
    let mut e = t.lit[(l.bb & LIT_MASK) as usize];
    if e & LIT != 0 {
        l.consumir(e & 0xff);
        return Ok(Simbolo::Lits(e));
    }
    if e & EXC != 0 {
        if e & SUB != 0 {
            l.consumir(LIT_BITS);
            let ini = ((e >> 8) & 0xffff) as usize;
            let sb = (e >> 24) & 7;
            e = t.lit[ini + (l.bb & mascara(sb)) as usize];
            if e & LIT != 0 {
                l.consumir(e & 0xff);
                return Ok(Simbolo::Lits(e));
            }
        }
        if e & FIN != 0 {
            l.consumir(e & 0xff);
            return Ok(Simbolo::FinBloque);
        }
        if e & MALO != 0 {
            return Err(Error::Datos("código de literal/longitud inválido"));
        }
    }
    let total = e & 0xff;
    let cw = (e >> 8) & 0xff;
    let len = (e >> 16) as usize + ((l.bb & mascara(total)) >> cw) as usize;
    l.consumir(total);
    l.rellenar(inp);
    let mut d = t.dist[(l.bb & DIST_MASK) as usize];
    if d & D_EXC != 0 {
        if d & D_MALO != 0 {
            return Err(Error::Datos("código de distancia inválido"));
        }
        l.consumir(DIST_BITS);
        let ini = (d >> 16) as usize;
        let sb = (d >> 8) & 0xf;
        d = t.dist[ini + (l.bb & mascara(sb)) as usize];
        if d & D_MALO != 0 {
            return Err(Error::Datos("código de distancia inválido"));
        }
    }
    let total = d & 0xff;
    let cw = (d >> 8) & 0xf;
    let dist = (d >> 16) as usize + ((l.bb & mascara(total)) >> cw) as usize;
    l.consumir(total);
    Ok(Simbolo::Copia { len, dist })
}

/// Copia `len` bytes desde `dst - dist` a `dst` con semántica LZ77 (solapamiento hacia delante).
/// Puede escribir hasta 16 bytes de más tras `dst + len` (y al menos 16 en total).
///
/// # Seguridad
/// `dst - dist .. dst` inicializado, `dst .. dst + max(len, 16) + 16` escribible; `1 <= dist`.
#[inline(always)]
pub unsafe fn copiar_coincidencia(dst: *mut u8, dist: usize, len: usize) {
    let src = dst.sub(dist);
    if dist >= 16 {
        let a = std::ptr::read_unaligned(src as *const [u8; 16]);
        std::ptr::write_unaligned(dst as *mut [u8; 16], a);
        if len > 16 {
            let mut i = 16;
            loop {
                let a = std::ptr::read_unaligned(src.add(i) as *const [u8; 16]);
                std::ptr::write_unaligned(dst.add(i) as *mut [u8; 16], a);
                i += 16;
                if i >= len {
                    break;
                }
            }
        }
    } else if dist >= 8 {
        let mut i = 0;
        loop {
            let a = std::ptr::read_unaligned(src.add(i) as *const u64);
            std::ptr::write_unaligned(dst.add(i) as *mut u64, a);
            i += 8;
            if i >= len {
                break;
            }
        }
    } else if dist == 1 {
        let v = (*src as u64).wrapping_mul(0x0101_0101_0101_0101);
        let mut i = 0;
        loop {
            std::ptr::write_unaligned(dst.add(i) as *mut u64, v);
            std::ptr::write_unaligned(dst.add(i + 8) as *mut u64, v);
            i += 16;
            if i >= len {
                break;
            }
        }
    } else {
        // 2..=7: los 8 primeros byte a byte; luego palabras desde un múltiplo del periodo ≥ 8.
        const PASO: [usize; 8] = [0, 0, 8, 9, 8, 10, 12, 14];
        for k in 0..8 {
            *dst.add(k) = *src.add(k);
        }
        let paso = PASO[dist];
        let mut i = 8;
        while i < len {
            let a = std::ptr::read_unaligned(dst.add(i - paso) as *const u64);
            std::ptr::write_unaligned(dst.add(i) as *mut u64, a);
            i += 8;
        }
    }
}

/// Bucle rápido para bloques con Huffman fijo.
///
/// Lector por posición absoluta de bit: cada símbolo se lee de la palabra de 64 bits cargada en
/// la posición del símbolo anterior, así la carga queda fuera de la cadena crítica. Con la tabla
/// combinada, una consulta da un literal o una coincidencia completa; un literal se "copia" desde
/// `LITERALES`, así no hay salto impredecible entre literal y coincidencia.
///
/// Devuelve `None` cuando se acerca al final de la entrada o de la salida (el estado queda en
/// `lec`/`pp` para que siga el camino cuidadoso).
///
/// # Seguridad
/// Como `huffman_u8_bucle`.
#[inline(never)]
unsafe fn fijo_rapido(
    lec: &mut Lector,
    inp_lim: &[u8],
    inp: &[u8],
    o: *mut u8,
    pp: &mut usize,
    cap: usize,
    base: usize,
    gen: &Tablas,
    ct: &[u32; 1 << FIJA_BITS],
) -> Option<Result<FinHuffman, Error>> {
    let ip = inp.as_ptr();
    // Último bit desde el que se puede cargar una palabra con holgura.
    let lim = (inp_lim.len().saturating_sub(32) as u64) * 8;
    let mut bp = lec.bits();
    let mut p = *pp;
    let mut w = u64::from_le(std::ptr::read_unaligned(ip.add((bp >> 3) as usize) as *const u64));
    let mut off = (bp & 7) as u32;
    let mut res = None;
    let lim_out = cap - MARGEN;
    while bp < lim && p <= lim_out {
        let bits = w >> off;
        let w2 = u64::from_le(std::ptr::read_unaligned(ip.add((bp >> 3) as usize) as *const u64));
        let e = *ct.get_unchecked((bits & FIJA_MASK) as usize);
        let len = ((e >> 15) & 0x1ff) as usize;
        if len == 0 {
            // Excepcional: hay ≥ 32 bits válidos en `bits` (basta: 8 + 5 + 5 + 13 = 31).
            let el = gen.lit[(bits & LIT_MASK) as usize];
            if el & FIN != 0 {
                bp += (el & 0xff) as u64;
                res = Some(Ok(FinHuffman::FinBloque));
                break;
            }
            if el & MALO != 0 {
                res = Some(Err(Error::Datos("código de literal/longitud inválido")));
                break;
            }
            let tl = el & 0xff;
            let cw = (el >> 8) & 0xff;
            let len = (el >> 16) as usize + ((bits & mascara(tl)) >> cw) as usize;
            let b2 = bits >> tl;
            let d = gen.dist[(b2 & DIST_MASK) as usize];
            if d & D_MALO != 0 {
                res = Some(Err(Error::Datos("código de distancia inválido")));
                break;
            }
            let td = d & 0xff;
            let dist = (d >> 16) as usize + ((b2 & mascara(td)) >> ((d >> 8) & 0xf)) as usize;
            if dist > p - base {
                res = Some(Err(Error::Datos("distancia más allá del principio")));
                break;
            }
            copiar_coincidencia(o.add(p), dist, len);
            p += len;
            bp += (tl + td) as u64;
            w = u64::from_le(std::ptr::read_unaligned(ip.add((bp >> 3) as usize) as *const u64));
            off = (bp & 7) as u32;
            continue;
        }
        let tot = e & 31;
        let shift = (e >> 5) & 31;
        let code = ((e >> 10) & 31) as usize;
        let dist = *DIST_BASE.get_unchecked(code) as usize
            + ((bits >> shift) as usize & *MASCARAS.get_unchecked((tot - shift) as usize));
        off = (bp & 7) as u32 + tot;
        bp += tot as u64;
        w = w2;
        let lit = LITERALES.as_ptr().add((e >> 24) as usize);
        let src = std::hint::select_unpredictable(len == 1, lit, o.add(p).wrapping_sub(dist) as *const u8);
        if (len > 16) | (dist < len) | (dist > p - base) {
            if len == 1 {
                *o.add(p) = (e >> 24) as u8;
            } else {
                if dist > p - base {
                    res = Some(Err(Error::Datos("distancia más allá del principio")));
                    break;
                }
                copiar_coincidencia(o.add(p), dist, len);
            }
        } else {
            let a = std::ptr::read_unaligned(src as *const [u8; 16]);
            std::ptr::write_unaligned(o.add(p) as *mut [u8; 16], a);
        }
        p += len;
    }
    // Volver al lector normal en la posición `bp`.
    lec.pos = (bp >> 3) as usize;
    lec.bb = 0;
    lec.nb = 0;
    lec.rellenar(inp);
    lec.consumir((bp & 7) as u32);
    *pp = p;
    res
}

pub enum FinHuffman {
    FinBloque,
    SinEspacio,
    /// Frontera de símbolo en o tras el límite de bits.
    Limite,
}

/// Decodifica el bloque Huffman en curso escribiendo bytes en `out` (desde `out.len()`, sin
/// pasar de su capacidad). `base` es el índice de `out` antes del cual no hay historia válida.
pub fn huffman_u8(st: &mut Estado, inp: &[u8], out: &mut Vec<u8>, base: usize, limite: u64) -> Result<FinHuffman, Error> {
    let (l, t) = st.partes();
    let cap = out.capacity();
    let mut p = out.len();
    debug_assert!(base <= p);
    // SAFETY: [0, p) está inicializado y todas las escrituras quedan por debajo de `cap`
    // (el bucle exige `MARGEN` libres antes de cada vuelta).
    let fijo = std::ptr::eq(t, fijas()) && std::env::var_os("PDFINITIVO_SIN_FIJO").is_none();
    let r = unsafe {
        if fijo {
            huffman_u8_bucle::<true>(l, inp, out.as_mut_ptr(), &mut p, cap, base, limite, t, fija_combinada())
        } else {
            huffman_u8_bucle::<false>(l, inp, out.as_mut_ptr(), &mut p, cap, base, limite, t, fija_combinada())
        }
    };
    unsafe { out.set_len(p) };
    r
}

/// Como [`huffman_u8`] para un bloque de Huffman fijo cuyas tablas son variantes de las fijas:
/// las generales en `st.t` (con `st.fijas` a falso) y la combinada en `ct`. Las dos deben
/// rechazar los mismos símbolos; una entrada nula de `ct` remite a las generales.
pub fn huffman_u8_fijo(st: &mut Estado, inp: &[u8], out: &mut Vec<u8>, base: usize, limite: u64, ct: &[u32; 1 << FIJA_BITS]) -> Result<FinHuffman, Error> {
    debug_assert!(!st.fijas);
    let (l, t) = st.partes();
    let cap = out.capacity();
    let mut p = out.len();
    debug_assert!(base <= p);
    // SAFETY: como en `huffman_u8`.
    let r = unsafe { huffman_u8_bucle::<true>(l, inp, out.as_mut_ptr(), &mut p, cap, base, limite, t, ct) };
    unsafe { out.set_len(p) };
    r
}

/// # Seguridad
/// `o` apunta a un búfer de `cap` bytes con `[0, *pp)` inicializado.
#[inline(always)]
unsafe fn huffman_u8_bucle<const FIJO: bool>(
    lec: &mut Lector,
    inp: &[u8],
    o: *mut u8,
    pp: &mut usize,
    cap: usize,
    base: usize,
    limite: u64,
    t: &Tablas,
    ct: &[u32; 1 << FIJA_BITS],
) -> Result<FinHuffman, Error> {
    let lt = &t.lit;
    let dt = &t.dist;
    let ip = inp.as_ptr();
    // El bucle rápido no pasa del límite de bits (el cuidadoso lo comprueba símbolo a símbolo).
    let ilen = inp.len().min((limite / 8).min(usize::MAX as u64) as usize);

    'todo: loop {
        let mut bb = lec.bb;
        let mut nb = lec.nb;
        let mut pos = lec.pos;
        let mut p = *pp;

        macro_rules! guardar {
            () => {
                lec.bb = bb;
                lec.nb = nb;
                lec.pos = pos;
                *pp = p;
            };
        }
        macro_rules! rellenar {
            () => {
                let w = u64::from_le(std::ptr::read_unaligned(ip.add(pos) as *const u64));
                bb |= w << nb;
                pos += 7 - ((nb >> 3) & 7) as usize;
                nb |= 56;
            };
        }
        macro_rules! consumir {
            ($n:expr) => {
                let n = $n;
                bb >>= n;
                nb -= n;
            };
        }
        macro_rules! lits {
            ($e:expr) => {
                let e = $e;
                consumir!(e & 0xff);
                std::ptr::write_unaligned(o.add(p) as *mut u16, ((e >> 8) as u16).to_le());
                p += 1 + ((e >> 30) & 1) as usize;
            };
        }

        // ---- Bucle rápido: entrada con ≥ 16 bytes por delante y salida con margen.
        loop {
            if !(pos + 16 <= ilen && cap - p >= MARGEN) {
                break;
            }
            if FIJO {
                guardar!();
                match fijo_rapido(lec, &inp[..ilen], inp, o, pp, cap, base, t, ct) {
                    Some(r) => return r,
                    None => {
                        bb = lec.bb;
                        nb = lec.nb;
                        pos = lec.pos;
                        p = *pp;
                        break;
                    }
                }
            }
            rellenar!();

            let mut e = *lt.get_unchecked((bb & LIT_MASK) as usize);
            if e & LIT != 0 {
                lits!(e);
                e = *lt.get_unchecked((bb & LIT_MASK) as usize);
                if e & LIT != 0 {
                    lits!(e);
                    e = *lt.get_unchecked((bb & LIT_MASK) as usize);
                    if e & LIT != 0 {
                        lits!(e);
                        continue;
                    }
                }
                rellenar!();
            }
            // `e` no es un literal de la principal; quedan ≥ 56 bits.
            if e & EXC != 0 {
                if e & SUB != 0 {
                    consumir!(LIT_BITS);
                    let ini = ((e >> 8) & 0xffff) as usize;
                    let sb = (e >> 24) & 7;
                    e = *lt.get_unchecked(ini + (bb & mascara(sb)) as usize);
                    if e & LIT != 0 {
                        lits!(e);
                        continue;
                    }
                }
                if e & FIN != 0 {
                    consumir!(e & 0xff);
                    guardar!();
                    return Ok(FinHuffman::FinBloque);
                }
                if e & MALO != 0 {
                    guardar!();
                    return Err(Error::Datos("código de literal/longitud inválido"));
                }
            }
            let total = e & 0xff;
            let cw = (e >> 8) & 0xff;
            let len = (e >> 16) as usize + ((bb & mascara(total)) >> cw) as usize;
            consumir!(total);
            let mut d = *dt.get_unchecked((bb & DIST_MASK) as usize);
            if d & D_EXC != 0 {
                if d & D_MALO != 0 {
                    guardar!();
                    return Err(Error::Datos("código de distancia inválido"));
                }
                consumir!(DIST_BITS);
                let ini = (d >> 16) as usize;
                let sb = (d >> 8) & 0xf;
                d = *dt.get_unchecked(ini + (bb & mascara(sb)) as usize);
                if d & D_MALO != 0 {
                    guardar!();
                    return Err(Error::Datos("código de distancia inválido"));
                }
            }
            let total = d & 0xff;
            let cw = (d >> 8) & 0xf;
            let dist = (d >> 16) as usize + ((bb & mascara(total)) >> cw) as usize;
            consumir!(total);
            if dist > p - base {
                guardar!();
                return Err(Error::Datos("distancia más allá del principio"));
            }
            copiar_coincidencia(o.add(p), dist, len);
            p += len;
        }
        guardar!();

        // ---- Camino cuidadoso: cerca del final de la entrada o de la salida, o del límite.
        loop {
            if cap - *pp < MARGEN {
                return Ok(FinHuffman::SinEspacio);
            }
            if lec.bits() >= limite {
                return Ok(FinHuffman::Limite);
            }
            let s = simbolo_lento(lec, inp, t)?;
            if lec.rebasado(inp) {
                return Err(Error::Truncado);
            }
            let p = *pp;
            match s {
                Simbolo::Lits(e) => {
                    std::ptr::write_unaligned(o.add(p) as *mut u16, ((e >> 8) as u16).to_le());
                    *pp = p + 1 + ((e >> 30) & 1) as usize;
                }
                Simbolo::Copia { len, dist } => {
                    if dist > p - base {
                        return Err(Error::Datos("distancia más allá del principio"));
                    }
                    copiar_coincidencia(o.add(p), dist, len);
                    *pp = p + len;
                }
                Simbolo::FinBloque => return Ok(FinHuffman::FinBloque),
            }
            if lec.pos + 16 + 16 * FIJO as usize <= ilen && cap - *pp >= MARGEN {
                continue 'todo;
            }
        }
    }
}

/// Avanza la máquina de estados escribiendo bytes en `out` hasta: fin del stream, falta de sitio
/// (menos de `MARGEN` libres) o el límite de bits `limite`: si `por_simbolo`, en la primera
/// frontera de símbolo (o byte de un bloque almacenado) en o tras él; si no, en la primera
/// frontera de bloque en o tras él.
pub fn inflar(st: &mut Estado, inp: &[u8], out: &mut Vec<u8>, base: usize, limite: u64, por_simbolo: bool) -> Result<Parada, Error> {
    let lim_simbolo = if por_simbolo { limite } else { u64::MAX };
    loop {
        match st.bloque {
            Bloque::Cabecera => {
                if st.final_ {
                    st.bloque = Bloque::Fin;
                    continue;
                }
                if st.bits() >= limite {
                    return Ok(Parada::Limite);
                }
                st.leer_cabecera(inp)?;
            }
            Bloque::LenAlmacenado => st.leer_len_almacenado(inp)?,
            Bloque::Almacenado(n) => {
                let libre = out.capacity() - out.len();
                if libre < MARGEN {
                    return Ok(Parada::SinEspacio);
                }
                let b = st.bits();
                if b >= lim_simbolo {
                    return Ok(Parada::Limite);
                }
                let hasta_lim = ((lim_simbolo - b).div_ceil(8)).min(usize::MAX as u64) as usize;
                let disp = inp.len().saturating_sub(st.l.pos);
                let c = (n as usize).min(libre).min(disp).min(hasta_lim);
                out.extend_from_slice(&inp[st.l.pos..st.l.pos + c]);
                st.l.pos += c;
                let resto = n - c as u32;
                st.bloque = if resto == 0 { Bloque::Cabecera } else { Bloque::Almacenado(resto) };
                if resto != 0 && c == disp {
                    return Err(Error::Truncado);
                }
            }
            Bloque::Huffman => {
                if out.capacity() - out.len() < MARGEN {
                    return Ok(Parada::SinEspacio);
                }
                match huffman_u8(st, inp, out, base, lim_simbolo)? {
                    FinHuffman::FinBloque => {
                        st.bloque = Bloque::Cabecera;
                        if st.final_desconocido {
                            st.final_desconocido = false;
                            st.final_ = false;
                            return Ok(Parada::EobDesconocido);
                        }
                    }
                    FinHuffman::SinEspacio => return Ok(Parada::SinEspacio),
                    FinHuffman::Limite => return Ok(Parada::Limite),
                }
            }
            Bloque::Fin => return Ok(Parada::FinStream),
        }
    }
}
