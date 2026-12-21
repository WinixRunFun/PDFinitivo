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
        // Con los vértices sobre la curva, la poligonal queda siempre por dentro del arco y
        // le quita área. Cada cuerda se separa de la curva |B''|·Δt²/8 en su centro, dos
        // tercios de eso de media: los vértices interiores se desplazan esa media hacia
        // fuera (repartida entre los n−1 que hay) y el área de la poligonal es la del arco.
        let k = if n >= 2 { inv * inv / 12.0 * n as f64 / (n - 1) as f64 } else { 0.0 };
        let (ax, ay) = (6.0 * (x0 - 2.0 * x1 + x2), 6.0 * (y0 - 2.0 * y1 + y2));
        let (bx, by) = (6.0 * (x1 - 2.0 * x2 + x3), 6.0 * (y1 - 2.0 * y2 + y3));
        for i in 1..=n {
            let t = i as f64 * inv;
            let mt = 1.0 - t;
            let a = mt * mt * mt;
            let b = 3.0 * mt * mt * t;
            let c = 3.0 * mt * t * t;
            let d = t * t * t;
            let mut qx = a * x0 + b * x1 + c * x2 + d * x3;
            let mut qy = a * y0 + b * y1 + c * y2 + d * y3;
            if i < n {
                qx -= k * (mt * ax + t * bx);
                qy -= k * (mt * ay + t * by);
            }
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

/// Segmento en coordenadas locales de una región de `w` × `h`: lo recorta en y, pega a los
/// bordes lo que sale en x y entrega cada trozo (x0, y0, x1, y1, sentido, dx/dy) a `dentro`.
#[inline(always)]
fn recortar_local(w: f32, h: f32, mut x0: f32, mut y0: f32, mut x1: f32, mut y1: f32, mut dentro: impl FnMut(f32, f32, f32, f32, f32, f32)) {
    if y0 == y1 {
        return;
    }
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
        dentro(x0, y0, x1, y1, dir, dxdy);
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
        dentro(xa, ya, xb, yb, dir, dd);
    }
}

/// Cobertura dispersa: las mismas áreas que el [`Acumulador`], pero solo en las celdas que
/// pisa algún borde. Entre dos celdas tocadas la cobertura es constante, así que una forma
/// se recorre en proporción a su perímetro y no a su área.
#[derive(Default)]
pub struct Celdas {
    /// (columna, área firmada, celda anterior de la misma fila).
    v: Vec<(u32, f32, u32)>,
    /// Última celda de cada fila (u32::MAX si no tiene).
    cab: Vec<u32>,
    /// Por fila: área de los bordes que pasan enteros a la izquierda del tramo que interesa.
    izq: Vec<f32>,
    orden: Vec<(u32, f32)>,
    pub w: usize,
    pub h: usize,
    pub x0: i32,
    pub y0: i32,
}

impl Celdas {
    pub fn preparar(&mut self, x0: i32, y0: i32, w: usize, h: usize) {
        self.x0 = x0;
        self.y0 = y0;
        self.w = w;
        self.h = h;
        self.v.clear();
        self.cab.clear();
        self.cab.resize(h, u32::MAX);
        self.izq.clear();
        self.izq.resize(h, 0.0);
    }

    /// Área acumulada a la izquierda de las celdas de la fila `y`.
    pub fn izquierda(&self, y: usize) -> f32 {
        self.izq[y]
    }

    /// ¿Algún borde pisa el tramo que interesa de la fila `y`?
    pub fn tocada(&self, y: usize) -> bool {
        self.cab[y] != u32::MAX
    }

    /// Celdas de la fila `y`, de izquierda a derecha (una columna puede repetirse).
    pub fn fila(&mut self, y: usize) -> &[(u32, f32)] {
        let o = &mut self.orden;
        o.clear();
        let mut i = self.cab[y];
        while i != u32::MAX {
            let c = self.v[i as usize];
            o.push((c.0, c.1));
            i = c.2;
        }
        // Salen al revés de como entraron, y cada borde entra de izquierda a derecha o al
        // revés: casi ordenadas. Pocas, por inserción.
        o.reverse();
        if o.len() <= 32 {
            for k in 1..o.len() {
                let c = o[k];
                let mut j = k;
                while j > 0 && o[j - 1].0 > c.0 {
                    o[j] = o[j - 1];
                    j -= 1;
                }
                o[j] = c;
            }
        } else {
            o.sort_unstable_by_key(|c| c.0);
        }
        o
    }

