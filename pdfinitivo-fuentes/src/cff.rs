//! CFF (Compact Font Format, Adobe TN 5176) con charstrings Type 2 (TN 5177): fuentes
//! normales y con claves CID (FDArray/FDSelect), charsets y codificaciones predefinidas y
//! propias, subrutinas locales y globales, hintmask, flex y `endchar` al estilo `seac`.

use std::collections::HashMap;

use crate::generado::tablas;
use crate::lector::{u16_, u8_, un};
use crate::{Comando, Error};

/// Profundidad máxima de llamadas a subrutinas (TN 5177: 10).
const PROF_SUBR: u32 = 10;
/// Presupuesto de operadores por glifo (corta bucles y explosiones).
const PRESUPUESTO_OPS: u32 = 200_000;
const PILA_MAX: usize = 96;

#[derive(Clone, Copy, Debug, Default)]
struct Indice {
    cuenta: u32,
    tam_off: usize,
    /// Posición del primer offset.
    offs: usize,
    /// Base de los datos: dato i empieza en `base + off[i]` (los offsets empiezan en 1).
    base: usize,
    /// Primer byte tras el INDEX.
    fin: usize,
}

impl Indice {
    fn leer(d: &[u8], pos: usize) -> Result<Indice, Error> {
        let cuenta = u16_(d, pos)? as u32;
        if cuenta == 0 {
            return Ok(Indice { fin: pos + 2, ..Default::default() });
        }
        let tam_off = u8_(d, pos + 2)? as usize;
        if !(1..=4).contains(&tam_off) {
            return Err(Error::Formato("offSize de INDEX"));
        }
        let offs = pos + 3;
        let base = offs + (cuenta as usize + 1) * tam_off - 1;
        let ultimo = un(d, offs + cuenta as usize * tam_off, tam_off)? as usize;
        let fin = base + ultimo;
        if fin > d.len() || ultimo == 0 {
            return Err(Error::Truncado);
        }
        Ok(Indice { cuenta, tam_off, offs, base, fin })
    }

    fn item<'a>(&self, d: &'a [u8], i: u32) -> Option<&'a [u8]> {
        if i >= self.cuenta {
            return None;
        }
        let a = un(d, self.offs + i as usize * self.tam_off, self.tam_off).ok()? as usize;
        let b = un(d, self.offs + (i as usize + 1) * self.tam_off, self.tam_off).ok()? as usize;
        if a == 0 || a > b || self.base + b > self.fin {
            return None;
        }
        d.get(self.base + a..self.base + b)
    }

    fn sesgo(&self) -> i32 {
        if self.cuenta < 1240 {
            107
        } else if self.cuenta < 33900 {
            1131
        } else {
            32768
        }
    }
}

/// DICT ya decodificado: (operador, operandos). Operadores de dos bytes: 1200 + b.
fn leer_dict(d: &[u8]) -> Result<Vec<(u16, Vec<f64>)>, Error> {
    let mut r = Vec::new();
    let mut ops: Vec<f64> = Vec::new();
    let mut i = 0;
    while i < d.len() {
        let b = d[i];
        match b {
            0..=21 => {
                let op = if b == 12 {
                    i += 1;
                    1200 + *d.get(i).ok_or(Error::Truncado)? as u16
                } else {
                    b as u16
                };
                r.push((op, std::mem::take(&mut ops)));
                i += 1;
            }
            28 => {
                ops.push(u16_(d, i + 1)? as i16 as f64);
                i += 3;
            }
            29 => {
                ops.push(un(d, i + 1, 4)? as i32 as f64);
                i += 5;
            }
            30 => {
                let (v, n) = real(&d[i + 1..])?;
                ops.push(v);
                i += 1 + n;
            }
            32..=246 => {
                ops.push(b as f64 - 139.0);
                i += 1;
            }
            247..=250 => {
                ops.push((b as f64 - 247.0) * 256.0 + *d.get(i + 1).ok_or(Error::Truncado)? as f64 + 108.0);
                i += 2;
            }
            251..=254 => {
                ops.push(-(b as f64 - 251.0) * 256.0 - *d.get(i + 1).ok_or(Error::Truncado)? as f64 - 108.0);
                i += 2;
            }
            _ => return Err(Error::Formato("byte reservado en DICT")),
        }
        if ops.len() > 64 {
            return Err(Error::Formato("demasiados operandos en DICT"));
        }
    }
    Ok(r)
}

