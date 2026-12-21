//! Intérprete de streams de contenido (ISO 32000-1 §8–9, §11): produce una `Lista`.

use crate::color::{self, Espacio};
use crate::composicion;
use crate::documento::Documento;
use crate::geom::{self, Matriz};
use crate::lexico::{self, Lexico, CLASE};
use crate::lista::*;
use crate::objetos::*;
use crate::raster::{Aplanador, Forma, Regla};
use crate::trazo::{self, Cap, EstiloTrazo, Polilinea, Trazador, Union};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

mod lotes;

pub enum Operando {
    N(f64),
    O(Objeto),
}

#[derive(Clone)]
pub struct Pintura {
    pub espacio: Espacio,
    pub comps: Vec<f64>,
    pub rgb: [f32; 3],
    /// Patrón (para el espacio Pattern): objeto ya resuelto.
    pub patron: Option<Objeto>,
}

impl Pintura {
    fn negro() -> Pintura {
        Pintura { espacio: Espacio::Gris, comps: vec![0.0], rgb: [0.0; 3], patron: None }
    }
}

#[derive(Clone)]
pub struct EstadoTexto {
    pub fuente: Option<Arc<crate::texto::FuentePdf>>,
    pub tam: f64,
    pub tc: f64,
    pub tw: f64,
    pub tz: f64,
    pub tl: f64,
    pub ts: f64,
    pub modo: i32,
}

#[derive(Clone)]
pub struct Estado {
    pub ctm: Matriz,
    pub recortes: u32,
    /// Caja (dispositivo) que contiene el recorte activo; vacía si no queda nada visible.
    pub caja_recorte: [f32; 4],
    pub rell: Pintura,
    pub traz: Pintura,
    pub trazo: EstiloTrazo,
    pub ca: f32,
    pub ca_traz: f32,
    pub modo: Modo,
    pub mascara: Option<Arc<Mascara>>,
    pub texto: EstadoTexto,
    pub recursos: Dic,
}

/// Véase `Interprete::juntar_guiones`.
struct GrupoGuiones {
    /// Índice en la lista de la última orden del grupo.
    ultima: usize,
    periodo: f64,
    ctm: Matriz,
    estilo: (f64, Cap, Union, f64),
    camino: Vec<Seg>,
    /// Orden, tramos encendidos y opacidad de cada trazo.
    miembros: Vec<(usize, Vec<(f64, f64)>, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Seg {
    M(f64, f64),
    L(f64, f64),
    C(f64, f64, f64, f64, f64, f64),
    H,
}

/// Textura de un formulario aislado dibujado a un tamaño concreto.
pub struct Textura {
    pub w: usize,
    pub h: usize,
    pub px: Vec<composicion::Px>,
}

/// Cachés compartidas por todas las páginas de un documento.
#[derive(Default)]
pub struct Caches {
    pub(crate) malla: Mutex<Option<crate::sombreado::MallaReciente>>,
    pub texturas: Mutex<HashMap<(usize, i32, [u32; 7]), Arc<Textura>>>,
    /// Grupos de contenido opcional apagados en la configuración por defecto (números de objeto).
    pub capas_ocultas: std::sync::OnceLock<std::collections::HashSet<u32>>,
    pub fuentes: Mutex<HashMap<usize, Arc<crate::texto::FuentePdf>>>,
}

pub struct Interprete<'d> {
    pub doc: &'d Documento,
    pub caches: &'d Caches,
    pub lista: Lista,
    pub lienzo: [f64; 4],
    pub est: Estado,
    pila: Vec<Estado>,
    camino: Vec<Seg>,
    actual: (f64, f64),
    inicio: (f64, f64),
    recorte_pend: Option<Regla>,
    pub prof: u32,
    /// Mosaicos anidados hasta aquí. Se cuentan aparte de los formularios: un mosaico dentro
    /// de otro es lo normal en un patrón recursivo y cada nivel se calcula una sola vez.
    pub prof_pat: u32,
    /// Trazos de guiones promediados que se acaban de pintar sobre un mismo camino.
    guiones_previos: Option<GrupoGuiones>,
    /// Hilos de la página cuando se interpreta un lote validado (sin recortes ni grupos):
    /// las piezas que caben en un píxel se apuntan como huellas sin pasar por una forma.
    pub(crate) directo: Option<usize>,
    /// Píxeles de este lienzo por píxel del dispositivo final (más de 1 dentro de la
    /// textura de un mosaico): lo que aquí mide menos que eso ya no se ve.
    pub sobre: f64,
    /// Contenido marcado abierto: por cada BMC/BDC, si es él quien oculta (capa apagada).
    marcas: Vec<bool>,
    /// Cuántas de esas marcas ocultan: con alguna, no se pinta.
    pub oculto: u32,
    /// CTM base del stream actual (para patrones).
    pub ctm_base: Matriz,
    // Texto
    pub tm: Matriz,
    pub tlm: Matriz,
    pub en_texto: bool,
    /// Recorte por texto pendiente (modos 4–7).
    pub recorte_texto: Option<crate::raster::Forma>,
    ultima_fuente: Option<(Dic, Nombre, Arc<crate::texto::FuentePdf>)>,
    mascaras: HashMap<(usize, [i64; 6]), Arc<Mascara>>,
    pub hilos: usize,
}

const MAX_PROF: u32 = 48;

fn q(v: f64) -> i64 {
    (v * 4096.0).round() as i64
}

impl<'d> Interprete<'d> {
    pub fn new(doc: &'d Documento, caches: &'d Caches, ancho: u32, alto: u32, ctm: Matriz, recursos: Dic) -> Self {
        let est = Estado {
            ctm,
            recortes: 0,
            caja_recorte: [-1.0, -1.0, ancho as f32 + 1.0, alto as f32 + 1.0],
            rell: Pintura::negro(),
            traz: Pintura::negro(),
            trazo: EstiloTrazo { ancho: 1.0, cap: Cap::Plana, union: Union::Inglete, limite_inglete: 10.0, guiones: Vec::new(), fase: 0.0 },
            ca: 1.0,
            ca_traz: 1.0,
            modo: Modo::Normal,
            mascara: None,
            texto: EstadoTexto { fuente: None, tam: 0.0, tc: 0.0, tw: 0.0, tz: 1.0, tl: 0.0, ts: 0.0, modo: 0 },
            recursos,
        };
        Interprete {
            doc,
            caches,
            lista: Lista::new(ancho, alto),
            lienzo: [-1.0, -1.0, ancho as f64 + 1.0, alto as f64 + 1.0],
            est,
            pila: Vec::new(),
            camino: Vec::new(),
            actual: (0.0, 0.0),
            inicio: (0.0, 0.0),
            recorte_pend: None,
            prof: 0,
            prof_pat: 0,
            guiones_previos: None,
            directo: None,
            sobre: 1.0,
            marcas: Vec::new(),
            oculto: 0,
            ctm_base: ctm,
            tm: Matriz::ID,
            tlm: Matriz::ID,
            en_texto: false,
            recorte_texto: None,
            ultima_fuente: None,
            mascaras: HashMap::new(),
            hilos: crate::hilos::num_hilos(),
        }
    }

    /// Ejecuta un stream de contenido (o varios ya unidos).
    pub fn ejecutar(&mut self, d: &[u8]) {
        self.ejecutar_tramo(d, usize::MAX);
    }

    /// Ejecuta `d` y se detiene tras el primer operador que acabe en `parar_en` o más allá.
    /// Devuelve hasta dónde ha llegado: el final de `d` o el final de ese operador (0 si no
    /// ha completado ninguno). Sirve para interpretar un contenido que llega a trozos.
    pub(crate) fn ejecutar_tramo(&mut self, d: &[u8], parar_en: usize) -> usize {
        let mut l = Lexico::new(d, 0);
        let mut ops: Vec<Operando> = Vec::with_capacity(16);
        let n = d.len();
        let mut hecho = 0;
        loop {
            l.saltar_blancos();
            if l.p >= n {
                break;
            }
            if ops.is_empty() && l.p >= parar_en {
                return hecho;
            }
            let c = d[l.p];
            match c {
                b'0'..=b'9' | b'-' | b'+' | b'.' => {
                    let ini = l.p;
                    let mut p = l.p + 1;
                    while p < n && CLASE[d[p] as usize] == 0 {
                        p += 1;
                    }
                    l.p = p;
                    match lexico::numero(&d[ini..p]) {
                        Some(lexico::Token::Entero(i)) => ops.push(Operando::N(i as f64)),
                        Some(lexico::Token::Real(r)) => ops.push(Operando::N(r)),
                        _ => ops.push(Operando::N(0.0)),
                    }
                }
                b'/' => {
                    l.p += 1;
                    let nm = l.nombre();
                    ops.push(Operando::O(Objeto::Nombre(nm)));
                }
                b'(' | b'<' | b'[' => match l.objeto() {
                    Some(o) => ops.push(Operando::O(o)),
                    None => l.p += 1,
                },
                b']' | b'>' | b')' | b'{' | b'}' => l.p += 1,
                _ => {
                    let ini = l.p;
                    let mut p = l.p;
                    while p < n && CLASE[d[p] as usize] == 0 {
                        p += 1;
                    }
                    if p == ini {
                        l.p += 1;
                        continue;
                    }
                    l.p = p;
                    let kw = &d[ini..p];
                    if kw == b"BI" {
                        self.imagen_en_linea(&mut l);
                    } else {
                        self.operador(kw, &ops);
                    }
                    ops.clear();
                    hecho = l.p;
                }
            }
        }
        if parar_en == usize::MAX { n } else { hecho }
    }

