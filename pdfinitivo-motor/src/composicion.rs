//! Compositor: dibuja una `Lista` por franjas horizontales en paralelo.
//!
//! Cada franja tiene su pila de capas (grupos), su pila de recortes y su caché de máscaras suaves.
//! Píxeles RGBA premultiplicados en f32. Fórmula general de composición (ISO 32000-1 §11.3):
//!   co = cs·(1−αb) + cb·(1−αs) + αs·αb·B(Cb, Cs)      (c premultiplicados, C sin premultiplicar)
//!   αo = αs + αb − αs·αb

use crate::lista::*;
use crate::raster::{Acumulador, Regla};
use std::collections::HashMap;
use std::sync::Arc;

pub type Px = [f32; 4];

pub mod contiguas;
mod huellas;
pub use huellas::Huellas;
pub(crate) use huellas::transponer;

/// Altura de las franjas. No depende del número de hilos: los segmentos se cortan en el borde
/// de cada franja y el corte redondea, así que otra partición daría otros bytes.
pub(crate) fn altura(h: usize, _hilos: usize) -> usize {
    h.clamp(1, 32)
}

// Repartir tramos consecutivos y concatenarlos en el mismo orden conserva
// incluso el orden de las sumas de área. Evita un barrido en serie de
// decenas de millones de segmentos de un único camino.
fn repartir(segs: &[[f32; 4]], alto: usize, nf: usize, hilos: usize) -> Vec<Vec<u32>> {
    let tramo = segs.len().div_ceil(hilos.max(1)).max(262144).max(nf.saturating_mul(16));
    let construir = |k: usize| {
        let mut r = vec![Vec::new(); nf];
        let ini = k * tramo;
        for (i, sg) in segs[ini..].iter().take(tramo).enumerate() {
            let (a, b) = if sg[1] < sg[3] { (sg[1], sg[3]) } else { (sg[3], sg[1]) };
            let fa = ((a.max(0.0) as usize) / alto).min(nf - 1);
            let fb = (((b.max(0.0) as usize) / alto) + 1).min(nf);
            for f in &mut r[fa..fb] { f.push((ini + i) as u32); }
        }
        r
    };
    if segs.len() <= tramo { return construir(0); }
    let partes = crate::hilos::mapear(segs.len().div_ceil(tramo), hilos, construir);
    crate::hilos::mapear(nf, hilos, |f| {
        let mut r = Vec::with_capacity(partes.iter().map(|p| p[f].len()).sum());
        for p in &partes { r.extend_from_slice(&p[f]); }
        r
    })
}

/// Dibuja la lista. `fondo`: color opaco inicial (la página), o `None` para fondo transparente.
pub fn renderizar(lista: &Lista, fondo: Option<[f32; 3]>, hilos: usize) -> Vec<Px> {
    let mut l = Lienzo::new(lista.ancho as usize, lista.alto as usize, fondo, hilos);
    l.pintar(lista);
    l.terminar()
}

/// Página a medio pintar. Una lista de órdenes se puede pintar entera de una vez o partida en
/// varias listas consecutivas, cada una con sus recortes y grupos cerrados: el resultado es el
/// mismo, y cada trozo se puede liberar en cuanto está pintado.
pub struct Lienzo {
    w: usize,
    h: usize,
    alto_franja: usize,
    hilos: usize,
    ini: Px,
    franjas: Vec<Option<Vec<Px>>>,
}

impl Lienzo {
    pub fn new(w: usize, h: usize, fondo: Option<[f32; 3]>, hilos: usize) -> Lienzo {
        let ini = match fondo {
            Some(c) => [c[0], c[1], c[2], 1.0],
            None => [0.0; 4],
        };
        let alto_franja = altura(h, hilos).max(1);
        let nf = if w == 0 { 0 } else { h.div_ceil(alto_franja) };
        // Las franjas se crean cuando hay algo que pintar en ellas.
        Lienzo { w, h, alto_franja, hilos, ini, franjas: (0..nf).map(|_| None).collect() }
    }

    /// Qué órdenes toca cada franja (`None`: todas) y el reparto de las formas grandes.
    fn preparar(&self, lista: &Lista) -> (Option<Vec<Vec<usize>>>, Repartos) {
        let (alto_franja, nf) = (self.alto_franja, self.franjas.len());
        // Para una lista larga de formas pequeñas, evitar que cada franja
        // inspeccione cada forma. Los cambios de estado siempre pasan a todas.
        // Si hay mucho solapamiento, usar el recorrido completo para acotar memoria.
        let mut seleccion = None;
        if nf > 1 && lista.ordenes.len() >= 16384 {
            let mut ids = vec![Vec::new(); nf];
            let mut presupuesto = lista.ordenes.len().saturating_mul(4);
            for (i, o) in lista.ordenes.iter().enumerate() {
                let (a, b) = if let Orden::Pintar { forma, .. } = o {
                    let c = caja_entera(forma.caja);
                    let a = (c[1].max(0) as usize / alto_franja).min(nf);
                    let b = (c[3].max(0) as usize).div_ceil(alto_franja).min(nf).max(a);
                    (a, b)
                } else { (0, nf) };
                if b - a > presupuesto { ids.clear(); break; }
                presupuesto -= b-a;
                for f in &mut ids[a..b] { f.push(i); }
            }
            if !ids.is_empty() { seleccion = Some(ids); }
        }
        // Formas grandes: sus segmentos se reparten por franjas de antemano.
        let repartos = lista
            .ordenes
            .iter()
            .map(|o| match o {
                Orden::Pintar { forma, .. } | Orden::Recortar { forma, .. } if forma.segs.len() >= 20_000 && nf > 1 => {
                    Some(repartir(&forma.segs, alto_franja, nf, self.hilos))
                }
                _ => None,
            })
            .collect();
        (seleccion, repartos)
    }

    /// Pinta en la franja `i` las órdenes `sel` de la lista (`None`: todas).
    fn pintar_franja(&self, i: usize, base: Option<Vec<Px>>, lista: &Lista, repartos: &Repartos, sel: Option<&[usize]>) -> Option<Vec<Px>> {
        if sel.is_some_and(|s| s.is_empty()) {
            return base;
        }
        let y0 = i * self.alto_franja;
        let hb = self.alto_franja.min(self.h - y0);
        let base = base.unwrap_or_else(|| vec![self.ini; self.w * hb]);
        let mut f = Franja::new(self.w, y0 as i32, hb);
        f.reparto = Some((repartos, i));
        f.lista_raiz = lista as *const Lista;
        f.coger_trastos();
        let px = f.dibujar_sobre(lista, base, sel);
        f.dejar_trastos();
        Some(px)
    }

    pub fn pintar(&mut self, lista: &Lista) {
        let nf = self.franjas.len();
        if nf == 0 || lista.ordenes.is_empty() {
            return;
        }
        let (seleccion, repartos) = self.preparar(lista);
        let bases: Vec<std::sync::Mutex<Option<Vec<Px>>>> =
            std::mem::take(&mut self.franjas).into_iter().map(std::sync::Mutex::new).collect();
        self.franjas = (0..nf).map(|_| None).collect();
        let nuevas = crate::hilos::mapear(nf, self.hilos, |i| {
            let base = bases[i].lock().unwrap().take();
            self.pintar_franja(i, base, lista, &repartos, seleccion.as_ref().map(|s| s[i].as_slice()))
        });
        self.franjas = nuevas;
    }