/// Número real BCD de un DICT; devuelve (valor, bytes consumidos).
fn real(d: &[u8]) -> Result<(f64, usize), Error> {
    let mut s = String::new();
    for (k, &b) in d.iter().enumerate() {
        for nib in [b >> 4, b & 15] {
            match nib {
                0..=9 => s.push((b'0' + nib) as char),
                0xA => s.push('.'),
                0xB => s.push('E'),
                0xC => s.push_str("E-"),
                0xE => s.push('-'),
                0xF => return Ok((s.parse().unwrap_or(0.0), k + 1)),
                _ => {}
            }
        }
        if s.len() > 64 {
            break;
        }
    }
    Err(Error::Formato("real sin terminar"))
}

fn buscar(dict: &[(u16, Vec<f64>)], op: u16) -> Option<&[f64]> {
    dict.iter().find(|(o, _)| *o == op).map(|(_, v)| &v[..])
}

fn entero(dict: &[(u16, Vec<f64>)], op: u16) -> Option<usize> {
    let v = *buscar(dict, op)?.first()?;
    (0.0..1e9).contains(&v).then_some(v as usize)
}

fn matriz_de(v: Option<&[f64]>) -> Option<[f64; 6]> {
    let v = v?;
    if v.len() < 6 || v.iter().any(|x| !x.is_finite()) {
        return None;
    }
    let m = [v[0], v[1], v[2], v[3], v[4], v[5]];
    (m[0] * m[3] - m[1] * m[2] != 0.0).then_some(m)
}

