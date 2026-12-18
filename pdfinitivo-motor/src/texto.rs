//! Texto (ISO 32000-1 §9): fuentes simples, compuestas y Type 3.
//!
//! Cada cadena (`Tj`, un trozo de `TJ`) se pinta como una sola forma con todos sus glifos.
//! Texto diminuto (cuerpo menor que ~1,5 px): la cadena es una caja con alfa = tinta media, que se
//! calcula exacta con el área de los contornos de sus glifos.

use crate::contenido::Interprete;
use crate::geom::Matriz;
use crate::lista::{Cobertura, Orden};
use crate::objetos::*;
use crate::raster::{Aplanador, Regla};
use pdfinitivo_fuentes::{codificaciones, metricas, Comando, Fuente};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub enum Trozo<'a> {
    Texto(&'a [u8]),
    Ajuste(f64),
}

pub enum Tipo {
    Simple { glifos: Box<[Option<u32>; 256]>, anchos: Box<[f64; 256]>, ajustar: bool },
    Cid { cmap: CMap, cid_gid: Option<Vec<u16>>, dw: f64, anchos: Vec<(u32, u32, f64)>, vertical: bool },
    Tipo3 { procs: Dic, recursos: Option<Dic>, nombres: Box<[Option<String>; 256]>, anchos: Box<[f64; 256]> },
}

pub struct FuentePdf {
    pub tipo: Tipo,
    pub programa: Option<Fuente>,
    /// Glifo → texto (FontMatrix).
    pub matriz: Matriz,
    contornos: Mutex<HashMap<u32, Arc<Glifo>>>,
    // En fuentes simples, cada código de un byte tiene un gid fijo.
    // Un lector por bloque puede consultar el contorno sin competir por el mapa.
    por_codigo: Option<Box<[std::sync::OnceLock<Arc<Glifo>>; 256]>>,
}

pub struct Glifo {
    pub cmds: Vec<Comando>,
    /// Área de tinta en unidades del glifo².
    pub tinta: f64,
    pub caja: [f32; 4],
}

/// CMap: rangos de códigos (longitud en bytes) y correspondencias código → CID.
#[derive(Default, Clone)]
pub struct CMap {
    pub identidad: bool,
    /// (bytes, lo, hi)
    pub espacios: Vec<(usize, u32, u32)>,
    /// (lo, hi, cid inicial) ordenado
    pub rangos: Vec<(u32, u32, u32)>,
}

impl CMap {
    /// Siguiente código de la cadena: (código, bytes consumidos).
    fn siguiente(&self, s: &[u8]) -> (u32, usize) {
        if self.identidad || self.espacios.is_empty() {
            if s.len() >= 2 {
                return (((s[0] as u32) << 8) | s[1] as u32, 2);
            }
            return (s[0] as u32, 1);
        }
        let mut c = 0u32;
        for n in 1..=4.min(s.len()) {
            c = (c << 8) | s[n - 1] as u32;
            if self.espacios.iter().any(|&(b, lo, hi)| b == n && c >= lo && c <= hi) {
                return (c, n);
            }
        }
        // Sin espacio válido: se consume el número de bytes más corto.
        let n = self.espacios.iter().map(|e| e.0).min().unwrap_or(1).min(s.len()).max(1);
        let mut c = 0u32;
        for k in 0..n {
            c = (c << 8) | s[k] as u32;
        }
        (c, n)
    }

    fn cid(&self, c: u32) -> u32 {
        if self.identidad {
            return c;
        }
        match self.rangos.binary_search_by(|r| if c < r.0 { std::cmp::Ordering::Greater } else if c > r.1 { std::cmp::Ordering::Less } else { std::cmp::Ordering::Equal }) {
            Ok(i) => self.rangos[i].2 + (c - self.rangos[i].0),
            Err(_) => 0,
        }
    }
}

fn texto_a_codigos(s: &[u8]) -> Vec<u32> {
    s.iter().map(|&b| b as u32).collect()
}