    fn operador(&mut self, kw: &[u8], ops: &[Operando]) {
        let n = |i: usize| -> f64 {
            match ops.get(i) {
                Some(Operando::N(v)) => *v,
                _ => 0.0,
            }
        };
        let nums = || -> Vec<f64> { ops.iter().filter_map(|o| if let Operando::N(v) = o { Some(*v) } else { None }).collect() };
        let nombre = |i: usize| -> Option<&[u8]> {
            match ops.get(i) {
                Some(Operando::O(o)) => o.nombre(),
                _ => None,
            }
        };
        match kw {
            // Contenido marcado: lo que cuelga de una capa apagada no se pinta.
            b"BMC" | b"BDC" => {
                let oculta = kw == b"BDC" && nombre(0) == Some(&b"OC"[..]) && {
                    match ops.get(1) {
                        Some(Operando::O(Objeto::Nombre(nm))) => {
                            let props = self.doc.get(&self.est.recursos, b"Properties");
                            props.dic().and_then(|d| d.get(nm.bytes())).is_some_and(|o| self.capa_oculta(o))
                        }
                        Some(Operando::O(o)) => self.capa_oculta(o),
                        _ => false,
                    }
                };
                self.marcas.push(oculta);
                self.oculto += oculta as u32;
                return;
            }
            b"EMC" => {
                if self.marcas.pop() == Some(true) {
                    self.oculto -= 1;
                }
                return;
            }
            _ => {}
        }
        if self.oculto > 0 {
            // El estado gráfico sigue su curso; solo se quita lo que pinta.
            match kw {
                b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" => return self.operador(b"n", &[]),
                b"Tj" | b"TJ" | b"'" | b"\"" | b"Do" | b"sh" => return,
                _ => {}
            }
        }
        match kw {
            // Estado gráfico
            b"q" => {
                if self.pila.len() < 4096 {
                    let mut e = self.est.clone();
                    e.recortes = 0;
                    self.pila.push(std::mem::replace(&mut self.est, e));
                }
            }
            b"Q" => self.restaurar(),
            b"cm" => {
                if ops.len() >= 6 {
                    let m = Matriz::new(n(0), n(1), n(2), n(3), n(4), n(5));
                    if m.es_finita() {
                        self.est.ctm = m.por(&self.est.ctm);
                    }
                }
            }
            b"w" => self.est.trazo.ancho = n(0).abs(),
            b"J" => {
                self.est.trazo.cap = match n(0) as i32 {
                    1 => Cap::Redonda,
                    2 => Cap::Cuadrada,
                    _ => Cap::Plana,
                }
            }
            b"j" => {
                self.est.trazo.union = match n(0) as i32 {
                    1 => Union::Redonda,
                    2 => Union::Bisel,
                    _ => Union::Inglete,
                }
            }
            b"M" => self.est.trazo.limite_inglete = n(0).max(1.0),
            b"d" => {
                if let Some(Operando::O(o)) = ops.first() {
                    self.est.trazo.guiones = o.lista().map(|l| l.iter().filter_map(|x| x.num()).map(|v| v.abs()).collect()).unwrap_or_default();
                    self.est.trazo.fase = n(1);
                }
            }
            b"ri" | b"i" => {}
            b"gs" => {
                if let Some(nm) = nombre(0) {
                    self.extgstate(nm);
                }
            }
            // Caminos
            b"m" => {
                self.camino.push(Seg::M(n(0), n(1)));
                self.actual = (n(0), n(1));
                self.inicio = self.actual;
            }
            b"l" => {
                self.camino.push(Seg::L(n(0), n(1)));
                self.actual = (n(0), n(1));
            }
            b"c" => {
                self.camino.push(Seg::C(n(0), n(1), n(2), n(3), n(4), n(5)));
                self.actual = (n(4), n(5));
            }
            b"v" => {
                let (x0, y0) = self.actual;
                self.camino.push(Seg::C(x0, y0, n(0), n(1), n(2), n(3)));
                self.actual = (n(2), n(3));
            }
            b"y" => {
                self.camino.push(Seg::C(n(0), n(1), n(2), n(3), n(2), n(3)));
                self.actual = (n(2), n(3));
            }
            b"h" => {
                self.camino.push(Seg::H);
                self.actual = self.inicio;
            }
            b"re" => {
                let (x, y, w, h) = (n(0), n(1), n(2), n(3));
                self.camino.push(Seg::M(x, y));
                self.camino.push(Seg::L(x + w, y));
                self.camino.push(Seg::L(x + w, y + h));
                self.camino.push(Seg::L(x, y + h));
                self.camino.push(Seg::H);
                self.actual = (x, y);
                self.inicio = (x, y);
            }
            // Pintado
            b"S" => self.pintar(false, None, true),
            b"s" => {
                self.camino.push(Seg::H);
                self.pintar(false, None, true)
            }
            b"f" | b"F" => self.pintar(true, Some(Regla::NoNula), false),
            b"f*" => self.pintar(true, Some(Regla::ParImpar), false),
            b"B" => self.pintar(true, Some(Regla::NoNula), true),
            b"B*" => self.pintar(true, Some(Regla::ParImpar), true),
            b"b" => {
                self.camino.push(Seg::H);
                self.pintar(true, Some(Regla::NoNula), true)
            }
            b"b*" => {
                self.camino.push(Seg::H);
                self.pintar(true, Some(Regla::ParImpar), true)
            }
            b"n" => self.pintar(false, None, false),
            b"W" => self.recorte_pend = Some(Regla::NoNula),
            b"W*" => self.recorte_pend = Some(Regla::ParImpar),
            // Color
            b"CS" | b"cs" => {
                if let Some(Operando::O(o)) = ops.first() {
                    let e = color::cargar(self.doc, o, &self.est.recursos, 0);
                    let comps = e.inicial();
                    let rgb = e.a_rgb(&comps);
                    let p = Pintura { espacio: e, comps, rgb, patron: None };
                    if kw == b"CS" {
                        self.est.traz = p;
                    } else {
                        self.est.rell = p;
                    }
                }
            }
            b"SC" | b"SCN" | b"sc" | b"scn" => {
                let trazo = kw[0] == b'S';
                let v = nums();
                let patron = ops.last().and_then(|o| if let Operando::O(o) = o { o.nombre().map(|x| x.to_vec()) } else { None });
                let patron = patron.and_then(|nm| {
                    let pats = self.doc.get(&self.est.recursos, b"Pattern");
                    pats.dic().and_then(|d| d.get(&nm)).map(|o| self.doc.resolver(o))
                });
                if std::env::var_os("PDFINITIVO_TRAZA_PAT").is_some() {
                    eprintln!("scn {:?} -> {:?}", ops.last().map(|o| if let Operando::O(o) = o { o.nombre().map(|x| String::from_utf8_lossy(x).into_owned()) } else { None }), patron.as_ref().and_then(|p| p.stream().and_then(|s| s.origen)));
                }
                let p = if trazo { &mut self.est.traz } else { &mut self.est.rell };
                if !v.is_empty() {
                    p.comps = v;
                    p.rgb = p.espacio.a_rgb(&p.comps);
                }
                p.patron = patron;
            }
            b"G" | b"g" => {
                let p = Pintura { espacio: Espacio::Gris, comps: vec![n(0)], rgb: Espacio::Gris.a_rgb(&[n(0)]), patron: None };
                if kw == b"G" {
                    self.est.traz = p
                } else {
                    self.est.rell = p
                }
            }
            b"RG" | b"rg" => {
                let c = vec![n(0), n(1), n(2)];
                let p = Pintura { espacio: Espacio::Rgb, rgb: Espacio::Rgb.a_rgb(&c), comps: c, patron: None };
                if kw == b"RG" {
                    self.est.traz = p
                } else {
                    self.est.rell = p
                }
            }
            b"K" | b"k" => {
                let c = vec![n(0), n(1), n(2), n(3)];
                let p = Pintura { espacio: Espacio::Cmyk, rgb: Espacio::Cmyk.a_rgb(&c), comps: c, patron: None };
                if kw == b"K" {
                    self.est.traz = p
                } else {
                    self.est.rell = p
                }
            }
            // XObjects, sombreados
            b"Do" => {
                if let Some(nm) = nombre(0) {
                    let nm = nm.to_vec();
                    self.xobjeto(&nm);
                }
            }
            b"sh" => {
                if let Some(nm) = nombre(0) {
                    let nm = nm.to_vec();
                    crate::sombreado::operador_sh(self, &nm);
                }
            }
            // Texto
            b"BT" => {
                self.tm = Matriz::ID;
                self.tlm = Matriz::ID;
                self.en_texto = true;
            }
            b"ET" => {
                self.en_texto = false;
                crate::texto::fin_texto(self);
            }
            b"Tc" => self.est.texto.tc = n(0),
            b"Tw" => self.est.texto.tw = n(0),
            b"Tz" => self.est.texto.tz = n(0) / 100.0,
            b"TL" => self.est.texto.tl = n(0),
            b"Ts" => self.est.texto.ts = n(0),
            b"Tr" => self.est.texto.modo = n(0) as i32,
            b"Tf" => {
                self.est.texto.tam = n(1);
                if let Some(nm) = nombre(0) {
                    if let Some((rec, nombre, f)) = &self.ultima_fuente {
                        if Arc::ptr_eq(&rec.0, &self.est.recursos.0) && nombre.bytes() == nm {
                            if !self.est.texto.fuente.as_ref().is_some_and(|act| Arc::ptr_eq(act, f)) {
                                self.est.texto.fuente = Some(f.clone());
                            }
                            return;
                        }
                    }
                    self.est.texto.fuente = crate::texto::cargar_fuente(self, nm);
                    self.ultima_fuente = self.est.texto.fuente.as_ref()
                        .map(|f| (self.est.recursos.clone(), Nombre::nuevo(nm), f.clone()));
                }
            }
            b"Td" => {
                self.tlm = Matriz::traslacion(n(0), n(1)).por(&self.tlm);
                self.tm = self.tlm;
            }
            b"TD" => {
                self.est.texto.tl = -n(1);
                self.tlm = Matriz::traslacion(n(0), n(1)).por(&self.tlm);
                self.tm = self.tlm;
            }
            b"Tm" => {
                if ops.len() >= 6 {
                    self.tlm = Matriz::new(n(0), n(1), n(2), n(3), n(4), n(5));
                    self.tm = self.tlm;
                }
            }
            b"T*" => {
                self.tlm = Matriz::traslacion(0.0, -self.est.texto.tl).por(&self.tlm);
                self.tm = self.tlm;
            }
            b"Tj" => {
                if let Some(Operando::O(Objeto::Cadena(c))) = ops.first() {
                    let c = c.clone();
                    crate::texto::mostrar(self, &[crate::texto::Trozo::Texto(&c)]);
                }
            }
            b"'" | b"\"" => {
                if kw == b"\"" {
                    self.est.texto.tw = n(0);
                    self.est.texto.tc = n(1);
                }
                self.tlm = Matriz::traslacion(0.0, -self.est.texto.tl).por(&self.tlm);
                self.tm = self.tlm;
                if let Some(Operando::O(Objeto::Cadena(c))) = ops.last() {
                    let c = c.clone();
                    crate::texto::mostrar(self, &[crate::texto::Trozo::Texto(&c)]);
                }
            }
            b"TJ" => {
                if let Some(Operando::O(Objeto::Lista(l))) = ops.first() {
                    let l = l.clone();
                    let trozos: Vec<crate::texto::Trozo> = l
                        .iter()
                        .filter_map(|o| match o {
                            Objeto::Cadena(c) => Some(crate::texto::Trozo::Texto(c)),
                            o => o.num().map(crate::texto::Trozo::Ajuste),
                        })
                        .collect();
                    crate::texto::mostrar(self, &trozos);
                }
            }
            b"d0" | b"d1" => {}
            _ => {}
        }
    }

