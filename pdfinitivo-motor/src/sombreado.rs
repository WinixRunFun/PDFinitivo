//! Sombreados (ISO 32000-1 §8.7.4.5): tipos 1 (función), 2 (axial), 3 (radial) y 4–7 (mallas).
//!
//! Los tipos 1–3 son pintores que evalúan en el centro de cada píxel. Las mallas se rasterizan
//! aparte, con 4×4 muestras por píxel y respetando el orden de pintado (el último triángulo gana
//! en cada muestra), en paralelo por franjas; el resultado es una textura.

use crate::color::{self, Espacio};
use crate::contenido::{Interprete, PintorTextura, Textura};
use crate::documento::Documento;
use crate::funciones::{self, Func};
use crate::geom::Matriz;
use crate::lista::*;
use crate::objetos::*;
use crate::raster::{Aplanador, Regla};
use std::sync::Arc;

mod rejilla;

pub struct Sombreado {
    pub tipo: i64,
    pub espacio: Espacio,
    pub funcion: Option<Arc<Func>>,
    pub dic: Dic,
    pub stream: Option<Arc<Stream>>,
    pub fondo: Option<[f32; 3]>,
    pub caja: Option<[f64; 4]>,
}

pub fn cargar(doc: &Documento, o: &Objeto, recursos: &Dic) -> Option<Sombreado> {
    let o = doc.resolver(o);
    let dic = o.dic()?.clone();
    let tipo = doc.get(&dic, b"ShadingType").entero()?;
    let espacio = color::cargar(doc, &doc.get(&dic, b"ColorSpace"), recursos, 0);
    let funcion = match dic.get(b"Function") {
        Some(f) => funciones::cargar(doc, f).map(Arc::new),
        None => None,
    };
    let bg = color::nums(doc, &doc.get(&dic, b"Background"));
    let fondo = if bg.is_empty() { None } else { Some(espacio.a_rgb(&bg)) };
    let bb = color::nums(doc, &doc.get(&dic, b"BBox"));
    let caja = if bb.len() >= 4 { Some([bb[0].min(bb[2]), bb[1].min(bb[3]), bb[0].max(bb[2]), bb[1].max(bb[3])]) } else { None };
    Some(Sombreado { tipo, espacio, funcion, dic, stream: o.stream().cloned(), fondo, caja })
}

/// Color de un punto dado por componentes (o por t si hay función).
fn color_de(s: &Sombreado, v: &[f64]) -> [f32; 3] {
    match &s.funcion {
        Some(f) => {
            let mut c = vec![0.0; f.salidas().max(s.espacio.n())];
            f.evaluar(v, &mut c);
            s.espacio.a_rgb(&c)
        }
        None => s.espacio.a_rgb(v),
    }
}

/// Tabla de 1024 colores para t en [t0, t1].
fn tabla(s: &Sombreado, t0: f64, t1: f64) -> Vec<[f32; 3]> {
    (0..1024).map(|i| color_de(s, &[t0 + (t1 - t0) * i as f64 / 1023.0])).collect()
}

struct Axial {
    inv: Matriz,
    p0: (f64, f64),
    d: (f64, f64),
    den: f64,
    ext: (bool, bool),
    lut: Vec<[f32; 3]>,
}

impl Pintor for Axial {
    fn fila(&self, y: i32, x0: i32, out: &mut [[f32; 4]]) {
        let (mut px, mut py) = self.inv.aplicar(x0 as f64 + 0.5, y as f64 + 0.5);
        for o in out.iter_mut() {
            let mut s = ((px - self.p0.0) * self.d.0 + (py - self.p0.1) * self.d.1) / self.den;
            *o = [0.0; 4];
            let mut vale = true;
            if s < 0.0 {
                if self.ext.0 {
                    s = 0.0
                } else {
                    vale = false
                }
            } else if s > 1.0 {
                if self.ext.1 {
                    s = 1.0
                } else {
                    vale = false
                }
            }
            if vale && s.is_finite() {
                let c = self.lut[(s * 1023.0 + 0.5) as usize];
                *o = [c[0], c[1], c[2], 1.0];
            }
            px += self.inv.a;
            py += self.inv.b;
        }
    }
}

struct Radial {
    inv: Matriz,
    c0: (f64, f64, f64),
    c1: (f64, f64, f64),
    ext: (bool, bool),
    lut: Vec<[f32; 3]>,
}

impl Radial {
    /// Mayor s con r(s) >= 0 tal que el punto está en el círculo s.
    fn s(&self, x: f64, y: f64) -> Option<f64> {
        let (x0, y0, r0) = self.c0;
        let (x1, y1, r1) = self.c1;
        let (cdx, cdy, dr) = (x1 - x0, y1 - y0, r1 - r0);
        let (pdx, pdy) = (x - x0, y - y0);
        let a = cdx * cdx + cdy * cdy - dr * dr;
        let b = pdx * cdx + pdy * cdy + r0 * dr;
        let c = pdx * pdx + pdy * pdy - r0 * r0;
        let ok = |s: f64| -> bool {
            r0 + s * dr >= 0.0 && ((s >= 0.0 || self.ext.0) && (s <= 1.0 || self.ext.1))
        };
        let candidatos: [f64; 2] = if a.abs() < 1e-12 {
            if b.abs() < 1e-300 {
                return None;
            }
            let s = c / (2.0 * b);
            [s, f64::NAN]
        } else {
            let disc = b * b - a * c;
            if disc < 0.0 {
                return None;
            }
            let r = disc.sqrt();
            let (s1, s2) = ((b + r) / a, (b - r) / a);
            if s1 > s2 {
                [s1, s2]
            } else {
                [s2, s1]
            }
        };
        for s in candidatos {
            if s.is_finite() && ok(s) {
                return Some(s.clamp(0.0, 1.0));
            }
        }
        None
    }
}