/// Interpreta un CMap embebido (begincodespacerange, begincidrange, begincidchar, usecmap Identity).
fn leer_cmap(datos: &[u8]) -> CMap {
    let mut cm = CMap::default();
    let mut l = crate::lexico::Lexico::new(datos, 0);
    let mut pila: Vec<crate::lexico::Token> = Vec::new();
    let num = |c: &[u8]| c.iter().fold(0u32, |a, &b| (a << 8) | b as u32);
    loop {
        let t = l.siguiente();
        match t {
            crate::lexico::Token::Fin => break,
            crate::lexico::Token::Palabra(b"endcodespacerange") => {
                for par in pila.chunks(2) {
                    if let [crate::lexico::Token::Cadena(a), crate::lexico::Token::Cadena(b)] = par {
                        cm.espacios.push((a.len().max(1), num(a), num(b)));
                    }
                }
                pila.clear();
            }
            crate::lexico::Token::Palabra(b"endcidrange") => {
                for tr in pila.chunks(3) {
                    if let [crate::lexico::Token::Cadena(a), crate::lexico::Token::Cadena(b), crate::lexico::Token::Entero(c)] = tr {
                        cm.rangos.push((num(a), num(b), *c as u32));
                    }
                }
                pila.clear();
            }
            crate::lexico::Token::Palabra(b"endcidchar") => {
                for tr in pila.chunks(2) {
                    if let [crate::lexico::Token::Cadena(a), crate::lexico::Token::Entero(c)] = tr {
                        cm.rangos.push((num(a), num(a), *c as u32));
                    }
                }
                pila.clear();
            }
            crate::lexico::Token::Nombre(ref n) if n.bytes().starts_with(b"Identity") => {
                cm.identidad = cm.rangos.is_empty();
            }
            crate::lexico::Token::Palabra(_) => pila.clear(),
            t => pila.push(t),
        }
    }
    cm.rangos.sort_by_key(|r| r.0);
    if !cm.rangos.is_empty() {
        cm.identidad = false;
    }
    cm
}

pub fn cargar_fuente(it: &mut Interprete, nm: &[u8]) -> Option<Arc<FuentePdf>> {
    let fs = it.doc.get(&it.est.recursos, b"Font");
    let o = fs.dic().and_then(|d| d.get(nm)).cloned()?;
    cargar_fuente_obj(it, &o)
}

pub fn cargar_fuente_obj(it: &mut Interprete, o: &Objeto) -> Option<Arc<FuentePdf>> {
    let r = it.doc.resolver(o);
    let d = r.dic()?.clone();
    let clave = d.ptr_id();
    if let Some(f) = it.caches.fuentes.lock().unwrap().get(&clave) {
        return Some(f.clone());
    }
    let f = Arc::new(construir(it, &d));
    it.caches.fuentes.lock().unwrap().insert(clave, f.clone());
    Some(f)
}

fn programa_embebido(it: &Interprete, fd: &Dic) -> Option<Fuente> {
    for k in [&b"FontFile2"[..], b"FontFile3", b"FontFile"] {
        if let Some(s) = it.doc.get(fd, k).stream() {
            let datos = it.doc.decodificar(s).datos;
            let sub = it.doc.get(&s.dic, b"Subtype");
            let f = match (k, sub.nombre()) {
                (b"FontFile2", _) => Fuente::truetype(datos.clone()),
                (b"FontFile3", Some(b"OpenType")) => Fuente::detectar(datos.clone()),
                (b"FontFile3", _) => Fuente::cff(datos.clone()),
                _ => Fuente::type1(datos.clone()),
            };
            match f {
                Ok(f) => return Some(f),
                Err(_) => {
                    if let Ok(f) = Fuente::detectar(datos) {
                        return Some(f);
                    }
                }
            }
        }
    }
    None
}