    pub fn restaurar(&mut self) {
        if let Some(e) = self.pila.pop() {
            for _ in 0..self.est.recortes {
                self.lista.ordenes.push(Orden::FinRecorte);
            }
            self.est = e;
        }
    }

    /// Forma de relleno del camino actual (CTM actual).
    pub fn forma_relleno(&self) -> Forma {
        let m = self.est.ctm;
        let mut ap = Aplanador::new(self.lienzo);
        let t = |x: f64, y: f64| m.aplicar(x, y);
        let orientado = orientar(&self.camino);
        for s in orientado.as_deref().unwrap_or(&self.camino) {
            match *s {
                Seg::M(x, y) => {
                    let (a, b) = t(x, y);
                    ap.mover(a, b)
                }
                Seg::L(x, y) => {
                    let (a, b) = t(x, y);
                    ap.linea(a, b)
                }
                Seg::C(x1, y1, x2, y2, x3, y3) => {
                    let (a1, b1) = t(x1, y1);
                    let (a2, b2) = t(x2, y2);
                    let (a3, b3) = t(x3, y3);
                    ap.curva(a1, b1, a2, b2, a3, b3)
                }
                Seg::H => ap.cerrar(),
            }
        }
        ap.terminar()
    }

    /// Polilíneas del camino en espacio de usuario (para trazos).
    fn polilineas(camino: &[Seg], tol_usuario: f64) -> Vec<Polilinea> {
        let mut v: Vec<Polilinea> = Vec::new();
        let mut cur: Vec<(f64, f64)> = Vec::new();
        let mut ini = (0.0, 0.0);
        let mut ultimo = (0.0, 0.0);
        for s in camino {
            match *s {
                Seg::M(x, y) => {
                    if !cur.is_empty() {
                        v.push(Polilinea { p: std::mem::take(&mut cur), cerrada: false });
                    }
                    cur.push((x, y));
                    ini = (x, y);
                    ultimo = (x, y);
                }
                Seg::L(x, y) => {
                    if cur.is_empty() {
                        cur.push(ultimo);
                    }
                    cur.push((x, y));
                    ultimo = (x, y);
                }
                Seg::C(x1, y1, x2, y2, x3, y3) => {
                    if cur.is_empty() {
                        cur.push(ultimo);
                    }
                    let (x0, y0) = ultimo;
                    let ddx = (x0 - 2.0 * x1 + x2).abs().max((x1 - 2.0 * x2 + x3).abs());
                    let ddy = (y0 - 2.0 * y1 + y2).abs().max((y1 - 2.0 * y2 + y3).abs());
                    let dd = (ddx * ddx + ddy * ddy).sqrt();
                    let k = ((dd * 0.75 / tol_usuario).sqrt().ceil()).clamp(1.0, 200.0) as usize;
                    for i in 1..=k {
                        let t = i as f64 / k as f64;
                        let mt = 1.0 - t;
                        let (a, b, c, d) = (mt * mt * mt, 3.0 * mt * mt * t, 3.0 * mt * t * t, t * t * t);
                        cur.push((a * x0 + b * x1 + c * x2 + d * x3, a * y0 + b * y1 + c * y2 + d * y3));
                    }
                    ultimo = (x3, y3);
                }
                Seg::H => {
                    if !cur.is_empty() {
                        v.push(Polilinea { p: std::mem::take(&mut cur), cerrada: true });
                    }
                    ultimo = ini;
                }
            }
        }
        if !cur.is_empty() {
            v.push(Polilinea { p: cur, cerrada: false });
        }
        v
    }

    /// Ejecuta `f` con el camino actual apartado (contenido anidado: celdas, glifos Type 3).
    pub fn con_camino_limpio<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let camino = std::mem::take(&mut self.camino);
        let (actual, inicio, pend) = (self.actual, self.inicio, self.recorte_pend.take());
        let r = f(self);
        self.camino = camino;
        self.actual = actual;
        self.inicio = inicio;
        self.recorte_pend = pend;
        r
    }

    /// Profundidad de la pila de estados (q).
    pub fn nivel(&self) -> usize {
        self.pila.len()
    }

    /// Deshace los `q` sin cerrar hasta dejar la pila en `n`.
    pub fn cerrar_hasta(&mut self, n: usize) {
        while self.pila.len() > n {
            self.restaurar();
        }
    }

    fn comp(&self, trazo: bool) -> Comp {
        Comp { alfa: if trazo { self.est.ca_traz } else { self.est.ca }, modo: self.est.modo, mascara: self.est.mascara.clone() }
    }

    /// Pinta el camino actual. `rellenar`: regla de relleno; `trazar`: además, trazo.
    fn pintar(&mut self, rellenar: bool, regla: Option<Regla>, trazar: bool) {
        if rellenar && !trazar && self.recorte_pend.is_none() && self.directo.is_some() && self.punto(regla.unwrap_or(Regla::NoNula)) {
            self.camino.clear();
            return;
        }
        if rellenar && !self.camino.is_empty() {
            let forma = self.forma_relleno();
            if !forma.vacia() {
                let regla = regla.unwrap_or(Regla::NoNula);
                let cob = elegir_cobertura(&forma, regla);
                let pint = self.est.rell.clone();
                self.pintar_forma(Arc::new(forma), cob, &pint, false);
            }
        }
        if trazar && !self.camino.is_empty() {
            self.trazar();
        }
        if let Some(r) = self.recorte_pend.take() {
            let forma = self.forma_relleno();
            self.recortar(forma, r);
        }
        self.camino.clear();
    }

