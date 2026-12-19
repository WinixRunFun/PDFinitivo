//! Patrones (ISO 32000-1 §8.7): de mosaico (tipo 1) y de sombreado (tipo 2).
//!
//! Mosaico, según el tamaño de la celda en el dispositivo:
//! - pocas celdas sobre la forma (celda grande): se dibuja cada celda en su sitio, recortada;
//! - muchas celdas: se dibuja un periodo en una textura y se repite al muestrear;
//! - celda menor que un píxel: el color medio del periodo (lo que da el filtro de caja), que se
//!   calcula una vez por patrón y se reutiliza a cualquier escala menor.

use crate::composicion;
use crate::contenido::{Interprete, Pintura, Textura};
use crate::geom::Matriz;
use crate::lista::*;
use crate::objetos::*;
use crate::raster::{Forma, Regla};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Colores medios ya calculados: (stream, color base de los no coloreados) → RGBA premultiplicado.
fn medias() -> &'static Mutex<HashMap<(usize, [u32; 3]), [f32; 4]>> {
    static M: OnceLock<Mutex<HashMap<(usize, [u32; 3]), [f32; 4]>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Máximo de celdas para dibujarlas una a una.
const MAX_DIRECTAS: f64 = 16.0;
/// Máximo de celdas (contadas sobre la caja visible) para el modo directo.
const MAX_CELDAS_DIRECTAS: f64 = 36.0;
/// Celda (en píxeles) por debajo de la cual se usa el color medio: 0,6 celdas por píxel.
/// El umbral y las 4×4 muestras son los de `medir/referencia.py` de la PDF arena (MIT).
const UMBRAL_MEDIA: f64 = 1.0 / 0.6;
/// Muestras por lado de píxel al leer la textura (y su resolución relativa al dispositivo).
const SM: usize = 4;

struct Mosaico {
    s: Arc<Stream>,
    bbox: [f64; 4],
    xs: f64,
    ys: f64,
    /// Espacio del patrón → dispositivo.
    m: Matriz,
    recursos: Dic,
    coloreado: bool,
    rgb: [f32; 3],
}

/// Prepara la pintura de un patrón. Devuelve la fuente para pintar la forma, o `None` si ya
/// se ha dibujado (modo directo) o no hay nada que pintar. Puede ajustar `comp` (alfa medio).
pub fn pintar_patron(it: &mut Interprete, p: &Objeto, pint: &Pintura, forma: &Arc<Forma>, cob: Cobertura, comp: &mut Comp) -> Option<Fuente> {
    let doc = it.doc;
    let d = match p {
        Objeto::Stream(s) => s.dic.clone(),
        Objeto::Dic(d) => d.clone(),
        _ => return None,
    };
    let mat = Matriz::de(&crate::color::nums(doc, &doc.get(&d, b"Matrix")));
    let m = mat.por(&it.ctm_base);
    match doc.get(&d, b"PatternType").entero() {
        Some(2) => {
            let sh = doc.get(&d, b"Shading");
            let s = crate::sombreado::cargar(doc, &sh, &it.est.recursos)?;
            let p = crate::sombreado::pintor(doc, &s, &m, (it.lista.ancho, it.lista.alto), it.hilos)?;
            Some(Fuente::Pintor(p))
        }
        Some(1) => {
            let s = p.stream()?.clone();
            if std::env::var_os("PDFINITIVO_TRAZA_PAT").is_some() {
                eprintln!("patrón {:?} prof {} caja {:?} vis {:?} ctm {:?} segs {:?}", s.origen, it.prof, forma.caja, it.caja_visible(forma), it.est.ctm, &forma.segs[..forma.segs.len().min(6)]);
            }
            let bb = crate::color::nums(doc, &doc.get(&d, b"BBox"));
            if bb.len() < 4 {
                return None;
            }
            let bbox = [bb[0].min(bb[2]), bb[1].min(bb[3]), bb[0].max(bb[2]), bb[1].max(bb[3])];
            let xs = doc.get(&d, b"XStep").num().unwrap_or(0.0).abs();
            let ys = doc.get(&d, b"YStep").num().unwrap_or(0.0).abs();
            if !(xs > 0.0 && ys > 0.0 && xs.is_finite() && ys.is_finite()) || bbox[2] <= bbox[0] || bbox[3] <= bbox[1] {
                return None;
            }
            let coloreado = doc.get(&d, b"PaintType").entero().unwrap_or(1) != 2;
            let recursos = doc.get(&d, b"Resources").dic().cloned().unwrap_or_default();
            let mo = Mosaico { s, bbox, xs, ys, m, recursos, coloreado, rgb: pint.rgb };
            mosaico(it, &mo, forma, cob, comp)
        }
        _ => None,
    }
}

