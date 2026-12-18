//! Type 1 (Adobe Type 1 Font Format): PFA, PFB o la forma de `FontFile` de PDF. Texto claro,
//! parte cifrada con eexec (binaria o hexadecimal), charstrings cifrados, `Subrs`, `seac`,
//! flex y sustitución de pistas mediante OtherSubrs.

use std::collections::HashMap;

use crate::generado::tablas;
use crate::{Comando, Error};

const PROF_SUBR: u32 = 10;
const PRESUPUESTO_OPS: u32 = 200_000;
const PILA_MAX: usize = 64;

pub struct Type1 {
    pub matriz: [f64; 6],
    pub caja: [f32; 4],
    nombres: Vec<Box<str>>,
    charstrings: Vec<Vec<u8>>,
    subrs: Vec<Vec<u8>>,
    codificacion: Box<[u32; 256]>,
    estandar: Box<[u32; 256]>,
}

fn es_blanco(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0C | 0)
}

fn es_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn buscar(h: &[u8], aguja: &[u8], desde: usize) -> Option<usize> {
    if desde >= h.len() || aguja.is_empty() {
        return None;
    }
    h[desde..].windows(aguja.len()).position(|w| w == aguja).map(|p| p + desde)
}

/// Lector de fichas PostScript mínimo.
struct Lexer<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Lexer<'a> {
    fn ficha(&mut self) -> Option<&'a [u8]> {
        let d = self.d;
        loop {
            while self.p < d.len() && es_blanco(d[self.p]) {
                self.p += 1;
            }
            if self.p < d.len() && d[self.p] == b'%' {
                while self.p < d.len() && d[self.p] != b'\n' && d[self.p] != b'\r' {
                    self.p += 1;
                }
                continue;
            }
            break;
        }
        if self.p >= d.len() {
            return None;
        }
        let ini = self.p;
        let b = d[self.p];
        self.p += 1;
        if b == b'/' || !es_delim(b) {
            while self.p < d.len() && !es_blanco(d[self.p]) && !es_delim(d[self.p]) {
                self.p += 1;
            }
        }
        Some(&d[ini..self.p])
    }

    fn entero(&mut self) -> Option<i64> {
        std::str::from_utf8(self.ficha()?).ok()?.parse().ok()
    }

    /// Tras `len RD`, salta exactamente un byte y toma `len` bytes binarios.
    fn binario(&mut self, len: usize) -> Option<&'a [u8]> {
        let ini = self.p + 1;
        let r = self.d.get(ini..ini.checked_add(len)?)?;
        self.p = ini + len;
        Some(r)
    }
}

fn numeros(d: &[u8], clave: &[u8]) -> Option<Vec<f64>> {
    let p = buscar(d, clave, 0)?;
    let mut lx = Lexer { d, p: p + clave.len() };
    let abre = lx.ficha()?;
    if abre != b"[" && abre != b"{" {
        return None;
    }
    let mut v = Vec::new();
    while let Some(t) = lx.ficha() {
        if t == b"]" || t == b"}" || v.len() > 16 {
            break;
        }
        v.push(std::str::from_utf8(t).ok()?.parse::<f64>().ok()?);
    }
    Some(v)
}

fn descifrar(d: &[u8], mut r: u16) -> Vec<u8> {
    d.iter()
        .map(|&c| {
            let p = c ^ (r >> 8) as u8;
            r = (c as u16).wrapping_add(r).wrapping_mul(52845).wrapping_add(22719);
            p
        })
        .collect()
}

fn hex_a_binario(d: &[u8]) -> Vec<u8> {
    let mut r = Vec::with_capacity(d.len() / 2);
    let mut alto: Option<u8> = None;
    for &b in d {
        let v = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ if es_blanco(b) => continue,
            _ => break,
        };
        match alto.take() {
            Some(h) => r.push(h << 4 | v),
            None => alto = Some(v),
        }
    }
    r
}