    /// Pinta listas consecutivas a medida que `productor` las entrega con la función que
    /// recibe. Cada franja tiene su hilo y pinta sus órdenes en el orden de entrega, sin
    /// esperar a las demás; una lista se libera cuando la han pintado todas las franjas que
    /// toca. La entrega se bloquea si alguna franja va más de una lista por detrás.
    pub fn pintar_en_flujo<R>(&mut self, productor: impl FnOnce(&dyn Fn(Lista)) -> R) -> R {
        let nf = self.franjas.len();
        if nf <= 1 {
            let yo = std::cell::RefCell::new(&mut *self);
            return productor(&|lista| yo.borrow_mut().pintar(&lista));
        }
        /// Listas entregadas que alguna franja no ha terminado de pintar.
        type Vivos = (std::sync::Mutex<usize>, std::sync::Condvar);
        struct Tramo<'v> {
            lista: Lista,
            repartos: Repartos,
            vivos: &'v Vivos,
        }
        impl Drop for Tramo<'_> {
            fn drop(&mut self) {
                *self.vivos.0.lock().unwrap() -= 1;
                self.vivos.1.notify_all();
            }
        }
        const MAX_VIVOS: usize = 4;
        let vivos: Vivos = (std::sync::Mutex::new(0), std::sync::Condvar::new());
        let vivos = &vivos;
        type Envio<'v> = (Arc<Tramo<'v>>, Option<Vec<usize>>);
        let bases: Vec<Option<Vec<Px>>> = std::mem::replace(&mut self.franjas, (0..nf).map(|_| None).collect());
        let yo = &*self;
        let (r, nuevas) = std::thread::scope(|s| {
            let mut txs = Vec::with_capacity(nf);
            let mut hilos = Vec::with_capacity(nf);
            for (i, mut px) in bases.into_iter().enumerate() {
                let (tx, rx) = std::sync::mpsc::sync_channel::<Envio>(1);
                txs.push(tx);
                hilos.push(s.spawn(move || {
                    for (t, sel) in rx {
                        px = yo.pintar_franja(i, px.take(), &t.lista, &t.repartos, sel.as_deref());
                    }
                    px
                }));
            }
            let r = productor(&|lista: Lista| {
                if lista.ordenes.is_empty() {
                    return;
                }
                let (seleccion, repartos) = yo.preparar(&lista);
                {
                    // Una franja atrasada retiene su lista: no dejar que se acumulen.
                    let mut g = vivos.0.lock().unwrap();
                    while *g >= MAX_VIVOS { g = vivos.1.wait(g).unwrap(); }
                    *g += 1;
                }
                let t = Arc::new(Tramo { lista, repartos, vivos });
                match seleccion {
                    Some(ids) => {
                        for (tx, sel) in txs.iter().zip(ids) {
                            if !sel.is_empty() {
                                let _ = tx.send((t.clone(), Some(sel)));
                            }
                        }
                    }
                    None => {
                        for tx in &txs {
                            let _ = tx.send((t.clone(), None));
                        }
                    }
                }
            });
            drop(txs);
            (r, hilos.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>())
        });
        self.franjas = nuevas;
        r
    }

    /// Pinta la última lista y entrega la página en RGB de 8 bits. Da lo mismo que `pintar`,
    /// `terminar` y `a_rgb8`, pero cada hilo convierte su franja nada más pintarla y usa el
    /// mismo búfer para la siguiente: la página entera en coma flotante no llega a existir.
    pub fn pintar_y_terminar(mut self, lista: &Lista) -> Vec<u8> {
        let (w, h, af) = (self.w, self.h, self.alto_franja);
        let mut out = vec![0u8; w * h * 3];
        let nf = self.franjas.len();
        if nf == 0 {
            return out;
        }
        let vacia = lista.ordenes.is_empty();
        let (seleccion, repartos) = if vacia { (None, Vec::new()) } else { self.preparar(lista) };
        let bases: Vec<std::sync::Mutex<Option<Vec<Px>>>> =
            std::mem::take(&mut self.franjas).into_iter().map(std::sync::Mutex::new).collect();
        let trozos: Vec<std::sync::Mutex<&mut [u8]>> = out.chunks_mut(w * af * 3).map(std::sync::Mutex::new).collect();
        let yo = &self;
        crate::hilos::para_cada(nf, self.hilos, |i| {
            let hb = af.min(h - i * af);
            let base = bases[i].lock().unwrap().take().unwrap_or_else(|| coger_fondo(w * hb, yo.ini));
            let px = if vacia {
                base
            } else {
                yo.pintar_franja(i, Some(base), lista, &repartos, seleccion.as_ref().map(|s| s[i].as_slice())).unwrap()
            };
            a_rgb8_en(&px, &mut trozos[i].lock().unwrap());
            dejar_fondo(px);
        });
        drop(trozos);
        out
    }

    pub fn terminar(self) -> Vec<Px> {
        let mut out = Vec::with_capacity(self.w * self.h);
        // Por valor: cada franja se libera en cuanto está copiada.
        for (i, f) in self.franjas.into_iter().enumerate() {
            match f {
                Some(f) => out.extend_from_slice(&f),
                None => out.resize(out.len() + self.w * self.alto_franja.min(self.h - i * self.alto_franja), self.ini),
            }
        }
        out
    }
}

/// Como `renderizar`, en un solo hilo y sobre una región (para máscaras dentro de una franja).
fn renderizar_region(lista: &Lista, fondo: Option<[f32; 3]>, w: usize, y0: i32, h: usize) -> Vec<Px> {
    let mut f = Franja::new(w, y0, h);
    f.dibujar(lista, fondo, None)
}

struct Capa {
    px: Vec<Px>,
    /// Región que el grupo puede tocar, en coordenadas de la franja (x0, y0, x1, y1).
    caja: [i32; 4],
    /// Para grupos no aislados: copia del fondo al empezar (para quitarla al componer).
    fondo: Option<Vec<Px>>,
}

struct Recorte {
    m: Vec<f32>,
    caja: [i32; 4],
    /// Por fila de la franja, en columnas: [nz0, nz1) fuera del cual la máscara es 0 y
    /// [s0, s1) dentro del cual es 1. Solo en recortes que se han fundido por tramos.
    filas: Option<Vec<[u32; 4]>>,
    /// Columnas [x0, x1) que contienen el soporte de todas las filas (con `filas`).
    sop: [u32; 2],
    /// Píxeles de la franja con máscara no nula fuera de los tramos sólidos (con `filas`).
    /// Se rehace cuando hace falta: `parciales_al_dia` dice si vale.
    parciales: Vec<u32>,
    parciales_al_dia: bool,
    /// Recortes apilados encima que no quitan nada (cubren todo lo que este deja): se
    /// cuentan en vez de copiar la máscara.
    iguales: u32,
}

impl Recorte {
    /// Rehace la lista de píxeles con máscara fuera de los tramos sólidos.
    fn apuntar_parciales(&mut self, w: usize, y0: i32) {
        if self.parciales_al_dia {
            return;
        }
        let Some(filas) = &self.filas else { return };
        self.parciales_al_dia = true;
        self.parciales.clear();
        for y in self.caja[1]..self.caja[3] {
            let fy = (y - y0) as usize;
            let f = filas[fy];
            let (m, p) = (&self.m, &mut self.parciales);
            let mut tramo = |a: u32, b: u32| {
                for x in a..b {
                    let i = fy * w + x as usize;
                    if m[i] > 0.0 {
                        p.push(i as u32);
                    }
                }
            };
            if f[3] > f[2] {
                tramo(f[0], f[2]);
                tramo(f[3], f[1]);
            } else {
                tramo(f[0], f[1]);
            }
        }
    }
}

/// ¿La forma deja intacta la región `c` entre las columnas `sop`? Es así si ningún borde la
/// pisa y queda toda dentro. Barato: una pasada por los segmentos, sin rasterizar.
fn deja_intacto(forma: &crate::raster::Forma, sub: Option<&[u32]>, regla: Regla, c: [i32; 4], sop: [u32; 2]) -> bool {
    let (ya, yb) = (c[1] as f32, c[3] as f32);
    // Un píxel de margen: las celdas que toca un borde llegan hasta la columna siguiente.
    let (bx0, bx1) = (sop[0] as f32 - 1.0, sop[1] as f32 + 1.0);
    let ym = ya + ((c[3] - c[1]) / 2) as f32 + 0.5;
    let mut vueltas = 0i32;
    let mut uno = |s: &[f32; 4]| -> bool {
        let (y0, y1) = if s[1] < s[3] { (s[1], s[3]) } else { (s[3], s[1]) };
        if y1 <= ya || y0 >= yb {
            return true;
        }
        let dxdy = (s[2] - s[0]) / (s[3] - s[1]);
        let xa = s[0] + (y0.max(ya) - s[1]) * dxdy;
        let xb = s[0] + (y1.min(yb) - s[1]) * dxdy;
        let (lo, hi) = if xa < xb { (xa, xb) } else { (xb, xa) };
        // Negado: un NaN cuenta como que toca.
        if !(hi < bx0 || lo > bx1) {
            return false;
        }
        if hi < bx0 && y0 <= ym && ym < y1 {
            vueltas += if s[3] > s[1] { 1 } else { -1 };
        }
        true
    };
    let libre = match sub {
        None => forma.segs.iter().all(&mut uno),
        Some(idx) => idx.iter().all(|&i| uno(&forma.segs[i as usize])),
    };
    libre && crate::raster::cobertura_de(vueltas as f64, regla) >= 1.0
}

/// Formas con más segmentos que esto se funden en el recorte con la rejilla densa.
const SEGS_FINO: usize = 2048;

