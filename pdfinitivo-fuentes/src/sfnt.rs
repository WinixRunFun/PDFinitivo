//! Contenedor sfnt (TrueType / OpenType): directorio de tablas, `cmap`, `hmtx`, `post` y los
//! contornos cuadráticos de `glyf`.

use crate::lector::{i16_, u16_, u32_, u8_};
use crate::{Comando, Error};

const ETIQ_TRUE: u32 = 0x0001_0000;
const ETIQ_OTTO: u32 = u32::from_be_bytes(*b"OTTO");
const ETIQ_APPLE: u32 = u32::from_be_bytes(*b"true");
const ETIQ_TTC: u32 = u32::from_be_bytes(*b"ttcf");

/// Máxima profundidad de anidamiento de glifos compuestos.
const PROF_MAX: u32 = 10;
/// Límite de puntos acumulados por glifo (también corta compuestos patológicos).
const PUNTOS_MAX: usize = 1 << 17;
/// Límite de glifos visitados al aplanar un compuesto (evita explosiones combinatorias).
const PRESUPUESTO_COMPONENTES: u32 = 4096;

pub fn es_sfnt(d: &[u8]) -> bool {
    matches!(u32_(d, 0), Ok(ETIQ_TRUE | ETIQ_OTTO | ETIQ_APPLE | ETIQ_TTC))
}

#[derive(Clone, Copy, Debug)]
pub struct Subtabla {
    off: usize,
    formato: u16,
}

#[derive(Clone, Debug)]
pub struct Glyf {
    loca: usize,
    loca_len: usize,
    larga: bool,
    glyf: usize,
    glyf_len: usize,
    num_glifos: u32,
}

#[derive(Clone, Debug)]
pub struct Sfnt {
    pub cff: Option<(usize, usize)>,
    pub glyf: Option<Glyf>,
    pub upem: u16,
    pub caja: [i16; 4],
    pub num_glifos: u16,
    hmtx: Option<(usize, usize)>,
    num_hmetrics: u16,
    cmap_unicode: Option<Subtabla>,
    cmap_simbolos: Option<Subtabla>,
    cmap_mac: Option<Subtabla>,
    post: Option<(usize, usize)>,
}

impl Sfnt {
    pub fn analizar(d: &[u8]) -> Result<Sfnt, Error> {
        let mut base = 0usize;
        if u32_(d, 0)? == ETIQ_TTC {
            if u32_(d, 8)? == 0 {
                return Err(Error::Formato("colección TTC vacía"));
            }
            base = u32_(d, 12)? as usize;
        }
        let etiqueta = u32_(d, base)?;
        if !matches!(etiqueta, ETIQ_TRUE | ETIQ_OTTO | ETIQ_APPLE) {
            return Err(Error::Formato("firma sfnt desconocida"));
        }
        let n = u16_(d, base + 4)? as usize;
        let tabla = |nombre: &[u8; 4]| -> Result<Option<(usize, usize)>, Error> {
            let quiero = u32::from_be_bytes(*nombre);
            for i in 0..n {
                let r = base + 12 + 16 * i;
                if u32_(d, r)? == quiero {
                    let off = u32_(d, r + 8)? as usize;
                    let len = u32_(d, r + 12)? as usize;
                    if off >= d.len() {
                        return Ok(None);
                    }
                    // Hay fuentes incrustadas con longitudes algo exageradas: se recortan.
                    return Ok(Some((off, len.min(d.len() - off))));
                }
            }
            Ok(None)
        };
        let head = tabla(b"head")?;
        let maxp = tabla(b"maxp")?;
        let hhea = tabla(b"hhea")?;
        let hmtx = tabla(b"hmtx")?;
        let loca = tabla(b"loca")?;
        let glyf = tabla(b"glyf")?;
        let cmap = tabla(b"cmap")?;
        let post = tabla(b"post")?;
        let cff = tabla(b"CFF ")?;

        let (mut upem, mut caja, mut larga) = (1000u16, [0i16; 4], false);
        if let Some((h, hl)) = head {
            if hl >= 54 {
                upem = u16_(d, h + 18)?;
                for (k, c) in caja.iter_mut().enumerate() {
                    *c = i16_(d, h + 36 + 2 * k)?;
                }
                larga = i16_(d, h + 50)? != 0;
            }
        } else if cff.is_none() {
            return Err(Error::Formato("sin tabla head"));
        }
        if !(16..=16384).contains(&upem) {
            upem = 1000;
        }
        let mut num_glifos = match maxp {
            Some((m, ml)) if ml >= 6 => u16_(d, m + 4)?,
            _ => 0,
        };
        let glyf = match (loca, glyf) {
            (Some((lo, ll)), Some((go, gl))) if cff.is_none() => {
                let entradas = if larga { ll / 4 } else { ll / 2 };
                let max = entradas.saturating_sub(1) as u16;
                if num_glifos == 0 || num_glifos > max {
                    num_glifos = max;
                }
                Some(Glyf {
                    loca: lo,
                    loca_len: ll,
                    larga,
                    glyf: go,
                    glyf_len: gl,
                    num_glifos: num_glifos as u32,
                })
            }
            _ => None,
        };
        if glyf.is_none() && cff.is_none() {
            return Err(Error::Formato("sin contornos (glyf/loca o CFF)"));
        }
        let num_hmetrics = match hhea {
            Some((h, hl)) if hl >= 36 => u16_(d, h + 34)?,
            _ => 0,
        };
        let hmtx = match hmtx {
            Some((o, l)) if num_hmetrics > 0 && l >= 4 * num_hmetrics as usize => Some((o, l)),
            Some((o, l)) if num_hmetrics > 0 && l >= 4 => Some((o, l)),
            _ => None,
        };
        let num_hmetrics = match hmtx {
            Some((_, l)) => num_hmetrics.min((l / 4) as u16),
            None => 0,
        };

        let mut s = Sfnt {
            cff,
            glyf,
            upem,
            caja,
            num_glifos,
            hmtx,
            num_hmetrics,
            cmap_unicode: None,
            cmap_simbolos: None,
            cmap_mac: None,
            post,
        };
        if let Some((c, cl)) = cmap {
            s.elegir_cmap(d, c, cl);
        }
        Ok(s)
    }

