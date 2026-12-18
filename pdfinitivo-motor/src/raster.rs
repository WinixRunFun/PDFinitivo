//! Rasterizador por área exacta.
//!
//! Cada segmento reparte en un búfer de acumulación el área firmada que deja a su derecha en cada
//! celda (técnica de font-rs / libart); la suma acumulada por fila da la cobertura exacta de cada
//! píxel para polígonos sin solapes, y el número de vueltas en el interior. Sin supermuestreo: la
//! cobertura sale del área, así que las líneas finísimas no desaparecen ni engordan.
//!
//! Los segmentos se guardan en coordenadas de dispositivo (f32), ya recortados en f64 contra el
//! lienzo: lo que queda a la izquierda se pega al borde (conserva la cobertura que arrastra), lo
//! que queda arriba, abajo o a la derecha se descarta.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Regla {
    NoNula,
    ParImpar,
    /// Solapamiento independiente de muchos subcaminos finos: 1 − e^(−Σcᵢ).
    Estadistica,
}

#[derive(Default, Clone)]
pub struct Forma {
    /// x0, y0, x1, y1 en píxeles de dispositivo.
    pub segs: Vec<[f32; 4]>,
    /// Caja de los segmentos (x0, y0, x1, y1). Vacía si no hay segmentos.
    pub caja: [f32; 4],
    /// Índice del primer segmento de cada subcamino (para modelos por subcamino).
    pub subcaminos: Vec<u32>,
}

impl Forma {
    /// Sin área posible: sin segmentos o con la caja degenerada (todo recortado a un borde).
    pub fn vacia(&self) -> bool {
        self.segs.is_empty() || !(self.caja[2] > self.caja[0] && self.caja[3] > self.caja[1])
    }
    pub fn recalcular_caja(&mut self) {
        let mut c = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for s in &self.segs {
            c[0] = c[0].min(s[0].min(s[2]));
            c[1] = c[1].min(s[1].min(s[3]));
            c[2] = c[2].max(s[0].max(s[2]));
            c[3] = c[3].max(s[1].max(s[3]));
        }
        self.caja = c;
    }
}

/// Construye una `Forma` a partir de un camino en coordenadas de dispositivo (f64), aplanando
/// curvas y recortando contra `lienzo` (x0, y0, x1, y1).
pub struct Aplanador {
    lienzo: [f64; 4],
    pub forma: Forma,
    ini: (f64, f64),
    cur: (f64, f64),
    abierto: bool,
    /// Tolerancia de aplanado en píxeles.
    pub tol: f64,
    caja: [f32; 4],
    /// Se descartó geometría a la derecha: la cobertura llega hasta el borde del lienzo.
    derecha: bool,
}

impl Aplanador {
    /// Una parte sin segmentos puede ampliar la caja derecha del conjunto.
    pub(crate) fn recorte_derecho(&self) -> bool { self.derecha }

    pub fn new(lienzo: [f64; 4]) -> Self {
        Aplanador {
            lienzo,
            forma: Forma::default(),
            ini: (0.0, 0.0),
            cur: (0.0, 0.0),
            abierto: false,
            tol: 0.15,
            caja: [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY],
            derecha: false,
        }
    }

    pub fn mover(&mut self, x: f64, y: f64) {
        if self.abierto {
            self.cerrar();
        }
        self.ini = (x, y);
        self.cur = (x, y);
        self.abierto = true;
        self.forma.subcaminos.push(self.forma.segs.len() as u32);
    }

    pub fn linea(&mut self, x: f64, y: f64) {
        if !self.abierto {
            self.mover(self.cur.0, self.cur.1);
        }
        let (x0, y0) = self.cur;
        self.cur = (x, y);
        self.segmento(x0, y0, x, y);
    }

