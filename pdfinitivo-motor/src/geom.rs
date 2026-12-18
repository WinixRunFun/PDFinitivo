//! Geometría: matrices afines en f64 (la precisión importa: hay páginas de 381 km y zooms de 10^20).

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matriz {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Matriz {
    pub const ID: Matriz = Matriz { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    pub fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Matriz {
        Matriz { a, b, c, d, e, f }
    }
    pub fn de(v: &[f64]) -> Matriz {
        if v.len() < 6 {
            return Matriz::ID;
        }
        Matriz::new(v[0], v[1], v[2], v[3], v[4], v[5])
    }
    pub fn escala(sx: f64, sy: f64) -> Matriz {
        Matriz::new(sx, 0.0, 0.0, sy, 0.0, 0.0)
    }
    pub fn traslacion(x: f64, y: f64) -> Matriz {
        Matriz::new(1.0, 0.0, 0.0, 1.0, x, y)
    }
    /// `self` seguida de `o` (primero self, luego o): como `cm` en PDF, CTM' = M × CTM.
    #[inline]
    pub fn por(&self, o: &Matriz) -> Matriz {
        Matriz {
            a: self.a * o.a + self.b * o.c,
            b: self.a * o.b + self.b * o.d,
            c: self.c * o.a + self.d * o.c,
            d: self.c * o.b + self.d * o.d,
            e: self.e * o.a + self.f * o.c + o.e,
            f: self.e * o.b + self.f * o.d + o.f,
        }
    }
    #[inline]
    pub fn aplicar(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }
    #[inline]
    pub fn aplicar_vec(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y, self.b * x + self.d * y)
    }
    pub fn det(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }
    pub fn inversa(&self) -> Option<Matriz> {
        let det = self.det();
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        let id = 1.0 / det;
        Some(Matriz {
            a: self.d * id,
            b: -self.b * id,
            c: -self.c * id,
            d: self.a * id,
            e: (self.c * self.f - self.d * self.e) * id,
            f: (self.b * self.e - self.a * self.f) * id,
        })
    }
    /// Factor de escala medio (raíz del determinante, en valor absoluto).
    pub fn escala_media(&self) -> f64 {
        self.det().abs().sqrt()
    }
    /// Mayor estiramiento (valor singular máximo).
    pub fn escala_max(&self) -> f64 {
        let (s1, _) = self.valores_singulares();
        s1
    }
    pub fn valores_singulares(&self) -> (f64, f64) {
        let (a, b, c, d) = (self.a, self.b, self.c, self.d);
        let s = a * a + b * b + c * c + d * d;
        let det = (a * d - b * c).abs();
        let disc = ((s * s - 4.0 * det * det).max(0.0)).sqrt();
        let s1 = ((s + disc) / 2.0).sqrt();
        let s2 = ((s - disc) / 2.0).max(0.0).sqrt();
        (s1, s2)
    }
    /// Caja que contiene la imagen del rectángulo.
    pub fn caja(&self, r: [f64; 4]) -> [f64; 4] {
        let p = [self.aplicar(r[0], r[1]), self.aplicar(r[2], r[1]), self.aplicar(r[0], r[3]), self.aplicar(r[2], r[3])];
        let mut c = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for (x, y) in p {
            c[0] = c[0].min(x);
            c[1] = c[1].min(y);
            c[2] = c[2].max(x);
            c[3] = c[3].max(y);
        }
        c
    }
    pub fn es_finita(&self) -> bool {
        [self.a, self.b, self.c, self.d, self.e, self.f].iter().all(|v| v.is_finite())
    }
}

pub fn interseccion(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

pub fn caja_vacia(c: &[f64; 4]) -> bool {
    !(c[2] > c[0] && c[3] > c[1])
}