    fn elegir_cmap(&mut self, d: &[u8], c: usize, cl: usize) {
        let n = match u16_(d, c + 2) {
            Ok(n) => n as usize,
            Err(_) => return,
        };
        let mut mejor_uni = 0u8;
        for i in 0..n {
            let r = c + 4 + 8 * i;
            let (Ok(pid), Ok(eid), Ok(off)) = (u16_(d, r), u16_(d, r + 2), u32_(d, r + 4)) else {
                return;
            };
            if off as usize >= cl {
                continue;
            }
            let off = c + off as usize;
            let Ok(formato) = u16_(d, off) else { continue };
            if !matches!(formato, 0 | 4 | 6 | 10 | 12 | 13) {
                continue;
            }
            let st = Subtabla { off, formato };
            let prioridad = match (pid, eid) {
                (3, 10) => 5,
                (0, 4) | (0, 6) => 4,
                (3, 1) => 3,
                (0, _) => 2,
                _ => 0,
            };
            if prioridad > mejor_uni {
                mejor_uni = prioridad;
                self.cmap_unicode = Some(st);
            }
            if (pid, eid) == (3, 0) && self.cmap_simbolos.is_none() {
                self.cmap_simbolos = Some(st);
            }
            if (pid, eid) == (1, 0) && self.cmap_mac.is_none() {
                self.cmap_mac = Some(st);
            }
        }
    }

    pub fn tiene_unicode(&self) -> bool {
        self.cmap_unicode.is_some()
    }
    pub fn tiene_simbolos(&self) -> bool {
        self.cmap_simbolos.is_some()
    }
    pub fn unicode(&self, d: &[u8], cp: u32) -> Option<u32> {
        buscar_cmap(d, self.cmap_unicode?, cp)
    }
    pub fn simbolo(&self, d: &[u8], cp: u32) -> Option<u32> {
        buscar_cmap(d, self.cmap_simbolos?, cp)
    }
    pub fn mac(&self, d: &[u8], cp: u32) -> Option<u32> {
        buscar_cmap(d, self.cmap_mac?, cp)
    }

    pub fn avance(&self, d: &[u8], gid: u32) -> Option<f32> {
        let (o, _) = self.hmtx?;
        let n = self.num_hmetrics as u32;
        let i = gid.min(n - 1) as usize;
        u16_(d, o + 4 * i).ok().map(|v| v as f32)
    }