impl Pintor for Radial {
    fn fila(&self, y: i32, x0: i32, out: &mut [[f32; 4]]) {
        let (mut px, mut py) = self.inv.aplicar(x0 as f64 + 0.5, y as f64 + 0.5);
        for o in out.iter_mut() {
            *o = match self.s(px, py) {
                Some(s) => {
                    let c = self.lut[(s * 1023.0 + 0.5) as usize];
                    [c[0], c[1], c[2], 1.0]
                }
                None => [0.0; 4],
            };
            px += self.inv.a;
            py += self.inv.b;
        }
    }
}

struct PorFuncion {
    inv: Matriz,
    dominio: [f64; 4],
    func: Arc<Func>,
    espacio: Espacio,
}

/// Puntos que se evalúan juntos en un sombreado por función.
const PUNTOS_POR_BLOQUE: usize = 4096;

impl Pintor for PorFuncion {
    fn fila(&self, y: i32, x0: i32, out: &mut [[f32; 4]]) {
        let ancho = out.len();
        self.bloque(y, x0, ancho, out);
    }

    // Una función con bucles tarda distinto en cada punto. Con muchos puntos a la vez, los
    // que acaban pronto dejan su sitio a otros y el evaluador trabaja siempre a lote lleno.
    fn filas_por_bloque(&self, ancho: usize) -> usize {
        (PUNTOS_POR_BLOQUE / ancho.max(1)).clamp(1, 64)
    }

    fn bloque(&self, y: i32, x0: i32, ancho: usize, out: &mut [[f32; 4]]) {
        let n = out.len();
        let mut xs = Vec::with_capacity(n * 2);
        for k in 0..n.div_ceil(ancho.max(1)) {
            let (mut px, mut py) = self.inv.aplicar(x0 as f64 + 0.5, (y + k as i32) as f64 + 0.5);
            for _ in 0..ancho.min(n - k * ancho) {
                xs.push(px);
                xs.push(py);
                px += self.inv.a;
                py += self.inv.b;
            }
        }
        let m = self.func.salidas().max(1);
        let mut ys = vec![0.0; n * m];
        self.func.evaluar_lote(&xs, &mut ys, n);
        let d = self.dominio;
        for i in 0..n {
            let (x, y) = (xs[2 * i], xs[2 * i + 1]);
            out[i] = if x >= d[0] && x <= d[1] && y >= d[2] && y <= d[3] {
                let c = self.espacio.a_rgb(&ys[i * m..(i + 1) * m]);
                [c[0], c[1], c[2], 1.0]
            } else {
                [0.0; 4]
            };
        }
    }
}

/// Pintor del sombreado con la matriz `m` (espacio del sombreado → dispositivo).
/// `lienzo`: tamaño del dispositivo (para las mallas, que se rasterizan ya).
pub fn pintor(doc: &Documento, s: &Sombreado, m: &Matriz, lienzo: (u32, u32), hilos: usize) -> Option<Arc<dyn Pintor>> {
    let inv = m.inversa()?;
    let d = &s.dic;
    match s.tipo {
        1 => {
            let dom = color::nums(doc, &doc.get(d, b"Domain"));
            let dominio = if dom.len() >= 4 { [dom[0], dom[1], dom[2], dom[3]] } else { [0.0, 1.0, 0.0, 1.0] };
            let mat = Matriz::de(&color::nums(doc, &doc.get(d, b"Matrix")));
            let inv = mat.por(m).inversa()?;
            Some(Arc::new(PorFuncion { inv, dominio, func: s.funcion.clone()?, espacio: s.espacio.clone() }))
        }
        2 | 3 => {
            let c = color::nums(doc, &doc.get(d, b"Coords"));
            let dom = color::nums(doc, &doc.get(d, b"Domain"));
            let (t0, t1) = if dom.len() >= 2 { (dom[0], dom[1]) } else { (0.0, 1.0) };
            let ext = doc.get(d, b"Extend");
            let ext = ext.lista().map(|l| (l.first().and_then(|b| b.bool()).unwrap_or(false), l.get(1).and_then(|b| b.bool()).unwrap_or(false))).unwrap_or((false, false));
            let lut = tabla(s, t0, t1);
            if s.tipo == 2 {
                if c.len() < 4 {
                    return None;
                }
                let dd = (c[2] - c[0], c[3] - c[1]);
                let den = dd.0 * dd.0 + dd.1 * dd.1;
                if den == 0.0 {
                    return None;
                }
                Some(Arc::new(Axial { inv, p0: (c[0], c[1]), d: dd, den, ext, lut }))
            } else {
                if c.len() < 6 {
                    return None;
                }
                Some(Arc::new(Radial { inv, c0: (c[0], c[1], c[2]), c1: (c[3], c[4], c[5]), ext, lut }))
            }
        }
        4..=7 => {
            let datos = doc.decodificar(s.stream.as_ref()?).datos;
            let tex = textura_malla(doc, s, &datos, m, lienzo, hilos)?;
            Some(Arc::new(PintorTextura { tex: Arc::new(tex), inv: Matriz::ID }))
        }
        _ => None,
    }
}