/// a × b (primero a, luego b), matrices PostScript.
fn componer(a: &[f64; 6], b: &[f64; 6]) -> [f64; 6] {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

fn invertir(m: &[f64; 6]) -> [f64; 6] {
    let det = m[0] * m[3] - m[1] * m[2];
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    [a, b, c, d, -(m[4] * a + m[5] * c), -(m[4] * b + m[5] * d)]
}

#[derive(Clone, Debug, Default)]
struct Privado {
    subrs: Option<Indice>,
    ancho_def: f64,
    ancho_nom: f64,
    /// Transformación al espacio del glifo de la fuente (FD 0), si difiere.
    ajuste: Option<[f64; 6]>,
}

pub struct Cff {
    pub matriz: [f64; 6],
    pub caja: [f32; 4],
    charstrings: Indice,
    gsubrs: Indice,
    cadenas: Indice,
    privados: Vec<Privado>,
    /// gid → FD (solo CID con más de un FD).
    fd: Vec<u8>,
    cid: bool,
    /// gid → SID (o CID en fuentes CID).
    charset: Vec<u16>,
    /// CID → gid (u32::MAX = ninguno).
    cid_a_gid: Vec<u32>,
    /// Código → gid según la codificación de la fuente (u32::MAX = ninguno).
    codificacion: Box<[u32; 256]>,
    /// Código de StandardEncoding → gid, para `seac`.
    estandar: Box<[u32; 256]>,
}

impl Cff {
    pub fn analizar(d: &[u8]) -> Result<Cff, Error> {
        let mayor = u8_(d, 0)?;
        if mayor != 1 {
            return Err(Error::NoSoportado("versión de CFF (¿CFF2?)"));
        }
        let cab = u8_(d, 2)? as usize;
        let nombres = Indice::leer(d, cab)?;
        let tops = Indice::leer(d, nombres.fin)?;
        let cadenas = Indice::leer(d, tops.fin)?;
        let gsubrs = Indice::leer(d, cadenas.fin)?;
        let top = leer_dict(tops.item(d, 0).ok_or(Error::Formato("sin Top DICT"))?)?;

        if let Some(t) = buscar(&top, 1206) {
            if t.first().copied().unwrap_or(2.0) != 2.0 {
                return Err(Error::NoSoportado("charstrings Type 1 dentro de CFF"));
            }
        }
        let cs_off = entero(&top, 17).ok_or(Error::Formato("sin CharStrings"))?;
        let charstrings = Indice::leer(d, cs_off)?;
        let n = charstrings.cuenta;
        if n == 0 {
            return Err(Error::Formato("CFF sin glifos"));
        }
        let cid = buscar(&top, 1230).is_some();
        let matriz_top = matriz_de(buscar(&top, 1207));
        let caja = match buscar(&top, 5) {
            Some(b) if b.len() >= 4 => [b[0] as f32, b[1] as f32, b[2] as f32, b[3] as f32],
            _ => [0.0; 4],
        };

        // Privados: uno, o uno por FD.
        let mut privados = Vec::new();
        let mut matrices = Vec::new();
        let mut fd = Vec::new();
        if cid {
            let fda = Indice::leer(d, entero(&top, 1236).ok_or(Error::Formato("CID sin FDArray"))?)?;
            if fda.cuenta == 0 || fda.cuenta > 256 {
                return Err(Error::Formato("FDArray"));
            }
            for i in 0..fda.cuenta {
                let fdd = leer_dict(fda.item(d, i).ok_or(Error::Truncado)?)?;
                privados.push(leer_privado(d, &fdd)?);
                matrices.push(matriz_de(buscar(&fdd, 1207)));
            }
            if fda.cuenta > 1 {
                let pos = entero(&top, 1237).ok_or(Error::Formato("CID sin FDSelect"))?;
                fd = leer_fdselect(d, pos, n)?;
                if fd.iter().any(|&f| f as u32 >= fda.cuenta) {
                    return Err(Error::Formato("FDSelect fuera de FDArray"));
                }
            }
        } else {
            privados.push(leer_privado(d, &top)?);
            matrices.push(None);
        }

        // Matriz efectiva de cada FD y ajuste al espacio del FD 0.
        let defecto = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];
        let efectivas: Vec<[f64; 6]> = matrices
            .iter()
            .map(|m| match (m, matriz_top) {
                (Some(f), Some(t)) => componer(f, &t),
                (Some(f), None) => *f,
                (None, Some(t)) => t,
                (None, None) => defecto,
            })
            .collect();
        let matriz = efectivas[0];
        let inv = invertir(&matriz);
        for (p, m) in privados.iter_mut().zip(&efectivas) {
            if m != &matriz {
                p.ajuste = Some(componer(m, &inv));
            }
        }

        let charset = leer_charset(d, entero(&top, 15).unwrap_or(0), n)?;
        let mut cid_a_gid = Vec::new();
        if cid {
            let max = charset.iter().copied().max().unwrap_or(0) as usize;
            cid_a_gid = vec![u32::MAX; max + 1];
            for (g, &c) in charset.iter().enumerate().rev() {
                cid_a_gid[c as usize] = g as u32;
            }
        }

        let mut c = Cff {
            matriz,
            caja,
            charstrings,
            gsubrs,
            cadenas,
            privados,
            fd,
            cid,
            charset,
            cid_a_gid,
            codificacion: Box::new([u32::MAX; 256]),
            estandar: Box::new([u32::MAX; 256]),
        };
        if !cid {
            c.leer_codificacion(d, entero(&top, 16).unwrap_or(0));
        }
        Ok(c)
    }

    fn leer_codificacion(&mut self, d: &[u8], pos: usize) {
        let mut por_nombre: HashMap<&str, u32> = HashMap::new();
        let mut por_sid: HashMap<u16, u32> = HashMap::new();
        for g in (0..self.charset.len() as u32).rev() {
            if let Some(n) = self.nombre(d, g) {
                por_nombre.insert(n, g);
            }
            por_sid.insert(self.charset[g as usize], g);
        }
        for (c, n) in tablas::ESTANDAR.iter().enumerate() {
            if let Some(g) = n.and_then(|n| por_nombre.get(n)) {
                self.estandar[c] = *g;
            }
        }
        match pos {
            0 => self.codificacion = self.estandar.clone(),
            1 => {
                for (c, n) in tablas::EXPERT_CFF.iter().enumerate() {
                    if let Some(g) = n.and_then(|n| por_nombre.get(n)) {
                        self.codificacion[c] = *g;
                    }
                }
            }
            _ => {
                let _ = self.codificacion_propia(d, pos, &por_sid);
            }
        }
    }

    fn codificacion_propia(&mut self, d: &[u8], pos: usize, por_sid: &HashMap<u16, u32>) -> Result<(), Error> {
        let formato = u8_(d, pos)?;
        let mut p = pos + 1;
        let n = self.charset.len() as u32;
        match formato & 0x7F {
            0 => {
                let k = u8_(d, p)? as u32;
                for i in 0..k {
                    let c = u8_(d, p + 1 + i as usize)?;
                    if i + 1 < n {
                        self.codificacion[c as usize] = i + 1;
                    }
                }
                p += 1 + k as usize;
            }
            1 => {
                let k = u8_(d, p)? as usize;
                let mut g = 1u32;
                for i in 0..k {
                    let primero = u8_(d, p + 1 + 2 * i)? as u32;
                    let quedan = u8_(d, p + 2 + 2 * i)? as u32;
                    for c in primero..=(primero + quedan).min(255) {
                        if g < n {
                            self.codificacion[c as usize] = g;
                        }
                        g += 1;
                    }
                }
                p += 1 + 2 * k;
            }
            _ => return Err(Error::Formato("formato de codificación")),
        }
        if formato & 0x80 != 0 {
            let k = u8_(d, p)? as usize;
            for i in 0..k {
                let c = u8_(d, p + 1 + 3 * i)?;
                let sid = u16_(d, p + 2 + 3 * i)?;
                if let Some(&g) = por_sid.get(&sid) {
                    self.codificacion[c as usize] = g;
                }
            }
        }
        Ok(())
    }

    pub fn num_glifos(&self) -> u32 {
        self.charstrings.cuenta
    }

    pub fn es_cid(&self) -> bool {
        self.cid
    }

    pub fn nombre<'a>(&self, d: &'a [u8], gid: u32) -> Option<&'a str> {
        if self.cid {
            return None;
        }
        let sid = *self.charset.get(gid as usize)? as usize;
        if sid < tablas::CFF_CADENAS.len() {
            Some(tablas::CFF_CADENAS[sid])
        } else {
            std::str::from_utf8(self.cadenas.item(d, (sid - tablas::CFF_CADENAS.len()) as u32)?).ok()
        }
    }

    pub fn glifo_por_codigo(&self, _d: &[u8], codigo: u32) -> Option<u32> {
        if self.cid {
            return self.glifo_por_cid(codigo);
        }
        let g = *self.codificacion.get(codigo as usize)?;
        (g != u32::MAX).then_some(g)
    }

    pub fn glifo_por_cid(&self, cid: u32) -> Option<u32> {
        let g = *self.cid_a_gid.get(cid as usize)?;
        (g != u32::MAX).then_some(g)
    }

    fn privado(&self, gid: u32) -> &Privado {
        let f = self.fd.get(gid as usize).copied().unwrap_or(0) as usize;
        &self.privados[f.min(self.privados.len() - 1)]
    }

    pub fn contorno(&self, d: &[u8], gid: u32, salida: &mut Vec<Comando>) {
        let inicio = salida.len();
        let p = self.privado(gid);
        let mut it = Interprete::nuevo(self, d, p, salida, false);
        it.glifo(gid, 0);
        if let Some(m) = p.ajuste {
            transformar(&mut salida[inicio..], &m);
        }
    }

    pub fn avance(&self, d: &[u8], gid: u32) -> f32 {
        let p = self.privado(gid);
        let mut nada = Vec::new();
        let mut it = Interprete::nuevo(self, d, p, &mut nada, true);
        it.glifo(gid, 0);
        let a = it.ancho.unwrap_or(p.ancho_def);
        let a = match p.ajuste {
            Some(m) => a * m[0],
            None => a,
        };
        a as f32
    }
}