/// Separa texto claro y parte cifrada (ya en binario, sin descifrar).
fn partes(d: &[u8]) -> Result<(Vec<u8>, Vec<u8>), Error> {
    if d.first() == Some(&0x80) {
        // PFB: segmentos 0x80 tipo longitud(LE).
        let (mut claro, mut cifrado) = (Vec::new(), Vec::new());
        let mut p = 0usize;
        while p + 2 <= d.len() && d[p] == 0x80 {
            let tipo = d[p + 1];
            if tipo == 3 {
                break;
            }
            let len = d
                .get(p + 2..p + 6)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
                .ok_or(Error::Truncado)?;
            let seg = d.get(p + 6..p + 6 + len).unwrap_or(&d[(p + 6).min(d.len())..]);
            match tipo {
                1 if cifrado.is_empty() => claro.extend_from_slice(seg),
                2 => cifrado.extend_from_slice(seg),
                _ => {}
            }
            p += 6 + len;
        }
        if cifrado.is_empty() {
            return Err(Error::Formato("PFB sin parte binaria"));
        }
        return Ok((claro, cifrado));
    }
    let e = buscar(d, b"eexec", 0).ok_or(Error::Formato("sin eexec"))?;
    let mut p = e + 5;
    while p < d.len() && es_blanco(d[p]) {
        p += 1;
    }
    let resto = &d[p..];
    let es_hex = resto.len() >= 4 && resto[..4].iter().all(|b| b.is_ascii_hexdigit());
    let cifrado = if es_hex { hex_a_binario(resto) } else { resto.to_vec() };
    Ok((d[..e].to_vec(), cifrado))
}

impl Type1 {
    pub fn analizar(d: &[u8]) -> Result<Type1, Error> {
        if !d.starts_with(b"%!") && d.first() != Some(&0x80) {
            return Err(Error::Formato("no es Type 1"));
        }
        let (claro, cifrado) = partes(d)?;
        if cifrado.len() < 4 {
            return Err(Error::Truncado);
        }
        let privado = descifrar(&cifrado, 55665);
        let privado = &privado[4..];

        let matriz = match numeros(&claro, b"/FontMatrix").or_else(|| numeros(privado, b"/FontMatrix")) {
            Some(v) if v.len() == 6 && v[0] * v[3] - v[1] * v[2] != 0.0 => [v[0], v[1], v[2], v[3], v[4], v[5]],
            _ => [0.001, 0.0, 0.0, 0.001, 0.0, 0.0],
        };
        let caja = match numeros(&claro, b"/FontBBox") {
            Some(v) if v.len() == 4 => [v[0] as f32, v[1] as f32, v[2] as f32, v[3] as f32],
            _ => [0.0; 4],
        };

        let len_iv = buscar(privado, b"/lenIV", 0)
            .and_then(|p| Lexer { d: privado, p: p + 6 }.entero())
            .unwrap_or(4);
        let des = |cs: &[u8]| -> Vec<u8> {
            if len_iv < 0 {
                cs.to_vec()
            } else {
                let v = descifrar(cs, 4330);
                v.get(len_iv as usize..).unwrap_or(&[]).to_vec()
            }
        };

        // Subrs: dup i len RD <bin> NP
        let mut subrs: Vec<Vec<u8>> = Vec::new();
        if let Some(p) = buscar(privado, b"/Subrs", 0) {
            let mut lx = Lexer { d: privado, p: p + 6 };
            let n = lx.entero().unwrap_or(0).clamp(0, 65536) as usize;
            subrs.resize(n, Vec::new());
            let _ = lx.ficha(); // array
            loop {
                let guarda = lx.p;
                match lx.ficha() {
                    Some(b"dup") => {}
                    Some(b"NP" | b"|" | b"noaccess" | b"put" | b"readonly" | b"def" | b"ND") if lx.p > guarda => continue,
                    _ => break,
                }
                let (Some(i), Some(len)) = (lx.entero(), lx.entero()) else { break };
                if lx.ficha().is_none() {
                    break;
                }
                if len < 0 {
                    break;
                }
                let Some(b) = lx.binario(len as usize) else { break };
                if i >= 0 && (i as usize) < subrs.len() {
                    subrs[i as usize] = des(b);
                }
            }
        }

        // CharStrings: /nombre len RD <bin> ND
        let mut nombres: Vec<Box<str>> = Vec::new();
        let mut charstrings: Vec<Vec<u8>> = Vec::new();
        let p = buscar(privado, b"/CharStrings", 0).ok_or(Error::Formato("sin CharStrings"))?;
        let mut lx = Lexer { d: privado, p: p + 12 };
        while let Some(t) = lx.ficha() {
            if t == b"begin" {
                break;
            }
        }
        while let Some(t) = lx.ficha() {
            match t {
                b"ND" | b"|-" | b"noaccess" | b"def" | b"readonly" => continue,
                _ => {}
            }
            if t.first() != Some(&b'/') {
                break;
            }
            let nombre = String::from_utf8_lossy(&t[1..]).into_owned();
            let Some(len) = lx.entero() else { break };
            if lx.ficha().is_none() || len < 0 {
                break;
            }
            let Some(b) = lx.binario(len as usize) else { break };
            nombres.push(nombre.into());
            charstrings.push(des(b));
        }
        if charstrings.is_empty() {
            return Err(Error::Formato("CharStrings vacío"));
        }
        // .notdef como glifo 0, por convención.
        if let Some(i) = nombres.iter().position(|n| &**n == ".notdef") {
            nombres.swap(0, i);
            charstrings.swap(0, i);
        }

        let mut por_nombre: HashMap<&str, u32> = HashMap::new();
        for (g, n) in nombres.iter().enumerate().rev() {
            por_nombre.insert(n, g as u32);
        }
        let mut estandar = Box::new([u32::MAX; 256]);
        for (c, n) in tablas::ESTANDAR.iter().enumerate() {
            if let Some(&g) = n.and_then(|n| por_nombre.get(n)) {
                estandar[c] = g;
            }
        }
        let codificacion = leer_codificacion(&claro, &por_nombre).unwrap_or_else(|| estandar.clone());
        drop(por_nombre);
        Ok(Type1 { matriz, caja, nombres, charstrings, subrs, codificacion, estandar })
    }

