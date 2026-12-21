//! Trazos: convierte un camino en polígonos que se rellenan con la regla no nula.
//!
//! Cada tramo es un cuadrilátero; cada vértice añade su unión (redonda, inglete o bisel) y cada
//! extremo abierto su terminación. Todas las piezas llevan la misma orientación, así que la regla
//! no nula da su unión. Se trabaja en espacio de usuario y se transforma al final: así el grosor
//! se deforma bien con matrices no uniformes.
//!
//! Guiones: si un periodo entero mide menos de 1/16 de píxel en el dispositivo, el trazo se pinta
//! continuo y el llamante multiplica su alfa por la proporción de tinta (la media exacta).

use crate::geom::Matriz;
use crate::raster::Aplanador;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cap {
    Plana,
    Redonda,
    Cuadrada,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Union {
    Inglete,
    Redonda,
    Bisel,
}

#[derive(Clone, Debug)]
pub struct EstiloTrazo {
    pub ancho: f64,
    pub cap: Cap,
    pub union: Union,
    pub limite_inglete: f64,
    pub guiones: Vec<f64>,
    pub fase: f64,
}

/// Camino en espacio de usuario, ya aplanado: polilíneas con indicador de cierre.
pub struct Polilinea {
    pub p: Vec<(f64, f64)>,
    pub cerrada: bool,
}

pub struct Trazador<'a> {
    pub ap: &'a mut Aplanador,
    pub m: Matriz,
    pub e: &'a EstiloTrazo,
    /// Media anchura en espacio de usuario.
    hw: f64,
    /// Segmentos de arco para medio círculo (según tamaño en dispositivo).
    pasos_arco: usize,
}

pub(crate) fn rombo() -> &'static [(f64, f64); 4] {
    static UNIDAD: std::sync::OnceLock<[(f64, f64); 4]> = std::sync::OnceLock::new();
    UNIDAD.get_or_init(|| std::array::from_fn(|i| {
        let a = std::f64::consts::TAU * i as f64 / 4.0;
        (a.cos(), a.sin())
    }))
}

impl<'a> Trazador<'a> {
    pub fn new(ap: &'a mut Aplanador, m: Matriz, e: &'a EstiloTrazo) -> Self {
        let mut hw = e.ancho * 0.5;
        // Ancho 0: la línea más fina posible (1 píxel de dispositivo).
        let esc = m.escala_media().max(1e-300);
        if hw * esc < 0.5 * 1.0 && e.ancho <= 0.0 {
            hw = 0.5 / esc;
        }
        let r_disp = hw * m.escala_max();
        let pasos_arco = if r_disp < 1.0 { 2 } else { ((r_disp.sqrt() * 3.0).ceil() as usize).clamp(4, 64) };
        Trazador { ap, m, e, hw, pasos_arco }
    }

    #[inline]
    fn poligono(&mut self, pts: &[(f64, f64)]) {
        // Orientación positiva (en espacio de usuario; la matriz la cambia igual para todos).
        let mut area = 0.0;
        for i in 0..pts.len() {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            area += a.0 * b.1 - b.0 * a.1;
        }
        if area == 0.0 {
            return;
        }
        let m = self.m;
        let t = |p: (f64, f64)| m.aplicar(p.0, p.1);
        if area > 0.0 {
            let (x, y) = t(pts[0]);
            self.ap.mover(x, y);
            for &p in &pts[1..] {
                let (x, y) = t(p);
                self.ap.linea(x, y);
            }
        } else {
            let (x, y) = t(pts[pts.len() - 1]);
            self.ap.mover(x, y);
            for &p in pts[..pts.len() - 1].iter().rev() {
                let (x, y) = t(p);
                self.ap.linea(x, y);
            }
        }
        self.ap.cerrar();
    }

    fn circulo(&mut self, c: (f64, f64)) {
        let n = self.pasos_arco * 2;
        if n == 4 {
            // Mismos ángulos y redondeo que el bucle general, sin reservar
            // un vector ni recalcular las funciones trigonométricas.
            let u = rombo();
            self.poligono(&u.map(|(x, y)| (c.0 + self.hw * x, c.1 + self.hw * y)));
            return;
        }
        let mut v = Vec::with_capacity(n);
        for i in 0..n {
            let a = std::f64::consts::TAU * i as f64 / n as f64;
            v.push((c.0 + self.hw * a.cos(), c.1 + self.hw * a.sin()));
        }
        self.poligono(&v);
    }