fn construir(it: &Interprete, d: &Dic) -> FuentePdf {
    let doc = it.doc;
    let sub = doc.get(d, b"Subtype");
    let base = doc.get(d, b"BaseFont").nombre().map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
    // Quitar el prefijo de subconjunto ABCDEF+
    let base_limpia = match base.find('+') {
        Some(6) => base[7..].to_string(),
        _ => base.clone(),
    };
    if sub.es_nombre(b"Type0") {
        let desc = doc.get(d, b"DescendantFonts").lista().and_then(|l| l.first().cloned()).map(|o| doc.resolver(&o)).and_then(|o| o.dic().cloned()).unwrap_or_default();
        let fd = doc.get(&desc, b"FontDescriptor").dic().cloned().unwrap_or_default();
        let programa = programa_embebido(it, &fd).or_else(|| Some(Fuente::estandar(&base_limpia)));
        let enc = doc.get(d, b"Encoding");
        let (cmap, vertical) = match &enc {
            Objeto::Nombre(n) => {
                let v = n.bytes().ends_with(b"-V");
                if n.bytes().starts_with(b"Identity") {
                    (CMap { identidad: true, ..Default::default() }, v)
                } else {
                    // CMaps predefinidos no incluidos: 2 bytes identidad como aproximación.
                    (CMap { identidad: true, ..Default::default() }, v)
                }
            }
            Objeto::Stream(s) => (leer_cmap(&doc.decodificar(s).datos), false),
            _ => (CMap { identidad: true, ..Default::default() }, false),
        };
        let cid_gid = match doc.get(&desc, b"CIDToGIDMap") {
            Objeto::Stream(s) => {
                let b = doc.decodificar(&s).datos;
                Some(b.chunks(2).map(|c| ((c[0] as u16) << 8) | *c.get(1).unwrap_or(&0) as u16).collect())
            }
            _ => None,
        };
        let dw = doc.get(&desc, b"DW").num().unwrap_or(1000.0);
        let mut anchos = Vec::new();
        if let Some(w) = doc.get(&desc, b"W").lista() {
            let w: Vec<Objeto> = w.iter().map(|o| doc.resolver(o)).collect();
            let mut i = 0;
            while i < w.len() {
                let c0 = w[i].entero().unwrap_or(0) as u32;
                match w.get(i + 1) {
                    Some(Objeto::Lista(l)) => {
                        for (k, v) in l.iter().enumerate() {
                            let v = doc.resolver(v).num().unwrap_or(dw);
                            anchos.push((c0 + k as u32, c0 + k as u32, v));
                        }
                        i += 2;
                    }
                    Some(o) => {
                        let c1 = o.entero().unwrap_or(0) as u32;
                        let v = w.get(i + 2).and_then(|x| x.num()).unwrap_or(dw);
                        anchos.push((c0, c1, v));
                        i += 3;
                    }
                    None => break,
                }
            }
        }
        anchos.sort_by_key(|a| a.0);
        let matriz = programa.as_ref().map(|p| Matriz::de(&p.matriz())).unwrap_or(Matriz::escala(0.001, 0.001));
        return FuentePdf { tipo: Tipo::Cid { cmap, cid_gid, dw, anchos, vertical }, programa, matriz, contornos: Mutex::new(HashMap::new()), por_codigo: None };
    }

    // Codificación (nombres por código)
    let mut nombres: [Option<String>; 256] = std::array::from_fn(|_| None);
    let enc = doc.get(d, b"Encoding");
    let (base_enc, difs) = match &enc {
        Objeto::Nombre(n) => (codificaciones::por_nombre(&String::from_utf8_lossy(n.bytes())), None),
        Objeto::Dic(e) => (doc.get(e, b"BaseEncoding").nombre().and_then(|n| codificaciones::por_nombre(&String::from_utf8_lossy(n))), doc.get(e, b"Differences").lista().map(|l| l.to_vec())),
        _ => (None, None),
    };
    let fd = doc.get(d, b"FontDescriptor").dic().cloned().unwrap_or_default();
    let flags = doc.get(&fd, b"Flags").entero().unwrap_or(0);
    let simbolica = flags & 4 != 0 && flags & 32 == 0;

    if sub.es_nombre(b"Type3") {
        let encoding = base_enc.unwrap_or(codificaciones::ESTANDAR);
        for c in 0..256 {
            nombres[c] = encoding[c].map(|s| s.to_string());
        }
        aplicar_diferencias(doc, &mut nombres, difs.as_deref());
        let matriz = Matriz::de(&crate::color::nums(doc, &doc.get(d, b"FontMatrix")));
        let anchos = anchos_pdf(doc, d, |_| 0.0);
        let procs = doc.get(d, b"CharProcs").dic().cloned().unwrap_or_default();
        let recursos = doc.get(d, b"Resources").dic().cloned();
        return FuentePdf {
            tipo: Tipo::Tipo3 { procs, recursos, nombres: Box::new(nombres), anchos },
            programa: None,
            matriz,
            contornos: Mutex::new(HashMap::new()),
            por_codigo: None,
        };
    }

    let embebida = programa_embebido(it, &fd);
    let es_embebida = embebida.is_some();
    let programa = embebida.unwrap_or_else(|| Fuente::estandar(&base_limpia));
    // Codificación base: la indicada, o la estándar para fuentes de texto no embebidas.
    let usar_interna = base_enc.is_none() && (es_embebida || simbolica || metricas::nombre_estandar(&base_limpia).map_or(false, |n| n == "Symbol" || n == "ZapfDingbats"));
    if !usar_interna {
        let encoding = base_enc.unwrap_or(codificaciones::ESTANDAR);
        for c in 0..256 {
            nombres[c] = encoding[c].map(|s| s.to_string());
        }
    }
    aplicar_diferencias(doc, &mut nombres, difs.as_deref());
    let mut glifos: Box<[Option<u32>; 256]> = Box::new([None; 256]);
    for c in 0..256 {
        glifos[c] = match &nombres[c] {
            Some(n) => programa.glifo_por_nombre(n).or_else(|| codificaciones::nombre_a_unicode(n).and_then(|u| programa.glifo_por_unicode(u))).or_else(|| programa.glifo_por_codigo(c as u32)),
            None => programa.glifo_por_codigo(c as u32),
        };
    }
    let matriz = Matriz::de(&programa.matriz());
    // Anchos: /Widths; si no, métricas estándar; si no, el programa.
    let nombres_ref: [Option<&str>; 256] = std::array::from_fn(|i| nombres[i].as_deref());
    let estandar = metricas::anchos_codificacion(&base_limpia, &nombres_ref);
    let esc = matriz.a * 1000.0;
    let anchos = anchos_pdf(doc, d, |c| {
        if let Some(e) = &estandar {
            if let Some(w) = e[c as usize] {
                return w as f64;
            }
        }
        glifos[c as usize].map(|g| programa.avance(g) as f64 * esc).unwrap_or(0.0)
    });
    FuentePdf { tipo: Tipo::Simple { glifos, anchos, ajustar: !es_embebida },
        por_codigo: Some(Box::new(std::array::from_fn(|_| std::sync::OnceLock::new()))),
        programa: Some(programa), matriz, contornos: Mutex::new(HashMap::new()) }
}