fn mosaico(it: &mut Interprete, mo: &Mosaico, forma: &Arc<Forma>, cob: Cobertura, comp: &mut Comp) -> Option<Fuente> {
    let m = &mo.m;
    // Lados de la celda en el dispositivo.
    let lx = (m.a * mo.xs).hypot(m.b * mo.xs);
    let ly = (m.c * mo.ys).hypot(m.d * mo.ys);
    if !(lx.is_finite() && ly.is_finite()) {
        return None;
    }
    if lx.max(ly) < UMBRAL_MEDIA {
        let c = media(it, mo);
        if c[3] <= 0.0 {
            return None;
        }
        comp.alfa *= c[3];
        return Some(Fuente::Color([c[0] / c[3], c[1] / c[3], c[2] / c[3]]));
    }
    // ¿Cuántas celdas tocan la forma? (por área: caja de la forma / área de la celda)
    let caja = it.caja_visible(forma);
    let area_forma = ((caja[2] - caja[0]).max(0.0) * (caja[3] - caja[1]).max(0.0)) as f64;
    let area_celda = (m.a * m.d - m.b * m.c).abs() * mo.xs * mo.ys;
    if area_celda <= 0.0 {
        return None;
    }
    if area_forma / area_celda <= MAX_DIRECTAS && directo(it, mo, forma, cob, comp) {
        return None;
    }
    // Textura de un periodo, alineada con el espacio del patrón.
    // Sobremuestreo SM, salvo que la textura pase de 2048 de lado.
    let sobre = (SM as f64).min(2048.0 / lx.max(ly)).max(1.0);
    let k_x = ((lx * sobre).log2() * 4.0).ceil() as i32;
    let k_y = ((ly * sobre).log2() * 4.0).ceil() as i32;
    let tw = 2f64.powf(k_x as f64 / 4.0).ceil().clamp(1.0, 4096.0) as usize;
    let th = 2f64.powf(k_y as f64 / 4.0).ceil().clamp(1.0, 4096.0) as usize;
    let clave_extra = [mo.rgb[0].to_bits(), mo.rgb[1].to_bits(), mo.rgb[2].to_bits(), 0x5041_5400, k_y as u32, 0, 0];
    let clave = (Arc::as_ptr(&mo.s) as usize, k_x, clave_extra);
    let existente = it.caches.texturas.lock().unwrap().get(&clave).cloned();
    let tex = match existente {
        Some(t) => t,
        None => {
            let t = Arc::new(periodo(it, mo, tw, th));
            it.caches.texturas.lock().unwrap().insert(clave, t.clone());
            t
        }
    };
    // Dispositivo → píxeles de la textura.
    let t = a_textura(mo, tw, th);
    let inv = m.inversa()?.por(&t);
    Some(Fuente::Pintor(Arc::new(PintorMosaico { tex, inv })))
}

/// Espacio del patrón → píxeles de una textura tw×th que cubre un periodo (y hacia abajo).
fn a_textura(mo: &Mosaico, tw: usize, th: usize) -> Matriz {
    let (sx, sy) = (tw as f64 / mo.xs, th as f64 / mo.ys);
    Matriz::new(sx, 0.0, 0.0, -sy, -mo.bbox[0] * sx, (mo.bbox[1] + mo.ys) * sy)
}