    pub fn curva(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, x3: f64, y3: f64) {
        if !self.abierto {
            self.mover(self.cur.0, self.cur.1);
        }
        let (x0, y0) = self.cur;
        // Curva entera fuera (por arriba, abajo o derecha): basta su polígono de control.
        let l = self.lienzo;
        let maxy = y0.max(y1).max(y2).max(y3);
        let miny = y0.min(y1).min(y2).min(y3);
        let minx = x0.min(x1).min(x2).min(x3);
        let maxx = x0.max(x1).max(x2).max(x3);
        if maxy <= l[1] || miny >= l[3] || minx >= l[2] {
            if minx >= l[2] {
                self.derecha = true;
            }
            self.cur = (x3, y3);
            self.segmento(x0, y0, x3, y3);
            return;
        }
        let ddx = (x0 - 2.0 * x1 + x2).abs().max((x1 - 2.0 * x2 + x3).abs());
        let ddy = (y0 - 2.0 * y1 + y2).abs().max((y1 - 2.0 * y2 + y3).abs());
        let dd = (ddx * ddx + ddy * ddy).sqrt();
        let mut n = ((dd * 0.75 / self.tol).sqrt()).ceil();
        if !n.is_finite() || n < 1.0 {
            n = 1.0;
        }
        // Si la curva es diminuta no hace falta tanto detalle.
        let tam = (maxx - minx).max(maxy - miny);
        if tam < 0.5 {
            n = 1.0;
        }
        let n = n.min(500.0) as usize;
        let mut px = x0;
        let mut py = y0;
        let inv = 1.0 / n as f64;
        for i in 1..=n {
            let t = i as f64 * inv;
            let mt = 1.0 - t;
            let a = mt * mt * mt;
            let b = 3.0 * mt * mt * t;
            let c = 3.0 * mt * t * t;
            let d = t * t * t;
            let qx = a * x0 + b * x1 + c * x2 + d * x3;
            let qy = a * y0 + b * y1 + c * y2 + d * y3;
            self.segmento(px, py, qx, qy);
            px = qx;
            py = qy;
        }
        self.cur = (x3, y3);
    }

    pub fn cerrar(&mut self) {
        if self.abierto {
            let (x0, y0) = self.cur;
            if (x0, y0) != self.ini {
                self.segmento(x0, y0, self.ini.0, self.ini.1);
            }
            self.cur = self.ini;
        }
        self.abierto = false;
    }

    /// Concatena subcaminos sin perder la señal de recorte a la derecha.
    pub(crate) fn unir(mut partes: Vec<Self>, lienzo: [f64; 4]) -> Forma {
        for p in &mut partes { p.cerrar(); }
        let mut ap = Self::new(lienzo);
        ap.forma.segs.reserve_exact(partes.iter().map(|p| p.forma.segs.len()).sum());
        ap.forma.subcaminos.reserve_exact(partes.iter().map(|p| p.forma.subcaminos.len()).sum());
        for mut p in partes {
            let base = ap.forma.segs.len() as u32;
            ap.forma.subcaminos.extend(p.forma.subcaminos.into_iter().map(|i| base.wrapping_add(i)));
            ap.forma.segs.append(&mut p.forma.segs);
            ap.derecha |= p.derecha;
            for k in 0..2 {
                ap.caja[k] = ap.caja[k].min(p.caja[k]);
                ap.caja[k + 2] = ap.caja[k + 2].max(p.caja[k + 2]);
            }
        }
        ap.terminar()
    }

    pub fn terminar(mut self) -> Forma {
        self.cerrar();
        if self.derecha && !self.forma.segs.is_empty() {
            self.caja[2] = self.caja[2].max(self.lienzo[2] as f32);
        }
        self.forma.caja = self.caja;
        // Subcaminos sin segmentos: fuera.
        let n = self.forma.segs.len() as u32;
        self.forma.subcaminos.dedup();
        if self.forma.subcaminos.last() == Some(&n) {
            self.forma.subcaminos.pop();
        }
        self.forma
    }

    #[inline]
    fn emitir(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) {
        let s = [x0 as f32, y0 as f32, x1 as f32, y1 as f32];
        if s[1] == s[3] {
            return;
        }
        let c = &mut self.caja;
        c[0] = c[0].min(s[0].min(s[2]));
        c[1] = c[1].min(s[1].min(s[3]));
        c[2] = c[2].max(s[0].max(s[2]));
        c[3] = c[3].max(s[1].max(s[3]));
        self.forma.segs.push(s);
    }