fn aplicar_diferencias(doc: &crate::documento::Documento, nombres: &mut [Option<String>; 256], difs: Option<&[Objeto]>) {
    if let Some(l) = difs {
        let mut c = 0usize;
        for o in l {
            match doc.resolver(o) {
                Objeto::Entero(i) => c = i.max(0) as usize,
                Objeto::Real(r) => c = r.max(0.0) as usize,
                Objeto::Nombre(n) => {
                    if c < 256 {
                        nombres[c] = Some(String::from_utf8_lossy(n.bytes()).into_owned());
                    }
                    c += 1;
                }
                _ => {}
            }
        }
    }
}

fn anchos_pdf(doc: &crate::documento::Documento, d: &Dic, defecto: impl Fn(u32) -> f64) -> Box<[f64; 256]> {
    let primero = doc.get(d, b"FirstChar").entero().unwrap_or(0).max(0) as usize;
    let w = crate::color::nums(doc, &doc.get(d, b"Widths"));
    let falta = doc.get(d, b"FontDescriptor").dic().map(|fd| doc.get(fd, b"MissingWidth").num().unwrap_or(0.0));
    let mut a = Box::new([0.0; 256]);
    for c in 0..256 {
        a[c] = if c >= primero && c - primero < w.len() {
            w[c - primero]
        } else if !w.is_empty() && falta.map_or(false, |m| m > 0.0) {
            falta.unwrap()
        } else {
            defecto(c as u32)
        };
    }
    a
}