    pub fn polilinea(&mut self, pl: &Polilinea) {
        // Quitar puntos repetidos.
        let mut p: Vec<(f64, f64)> = Vec::with_capacity(pl.p.len());
        for &q in &pl.p {
            if p.last() != Some(&q) {
                p.push(q);
            }
        }
        let cerrada = pl.cerrada && p.len() > 2;
        if cerrada && p.first() == p.last() {
            p.pop();
        }
        if p.len() == 1 {
            // Subcamino de longitud cero: solo pinta con terminación redonda, un disco. Con
            // la plana o la cuadrada no hay dirección que dar al remate y no se pinta nada
            // (ISO 32000-1 §8.5.3.2).
            if self.e.cap == Cap::Redonda {
                self.circulo(p[0]);
            }
            return;
        }
        if p.is_empty() {
            return;
        }
        let n = p.len();
        let nseg = if cerrada { n } else { n - 1 };
        let hw = self.hw;
        for i in 0..nseg {
            let a = p[i];
            let b = p[(i + 1) % n];
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l = (dx * dx + dy * dy).sqrt();
            if l == 0.0 {
                continue;
            }
            let (nx, ny) = (-dy / l * hw, dx / l * hw);
            let (mut a2, mut b2) = (a, b);
            if !cerrada && self.e.cap == Cap::Cuadrada {
                let (ex, ey) = (dx / l * hw, dy / l * hw);
                if i == 0 {
                    a2 = (a.0 - ex, a.1 - ey);
                }
                if i == nseg - 1 {
                    b2 = (b.0 + ex, b.1 + ey);
                }
            }
            self.poligono(&[(a2.0 + nx, a2.1 + ny), (b2.0 + nx, b2.1 + ny), (b2.0 - nx, b2.1 - ny), (a2.0 - nx, a2.1 - ny)]);
        }
        // Uniones
        let (desde, hasta) = if cerrada { (0, n) } else { (1, n - 1) };
        for i in desde..hasta {
            let prev = p[(i + n - 1) % n];
            let c = p[i];
            let next = p[(i + 1) % n];
            self.union(prev, c, next);
        }
        if !cerrada && self.e.cap == Cap::Redonda {
            self.circulo(p[0]);
            self.circulo(p[n - 1]);
        }
    }

    fn union(&mut self, a: (f64, f64), c: (f64, f64), b: (f64, f64)) {
        let hw = self.hw;
        let (d0x, d0y) = (c.0 - a.0, c.1 - a.1);
        let (d1x, d1y) = (b.0 - c.0, b.1 - c.1);
        let l0 = (d0x * d0x + d0y * d0y).sqrt();
        let l1 = (d1x * d1x + d1y * d1y).sqrt();
        if l0 == 0.0 || l1 == 0.0 {
            return;
        }
        let (u0x, u0y) = (d0x / l0, d0y / l0);
        let (u1x, u1y) = (d1x / l1, d1y / l1);
        let cruz = u0x * u1y - u0y * u1x;
        let punto = u0x * u1x + u0y * u1y;
        if cruz.abs() < 1e-12 && punto > 0.0 {
            return; // colineales
        }
        if self.e.union == Union::Redonda {
            self.circulo(c);
            return;
        }
        // Lado exterior: el contrario al giro.
        let s = if cruz > 0.0 { -1.0 } else { 1.0 };
        let p0 = (c.0 - u0y * hw * s, c.1 + u0x * hw * s);
        let p1 = (c.0 - u1y * hw * s, c.1 + u1x * hw * s);
        if self.e.union == Union::Inglete {
            // Longitud del inglete / ancho = 1 / sin(θ/2)
            let cos_t = (-punto).clamp(-1.0, 1.0); // ángulo entre tramos
            let sin_mitad = ((1.0 - cos_t) / 2.0).sqrt();
            if sin_mitad > 0.0 && 1.0 / sin_mitad <= self.e.limite_inglete {
                // Punta: intersección de las rectas exteriores.
                let (bx, by) = (u1x - u0x, u1y - u0y);
                let bl = (bx * bx + by * by).sqrt();
                if bl > 1e-12 {
                    let mlen = hw / sin_mitad;
                    // Dirección de la bisectriz exterior.
                    let (ex, ey) = (p0.0 + p1.0 - 2.0 * c.0, p0.1 + p1.1 - 2.0 * c.1);
                    let el = (ex * ex + ey * ey).sqrt();
                    if el > 1e-300 {
                        let tip = (c.0 + ex / el * mlen, c.1 + ey / el * mlen);
                        self.poligono(&[c, p0, tip, p1]);
                        return;
                    }
                }
            }
        }
        self.poligono(&[c, p0, p1]);
    }
}