    /// Nombres de la tabla `post` (formatos 1 y 2).
    pub fn nombres_post(&self, d: &[u8]) -> Vec<(Box<str>, u32)> {
        let mut r = Vec::new();
        let Some((p, pl)) = self.post else { return r };
        let fin = p + pl;
        match u32_(d, p) {
            Ok(0x0001_0000) => {
                for (g, n) in MAC_NOMBRES.iter().enumerate() {
                    r.push(((*n).into(), g as u32));
                }
            }
            Ok(0x0002_0000) => {
                let Ok(n) = u16_(d, p + 32) else { return r };
                let n = n as usize;
                // Cadenas Pascal tras el índice.
                let mut propios: Vec<&[u8]> = Vec::new();
                let mut q = p + 34 + 2 * n;
                while q < fin && propios.len() < 65536 {
                    let l = d[q] as usize;
                    let Some(s) = d.get(q + 1..q + 1 + l) else { break };
                    propios.push(s);
                    q += 1 + l;
                }
                for g in 0..n {
                    let Ok(idx) = u16_(d, p + 34 + 2 * g) else { break };
                    let idx = idx as usize;
                    if idx < 258 {
                        r.push((MAC_NOMBRES[idx].into(), g as u32));
                    } else if let Some(s) = propios.get(idx - 258) {
                        if let Ok(s) = std::str::from_utf8(s) {
                            r.push((s.into(), g as u32));
                        }
                    }
                }
            }
            _ => {}
        }
        r
    }
}

fn buscar_cmap(d: &[u8], st: Subtabla, cp: u32) -> Option<u32> {
    let g = buscar_cmap_r(d, st, cp).ok()?;
    (g != 0).then_some(g)
}

fn buscar_cmap_r(d: &[u8], st: Subtabla, cp: u32) -> Result<u32, Error> {
    let o = st.off;
    match st.formato {
        0 => {
            if cp < 256 {
                Ok(u8_(d, o + 6 + cp as usize)? as u32)
            } else {
                Ok(0)
            }
        }
        4 => {
            if cp > 0xFFFF {
                return Ok(0);
            }
            let cp16 = cp as u16;
            let seg2 = u16_(d, o + 6)? as usize;
            let nseg = seg2 / 2;
            let fines = o + 14;
            // Búsqueda binaria del primer endCode >= cp.
            let (mut lo, mut hi) = (0usize, nseg);
            while lo < hi {
                let m = (lo + hi) / 2;
                if u16_(d, fines + 2 * m)? < cp16 {
                    lo = m + 1;
                } else {
                    hi = m;
                }
            }
            if lo >= nseg {
                return Ok(0);
            }
            let i = lo;
            let inicio = u16_(d, fines + seg2 + 2 + 2 * i)?;
            if cp16 < inicio {
                return Ok(0);
            }
            let delta = u16_(d, fines + 2 * seg2 + 2 + 2 * i)?;
            let pos_rango = fines + 3 * seg2 + 2 + 2 * i;
            let rango = u16_(d, pos_rango)? as usize;
            if rango == 0 {
                return Ok(cp16.wrapping_add(delta) as u32);
            }
            let pos = pos_rango + rango + 2 * (cp16 - inicio) as usize;
            let g = u16_(d, pos)?;
            if g == 0 {
                Ok(0)
            } else {
                Ok(g.wrapping_add(delta) as u32)
            }
        }
        6 => {
            let primero = u16_(d, o + 6)? as u32;
            let n = u16_(d, o + 8)? as u32;
            if cp < primero || cp - primero >= n {
                return Ok(0);
            }
            Ok(u16_(d, o + 10 + 2 * (cp - primero) as usize)? as u32)
        }
        10 => {
            let primero = u32_(d, o + 12)?;
            let n = u32_(d, o + 16)?;
            if cp < primero || cp - primero >= n {
                return Ok(0);
            }
            Ok(u16_(d, o + 20 + 2 * (cp - primero) as usize)? as u32)
        }
        12 | 13 => {
            let n = u32_(d, o + 12)? as usize;
            let grupos = o + 16;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let m = (lo + hi) / 2;
                let g = grupos + 12 * m;
                let ini = u32_(d, g)?;
                let fin = u32_(d, g + 4)?;
                if cp < ini {
                    hi = m;
                } else if cp > fin {
                    lo = m + 1;
                } else {
                    let base = u32_(d, g + 8)?;
                    return Ok(if st.formato == 12 {
                        base.wrapping_add(cp - ini)
                    } else {
                        base
                    });
                }
            }
            Ok(0)
        }
        _ => Ok(0),
    }
}