/// ¿La forma (rectángulos alineados con los ejes) cubre entera la caja `c`?
fn cubre(forma: &crate::raster::Forma, c: [i32; 4], regla: Regla) -> bool {
    if forma.segs.len() > 16 {
        return false;
    }
    let (x0, y0, x1, y1) = (c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32);
    let mut vueltas = 0i32;
    for s in &forma.segs {
        let (a, b) = (s[1].min(s[3]), s[1].max(s[3]));
        if b <= y0 || a >= y1 {
            continue;
        }
        // Un borde que acaba a media altura de la caja puede seguir por un tramo horizontal
        // (que la forma no guarda) y cruzarla: no se asegura nada.
        if a > y0 || b < y1 {
            return false;
        }
        // Cruza toda la altura de la caja: o pasa entero por la derecha (no cuenta), o
        // entero por la izquierda (cuenta una vuelta), o la corta.
        let d = (s[2] - s[0]) / (s[3] - s[1]);
        let (xa, xb) = (s[0] + (y0 - s[1]) * d, s[0] + (y1 - s[1]) * d);
        if xa >= x1 && xb >= x1 {
            continue;
        }
        if !(xa <= x0 && xb <= x0) {
            return false;
        }
        vueltas += if s[3] > s[1] { 1 } else { -1 };
    }
    match regla {
        Regla::NoNula => vueltas != 0,
        Regla::ParImpar => vueltas % 2 != 0,
    }
}

/// Por cada orden, sus segmentos repartidos por franja, si la forma es grande.
type Repartos = Vec<Option<Vec<Vec<u32>>>>;

struct Franja<'r> {
    /// Segmentos repartidos por franja (por orden) y el índice de esta franja.
    reparto: Option<(&'r Repartos, usize)>,
    lista_raiz: *const Lista,
    w: usize,
    y0: i32,
    h: usize,
    capas: Vec<Capa>,
    /// Capas de grupos ya cerrados, para no pedir memoria en cada grupo.
    libres: Vec<Vec<Px>>,
    /// Máscaras de recortes ya cerrados.
    m_libres: Vec<Vec<f32>>,
    recortes: Vec<Recorte>,
    acc: Acumulador,
    celdas: crate::raster::Celdas,
    tramos: Vec<[f32; 2]>,
    /// Color opaco pintado sobre todo el recorte de arriba y aún sin escribir: la capa vale
    /// lo guardado más máscara × color (y el color a secas en los tramos sólidos, donde lo
    /// guardado no cuenta). Otra pintura igual lo sustituye sin tocar un píxel, y cuando el
    /// recorte encoge, lo que pierde se queda con este color.
    pendiente: Option<[f32; 3]>,
    cob: Vec<f32>,
    fila_src: Vec<Px>,
    factor: Vec<f32>,
    mascaras: HashMap<usize, Arc<Vec<f32>>>,
}

#[inline]
fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut r = c;
    if n < 0.0 {
        let d = l - n;
        for v in &mut r {
            *v = if d > 0.0 { l + (*v - l) * l / d } else { l };
        }
    }
    if x > 1.0 {
        let d = x - l;
        for v in &mut r {
            *v = if d > 0.0 { l + (*v - l) * (1.0 - l) / d } else { l };
        }
    }
    r
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    if mx <= mn {
        return [0.0; 3];
    }
    let mut r = [0.0; 3];
    for i in 0..3 {
        r[i] = if c[i] == mx {
            s
        } else if c[i] == mn {
            0.0
        } else {
            (c[i] - mn) * s / (mx - mn)
        };
    }
    // Si varios comparten máximo, todos a s (lo de arriba ya lo hace).
    r
}

#[inline]
fn mezcla_sep(m: Modo, b: f32, s: f32) -> f32 {
    match m {
        Modo::Normal => s,
        Modo::Multiply => b * s,
        Modo::Screen => b + s - b * s,
        Modo::Overlay => mezcla_sep(Modo::HardLight, s, b),
        Modo::Darken => b.min(s),
        Modo::Lighten => b.max(s),
        Modo::ColorDodge => {
            if b <= 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).min(1.0)
            }
        }
        Modo::ColorBurn => {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s).min(1.0)
            }
        }
        Modo::HardLight => {
            if s <= 0.5 {
                b * 2.0 * s
            } else {
                let s2 = 2.0 * s - 1.0;
                b + s2 - b * s2
            }
        }
        Modo::SoftLight => {
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
                b + (2.0 * s - 1.0) * (d - b)
            }
        }
        Modo::Difference => (b - s).abs(),
        Modo::Exclusion => b + s - 2.0 * b * s,
        _ => s,
    }
}

#[inline]
pub fn mezcla(m: Modo, b: [f32; 3], s: [f32; 3]) -> [f32; 3] {
    match m {
        Modo::Hue => set_lum(set_sat(s, sat(b)), lum(b)),
        Modo::Saturation => set_lum(set_sat(b, sat(s)), lum(b)),
        Modo::Color => set_lum(s, lum(b)),
        Modo::Luminosity => set_lum(b, lum(s)),
        _ => [mezcla_sep(m, b[0], s[0]), mezcla_sep(m, b[1], s[1]), mezcla_sep(m, b[2], s[2])],
    }
}

/// Compone `s` (premultiplicado, ya escalado por cobertura y alfa) sobre `d`.
#[inline]
pub fn componer(m: Modo, d: &mut Px, s: Px) {
    let sa = s[3];
    if sa <= 0.0 {
        return;
    }
    if m == Modo::Normal {
        let k = 1.0 - sa;
        d[0] = s[0] + d[0] * k;
        d[1] = s[1] + d[1] * k;
        d[2] = s[2] + d[2] * k;
        d[3] = sa + d[3] * k;
        return;
    }
    let da = d[3];
    if da <= 0.0 {
        *d = s;
        return;
    }
    let cs = [s[0] / sa, s[1] / sa, s[2] / sa];
    let cb = [d[0] / da, d[1] / da, d[2] / da];
    let bl = mezcla(m, cb, cs);
    let (k1, k2, k3) = (1.0 - da, 1.0 - sa, sa * da);
    d[0] = s[0] * k1 + d[0] * k2 + k3 * bl[0];
    d[1] = s[1] * k1 + d[1] * k2 + k3 * bl[1];
    d[2] = s[2] * k1 + d[2] * k2 + k3 * bl[2];
    d[3] = sa + da - sa * da;
}

fn caja_entera(c: [f32; 4]) -> [i32; 4] {
    let r = |v: f32| v.clamp(-1e9, 1e9);
    [r(c[0]).floor() as i32, r(c[1]).floor() as i32, r(c[2]).ceil() as i32, r(c[3]).ceil() as i32]
}