    /// Relleno de un camino de un solo subcamino que cabe entero en un píxel: su cobertura
    /// es su área (exacta también con curvas), y va directa a las huellas de la lista.
    /// `false` si no es el caso y hay que pintarlo por el camino general.
    fn punto(&mut self, regla: Regla) -> bool {
        const MAX_SEGS: usize = 64;
        let Some(hilos) = self.directo else { return false };
        let (Some(&Seg::M(mx, my)), n) = (self.camino.first(), self.camino.len()) else { return false };
        if !(3..=MAX_SEGS).contains(&n) || self.est.recortes > 0 || self.est.modo != Modo::Normal || self.est.mascara.is_some() || self.est.rell.espacio.es_patron() {
            return false;
        }
        let m = self.est.ctm;
        let ini = m.aplicar(mx, my);
        if !(ini.0.is_finite() && ini.1.is_finite()) {
            return false;
        }
        // Todo se mide desde la esquina del píxel: las piezas son mucho menores que sus
        // coordenadas.
        let (px, py) = (ini.0.floor(), ini.1.floor());
        let ini = (ini.0 - px, ini.1 - py);
        let dentro = |p: (f64, f64)| p.0 >= 0.0 && p.0 <= 1.0 && p.1 >= 0.0 && p.1 <= 1.0;
        let t = |x: f64, y: f64| {
            let p = m.aplicar(x, y);
            (p.0 - px, p.1 - py)
        };
        let (mut cur, mut area) = (ini, 0.0f64);
        let (mut lo, mut hi) = (ini, ini);
        let mut ver = |p: (f64, f64)| {
            lo = (lo.0.min(p.0), lo.1.min(p.1));
            hi = (hi.0.max(p.0), hi.1.max(p.1));
        };
        for s in &self.camino[1..] {
            match *s {
                Seg::M(..) => return false,
                Seg::L(x, y) => {
                    let p = t(x, y);
                    if !dentro(p) {
                        return false;
                    }
                    ver(p);
                    area += (cur.0 + p.0) * (p.1 - cur.1) / 2.0;
                    cur = p;
                }
                Seg::C(x1, y1, x2, y2, x3, y3) => {
                    let (a, b, c) = (t(x1, y1), t(x2, y2), t(x3, y3));
                    if !(dentro(a) && dentro(b) && dentro(c)) {
                        return false;
                    }
                    ver(a);
                    ver(b);
                    ver(c);
                    // ∫ x dy a lo largo de la cúbica.
                    let p = cur;
                    area += (p.0 * (-10.0 * p.1 + 6.0 * a.1 + 3.0 * b.1 + c.1)
                        + a.0 * (-6.0 * p.1 + 3.0 * b.1 + 3.0 * c.1)
                        + b.0 * (-3.0 * p.1 - 3.0 * a.1 + 6.0 * c.1)
                        + c.0 * (-p.1 - 3.0 * a.1 - 6.0 * b.1 + 10.0 * c.1))
                        / 20.0;
                    cur = c;
                }
                Seg::H => {
                    area += (cur.0 + ini.0) * (ini.1 - cur.1) / 2.0;
                    cur = ini;
                }
            }
        }
        area += (cur.0 + ini.0) * (ini.1 - cur.1) / 2.0;
        // La caja de la forma tendría que ser justo este píxel, dentro de la página y del
        // recorte; si no (una pieza sin área, o en el borde), que decida el camino general.
        let (w, h) = (self.lista.ancho as f64, self.lista.alto as f64);
        let c = self.est.caja_recorte;
        let (ax, ay, bx, by) = ((px + lo.0) as f32, (py + lo.1) as f32, (px + hi.0) as f32, (py + hi.1) as f32);
        if !(bx > ax && by > ay && ax.floor() == px as f32 && ay.floor() == py as f32 && bx.ceil() == px as f32 + 1.0 && by.ceil() == py as f32 + 1.0)
            || !(px >= 0.0 && py >= 0.0 && px < w && py < h)
            || !(c[0] <= ax && c[1] <= ay && c[2] >= bx && c[3] >= by)
        {
            return false;
        }
        let k = regla.cobertura(area) * self.est.ca.clamp(0.0, 1.0);
        if !(k > 0.0) {
            return k == 0.0;
        }
        let rgb = self.est.rell.rgb;
        if !rgb.iter().all(|v| v.is_finite()) {
            return false;
        }
        if !matches!(self.lista.ordenes.last(), Some(Orden::Huellas(_))) {
            let Some(nuevas) = composicion::Huellas::nuevas(w as usize, h as usize, hilos) else {
                self.directo = None;
                return false;
            };
            self.lista.ordenes.push(Orden::Huellas(Box::new(nuevas)));
        }
        let Some(Orden::Huellas(hu)) = self.lista.ordenes.last_mut() else { unreachable!() };
        hu.punto(py as usize, (py as usize * w as usize + px as usize) as u32, [rgb[0] * k, rgb[1] * k, rgb[2] * k, k]);
        true
    }

    pub fn recortar(&mut self, forma: Forma, regla: Regla) {
        self.limitar_recorte(&forma);
        // Dos recortes seguidos sin `q` por medio se deshacen a la vez: basta una máscara.
        let funde = self.est.recortes > 0;
        self.lista.ordenes.push(Orden::Recortar { forma: Arc::new(forma), regla, funde });
        if !funde {
            self.est.recortes += 1;
        }
    }

    /// Ajusta la caja del recorte activo con una forma nueva de recorte.
    pub fn limitar_recorte(&mut self, forma: &Forma) {
        let c = &mut self.est.caja_recorte;
        if forma.vacia() {
            *c = [0.0, 0.0, 0.0, 0.0];
        } else {
            let f = forma.caja;
            *c = [c[0].max(f[0]), c[1].max(f[1]), c[2].min(f[2]), c[3].min(f[3])];
        }
    }

    /// Nada que pintar: el recorte activo no deja ver nada.
    pub fn recorte_vacio(&self) -> bool {
        let c = self.est.caja_recorte;
        !(c[2] > c[0] && c[3] > c[1])
    }

    /// Caja visible de una forma (su caja dentro del recorte activo).
    pub fn caja_visible(&self, f: &Forma) -> [f32; 4] {
        let c = self.est.caja_recorte;
        [c[0].max(f.caja[0]), c[1].max(f.caja[1]), c[2].min(f.caja[2]), c[3].min(f.caja[3])]
    }

    /// Pinta una forma con una pintura (color o patrón).
    pub fn pintar_forma(&mut self, forma: Arc<Forma>, cob: Cobertura, pint: &Pintura, trazo: bool) {
        if forma.vacia() {
            return;
        }
        let v = self.caja_visible(&forma);
        if !(v[2] > v[0] && v[3] > v[1]) {
            return;
        }
        let mut comp = self.comp(trazo);
        let fuente = if pint.espacio.es_patron() {
            match &pint.patron {
                Some(p) => match crate::patron::pintar_patron(self, p, pint, &forma, cob, &mut comp) {
                    Some(f) => f,
                    None => return,
                },
                None => return,
            }
        } else {
            Fuente::Color(pint.rgb)
        };
        if let Fuente::Color(_) = fuente {
            if comp.alfa <= 0.0 {
                return;
            }
        }
        comp.alfa = comp.alfa.clamp(0.0, 1.0);
        self.lista.ordenes.push(Orden::Pintar { forma, cob, fuente, comp });
    }