#[derive(Clone, Copy)]
struct Punto {
    x: f32,
    y: f32,
    sobre: bool,
}

impl Glyf {
    fn rango(&self, d: &[u8], gid: u32) -> Option<(usize, usize)> {
        if gid >= self.num_glifos {
            return None;
        }
        let g = gid as usize;
        let (a, b) = if self.larga {
            if self.loca_len < 4 * g + 8 {
                return None;
            }
            (
                u32_(d, self.loca + 4 * g).ok()? as usize,
                u32_(d, self.loca + 4 * g + 4).ok()? as usize,
            )
        } else {
            if self.loca_len < 2 * g + 4 {
                return None;
            }
            (
                2 * u16_(d, self.loca + 2 * g).ok()? as usize,
                2 * u16_(d, self.loca + 2 * g + 2).ok()? as usize,
            )
        };
        if a >= b || b > self.glyf_len {
            return None;
        }
        Some((self.glyf + a, b - a))
    }

    pub fn contorno(&self, d: &[u8], gid: u32, salida: &mut Vec<Comando>) {
        let mut pts = Vec::new();
        let mut fines = Vec::new();
        // Si el glifo está dañado a medias se dibuja lo que se haya leído bien.
        let mut presupuesto = PRESUPUESTO_COMPONENTES;
        let _ = self.puntos(d, gid, 0, &mut presupuesto, &mut pts, &mut fines);
        let mut ini = 0usize;
        for &f in &fines {
            if f < ini || f >= pts.len() {
                break;
            }
            emitir_contorno(&pts[ini..=f], salida);
            ini = f + 1;
        }
    }

    fn puntos(
        &self,
        d: &[u8],
        gid: u32,
        prof: u32,
        presupuesto: &mut u32,
        pts: &mut Vec<Punto>,
        fines: &mut Vec<usize>,
    ) -> Result<(), Error> {
        if *presupuesto == 0 {
            return Err(Error::Formato("demasiados componentes"));
        }
        *presupuesto -= 1;
        let Some((o, len)) = self.rango(d, gid) else {
            return Ok(());
        };
        let g = d.get(o..o + len).ok_or(Error::Truncado)?;
        let nc = i16_(g, 0)?;
        if nc >= 0 {
            simple(g, nc as usize, pts, fines)
        } else {
            if prof >= PROF_MAX {
                return Err(Error::Formato("compuesto demasiado profundo"));
            }
            self.compuesto(d, g, prof, presupuesto, pts, fines)
        }
    }