fn transformar(v: &mut [Comando], m: &[f64; 6]) {
    let t = |x: &mut f32, y: &mut f32| {
        let (a, b) = (*x as f64, *y as f64);
        *x = (m[0] * a + m[2] * b + m[4]) as f32;
        *y = (m[1] * a + m[3] * b + m[5]) as f32;
    };
    for c in v {
        match c {
            Comando::Mover(x, y) | Comando::Linea(x, y) => t(x, y),
            Comando::Cuadratica(a, b, x, y) => {
                t(a, b);
                t(x, y)
            }
            Comando::Cubica(a, b, c2, d, x, y) => {
                t(a, b);
                t(c2, d);
                t(x, y)
            }
            Comando::Cerrar => {}
        }
    }
}

fn leer_privado(d: &[u8], dict: &[(u16, Vec<f64>)]) -> Result<Privado, Error> {
    let mut p = Privado::default();
    let Some(v) = buscar(dict, 18) else { return Ok(p) };
    if v.len() < 2 || v[0] < 0.0 || v[1] < 0.0 {
        return Ok(p);
    }
    let (tam, off) = (v[0] as usize, v[1] as usize);
    let datos = d.get(off..off.saturating_add(tam)).ok_or(Error::Truncado)?;
    let pd = leer_dict(datos)?;
    p.ancho_def = buscar(&pd, 20).and_then(|v| v.first().copied()).unwrap_or(0.0);
    p.ancho_nom = buscar(&pd, 21).and_then(|v| v.first().copied()).unwrap_or(0.0);
    if let Some(s) = entero(&pd, 19) {
        // Unas subrutinas locales dañadas no invalidan la fuente.
        p.subrs = Indice::leer(d, off + s).ok();
    }
    Ok(p)
}

fn leer_fdselect(d: &[u8], pos: usize, n: u32) -> Result<Vec<u8>, Error> {
    let formato = u8_(d, pos)?;
    match formato {
        0 => Ok(d.get(pos + 1..pos + 1 + n as usize).ok_or(Error::Truncado)?.to_vec()),
        3 => {
            let k = u16_(d, pos + 1)? as usize;
            let mut r = vec![0u8; n as usize];
            for i in 0..k {
                let a = u16_(d, pos + 3 + 3 * i)? as usize;
                let f = u8_(d, pos + 5 + 3 * i)?;
                let b = u16_(d, pos + 6 + 3 * i)? as usize;
                for x in r.iter_mut().take(b.min(n as usize)).skip(a) {
                    *x = f;
                }
            }
            Ok(r)
        }
        _ => Err(Error::Formato("formato de FDSelect")),
    }
}