    /// Recorta un segmento contra el lienzo y lo emite.
    #[inline]
    fn segmento(&mut self, mut x0: f64, mut y0: f64, mut x1: f64, mut y1: f64) {
        let l = self.lienzo;
        if y0 == y1 || !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return;
        }
        // Rápido: totalmente dentro.
        if x0 >= l[0] && x1 >= l[0] && x0 <= l[2] && x1 <= l[2] && y0 >= l[1] && y1 >= l[1] && y0 <= l[3] && y1 <= l[3] {
            self.emitir(x0, y0, x1, y1);
            return;
        }
        // Recorte vertical.
        if (y0 <= l[1] && y1 <= l[1]) || (y0 >= l[3] && y1 >= l[3]) {
            return;
        }
        if y0 > y1 {
            // Se recorta con y creciente y se devuelve la orientación al final.
            let (a, b, c, d) = self.recorte_y(x1, y1, x0, y0);
            x0 = c;
            y0 = d;
            x1 = a;
            y1 = b;
        } else {
            let r = self.recorte_y(x0, y0, x1, y1);
            x0 = r.0;
            y0 = r.1;
            x1 = r.2;
            y1 = r.3;
        }
        // Derecha: fuera.
        if x0 >= l[2] && x1 >= l[2] {
            self.derecha = true;
            return;
        }
        // Izquierda: se pega al borde.
        if x0 <= l[0] && x1 <= l[0] {
            self.emitir(l[0], y0, l[0], y1);
            return;
        }
        // Cruza el borde derecho: se queda la parte de dentro.
        if (x0 > l[2]) != (x1 > l[2]) {
            self.derecha = true;
            let t = (l[2] - x0) / (x1 - x0);
            let ym = y0 + t * (y1 - y0);
            if x0 > l[2] {
                x0 = l[2];
                y0 = ym;
            } else {
                x1 = l[2];
                y1 = ym;
            }
        }
        // Cruza el borde izquierdo: la parte de fuera, pegada al borde.
        if (x0 < l[0]) != (x1 < l[0]) {
            let t = (l[0] - x0) / (x1 - x0);
            let ym = y0 + t * (y1 - y0);
            if x0 < l[0] {
                self.emitir(l[0], y0, l[0], ym);
                x0 = l[0];
                y0 = ym;
            } else {
                self.emitir(l[0], ym, l[0], y1);
                x1 = l[0];
                y1 = ym;
            }
        }
        self.emitir(x0, y0, x1, y1);
    }

    #[inline]
    fn recorte_y(&self, mut x0: f64, mut y0: f64, mut x1: f64, mut y1: f64) -> (f64, f64, f64, f64) {
        let l = self.lienzo;
        if y0 < l[1] {
            let t = (l[1] - y0) / (y1 - y0);
            x0 += t * (x1 - x0);
            y0 = l[1];
        }
        if y1 > l[3] {
            let t = (l[3] - y0) / (y1 - y0);
            x1 = x0 + t * (x1 - x0);
            y1 = l[3];
        }
        (x0, y0, x1, y1)
    }
}

/// Búfer de acumulación reutilizable.
#[derive(Default)]
pub struct Acumulador {
    pub a: Vec<f32>,
    /// Segunda diferencia: incrementos constantes sobre tramos de celdas (bordes tumbados).
    /// En f64: se integra dos veces, y en f32 el residuo de redondeo de una fila (Σb ≠ 0)
    /// se convertía en una pendiente que arrastraba toda la fila hacia la derecha.
    pub b: Vec<f64>,
    pub w: usize,
    pub h: usize,
    /// Origen de la región en el dispositivo.
    pub x0: i32,
    pub y0: i32,
}