fn inter(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

fn vacia(c: &[i32; 4]) -> bool {
    c[2] <= c[0] || c[3] <= c[1]
}

/// Búferes de trabajo de una franja, que pasan de una a la siguiente (y de una página a
/// otra): la memoria recién pedida al sistema cuesta más que pintarla.
#[derive(Default)]
struct Trastos {
    libres: Vec<Vec<Px>>,
    m_libres: Vec<Vec<f32>>,
    acc: Acumulador,
    cob: Vec<f32>,
    factor: Vec<f32>,
    fila_src: Vec<Px>,
}

static TRASTOS: std::sync::Mutex<Vec<Trastos>> = std::sync::Mutex::new(Vec::new());
/// Capas y máscaras que guarda cada juego de trastos.
const MAX_LIBRES: usize = 4;
/// Un búfer mayor que esto (en elementos) no se guarda: lo que se reserva no debe pesar
/// más que lo que ahorra.
const MAX_GUARDADO: usize = 4 << 20;

/// Juegos de trastos (y fondos) que se guardan: los que pueden estar en uso a la vez.
fn max_trastos() -> usize {
    crate::hilos::num_hilos() * 2
}

/// Búferes de franja en coma flotante (la capa de fondo) que ya se han convertido a 8 bits.
static FONDOS: std::sync::Mutex<Vec<Vec<Px>>> = std::sync::Mutex::new(Vec::new());

fn coger_fondo(n: usize, ini: Px) -> Vec<Px> {
    let mut v = FONDOS.lock().unwrap_or_else(|e| e.into_inner()).pop().unwrap_or_default();
    v.clear();
    v.resize(n, ini);
    v
}

fn dejar_fondo(v: Vec<Px>) {
    if v.capacity() > MAX_GUARDADO {
        return;
    }
    let mut f = FONDOS.lock().unwrap_or_else(|e| e.into_inner());
    if f.len() < max_trastos() {
        f.push(v);
    }
}

impl<'r> Franja<'r> {
    fn coger_trastos(&mut self) {
        let Some(t) = TRASTOS.lock().unwrap_or_else(|e| e.into_inner()).pop() else { return };
        self.libres = t.libres;
        self.m_libres = t.m_libres;
        self.acc = t.acc;
        self.cob = t.cob;
        self.factor = t.factor;
        self.fila_src = t.fila_src;
    }

    fn dejar_trastos(&mut self) {
        use std::mem::take;
        for r in self.recortes.drain(..) {
            self.m_libres.push(r.m);
        }
        self.libres.retain(|v| v.capacity() <= MAX_GUARDADO);
        self.m_libres.retain(|v| v.capacity() <= MAX_GUARDADO);
        self.libres.truncate(MAX_LIBRES);
        self.m_libres.truncate(MAX_LIBRES);
        if self.cob.capacity() > MAX_GUARDADO || self.acc.a.capacity() > MAX_GUARDADO {
            return;
        }
        let t = Trastos {
            libres: take(&mut self.libres),
            m_libres: take(&mut self.m_libres),
            acc: take(&mut self.acc),
            cob: take(&mut self.cob),
            factor: take(&mut self.factor),
            fila_src: take(&mut self.fila_src),
        };
        let mut g = TRASTOS.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() < max_trastos() {
            g.push(t);
        }
    }

    /// Una máscara de recorte de `n` valores a cero.
    fn mascara_nueva(&mut self, n: usize) -> Vec<f32> {
        let mut m = self.m_libres.pop().unwrap_or_default();
        m.clear();
        m.resize(n, 0.0);
        m
    }

    fn new(w: usize, y0: i32, h: usize) -> Franja<'r> {
        Franja {
            reparto: None,
            lista_raiz: std::ptr::null(),
            w,
            y0,
            h,
            capas: Vec::new(),
            libres: Vec::new(),
            m_libres: Vec::new(),
            recortes: Vec::new(),
            acc: Acumulador::default(),
            celdas: Default::default(),
            tramos: Vec::new(),
            pendiente: None,
            cob: Vec::new(),
            fila_src: Vec::new(),
            factor: Vec::new(),
            mascaras: HashMap::new(),
        }
    }

    /// Caja de la franja en coordenadas de dispositivo.
    fn caja_franja(&self) -> [i32; 4] {
        [0, self.y0, self.w as i32, self.y0 + self.h as i32]
    }

    fn caja_recorte(&self) -> [i32; 4] {
        match self.recortes.last() {
            Some(r) => r.caja,
            None => self.caja_franja(),
        }
    }

    fn dibujar(&mut self, lista: &Lista, fondo: Option<[f32; 3]>, indices: Option<&[usize]>) -> Vec<Px> {
        let ini = match fondo {
            Some(c) => [c[0], c[1], c[2], 1.0],
            None => [0.0; 4],
        };
        self.dibujar_sobre(lista, vec![ini; self.w * self.h], indices)
    }

    /// Pinta la lista sobre unos píxeles ya empezados (los de la franja) y los devuelve.
    fn dibujar_sobre(&mut self, lista: &Lista, base: Vec<Px>, indices: Option<&[usize]>) -> Vec<Px> {
        let caja = self.caja_franja();
        self.capas.push(Capa { px: base, caja, fondo: None });
        // Recortes que caen enteros fuera de la franja: se cuentan para saber cuándo saltar.
        let mut saltando = 0usize;
        let total = indices.map_or(lista.ordenes.len(), |v| v.len());
        let mut sig = 0;
        while sig < total {
            let i = sig;
            sig += 1;
            let io = indices.map_or(i, |v| v[i]);
            let o = &lista.ordenes[io];
            let sub = match self.reparto {
                Some((r, f)) if std::ptr::eq(lista, self.lista_raiz) => r.get(io).and_then(|x| x.as_ref()).map(|v| v[f].as_slice()),
                _ => None,
            };
            match o {
                Orden::Huellas(t) => {
                    self.volcar();
                    debug_assert!(self.recortes.is_empty() && self.capas.len() == 1 && saltando == 0);
                    t.aplicar(self.w, self.y0 as usize, self.h, &mut self.capas[0].px);
                }
                Orden::Motas(t) => {
                    if saltando > 0 {
                        continue;
                    }
                    self.volcar();
                    self.pintar_motas(t);
                }
                Orden::Pintar { forma, cob, fuente, comp } => {
                    if saltando > 0 {
                        continue;
                    }
                    let corrida = if indices.is_none() && lista.ordenes.len() <= contiguas::MAX_ORDENES {
                        lista.contiguas.get_or_init(|| contiguas::Contiguas::de(lista)).en(i)
                    } else {
                        None
                    };
                    if let Some(c) = corrida {
                        for g in &c.grupos {
                            if let [una] = g.as_slice() {
                                if let Orden::Pintar { forma, cob, fuente, comp } = &lista.ordenes[*una as usize] {
                                    if !self.pintar_fino(forma, None, *cob, fuente, comp) {
                                        self.volcar();
                                        self.pintar(forma, None, *cob, fuente, comp);
                                    }
                                }
                            } else {
                                self.volcar();
                                self.pintar_contiguas(lista, g);
                            }
                        }
                        sig = i + c.n;
                        continue;
                    }
                    if !self.pintar_fino(forma, sub, *cob, fuente, comp) {
                        self.volcar();
                        self.pintar(forma, sub, *cob, fuente, comp);
                    }
                }
                Orden::Recortar { forma, regla, funde } => {
                    if saltando > 0 {
                        // El que se funde con el anterior no trae su propio FinRecorte.
                        if !*funde {
                            saltando += 1;
                        }
                        continue;
                    }
                    if !self.recortar(forma, sub, *regla, *funde) {
                        saltando = 1;
                    }
                }
                Orden::FinRecorte => {
                    if saltando > 0 {
                        saltando -= 1;
                        continue;
                    }
                    self.volcar();
                    match self.recortes.last_mut() {
                        Some(r) if r.iguales > 0 => r.iguales -= 1,
                        _ => {
                            if let Some(r) = self.recortes.pop() {
                                if r.m.capacity() > 0 && self.m_libres.len() < MAX_LIBRES {
                                    self.m_libres.push(r.m);
                                }
                            }
                        }
                    }
                }
                Orden::GrupoIni { caja, aislado, knockout: _ } => {
                    if saltando > 0 {
                        // Hay que llevar la cuenta: los grupos se cierran con GrupoFin.
                        saltando += 1;
                        continue;
                    }
                    self.volcar();
                    // Un grupo solo se ve dentro de la caja de la capa que lo recibe.
                    let base = self.capas.last().unwrap();
                    let c = inter(inter(inter(caja_entera(*caja), self.caja_franja()), self.caja_recorte()), base.caja);
                    let (px, fondo) = if vacia(&c) {
                        // No toca esta franja: nada que reservar.
                        (Vec::new(), None)
                    } else if *aislado {
                        // Fuera de su caja la capa no se lee ni se escribe: basta limpiar dentro.
                        let mut px = self.libres.pop().unwrap_or_default();
                        px.resize(self.w * self.h, [0.0; 4]);
                        for y in c[1]..c[3] {
                            let f = (y - self.y0) as usize * self.w;
                            px[f + c[0] as usize..f + c[2] as usize].fill([0.0; 4]);
                        }
                        (px, None)
                    } else {
                        (base.px.clone(), Some(base.px.clone()))
                    };
                    self.capas.push(Capa { px, caja: c, fondo });
                }
                Orden::GrupoFin { comp } => {
                    if saltando > 0 {
                        saltando -= 1;
                        continue;
                    }
                    self.volcar();
                    self.cerrar_grupo(comp);
                }
            }
        }
        self.volcar();
        while self.capas.len() > 1 {
            self.cerrar_grupo(&Comp::default());
        }
        self.recortes.clear();
        self.capas.pop().unwrap().px
    }

    /// Pinta de una vez las órdenes `grupo`, piezas contiguas del mismo color (véase
    /// `contiguas`): suma sus coberturas, cada una con su opacidad, y compone el total.
    fn pintar_contiguas(&mut self, lista: &Lista, grupo: &[u32]) {
        let capa_caja = self.capas.last().unwrap().caja;
        let limite = inter(self.caja_recorte(), capa_caja);
        let mut union = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let mut color = [0.0f32; 3];
        for &k in grupo {
            if let Orden::Pintar { forma, fuente: Fuente::Color(c), .. } = &lista.ordenes[k as usize] {
                let c2 = inter(caja_entera(forma.caja), limite);
                color = *c;
                if !vacia(&c2) {
                    union = [union[0].min(c2[0]), union[1].min(c2[1]), union[2].max(c2[2]), union[3].max(c2[3])];
                }
            }
        }
        if union[0] >= union[2] || union[1] >= union[3] {
            return;
        }
        let (uw, uh) = ((union[2] - union[0]) as usize, (union[3] - union[1]) as usize);
        let mut suma = std::mem::take(&mut self.cob);
        suma.clear();
        suma.resize(uw * uh, 0.0);
        for &k in grupo {
            let Orden::Pintar { forma, cob, comp, .. } = &lista.ordenes[k as usize] else { continue };
            let c = inter(caja_entera(forma.caja), union);
            if vacia(&c) {
                continue;
            }
            let (rw, rh) = ((c[2] - c[0]) as usize, (c[3] - c[1]) as usize);
            self.acc.preparar(c[0], c[1], rw, rh);
            self.acc.forma_parcial(forma, None);
            let regla = match cob {
                Cobertura::Area(r) => *r,
                Cobertura::Vueltas => Regla::NoNula,
            };
            let alfa = comp.alfa;
            for yy in 0..rh {
                let base = ((c[1] - union[1]) as usize + yy) * uw + (c[0] - union[0]) as usize;
                let fila = &mut suma[base..base + rw];
                self.acc.tramos(regla, yy, |x, m, v| {
                    let v = v * alfa;
                    if v > 0.0 {
                        for d in &mut fila[x..x + m] {
                            *d += v;
                        }
                    }
                });
            }
        }
        let (w, y0) = (self.w, self.y0);
        let recorte = self.recortes.last();
        let capa = self.capas.last_mut().unwrap();
        for yy in 0..uh {
            let base = ((union[1] - y0) as usize + yy) * w + union[0] as usize;
            let fila = &mut capa.px[base..base + uw];
            let m = recorte.map(|r| &r.m[base..base + uw]);
            for (x, (d, &v)) in fila.iter_mut().zip(&suma[yy * uw..(yy + 1) * uw]).enumerate() {
                let k = v.min(1.0) * m.map_or(1.0, |m| m[x]);
                if k > 0.0 {
                    let q = 1.0 - k;
                    *d = [color[0] * k + d[0] * q, color[1] * k + d[1] * q, color[2] * k + d[2] * q, k + d[3] * q];
                }
            }
        }
        self.cob = suma;
    }

    /// Escribe el color pendiente: la capa vuelve a valer lo que dicen sus píxeles.
    fn volcar(&mut self) {
        let Some(col) = self.pendiente.take() else { return };
        let (Some(r), Some(capa)) = (self.recortes.last_mut(), self.capas.last_mut()) else { return };
        r.apuntar_parciales(self.w, self.y0);
        let Some(filas) = &r.filas else { return };
        for &i in &r.parciales {
            let (k, d) = (r.m[i as usize], &mut capa.px[i as usize]);
            d[0] += col[0] * k;
            d[1] += col[1] * k;
            d[2] += col[2] * k;
            d[3] += k;
        }
        let v = [col[0], col[1], col[2], 1.0];
        for y in r.caja[1]..r.caja[3] {
            let fy = (y - self.y0) as usize;
            let f = filas[fy];
            if f[3] > f[2] {
                capa.px[fy * self.w + f[2] as usize..fy * self.w + f[3] as usize].fill(v);
            }
        }
    }

    /// Color opaco que cubre entero un recorte fundido por tramos: se deja pendiente en vez
    /// de pintarlo. Devuelve false si no es el caso.
    ///
    /// No es solo más barato. Componer cada pintura con «sobre» supone que su cobertura no
    /// tiene que ver con lo que ya hay en el píxel, y aquí es al revés: la pintura cae
    /// justo en lo que queda del recorte, que es donde cayó la anterior. La nueva tapa a la
    /// anterior entera, y la parte del píxel que el recorte fue dejando fuera conserva el
    /// color que tenía cuando salió.
    fn pintar_fino(&mut self, forma: &crate::raster::Forma, sub: Option<&[u32]>, cob: Cobertura, fuente: &Fuente, comp: &Comp) -> bool {
        let Fuente::Color(col) = fuente else { return false };
        let Cobertura::Area(regla) = cob else { return false };
        if sub.is_some() || comp.modo != Modo::Normal || comp.alfa < 1.0 || comp.mascara.is_some() {
            return false;
        }
        let Some(r) = self.recortes.last_mut() else { return false };
        if r.filas.is_none() {
            return false;
        }
        let c = r.caja;
        let capa = self.capas.last_mut().unwrap();
        if vacia(&c) || inter(c, capa.caja) != c || !cubre(forma, c, regla) {
            return false;
        }
        if self.pendiente.is_none() {
            // Lo que había debajo queda guardado con el peso que le deja la pintura.
            r.apuntar_parciales(self.w, self.y0);
            for &i in &r.parciales {
                let (q, d) = (1.0 - r.m[i as usize], &mut capa.px[i as usize]);
                d[0] *= q;
                d[1] *= q;
                d[2] *= q;
                d[3] *= q;
            }
        }
        self.pendiente = Some(*col);
        true
    }

    /// Funde una forma en el recorte de arriba recorriendo solo sus bordes: donde la forma
    /// cubre del todo la máscara no cambia, y donde no cubre nada solo hay que borrar lo
    /// que quedaba del soporte de la fila.
    fn recortar_fino(&mut self, forma: &crate::raster::Forma, sub: Option<&[u32]>, regla: Regla, c: [i32; 4]) {
        let (w, y0) = (self.w, self.y0);
        let (rw, rh) = ((c[2] - c[0]) as usize, (c[3] - c[1]) as usize);
        let r = self.recortes.last_mut().unwrap();
        let pc = r.caja;
        if r.filas.is_none() {
            let mut filas = vec![[0u32; 4]; self.h];
            for y in pc[1]..pc[3] {
                let fy = (y - y0) as usize;
                let fila = &r.m[fy * w..(fy + 1) * w];
                let (mut nz, mut sol, mut ini) = ([u32::MAX, 0], [0u32, 0], None);
                for x in pc[0] as u32..pc[2] as u32 {
                    let v = fila[x as usize];
                    if v > 0.0 {
                        nz = [nz[0].min(x), x + 1];
                    }
                    if v > 1.0 - 1e-5 {
                        let i = *ini.get_or_insert(x);
                        if x + 1 - i > sol[1] - sol[0] {
                            sol = [i, x + 1];
                        }
                    } else {
                        ini = None;
                    }
                }
                if nz[0] < nz[1] {
                    filas[fy] = [nz[0], nz[1], sol[0], sol[1]];
                }
            }
            r.filas = Some(filas);
            r.sop = [pc[0] as u32, pc[2] as u32];
            r.parciales_al_dia = false;
        }
        // Lo normal en una cadena de recortes parecidos: el nuevo no muerde lo que queda.
        if c == pc && (r.sop[0] >= r.sop[1] || deja_intacto(forma, sub, regla, c, r.sop)) {
            return;
        }
        // Por fila, el soporte que queda (relativo a la caja): fuera de él los bordes de
        // la forma no cambian nada y no hace falta calcular sus celdas.
        {
            let filas = r.filas.as_ref().unwrap();
            self.tramos.clear();
            for yy in 0..rh {
                let f = filas[(c[1] - y0) as usize + yy];
                let (a, b) = (f[0].max(c[0] as u32), f[1].min(c[2] as u32));
                self.tramos.push(if a < b { [(a - c[0] as u32) as f32, (b - c[0] as u32) as f32] } else { [f32::INFINITY, 0.0] });
            }
        }
        self.celdas.preparar(c[0], c[1], rw, rh);
        self.celdas.forma_parcial(forma, sub, &self.tramos);
        let pend = self.pendiente.map(|c| [c[0], c[1], c[2], 1.0]);
        let px = &mut self.capas.last_mut().unwrap().px;
        let filas = r.filas.as_mut().unwrap();
        // Baja la máscara de [x0, x1) a `v` como mucho. Lo que pierde cada píxel se queda
        // con el color pendiente; los del tramo sólido `sol` se arreglan después, de una vez.
        fn bajar(m: &mut [f32], px: &mut [Px], x0: u32, x1: u32, v: f32, pend: Option<Px>, sol: [u32; 2]) {
            for x in x0..x1 {
                let i = x as usize;
                let antes = m[i];
                let ahora = antes.min(v);
                if ahora < antes {
                    m[i] = ahora;
                    if let (Some(c), false) = (pend, x >= sol[0] && x < sol[1]) {
                        let (d, k) = (&mut px[i], antes - ahora);
                        d[0] += c[0] * k;
                        d[1] += c[1] * k;
                        d[2] += c[2] * k;
                        d[3] += k;
                    }
                }
            }
        }
        // Un píxel que sale del tramo sólido: de él se ve el color pendiente, y la parte
        // que sigue dentro de la máscara lo sigue teniendo pendiente.
        fn salir(m: &[f32], px: &mut [Px], x0: u32, x1: u32, c: Px) {
            for i in x0 as usize..x1 as usize {
                let k = 1.0 - m[i];
                px[i] = [c[0] * k, c[1] * k, c[2] * k, k];
            }
        }
        // Filas que se quedan fuera de la caja nueva: ya no se leen.
        for y in (pc[1]..pc[3]).filter(|&y| y < c[1] || y >= c[3]) {
            let fy = (y - y0) as usize;
            let f = std::mem::take(&mut filas[fy]);
            let (m, fila_px) = (&mut r.m[fy * w..(fy + 1) * w], &mut px[fy * w..(fy + 1) * w]);
            bajar(m, fila_px, f[0], f[1], 0.0, pend, [f[2], f[3]]);
            if let Some(v) = pend {
                salir(m, fila_px, f[2], f[3], v);
            }
        }
        let (c0, c2) = (c[0] as u32, c[2] as u32);
        let mut sop = [u32::MAX, 0u32];
        for yy in 0..rh {
            let fy = (c[1] - y0) as usize + yy;
            let base = fy * w;
            let f = filas[fy];
            let fsol = [f[2], f[3]];
            let (a, b) = (f[0].max(c0), f[1].min(c2));
            let izq = self.celdas.izquierda(yy) as f64;
            if a < b && a == f[0] && b == f[1] && !self.celdas.tocada(yy) && crate::raster::cobertura_de(izq, regla) >= 1.0 {
                // Ningún borde pisa lo que queda de la fila y cae toda dentro: no cambia.
                sop = [sop[0].min(f[0]), sop[1].max(f[1])];
                continue;
            }
            let (m, fila_px) = (&mut r.m[base..base + w], &mut px[base..base + w]);
            // Soporte nuevo, tramo sólido nuevo (el mayor trozo a 1 dentro del anterior) y
            // racha de unos en curso.
            let (mut nz, mut sol, mut racha) = ([u32::MAX, 0u32], [0u32, 0u32], [0u32, 0u32]);
            if a < b {
                // Lo que cae fuera de la caja nueva por los lados.
                bajar(m, fila_px, f[0], a, 0.0, pend, fsol);
                bajar(m, fila_px, b, f[1], 0.0, pend, fsol);
                let fila = self.celdas.fila(yy);
                let cerrar = |racha: [u32; 2], sol: &mut [u32; 2]| {
                    let t = [racha[0].max(f[2]), racha[1].min(f[3])];
                    if t[1] > t[0] && t[1] - t[0] > sol[1] - sol[0] {
                        *sol = t;
                    }
                };
                let mut pieza = |pa: u32, pb: u32, v: f32, nz: &mut [u32; 2], sol: &mut [u32; 2], racha: &mut [u32; 2]| {
                    let (qa, qb) = (pa.max(a), pb.min(b));
                    if qa >= qb {
                        return;
                    }
                    if v >= 1.0 {
                        *nz = [nz[0].min(qa), qb];
                        if racha[1] == qa && racha[1] > racha[0] {
                            racha[1] = qb;
                        } else {
                            cerrar(*racha, sol);
                            *racha = [qa, qb];
                        }
                        return;
                    }
                    bajar(m, fila_px, qa, qb, v, pend, fsol);
                    if v > 0.0 {
                        *nz = [nz[0].min(qa), qb];
                    }
                };
                let (mut s, mut x, mut j) = (izq, c0, 0);
                while j < fila.len() && x < b {
                    let clave = fila[j].0;
                    let mut suma = 0.0f64;
                    while j < fila.len() && fila[j].0 == clave {
                        suma += fila[j].1 as f64;
                        j += 1;
                    }
                    let cx = c0 + clave;
                    pieza(x, cx, crate::raster::cobertura_de(s, regla), &mut nz, &mut sol, &mut racha);
                    s += suma;
                    pieza(cx, cx + 1, crate::raster::cobertura_de(s, regla), &mut nz, &mut sol, &mut racha);
                    x = cx + 1;
                }
                if x < b {
                    // Sin más bordes en el soporte: el resto de la fila vale lo acumulado.
                    while j < fila.len() {
                        s += fila[j].1 as f64;
                        j += 1;
                    }
                    pieza(x, c2, crate::raster::cobertura_de(s, regla), &mut nz, &mut sol, &mut racha);
                }
                cerrar(racha, &mut sol);
                // Los extremos que se han quedado a cero salen del soporte.
                while nz[0] < nz[1] && m[nz[0] as usize] <= 0.0 {
                    nz[0] += 1;
                }
                while nz[0] < nz[1] && m[nz[1] as usize - 1] <= 0.0 {
                    nz[1] -= 1;
                }
            } else {
                bajar(m, fila_px, f[0], f[1], 0.0, pend, fsol);
            }
            if let (Some(v), true) = (pend, f[3] > f[2]) {
                if sol[1] > sol[0] {
                    salir(m, fila_px, f[2], sol[0], v);
                    salir(m, fila_px, sol[1], f[3], v);
                } else {
                    salir(m, fila_px, f[2], f[3], v);
                }
            }
            filas[fy] = if nz[0] < nz[1] { [nz[0], nz[1], sol[0], sol[1]] } else { [0; 4] };
            if nz[0] < nz[1] {
                sop = [sop[0].min(nz[0]), sop[1].max(nz[1])];
            }
        }
        r.sop = sop;
        r.caja = c;
        r.parciales_al_dia = false;
    }

    fn cerrar_grupo(&mut self, comp: &Comp) {
        let mut g = self.capas.pop().unwrap();
        let c = g.caja;
        if vacia(&c) {
            return;
        }
        self.componer_grupo(&g, comp);
        if g.fondo.is_none() {
            self.libres.push(std::mem::take(&mut g.px));
        }
    }

    fn componer_grupo(&mut self, g: &Capa, comp: &Comp) {
        let c = g.caja;
        let (w, y0) = (self.w, self.y0);
        let mascara = comp.mascara.as_ref().map(|m| self.mascara(m));
        let dst = self.capas.last_mut().unwrap();
        let directo = comp.modo == Modo::Normal && comp.alfa >= 1.0 && mascara.is_none();
        for y in c[1]..c[3] {
            let fy = (y - y0) as usize;
            for x in c[0]..c[2] {
                let i = fy * w + x as usize;
                let s = g.px[i];
                let k = comp.alfa * mascara.as_ref().map_or(1.0, |m| m[i]);
                if g.fondo.is_some() {
                    // Grupo no aislado: la capa empezó con el fondo. Normal, opaco y sin máscara:
                    // el resultado es la capa. Si no, se interpola entre fondo y resultado
                    // (aproximación: exacta para modo Normal).
                    if directo {
                        dst.px[i] = s;
                    } else {
                        let d = &mut dst.px[i];
                        for ch in 0..4 {
                            d[ch] += (s[ch] - d[ch]) * k;
                        }
                    }
                    continue;
                }
                if k <= 0.0 || s[3] <= 0.0 {
                    continue;
                }
                let s = if k < 1.0 { [s[0] * k, s[1] * k, s[2] * k, s[3] * k] } else { s };
                componer(comp.modo, &mut dst.px[i], s);
            }
        }
    }

    /// Calcula (o recupera) la máscara suave para esta franja.
    fn mascara(&mut self, m: &Arc<Mascara>) -> Arc<Vec<f32>> {
        let clave = Arc::as_ptr(m) as usize;
        if let Some(v) = self.mascaras.get(&clave) {
            return v.clone();
        }
        let fondo = if m.luminosidad { Some(m.fondo) } else { None };
        let px = renderizar_region(&m.lista, fondo, self.w, self.y0, self.h);
        let v: Vec<f32> = px
            .iter()
            .map(|p| {
                let mut v = if m.luminosidad { lum([p[0], p[1], p[2]]) } else { p[3] };
                v = v.clamp(0.0, 1.0);
                if let Some(t) = &m.transferencia {
                    v = t[((v * 255.0).round() as usize).min(255)];
                }
                v
            })
            .collect();
        let v = Arc::new(v);
        self.mascaras.insert(clave, v.clone());
        v
    }

    /// Interseca el recorte. Devuelve false si queda vacío en esta franja.
    /// La cobertura de la intersección es el mínimo de las dos, no su producto: los recortes
    /// encadenados suelen compartir borde o ir casi paralelos, y el producto oscurece ese
    /// borde un poco más con cada uno (con el mínimo, recortar dos veces por lo mismo no cambia nada).
    /// Con `funde`, estrecha el recorte de arriba en vez de apilar otro: fuera de su caja la
    /// máscara no se lee nunca, así que basta multiplicar dentro de la caja nueva.
    fn recortar(&mut self, forma: &crate::raster::Forma, sub: Option<&[u32]>, regla: Regla, funde: bool) -> bool {
        let previa = self.caja_recorte();
        let c = inter(caja_entera(forma.caja), previa);
        let (w, h) = (self.w, self.h);
        let funde = funde && !self.recortes.is_empty();
        if sub.is_none() && !vacia(&previa) && cubre(forma, previa, regla) {
            // No quita nada de lo que queda a la vista: el recorte de arriba sirve tal cual.
            if let Some(r) = self.recortes.last_mut() {
                if !funde {
                    r.iguales += 1;
                }
                return true;
            }
        }
        if funde && self.recortes.last().unwrap().iguales > 0 {
            // Se va a fundir con uno que comparte máscara con los de debajo: copia propia.
            self.volcar();
            let r = self.recortes.last_mut().unwrap();
            r.iguales -= 1;
            let copia = Recorte { m: r.m.clone(), caja: r.caja, filas: None, sop: [0, 0], parciales: Vec::new(), parciales_al_dia: false, iguales: 0 };
            self.recortes.push(copia);
        }
        let nsegs = sub.map_or(forma.segs.len(), |s| s.len());
        if funde && nsegs <= SEGS_FINO && !vacia(&c) && !forma.segs.is_empty() {
            self.recortar_fino(forma, sub, regla, c);
            return true;
        }
        self.volcar();
        if funde {
            self.recortes.last_mut().unwrap().filas = None;
        }
        if vacia(&c) || forma.segs.is_empty() {
            // Recorte vacío: se apila igualmente para que FinRecorte cuadre.
            let vacio = Recorte { m: Vec::new(), caja: [0, 0, 0, 0], filas: None, sop: [0, 0], parciales: Vec::new(), parciales_al_dia: false, iguales: 0 };
            if funde {
                *self.recortes.last_mut().unwrap() = vacio;
            } else {
                self.recortes.push(vacio);
            }
            return true;
        }
        let (rw, rh) = ((c[2] - c[0]) as usize, (c[3] - c[1]) as usize);
        self.acc.preparar(c[0], c[1], rw, rh);
        self.acc.forma_parcial(forma, sub);
        self.acc.cobertura(regla, &mut self.cob);
        if funde {
            let r = self.recortes.last_mut().unwrap();
            for yy in 0..rh {
                let base = ((c[1] - self.y0) as usize + yy) * w + c[0] as usize;
                for (v, k) in r.m[base..base + rw].iter_mut().zip(&self.cob[yy * rw..][..rw]) {
                    *v = v.min(*k);
                }
            }
            r.caja = c;
            return true;
        }
        let mut m = self.mascara_nueva(w * h);
        let y0 = self.y0;
        let previo = self.recortes.last();
        for yy in 0..rh {
            let fy = (c[1] - y0) as usize + yy;
            for xx in 0..rw {
                let x = c[0] as usize + xx;
                let mut v = self.cob[yy * rw + xx];
                if let Some(p) = previo {
                    v = v.min(p.m[fy * w + x]);
                }
                m[fy * w + x] = v;
            }
        }
        self.recortes.push(Recorte { m, caja: c, filas: None, sop: [0, 0], parciales: Vec::new(), parciales_al_dia: false, iguales: 0 });
        true
    }

    // Integrar en cada fila solo las columnas que alcanzan las aristas.
    // Una arista aporta dy por la media de clamp(x+1-X(y),0,1).
    // Como X es lineal, esa media se obtiene con un rectángulo y un trapecio.
    fn pintar_bandas(&mut self, segs: &[[f32; 4]], c: [i32; 4], col: [f32; 3], alfa: f32) {
        let capa = self.capas.last_mut().unwrap();
        let mut lados = [[0.0f64; 4]; 8];
        for y in c[1]..c[3] {
            let (mut n, mut izq, mut der, mut saldo) = (0, c[2], c[0], 0.0);
            for &[xa,ya,xb,yb] in segs {
                let (xa,ya,xb,yb) = (xa as f64,ya as f64,xb as f64,yb as f64);
                let a = ya.min(yb).max(y as f64);
                let b = ya.max(yb).min(y as f64 + 1.0);
                if b <= a { continue; }
                let pendiente = (xb-xa)/(yb-ya);
                let u = xa + (a-ya)*pendiente;
                let v = xa + (b-ya)*pendiente;
                let (l,r) = (u.min(v),u.max(v));
                let dy = (b-a).copysign(yb-ya);
                izq = izq.min(l.floor() as i32);
                der = der.max(r.ceil() as i32);
                saldo += dy;
                lados[n] = [l,r,dy,if r>l { dy/(r-l) } else { 0.0 }];
                n += 1;
            }
            // Una arista eliminada a la derecha del lienzo deja una cola
            // constante: hay que pintarla hasta el final de la región.
            if saldo != 0.0 { der = c[2]; }
            let base = (y-self.y0) as usize * self.w;
            for x in izq.max(c[0])..der.min(c[2]) {
                let p = x as f64;
                let mut area = 0.0;
                for &[l,r,dy,esc] in &lados[..n] {
                    if p >= r { area += dy; }
                    else if p+1.0 <= l { continue; }
                    else if p <= l && r <= p+1.0 {
                        area += dy * (p+1.0 - 0.5*(l+r));
                    } else {
                        let a = l.max(p);
                        let b = r.min(p+1.0);
                        area += esc * ((a-l) + (b-a) * (p+1.0 - 0.5*(a+b)));
                    }
                }
                let k = area.abs().min(1.0) as f32 * alfa;
                if k <= 0.0 { continue; }
                let d = &mut capa.px[base + x as usize];
                let q = 1.0 - k;
                for j in 0..3 { d[j] = col[j] * k + d[j] * q; }
                d[3] = k + d[3] * q;
            }
        }
    }

    /// Pinta la unión de motas: la cobertura de cada píxel es la fracción de sus muestras
    /// que cubre algún disco.
    fn pintar_motas(&mut self, t: &Motas) {
        if t.w != self.w || t.alto == 0 || self.y0 as usize % t.alto != 0 {
            return;
        }
        let Some(m) = t.bandas.get(self.y0 as usize / t.alto).filter(|m| m.len() == self.w * self.h) else { return };
        let c = inter(self.caja_recorte(), self.capas.last().unwrap().caja);
        if vacia(&c) {
            return;
        }
        let (w, y0, col) = (self.w, self.y0, t.col);
        let muestras = (MOTAS_LADO * MOTAS_LADO) as f32;
        let recorte = self.recortes.last();
        let capa = self.capas.last_mut().unwrap();
        for y in c[1]..c[3] {
            let base = (y - y0) as usize * w;
            for x in c[0] as usize..c[2] as usize {
                let bits = m[base + x];
                if bits == 0 {
                    continue;
                }
                let mut k = bits.count_ones() as f32 / muestras;
                if let Some(r) = recorte {
                    k *= r.m[base + x];
                }
                let d = &mut capa.px[base + x];
                let q = 1.0 - k;
                d[0] = col[0] * k + d[0] * q;
                d[1] = col[1] * k + d[1] * q;
                d[2] = col[2] * k + d[2] * q;
                d[3] = k + d[3] * q;
            }
        }
    }

    fn pintar(&mut self, forma: &crate::raster::Forma, sub: Option<&[u32]>, cob: Cobertura, fuente: &Fuente, comp: &Comp) {
        if forma.segs.is_empty() {
            return;
        }
        let capa_caja = self.capas.last().unwrap().caja;
        let c = inter(inter(caja_entera(forma.caja), self.caja_recorte()), capa_caja);
        if vacia(&c) {
            return;
        }
        let (rw, rh) = ((c[2] - c[0]) as usize, (c[3] - c[1]) as usize);
        if rw >= 64 && forma.segs.len() <= 8 && sub.is_none()
            && cob == Cobertura::Area(Regla::NoNula) && comp.modo == Modo::Normal
            && self.recortes.is_empty() && comp.mascara.is_none()
            && forma.segs.iter().any(|e| (e[2]-e[0]).abs() >= 0.35 * rw as f32) {
            if let Fuente::Color(col) = fuente {
                self.pintar_bandas(&forma.segs, c, *col, comp.alfa);
                return;
            }
        }
        let t0 = std::time::Instant::now();
        // Piezas finas que se pisan: la cobertura sale de contar vueltas, no de sumar áreas.
        let vueltas = cob == Cobertura::Vueltas;
        if vueltas {
            let mut barrido = crate::raster::Barrido::default();
            barrido.cobertura(forma, sub, false, c[0], c[1], rw, rh, &mut self.cob);
        } else {
            self.acc.preparar(c[0], c[1], rw, rh);
            self.acc.forma_parcial(forma, sub);
        }
        let t1 = t0.elapsed();
        let regla = match cob {
            Cobertura::Area(r) => r,
            Cobertura::Vueltas => Regla::NoNula,
        };
        if let (false, Fuente::Color(col), Modo::Normal, None) = (vueltas, fuente, comp.modo, &comp.mascara) {
            // Color liso: la cobertura se recorre por tramos y se pinta según sale, sin
            // guardarla. El interior de la forma es un tramo entero que solo hay que rellenar.
            let (w, y0, alfa) = (self.w, self.y0, comp.alfa);
            let lleno = [col[0], col[1], col[2], 1.0];
            let recorte = self.recortes.last();
            let capa = self.capas.last_mut().unwrap();
            for yy in 0..rh {
                let base = ((c[1] - y0) as usize + yy) * w + c[0] as usize;
                let fila = &mut capa.px[base..base + rw];
                let m = recorte.map(|r| &r.m[base..base + rw]);
                self.acc.tramos(regla, yy, |x, n, cob| {
                    let k = cob * alfa;
                    if k <= 0.0 {
                        return;
                    }
                    let Some(m) = m else {
                        if k >= 1.0 {
                            fila[x..x + n].fill(lleno);
                        } else {
                            let q = 1.0 - k;
                            for d in &mut fila[x..x + n] {
                                *d = [col[0] * k + d[0] * q, col[1] * k + d[1] * q, col[2] * k + d[2] * q, k + d[3] * q];
                            }
                        }
                        return;
                    };
                    for (d, &km) in fila[x..x + n].iter_mut().zip(&m[x..x + n]) {
                        let k = k * km;
                        if k > 0.0 {
                            let q = 1.0 - k;
                            *d = [col[0] * k + d[0] * q, col[1] * k + d[1] * q, col[2] * k + d[2] * q, k + d[3] * q];
                        }
                    }
                });
            }
            return;
        }
        if !vueltas {
            self.acc.cobertura(regla, &mut self.cob);
        }
        if forma.segs.len() > 100_000 && std::env::var_os("PDFINITIVO_PERF").is_some() {
            eprintln!("franja y0={} acumular {:?} total {:?} segs_franja {}", self.y0, t1, t0.elapsed(), sub.map_or(forma.segs.len(), |s| s.len()));
        }
        let mascara = comp.mascara.as_ref().map(|m| self.mascara(m));
        let w = self.w;
        let y0 = self.y0;
        let alfa = comp.alfa;
        let modo = comp.modo;
        self.factor.resize(rw, 0.0);
        // Filas del pintor ya calculadas: `bloque.0..bloque.1`, seguidas en `fila_src`.
        let por_bloque = match fuente {
            Fuente::Pintor(p) => p.filas_por_bloque(rw).max(1),
            Fuente::Color(_) => 1,
        };
        let mut bloque = (0usize, 0usize);
        let recorte = self.recortes.last();
        let capa = self.capas.last_mut().unwrap();
        for yy in 0..rh {
            let fy = (c[1] - y0) as usize + yy;
            let base = fy * w + c[0] as usize;
            // Factor por píxel: cobertura × recorte × máscara × alfa.
            let mut alguno = false;
            for xx in 0..rw {
                let mut k = self.cob[yy * rw + xx] * alfa;
                if let Some(r) = recorte {
                    k *= r.m[base + xx];
                }
                if let Some(m) = &mascara {
                    k *= m[base + xx];
                }
                self.factor[xx] = k;
                alguno |= k > 0.0;
            }
            if !alguno {
                continue;
            }
            let fila = &mut capa.px[base..base + rw];
            match fuente {
                Fuente::Color(col) => {
                    if modo == Modo::Normal {
                        for xx in 0..rw {
                            let k = self.factor[xx];
                            if k <= 0.0 {
                                continue;
                            }
                            let d = &mut fila[xx];
                            let q = 1.0 - k;
                            d[0] = col[0] * k + d[0] * q;
                            d[1] = col[1] * k + d[1] * q;
                            d[2] = col[2] * k + d[2] * q;
                            d[3] = k + d[3] * q;
                        }
                    } else {
                        for xx in 0..rw {
                            let k = self.factor[xx];
                            if k > 0.0 {
                                componer(modo, &mut fila[xx], [col[0] * k, col[1] * k, col[2] * k, k]);
                            }
                        }
                    }
                }
                Fuente::Pintor(p) => {
                    if yy >= bloque.1 {
                        bloque = (yy, yy + por_bloque.min(rh - yy));
                        self.fila_src.resize((bloque.1 - yy) * rw, [0.0; 4]);
                        p.bloque(c[1] + yy as i32, c[0], rw, &mut self.fila_src);
                    }
                    let src = &self.fila_src[(yy - bloque.0) * rw..][..rw];
                    for xx in 0..rw {
                        let k = self.factor[xx];
                        if k <= 0.0 {
                            continue;
                        }
                        let s = src[xx];
                        componer(modo, &mut fila[xx], [s[0] * k, s[1] * k, s[2] * k, s[3] * k]);
                    }
                }
            }
        }
    }
}