fn leer_charset(d: &[u8], pos: usize, n: u32) -> Result<Vec<u16>, Error> {
    let n = n as usize;
    let mut r = Vec::with_capacity(n);
    match pos {
        0 => r.extend((0..n).map(|i| if i <= 228 { i as u16 } else { 0 })),
        1 | 2 => {
            let t: &[u16] = if pos == 1 { &tablas::CHARSET_EXPERT } else { &tablas::CHARSET_EXPERT_SUB };
            r.extend((0..n).map(|i| t.get(i).copied().unwrap_or(0)));
        }
        _ => {
            r.push(0);
            let formato = u8_(d, pos)?;
            let mut p = pos + 1;
            while r.len() < n {
                match formato {
                    0 => {
                        r.push(u16_(d, p)?);
                        p += 2;
                    }
                    1 | 2 => {
                        let primero = u16_(d, p)? as u32;
                        let quedan = if formato == 1 {
                            p += 3;
                            u8_(d, p - 1)? as u32
                        } else {
                            p += 4;
                            u16_(d, p - 2)? as u32
                        };
                        for k in 0..=quedan {
                            if r.len() >= n {
                                break;
                            }
                            r.push((primero + k).min(65535) as u16);
                        }
                    }
                    _ => return Err(Error::Formato("formato de charset")),
                }
            }
        }
    }
    Ok(r)
}

struct Interprete<'a, 'b> {
    cff: &'a Cff,
    d: &'a [u8],
    priv_: &'a Privado,
    salida: &'b mut Vec<Comando>,
    solo_ancho: bool,
    pila: [f64; PILA_MAX],
    n: usize,
    transitorio: [f64; 32],
    x: f64,
    y: f64,
    /// Desplazamiento del acento en `seac`.
    dx: f64,
    dy: f64,
    abierto: bool,
    hints: usize,
    ancho: Option<f64>,
    ancho_visto: bool,
    presupuesto: u32,
    semilla: u32,
}

enum Fin {
    Seguir,
    Terminar,
}

impl<'a, 'b> Interprete<'a, 'b> {
    fn nuevo(cff: &'a Cff, d: &'a [u8], priv_: &'a Privado, salida: &'b mut Vec<Comando>, solo_ancho: bool) -> Self {
        Interprete {
            cff,
            d,
            priv_,
            salida,
            solo_ancho,
            pila: [0.0; PILA_MAX],
            n: 0,
            transitorio: [0.0; 32],
            x: 0.0,
            y: 0.0,
            dx: 0.0,
            dy: 0.0,
            abierto: false,
            hints: 0,
            ancho: None,
            ancho_visto: false,
            presupuesto: PRESUPUESTO_OPS,
            semilla: 0x2545_F491,
        }
    }

    /// Dibuja un glifo completo (`prof_seac` evita `seac` anidados).
    fn glifo(&mut self, gid: u32, prof_seac: u32) {
        let Some(cs) = self.cff.charstrings.item(self.d, gid) else { return };
        let _ = self.ejecutar(cs, 0, prof_seac);
        self.cerrar();
    }

    fn cerrar(&mut self) {
        if self.abierto {
            self.salida.push(Comando::Cerrar);
            self.abierto = false;
        }
    }

    fn p(&self) -> (f32, f32) {
        ((self.x + self.dx) as f32, (self.y + self.dy) as f32)
    }

    fn mover(&mut self, dx: f64, dy: f64) {
        self.cerrar();
        self.x += dx;
        self.y += dy;
        let (x, y) = self.p();
        self.salida.push(Comando::Mover(x, y));
        self.abierto = true;
    }

    fn asegurar_abierto(&mut self) {
        if !self.abierto {
            let (x, y) = self.p();
            self.salida.push(Comando::Mover(x, y));
            self.abierto = true;
        }
    }

    fn linea(&mut self, dx: f64, dy: f64) {
        self.asegurar_abierto();
        self.x += dx;
        self.y += dy;
        let (x, y) = self.p();
        self.salida.push(Comando::Linea(x, y));
    }

    #[allow(clippy::too_many_arguments)]
    fn curva(&mut self, dx1: f64, dy1: f64, dx2: f64, dy2: f64, dx3: f64, dy3: f64) {
        self.asegurar_abierto();
        let (ox, oy) = (self.dx, self.dy);
        let x1 = self.x + dx1;
        let y1 = self.y + dy1;
        let x2 = x1 + dx2;
        let y2 = y1 + dy2;
        self.x = x2 + dx3;
        self.y = y2 + dy3;
        self.salida.push(Comando::Cubica(
            (x1 + ox) as f32,
            (y1 + oy) as f32,
            (x2 + ox) as f32,
            (y2 + oy) as f32,
            (self.x + ox) as f32,
            (self.y + oy) as f32,
        ));
    }