// Conservamos solo referencias débiles. La lista de dibujo decide la vida de la textura.
pub(crate) struct MallaReciente {
    stream: std::sync::Weak<Stream>,
    matriz: [u64; 6],
    lienzo: (u32, u32),
    pintor: std::sync::Weak<dyn Pintor>,
}

fn pintor_sh(it: &Interprete, s: &Sombreado, m: &Matriz) -> Option<Arc<dyn Pintor>> {
    let lienzo = (it.lista.ancho, it.lista.alto);
    if !(4..=7).contains(&s.tipo) || !espacio_autonomo(it, s) {
        return pintor(it.doc, s, m, lienzo, it.hilos);
    }
    // El stream de una malla es también su diccionario: datos, función y espacio de color
    // van dentro, salvo un espacio con nombre de recurso (excluido arriba). El recorte,
    // alfa, modo y máscara se aplican después de generar este pintor y no forman parte de él.
    let stream = Arc::downgrade(s.stream.as_ref()?);
    let matriz = [m.a, m.b, m.c, m.d, m.e, m.f].map(f64::to_bits);
    let cache = &it.caches.malla;
    if let Some(c) = cache.lock().unwrap().as_ref() {
        if c.stream.ptr_eq(&stream) && c.matriz == matriz && c.lienzo == lienzo {
            if let Some(p) = c.pintor.upgrade() {
                return Some(p);
            }
        }
    }
    let p = pintor(it.doc, s, m, lienzo, it.hilos)?;
    *cache.lock().unwrap() = Some(MallaReciente { stream, matriz, lienzo, pintor: Arc::downgrade(&p) });
    Some(p)
}

/// El espacio de color no depende de los recursos de quien pinta: un nombre de dispositivo,
/// o una lista cuyos nombres no coinciden con ningún espacio con nombre de los recursos.
fn espacio_autonomo(it: &Interprete, s: &Sombreado) -> bool {
    let cs = it.doc.resolver(s.dic.get(b"ColorSpace").unwrap_or(&NULO));
    let propios = it.doc.get(&it.est.recursos, b"ColorSpace");
    let de_recurso = |n: &[u8]| propios.dic().is_some_and(|d| d.contiene(n));
    match &cs {
        Objeto::Nombre(_) => matches!(cs.nombre(), Some(b"DeviceRGB" | b"DeviceGray" | b"DeviceCMYK" | b"RGB" | b"G" | b"CMYK")),
        Objeto::Lista(l) => l.iter().all(|o| o.nombre().is_none_or(|n| !de_recurso(n))),
        _ => false,
    }
}

/// Operador `sh`: pinta el sombreado en todo el recorte actual.
pub fn operador_sh(it: &mut Interprete, nm: &[u8]) {
    let shs = it.doc.get(&it.est.recursos, b"Shading");
    let o = match shs.dic().and_then(|d| d.get(nm)).cloned() {
        Some(o) => o,
        None => return,
    };
    let s = match cargar(it.doc, &o, &it.est.recursos) {
        Some(s) => s,
        None => return,
    };
    let m = it.est.ctm;
    let p = match pintor_sh(it, &s, &m) {
        Some(p) => p,
        None => return,
    };
    // Forma: la BBox del sombreado, o todo el lienzo.
    let forma = match s.caja {
        Some(b) => it.forma_rect(b),
        None => {
            let l = it.lienzo;
            let mut ap = Aplanador::new(l);
            ap.mover(l[0], l[1]);
            ap.linea(l[2], l[1]);
            ap.linea(l[2], l[3]);
            ap.linea(l[0], l[3]);
            ap.cerrar();
            ap.terminar()
        }
    };
    let comp = Comp { alfa: it.est.ca, modo: it.est.modo, mascara: it.est.mascara.clone() };
    it.lista.ordenes.push(Orden::Pintar { forma: Arc::new(forma), cob: Cobertura::Area(Regla::NoNula), fuente: Fuente::Pintor(p), comp });
}

// ------------------------------------------------------------------ mallas

/// Valor de un vértice antes de pasarlo a RGB: las componentes en el espacio del sombreado,
/// o el parámetro t de la función en [0]. Se interpola así y se convierte en cada muestra,
/// como pide la norma (ISO 32000-1 §8.7.4.5.5): con una función o con un espacio no lineal
/// (CMYK, Lab…), convertir en los vértices e interpolar después da otro color.
pub type Valor = [f32; 4];

/// Triángulo en espacio del sombreado: vértices y su valor sin convertir.
#[derive(Clone, Copy)]
pub struct Tri {
    pub p: [(f64, f64); 3],
    pub c: [Valor; 3],
}

/// Muestras por píxel y eje al rasterizar mallas.
const MUESTRAS: f64 = 4.0;

/// Punto del sombreado → posición en muestras, redondeada a 2⁻¹² de muestra. Es la resolución
/// que ya tiene un f32 cerca de 4096; fijarla en todo el lienzo hace exactas las cuentas de
/// `Aristas` y funde vértices que solo difieren en el redondeo.
#[inline]
pub(crate) fn a_muestras(m: &Matriz, p: (f64, f64)) -> (f32, f32) {
    // Sumar y restar 1,5·2⁴⁰ deja la unidad del último bit de un f64 en 2⁻¹².
    const IMAN: f64 = 1.5 * (1u64 << 40) as f64;
    let (x, y) = m.aplicar(p.0, p.1);
    (((x * MUESTRAS + IMAN) - IMAN) as f32, ((y * MUESTRAS + IMAN) - IMAN) as f32)
}

