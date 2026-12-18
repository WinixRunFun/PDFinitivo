//! Documento: xref (tabla clásica, stream o reconstruida), object streams y caché de objetos.
//!
//! Todo es perezoso. La xref no se convierte en una lista de entradas: se consulta en su sitio
//! (20 bytes por entrada en la tabla, W bytes en el stream ya inflado). Abrir un PDF con millones
//! de objetos cuesta lo que inflar su xref stream.

use crate::filtros::{self, Decodificado};
use crate::lexico::{self, Lexico, Token};
use crate::mapa::Mapa;
use crate::objetos::*;
use std::cell::RefCell;
use std::path::Path;
use std::sync::{Arc, OnceLock};

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    NoEsPdf,
    Xref(&'static str),
    Cifrado,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "E/S: {e}"),
            Error::NoEsPdf => write!(f, "no es un PDF"),
            Error::Xref(m) => write!(f, "xref: {m}"),
            Error::Cifrado => write!(f, "documento cifrado no soportado"),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Entrada {
    Libre,
    Directa(u64),
    EnStream(u32, u32),
}

enum TipoSec {
    Tabla { off: usize, paso: usize },
    Stream { datos: Arc<Vec<u8>>, ini: usize, w: [usize; 3] },
    Lista(Vec<Entrada>),
}

struct Seccion {
    primero: u32,
    cuenta: u32,
    tipo: TipoSec,
}

/// Tabla perezosa troceada: no reserva nada hasta que se toca un trozo.
pub struct Tabla<T> {
    trozos: Vec<OnceLock<Box<[OnceLock<T>]>>>,
}

const TROZO: usize = 4096;

impl<T> Tabla<T> {
    pub fn new(n: usize) -> Self {
        let k = n / TROZO + 1;
        let mut trozos = Vec::with_capacity(k);
        trozos.resize_with(k, OnceLock::new);
        Tabla { trozos }
    }
    #[inline]
    pub fn celda(&self, i: usize) -> Option<&OnceLock<T>> {
        let t = self.trozos.get(i / TROZO)?;
        let t = t.get_or_init(|| {
            let mut v = Vec::with_capacity(TROZO);
            v.resize_with(TROZO, OnceLock::new);
            v.into_boxed_slice()
        });
        Some(&t[i % TROZO])
    }
}

pub struct ObjStm {
    datos: Vec<u8>,
    /// (número de objeto, desplazamiento absoluto en `datos`)
    offs: Vec<(u32, usize)>,
}

pub struct Documento {
    pub datos: Mapa,
    pub(crate) indice_paginas: std::sync::OnceLock<crate::paginas::Indice>,
    secciones: Vec<Seccion>,
    tam: usize,
    cache: Tabla<Objeto>,
    objstms: Tabla<Option<Arc<ObjStm>>>,
    pub trailer: Dic,
    pub reparado: bool,
}