    /// Añade los segmentos de `f` que tocan la región (solo los indicados, si los hay).
    /// `tramos` da, por fila, las columnas [a, b) que interesan: un borde que pasa entero a
    /// su izquierda solo suma en [`Celdas::izquierda`], y uno que pasa a su derecha no cuenta.
    pub fn forma_parcial(&mut self, f: &Forma, sub: Option<&[u32]>, tramos: &[[f32; 2]]) {
        let (fx, fy) = (self.x0 as f32, self.y0 as f32);
        let (w, h) = (self.w as f32, self.h as f32);
        let mut uno = |s: &[f32; 4]| {
            let (ymin, ymax) = if s[1] < s[3] { (s[1], s[3]) } else { (s[3], s[1]) };
            if ymax <= fy || ymin >= fy + h {
                return;
            }
            let (x0, x1) = (s[0] - fx, s[2] - fx);
            if x0 >= w && x1 >= w {
                return;
            }
            let (v, cab, izq) = (&mut self.v, &mut self.cab, &mut self.izq);
            recortar_local(w, h, x0, s[1] - fy, x1, s[3] - fy, |a, b, c, d, e, g| Self::linea_dentro(v, cab, izq, tramos, w, a, b, c, d, e, g));
        };
        match sub {
            None => f.segs.iter().for_each(&mut uno),
            Some(idx) => idx.iter().for_each(|&i| uno(&f.segs[i as usize])),
        }
    }

    /// Como `Acumulador::linea_dentro`, con las áreas a la lista en vez de a la rejilla.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn linea_dentro(v: &mut Vec<(u32, f32, u32)>, cab: &mut [u32], izq: &mut [f32], tramos: &[[f32; 2]], wf: f32, x0: f32, y0: f32, x1: f32, y1: f32, dir: f32, dxdy: f32) {
        let mut x = x0.clamp(0.0, wf);
        let ystart = y0 as usize;
        let yend = (y1.ceil() as usize).min(cab.len());
        let (fx0, fy0, fd) = (x0 as f64, y0 as f64, dxdy as f64);
        for y in ystart..yend {
            let mut ult = cab[y];
            let mut poner = |col: u32, a: f32| {
                v.push((col, a, ult));
                ult = v.len() as u32 - 1;
            };
            let ybaja = ((y + 1) as f32).min(y1);
            let dy = ybaja - (y as f32).max(y0);
            if dy <= 0.0 {
                continue;
            }
            let xnext = if ybaja >= y1 { x1 } else { (fx0 + (ybaja as f64 - fy0) * fd) as f32 }.clamp(0.0, wf);
            let d = dy * dir;
            let (xa, xb) = if x < xnext { (x, xnext) } else { (xnext, x) };
            // Las celdas que toca llegan hasta la columna ceil(xb).
            let t = tramos[y];
            if xb <= t[0] - 1.0 {
                izq[y] += d;
                x = xnext;
                continue;
            }
            if xa >= t[1] {
                x = xnext;
                continue;
            }
            let xaf = xa.floor();
            let xai = xaf as u32;
            let xbc = xb.ceil();
            let xbi = xbc as u32;
            if xbi <= xai + 1 {
                let xmf = 0.5 * (x + xnext) - xaf;
                poner(xai, d - d * xmf);
                poner(xai + 1, d * xmf);
            } else {
                let s = 1.0 / (xb - xa);
                let xaf_ = xa - xaf;
                let a0 = 0.5 * s * (1.0 - xaf_) * (1.0 - xaf_);
                let xbf = xb - xbc + 1.0;
                let am = 0.5 * s * xbf * xbf;
                poner(xai, d * a0);
                if xbi == xai + 2 {
                    poner(xai + 1, d * (1.0 - a0 - am));
                } else {
                    let a1 = s * (1.5 - xaf_);
                    poner(xai + 1, d * (a1 - a0));
                    let ds = d * s;
                    for c in xai + 2..xbi - 1 {
                        poner(c, ds);
                    }
                    let a2 = a1 + (xbi - xai - 3) as f32 * s;
                    poner(xbi - 1, d * (1.0 - a2 - am));
                }
                poner(xbi, d * am);
            }
            cab[y] = ult;
            x = xnext;
        }
    }
}