impl Acumulador {
    /// Prepara una región [x0, x0+w) × [y0, y0+h) a cero.
    pub fn preparar(&mut self, x0: i32, y0: i32, w: usize, h: usize) {
        self.x0 = x0;
        self.y0 = y0;
        self.w = w;
        self.h = h;
        let n = (w + 2) * h;
        self.a.clear();
        self.a.resize(n, 0.0);
        self.b.clear();
        self.b.resize(n, 0.0);
    }

    /// Añade todos los segmentos de `forma` que tocan la región.
    pub fn forma(&mut self, f: &Forma) {
        let (fx, fy) = (self.x0 as f32, self.y0 as f32);
        let (w, h) = (self.w as f32, self.h as f32);
        for s in &f.segs {
            let (ymin, ymax) = if s[1] < s[3] { (s[1], s[3]) } else { (s[3], s[1]) };
            if ymax <= fy || ymin >= fy + h {
                continue;
            }
            let (x0, x1) = (s[0] - fx, s[2] - fx);
            if x0 >= w && x1 >= w {
                continue;
            }
            self.linea_local(x0, s[1] - fy, x1, s[3] - fy);
        }
    }

    /// Como `forma`, pero solo con los segmentos indicados (si los hay).
    pub fn forma_parcial(&mut self, f: &Forma, sub: Option<&[u32]>) {
        let idx = match sub {
            None => return self.forma(f),
            Some(i) => i,
        };
        let (fx, fy) = (self.x0 as f32, self.y0 as f32);
        let w = self.w as f32;
        for &i in idx {
            let s = f.segs[i as usize];
            let (x0, x1) = (s[0] - fx, s[2] - fx);
            if x0 >= w && x1 >= w {
                continue;
            }
            self.linea_local(x0, s[1] - fy, x1, s[3] - fy);
        }
    }

    /// Segmento en coordenadas locales de la región; recorta en y, pega a la izquierda en x.
    #[inline]
    pub fn linea_local(&mut self, mut x0: f32, mut y0: f32, mut x1: f32, mut y1: f32) {
        if y0 == y1 {
            return;
        }
        let w = self.w as f32;
        let h = self.h as f32;
        let dir;
        if y0 < y1 {
            dir = 1.0f32;
        } else {
            dir = -1.0;
            std::mem::swap(&mut x0, &mut x1);
            std::mem::swap(&mut y0, &mut y1);
        }
        if y1 <= 0.0 || y0 >= h {
            return;
        }
        let dxdy = (x1 - x0) / (y1 - y0);
        if y0 < 0.0 {
            x0 -= y0 * dxdy;
            y0 = 0.0;
        }
        if y1 > h {
            x1 = x0 + (h - y0) * dxdy;
            y1 = h;
        }
        // En x: la parte a la izquierda de 0 se pega a 0; la de la derecha de w se pega a w
        // (no aporta a ninguna celda visible pero mantiene la suma de la fila en cero).
        let xmin = x0.min(x1);
        let xmax = x0.max(x1);
        if xmin >= 0.0 && xmax <= w {
            self.linea_dentro(x0, y0, x1, y1, dir, dxdy);
            return;
        }
        // Partir por x = 0 y x = w.
        let mut cortes = [y0, y0, y0, y1];
        let mut n = 1;
        if dxdy != 0.0 {
            for xb in [0.0f32, w] {
                let t = (xb - x0) / dxdy + y0;
                if t > y0 && t < y1 {
                    cortes[n] = t;
                    n += 1;
                }
            }
        }
        cortes[n] = y1;
        let c = &mut cortes[..n + 1];
        c.sort_by(|a, b| a.partial_cmp(b).unwrap());
        for k in 0..n {
            let (ya, yb) = (c[k], c[k + 1]);
            if yb <= ya {
                continue;
            }
            let xa = (x0 + (ya - y0) * dxdy).clamp(0.0, w);
            let xb = (x0 + (yb - y0) * dxdy).clamp(0.0, w);
            let dd = if yb > ya { (xb - xa) / (yb - ya) } else { 0.0 };
            self.linea_dentro(xa, ya, xb, yb, dir, dd);
        }
    }