    fn trazar(&mut self) {
        let m = self.est.ctm;
        let esc = m.escala_media();
        if esc <= 0.0 || !esc.is_finite() {
            return;
        }
        if self.motas(esc) {
            return;
        }
        let tol = 0.15 / m.escala_max().max(1e-300);
        let mut estilo = self.est.trazo.clone();
        let mut alfa_extra = 1.0f32;
        // Guiones promediados: sus tramos encendidos y su periodo.
        let mut promedio: Option<(Vec<(f64, f64)>, f64)> = None;
        if self.camino.len() >= 32768 && estilo.guiones.is_empty() && self.hilos > 1 {
            // Una M empieza un subcamino independiente. Mantener el orden de
            // los segmentos y aplicar cobertura y alfa una única vez al final.
            let mut inicios = vec![0];
            let paso = (self.camino.len() / (2 * self.hilos)).max(8192);
            let mut i = paso;
            while i < self.camino.len() {
                if matches!(self.camino[i], Seg::M(..)) {
                    inicios.push(i);
                    i += paso;
                } else {
                    i += 1;
                }
            }
            if inicios.len() > 1 {
                inicios.push(self.camino.len());
                let partes = crate::hilos::mapear(inicios.len() - 1, self.hilos, |j| {
                    let mut ap = Aplanador::new(self.lienzo);
                    let mut tr = Trazador::new(&mut ap, m, &estilo);
                    let camino = &self.camino[inicios[j]..inicios[j + 1]];
                    for p in &Self::polilineas(camino, tol) {
                        tr.polilinea(p);
                    }
                    ap
                });
                self.pintar_trazo(Aplanador::unir(partes, self.lienzo), 1.0);
                return;
            }
        }
        let mut pls = Self::polilineas(&self.camino, tol);
        if !estilo.guiones.is_empty() {
            let total: f64 = estilo.guiones.iter().sum();
            let total_disp = total * esc;
            if total <= 0.0 || estilo.guiones.iter().any(|g| *g < 0.0) {
                // Patrón inválido: trazo continuo.
            } else if total_disp < 1.0 / 16.0 {
                // Periodo invisible: trazo continuo con la proporción de tinta como alfa. Las
                // terminaciones alargan cada guion (la redonda, lo que da su misma área).
                let alarga = match estilo.cap {
                    Cap::Plana => 0.0,
                    Cap::Cuadrada => estilo.ancho / 2.0,
                    Cap::Redonda => estilo.ancho * std::f64::consts::PI / 8.0,
                };
                let (tramos, periodo) = trazo::encendido(&estilo.guiones, estilo.fase, alarga);
                let tinta: f64 = tramos.iter().map(|t| t.1 - t.0).sum();
                alfa_extra = if periodo > 0.0 { (tinta / periodo).clamp(0.0, 1.0) as f32 } else { 0.0 };
                if alfa_extra <= 0.0 {
                    return;
                }
                promedio = Some((tramos, periodo));
                estilo.guiones.clear();
            } else {
                // Guiones de verdad; si son demasiados, se limita el trabajo.
                let largo: f64 = pls.iter().map(|p| p.p.windows(2).map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt()).sum::<f64>()).sum();
                if largo / total > 5_000_000.0 {
                    let tinta: f64 = estilo.guiones.iter().step_by(2).sum();
                    alfa_extra = (tinta / total).clamp(0.0, 1.0) as f32;
                    estilo.guiones.clear();
                } else {
                    let mut sal = Vec::new();
                    for p in &pls {
                        trazo::guionar(p, &estilo.guiones, estilo.fase, &mut sal);
                    }
                    pls = sal;
                    estilo.guiones.clear();
                }
            }
        }
        let mut ap = Aplanador::new(self.lienzo);
        {
            let mut tr = Trazador::new(&mut ap, m, &estilo);
            for p in &pls {
                tr.polilinea(p);
            }
        }
        let antes = self.lista.ordenes.len();
        self.pintar_trazo(ap.terminar(), alfa_extra);
        match promedio {
            Some((tramos, periodo)) => self.juntar_guiones(antes, tramos, periodo, &estilo),
            None => self.guiones_previos = None,
        }
    }

    /// Dos trazos seguidos sobre el mismo camino, con guiones invisibles del mismo periodo,
    /// no se tapan al azar: dónde cae cada guion lo dice su fase. Se reparte el periodo entre
    /// lo que deja ver cada trazo (y el fondo) y se da a cada orden la opacidad que, pintadas
    /// una sobre otra, deja ese reparto.
    fn juntar_guiones(&mut self, antes: usize, tramos: Vec<(f64, f64)>, periodo: f64, estilo: &EstiloTrazo) {
        const MAX_GRUPO: usize = 16;
        let previo = self.guiones_previos.take();
        // El trazo ha de haber dejado una sola orden, de color liso y sin mezcla ni máscara.
        let apta = |o: Option<&Orden>| matches!(o, Some(Orden::Pintar { fuente: Fuente::Color(_), comp, .. }) if comp.modo == Modo::Normal && comp.mascara.is_none());
        if self.lista.ordenes.len() != antes + 1 || !apta(self.lista.ordenes.last()) {
            return;
        }
        let opacidad = self.est.ca_traz.clamp(0.0, 1.0);
        let mut g = match previo {
            Some(g)
                if g.ultima + 1 == antes
                    && g.miembros.len() < MAX_GRUPO
                    && (g.periodo - periodo).abs() <= 1e-9 * periodo
                    && g.ctm == self.est.ctm
                    && g.estilo == (estilo.ancho, estilo.cap, estilo.union, estilo.limite_inglete)
                    && g.camino == self.camino =>
            {
                g
            }
            _ => GrupoGuiones {
                ultima: 0,
                periodo,
                ctm: self.est.ctm,
                estilo: (estilo.ancho, estilo.cap, estilo.union, estilo.limite_inglete),
                camino: self.camino.clone(),
                miembros: Vec::new(),
            },
        };
        g.ultima = antes;
        g.miembros.push((antes, tramos, opacidad));
        if g.miembros.len() > 1 {
            // Cortes del periodo: entre dos seguidos no cambia qué trazos están encendidos.
            let mut cortes: Vec<f64> = vec![0.0, g.periodo];
            for (_, t, _) in &g.miembros {
                cortes.extend(t.iter().flat_map(|&(a, b)| [a, b]));
            }
            cortes.sort_by(f64::total_cmp);
            let mut pesos = vec![0.0f64; g.miembros.len()];
            for w in cortes.windows(2) {
                let (largo, medio) = (w[1] - w[0], (w[0] + w[1]) / 2.0);
                if !(largo > 0.0) {
                    continue;
                }
                // De arriba abajo: cada trazo encendido se queda con su opacidad de lo que
                // dejan pasar los de encima.
                let mut pasa = 1.0f64;
                for (k, (_, t, op)) in g.miembros.iter().enumerate().rev() {
                    if t.iter().any(|&(a, b)| medio >= a && medio < b) {
                        pesos[k] += largo * pasa * *op as f64;
                        pasa *= 1.0 - *op as f64;
                    }
                }
            }
            let mut encima = 0.0f64;
            for (k, (orden, _, _)) in g.miembros.iter().enumerate().rev() {
                let peso = pesos[k] / g.periodo;
                let resto = 1.0 - encima;
                let alfa = if resto > 1e-12 { (peso / resto).clamp(0.0, 1.0) } else { 0.0 };
                encima += peso;
                if let Orden::Pintar { comp, .. } = &mut self.lista.ordenes[*orden] {
                    comp.alfa = alfa as f32;
                }
            }
        }
        self.guiones_previos = Some(g);
    }

    /// Trazo de subcaminos de longitud cero con remate redondo: cada uno pinta un disco del
    /// diámetro del grosor (ISO 32000-1 §8.5.3.2). Si el disco es menor que un píxel y opaco,
    /// va a la unión de motas de su color en vez de ser una forma más. `false`: no es el caso.
    fn motas(&mut self, esc: f64) -> bool {
        let e = &self.est.trazo;
        let r = e.ancho * 0.5 * esc;
        if e.cap != Cap::Redonda || !e.guiones.is_empty() || !(r > 0.0 && r < 0.5)
            || self.est.modo != Modo::Normal || self.est.mascara.is_some() || self.est.ca_traz < 1.0
            || self.est.traz.espacio.es_patron() || !self.est.traz.rgb.iter().all(|c| c.is_finite())
        {
            return false;
        }
        // El disco solo es un disco si la matriz no deforma.
        let (s1, s2) = self.est.ctm.valores_singulares();
        if !(s1.is_finite() && s2 > 0.0 && s1 <= s2 * 1.001) {
            return false;
        }
        // Todos los subcaminos, de un solo punto.
        let mut punto = None;
        for s in &self.camino {
            match *s {
                Seg::M(x, y) => punto = Some((x, y)),
                Seg::L(x, y) if punto == Some((x, y)) => {}
                Seg::H if punto.is_some() => {}
                _ => return false,
            }
        }
        if self.recorte_vacio() {
            return true;
        }
        let col = self.est.traz.rgb;
        if !matches!(self.lista.ordenes.last(), Some(Orden::Motas(t)) if t.col == col) {
            let (w, h) = (self.lista.ancho as usize, self.lista.alto as usize);
            let alto = composicion::altura(h, self.hilos);
            self.lista.ordenes.push(Orden::Motas(Box::new(Motas::new(col, w, h, alto))));
        }
        let Some(Orden::Motas(t)) = self.lista.ordenes.last_mut() else { unreachable!() };
        let m = self.est.ctm;
        // Un `m` suelto no pinta: hace falta el segmento (o el cierre) de longitud cero.
        let mut previo: Option<(f64, f64)> = None;
        let mut pintado = false;
        for s in &self.camino {
            match *s {
                Seg::M(x, y) => {
                    previo = Some((x, y));
                    pintado = false;
                }
                _ => {
                    if let (Some((x, y)), false) = (previo, pintado) {
                        let (dx, dy) = m.aplicar(x, y);
                        if dx.is_finite() && dy.is_finite() {
                            t.poner(dx, dy, r);
                        }
                        pintado = true;
                    }
                }
            }
        }
        true
    }

    fn pintar_trazo(&mut self, forma: Forma, alfa_extra: f32) {
        if forma.vacia() {
            return;
        }
        let pint = self.est.traz.clone();
        let ca = self.est.ca_traz;
        self.est.ca_traz = ca * alfa_extra;
        self.pintar_forma(Arc::new(forma), Cobertura::Area(Regla::NoNula), &pint, true);
        self.est.ca_traz = ca;
    }

    fn extgstate(&mut self, nm: &[u8]) {
        let gs = self.doc.get(&self.est.recursos, b"ExtGState");
        let d = match gs.dic().and_then(|d| d.get(nm)).map(|o| self.doc.resolver(o)) {
            Some(o) => match o.dic() {
                Some(d) => d.clone(),
                None => return,
            },
            None => return,
        };
        for (k, v) in d.iter() {
            let v = self.doc.resolver(v);
            match k.bytes() {
                b"LW" => self.est.trazo.ancho = v.num().unwrap_or(1.0).abs(),
                b"LC" => {
                    self.est.trazo.cap = match v.entero().unwrap_or(0) {
                        1 => Cap::Redonda,
                        2 => Cap::Cuadrada,
                        _ => Cap::Plana,
                    }
                }
                b"LJ" => {
                    self.est.trazo.union = match v.entero().unwrap_or(0) {
                        1 => Union::Redonda,
                        2 => Union::Bisel,
                        _ => Union::Inglete,
                    }
                }
                b"ML" => self.est.trazo.limite_inglete = v.num().unwrap_or(10.0).max(1.0),
                b"D" => {
                    if let Some(l) = v.lista() {
                        self.est.trazo.guiones = l.first().map(|x| self.doc.resolver(x)).and_then(|x| x.lista().map(|g| g.iter().filter_map(|y| y.num()).map(f64::abs).collect())).unwrap_or_default();
                        self.est.trazo.fase = l.get(1).and_then(|x| x.num()).unwrap_or(0.0);
                    }
                }
                b"ca" => self.est.ca = v.num().unwrap_or(1.0).clamp(0.0, 1.0) as f32,
                b"CA" => self.est.ca_traz = v.num().unwrap_or(1.0).clamp(0.0, 1.0) as f32,
                b"BM" => {
                    let n = match &v {
                        Objeto::Lista(l) => l.first().and_then(|x| x.nombre()).map(|x| x.to_vec()),
                        o => o.nombre().map(|x| x.to_vec()),
                    };
                    self.est.modo = Modo::de_nombre(n.as_deref().unwrap_or(b"Normal"));
                }
                b"SMask" => {
                    self.est.mascara = match &v {
                        Objeto::Dic(sm) => self.crear_mascara(sm),
                        _ => None,
                    };
                }
                b"Font" => {
                    if let Some(l) = v.lista() {
                        if let (Some(f), Some(t)) = (l.first(), l.get(1)) {
                            self.est.texto.tam = t.num().unwrap_or(0.0);
                            self.est.texto.fuente = crate::texto::cargar_fuente_obj(self, f);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn crear_mascara(&mut self, sm: &Dic) -> Option<Arc<Mascara>> {
        let g = sm.get(b"G")?;
        let gobj = self.doc.resolver(g);
        let gs = gobj.stream()?.clone();
        let m = self.est.ctm;
        let clave = (Arc::as_ptr(&gs) as usize, [q(m.a), q(m.b), q(m.c), q(m.d), q(m.e), q(m.f)]);
        if let Some(mm) = self.mascaras.get(&clave) {
            return Some(mm.clone());
        }
        let luminosidad = !self.doc.get(sm, b"S").es_nombre(b"Alpha");
        // Fondo (BC) en el espacio del grupo.
        let grupo = self.doc.get(&gs.dic, b"Group");
        let espacio = grupo.dic().map(|g| self.doc.get(g, b"CS")).filter(|o| !o.es_nulo()).map(|o| color::cargar(self.doc, &o, &self.est.recursos, 0)).unwrap_or(Espacio::Gris);
        let bc = color::nums(self.doc, &self.doc.get(sm, b"BC"));
        let fondo = if bc.is_empty() { [0.0; 3] } else { espacio.a_rgb(&bc) };
        let transferencia = match self.doc.get(sm, b"TR") {
            Objeto::Nulo => None,
            o if o.es_nombre(b"Identity") => None,
            o => crate::funciones::cargar(self.doc, &o).map(|f| {
                (0..256)
                    .map(|i| {
                        let mut y = [0.0];
                        f.evaluar(&[i as f64 / 255.0], &mut y);
                        y[0].clamp(0.0, 1.0) as f32
                    })
                    .collect()
            }),
        };
        // Se dibuja el grupo en una lista aparte, con el mismo lienzo y la CTM actual.
        let mut sub = Interprete::new(self.doc, self.caches, self.lista.ancho, self.lista.alto, m, self.est.recursos.clone());
        sub.prof = self.prof + 1;
        sub.prof_pat = self.prof_pat;
        sub.lienzo = self.lienzo;
        sub.formulario(&gs, true);
        let mm = Arc::new(Mascara { lista: sub.lista, luminosidad, fondo, transferencia });
        self.mascaras.insert(clave, mm.clone());
        Some(mm)
    }

    /// ¿Está apagado este grupo de contenido opcional (o el conjunto que describe un OCMD)?
    pub fn capa_oculta(&self, o: &Objeto) -> bool {
        let ocultas = self.caches.capas_ocultas.get_or_init(|| {
            let doc = self.doc;
            let props = doc.get(&doc.raiz(), b"OCProperties");
            let mut v = std::collections::HashSet::new();
            let Some(props) = props.dic() else { return v };
            let Some(d) = doc.get(props, b"D").dic().cloned() else { return v };
            let nums = |o: Objeto| -> Vec<u32> { o.lista().map(|l| l.iter().filter_map(|x| x.referencia()).map(|r| r.num).collect()).unwrap_or_default() };
            if doc.get(&d, b"BaseState").nombre() == Some(&b"OFF"[..]) {
                v.extend(nums(doc.get(props, b"OCGs")));
                for n in nums(doc.get(&d, b"ON")) {
                    v.remove(&n);
                }
            }
            v.extend(nums(doc.get(&d, b"OFF")));
            v
        });
        if ocultas.is_empty() {
            return false;
        }
        if let Some(r) = o.referencia() {
            if ocultas.contains(&r.num) {
                return true;
            }
        }
        // Un OCMD: visible según la política sobre sus grupos (por defecto, con que haya uno encendido).
        let res = self.doc.resolver(o);
        let Some(d) = res.dic() else { return false };
        if !d.es_tipo(b"OCMD") {
            return false;
        }
        let grupos: Vec<bool> = match d.get(b"OCGs") {
            Some(g) if g.referencia().is_some() => vec![ocultas.contains(&g.referencia().unwrap().num)],
            Some(g) => self.doc.resolver(g).lista().map(|l| l.iter().filter_map(|x| x.referencia()).map(|r| ocultas.contains(&r.num)).collect()).unwrap_or_default(),
            None => Vec::new(),
        };
        if grupos.is_empty() {
            return false;
        }
        let visible = match self.doc.get(d, b"P").nombre() {
            Some(b"AllOn") => grupos.iter().all(|&oc| !oc),
            Some(b"AnyOff") => grupos.iter().any(|&oc| oc),
            Some(b"AllOff") => grupos.iter().all(|&oc| oc),
            _ => grupos.iter().any(|&oc| !oc),
        };
        !visible
    }

    fn xobjeto(&mut self, nm: &[u8]) {
        let xo = self.doc.get(&self.est.recursos, b"XObject");
        let o = match xo.dic().and_then(|d| d.get(nm)).map(|o| self.doc.resolver(o)) {
            Some(o) => o,
            None => return,
        };
        let s = match o.stream() {
            Some(s) => s.clone(),
            None => return,
        };
        if s.dic.get(b"OC").is_some_and(|oc| self.capa_oculta(oc)) {
            return;
        }
        match self.doc.get(&s.dic, b"Subtype").nombre() {
            Some(b"Form") => self.formulario(&s, false),
            Some(b"Image") => crate::imagen::dibujar_xobjeto(self, &s),
            _ => {}
        }
    }

    /// Ejecuta un formulario. `es_mascara`: el grupo de una máscara suave (se ejecuta tal cual).
    pub fn formulario(&mut self, s: &Arc<Stream>, es_mascara: bool) {
        if self.prof >= MAX_PROF {
            return;
        }
        let d = &s.dic;
        let matriz = Matriz::de(&color::nums(self.doc, &self.doc.get(d, b"Matrix")));
        let bbox = color::nums(self.doc, &self.doc.get(d, b"BBox"));
        let bbox = if bbox.len() >= 4 { [bbox[0].min(bbox[2]), bbox[1].min(bbox[3]), bbox[0].max(bbox[2]), bbox[1].max(bbox[3])] } else { [-1e9, -1e9, 1e9, 1e9] };
        let recursos = match self.doc.get(d, b"Resources").dic() {
            Some(r) => r.clone(),
            None => self.est.recursos.clone(),
        };
        let grupo = self.doc.get(d, b"Group");
        let es_grupo = grupo.dic().map_or(false, |g| self.doc.get(g, b"S").es_nombre(b"Transparency"));
        let aislado = grupo.dic().map_or(false, |g| self.doc.get(g, b"I").bool().unwrap_or(false));
        let knockout = grupo.dic().map_or(false, |g| self.doc.get(g, b"K").bool().unwrap_or(false));

        let ctm_form = matriz.por(&self.est.ctm);
        let caja_disp = ctm_form.caja(bbox);
        let caja_vis = geom::interseccion(caja_disp, self.lienzo);
        if geom::caja_vacia(&caja_vis) {
            return;
        }

        // Grupo aislado con efectos: textura cacheada (exacta: no depende del fondo).
        if es_grupo && aislado && !es_mascara && !knockout && std::env::var_os("PDFINITIVO_SIN_TEXTURAS").is_none() {
            if let Some(()) = self.formulario_textura(s, &matriz, bbox, &recursos) {
                return;
            }
        }

        // q
        let mut e = self.est.clone();
        e.recortes = 0;
        self.pila.push(std::mem::replace(&mut self.est, e));
        self.est.ctm = ctm_form;
        self.est.recursos = recursos;
        let base_prev = self.ctm_base;
        self.ctm_base = ctm_form;
        // Recorte a la BBox
        let forma = self.forma_rect(bbox);
        self.recortar(forma, Regla::NoNula);
        let comp_grupo = if es_grupo { Some(self.comp(false)) } else { None };
        if es_grupo {
            self.lista.ordenes.push(Orden::GrupoIni { caja: [caja_vis[0] as f32, caja_vis[1] as f32, caja_vis[2] as f32, caja_vis[3] as f32], aislado: aislado || es_mascara, knockout });
            self.est.ca = 1.0;
            self.est.ca_traz = 1.0;
            self.est.modo = Modo::Normal;
            self.est.mascara = None;
        }
        let datos = self.doc.decodificar(s).datos;
        let camino = std::mem::take(&mut self.camino);
        let pila_base = self.pila.len();
        self.prof += 1;
        self.ejecutar(&datos);
        self.prof -= 1;
        // Restaurar los q que el formulario dejó abiertos.
        while self.pila.len() > pila_base {
            self.restaurar();
        }
        self.camino = camino;
        if let Some(c) = comp_grupo {
            // El grupo se cierra antes de deshacer su recorte.
            self.lista.ordenes.push(Orden::GrupoFin { comp: c });
        }
        self.ctm_base = base_prev;
        self.restaurar();
    }

    pub fn forma_rect(&self, r: [f64; 4]) -> Forma {
        let m = self.est.ctm;
        let mut ap = Aplanador::new(self.lienzo);
        let p = [m.aplicar(r[0], r[1]), m.aplicar(r[2], r[1]), m.aplicar(r[2], r[3]), m.aplicar(r[0], r[3])];
        ap.mover(p[0].0, p[0].1);
        for k in 1..4 {
            ap.linea(p[k].0, p[k].1);
        }
        ap.cerrar();
        ap.terminar()
    }

    /// Dibuja un grupo aislado como textura cacheada. None si no conviene.
    fn formulario_textura(&mut self, s: &Arc<Stream>, matriz: &Matriz, bbox: [f64; 4], recursos: &Dic) -> Option<()> {
        let m_disp = matriz.por(&self.est.ctm);
        let (bw, bh) = (bbox[2] - bbox[0], bbox[3] - bbox[1]);
        if !(bw > 0.0 && bh > 0.0) || bw > 1e12 || bh > 1e12 {
            return None;
        }
        let (s1, _s2) = m_disp.valores_singulares();
        if !(s1 > 0.0) || !s1.is_finite() {
            return None;
        }
        // Escala cuantizada (pasos de 2^(1/4)) y algo de sobremuestreo.
        let sobre = 1.25;
        let k = ((s1 * sobre).log2() * 4.0).ceil() as i32;
        let esc = 2f64.powf(k as f64 / 4.0);
        let (tw, th) = ((bw * esc).ceil().max(1.0), (bh * esc).ceil().max(1.0));
        if tw * th > 4096.0 * 4096.0 || tw > 8192.0 || th > 8192.0 {
            return None;
        }
        let (tw, th) = (tw as usize, th as usize);
        // Una textura mayor que el lienzo cuesta más que dibujar el formulario en su sitio.
        if tw * th > self.lista.ancho as usize * self.lista.alto as usize {
            return None;
        }
        // Lo que el formulario hereda y podría usar: colores y ancho de línea.
        let clave_extra = [
            self.est.rell.rgb[0].to_bits(),
            self.est.rell.rgb[1].to_bits(),
            self.est.rell.rgb[2].to_bits(),
            self.est.traz.rgb[0].to_bits(),
            self.est.traz.rgb[1].to_bits(),
            self.est.traz.rgb[2].to_bits(),
            (self.est.trazo.ancho as f32).to_bits(),
        ];
        let clave = (Arc::as_ptr(s) as usize, k, clave_extra);
        let existente = self.caches.texturas.lock().unwrap().get(&clave).cloned();
        let tex = match existente {
            Some(t) => t,
            None => {
                // Espacio del formulario → píxeles de la textura (y hacia abajo).
                let t = Matriz::new(esc, 0.0, 0.0, -esc, -bbox[0] * esc, bbox[3] * esc);
                let mut sub = Interprete::new(self.doc, self.caches, tw as u32, th as u32, t, recursos.clone());
                sub.prof = self.prof + 1;
        sub.prof_pat = self.prof_pat;
                sub.est.rell = self.est.rell.clone();
                sub.est.traz = self.est.traz.clone();
                sub.est.trazo = self.est.trazo.clone();
                sub.est.texto = self.est.texto.clone();
                sub.ctm_base = t;
                let datos = self.doc.decodificar(s).datos;
                sub.ejecutar(&datos);
                while !sub.pila.is_empty() {
                    sub.restaurar();
                }
                let hilos = if tw * th > 256 * 256 { self.hilos } else { 1 };
                let px = composicion::renderizar(&sub.lista, None, hilos);
                let tex = Arc::new(Textura { w: tw, h: th, px });
                self.caches.texturas.lock().unwrap().insert(clave, tex.clone());
                tex
            }
        };
        // Dispositivo → textura
        let t = Matriz::new(esc, 0.0, 0.0, -esc, -bbox[0] * esc, bbox[3] * esc);
        let inv = m_disp.inversa()?.por(&t);
        let forma = {
            let mut ap = Aplanador::new(self.lienzo);
            let p = [m_disp.aplicar(bbox[0], bbox[1]), m_disp.aplicar(bbox[2], bbox[1]), m_disp.aplicar(bbox[2], bbox[3]), m_disp.aplicar(bbox[0], bbox[3])];
            ap.mover(p[0].0, p[0].1);
            for k in 1..4 {
                ap.linea(p[k].0, p[k].1);
            }
            ap.cerrar();
            ap.terminar()
        };
        if forma.vacia() {
            return Some(());
        }
        let comp = self.comp(false);
        self.lista.ordenes.push(Orden::Pintar {
            forma: Arc::new(forma),
            cob: Cobertura::Area(Regla::NoNula),
            fuente: Fuente::Pintor(Arc::new(PintorTextura { tex, inv })),
            comp,
        });
        Some(())
    }

    fn imagen_en_linea(&mut self, l: &mut Lexico) {
        // BI <pares clave valor> ID <datos> EI
        let mut pares: Vec<(Nombre, Objeto)> = Vec::new();
        loop {
            l.saltar_blancos();
            if l.p >= l.d.len() {
                return;
            }
            if l.d[l.p..].starts_with(b"ID") && l.d.get(l.p + 2).map_or(true, |c| lexico::es_blanco(*c)) {
                l.p += 2;
                if l.p < l.d.len() && lexico::es_blanco(l.d[l.p]) {
                    l.p += 1;
                }
                break;
            }
            match l.siguiente() {
                lexico::Token::Nombre(k) => {
                    let v = l.objeto().unwrap_or(Objeto::Nulo);
                    pares.push((k, v));
                }
                lexico::Token::Fin => return,
                _ => {}
            }
        }
        let dic = Dic::nuevo(pares);
        let ini = l.p;
        // Fin: "EI" rodeado de blancos. Si se conoce el tamaño se usa como pista.
        let mut fin = None;
        let mut p = ini;
        while let Some(k) = lexico::buscar(l.d, b"EI", p) {
            let antes = k == 0 || lexico::es_blanco(l.d[k - 1]);
            let despues = l.d.get(k + 2).map_or(true, |c| lexico::es_blanco(*c) || lexico::es_delim(*c));
            if antes && despues {
                fin = Some(k);
                break;
            }
            p = k + 2;
        }
        let fin = fin.unwrap_or(l.d.len());
        let mut datos_fin = fin;
        if datos_fin > ini && lexico::es_blanco(l.d[datos_fin - 1]) {
            datos_fin -= 1;
        }
        let datos = l.d[ini..datos_fin.max(ini)].to_vec();
        l.p = (fin + 2).min(l.d.len());
        let s = Arc::new(Stream { dic, datos: Datos::Propios(datos), origen: None });
        crate::imagen::dibujar_en_linea(self, &s);
    }
}

/// Subcaminos de un relleno con el sentido de giro puesto de acuerdo. La cobertura se
/// acumula como área firmada: dos piezas que se tocan sin pisarse, recorridas en sentidos
/// contrarios, se restan en los píxeles del borde común y dejan una costura clara. El sentido
/// de un grupo de subcaminos que no pisa a ningún otro se puede invertir entero sin cambiar el
/// relleno (ni con la regla no nula ni con la par-impar), así que cada grupo se deja con su
/// pieza mayor en positivo. `None`: no hace falta tocar nada.
fn orientar(camino: &[Seg]) -> Option<Vec<Seg>> {
    const MAX_SUB: usize = 256;
    struct Sub {
        ini: usize,
        fin: usize,
        caja: [f64; 4],
        area: f64,
    }
    let mut subs: Vec<Sub> = Vec::new();
    let mut tras_cierre = false;
    for (i, s) in camino.iter().enumerate() {
        match *s {
            Seg::M(x, y) => {
                if subs.len() == MAX_SUB {
                    return None;
                }
                subs.push(Sub { ini: i, fin: i + 1, caja: [x, y, x, y], area: 0.0 });
                tras_cierre = false;
                continue;
            }
            // Un segmento tras `h` sin `m` empieza otro subcamino implícito: no se toca.
            _ if tras_cierre => return None,
            _ => {}
        }
        let u = subs.last_mut()?;
        u.fin = i + 1;
        let mut punto = |x: f64, y: f64| {
            u.caja = [u.caja[0].min(x), u.caja[1].min(y), u.caja[2].max(x), u.caja[3].max(y)];
        };
        match *s {
            Seg::L(x, y) => punto(x, y),
            Seg::C(x1, y1, x2, y2, x3, y3) => {
                punto(x1, y1);
                punto(x2, y2);
                punto(x3, y3);
            }
            Seg::H => tras_cierre = true,
            Seg::M(..) => {}
        }
    }
    if subs.len() < 2 {
        return None;
    }
    // Área firmada del polígono de vértices (con los puntos de control).
    for u in &mut subs {
        let mut pts: Vec<(f64, f64)> = Vec::with_capacity(u.fin - u.ini);
        for s in &camino[u.ini..u.fin] {
            match *s {
                Seg::M(x, y) | Seg::L(x, y) => pts.push((x, y)),
                Seg::C(x1, y1, x2, y2, x3, y3) => pts.extend([(x1, y1), (x2, y2), (x3, y3)]),
                Seg::H => {}
            }
        }
        let n = pts.len();
        u.area = (0..n).map(|i| pts[i].0 * pts[(i + 1) % n].1 - pts[(i + 1) % n].0 * pts[i].1).sum::<f64>() * 0.5;
    }
    if !(subs.iter().any(|u| u.area > 0.0) && subs.iter().any(|u| u.area < 0.0)) || subs.iter().any(|u| !u.area.is_finite()) {
        return None;
    }
    // Grupos: subcaminos cuyas cajas se pisan (tocarse por un borde no es pisarse).
    let n = subs.len();
    let mut grupo: Vec<usize> = (0..n).collect();
    fn raiz(g: &mut [usize], mut i: usize) -> usize {
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = (subs[i].caja, subs[j].caja);
            let eps = 1e-9 * (a[2] - a[0]).abs().max((a[3] - a[1]).abs()).max((b[2] - b[0]).abs()).max((b[3] - b[1]).abs());
            if a[0].max(b[0]) + eps < a[2].min(b[2]) && a[1].max(b[1]) + eps < a[3].min(b[3]) {
                let (ri, rj) = (raiz(&mut grupo, i), raiz(&mut grupo, j));
                grupo[ri] = rj;
            }
        }
    }
    // De cada grupo, su pieza mayor decide.
    let mut mayor: Vec<f64> = vec![0.0; n];
    for i in 0..n {
        let r = raiz(&mut grupo, i);
        if subs[i].area.abs() > mayor[r].abs() {
            mayor[r] = subs[i].area;
        }
    }
    if !mayor.iter().any(|a| *a < 0.0) {
        return None;
    }
    let mut out = Vec::with_capacity(camino.len());
    out.extend_from_slice(&camino[..subs[0].ini]);
    for i in 0..n {
        let u = &subs[i];
        let tramo = &camino[u.ini..u.fin];
        if mayor[raiz(&mut grupo, i)] >= 0.0 {
            out.extend_from_slice(tramo);
            continue;
        }
        // El mismo contorno recorrido al revés.
        let cerrado = matches!(tramo.last(), Some(Seg::H));
        let cuerpo = if cerrado { &tramo[..tramo.len() - 1] } else { tramo };
        let extremo = |s: &Seg| match *s {
            Seg::M(x, y) | Seg::L(x, y) | Seg::C(_, _, _, _, x, y) => (x, y),
            Seg::H => (0.0, 0.0),
        };
        let (x, y) = extremo(cuerpo.last().unwrap());
        out.push(Seg::M(x, y));
        for k in (1..cuerpo.len()).rev() {
            let (px, py) = extremo(&cuerpo[k - 1]);
            match cuerpo[k] {
                Seg::C(x1, y1, x2, y2, _, _) => out.push(Seg::C(x2, y2, x1, y1, px, py)),
                _ => out.push(Seg::L(px, py)),
            }
        }
        if cerrado {
            out.push(Seg::H);
        }
    }
    Some(out)
}

/// Elige la cobertura de un relleno. Lo normal es el área exacta. Un camino de muchos segmentos
/// cuyas piezas son más finas que un píxel y además se pisan unas a otras dentro de cada píxel
/// no tiene área exacta que acumular (la suma firmada cuenta dos veces lo que se pisa): ahí
/// la cobertura sale de contar vueltas en un barrido por sublíneas.
pub fn elegir_cobertura(f: &Forma, regla: Regla) -> Cobertura {
    elegir_formas(&[f], regla)
}

/// Segmentos a partir de los cuales merece la pena mirar si un relleno es polvo.
const POLVO_MIN_SEGS: usize = 4096;
/// Filas de píxeles que se acumulan para decidirlo.
const POLVO_FILAS: usize = 8;

fn elegir_formas(formas: &[&Forma], regla: Regla) -> Cobertura {
    let nsegs: usize = formas.iter().map(|f| f.segs.len()).sum();
    if regla != Regla::NoNula || nsegs < POLVO_MIN_SEGS {
        return Cobertura::Area(regla);
    }
    // 1. Grosor medio: 2·área / perímetro (exacto para tiras largas), con el área firmada de
    //    cada subcamino. No depende de cómo se repartan las piezas entre subcaminos.
    let (mut area, mut largo) = (0.0f64, 0.0f64);
    let mut caja = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for f in formas {
        if f.segs.is_empty() {
            continue;
        }
        for k in 0..2 {
            caja[k] = caja[k].min(f.caja[k]);
            caja[k + 2] = caja[k + 2].max(f.caja[k + 2]);
        }
        for i in 0..f.subcaminos.len().max(1) {
            let segs = if f.subcaminos.is_empty() { &f.segs[..] } else { subcamino(f, i) };
            let mut a = 0.0f64;
            for s in segs {
                a += (s[0] as f64) * (s[3] as f64) - (s[2] as f64) * (s[1] as f64);
                largo += (((s[2] - s[0]) as f64).powi(2) + ((s[3] - s[1]) as f64).powi(2)).sqrt();
            }
            area += (a * 0.5).abs();
        }
    }
    if !(largo > 0.0) || 2.0 * area / largo >= 0.5 || !caja.iter().all(|v| v.is_finite()) {
        return Cobertura::Area(regla);
    }
    // 2. ¿Se pisan? En unas cuantas filas, la suma de áreas de un relleno sin solapes vale 1
    //    en el interior y nunca pasa de 1; el polvo casi nunca da 1 justo y pasa a menudo.
    let (x0, x1) = (caja[0].floor() as i32, caja[2].ceil() as i32);
    let (y0, y1) = (caja[1].floor() as i32, caja[3].ceil() as i32);
    if x1 <= x0 || y1 <= y0 {
        return Cobertura::Area(regla);
    }
    let filas = ((y1 - y0) as usize).min(POLVO_FILAS);
    let mut acc = crate::raster::Acumulador::default();
    let (mut cubiertos, mut unidad, mut encima) = (0u64, 0u64, 0u64);
    for k in 0..filas {
        let y = y0 + ((2 * k + 1) * (y1 - y0) as usize / (2 * filas)) as i32;
        acc.preparar(x0, y, (x1 - x0) as usize, 1);
        for f in formas {
            acc.forma(f);
        }
        let (c, u, e) = acc.recuento();
        cubiertos += c;
        unidad += u;
        encima += e;
    }
    if cubiertos > 0 && unidad * 50 < cubiertos && encima * 20 > cubiertos {
        Cobertura::Vueltas
    } else {
        Cobertura::Area(regla)
    }
}

fn subcamino(f: &Forma, i: usize) -> &[[f32;4]] {
    let a = f.subcaminos[i] as usize;
    let b = f.subcaminos.get(i+1).map_or(f.segs.len(), |&x| x as usize);
    &f.segs[a..b]
}

/// Pinta una textura (premultiplicada) con interpolación bilineal.
pub struct PintorTextura {
    pub tex: Arc<Textura>,
    /// Dispositivo → píxeles de textura.
    pub inv: Matriz,
}

impl Pintor for PintorTextura {
    fn fila(&self, y: i32, x0: i32, out: &mut [[f32; 4]]) {
        let t = &self.tex;
        let (w, h) = (t.w as isize, t.h as isize);
        let yc = y as f64 + 0.5;
        let (mut u, mut v) = self.inv.aplicar(x0 as f64 + 0.5, yc);
        let (du, dv) = (self.inv.a, self.inv.b);
        let muestra = |ix: isize, iy: isize| -> [f32; 4] {
            if ix < 0 || iy < 0 || ix >= w || iy >= h {
                [0.0; 4]
            } else {
                t.px[(iy * w + ix) as usize]
            }
        };
        for o in out.iter_mut() {
            let (fu, fv) = (u - 0.5, v - 0.5);
            let (iu, iv) = (fu.floor(), fv.floor());
            let (a, b) = ((fu - iu) as f32, (fv - iv) as f32);
            let (iu, iv) = (iu as isize, iv as isize);
            let p00 = muestra(iu, iv);
            let p10 = muestra(iu + 1, iv);
            let p01 = muestra(iu, iv + 1);
            let p11 = muestra(iu + 1, iv + 1);
            for c in 0..4 {
                let top = p00[c] + (p10[c] - p00[c]) * a;
                let bot = p01[c] + (p11[c] - p01[c]) * a;
                o[c] = top + (bot - top) * b;
            }
            u += du;
            v += dv;
        }
    }
}