/// Pertenencia de una muestra a un triángulo y sus pesos baricéntricos.
///
/// Cada lado se evalúa siempre con los extremos en el mismo orden (el menor primero). Así, los
/// dos triángulos que comparten un lado obtienen el mismo número con signo contrario, y una
/// muestra no puede quedar fuera de ambos por redondeo. El borde está incluido: si la muestra
/// cae justo en el lado, la contienen los dos y gana el último pintado. Con coordenadas dentro
/// de ±8192 muestras las cuentas en f64 son además exactas.
#[derive(Clone, Copy)]
pub(crate) struct Aristas {
    /// Lado opuesto a cada vértice: origen (x, y) y coeficientes (a, b) de e = a·(y−y0) − b·(x−x0).
    lado: [[f64; 4]; 3],
    inv: f64,
}

impl Aristas {
    /// `None` si el triángulo no tiene área.
    #[inline]
    pub(crate) fn nueva(p: [(f32, f32); 3]) -> Option<Aristas> {
        let p = p.map(|(x, y)| (x as f64, y as f64));
        let mut lado = [[0.0; 4]; 3];
        for (k, l) in lado.iter_mut().enumerate() {
            let (a, b) = (p[(k + 1) % 3], p[(k + 2) % 3]);
            let directo = a.0 < b.0 || (a.0 == b.0 && a.1 <= b.1);
            let (o, f, s) = if directo { (a, b, 1.0) } else { (b, a, -1.0) };
            *l = [o.0, o.1, s * (f.0 - o.0), s * (f.1 - o.1)];
        }
        let mut t = Aristas { lado, inv: 1.0 };
        let det = t.valores(t.columna(p[0].0), p[0].1)[0];
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        if det < 0.0 {
            for l in &mut t.lado {
                l[2] = -l[2];
                l[3] = -l[3];
            }
        }
        t.inv = 1.0 / det.abs();
        Some(t)
    }

    /// Parte de las tres funciones que solo depende de x.
    #[inline(always)]
    pub(crate) fn columna(&self, x: f64) -> [f64; 3] {
        self.lado.map(|l| l[3] * (x - l[0]))
    }

    #[inline(always)]
    fn valores(&self, col: [f64; 3], y: f64) -> [f64; 3] {
        let l = &self.lado;
        [l[0][2] * (y - l[0][1]) - col[0], l[1][2] * (y - l[1][1]) - col[1], l[2][2] * (y - l[2][1]) - col[2]]
    }

    /// Pesos de los tres vértices en (x, y), o `None` si la muestra cae fuera.
    #[inline(always)]
    pub(crate) fn pesos(&self, col: [f64; 3], y: f64) -> Option<[f32; 3]> {
        let e = self.valores(col, y);
        if e[0] < 0.0 || e[1] < 0.0 || e[2] < 0.0 {
            return None;
        }
        Some(e.map(|v| (v * self.inv) as f32))
    }
}

/// Paso de un `Valor` interpolado a RGB.
pub(crate) enum Conversion<'a> {
    /// Espacios de más de 4 componentes: el vértice ya trae RGB (se interpola en RGB, aproximado).
    Rgb,
    Espacio(&'a Espacio, usize),
    Funcion { t0: f64, t1: f64, lut: &'a [[f32; 3]] },
}

impl Conversion<'_> {
    #[inline]
    pub(crate) fn rgb(&self, v: &Valor) -> [f32; 3] {
        match self {
            Conversion::Rgb => [v[0], v[1], v[2]],
            // Mismo resultado que `a_rgb`, sin pasar por f64.
            Conversion::Espacio(Espacio::Rgb, _) => [v[0].clamp(0.0, 1.0), v[1].clamp(0.0, 1.0), v[2].clamp(0.0, 1.0)],
            Conversion::Espacio(Espacio::Gris, _) => {
                let g = v[0].clamp(0.0, 1.0);
                [g, g, g]
            }
            Conversion::Espacio(e, n) => e.a_rgb(&[v[0] as f64, v[1] as f64, v[2] as f64, v[3] as f64][..*n]),
            Conversion::Funcion { t0, t1, lut } => {
                let t = v[0] as f64;
                let s = if t1 != t0 { ((t - t0) / (t1 - t0)).clamp(0.0, 1.0) } else { 0.0 };
                lut[(s * 1023.0 + 0.5) as usize]
            }
        }
    }
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    #[inline]
    fn leer(&mut self, n: u32) -> Option<u64> {
        if n == 0 {
            return Some(0);
        }
        // Rápido: alineado a byte.
        if self.pos % 8 == 0 && n % 8 == 0 {
            let b = self.pos / 8;
            let k = (n / 8) as usize;
            if b + k > self.d.len() {
                return None;
            }
            let mut v = 0u64;
            for i in 0..k {
                v = (v << 8) | self.d[b + i] as u64;
            }
            self.pos += n as usize;
            return Some(v);
        }
        if self.pos + n as usize > self.d.len() * 8 {
            return None;
        }
        let mut v = 0u64;
        for _ in 0..n {
            let b = (self.d[self.pos / 8] >> (7 - self.pos % 8)) & 1;
            v = (v << 1) | b as u64;
            self.pos += 1;
        }
        Some(v)
    }
    fn alinear(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }
}