    fn compuesto(
        &self,
        d: &[u8],
        g: &[u8],
        prof: u32,
        presupuesto: &mut u32,
        pts: &mut Vec<Punto>,
        fines: &mut Vec<usize>,
    ) -> Result<(), Error> {
        let mut p = 10usize;
        let mut hijo_pts = Vec::new();
        let mut hijo_fines = Vec::new();
        loop {
            let flags = u16_(g, p)?;
            let indice = u16_(g, p + 2)? as u32;
            p += 4;
            let (a1, a2): (i32, i32);
            if flags & 1 != 0 {
                if flags & 2 != 0 {
                    a1 = i16_(g, p)? as i32;
                    a2 = i16_(g, p + 2)? as i32;
                } else {
                    a1 = u16_(g, p)? as i32;
                    a2 = u16_(g, p + 2)? as i32;
                }
                p += 4;
            } else {
                if flags & 2 != 0 {
                    a1 = u8_(g, p)? as i8 as i32;
                    a2 = u8_(g, p + 1)? as i8 as i32;
                } else {
                    a1 = u8_(g, p)? as i32;
                    a2 = u8_(g, p + 1)? as i32;
                }
                p += 2;
            }
            let f2 = |o: usize| -> Result<f32, Error> { Ok(i16_(g, o)? as f32 / 16384.0) };
            let (mut a, mut b, mut c, mut dd) = (1.0f32, 0.0f32, 0.0f32, 1.0f32);
            if flags & 0x08 != 0 {
                a = f2(p)?;
                dd = a;
                p += 2;
            } else if flags & 0x40 != 0 {
                a = f2(p)?;
                dd = f2(p + 2)?;
                p += 4;
            } else if flags & 0x80 != 0 {
                a = f2(p)?;
                b = f2(p + 2)?;
                c = f2(p + 4)?;
                dd = f2(p + 6)?;
                p += 8;
            }
            hijo_pts.clear();
            hijo_fines.clear();
            let r = self.puntos(d, indice, prof + 1, presupuesto, &mut hijo_pts, &mut hijo_fines);
            for q in hijo_pts.iter_mut() {
                let (x, y) = (q.x, q.y);
                q.x = a * x + c * y;
                q.y = b * x + dd * y;
            }
            let (dx, dy) = if flags & 2 != 0 {
                let (mut dx, mut dy) = (a1 as f32, a2 as f32);
                if flags & 0x800 != 0 && flags & 0x1000 == 0 {
                    let (x, y) = (dx, dy);
                    dx = a * x + c * y;
                    dy = b * x + dd * y;
                }
                (dx, dy)
            } else {
                // Encaje de puntos: punto a1 del padre con punto a2 del hijo.
                match (pts.get(a1 as usize), hijo_pts.get(a2 as usize)) {
                    (Some(p1), Some(p2)) => (p1.x - p2.x, p1.y - p2.y),
                    _ => (0.0, 0.0),
                }
            };
            let base = pts.len();
            if base + hijo_pts.len() > PUNTOS_MAX {
                return Err(Error::Formato("demasiados puntos"));
            }
            pts.extend(hijo_pts.iter().map(|q| Punto {
                x: q.x + dx,
                y: q.y + dy,
                sobre: q.sobre,
            }));
            fines.extend(hijo_fines.iter().map(|f| f + base));
            r?;
            if flags & 0x20 == 0 {
                return Ok(());
            }
        }
    }
}

fn simple(g: &[u8], nc: usize, pts: &mut Vec<Punto>, fines: &mut Vec<usize>) -> Result<(), Error> {
    if nc == 0 {
        return Ok(());
    }
    let mut finales = Vec::with_capacity(nc);
    let mut previo: i32 = -1;
    for i in 0..nc {
        let f = u16_(g, 10 + 2 * i)? as i32;
        if f <= previo {
            // Contornos fuera de orden: se acepta hasta aquí.
            if f < previo {
                return Err(Error::Formato("endPts decrecientes"));
            }
            continue;
        }
        finales.push(f as usize);
        previo = f;
    }
    let n = previo as usize + 1;
    if pts.len() + n > PUNTOS_MAX {
        return Err(Error::Formato("demasiados puntos"));
    }
    let instr = u16_(g, 10 + 2 * nc)? as usize;
    let mut p = 12 + 2 * nc + instr;
    // Banderas.
    let mut flags = Vec::with_capacity(n);
    while flags.len() < n {
        let f = u8_(g, p)?;
        p += 1;
        flags.push(f);
        if f & 8 != 0 {
            let rep = u8_(g, p)? as usize;
            p += 1;
            for _ in 0..rep.min(n - flags.len()) {
                flags.push(f);
            }
        }
    }
    let mut xs = Vec::with_capacity(n);
    let mut v: i32 = 0;
    for &f in &flags {
        if f & 2 != 0 {
            let dx = u8_(g, p)? as i32;
            p += 1;
            v += if f & 0x10 != 0 { dx } else { -dx };
        } else if f & 0x10 == 0 {
            v += i16_(g, p)? as i32;
            p += 2;
        }
        xs.push(v);
    }
    let base = pts.len();
    v = 0;
    for (i, &f) in flags.iter().enumerate() {
        if f & 4 != 0 {
            let dy = u8_(g, p)? as i32;
            p += 1;
            v += if f & 0x20 != 0 { dy } else { -dy };
        } else if f & 0x20 == 0 {
            v += i16_(g, p)? as i32;
            p += 2;
        }
        pts.push(Punto {
            x: xs[i] as f32,
            y: v as f32,
            sobre: f & 1 != 0,
        });
    }
    fines.extend(finales.iter().map(|f| f + base));
    Ok(())
}