    /// Núcleo: y0 < y1, x en [0, w], y en [0, h].
    #[inline]
    fn linea_dentro(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, dir: f32, dxdy: f32) {
        let stride = self.w + 2;
        let wf = self.w as f32;
        let a = &mut self.a;
        let bb = &mut self.b;
        let mut x = x0.clamp(0.0, wf);
        let ystart = y0 as usize;
        let yend = (y1.ceil() as usize).min(self.h);
        // La x de cada fila se calcula desde el origen del segmento, en f64, y no sumando
        // `dxdy·dy` fila a fila: esa suma en f32 derivaba a lo largo de segmentos largos, y en
        // agujas de 0,004 px de ancho (ovillo) el error era comparable al ancho.
        let (fx0, fy0, fd) = (x0 as f64, y0 as f64, dxdy as f64);
        for y in ystart..yend {
            let ls = y * stride;
            let ybaja = ((y + 1) as f32).min(y1);
            let dy = ybaja - (y as f32).max(y0);
            if dy <= 0.0 {
                continue;
            }
            let xnext = if ybaja >= y1 { x1 } else { (fx0 + (ybaja as f64 - fy0) * fd) as f32 }.clamp(0.0, wf);
            let d = dy * dir;
            let (xa, xb) = if x < xnext { (x, xnext) } else { (xnext, x) };
            let xaf = xa.floor();
            let xai = xaf as usize;
            let xbc = xb.ceil();
            let xbi = xbc as usize;
            if xbi <= xai + 1 {
                let xmf = 0.5 * (x + xnext) - xaf;
                unsafe {
                    *a.get_unchecked_mut(ls + xai) += d - d * xmf;
                    *a.get_unchecked_mut(ls + xai + 1) += d * xmf;
                }
            } else {
                let s = 1.0 / (xb - xa);
                let xaf_ = xa - xaf;
                let a0 = 0.5 * s * (1.0 - xaf_) * (1.0 - xaf_);
                let xbf = xb - xbc + 1.0;
                let am = 0.5 * s * xbf * xbf;
                unsafe {
                    *a.get_unchecked_mut(ls + xai) += d * a0;
                    if xbi == xai + 2 {
                        *a.get_unchecked_mut(ls + xai + 1) += d * (1.0 - a0 - am);
                    } else {
                        let a1 = s * (1.5 - xaf_);
                        *a.get_unchecked_mut(ls + xai + 1) += d * (a1 - a0);
                        let ds = d * s;
                        // Celdas xai+2 .. xbi-1: +ds cada una (se integra en `cobertura`).
                        if xbi > xai + 3 {
                            *bb.get_unchecked_mut(ls + xai + 2) += ds as f64;
                            *bb.get_unchecked_mut(ls + xbi - 1) -= ds as f64;
                        }
                        let a2 = a1 + (xbi - xai - 3) as f32 * s;
                        *a.get_unchecked_mut(ls + xbi - 1) += d * (1.0 - a2 - am);
                    }
                    *a.get_unchecked_mut(ls + xbi) += d * am;
                }
            }
            x = xnext;
        }
    }

