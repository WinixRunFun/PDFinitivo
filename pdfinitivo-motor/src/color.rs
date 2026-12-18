//! Espacios de color (ISO 32000-1 §8.6). Todo se convierte a RGB lineal de dispositivo [0, 1].

use crate::documento::Documento;
use crate::funciones::{self, Func};
use crate::objetos::*;
use std::sync::Arc;

#[derive(Clone)]
pub enum Espacio {
    Gris,
    Rgb,
    Cmyk,
    Lab { blanco: [f64; 3], rango: [f64; 4] },
    Indexado { base: Box<Espacio>, max: usize, tabla: Arc<Vec<u8>> },
    /// Separation y DeviceN: n componentes, función de tinta y espacio alternativo.
    Separacion { n: usize, alterno: Box<Espacio>, f: Option<Arc<Func>>, ninguno: bool },
    Patron(Option<Box<Espacio>>),
}

impl Espacio {
    pub fn n(&self) -> usize {
        match self {
            Espacio::Gris => 1,
            Espacio::Rgb => 3,
            Espacio::Cmyk => 4,
            Espacio::Lab { .. } => 3,
            Espacio::Indexado { .. } => 1,
            Espacio::Separacion { n, .. } => *n,
            Espacio::Patron(b) => b.as_ref().map_or(0, |b| b.n()),
        }
    }

    pub fn inicial(&self) -> Vec<f64> {
        match self {
            Espacio::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            Espacio::Lab { rango, .. } => vec![0.0, 0.0f64.clamp(rango[0], rango[1]), 0.0f64.clamp(rango[2], rango[3])],
            Espacio::Separacion { n, .. } => vec![1.0; *n],
            _ => vec![0.0; self.n().max(1)],
        }
    }

    pub fn a_rgb(&self, c: &[f64]) -> [f32; 3] {
        let g = |i: usize| c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0) as f32;
        match self {
            Espacio::Gris => {
                let v = g(0);
                [v, v, v]
            }
            Espacio::Rgb => [g(0), g(1), g(2)],
            Espacio::Cmyk => cmyk_a_rgb(g(0), g(1), g(2), g(3)),
            Espacio::Lab { blanco, rango } => {
                let l = c.first().copied().unwrap_or(0.0).clamp(0.0, 100.0);
                let a = c.get(1).copied().unwrap_or(0.0).clamp(rango[0], rango[1]);
                let b = c.get(2).copied().unwrap_or(0.0).clamp(rango[2], rango[3]);
                lab_a_rgb(l, a, b, blanco)
            }
            Espacio::Indexado { base, max, tabla } => {
                let i = (c.first().copied().unwrap_or(0.0).round().max(0.0) as usize).min(*max);
                let nb = base.n();
                let mut v = vec![0.0; nb];
                for k in 0..nb {
                    v[k] = tabla.get(i * nb + k).copied().unwrap_or(0) as f64 / 255.0;
                }
                // Lab en tablas indexadas: hay que desnormalizar.
                if let Espacio::Lab { rango, .. } = &**base {
                    v[0] *= 100.0;
                    v[1] = rango[0] + v[1] * (rango[1] - rango[0]);
                    v[2] = rango[2] + v[2] * (rango[3] - rango[2]);
                }
                base.a_rgb(&v)
            }
            Espacio::Separacion { n, alterno, f, ninguno } => {
                if *ninguno {
                    return [1.0, 1.0, 1.0];
                }
                match f {
                    Some(f) => {
                        let mut s = vec![0.0; alterno.n()];
                        f.evaluar(&c[..(*n).min(c.len())], &mut s);
                        alterno.a_rgb(&s)
                    }
                    None => {
                        let t = g(0);
                        [1.0 - t, 1.0 - t, 1.0 - t]
                    }
                }
            }
            Espacio::Patron(Some(b)) => b.a_rgb(c),
            Espacio::Patron(None) => [0.0; 3],
        }
    }

    pub fn es_patron(&self) -> bool {
        matches!(self, Espacio::Patron(_))
    }

    /// Rango por defecto de cada componente (para /Decode de imágenes).
    pub fn rango_decode(&self, bpc: u32) -> Vec<f64> {
        match self {
            Espacio::Indexado { .. } => vec![0.0, ((1u64 << bpc) - 1) as f64],
            Espacio::Lab { rango, .. } => vec![0.0, 100.0, rango[0], rango[1], rango[2], rango[3]],
            _ => (0..self.n()).flat_map(|_| [0.0, 1.0]).collect(),
        }
    }
}

pub fn cmyk_a_rgb(c: f32, m: f32, y: f32, k: f32) -> [f32; 3] {
    // Conversión ingenua mejorada: se parece a lo que hace un perfil por defecto sin serlo.
    let r = (1.0 - c) * (1.0 - k);
    let g = (1.0 - m) * (1.0 - k);
    let b = (1.0 - y) * (1.0 - k);
    [r, g, b]
}