fn emitir_contorno(p: &[Punto], s: &mut Vec<Comando>) {
    let n = p.len();
    if n < 2 {
        return;
    }
    let medio = |a: Punto, b: Punto| Punto {
        x: (a.x + b.x) * 0.5,
        y: (a.y + b.y) * 0.5,
        sobre: true,
    };
    let (inicio, resto): (Punto, &[Punto]) = if p[0].sobre {
        (p[0], &p[1..])
    } else if p[n - 1].sobre {
        (p[n - 1], &p[..n - 1])
    } else {
        (medio(p[n - 1], p[0]), p)
    };
    s.push(Comando::Mover(inicio.x, inicio.y));
    let mut control: Option<Punto> = None;
    for &q in resto {
        if q.sobre {
            match control.take() {
                Some(c) => s.push(Comando::Cuadratica(c.x, c.y, q.x, q.y)),
                None => s.push(Comando::Linea(q.x, q.y)),
            }
        } else {
            if let Some(c) = control {
                let m = medio(c, q);
                s.push(Comando::Cuadratica(c.x, c.y, m.x, m.y));
            }
            control = Some(q);
        }
    }
    if let Some(c) = control {
        s.push(Comando::Cuadratica(c.x, c.y, inicio.x, inicio.y));
    }
    s.push(Comando::Cerrar);
}

/// Los 258 nombres estándar de Macintosh (tabla `post`, formatos 1 y 2).
pub static MAC_NOMBRES: [&str; 258] = [
    ".notdef", ".null", "nonmarkingreturn", "space", "exclam", "quotedbl", "numbersign",
    "dollar", "percent", "ampersand", "quotesingle", "parenleft", "parenright", "asterisk",
    "plus", "comma", "hyphen", "period", "slash", "zero", "one", "two", "three", "four", "five",
    "six", "seven", "eight", "nine", "colon", "semicolon", "less", "equal", "greater",
    "question", "at", "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O",
    "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z", "bracketleft", "backslash",
    "bracketright", "asciicircum", "underscore", "grave", "a", "b", "c", "d", "e", "f", "g", "h",
    "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z",
    "braceleft", "bar", "braceright", "asciitilde", "Adieresis", "Aring", "Ccedilla", "Eacute",
    "Ntilde", "Odieresis", "Udieresis", "aacute", "agrave", "acircumflex", "adieresis", "atilde",
    "aring", "ccedilla", "eacute", "egrave", "ecircumflex", "edieresis", "iacute", "igrave",
    "icircumflex", "idieresis", "ntilde", "oacute", "ograve", "ocircumflex", "odieresis",
    "otilde", "uacute", "ugrave", "ucircumflex", "udieresis", "dagger", "degree", "cent",
    "sterling", "section", "bullet", "paragraph", "germandbls", "registered", "copyright",
    "trademark", "acute", "dieresis", "notequal", "AE", "Oslash", "infinity", "plusminus",
    "lessequal", "greaterequal", "yen", "mu", "partialdiff", "summation", "product", "pi",
    "integral", "ordfeminine", "ordmasculine", "Omega", "ae", "oslash", "questiondown",
    "exclamdown", "logicalnot", "radical", "florin", "approxequal", "Delta", "guillemotleft",
    "guillemotright", "ellipsis", "nonbreakingspace", "Agrave", "Atilde", "Otilde", "OE", "oe",
    "endash", "emdash", "quotedblleft", "quotedblright", "quoteleft", "quoteright", "divide",
    "lozenge", "ydieresis", "Ydieresis", "fraction", "currency", "guilsinglleft",
    "guilsinglright", "fi", "fl", "daggerdbl", "periodcentered", "quotesinglbase",
    "quotedblbase", "perthousand", "Acircumflex", "Ecircumflex", "Aacute", "Edieresis",
    "Egrave", "Iacute", "Icircumflex", "Idieresis", "Igrave", "Oacute", "Ocircumflex", "apple",
    "Ograve", "Uacute", "Ucircumflex", "Ugrave", "dotlessi", "circumflex", "tilde", "macron",
    "breve", "dotaccent", "ring", "cedilla", "hungarumlaut", "ogonek", "caron", "Lslash",
    "lslash", "Scaron", "scaron", "Zcaron", "zcaron", "brokenbar", "Eth", "eth", "Yacute",
    "yacute", "Thorn", "thorn", "minus", "multiply", "onesuperior", "twosuperior",
    "threesuperior", "onehalf", "onequarter", "threequarters", "franc", "Gbreve", "gbreve",
    "Idotaccent", "Scedilla", "scedilla", "Cacute", "cacute", "Ccaron", "ccaron", "dcroat",
];