impl FuentePdf {
    fn glifo(&self, gid: u32) -> Arc<Glifo> {
        if let Some(g) = self.contornos.lock().unwrap().get(&gid) {
            return g.clone();
        }
        let cmds = self.programa.as_ref().map(|p| p.contorno(gid)).unwrap_or_default();
        // Área (fórmula del lazo, con las curvas aproximadas por su polígono de control aplanado).
        let mut area = 0.0f64;
        let (mut x0, mut y0, mut sx, mut sy) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut caja = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for c in &cmds {
            let pts: &[(f32, f32)] = &match *c {
                Comando::Mover(x, y) => {
                    area += x0 * sy - sx * y0;
                    sx = x as f64;
                    sy = y as f64;
                    x0 = sx;
                    y0 = sy;
                    [(x, y)].to_vec()
                }
                Comando::Linea(x, y) => {
                    area += x0 * y as f64 - x as f64 * y0;
                    x0 = x as f64;
                    y0 = y as f64;
                    [(x, y)].to_vec()
                }
                Comando::Cuadratica(cx, cy, x, y) => {
                    for k in 1..=8 {
                        let t = k as f64 / 8.0;
                        let mt = 1.0 - t;
                        let px = mt * mt * x0 + 2.0 * mt * t * cx as f64 + t * t * x as f64;
                        let py = mt * mt * y0 + 2.0 * mt * t * cy as f64 + t * t * y as f64;
                        lado_q(&mut area, &mut x0, &mut y0, px, py);
                    }
                    [(cx, cy), (x, y)].to_vec()
                }
                Comando::Cubica(c1x, c1y, c2x, c2y, x, y) => {
                    let (bx0, by0) = (x0, y0);
                    for k in 1..=8 {
                        let t = k as f64 / 8.0;
                        let mt = 1.0 - t;
                        let (a, b, cc, d) = (mt * mt * mt, 3.0 * mt * mt * t, 3.0 * mt * t * t, t * t * t);
                        let px = a * bx0 + b * c1x as f64 + cc * c2x as f64 + d * x as f64;
                        let py = a * by0 + b * c1y as f64 + cc * c2y as f64 + d * y as f64;
                        lado_q(&mut area, &mut x0, &mut y0, px, py);
                    }
                    [(c1x, c1y), (c2x, c2y), (x, y)].to_vec()
                }
                Comando::Cerrar => {
                    area += x0 * sy - sx * y0;
                    x0 = sx;
                    y0 = sy;
                    Vec::new()
                }
            };
            for &(x, y) in pts {
                caja[0] = caja[0].min(x);
                caja[1] = caja[1].min(y);
                caja[2] = caja[2].max(x);
                caja[3] = caja[3].max(y);
            }
        }
        let g = Arc::new(Glifo { cmds, tinta: (area * 0.5).abs(), caja });
        self.contornos.lock().unwrap().insert(gid, g.clone());
        g
    }
}

fn lado_q(area: &mut f64, x0: &mut f64, y0: &mut f64, px: f64, py: f64) {
    *area += *x0 * py - px * *y0;
    *x0 = px;
    *y0 = py;
}

/// Un glifo a mostrar: gid (o código Type 3), ancho en unidades de texto/1000 y si es espacio.
struct Paso {
    gid: Option<u32>,
    codigo: u32,
    ancho: f64,
    espacio: bool,
    escala_x: f64,
}

fn pasos(f: &FuentePdf, s: &[u8]) -> Vec<Paso> {
    let mut v = Vec::with_capacity(s.len());
    match &f.tipo {
        Tipo::Simple { glifos, anchos, ajustar } => {
            for c in s.iter().map(|&c| c as u32) {
                let gid = glifos[c as usize];
                let w = anchos[c as usize];
                let mut escala_x = 1.0;
                if *ajustar {
                    if let (Some(g), Some(p)) = (gid, &f.programa) {
                        let real = p.avance(g) as f64 * f.matriz.a * 1000.0;
                        if real > 0.0 && w > 0.0 && (real - w).abs() > 0.5 {
                            escala_x = w / real;
                        }
                    }
                }
                v.push(Paso { gid, codigo: c, ancho: w, espacio: c == 32, escala_x });
            }
        }
        Tipo::Cid { cmap, cid_gid, dw, anchos, .. } => {
            let mut i = 0;
            while i < s.len() {
                let (c, n) = cmap.siguiente(&s[i..]);
                i += n;
                let cid = cmap.cid(c);
                let gid = match cid_gid {
                    Some(m) => m.get(cid as usize).map(|&g| g as u32),
                    None => f.programa.as_ref().and_then(|p| p.glifo_por_cid(cid)),
                };
                let w = match anchos.binary_search_by(|a| if cid < a.0 { std::cmp::Ordering::Greater } else if cid > a.1 { std::cmp::Ordering::Less } else { std::cmp::Ordering::Equal }) {
                    Ok(k) => anchos[k].2,
                    Err(_) => *dw,
                };
                v.push(Paso { gid, codigo: c, ancho: w, espacio: n == 1 && c == 32, escala_x: 1.0 });
            }
        }
        Tipo::Tipo3 { anchos, .. } => {
            for c in texto_a_codigos(s) {
                // El ancho de Type 3 está en espacio de glifo: se pasa a milésimas de texto.
                let w = anchos[c as usize] * f.matriz.a * 1000.0;
                v.push(Paso { gid: None, codigo: c, ancho: w, espacio: c == 32, escala_x: 1.0 });
            }
        }
    }
    v
}