    /// Primer operador que limpia la pila: si sobra un argumento, es el ancho.
    fn ancho_si(&mut self, sobra: bool) -> usize {
        if self.ancho_visto {
            return 0;
        }
        self.ancho_visto = true;
        if sobra && self.n > 0 {
            self.ancho = Some(self.priv_.ancho_nom + self.pila[0]);
            1
        } else {
            0
        }
    }

    fn empujar(&mut self, v: f64) -> Result<(), ()> {
        if self.n >= PILA_MAX {
            return Err(());
        }
        self.pila[self.n] = v;
        self.n += 1;
        Ok(())
    }

    fn sacar(&mut self) -> Result<f64, ()> {
        if self.n == 0 {
            return Err(());
        }
        self.n -= 1;
        Ok(self.pila[self.n])
    }

    fn ejecutar(&mut self, cs: &[u8], prof: u32, prof_seac: u32) -> Result<Fin, ()> {
        let mut i = 0usize;
        while i < cs.len() {
            if self.presupuesto == 0 {
                return Err(());
            }
            self.presupuesto -= 1;
            let b = cs[i];
            i += 1;
            match b {
                32..=246 => self.empujar(b as f64 - 139.0)?,
                247..=250 => {
                    let w = *cs.get(i).ok_or(())? as f64;
                    i += 1;
                    self.empujar((b as f64 - 247.0) * 256.0 + w + 108.0)?;
                }
                251..=254 => {
                    let w = *cs.get(i).ok_or(())? as f64;
                    i += 1;
                    self.empujar(-(b as f64 - 251.0) * 256.0 - w - 108.0)?;
                }
                28 => {
                    let v = u16_(cs, i).map_err(|_| ())? as i16 as f64;
                    i += 2;
                    self.empujar(v)?;
                }
                255 => {
                    let v = un(cs, i, 4).map_err(|_| ())? as i32 as f64 / 65536.0;
                    i += 4;
                    self.empujar(v)?;
                }
                1 | 3 | 18 | 23 => {
                    // hstem, vstem, hstemhm, vstemhm
                    let k = self.ancho_si(self.n % 2 == 1);
                    if self.solo_ancho {
                        return Ok(Fin::Terminar);
                    }
                    self.hints += (self.n - k) / 2;
                    self.n = 0;
                }
                19 | 20 => {
                    // hintmask, cntrmask: los argumentos que queden son vstem implícitos.
                    let k = self.ancho_si(self.n % 2 == 1);
                    if self.solo_ancho {
                        return Ok(Fin::Terminar);
                    }
                    self.hints += (self.n - k) / 2;
                    self.n = 0;
                    i += self.hints.div_ceil(8);
                }
                21 => {
                    let k = self.ancho_si(self.n > 2);
                    if self.solo_ancho {
                        return Ok(Fin::Terminar);
                    }
                    if self.n < k + 2 {
                        return Err(());
                    }
                    self.mover(self.pila[k], self.pila[k + 1]);
                    self.n = 0;
                }
                22 | 4 => {
                    let k = self.ancho_si(self.n > 1);
                    if self.solo_ancho {
                        return Ok(Fin::Terminar);
                    }
                    if self.n < k + 1 {
                        return Err(());
                    }
                    let v = self.pila[k];
                    if b == 22 {
                        self.mover(v, 0.0)
                    } else {
                        self.mover(0.0, v)
                    }
                    self.n = 0;
                }
                5 => {
                    let mut j = 0;
                    while j + 2 <= self.n {
                        self.linea(self.pila[j], self.pila[j + 1]);
                        j += 2;
                    }
                    self.n = 0;
                }
                6 | 7 => {
                    let mut horizontal = b == 6;
                    for j in 0..self.n {
                        let v = self.pila[j];
                        if horizontal {
                            self.linea(v, 0.0)
                        } else {
                            self.linea(0.0, v)
                        }
                        horizontal = !horizontal;
                    }
                    self.n = 0;
                }
                8 => {
                    let mut j = 0;
                    while j + 6 <= self.n {
                        let s = &self.pila;
                        let (a, b2, c, d, e, f) = (s[j], s[j + 1], s[j + 2], s[j + 3], s[j + 4], s[j + 5]);
                        self.curva(a, b2, c, d, e, f);
                        j += 6;
                    }
                    self.n = 0;
                }
                24 => {
                    // rcurveline
                    if self.n < 8 {
                        self.n = 0;
                        continue;
                    }
                    let mut j = 0;
                    while j + 6 <= self.n - 2 {
                        let s = self.pila;
                        self.curva(s[j], s[j + 1], s[j + 2], s[j + 3], s[j + 4], s[j + 5]);
                        j += 6;
                    }
                    self.linea(self.pila[j], self.pila[j + 1]);
                    self.n = 0;
                }
                25 => {
                    // rlinecurve
                    if self.n < 8 {
                        self.n = 0;
                        continue;
                    }
                    let mut j = 0;
                    while j + 2 <= self.n - 6 {
                        self.linea(self.pila[j], self.pila[j + 1]);
                        j += 2;
                    }
                    let s = self.pila;
                    self.curva(s[j], s[j + 1], s[j + 2], s[j + 3], s[j + 4], s[j + 5]);
                    self.n = 0;
                }
                26 | 27 => {
                    // vvcurveto, hhcurveto
                    let s = self.pila;
                    let mut j = 0;
                    let mut extra = 0.0;
                    if self.n % 2 == 1 {
                        extra = s[0];
                        j = 1;
                    }
                    while j + 4 <= self.n {
                        if b == 26 {
                            self.curva(extra, s[j], s[j + 1], s[j + 2], 0.0, s[j + 3]);
                        } else {
                            self.curva(s[j], extra, s[j + 1], s[j + 2], s[j + 3], 0.0);
                        }
                        extra = 0.0;
                        j += 4;
                    }
                    self.n = 0;
                }
                30 | 31 => {
                    // vhcurveto, hvcurveto
                    let s = self.pila;
                    let mut horizontal = b == 31;
                    let mut j = 0;
                    while j + 4 <= self.n {
                        let ultimo = self.n - j == 5;
                        let f = if ultimo { s[j + 4] } else { 0.0 };
                        if horizontal {
                            self.curva(s[j], 0.0, s[j + 1], s[j + 2], f, s[j + 3]);
                        } else {
                            self.curva(0.0, s[j], s[j + 1], s[j + 2], s[j + 3], f);
                        }
                        j += if ultimo { 5 } else { 4 };
                        horizontal = !horizontal;
                    }
                    self.n = 0;
                }
                10 | 29 => {
                    let indice = if b == 10 { self.priv_.subrs } else { Some(self.cff.gsubrs) };
                    let Some(indice) = indice else { return Err(()) };
                    let k = self.sacar()? as i64 + indice.sesgo() as i64;
                    if k < 0 || prof >= PROF_SUBR {
                        return Err(());
                    }
                    let sub = indice.item(self.d, k as u32).ok_or(())?;
                    if let Fin::Terminar = self.ejecutar(sub, prof + 1, prof_seac)? {
                        return Ok(Fin::Terminar);
                    }
                }
                11 => return Ok(Fin::Seguir),
                14 => {
                    let k = self.ancho_si(self.n == 1 || self.n == 5);
                    if self.solo_ancho {
                        return Ok(Fin::Terminar);
                    }
                    if self.n >= k + 4 && prof_seac == 0 && !self.cff.cid {
                        let s = self.pila;
                        self.seac(s[k], s[k + 1], s[k + 2], s[k + 3]);
                    }
                    self.cerrar();
                    self.n = 0;
                    return Ok(Fin::Terminar);
                }
                12 => {
                    let e = *cs.get(i).ok_or(())?;
                    i += 1;
                    self.escape(e)?;
                }
                _ => {
                    // Operador reservado: se ignora y se limpia la pila.
                    self.n = 0;
                }
            }
        }
        Ok(Fin::Seguir)
    }