thread_local! {
    static CARGANDO: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

impl Documento {
    pub fn abrir(ruta: &Path) -> Result<Documento, Error> {
        let m = Mapa::abrir(ruta).map_err(Error::Io)?;
        Documento::desde_mapa(m)
    }

    pub fn desde_bytes(v: Vec<u8>) -> Result<Documento, Error> {
        Documento::desde_mapa(Mapa::desde_vec(v))
    }

    pub fn desde_mapa(datos: Mapa) -> Result<Documento, Error> {
        let d: &[u8] = &datos;
        if lexico::buscar(&d[..d.len().min(1024)], b"%PDF", 0).is_none() && lexico::buscar(&d[..d.len().min(1 << 20)], b"obj", 0).is_none() {
            return Err(Error::NoEsPdf);
        }
        let mut doc = Documento {
            indice_paginas: std::sync::OnceLock::new(),
            secciones: Vec::new(),
            tam: 0,
            cache: Tabla::new(1),
            objstms: Tabla::new(1),
            trailer: Dic::default(),
            reparado: false,
            datos,
        };
        let ok = doc.cargar_xref().is_ok() && doc.raiz_valida();
        if !ok {
            doc.reconstruir()?;
        }
        doc.cache = Tabla::new(doc.tam + 1);
        doc.objstms = Tabla::new(doc.tam + 1);
        if doc.trailer.contiene(b"Encrypt") {
            return Err(Error::Cifrado);
        }
        Ok(doc)
    }

    fn raiz_valida(&mut self) -> bool {
        // Comprobación barata: la raíz tiene entrada.
        match self.trailer.get(b"Root").and_then(|o| o.referencia()) {
            Some(r) => self.entrada(r.num) != Entrada::Libre,
            None => false,
        }
    }

    fn cargar_xref(&mut self) -> Result<(), Error> {
        let d: &[u8] = &self.datos;
        let cola = d.len().saturating_sub(4096);
        let p = lexico::buscar_atras(d, b"startxref", d.len()).filter(|&p| p >= cola.saturating_sub(1 << 20)).ok_or(Error::Xref("sin startxref"))?;
        let mut l = Lexico::new(d, p + 9);
        let mut off = match l.siguiente() {
            Token::Entero(o) if o >= 0 => o as usize,
            _ => return Err(Error::Xref("startxref ilegible")),
        };
        let total = d.len();
        let mut vistos = Vec::new();
        let mut primero = true;
        while off < total && !vistos.contains(&off) && vistos.len() < 1000 {
            vistos.push(off);
            let (trailer, extra) = self.leer_seccion(off)?;
            if primero {
                self.trailer = trailer.clone();
                primero = false;
            } else {
                // Claves que falten en el trailer más nuevo.
                let mut v: Vec<(Nombre, Objeto)> = self.trailer.iter().cloned().collect();
                for (k, o) in trailer.iter() {
                    if !v.iter().any(|(n, _)| n == k) {
                        v.push((k.clone(), o.clone()));
                    }
                }
                self.trailer = Dic::nuevo(v);
            }
            if let Some(x) = extra {
                if !vistos.contains(&x) {
                    vistos.push(x);
                    let _ = self.leer_seccion(x);
                }
            }
            match trailer.get(b"Prev").and_then(|o| o.entero()) {
                Some(pv) if pv >= 0 => off = pv as usize,
                _ => break,
            }
        }
        self.tam = self.tam.max(self.trailer.get(b"Size").and_then(|o| o.entero()).unwrap_or(0).max(0) as usize);
        for s in &self.secciones {
            self.tam = self.tam.max((s.primero + s.cuenta) as usize);
        }
        if self.secciones.is_empty() {
            return Err(Error::Xref("vacía"));
        }
        Ok(())
    }

    /// Lee una sección de xref en `off`. Devuelve su trailer y, si es híbrida, el /XRefStm.
    fn leer_seccion(&mut self, mut off: usize) -> Result<(Dic, Option<usize>), Error> {
        let datos: &[u8] = &self.datos;
        // Algunos ficheros apuntan unos bytes antes o después: se tolera un poco.
        let mut l = Lexico::new(datos, off);
        l.saltar_blancos();
        off = l.p;
        if datos[off..].starts_with(b"xref") {
            let mut l = Lexico::new(datos, off + 4);
            let mut nuevas = Vec::new();
            loop {
                l.saltar_blancos();
                let guarda = l.p;
                let (a, b) = match (l.siguiente(), l.siguiente()) {
                    (Token::Entero(a), Token::Entero(b)) if a >= 0 && b >= 0 => (a as u32, b as u32),
                    _ => {
                        l.p = guarda;
                        break;
                    }
                };
                l.saltar_blancos();
                let ini = l.p;
                // Paso de cada entrada: normalmente 20; se mide con la primera.
                let mut paso = 20;
                if b > 0 {
                    let mut q = ini;
                    while q < datos.len() && !matches!(datos[q], b'n' | b'f') && q < ini + 40 {
                        q += 1;
                    }
                    q += 1;
                    while q < datos.len() && matches!(datos[q], b' ' | b'\r' | b'\n') {
                        q += 1;
                    }
                    paso = q - ini;
                    if !(18..=22).contains(&paso) {
                        paso = 20;
                    }
                }
                nuevas.push(Seccion { primero: a, cuenta: b, tipo: TipoSec::Tabla { off: ini, paso } });
                l.p = ini + paso * b as usize;
            }
            let t = l.siguiente();
            if t != Token::Palabra(b"trailer") {
                return Err(Error::Xref("sin trailer"));
            }
            let tr = match l.objeto() {
                Some(Objeto::Dic(d)) => d,
                _ => return Err(Error::Xref("trailer ilegible")),
            };
            self.secciones.extend(nuevas);
            let extra = tr.get(b"XRefStm").and_then(|o| o.entero()).map(|x| x as usize);
            return Ok((tr, extra));
        }
        // xref stream
        let (o, _) = self.objeto_en(off, None).ok_or(Error::Xref("objeto xref ilegible"))?;
        let s = o.stream().ok_or(Error::Xref("xref no es stream"))?.clone();
        if !s.dic.es_tipo(b"XRef") {
            return Err(Error::Xref("no es /XRef"));
        }
        let w: Vec<usize> = s.dic.get(b"W").and_then(|o| o.lista()).map(|l| l.iter().map(|x| x.entero().unwrap_or(0).clamp(0, 8) as usize).collect()).unwrap_or_default();
        if w.len() < 3 {
            return Err(Error::Xref("W"));
        }
        let w = [w[0], w[1], w[2]];
        let tamano = s.dic.get(b"Size").and_then(|o| o.entero()).unwrap_or(0).max(0) as u32;
        let indice: Vec<u32> = s
            .dic
            .get(b"Index")
            .and_then(|o| o.lista())
            .map(|l| l.iter().map(|x| x.entero().unwrap_or(0).max(0) as u32).collect())
            .unwrap_or_else(|| vec![0, tamano]);
        let dec = self.decodificar_sin_resolver(&s);
        let datos = Arc::new(dec.datos);
        let ancho = w[0] + w[1] + w[2];
        let mut pos = 0;
        for par in indice.chunks(2) {
            if par.len() < 2 || ancho == 0 {
                break;
            }
            let cuenta = par[1].min(((datos.len().saturating_sub(pos)) / ancho) as u32);
            self.secciones.push(Seccion { primero: par[0], cuenta, tipo: TipoSec::Stream { datos: datos.clone(), ini: pos, w } });
            pos += cuenta as usize * ancho;
        }
        Ok((s.dic.clone(), None))
    }

    /// Decodifica un stream cuyo diccionario no necesita resolver referencias (xref streams).
    fn decodificar_sin_resolver(&self, s: &Stream) -> Decodificado {
        let filtros = self.lista_filtros(&s.dic, false);
        filtros::decodificar(self.crudo(s), &filtros)
    }

    pub fn crudo<'a>(&'a self, s: &'a Stream) -> &'a [u8] {
        match &s.datos {
            Datos::Fichero { ini, len } => {
                let d: &[u8] = &self.datos;
                let a = (*ini).min(d.len());
                &d[a..(a + len).min(d.len())]
            }
            Datos::Propios(v) => v,
        }
    }

    fn lista_filtros(&self, dic: &Dic, resolver: bool) -> Vec<(Nombre, Option<Dic>)> {
        let r = |o: &Objeto| if resolver { self.resolver(o) } else { o.clone() };
        let f = match dic.get(b"Filter").or_else(|| dic.get(b"F")) {
            Some(f) => r(f),
            None => return Vec::new(),
        };
        let p = dic.get(b"DecodeParms").or_else(|| dic.get(b"DP")).map(|o| r(o));
        let parm = |i: usize| -> Option<Dic> {
            match &p {
                Some(Objeto::Lista(l)) => l.get(i).map(|o| r(o)).and_then(|o| o.dic().cloned()),
                Some(o) if i == 0 => o.dic().cloned(),
                _ => None,
            }
        };
        match f {
            Objeto::Nombre(n) => vec![(n, parm(0))],
            Objeto::Lista(l) => l.iter().enumerate().filter_map(|(i, o)| r(o).nombre().map(|n| (Nombre::nuevo(n), parm(i)))).collect(),
            _ => Vec::new(),
        }
    }

    /// Decodifica un stream con todos sus filtros (salvo los de imagen, que quedan pendientes).
    pub fn decodificar(&self, s: &Stream) -> Decodificado {
        let filtros = self.lista_filtros(&s.dic, true);
        filtros::decodificar(self.crudo(s), &filtros)
    }

    /// Filtros del stream ya resueltos (para quien decodifica por su cuenta, como las imágenes enormes).
    pub fn filtros(&self, s: &Stream) -> Vec<(Nombre, Option<Dic>)> {
        self.lista_filtros(&s.dic, true)
    }

    pub fn num_objetos(&self) -> usize {
        self.tam
    }

    pub fn entrada(&self, num: u32) -> Entrada {
        for s in &self.secciones {
            if num < s.primero || num >= s.primero + s.cuenta {
                continue;
            }
            let i = (num - s.primero) as usize;
            let d: &[u8] = &self.datos;
            return match &s.tipo {
                TipoSec::Tabla { off, paso } => {
                    let p = off + i * paso;
                    if p + 18 > d.len() {
                        return Entrada::Libre;
                    }
                    let e = &d[p..p + 18];
                    let mut o: u64 = 0;
                    for &c in &e[..10] {
                        if c.is_ascii_digit() {
                            o = o * 10 + (c - b'0') as u64;
                        }
                    }
                    if e[17] == b'n' {
                        if o == 0 {
                            Entrada::Libre
                        } else {
                            Entrada::Directa(o)
                        }
                    } else {
                        Entrada::Libre
                    }
                }
                TipoSec::Stream { datos, ini, w } => {
                    let ancho = w[0] + w[1] + w[2];
                    let p = ini + i * ancho;
                    let campo = |a: usize, n: usize| -> u64 {
                        let mut v = 0u64;
                        for k in 0..n {
                            v = (v << 8) | *datos.get(p + a + k).unwrap_or(&0) as u64;
                        }
                        v
                    };
                    let t = if w[0] == 0 { 1 } else { campo(0, w[0]) };
                    let f1 = campo(w[0], w[1]);
                    let f2 = campo(w[0] + w[1], w[2]);
                    match t {
                        1 => Entrada::Directa(f1),
                        2 => Entrada::EnStream(f1 as u32, f2 as u32),
                        _ => Entrada::Libre,
                    }
                }
                TipoSec::Lista(v) => v[i],
            };
        }
        Entrada::Libre
    }

    /// Objeto `num`, resuelto y cacheado. Nunca falla: lo ilegible es null.
    pub fn objeto(&self, num: u32) -> Objeto {
        let celda = match self.cache.celda(num as usize) {
            Some(c) => c,
            None => return self.cargar(num),
        };
        if let Some(o) = celda.get() {
            return o.clone();
        }
        // Ciclos (un /Length que apunta a sí mismo...): se corta.
        let ciclo = CARGANDO.with(|c| c.borrow().contains(&num));
        if ciclo {
            return Objeto::Nulo;
        }
        CARGANDO.with(|c| c.borrow_mut().push(num));
        let o = self.cargar(num);
        CARGANDO.with(|c| c.borrow_mut().pop());
        let _ = celda.set(o);
        celda.get().cloned().unwrap_or(Objeto::Nulo)
    }

    fn cargar(&self, num: u32) -> Objeto {
        match self.entrada(num) {
            Entrada::Libre => Objeto::Nulo,
            Entrada::Directa(off) => self.objeto_en(off as usize, Some(num)).map(|(o, _)| o).unwrap_or(Objeto::Nulo),
            Entrada::EnStream(stm, idx) => self.de_objstm(stm, idx, num),
        }
    }

    fn objstm(&self, stm: u32) -> Option<Arc<ObjStm>> {
        let celda = self.objstms.celda(stm as usize)?;
        celda
            .get_or_init(|| {
                let o = match self.entrada(stm) {
                    Entrada::Directa(off) => self.objeto_en(off as usize, Some(stm)).map(|(o, _)| o)?,
                    _ => return None,
                };
                let s = o.stream()?.clone();
                let n = s.dic.get(b"N").map(|o| self.resolver(o)).and_then(|o| o.entero()).unwrap_or(0).max(0) as usize;
                let first = s.dic.get(b"First").map(|o| self.resolver(o)).and_then(|o| o.entero()).unwrap_or(0).max(0) as usize;
                let datos = self.decodificar(&s).datos;
                let mut l = Lexico::new(&datos, 0);
                let mut offs = Vec::with_capacity(n);
                for _ in 0..n {
                    match (l.siguiente(), l.siguiente()) {
                        (Token::Entero(a), Token::Entero(b)) if a >= 0 && b >= 0 => offs.push((a as u32, first + b as usize)),
                        _ => break,
                    }
                }
                Some(Arc::new(ObjStm { datos, offs }))
            })
            .clone()
    }

    fn de_objstm(&self, stm: u32, idx: u32, num: u32) -> Objeto {
        let os = match self.objstm(stm) {
            Some(o) => o,
            None => return Objeto::Nulo,
        };
        let mut pos = os.offs.get(idx as usize).filter(|(n, _)| *n == num).map(|(_, p)| *p);
        if pos.is_none() {
            pos = os.offs.iter().find(|(n, _)| *n == num).map(|(_, p)| *p);
        }
        match pos {
            Some(p) if p <= os.datos.len() => Lexico::new(&os.datos, p).objeto().unwrap_or(Objeto::Nulo),
            _ => Objeto::Nulo,
        }
    }

    /// Infla y prepara en paralelo todos los object streams (para recorrer documentos enormes).
    pub fn precargar_objstms(&self, hilos: usize) {
        let mut stms: Vec<u32> = Vec::new();
        for s in &self.secciones {
            if let TipoSec::Stream { .. } = s.tipo {
                for n in s.primero..s.primero + s.cuenta {
                    if let Entrada::EnStream(stm, _) = self.entrada(n) {
                        if stms.last() != Some(&stm) {
                            stms.push(stm);
                        }
                    }
                }
            }
        }
        stms.sort_unstable();
        stms.dedup();
        crate::hilos::para_cada(stms.len(), hilos, |i| {
            let _ = self.objstm(stms[i]);
        });
    }

    /// Recorre en paralelo todos los objetos comprimidos: `f(número, bytes del objeto)`.
    /// Los bytes van desde el inicio del objeto hasta el siguiente (o el final del stream).
    pub fn mapear_comprimidos<T: Send, F: Fn(u32, &[u8]) -> Option<T> + Sync>(&self, hilos: usize, f: F) -> Vec<Vec<T>> {
        let mut stms: Vec<u32> = Vec::new();
        // Registrar una sola vez cada flujo al recorrer la xref. El mapa
        // ocupa un bit por número de objeto. Acotarlo para xref dispersas.
        let mut vistos = vec![0u64; (self.tam / 64 + 1).min(1 << 20)];
        for s in &self.secciones {
            if let TipoSec::Stream { .. } = s.tipo {
                for n in s.primero..s.primero + s.cuenta {
                    if let Entrada::EnStream(stm, _) = self.entrada(n) {
                        if let Some(palabra) = vistos.get_mut(stm as usize / 64) {
                            let bit = 1u64 << (stm % 64);
                            if *palabra & bit != 0 {
                                continue;
                            }
                            *palabra |= bit;
                        }
                        stms.push(stm);
                    }
                }
            }
        }
        stms.sort_unstable();
        stms.dedup();
        crate::hilos::mapear(stms.len(), hilos, |i| {
            let mut res = Vec::new();
            if let Some(os) = self.objstm(stms[i]) {
                let mut orden: Vec<(usize, u32)> = os.offs.iter().map(|&(n, p)| (p, n)).collect();
                orden.sort_unstable();
                for k in 0..orden.len() {
                    let (p, n) = orden[k];
                    let fin = if k + 1 < orden.len() { orden[k + 1].0 } else { os.datos.len() };
                    if p <= fin && fin <= os.datos.len() {
                        // Solo vale si la xref dice que este objeto vive aquí.
                        if let Entrada::EnStream(st, _) = self.entrada(n) {
                            if st == stms[i] {
                                if let Some(t) = f(n, &os.datos[p..fin]) {
                                    res.push(t);
                                }
                            }
                        }
                    }
                }
            }
            res
        })
    }

    /// Analiza un objeto a partir de sus bytes (de `para_cada_comprimido`).
    pub fn analizar(bytes: &[u8]) -> Objeto {
        Lexico::new(bytes, 0).objeto().unwrap_or(Objeto::Nulo)
    }

    /// Lee `N G obj <objeto> [stream...]` en `off`.
    fn objeto_en(&self, off: usize, num: Option<u32>) -> Option<(Objeto, usize)> {
        let d: &[u8] = &self.datos;
        if off >= d.len() {
            return None;
        }
        let mut l = Lexico::new(d, off);
        let (n, g) = match (l.siguiente(), l.siguiente(), l.siguiente()) {
            (Token::Entero(n), Token::Entero(g), Token::Palabra(b"obj")) => (n, g),
            _ => return None,
        };
        if let Some(esperado) = num {
            if n as u32 != esperado {
                return None;
            }
        }
        let o = l.objeto()?;
        if let Objeto::Dic(dic) = &o {
            let guarda = l.p;
            if let Token::Palabra(b"stream") = l.siguiente() {
                let mut ini = l.p;
                if d.get(ini) == Some(&b'\r') {
                    ini += 1;
                }
                if d.get(ini) == Some(&b'\n') {
                    ini += 1;
                }
                let len_decl = dic.get(b"Length").map(|o| self.resolver(o)).and_then(|o| o.entero());
                let len = match len_decl {
                    Some(n) if n >= 0 && ini + (n as usize) <= d.len() && fin_correcto(d, ini + n as usize) => n as usize,
                    _ => {
                        // /Length ausente o mal: se busca endstream.
                        match lexico::buscar(d, b"endstream", ini) {
                            Some(mut e) => {
                                if e > ini && d[e - 1] == b'\n' {
                                    e -= 1;
                                }
                                if e > ini && d[e - 1] == b'\r' {
                                    e -= 1;
                                }
                                e - ini
                            }
                            None => d.len() - ini,
                        }
                    }
                };
                let s = Stream {
                    dic: dic.clone(),
                    datos: Datos::Fichero { ini, len },
                    origen: Some(Ref { num: n as u32, gen: g as u16 }),
                };
                return Some((Objeto::Stream(Arc::new(s)), ini + len));
            }
            l.p = guarda;
        }
        Some((o, l.p))
    }

    /// Sigue referencias (con límite).
    pub fn resolver(&self, o: &Objeto) -> Objeto {
        let mut o = o.clone();
        for _ in 0..32 {
            match o {
                Objeto::Ref(r) => o = self.objeto(r.num),
                _ => return o,
            }
        }
        Objeto::Nulo
    }

    /// Valor de `k` en `d`, resuelto.
    pub fn get(&self, d: &Dic, k: &[u8]) -> Objeto {
        match d.get(k) {
            Some(o) => self.resolver(o),
            None => Objeto::Nulo,
        }
    }

    pub fn raiz(&self) -> Dic {
        self.get(&self.trailer, b"Root").dic().cloned().unwrap_or_default()
    }

    /// Reconstrucción a ciegas: busca todos los `N G obj` del fichero.
    fn reconstruir(&mut self) -> Result<(), Error> {
        self.reparado = true;
        self.secciones.clear();
        let d: &[u8] = &self.datos;
        let mut ent: Vec<Entrada> = Vec::new();
        let mut trailer: Option<Dic> = None;
        let mut objstms: Vec<u32> = Vec::new();
        let mut p = 0;
        while let Some(k) = lexico::buscar(d, b"obj", p) {
            p = k + 3;
            if d.get(k + 3).map_or(false, |&c| lexico::es_regular(c)) {
                continue;
            }
            // Retroceder: "N G obj"
            let mut q = k;
            while q > 0 && lexico::es_blanco(d[q - 1]) {
                q -= 1;
            }
            let fg = q;
            while q > 0 && d[q - 1].is_ascii_digit() {
                q -= 1;
            }
            if q == fg {
                continue;
            }
            while q > 0 && lexico::es_blanco(d[q - 1]) {
                q -= 1;
            }
            let fn_ = q;
            while q > 0 && d[q - 1].is_ascii_digit() {
                q -= 1;
            }
            if q == fn_ {
                continue;
            }
            let num: u32 = match std::str::from_utf8(&d[q..fn_]).ok().and_then(|s| s.parse().ok()) {
                Some(n) => n,
                None => continue,
            };
            if num as usize > 50_000_000 {
                continue;
            }
            if ent.len() <= num as usize {
                ent.resize(num as usize + 1, Entrada::Libre);
            }
            ent[num as usize] = Entrada::Directa(q as u64);
            // ¿Stream con /Type /XRef (trailer) o /ObjStm?
            let mut l = Lexico::new(d, p);
            if let Some(Objeto::Dic(dic)) = l.objeto() {
                if dic.es_tipo(b"XRef") && dic.contiene(b"Root") {
                    trailer = Some(dic.clone());
                }
                if dic.es_tipo(b"ObjStm") {
                    objstms.push(num);
                }
                if dic.es_tipo(b"Catalog") && trailer.is_none() {
                    trailer = Some(Dic::nuevo(vec![(Nombre::nuevo(b"Root"), Objeto::Ref(Ref { num, gen: 0 }))]));
                }
            }
        }
        // Trailers clásicos
        let mut p = 0;
        while let Some(k) = lexico::buscar(d, b"trailer", p) {
            p = k + 7;
            let mut l = Lexico::new(d, p);
            if let Some(Objeto::Dic(dic)) = l.objeto() {
                if dic.contiene(b"Root") {
                    trailer = Some(dic);
                }
            }
        }
        let n = ent.len() as u32;
        self.secciones.push(Seccion { primero: 0, cuenta: n, tipo: TipoSec::Lista(ent) });
        self.tam = n as usize;
        self.cache = Tabla::new(self.tam + 1);
        self.objstms = Tabla::new(self.tam + 1);
        // Objetos dentro de object streams
        let mut extra: Vec<Entrada> = Vec::new();
        for stm in objstms {
            if let Some(os) = self.objstm(stm) {
                for (i, (num, _)) in os.offs.iter().enumerate() {
                    let num = *num as usize;
                    if num > 50_000_000 {
                        continue;
                    }
                    if extra.len() <= num {
                        extra.resize(num + 1, Entrada::Libre);
                    }
                    extra[num] = Entrada::EnStream(stm, i as u32);
                }
            }
        }
        if !extra.is_empty() {
            // Lo directo manda sobre lo comprimido: la sección comprimida va detrás.
            let n2 = extra.len() as u32;
            self.secciones.push(Seccion { primero: 0, cuenta: n2, tipo: TipoSec::Lista(extra) });
            self.tam = self.tam.max(n2 as usize);
            self.cache = Tabla::new(self.tam + 1);
            self.objstms = Tabla::new(self.tam + 1);
        }
        self.trailer = trailer.ok_or(Error::Xref("sin catálogo"))?;
        Ok(())
    }
}

fn fin_correcto(d: &[u8], fin: usize) -> bool {
    let mut l = Lexico::new(d, fin);
    l.saltar_blancos();
    d[l.p..].starts_with(b"endstream") || l.p >= d.len()
}