    pub fn num_glifos(&self) -> u32 {
        self.charstrings.len() as u32
    }

    pub fn nombres(&self) -> &[Box<str>] {
        &self.nombres
    }

    pub fn glifo_por_codigo(&self, c: u32) -> Option<u32> {
        let g = *self.codificacion.get(c as usize)?;
        (g != u32::MAX).then_some(g)
    }

    pub fn contorno(&self, gid: u32, salida: &mut Vec<Comando>) {
        let mut it = Interprete::nuevo(self, salida, false);
        it.glifo(gid, 0.0, 0.0, false);
    }

    pub fn avance(&self, gid: u32) -> f32 {
        let mut nada = Vec::new();
        let mut it = Interprete::nuevo(self, &mut nada, true);
        it.glifo(gid, 0.0, 0.0, false);
        it.ancho as f32
    }
}

/// `/Encoding StandardEncoding def` → `None` (estándar); si es un vector, sus `dup c /n put`.
fn leer_codificacion(claro: &[u8], por_nombre: &HashMap<&str, u32>) -> Option<Box<[u32; 256]>> {
    let p = buscar(claro, b"/Encoding", 0)?;
    let mut lx = Lexer { d: claro, p: p + 9 };
    let t = lx.ficha()?;
    if t == b"StandardEncoding" {
        return None;
    }
    let mut r = Box::new([u32::MAX; 256]);
    let mut previo: [&[u8]; 2] = [b"", b""];
    // Busca secuencias «dup <código> /<nombre> put» hasta «def» o «readonly».
    let mut n = 0;
    while let Some(t) = lx.ficha() {
        n += 1;
        if t == b"def" || t == b"readonly" || n > 5000 {
            break;
        }
        if t == b"put" && previo[1].first() == Some(&b'/') {
            if let Some(c) = std::str::from_utf8(previo[0]).ok().and_then(|s| s.parse::<usize>().ok()) {
                if c < 256 {
                    if let Some(&g) = std::str::from_utf8(&previo[1][1..]).ok().and_then(|n| por_nombre.get(n)) {
                        r[c] = g;
                    }
                }
            }
        }
        previo = [previo[1], t];
    }
    Some(r)
}

struct Interprete<'a, 'b> {
    f: &'a Type1,
    salida: &'b mut Vec<Comando>,
    solo_ancho: bool,
    pila: [f64; PILA_MAX],
    n: usize,
    /// Pila del intérprete PostScript para OtherSubrs (cima = último).
    ps: Vec<f64>,
    x: f64,
    y: f64,
    dx: f64,
    dy: f64,
    abierto: bool,
    flex: Option<Vec<(f64, f64)>>,
    ancho: f64,
    presupuesto: u32,
}