    fn seac(&mut self, adx: f64, ady: f64, bchar: f64, achar: f64) {
        let codigo = |v: f64| -> Option<u32> {
            if !(0.0..256.0).contains(&v) {
                return None;
            }
            let g = self.cff.estandar[v as usize];
            (g != u32::MAX).then_some(g)
        };
        let (Some(base), Some(acento)) = (codigo(bchar), codigo(achar)) else { return };
        self.cerrar();
        let (x, y) = (self.x, self.y);
        for (g, dx, dy) in [(base, 0.0, 0.0), (acento, adx, ady)] {
            let Some(cs) = self.cff.charstrings.item(self.d, g) else { continue };
            self.x = 0.0;
            self.y = 0.0;
            self.dx = dx;
            self.dy = dy;
            self.n = 0;
            self.hints = 0;
            let ancho = (self.ancho, self.ancho_visto);
            self.ancho_visto = false;
            let _ = self.ejecutar(cs, 0, 1);
            (self.ancho, self.ancho_visto) = ancho;
            self.cerrar();
        }
        self.dx = 0.0;
        self.dy = 0.0;
        self.x = x;
        self.y = y;
    }

    fn escape(&mut self, e: u8) -> Result<(), ()> {
        let s = self.pila;
        let n = self.n;
        match e {
            35 => {
                // flex
                if n >= 12 {
                    self.curva(s[0], s[1], s[2], s[3], s[4], s[5]);
                    self.curva(s[6], s[7], s[8], s[9], s[10], s[11]);
                }
                self.n = 0;
            }
            34 => {
                // hflex
                if n >= 7 {
                    self.curva(s[0], 0.0, s[1], s[2], s[3], 0.0);
                    self.curva(s[4], 0.0, s[5], -s[2], s[6], 0.0);
                }
                self.n = 0;
            }
            36 => {
                // hflex1
                if n >= 9 {
                    self.curva(s[0], s[1], s[2], s[3], s[4], 0.0);
                    self.curva(s[5], 0.0, s[6], s[7], s[8], -(s[1] + s[3] + s[7]));
                }
                self.n = 0;
            }
            37 => {
                // flex1
                if n >= 11 {
                    let dx = s[0] + s[2] + s[4] + s[6] + s[8];
                    let dy = s[1] + s[3] + s[5] + s[7] + s[9];
                    let (dx6, dy6) = if dx.abs() > dy.abs() { (s[10], -dy) } else { (-dx, s[10]) };
                    self.curva(s[0], s[1], s[2], s[3], s[4], s[5]);
                    self.curva(s[6], s[7], s[8], s[9], dx6, dy6);
                }
                self.n = 0;
            }
            3 | 4 => {
                let b = self.sacar()?;
                let a = self.sacar()?;
                let r = if e == 3 { a != 0.0 && b != 0.0 } else { a != 0.0 || b != 0.0 };
                self.empujar(r as u8 as f64)?;
            }
            5 => {
                let a = self.sacar()?;
                self.empujar((a == 0.0) as u8 as f64)?;
            }
            9 => {
                let a = self.sacar()?;
                self.empujar(a.abs())?;
            }
            10 | 11 | 12 | 24 => {
                let b = self.sacar()?;
                let a = self.sacar()?;
                let r = match e {
                    10 => a + b,
                    11 => a - b,
                    12 => {
                        if b == 0.0 {
                            0.0
                        } else {
                            a / b
                        }
                    }
                    _ => a * b,
                };
                self.empujar(if r.is_finite() { r } else { 0.0 })?;
            }
            14 => {
                let a = self.sacar()?;
                self.empujar(-a)?;
            }
            15 => {
                let b = self.sacar()?;
                let a = self.sacar()?;
                self.empujar((a == b) as u8 as f64)?;
            }
            18 => {
                self.sacar()?;
            }
            20 => {
                let i = self.sacar()?;
                let v = self.sacar()?;
                if (0.0..32.0).contains(&i) {
                    self.transitorio[i as usize] = v;
                }
            }
            21 => {
                let i = self.sacar()?;
                let v = if (0.0..32.0).contains(&i) { self.transitorio[i as usize] } else { 0.0 };
                self.empujar(v)?;
            }
            22 => {
                let v2 = self.sacar()?;
                let v1 = self.sacar()?;
                let s2 = self.sacar()?;
                let s1 = self.sacar()?;
                self.empujar(if v1 <= v2 { s1 } else { s2 })?;
            }
            23 => {
                self.semilla ^= self.semilla << 13;
                self.semilla ^= self.semilla >> 17;
                self.semilla ^= self.semilla << 5;
                let r = (self.semilla as f64 + 1.0) / (u32::MAX as f64 + 1.0);
                self.empujar(r)?;
            }
            26 => {
                let a = self.sacar()?;
                self.empujar(a.abs().sqrt())?;
            }
            27 => {
                let a = self.sacar()?;
                self.empujar(a)?;
                self.empujar(a)?;
            }
            28 => {
                let b = self.sacar()?;
                let a = self.sacar()?;
                self.empujar(b)?;
                self.empujar(a)?;
            }
            29 => {
                let i = self.sacar()?;
                let i = if i < 0.0 { 0 } else { i as usize };
                let v = if i < self.n { self.pila[self.n - 1 - i] } else { 0.0 };
                self.empujar(v)?;
            }
            30 => {
                let j = self.sacar()?;
                let k = self.sacar()?;
                if k > 0.0 && (k as usize) <= self.n {
                    let k = k as usize;
                    let base = self.n - k;
                    let j = (j as i64).rem_euclid(k as i64) as usize;
                    self.pila[base..self.n].rotate_right(j);
                }
            }
            _ => {
                // dotsection (0) y reservados.
                self.n = 0;
            }
        }
        Ok(())
    }
}