/// RGBA premultiplicado → RGB de 8 bits sobre blanco.
pub fn a_rgb8(px: &[Px]) -> Vec<u8> {
    let mut v = vec![0u8; px.len() * 3];
    a_rgb8_en(px, &mut v);
    v
}

/// Premultiplicado sobre blanco → RGB de 8 bits, en `out` (3 bytes por píxel).
fn a_rgb8_en(px: &[Px], out: &mut [u8]) {
    // Sobre blanco. `max` y `min` (no `clamp`) dejan en 0 lo que no sea un número, y con el
    // valor ya entre 0 y 255,5 la conversión a entero no necesita comprobar nada.
    #[inline(always)]
    fn uno(p: &Px) -> [u8; 4] {
        let k = 1.0 - p[3].max(0.0).min(1.0);
        let mut o = [0u8; 4];
        for c in 0..4 {
            let x = (p[c] + k).max(0.0).min(1.0) * 255.0 + 0.5;
            // SAFETY: 0 ≤ x ≤ 255,5.
            o[c] = unsafe { x.to_int_unchecked::<i32>() } as u8;
        }
        o
    }
    let n = px.len().min(out.len() / 3);
    // De cuatro en cuatro, con el cuarto octeto de cada píxel pisado por el siguiente.
    let enteros = n.saturating_sub(1);
    for (p, o) in px[..enteros].iter().zip(out.chunks_exact_mut(3)) {
        let v = uno(p);
        // SAFETY: tras el píxel `i < n - 1` quedan al menos 3 octetos más en `out`.
        unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), o.as_mut_ptr(), 4) };
    }
    if n > 0 {
        let v = uno(&px[n - 1]);
        out[(n - 1) * 3..n * 3].copy_from_slice(&v[..3]);
    }
}

#[cfg(test)]
mod pruebas_bandas {
    use super::*;

    #[test]
    fn diagonal_recortada_con_y_sin_arista_derecha() {
        let segs = [[1., 0., 81., 80.], [83., 80., 3., 0.]];
        for n in 1..=2 {
            let mut f = Franja::new(96, 7, 32);
            let caja = f.caja_franja();
            f.capas.push(Capa { px: vec![[0.; 4]; 96 * 32], caja, fondo: None });
            f.pintar_bandas(&segs[..n], caja, [1., 0., 0.], 0.5);
            for y in 7..39 {
                for x in 0..96 {
                    let k = if x == y + 1 || (n == 2 && x == y + 3) {
                        0.25
                    } else if x == y + 2 || (n == 1 && x > y + 1) {
                        0.5
                    } else {
                        0.
                    };
                    assert_eq!(f.capas[0].px[(y - 7) * 96 + x], [k, 0., 0., k]);
                }
            }
        }
    }
}