/// Cobertura [0, 1] a partir del área acumulada, con los enteros limpios: a un pelo de 0 o
/// de 1 es el interior o el exterior de la forma, no un borde.
#[inline]
pub fn cobertura_de(s: f64, regla: Regla) -> f32 {
    let mut c = s.abs();
    match regla {
        Regla::NoNula => c = c.min(1.0),
        Regla::ParImpar => {
            c %= 2.0;
            if c > 1.0 {
                c = 2.0 - c;
            }
        }
    }
    if c > 1.0 - 1e-5 {
        1.0
    } else if c < 1e-5 {
        0.0
    } else {
        c as f32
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

impl Regla {
    /// Cobertura [0, 1] de un píxel a partir del área con signo que acumula.
    #[inline]
    pub fn cobertura(self, s: f64) -> f32 {
        match self {
            Regla::NoNula => s.abs().min(1.0) as f32,
            Regla::ParImpar => {
                let mut c = s.abs() % 2.0;
                if c > 1.0 {
                    c = 2.0 - c;
                }
                c as f32
            }
        }
    }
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

    /// De las sumas de área acumuladas: cuántos píxeles tienen algo, cuántos valen 1 justo
    /// (el interior de una forma sin solapes) y cuántos pasan de 1 (piezas que se pisan).
    pub fn recuento(&self) -> (u64, u64, u64) {
        let stride = self.w + 2;
        let (mut cubiertos, mut unidad, mut encima) = (0, 0, 0);
        for y in 0..self.h {
            let (mut s, mut r) = (0.0f64, 0.0f64);
            for x in 0..self.w {
                r += self.b[y * stride + x];
                s += self.a[y * stride + x] as f64 + r;
                let c = s.abs();
                if c < 0.01 {
                    continue;
                }
                cubiertos += 1;
                if (c - 1.0).abs() < 1e-3 {
                    unidad += 1;
                } else if c > 1.01 {
                    encima += 1;
                }
            }
        }
        (cubiertos, unidad, encima)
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
    pub fn linea_local(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        recortar_local(self.w as f32, self.h as f32, x0, y0, x1, y1, |a, b, c, d, e, f| self.linea_dentro(a, b, c, d, e, f));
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
        for y in 0..h {
            let o = &mut out[y * w..(y + 1) * w];
            self.tramos(regla, y, |x, n, c| {
                if n == 1 {
                    o[x] = c;
                } else if c != 0.0 {
                    o[x..x + n].fill(c);
                }
            });
        }
    }

    /// Recorre la cobertura de la fila `y` por tramos: `f(x, n, c)` dice que los `n` píxeles
    /// desde `x` valen `c`. Entre borde y borde la cobertura no cambia, y esos tramos se
    /// dan enteros sin sumar píxel a píxel.
    #[inline]
    pub fn tramos(&self, regla: Regla, y: usize, mut f: impl FnMut(usize, usize, f32)) {
        const PASO: usize = 16;
        let w = self.w;
        let stride = w + 2;
        let fila = &self.a[y * stride..y * stride + w];
        let filb = &self.b[y * stride..y * stride + w];
        let valor = |s: f64| regla.cobertura(s);
        let nulo = |x: usize| -> bool {
            let a = fila[x..x + PASO].iter().fold(0u32, |m, v| m | v.to_bits());
            let b = filb[x..x + PASO].iter().fold(0u64, |m, v| m | v.to_bits());
            a == 0 && b == 0
        };
        // Integración en f64 (véase `b`).
        let (mut s, mut r) = (0.0f64, 0.0f64);
        let mut x = 0;
        while x < w {
            // La pendiente que queda tras cerrarse los bordes tumbados es solo redondeo.
            if r.abs() < 1e-11 && x + PASO <= w && nulo(x) {
                r = 0.0;
                let ini = x;
                x += PASO;
                while x + PASO <= w && nulo(x) {
                    x += PASO;
                }
                f(ini, x - ini, valor(s));
                continue;
            }
            let fin = (x + PASO).min(w);
            while x < fin {
                r += filb[x];
                s += fila[x] as f64 + r;
                f(x, 1, valor(s));
                x += 1;
            }
        }
    }
}

/// Sublíneas por fila de píxeles del barrido por vueltas.
pub const SUBLINEAS: usize = 4;

/// Cobertura por número de vueltas, para formas con muchas piezas finas que se pisan: ahí la
/// suma de áreas con signo no distingue un píxel cubierto dos veces de dos medios píxeles.
/// Cada fila se corta por `SUBLINEAS` rectas horizontales; en cada una se ordenan los cruces
/// con los bordes y se mide, exacto en x, lo que queda con vueltas distintas de cero (o
/// impares). Lo de la izquierda de la región cuenta para las vueltas con que se entra.
#[derive(Default)]
pub struct Barrido {
    cuenta: Vec<u32>,
    cruces: Vec<(f32, i32)>,
    orden: Vec<(f32, i32)>,
}

impl Barrido {
    /// Cobertura de `forma` (sus segmentos `idx`, o todos) en la región [x0, x0+w) × [y0, y0+h).
    pub fn cobertura(&mut self, forma: &Forma, idx: Option<&[u32]>, par_impar: bool, x0: i32, y0: i32, w: usize, h: usize, out: &mut Vec<f32>) {
        out.clear();
        out.resize(w * h, 0.0);
        if w == 0 || h == 0 {
            return;
        }
        let (fx, fy, wf) = (x0 as f32, y0 as f32, w as f32);
        // Segmentos que tocan la región en y, ya en coordenadas locales.
        let mut locales: Vec<[f32; 4]> = Vec::new();
        let mut poner = |s: &[f32; 4]| {
            let (a, b) = if s[1] < s[3] { (s[1], s[3]) } else { (s[3], s[1]) };
            if b > fy && a < fy + h as f32 && a < b {
                locales.push([s[0] - fx, s[1] - fy, s[2] - fx, s[3] - fy]);
            }
        };
        match idx {
            Some(v) => v.iter().for_each(|&i| poner(&forma.segs[i as usize])),
            None => forma.segs.iter().for_each(&mut poner),
        }
        let dentro = |v: i32| if par_impar { v & 1 != 0 } else { v != 0 };
        let peso = 1.0 / SUBLINEAS as f32;
        for fila in 0..h {
            let o = &mut out[fila * w..(fila + 1) * w];
            for k in 0..SUBLINEAS {
                let y = fila as f32 + (k as f32 + 0.5) * peso;
                self.cruces.clear();
                self.cuenta.clear();
                self.cuenta.resize(w + 1, 0);
                let mut entrada = 0i32;
                for s in &locales {
                    let (a, b, dir) = if s[1] < s[3] { (s[1], s[3], 1) } else { (s[3], s[1], -1) };
                    if !(y >= a && y < b) {
                        continue;
                    }
                    let x = s[0] + (y - s[1]) * (s[2] - s[0]) / (s[3] - s[1]);
                    if !(x > 0.0) {
                        entrada += dir;
                    } else if x < wf {
                        self.cuenta[x as usize] += 1;
                        self.cruces.push((x, dir));
                    }
                }
                if self.cruces.is_empty() {
                    if dentro(entrada) {
                        o.iter_mut().for_each(|v| *v += peso);
                    }
                    continue;
                }
                // Reparto por columnas (orden por conteo) y, dentro de cada una, por x.
                let mut ini = 0u32;
                for c in self.cuenta.iter_mut() {
                    let n = *c;
                    *c = ini;
                    ini += n;
                }
                self.orden.clear();
                self.orden.resize(self.cruces.len(), (0.0, 0));
                for &(x, d) in &self.cruces {
                    let c = &mut self.cuenta[x as usize];
                    self.orden[*c as usize] = (x, d);
                    *c += 1;
                }
                let mut vueltas = entrada;
                let mut desde = 0usize;
                for (col, v) in o.iter_mut().enumerate() {
                    let hasta = self.cuenta[col] as usize;
                    if hasta == desde {
                        if dentro(vueltas) {
                            *v += peso;
                        }
                        continue;
                    }
                    let tramo = &mut self.orden[desde..hasta];
                    if tramo.len() > 1 {
                        tramo.sort_unstable_by(|p, q| p.0.total_cmp(&q.0));
                    }
                    let (mut x, mut largo) = (col as f32, 0.0f32);
                    for &(xc, d) in tramo.iter() {
                        if dentro(vueltas) {
                            largo += xc - x;
                        }
                        x = xc;
                        vueltas += d;
                    }
                    if dentro(vueltas) {
                        largo += (col + 1) as f32 - x;
                    }
                    *v += largo * peso;
                    desde = hasta;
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
        ac.cobertura(Regla::NoNula, &mut entera);
        let (mut peor_fila, mut y) = (0.0f32, 0);
        while y < n {
            let h = 31.min(n - y);
            ac.preparar(0, y as i32, n, h);
            ac.forma(&f);
            ac.cobertura(Regla::NoNula, &mut franja);
            for j in 0..h {
                let e = &entera[(y + j) * n..(y + j + 1) * n];
                let d: f32 = e.iter().zip(&franja[j * n..]).map(|(a, b)| (a - b).abs()).sum::<f32>() / n as f32;
                peor_fila = peor_fila.max(d);
            }
            y += h;
        }
        assert!(peor_fila < 1e-3, "{peor_fila}");
    }
    #[test]
    fn el_barrido_cuenta_vueltas_y_no_suma_areas() {
        // Un cuadrado de medio píxel de lado: su cobertura es 0,25 lo pinte una vez, dos o
        // diez; en sentido contrario la segunda vez, la regla no nula lo deja en nada y la
        // par-impar también.
        let cuadrado = |ap: &mut Aplanador, al_reves: bool| {
            let p = [(2.25, 2.25), (2.75, 2.25), (2.75, 2.75), (2.25, 2.75)];
            ap.mover(p[0].0, p[0].1);
            for k in 1..4 {
                let q = if al_reves { p[4 - k] } else { p[k] };
                ap.linea(q.0, q.1);
            }
            ap.cerrar();
        };
        let (mut b, mut c) = (Barrido::default(), Vec::new());
        for (veces, vuelta, par, esperado) in [(1, false, false, 0.25), (10, false, false, 0.25), (2, true, false, 0.0), (2, false, true, 0.0), (3, false, true, 0.25)] {
            let mut ap = Aplanador::new([0.0, 0.0, 8.0, 8.0]);
            for k in 0..veces {
                cuadrado(&mut ap, vuelta && k % 2 == 1);
            }
            b.cobertura(&ap.terminar(), None, par, 0, 0, 8, 8, &mut c);
            assert!((c[2 * 8 + 2] - esperado).abs() < 1e-5, "{veces} {vuelta} {par}: {}", c[2 * 8 + 2]);
            assert!(c.iter().sum::<f32>() - esperado < 1e-5);
        }
        // Lo que queda a la izquierda de la región cuenta para las vueltas con que se entra.
        let mut ap = Aplanador::new([0.0, 0.0, 8.0, 8.0]);
        ap.mover(1.0, 1.0);
        ap.linea(7.0, 1.0);
        ap.linea(7.0, 3.0);
        ap.linea(1.0, 3.0);
        ap.cerrar();
        b.cobertura(&ap.terminar(), None, false, 4, 0, 4, 4, &mut c);
        assert_eq!(&c[4..8], &[1.0, 1.0, 1.0, 0.0]);
    }
}