/// Formato de los datos de una malla: cómo se leen coordenadas y componentes. Lo comparten
/// la ruta general y la rejilla.
pub(crate) struct Formato<'a> {
    bpc: u32,
    bpcomp: u32,
    bpf: u32,
    dec: Vec<f64>,
    /// Componentes por vértice en el fichero (1 si hay función). Sin tope: un DeviceN puede
    /// tener 9 tintas o más, y todas ocupan sitio en el registro.
    ncomp: usize,
    maxc: f64,
    maxk: f64,
    espacio: &'a Espacio,
    tabla_f: Option<(f64, f64, Vec<[f32; 3]>)>,
    /// Con componentes de hasta 8 bits, el valor decodificado de cada código (misma expresión).
    componentes: Option<Vec<[f64; 256]>>,
}

impl<'a> Formato<'a> {
    fn nuevo(doc: &Documento, s: &'a Sombreado) -> Option<Formato<'a>> {
        let d = &s.dic;
        let bpc = doc.get(d, b"BitsPerCoordinate").entero().unwrap_or(16).clamp(1, 32) as u32;
        let bpcomp = doc.get(d, b"BitsPerComponent").entero().unwrap_or(8).clamp(1, 16) as u32;
        let bpf = doc.get(d, b"BitsPerFlag").entero().unwrap_or(8).clamp(0, 8) as u32;
        let dec = color::nums(doc, &doc.get(d, b"Decode"));
        if dec.len() < 6 {
            return None;
        }
        let ncomp = if s.funcion.is_some() { 1 } else { s.espacio.n() }.max(1);
        let tabla_f = s.funcion.as_ref().map(|_| {
            let (t0, t1) = (dec[4], dec.get(5).copied().unwrap_or(1.0));
            (t0, t1, tabla(s, t0, t1))
        });
        let maxk = ((1u64 << bpcomp) - 1) as f64;
        let componentes = (bpcomp <= 8).then(|| {
            (0..ncomp)
                .map(|k| {
                    let (lo, hi) = (dec.get(4 + 2 * k).copied().unwrap_or(0.0), dec.get(5 + 2 * k).copied().unwrap_or(1.0));
                    std::array::from_fn(|v| v as f64 / maxk * (hi - lo) + lo)
                })
                .collect()
        });
        Some(Formato {
            bpc,
            bpcomp,
            bpf,
            maxc: ((1u64 << bpc) - 1) as f64,
            maxk,
            dec,
            ncomp,
            espacio: &s.espacio,
            tabla_f,
            componentes,
        })
    }

    pub(crate) fn conversion(&self) -> Conversion<'_> {
        match &self.tabla_f {
            Some((t0, t1, lut)) => Conversion::Funcion { t0: *t0, t1: *t1, lut },
            None if self.ncomp <= 4 => Conversion::Espacio(self.espacio, self.ncomp),
            None => Conversion::Rgb,
        }
    }

    /// Bits útiles de un vértice sin bandera.
    fn bits_vertice(&self) -> usize {
        2 * self.bpc as usize + self.ncomp * self.bpcomp as usize
    }

    /// Bytes que ocupa un vértice de tipo 5: cada vértice empieza en un byte nuevo
    /// (los bits sobrantes del último byte son relleno).
    fn paso_vertice(&self) -> usize {
        self.bits_vertice().div_ceil(8)
    }

    /// Si coordenadas y componentes ocupan bytes enteros, se puede leer sin `Bits`.
    fn bytes_enteros(&self) -> bool {
        self.bpc % 8 == 0 && self.bpcomp % 8 == 0
    }

    fn coordenada(&self, b: &mut Bits) -> Option<(f64, f64)> {
        let dec = &self.dec;
        let x = b.leer(self.bpc)? as f64 / self.maxc * (dec[1] - dec[0]) + dec[0];
        let y = b.leer(self.bpc)? as f64 / self.maxc * (dec[3] - dec[2]) + dec[2];
        Some((x, y))
    }

    #[inline]
    fn componente(&self, k: usize, v: u64) -> f64 {
        match &self.componentes {
            Some(t) => t[k][v as usize],
            None => {
                let (lo, hi) = (self.dec.get(4 + 2 * k).copied().unwrap_or(0.0), self.dec.get(5 + 2 * k).copied().unwrap_or(1.0));
                v as f64 / self.maxk * (hi - lo) + lo
            }
        }
    }

    /// Componentes decodificadas → `Valor` (sin convertir, salvo espacios de más de 4).
    #[inline]
    fn valor(&self, cs: &[f64]) -> Valor {
        if self.tabla_f.is_some() || self.ncomp <= 4 {
            [cs[0] as f32, cs[1] as f32, cs[2] as f32, cs[3] as f32]
        } else {
            let [r, g, b] = self.espacio.a_rgb(&cs[..self.ncomp]);
            [r, g, b, 0.0]
        }
    }

    /// Lee las `ncomp` componentes con `leer` y las pasa a `Valor`.
    #[inline]
    fn color_con(&self, mut leer: impl FnMut(usize) -> Option<u64>) -> Option<Valor> {
        let mut pocas = [0.0f64; 8];
        let mut muchas = Vec::new();
        let cs: &mut [f64] = if self.ncomp <= 8 {
            &mut pocas
        } else {
            muchas.resize(self.ncomp, 0.0);
            &mut muchas
        };
        for (k, c) in cs.iter_mut().enumerate().take(self.ncomp) {
            *c = self.componente(k, leer(k)?);
        }
        Some(self.valor(cs))
    }

    fn color(&self, b: &mut Bits) -> Option<Valor> {
        self.color_con(|_| b.leer(self.bpcomp))
    }