    /// Convierte la acumulación en cobertura [0, 1] en `out` (w × h, filas seguidas).
    pub fn cobertura(&self, regla: Regla, out: &mut Vec<f32>) {
        let (w, h) = (self.w, self.h);
        out.clear();
        out.resize(w * h, 0.0);
        let stride = w + 2;
        for y in 0..h {
            let fila = &self.a[y * stride..y * stride + w];
            let filb = &self.b[y * stride..y * stride + w];
            let o = &mut out[y * w..(y + 1) * w];
            // Integración en f64 (véase `b`).
            let mut s = 0.0f64;
            let mut r = 0.0f64;
            match regla {
                Regla::NoNula => {
                    for x in 0..w {
                        r += filb[x];
                        s += fila[x] as f64 + r;
                        o[x] = s.abs().min(1.0) as f32;
                    }
                }
                Regla::Estadistica => {
                    for x in 0..w {
                        r += filb[x];
                        s += fila[x] as f64 + r;
                        o[x] = (1.0 - (-s.abs()).exp()) as f32;
                    }
                }
                Regla::ParImpar => {
                    for x in 0..w {
                        r += filb[x];
                        s += fila[x] as f64 + r;
                        let mut c = s.abs() % 2.0;
                        if c > 1.0 {
                            c = 2.0 - c;
                        }
                        o[x] = c as f32;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Forma {
        let mut a = Aplanador::new([0.0, 0.0, 10.0, 10.0]);
        a.mover(x0, y0);
        a.linea(x1, y0);
        a.linea(x1, y1);
        a.linea(x0, y1);
        a.cerrar();
        a.terminar()
    }

    #[test]
    fn area_exacta() {
        let f = rect(1.25, 2.5, 3.75, 4.0);
        let mut ac = Acumulador::default();
        ac.preparar(0, 0, 10, 10);
        ac.forma(&f);
        let mut c = Vec::new();
        ac.cobertura(Regla::NoNula, &mut c);
        let total: f32 = c.iter().sum();
        assert!((total - 2.5 * 1.5).abs() < 1e-4, "{total}");
        assert!((c[2 * 10 + 1] - 0.75 * 0.5).abs() < 1e-5);
        assert!((c[3 * 10 + 2] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn fuera_por_la_izquierda() {
        // Rectángulo que empieza a la izquierda del lienzo: lo de dentro debe estar cubierto.
        let f = rect(-50.0, 0.0, 5.0, 10.0);
        let mut ac = Acumulador::default();
        ac.preparar(0, 0, 10, 10);
        ac.forma(&f);
        let mut c = Vec::new();
        ac.cobertura(Regla::NoNula, &mut c);
        let total: f32 = c.iter().sum();
        assert!((total - 50.0).abs() < 1e-3, "{total}");
    }

    #[test]
    fn region_desplazada() {
        let f = rect(1.0, 1.0, 9.0, 9.0);
        let mut ac = Acumulador::default();
        ac.preparar(4, 4, 3, 3);
        ac.forma(&f);
        let mut c = Vec::new();
        ac.cobertura(Regla::NoNula, &mut c);
        assert!(c.iter().all(|&v| (v - 1.0).abs() < 1e-5), "{c:?}");
    }

    #[test]
    fn agujas_largas_no_dependen_de_la_franja() {
        // Miles de triángulos de 0,004 px de ancho que cruzan el lienzo, como los del ovillo.
        // La cobertura no puede depender de si la región es entera o va por franjas de 31 filas.
        let n = 1000usize;
        let mut ap = Aplanador::new([0.0, 0.0, n as f64, n as f64]);
        for k in 0..6000 {
            let t = k as f64 * std::f64::consts::TAU / 6000.0;
            let p = |t: f64| (500.0 + 480.0 * t.cos(), 500.0 + 480.0 * t.sin());
            let (a, b, c) = (p(t), p(7.0 * t), p(7.0 * t + 1e-5));
            ap.mover(a.0, a.1);
            ap.linea(b.0, b.1);
            ap.linea(c.0, c.1);
            ap.cerrar();
        }
        let f = ap.terminar();
        let mut ac = Acumulador::default();
        let (mut entera, mut franja) = (Vec::new(), Vec::new());
        ac.preparar(0, 0, n, n);
        ac.forma(&f);
        ac.cobertura(Regla::Estadistica, &mut entera);
        let (mut peor_fila, mut y) = (0.0f32, 0);
        while y < n {
            let h = 31.min(n - y);
            ac.preparar(0, y as i32, n, h);
            ac.forma(&f);
            ac.cobertura(Regla::Estadistica, &mut franja);
            for j in 0..h {
                let e = &entera[(y + j) * n..(y + j + 1) * n];
                let d: f32 = e.iter().zip(&franja[j * n..]).map(|(a, b)| (a - b).abs()).sum::<f32>() / n as f32;
                peor_fila = peor_fila.max(d);
            }
            y += h;
        }
        assert!(peor_fila < 1e-3, "{peor_fila}");
    }
}