pub fn mostrar(it: &mut Interprete, trozos: &[Trozo]) {
    let ts = it.est.texto.clone();
    let f = match &ts.fuente {
        Some(f) => f.clone(),
        None => return,
    };
    let modo = ts.modo;
    let rellena = matches!(modo, 0 | 2 | 4 | 6);
    let traza = matches!(modo, 1 | 2 | 5 | 6);
    let recorta = modo >= 4;
    // Matriz glifo → dispositivo (sin la traslación de cada glifo).
    let params = Matriz::new(ts.tam * ts.tz, 0.0, 0.0, ts.tam, 0.0, ts.ts);
    let mut ap = Aplanador::new(it.lienzo);
    let mut tinta_total = 0.0f64;
    let mut hay = false;
    let mut diminuto: Option<[f64; 4]> = None; // caja del texto diminuto en dispositivo
    let es_t3 = matches!(f.tipo, Tipo::Tipo3 { .. });
    for t in trozos {
        match t {
            Trozo::Ajuste(a) => {
                let tx = -a / 1000.0 * ts.tam * ts.tz;
                it.tm = Matriz::traslacion(tx, 0.0).por(&it.tm);
            }
            Trozo::Texto(s) => {
                for p in pasos(&f, s) {
                    let trm = params.por(&it.tm).por(&it.est.ctm);
                    if es_t3 {
                        dibujar_t3(it, &f, p.codigo, &trm);
                    } else if let Some(gid) = p.gid {
                        if modo != 3 || recorta {
                            let temporal;
                            let g = if let Some(por_codigo) = &f.por_codigo {
                                por_codigo[p.codigo as usize].get_or_init(|| f.glifo(gid))
                            } else {
                                temporal = f.glifo(gid);
                                &temporal
                            };
                            let gm = Matriz::escala(p.escala_x, 1.0).por(&f.matriz).por(&trm);
                            // Tamaño del cuerpo en dispositivo.
                            let cuerpo = trm.escala_max();
                            if cuerpo < 1.5 && !recorta && !traza {
                                // Diminuto: caja de la cadena y tinta acumulada.
                                if g.caja[0].is_finite() {
                                    let c = gm.caja([g.caja[0] as f64, g.caja[1] as f64, g.caja[2] as f64, g.caja[3] as f64]);
                                    let d = diminuto.get_or_insert([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY]);
                                    d[0] = d[0].min(c[0]);
                                    d[1] = d[1].min(c[1]);
                                    d[2] = d[2].max(c[2]);
                                    d[3] = d[3].max(c[3]);
                                    tinta_total += g.tinta * gm.det().abs();
                                }
                            } else {
                                glifo_a_forma(&mut ap, &g.cmds, &gm);
                                hay = true;
                            }
                        }
                    }
                    let esp = if p.espacio { ts.tw } else { 0.0 };
                    let tx = ((p.ancho / 1000.0) * ts.tam + ts.tc + esp) * ts.tz;
                    it.tm = Matriz::traslacion(tx, 0.0).por(&it.tm);
                }
            }
        }
    }
    if hay {
        let forma = ap.terminar();
        if recorta {
            let rt = it.recorte_texto.get_or_insert_with(crate::raster::Forma::default);
            rt.segs.extend_from_slice(&forma.segs);
        }
        if !forma.vacia() {
            let forma = Arc::new(forma);
            if rellena {
                let pint = it.est.rell.clone();
                it.pintar_forma(forma.clone(), Cobertura::Area(Regla::NoNula), &pint, false);
            }
            if traza {
                // Trazo del contorno del glifo: aproximado con el relleno en el color de trazo.
                let pint = it.est.traz.clone();
                it.pintar_forma(forma, Cobertura::Area(Regla::NoNula), &pint, true);
            }
        }
    }
    if let Some(c) = diminuto {
        let area = ((c[2] - c[0]) * (c[3] - c[1])).max(1e-300);
        let densidad = (tinta_total / area).clamp(0.0, 1.0) as f32;
        if densidad > 0.0 {
            let mut ap = Aplanador::new(it.lienzo);
            ap.mover(c[0], c[1]);
            ap.linea(c[2], c[1]);
            ap.linea(c[2], c[3]);
            ap.linea(c[0], c[3]);
            ap.cerrar();
            let forma = ap.terminar();
            if !forma.vacia() {
                let pint = it.est.rell.clone();
                let ca = it.est.ca;
                it.est.ca = ca * densidad;
                it.pintar_forma(Arc::new(forma), Cobertura::Area(Regla::NoNula), &pint, false);
                it.est.ca = ca;
            }
        }
    }
}