    /// Un vértice (coordenadas y color), sin bandera ni relleno.
    fn vertice(&self, b: &mut Bits) -> Option<((f64, f64), Valor)> {
        let p = self.coordenada(b)?;
        Some((p, self.color(b)?))
    }

    #[inline]
    fn entero_be(q: &[u8]) -> u64 {
        match *q {
            [a] => a as u64,
            [a, b] => u16::from_be_bytes([a, b]) as u64,
            [a, b, c] => (u16::from_be_bytes([a, b]) as u64) << 8 | c as u64,
            [a, b, c, d] => u32::from_be_bytes([a, b, c, d]) as u64,
            _ => q.iter().fold(0u64, |v, &b| (v << 8) | b as u64),
        }
    }

    #[inline]
    fn xy_bytes(&self, p: &[u8]) -> (f64, f64) {
        let nc = self.bpc as usize / 8;
        let dec = &self.dec;
        let x = Self::entero_be(&p[..nc]) as f64 / self.maxc * (dec[1] - dec[0]) + dec[0];
        let y = Self::entero_be(&p[nc..2 * nc]) as f64 / self.maxc * (dec[3] - dec[2]) + dec[2];
        (x, y)
    }

    #[inline]
    fn color_vertice(&self, p: &[u8]) -> Valor {
        if self.bytes_enteros() {
            let (nc, nk) = (self.bpc as usize / 8, self.bpcomp as usize / 8);
            self.color_con(|k| Some(Self::entero_be(&p[2 * nc + k * nk..2 * nc + (k + 1) * nk])))
                .unwrap_or_default()
        } else {
            self.color(&mut Bits { d: p, pos: 2 * self.bpc as usize }).unwrap_or_default()
        }
    }
}

/// Textura de una malla (tipos 4 a 7) en el dispositivo.
fn textura_malla(doc: &Documento, s: &Sombreado, datos: &[u8], m: &Matriz, lienzo: (u32, u32), hilos: usize) -> Option<Textura> {
    let fmt = Formato::nuevo(doc, s)?;
    let conv = fmt.conversion();
    if let Some(tex) = rejilla::intentar(doc, s, &fmt, &conv, datos, m, lienzo, hilos) {
        return Some(tex);
    }
    let tris = triangulos(doc, s, &fmt, datos);
    Some(rasterizar_malla(&tris, &conv, m, lienzo, hilos))
}

type Vert = ((f64, f64), Valor);

fn triangulos(doc: &Documento, s: &Sombreado, fmt: &Formato, datos: &[u8]) -> Vec<Tri> {
    let mut b = Bits { d: datos, pos: 0 };
    let mut tris = Vec::new();
    let tri = |a: Vert, b: Vert, c: Vert| Tri { p: [a.0, b.0, c.0], c: [a.1, b.1, c.1] };
    match s.tipo {
        4 => {
            // Cada registro: bandera, coordenadas y color, y empieza en un byte nuevo.
            // Con bandera 0, los dos registros siguientes también traen bandera (se ignora).
            let registro = |b: &mut Bits| -> Option<(u64, Vert)> {
                let f = b.leer(fmt.bpf)?;
                let v = fmt.vertice(b)?;
                b.alinear();
                Some((f, v))
            };
            let (mut va, mut vb, mut vc): (Option<Vert>, Option<Vert>, Option<Vert>) = (None, None, None);
            while let Some((f, v)) = registro(&mut b) {
                match f {
                    0 => {
                        let (Some((_, v2)), Some((_, v3))) = (registro(&mut b), registro(&mut b)) else { break };
                        (va, vb, vc) = (Some(v), Some(v2), Some(v3));
                    }
                    // Comparte el lado B–C del anterior.
                    1 => (va, vb, vc) = (vb, vc, Some(v)),
                    // Comparte el lado A–C del anterior.
                    _ => (vb, vc) = (vc, Some(v)),
                }
                if let (Some(a), Some(bb), Some(c)) = (va, vb, vc) {
                    tris.push(tri(a, bb, c));
                }
            }
        }
        5 => {
            let vpr = doc.get(&s.dic, b"VerticesPerRow").entero().unwrap_or(2).max(2) as usize;
            let mut previa: Vec<Vert> = Vec::new();
            'filas: loop {
                let mut fila = Vec::with_capacity(vpr);
                for _ in 0..vpr {
                    let Some(v) = fmt.vertice(&mut b) else { break 'filas };
                    b.alinear();
                    fila.push(v);
                }
                if !previa.is_empty() {
                    for i in 0..vpr - 1 {
                        let (a, bb, c, dd) = (previa[i], previa[i + 1], fila[i], fila[i + 1]);
                        tris.push(tri(a, bb, c));
                        tris.push(tri(bb, dd, c));
                    }
                }
                previa = fila;
            }
        }
        6 | 7 => {
            let npts = if s.tipo == 6 { 12 } else { 16 };
            let mut prev: Option<([[(f64, f64); 4]; 4], [Valor; 4])> = None;
            while let Some(f) = b.leer(fmt.bpf) {
                let nuevos = if f == 0 { npts } else { npts - 4 };
                let ncol = if f == 0 { 4 } else { 2 };
                let pts: Option<Vec<_>> = (0..nuevos).map(|_| fmt.coordenada(&mut b)).collect();
                let cols: Option<Vec<_>> = (0..ncol).map(|_| fmt.color(&mut b)).collect();
                b.alinear();
                let (Some(pts), Some(cols)) = (pts, cols) else { break };
                // Puntos en el orden del fichero (12 de borde y, en el tipo 7, 4 interiores).
                let mut orden = [(0.0, 0.0); 16];
                let mut col = [[0.0f32; 4]; 4];
                if f == 0 {
                    orden[..nuevos].copy_from_slice(&pts);
                    col.copy_from_slice(&cols);
                } else {
                    let Some((q, pc)) = &prev else { break };
                    // Lado compartido del parche anterior (4 puntos y 2 colores) según la bandera.
                    let (lado, c2) = match f {
                        1 => ([q[0][3], q[1][3], q[2][3], q[3][3]], [pc[1], pc[2]]),
                        2 => ([q[3][3], q[3][2], q[3][1], q[3][0]], [pc[2], pc[3]]),
                        _ => ([q[3][0], q[2][0], q[1][0], q[0][0]], [pc[3], pc[0]]),
                    };
                    orden[..4].copy_from_slice(&lado);
                    orden[4..npts].copy_from_slice(&pts);
                    col = [c2[0], c2[1], cols[0], cols[1]];
                }
                let mut p = [[(0.0, 0.0); 4]; 4];
                for (k, &(i, j)) in ORDEN_PARCHE.iter().enumerate().take(npts) {
                    p[i][j] = orden[k];
                }
                if s.tipo == 6 {
                    interiores_coons(&mut p);
                }
                parche_a_triangulos(&p, &col, &mut tris);
                prev = Some((p, col));
            }
        }
        _ => {}
    }
    tris
}