fn lab_a_rgb(l: f64, a: f64, b: f64, w: &[f64; 3]) -> [f32; 3] {
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let g = |t: f64| if t > 6.0 / 29.0 { t * t * t } else { 3.0 * (6.0f64 / 29.0).powi(2) * (t - 4.0 / 29.0) };
    let (x, y, z) = (w[0] * g(fx), w[1] * g(fy), w[2] * g(fz));
    // XYZ (D65 aprox.) → sRGB lineal → gamma
    let r = 3.2406 * x - 1.5372 * y - 0.4986 * z;
    let gg = -0.9689 * x + 1.8758 * y + 0.0415 * z;
    let bb = 0.0557 * x - 0.2040 * y + 1.0570 * z;
    let gam = |v: f64| {
        let v = v.clamp(0.0, 1.0);
        (if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) as f32
    };
    [gam(r), gam(gg), gam(bb)]
}

/// Interpreta un espacio de color (nombre o array), consultando /ColorSpace de los recursos.
pub fn cargar(doc: &Documento, o: &Objeto, recursos: &Dic, prof: u32) -> Espacio {
    if prof > 16 {
        return Espacio::Gris;
    }
    let o = doc.resolver(o);
    match &o {
        Objeto::Nombre(n) => match n.bytes() {
            b"DeviceGray" | b"G" | b"CalGray" => Espacio::Gris,
            b"DeviceRGB" | b"RGB" | b"CalRGB" => Espacio::Rgb,
            b"DeviceCMYK" | b"CMYK" => Espacio::Cmyk,
            b"Pattern" => Espacio::Patron(None),
            b"Indexed" | b"I" => Espacio::Gris,
            otro => {
                // Nombre de recurso.
                let cs = doc.get(recursos, b"ColorSpace");
                match cs.dic().and_then(|d| d.get(otro)) {
                    Some(def) => cargar(doc, def, recursos, prof + 1),
                    None => Espacio::Gris,
                }
            }
        },
        Objeto::Lista(l) if !l.is_empty() => {
            let familia = doc.resolver(&l[0]);
            let familia = familia.nombre().unwrap_or(b"");
            match familia {
                b"DeviceGray" | b"CalGray" | b"G" => Espacio::Gris,
                b"DeviceRGB" | b"CalRGB" | b"RGB" => Espacio::Rgb,
                b"DeviceCMYK" | b"CMYK" => Espacio::Cmyk,
                b"Lab" => {
                    let d = l.get(1).map(|o| doc.resolver(o)).and_then(|o| o.dic().cloned()).unwrap_or_default();
                    let wp = nums(doc, &doc.get(&d, b"WhitePoint"));
                    let r = nums(doc, &doc.get(&d, b"Range"));
                    Espacio::Lab {
                        blanco: [*wp.first().unwrap_or(&0.9505), *wp.get(1).unwrap_or(&1.0), *wp.get(2).unwrap_or(&1.089)],
                        rango: if r.len() >= 4 { [r[0], r[1], r[2], r[3]] } else { [-100.0, 100.0, -100.0, 100.0] },
                    }
                }
                b"ICCBased" => {
                    let s = l.get(1).map(|o| doc.resolver(o));
                    let d = s.as_ref().and_then(|s| s.dic().cloned()).unwrap_or_default();
                    if let Some(alt) = d.get(b"Alternate") {
                        let e = cargar(doc, alt, recursos, prof + 1);
                        if !matches!(e, Espacio::Patron(_)) {
                            return e;
                        }
                    }
                    match doc.get(&d, b"N").entero().unwrap_or(3) {
                        1 => Espacio::Gris,
                        4 => Espacio::Cmyk,
                        _ => Espacio::Rgb,
                    }
                }
                b"Indexed" | b"I" => {
                    let base = l.get(1).map(|b| cargar(doc, b, recursos, prof + 1)).unwrap_or(Espacio::Rgb);
                    let max = l.get(2).map(|o| doc.resolver(o)).and_then(|o| o.entero()).unwrap_or(0).clamp(0, 255) as usize;
                    let tabla = match l.get(3).map(|o| doc.resolver(o)) {
                        Some(Objeto::Cadena(c)) => c.to_vec(),
                        Some(Objeto::Stream(s)) => doc.decodificar(&s).datos,
                        _ => Vec::new(),
                    };
                    Espacio::Indexado { base: Box::new(base), max, tabla: Arc::new(tabla) }
                }
                b"Separation" | b"DeviceN" => {
                    let n = if familia == b"Separation" {
                        1
                    } else {
                        l.get(1).map(|o| doc.resolver(o)).and_then(|o| o.lista().map(|x| x.len())).unwrap_or(1)
                    };
                    let ninguno = familia == b"Separation" && l.get(1).map(|o| doc.resolver(o)).map_or(false, |o| o.es_nombre(b"None"));
                    let alterno = l.get(2).map(|b| cargar(doc, b, recursos, prof + 1)).unwrap_or(Espacio::Gris);
                    let f = l.get(3).and_then(|f| funciones::cargar(doc, f)).map(Arc::new);
                    Espacio::Separacion { n, alterno: Box::new(alterno), f, ninguno }
                }
                b"Pattern" => {
                    let base = l.get(1).map(|b| Box::new(cargar(doc, b, recursos, prof + 1)));
                    Espacio::Patron(base)
                }
                _ => Espacio::Gris,
            }
        }
        _ => Espacio::Gris,
    }
}

pub fn nums(doc: &Documento, o: &Objeto) -> Vec<f64> {
    doc.resolver(o).lista().map(|l| l.iter().map(|x| doc.resolver(x).num().unwrap_or(0.0)).collect()).unwrap_or_default()
}