/// Tramos encendidos de un patrón de guiones a lo largo de un periodo: intervalos disjuntos
/// y ordenados dentro de [0, periodo), medidos desde el principio del camino. `alarga` es lo
/// que cada guion crece por cada extremo (sus terminaciones). Un patrón con un número impar
/// de elementos se repite con los papeles cambiados: su periodo es el doble de su suma.
pub fn encendido(guiones: &[f64], fase: f64, alarga: f64) -> (Vec<(f64, f64)>, f64) {
    let suma: f64 = guiones.iter().sum();
    let n = guiones.len();
    let periodo = if n % 2 == 1 { 2.0 * suma } else { suma };
    if !(periodo > 0.0) || !periodo.is_finite() || !fase.is_finite() {
        return (Vec::new(), 0.0);
    }
    let mut crudos: Vec<(f64, f64)> = Vec::new();
    let mut pos = -fase.rem_euclid(periodo);
    for k in 0..(if n % 2 == 1 { 2 * n } else { n }) {
        let largo = guiones[k % n];
        if k % 2 == 0 && (largo > 0.0 || alarga > 0.0) {
            crudos.push((pos - alarga, pos + largo + alarga));
        }
        pos += largo;
    }
    // Al periodo: lo que se sale por un lado entra por el otro.
    let mut dentro: Vec<(f64, f64)> = Vec::new();
    for (a, b) in crudos {
        if b - a >= periodo {
            return (vec![(0.0, periodo)], periodo);
        }
        let a0 = a.rem_euclid(periodo);
        let b0 = a0 + (b - a);
        if b0 <= periodo {
            dentro.push((a0, b0));
        } else {
            dentro.push((a0, periodo));
            dentro.push((0.0, b0 - periodo));
        }
    }
    dentro.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut sal: Vec<(f64, f64)> = Vec::new();
    for (a, b) in dentro {
        match sal.last_mut() {
            Some(u) if a <= u.1 => u.1 = u.1.max(b),
            _ if b > a => sal.push((a, b)),
            _ => {}
        }
    }
    (sal, periodo)
}

/// Aplica el patrón de guiones a una polilínea (en espacio de usuario).
pub fn guionar(pl: &Polilinea, guiones: &[f64], fase: f64, sal: &mut Vec<Polilinea>) {
    let total: f64 = guiones.iter().sum();
    if total <= 0.0 || guiones.iter().any(|g| *g < 0.0) {
        sal.push(Polilinea { p: pl.p.clone(), cerrada: pl.cerrada });
        return;
    }
    // Estado inicial según la fase.
    let mut idx = 0usize;
    let mut fase = fase.rem_euclid(total);
    while fase >= guiones[idx] && guiones[idx] > 0.0 {
        fase -= guiones[idx];
        idx = (idx + 1) % guiones.len();
    }
    if guiones[idx] == 0.0 && fase > 0.0 {
        fase = 0.0;
    }
    let mut resto = guiones[idx] - fase;
    let mut on = idx % 2 == 0;
    let mut pts: Vec<(f64, f64)> = pl.p.clone();
    if pl.cerrada && pts.first() != pts.last() && !pts.is_empty() {
        pts.push(pts[0]);
    }
    let mut actual: Vec<(f64, f64)> = Vec::new();
    if on && !pts.is_empty() {
        actual.push(pts[0]);
    }
    let mut cuenta = 0usize;
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l = (dx * dx + dy * dy).sqrt();
        let mut t = 0.0;
        while l - t > resto {
            t += resto;
            let q = (a.0 + dx * t / l, a.1 + dy * t / l);
            if on {
                actual.push(q);
                sal.push(Polilinea { p: std::mem::take(&mut actual), cerrada: false });
            } else {
                actual.clear();
                actual.push(q);
            }
            on = !on;
            idx = (idx + 1) % guiones.len();
            resto = guiones[idx];
            cuenta += 1;
            if cuenta > 10_000_000 {
                return;
            }
        }
        resto -= l - t;
        if on {
            actual.push(b);
        }
    }
    if on && actual.len() > 1 {
        sal.push(Polilinea { p: actual, cerrada: false });
    }
}