/// Posición (i, j) de cada punto de un parche en el orden del fichero: i recorre u y j recorre v.
/// Los 12 primeros son el borde (p00 → p03 → p33 → p30 → p10); los 4 últimos, el interior.
const ORDEN_PARCHE: [(usize, usize); 16] =
    [(0, 0), (0, 1), (0, 2), (0, 3), (1, 3), (2, 3), (3, 3), (3, 2), (3, 1), (3, 0), (2, 0), (1, 0), (1, 1), (1, 2), (2, 2), (2, 1)];

/// Puntos interiores con los que un parche de Coons (tipo 6) es el parche bicúbico (tipo 7)
/// equivalente (ISO 32000-1 §8.7.4.5.8).
fn interiores_coons(p: &mut [[(f64, f64); 4]; 4]) {
    let q = *p;
    let r = |sel: fn((f64, f64)) -> f64| {
        let v = |i: usize, j: usize| sel(q[i][j]);
        [
            (-4.0 * v(0, 0) + 6.0 * (v(0, 1) + v(1, 0)) - 2.0 * (v(0, 3) + v(3, 0)) + 3.0 * (v(3, 1) + v(1, 3)) - v(3, 3)) / 9.0,
            (-4.0 * v(0, 3) + 6.0 * (v(0, 2) + v(1, 3)) - 2.0 * (v(0, 0) + v(3, 3)) + 3.0 * (v(3, 2) + v(1, 0)) - v(3, 0)) / 9.0,
            (-4.0 * v(3, 3) + 6.0 * (v(3, 2) + v(2, 3)) - 2.0 * (v(3, 0) + v(0, 3)) + 3.0 * (v(2, 0) + v(0, 2)) - v(0, 0)) / 9.0,
            (-4.0 * v(3, 0) + 6.0 * (v(3, 1) + v(2, 0)) - 2.0 * (v(3, 3) + v(0, 0)) + 3.0 * (v(2, 3) + v(0, 1)) - v(0, 3)) / 9.0,
        ]
    };
    let (xs, ys) = (r(|a| a.0), r(|a| a.1));
    for (k, (i, j)) in [(1, 1), (1, 2), (2, 2), (2, 1)].into_iter().enumerate() {
        p[i][j] = (xs[k], ys[k]);
    }
}

/// Parche bicúbico (16 puntos de control) → rejilla de 8×8 celdas, 128 triángulos.
/// Posición: S(u,v) = Σᵢ Σⱼ Bᵢ(u) Bⱼ(v) pᵢⱼ. Color: bilineal entre las 4 esquinas.
/// Orden de emisión: v creciente y, dentro, u creciente; así, donde el parche se pliega,
/// queda encima la parte de mayor v (y, a igual v, de mayor u), como pide la norma.
fn parche_a_triangulos(p: &[[(f64, f64); 4]; 4], col: &[Valor; 4], tris: &mut Vec<Tri>) {
    let bern = |t: f64| {
        let mt = 1.0 - t;
        [mt * mt * mt, 3.0 * mt * mt * t, 3.0 * mt * t * t, t * t * t]
    };
    let n = 8usize;
    let mut rej = vec![((0.0, 0.0), [0.0f32; 4]); (n + 1) * (n + 1)];
    for j in 0..=n {
        for i in 0..=n {
            let (u, v) = (i as f64 / n as f64, j as f64 / n as f64);
            let (bu, bv) = (bern(u), bern(v));
            let (mut x, mut y) = (0.0, 0.0);
            for a in 0..4 {
                for b in 0..4 {
                    x += bu[a] * bv[b] * p[a][b].0;
                    y += bu[a] * bv[b] * p[a][b].1;
                }
            }
            let (uf, vf) = (u as f32, v as f32);
            let cc = std::array::from_fn(|k| (1.0 - uf) * (1.0 - vf) * col[0][k] + (1.0 - uf) * vf * col[1][k] + uf * vf * col[2][k] + uf * (1.0 - vf) * col[3][k]);
            rej[j * (n + 1) + i] = ((x, y), cc);
        }
    }
    for j in 0..n {
        for i in 0..n {
            let a = rej[j * (n + 1) + i];
            let b = rej[j * (n + 1) + i + 1];
            let c = rej[(j + 1) * (n + 1) + i];
            let d = rej[(j + 1) * (n + 1) + i + 1];
            tris.push(Tri { p: [a.0, b.0, c.0], c: [a.1, b.1, c.1] });
            tris.push(Tri { p: [b.0, d.0, c.0], c: [b.1, d.1, c.1] });
        }
    }
}