/// Dibuja un periodo del mosaico en una textura tw×th (RGBA premultiplicado).
fn periodo(it: &Interprete, mo: &Mosaico, tw: usize, th: usize) -> Textura {
    let t = a_textura(mo, tw, th);
    let mut sub = Interprete::new(it.doc, it.caches, tw as u32, th as u32, t, mo.recursos.clone());
    sub.prof = it.prof + 1;
    sub.hilos = 1;
    // Copias de la celda que caen en el periodo [x0, x0+xs) × [y0, y0+ys).
    let (px0, py0) = (mo.bbox[0], mo.bbox[1]);
    let i0 = ((px0 - mo.bbox[2]) / mo.xs).floor() as i64;
    let i1 = ((px0 + mo.xs - mo.bbox[0]) / mo.xs).ceil() as i64;
    let j0 = ((py0 - mo.bbox[3]) / mo.ys).floor() as i64;
    let j1 = ((py0 + mo.ys - mo.bbox[1]) / mo.ys).ceil() as i64;
    if (i1 - i0 + 1) * (j1 - j0 + 1) <= 64 && sub.prof < 40 {
        let datos = it.doc.decodificar(&mo.s).datos;
        for j in j0..=j1 {
            for i in i0..=i1 {
                let ctm = Matriz::traslacion(i as f64 * mo.xs, j as f64 * mo.ys).por(&t);
                celda(&mut sub, mo, &ctm, &datos);
            }
        }
    }
    let hilos = if tw * th > 256 * 256 { it.hilos } else { 1 };
    let px = composicion::renderizar(&sub.lista, None, hilos);
    Textura { w: tw, h: th, px }
}

/// Ejecuta el contenido de una celda con `ctm` (espacio del patrón → dispositivo), recortado a la BBox.
fn celda(it: &mut Interprete, mo: &Mosaico, ctm: &Matriz, datos: &[u8]) {
    it.con_camino_limpio(|it| celda_dentro(it, mo, ctm, datos))
}

fn celda_dentro(it: &mut Interprete, mo: &Mosaico, ctm: &Matriz, datos: &[u8]) {
    let guarda = it.est.clone();
    let base = it.ctm_base;
    let (tm, tlm, en) = (it.tm, it.tlm, it.en_texto);
    it.est.ctm = *ctm;
    it.ctm_base = *ctm;
    it.est.recursos = mo.recursos.clone();
    it.est.ca = 1.0;
    it.est.ca_traz = 1.0;
    it.est.modo = Modo::Normal;
    it.est.mascara = None;
    it.est.recortes = 0;
    if !mo.coloreado {
        it.est.rell.rgb = mo.rgb;
        it.est.traz.rgb = mo.rgb;
        it.est.rell.espacio = crate::color::Espacio::Rgb;
        it.est.traz.espacio = crate::color::Espacio::Rgb;
        it.est.rell.patron = None;
        it.est.traz.patron = None;
    }
    let caja = it.forma_rect(mo.bbox);
    it.recortar(caja, Regla::NoNula);
    if it.recorte_vacio() {
        it.lista.ordenes.push(Orden::FinRecorte);
        it.est = guarda;
        it.ctm_base = base;
        return;
    }
    let nivel = it.nivel();
    it.prof += 1;
    it.ejecutar(datos);
    it.prof -= 1;
    it.cerrar_hasta(nivel);
    for _ in 0..it.est.recortes {
        it.lista.ordenes.push(Orden::FinRecorte);
    }
    it.est = guarda;
    it.ctm_base = base;
    it.tm = tm;
    it.tlm = tlm;
    it.en_texto = en;
}