enum Fin {
    Seguir,
    Terminar,
}

impl<'a, 'b> Interprete<'a, 'b> {
    fn nuevo(f: &'a Type1, salida: &'b mut Vec<Comando>, solo_ancho: bool) -> Self {
        Interprete {
            f,
            salida,
            solo_ancho,
            pila: [0.0; PILA_MAX],
            n: 0,
            ps: Vec::new(),
            x: 0.0,
            y: 0.0,
            dx: 0.0,
            dy: 0.0,
            abierto: false,
            flex: None,
            ancho: 0.0,
            presupuesto: PRESUPUESTO_OPS,
        }
    }

    fn glifo(&mut self, gid: u32, dx: f64, dy: f64, acento: bool) {
        let Some(cs) = self.f.charstrings.get(gid as usize) else { return };
        self.dx = dx;
        self.dy = dy;
        self.x = 0.0;
        self.y = 0.0;
        self.n = 0;
        self.ps.clear();
        self.flex = None;
        let _ = self.ejecutar(cs, 0, acento);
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
        self.x += dx;
        self.y += dy;
        if let Some(f) = &mut self.flex {
            if f.len() < 16 {
                f.push((self.x, self.y));
            }
            return;
        }
        self.cerrar();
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

    fn curva_abs(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, x3: f64, y3: f64) {
        self.asegurar_abierto();
        let (ox, oy) = (self.dx, self.dy);
        self.x = x3;
        self.y = y3;
        self.salida.push(Comando::Cubica(
            (x1 + ox) as f32,
            (y1 + oy) as f32,
            (x2 + ox) as f32,
            (y2 + oy) as f32,
            (x3 + ox) as f32,
            (y3 + oy) as f32,
        ));
    }

    fn curva(&mut self, dx1: f64, dy1: f64, dx2: f64, dy2: f64, dx3: f64, dy3: f64) {
        let x1 = self.x + dx1;
        let y1 = self.y + dy1;
        let x2 = x1 + dx2;
        let y2 = y1 + dy2;
        self.curva_abs(x1, y1, x2, y2, x2 + dx3, y2 + dy3);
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

    /// Los `k` argumentos de un operador (los de más abajo de la pila); vacía la pila.
    fn args<const K: usize>(&mut self) -> Result<[f64; K], ()> {
        if self.n < K {
            self.n = 0;
            return Err(());
        }
        let mut r = [0.0; K];
        r.copy_from_slice(&self.pila[self.n - K..self.n]);
        self.n = 0;
        Ok(r)
    }

    fn ejecutar(&mut self, cs: &[u8], prof: u32, acento: bool) -> Result<Fin, ()> {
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
                255 => {
                    let v = cs.get(i..i + 4).ok_or(())?;
                    i += 4;
                    self.empujar(i32::from_be_bytes([v[0], v[1], v[2], v[3]]) as f64)?;
                }
                13 => {
                    // hsbw
                    let [sbx, wx] = self.args::<2>()?;
                    if !acento {
                        self.ancho = wx;
                    }
                    if self.solo_ancho {
                        return Ok(Fin::Terminar);
                    }
                    self.x = sbx;
                    self.y = 0.0;
                }
                1 | 3 => self.n = 0,
                4 => {
                    let [v] = self.args::<1>()?;
                    self.mover(0.0, v);
                }
                22 => {
                    let [v] = self.args::<1>()?;
                    self.mover(v, 0.0);
                }
                21 => {
                    let [a, b2] = self.args::<2>()?;
                    self.mover(a, b2);
                }
                5 => {
                    let [a, b2] = self.args::<2>()?;
                    self.linea(a, b2);
                }
                6 => {
                    let [a] = self.args::<1>()?;
                    self.linea(a, 0.0);
                }
                7 => {
                    let [a] = self.args::<1>()?;
                    self.linea(0.0, a);
                }
                8 => {
                    let [a, b2, c, d, e, f] = self.args::<6>()?;
                    self.curva(a, b2, c, d, e, f);
                }
                30 => {
                    let [dy1, dx2, dy2, dx3] = self.args::<4>()?;
                    self.curva(0.0, dy1, dx2, dy2, dx3, 0.0);
                }
                31 => {
                    let [dx1, dx2, dy2, dy3] = self.args::<4>()?;
                    self.curva(dx1, 0.0, dx2, dy2, 0.0, dy3);
                }
                9 => {
                    self.n = 0;
                    self.cerrar();
                }
                10 => {
                    let k = self.sacar()?;
                    if prof >= PROF_SUBR || k < 0.0 {
                        return Err(());
                    }
                    let sub = self.f.subrs.get(k as usize).ok_or(())?;
                    if let Fin::Terminar = self.ejecutar(sub, prof + 1, acento)? {
                        return Ok(Fin::Terminar);
                    }
                }
                11 => return Ok(Fin::Seguir),
                14 => {
                    self.n = 0;
                    self.cerrar();
                    return Ok(Fin::Terminar);
                }
                12 => {
                    let e = *cs.get(i).ok_or(())?;
                    i += 1;
                    match e {
                        0..=2 => self.n = 0,
                        6 => {
                            let [asb, adx, ady, bchar, achar] = self.args::<5>()?;
                            if self.solo_ancho || acento {
                                return Ok(Fin::Terminar);
                            }
                            self.seac(asb, adx, ady, bchar, achar);
                            return Ok(Fin::Terminar);
                        }
                        7 => {
                            let [sbx, sby, wx, _wy] = self.args::<4>()?;
                            if !acento {
                                self.ancho = wx;
                            }
                            if self.solo_ancho {
                                return Ok(Fin::Terminar);
                            }
                            self.x = sbx;
                            self.y = sby;
                        }
                        12 => {
                            let b2 = self.sacar()?;
                            let a = self.sacar()?;
                            self.empujar(if b2 != 0.0 { a / b2 } else { 0.0 })?;
                        }
                        16 => self.otra_subr()?,
                        17 => {
                            let v = self.ps.pop().unwrap_or(0.0);
                            self.empujar(v)?;
                        }
                        33 => {
                            let [x, y] = self.args::<2>()?;
                            self.x = x;
                            self.y = y;
                        }
                        _ => self.n = 0,
                    }
                }
                _ => self.n = 0,
            }
        }
        Ok(Fin::Seguir)
    }