/// Rasteriza triángulos de Gouraud, 4×4 muestras por píxel, el último gana.
/// Recorre de arriba abajo y deja de calcular lo que ya está tapado (véase `rejilla`).
pub(crate) fn rasterizar_malla(tris: &[Tri], conv: &Conversion, m: &Matriz, lienzo: (u32, u32), hilos: usize) -> Textura {
    rejilla::rasterizar_lista(tris, conv, m, lienzo, hilos).unwrap_or_else(|| rasterizar_en_orden(tris, conv, m, lienzo, hilos))
}

/// Versión en orden de pintado: escribe cada muestra cada vez que un triángulo la alcanza.
/// Es la definición de referencia del orden; la otra ruta debe coincidir con ella bit a bit.
pub(crate) fn rasterizar_en_orden(tris: &[Tri], conv: &Conversion, m: &Matriz, lienzo: (u32, u32), hilos: usize) -> Textura {
    let (w, h) = (lienzo.0 as usize, lienzo.1 as usize);
    const S: usize = 4;
    // Triángulos en dispositivo (en muestras).
    let dev: Vec<([f32; 6], [Valor; 3])> = tris
        .iter()
        .map(|t| {
            let mut p = [0.0f32; 6];
            for k in 0..3 {
                (p[2 * k], p[2 * k + 1]) = a_muestras(m, t.p[k]);
            }
            (p, t.c)
        })
        .collect();
    let alto_franja = 16usize;
    let nf = h.div_ceil(alto_franja);
    // Reparto por franjas.
    let mut reparto: Vec<Vec<u32>> = vec![Vec::new(); nf];
    for (i, (p, _)) in dev.iter().enumerate() {
        let ymin = p[1].min(p[3]).min(p[5]);
        let ymax = p[1].max(p[3]).max(p[5]);
        if !(ymax >= 0.0 && ymin < (h * S) as f32) {
            continue;
        }
        let a = ((ymin.max(0.0) as usize) / (alto_franja * S)).min(nf - 1);
        let b = ((ymax.max(0.0) as usize) / (alto_franja * S)).min(nf - 1);
        for f in a..=b {
            reparto[f].push(i as u32);
        }
    }
    let franjas = crate::hilos::mapear(nf, hilos, |fi| {
        let y0 = fi * alto_franja;
        let hb = alto_franja.min(h - y0);
        let (ws, hs) = (w * S, hb * S);
        let ys0 = (y0 * S) as f32;
        // Muestras: valor y si está cubierta.
        let mut col = vec![[0.0f32; 4]; ws * hs];
        let mut cub = vec![false; ws * hs];
        for &ti in &reparto[fi] {
            let (p, c) = &dev[ti as usize];
            let (x0, y0_, x1, y1, x2, y2) = (p[0], p[1] - ys0, p[2], p[3] - ys0, p[4], p[5] - ys0);
            let Some(ar) = Aristas::nueva([(p[0], p[1]), (p[2], p[3]), (p[4], p[5])]) else { continue };
            let minx = x0.min(x1).min(x2).floor().max(0.0) as isize;
            let maxx = (x0.max(x1).max(x2).ceil() as isize).min(ws as isize - 1);
            let miny = y0_.min(y1).min(y2).floor().max(0.0) as isize;
            let maxy = (y0_.max(y1).max(y2).ceil() as isize).min(hs as isize - 1);
            if minx > maxx || miny > maxy {
                continue;
            }
            for sy in miny..=maxy {
                let py = ys0 as f64 + sy as f64 + 0.5;
                for sx in minx..=maxx {
                    let Some([l0, l1, l2]) = ar.pesos(ar.columna(sx as f64 + 0.5), py) else { continue };
                    let i = sy as usize * ws + sx as usize;
                    col[i] = std::array::from_fn(|k| l0 * c[0][k] + l1 * c[1][k] + l2 * c[2][k]);
                    cub[i] = true;
                }
            }
        }
        // Media de las muestras de cada píxel (premultiplicado: alfa = fracción cubierta).
        // El valor se convierte a RGB en cada muestra, después de interpolar.
        let mut px = vec![[0.0f32; 4]; w * hb];
        let k = 1.0 / (S * S) as f32;
        for yy in 0..hb {
            for xx in 0..w {
                let mut acc = [0.0f32; 4];
                for sy in 0..S {
                    for sx in 0..S {
                        let i = (yy * S + sy) * ws + xx * S + sx;
                        if cub[i] {
                            let c = conv.rgb(&col[i]);
                            acc[0] += c[0];
                            acc[1] += c[1];
                            acc[2] += c[2];
                            acc[3] += 1.0;
                        }
                    }
                }
                px[yy * w + xx] = [acc[0] * k, acc[1] * k, acc[2] * k, acc[3] * k];
            }
        }
        px
    });
    let mut px = Vec::with_capacity(w * h);
    for f in franjas {
        px.extend_from_slice(&f);
    }
    Textura { w, h, px }
}