/// Pocas celdas: se dibujan en su sitio, recortadas a la forma, dentro de un grupo si hace falta.
fn directo(it: &mut Interprete, mo: &Mosaico, forma: &Arc<Forma>, cob: Cobertura, comp: &Comp) -> bool {
    if it.prof > 40 {
        return true;
    }
    let inv = match mo.m.inversa() {
        Some(i) => i,
        None => return true,
    };
    let c = it.caja_visible(forma);
    let cp = inv.caja([c[0] as f64, c[1] as f64, c[2] as f64, c[3] as f64]);
    let fi0 = ((cp[0] - mo.bbox[2]) / mo.xs).floor();
    let fi1 = ((cp[2] - mo.bbox[0]) / mo.xs).ceil();
    let fj0 = ((cp[1] - mo.bbox[3]) / mo.ys).floor();
    let fj1 = ((cp[3] - mo.bbox[1]) / mo.ys).ceil();
    let n = (fi1 - fi0 + 1.0) * (fj1 - fj0 + 1.0);
    if !(n.is_finite() && n >= 1.0 && n <= MAX_CELDAS_DIRECTAS) {
        return false;
    }
    let (i0, i1, j0, j1) = (fi0 as i64, fi1 as i64, fj0 as i64, fj1 as i64);
    if std::env::var_os("PDFINITIVO_TRAZA_PAT").is_some() {
        eprintln!("directo prof {} celdas {} caja {:?} m {:?}", it.prof, n, c, mo.m);
    }
    let grupo = comp.alfa < 1.0 || comp.modo != Modo::Normal || comp.mascara.is_some();
    if grupo {
        it.lista.ordenes.push(Orden::GrupoIni { caja: c, aislado: true, knockout: false });
    }
    let regla = match cob {
        Cobertura::Area(r) => r,
        Cobertura::Estadistica => Regla::NoNula,
    };
    let caja_antes = it.est.caja_recorte;
    it.limitar_recorte(forma);
    it.lista.ordenes.push(Orden::Recortar { forma: forma.clone(), regla, funde: false });
    let datos = it.doc.decodificar(&mo.s).datos;
    for j in j0..=j1 {
        for i in i0..=i1 {
            let ctm = Matriz::traslacion(i as f64 * mo.xs, j as f64 * mo.ys).por(&mo.m);
            celda(it, mo, &ctm, &datos);
        }
    }
    it.lista.ordenes.push(Orden::FinRecorte);
    it.est.caja_recorte = caja_antes;
    if grupo {
        it.lista.ordenes.push(Orden::GrupoFin { comp: comp.clone() });
    }
    true
}

/// Color medio (premultiplicado) de un periodo.
fn media(it: &Interprete, mo: &Mosaico) -> [f32; 4] {
    let clave = (Arc::as_ptr(&mo.s) as usize, [mo.rgb[0].to_bits(), mo.rgb[1].to_bits(), mo.rgb[2].to_bits()]);
    if let Some(c) = medias().lock().unwrap().get(&clave) {
        return *c;
    }
    const N: usize = 16;
    let tex = periodo(it, mo, N, N);
    let mut acc = [0.0f64; 4];
    for p in &tex.px {
        for k in 0..4 {
            acc[k] += p[k] as f64;
        }
    }
    let n = (N * N) as f64;
    let c = [(acc[0] / n) as f32, (acc[1] / n) as f32, (acc[2] / n) as f32, (acc[3] / n) as f32];
    medias().lock().unwrap().insert(clave, c);
    c
}

/// Textura periódica con muestreo bilineal (y vuelta al otro lado en los bordes).
pub struct PintorMosaico {
    tex: Arc<Textura>,
    inv: Matriz,
}

impl Pintor for PintorMosaico {
    /// SM×SM muestras puntuales por píxel (vecino más cercano) en la textura periódica.
    fn fila(&self, y: i32, x0: i32, out: &mut [[f32; 4]]) {
        let t = &self.tex;
        let (w, h) = (t.w as f64, t.h as f64);
        let m = &self.inv;
        let k = 1.0 / (SM * SM) as f32;
        let paso = 1.0 / SM as f64;
        for (i, o) in out.iter_mut().enumerate() {
            let mut acc = [0.0f32; 4];
            let px = (x0 as i64 + i as i64) as f64;
            for sy in 0..SM {
                let yy = y as f64 + (sy as f64 + 0.5) * paso;
                for sx in 0..SM {
                    let xx = px + (sx as f64 + 0.5) * paso;
                    let u = (m.a * xx + m.c * yy + m.e).rem_euclid(w);
                    let v = (m.b * xx + m.d * yy + m.f).rem_euclid(h);
                    let p = t.px[(v as usize).min(t.h - 1) * t.w + (u as usize).min(t.w - 1)];
                    acc[0] += p[0];
                    acc[1] += p[1];
                    acc[2] += p[2];
                    acc[3] += p[3];
                }
            }
            *o = [acc[0] * k, acc[1] * k, acc[2] * k, acc[3] * k];
        }
    }
}