    fn otra_subr(&mut self) -> Result<(), ()> {
        let num = self.sacar()?;
        let nargs = self.sacar()?;
        if nargs < 0.0 || nargs as usize > self.n {
            return Err(());
        }
        let nargs = nargs as usize;
        let args: Vec<f64> = self.pila[self.n - nargs..self.n].to_vec();
        self.n -= nargs;
        self.ps.clear();
        match num as i32 {
            0 => {
                // Fin de flex: 7 puntos, el primero es el de referencia.
                let pts = self.flex.take().unwrap_or_default();
                if pts.len() >= 7 {
                    let p = &pts;
                    self.curva_abs(p[1].0, p[1].1, p[2].0, p[2].1, p[3].0, p[3].1);
                    self.curva_abs(p[4].0, p[4].1, p[5].0, p[5].1, p[6].0, p[6].1);
                } else if let Some(&(x, y)) = pts.last() {
                    self.asegurar_abierto();
                    self.x = x;
                    self.y = y;
                    let (px, py) = self.p();
                    self.salida.push(Comando::Linea(px, py));
                }
                // Lo que recogerán «pop pop setcurrentpoint».
                self.ps.push(self.y);
                self.ps.push(self.x);
            }
            1 => {
                // Inicio de flex: el punto actual queda donde está.
                self.flex = Some(Vec::with_capacity(7));
            }
            2 => {}
            _ => {
                // Sustitución de pistas (3) y desconocidas: devuelve los argumentos.
                for &a in args.iter().rev() {
                    self.ps.push(a);
                }
            }
        }
        Ok(())
    }

    fn seac(&mut self, asb: f64, adx: f64, ady: f64, bchar: f64, achar: f64) {
        let codigo = |v: f64| -> Option<u32> {
            if !(0.0..256.0).contains(&v) {
                return None;
            }
            let g = self.f.estandar[v as usize];
            (g != u32::MAX).then_some(g)
        };
        let (Some(base), Some(acento)) = (codigo(bchar), codigo(achar)) else { return };
        self.cerrar();
        self.glifo(base, 0.0, 0.0, true);
        self.glifo(acento, adx - asb, ady, true);
    }
}