fn glifo_a_forma(ap: &mut Aplanador, cmds: &[Comando], m: &Matriz) {
    let t = |x: f32, y: f32| m.aplicar(x as f64, y as f64);
    let mut cur = (0.0f64, 0.0f64);
    for c in cmds {
        match *c {
            Comando::Mover(x, y) => {
                let (a, b) = t(x, y);
                ap.mover(a, b);
                cur = (a, b);
            }
            Comando::Linea(x, y) => {
                let (a, b) = t(x, y);
                ap.linea(a, b);
                cur = (a, b);
            }
            Comando::Cuadratica(cx, cy, x, y) => {
                let (qx, qy) = t(cx, cy);
                let (ex, ey) = t(x, y);
                // Cuadrática → cúbica
                let c1 = (cur.0 + 2.0 / 3.0 * (qx - cur.0), cur.1 + 2.0 / 3.0 * (qy - cur.1));
                let c2 = (ex + 2.0 / 3.0 * (qx - ex), ey + 2.0 / 3.0 * (qy - ey));
                ap.curva(c1.0, c1.1, c2.0, c2.1, ex, ey);
                cur = (ex, ey);
            }
            Comando::Cubica(ax, ay, bx, by, x, y) => {
                let (a1, b1) = t(ax, ay);
                let (a2, b2) = t(bx, by);
                let (a3, b3) = t(x, y);
                ap.curva(a1, b1, a2, b2, a3, b3);
                cur = (a3, b3);
            }
            Comando::Cerrar => ap.cerrar(),
        }
    }
}

fn dibujar_t3(it: &mut Interprete, f: &FuentePdf, codigo: u32, trm: &Matriz) {
    if let Tipo::Tipo3 { procs, recursos, nombres, .. } = &f.tipo {
        let nombre = match nombres.get(codigo as usize).and_then(|n| n.clone()) {
            Some(n) => n,
            None => return,
        };
        let s = match it.doc.get(procs, nombre.as_bytes()).stream() {
            Some(s) => s.clone(),
            None => return,
        };
        if it.prof > 32 {
            return;
        }
        let datos = it.doc.decodificar(&s).datos;
        // q; CTM = FontMatrix × Trm (Trm ya incluye la CTM); recursos de la fuente.
        let guarda = it.est.clone();
        let (tm, tlm, en) = (it.tm, it.tlm, it.en_texto);
        it.est.ctm = f.matriz.por(trm);
        if let Some(r) = recursos {
            it.est.recursos = r.clone();
        }
        it.prof += 1;
        let recortes = it.est.recortes;
        it.est.recortes = 0;
        it.con_camino_limpio(|it| it.ejecutar(&datos));
        for _ in 0..it.est.recortes {
            it.lista.ordenes.push(Orden::FinRecorte);
        }
        it.prof -= 1;
        it.est = guarda;
        it.est.recortes = recortes;
        it.tm = tm;
        it.tlm = tlm;
        it.en_texto = en;
    }
}

/// Fin de un bloque de texto: aplica el recorte por texto acumulado.
pub fn fin_texto(it: &mut Interprete) {
    if let Some(mut forma) = it.recorte_texto.take() {
        forma.recalcular_caja();
        it.recortar(forma, Regla::NoNula);
    }
}
