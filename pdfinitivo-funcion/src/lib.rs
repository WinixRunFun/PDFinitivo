//! pdfinitivo-funcion: funciones PDF (ISO 32000-1 §7.10) de los tipos 0, 2, 3 y 4.
//!
//! El crate no conoce el modelo de objetos PDF: el motor traduce el diccionario a
//! [`DefFuncion`] y lo compila una vez con [`Funcion::compilar`]. La [`Funcion`] resultante es
//! `Send + Sync` y barata de clonar (un `Arc`), para repartirla entre hilos.
//!
//! Las funciones tipo 4 no se interpretan: se compilan a un código de registros que evalúa
//! lotes de puntos (ver [`ps`]). Las repeticiones del programa se reconocen y se convierten
//! en bucles, con salida anticipada en punto fijo y salto de ciclos.

pub mod ps;

use std::fmt;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum DefFuncion {
    Muestreada {
        dominio: Vec<f64>,
        rango: Vec<f64>,
        tamano: Vec<u32>,
        bits_por_muestra: u32,
        orden: u32,
        encode: Option<Vec<f64>>,
        decode: Option<Vec<f64>>,
        datos: Vec<u8>,
    },
    Exponencial {
        dominio: Vec<f64>,
        c0: Option<Vec<f64>>,
        c1: Option<Vec<f64>>,
        n: f64,
        rango: Option<Vec<f64>>,
    },
    Cosida {
        dominio: Vec<f64>,
        funciones: Vec<DefFuncion>,
        limites: Vec<f64>,
        encode: Vec<f64>,
        rango: Option<Vec<f64>>,
    },
    PostScript {
        dominio: Vec<f64>,
        rango: Vec<f64>,
        codigo: Vec<u8>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// Diccionario incoherente (tamaños, claves obligatorias...).
    Definicion(String),
    /// Programa de tipo 4 mal formado.
    Sintaxis(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Definicion(m) => write!(f, "función PDF incorrecta: {m}"),
            Error::Sintaxis(m) => write!(f, "función tipo 4 incorrecta: {m}"),
        }
    }
}
impl std::error::Error for Error {}

/// Función compilada, lista para evaluar desde varios hilos.
#[derive(Clone)]
pub struct Funcion {
    interno: Arc<Interno>,
}

enum Interno {
    Muestreada(Muestreada),
    Exponencial(Exponencial),
    Cosida(Cosida),
    PostScript(ps::Tipo4),
}

/// Opciones internas (pruebas y mediciones).
#[doc(hidden)]
#[derive(Clone, Copy, Default)]
pub struct OpcionesCompilacion {
    /// Tipo 4 con el intérprete de pila en vez del compilador.
    pub interpretar: bool,
    /// Tipo 4 compilado pero sin saltos de ciclo (fuerza bruta de los bucles).
    pub sin_ciclos: bool,
}

use ps::maquina::recortar;

fn pares(v: &[f64], que: &str) -> Result<(), Error> {
    if v.is_empty() || v.len() % 2 != 0 {
        return Err(Error::Definicion(format!("{que}: hace falta un número par de valores")));
    }
    Ok(())
}

impl Funcion {
    pub fn compilar(def: &DefFuncion) -> Result<Funcion, Error> {
        Self::compilar_con(def, OpcionesCompilacion::default())
    }

    #[doc(hidden)]
    pub fn compilar_con(def: &DefFuncion, op: OpcionesCompilacion) -> Result<Funcion, Error> {
        Self::compilar_prof(def, op, 0)
    }

    fn compilar_prof(def: &DefFuncion, op: OpcionesCompilacion, prof: u32) -> Result<Funcion, Error> {
        if prof > 32 {
            return Err(Error::Definicion("funciones cosidas anidadas en exceso".into()));
        }
        let interno = match def {
            DefFuncion::Muestreada { dominio, rango, tamano, bits_por_muestra, orden: _, encode, decode, datos } => {
                Interno::Muestreada(Muestreada::nueva(dominio, rango, tamano, *bits_por_muestra, encode.as_deref(), decode.as_deref(), datos)?)
            }
            DefFuncion::Exponencial { dominio, c0, c1, n, rango } => {
                pares(dominio, "Domain")?;
                let c0 = c0.clone().unwrap_or_else(|| vec![0.0]);
                let c1 = c1.clone().unwrap_or_else(|| vec![1.0]);
                if c0.len() != c1.len() || c0.is_empty() {
                    return Err(Error::Definicion("tipo 2: C0 y C1 de distinto tamaño".into()));
                }
                if let Some(r) = rango {
                    pares(r, "Range")?;
                    if r.len() / 2 != c0.len() {
                        return Err(Error::Definicion("tipo 2: Range no coincide con C0".into()));
                    }
                }
                Interno::Exponencial(Exponencial { d0: dominio[0], d1: dominio[1], c0, c1, n: *n, rango: rango.clone() })
            }
            DefFuncion::Cosida { dominio, funciones, limites, encode, rango } => {
                pares(dominio, "Domain")?;
                let k = funciones.len();
                if k == 0 || limites.len() != k - 1 || encode.len() != 2 * k {
                    return Err(Error::Definicion("tipo 3: Functions, Bounds y Encode no cuadran".into()));
                }
                let fs: Vec<Funcion> = funciones.iter().map(|f| Self::compilar_prof(f, op, prof + 1)).collect::<Result<_, _>>()?;
                let nout = fs[0].salidas();
                if fs.iter().any(|f| f.entradas() != 1 || f.salidas() != nout) {
                    return Err(Error::Definicion("tipo 3: las subfunciones deben ser 1-entrada y de igual salida".into()));
                }
                if let Some(r) = rango {
                    pares(r, "Range")?;
                    if r.len() / 2 != nout {
                        return Err(Error::Definicion("tipo 3: Range no coincide".into()));
                    }
                }
                Interno::Cosida(Cosida { d0: dominio[0], d1: dominio[1], funciones: fs, limites: limites.clone(), encode: encode.clone(), rango: rango.clone(), nout })
            }
            DefFuncion::PostScript { dominio, rango, codigo } => {
                pares(dominio, "Domain")?;
                pares(rango, "Range")?;
                Interno::PostScript(ps::Tipo4::nuevo(dominio, rango, codigo, op.interpretar, op.sin_ciclos)?)
            }
        };
        Ok(Funcion { interno: Arc::new(interno) })
    }

    pub fn entradas(&self) -> usize {
        match &*self.interno {
            Interno::Muestreada(m) => m.m,
            Interno::Exponencial(_) | Interno::Cosida(_) => 1,
            Interno::PostScript(p) => p.dominio.len() / 2,
        }
    }

    pub fn salidas(&self) -> usize {
        match &*self.interno {
            Interno::Muestreada(m) => m.n,
            Interno::Exponencial(e) => e.c0.len(),
            Interno::Cosida(c) => c.nout,
            Interno::PostScript(p) => p.rango.len() / 2,
        }
    }

    /// Evalúa un punto. `x` tiene `entradas()` valores e `y`, `salidas()`.
    pub fn evaluar(&self, x: &[f64], y: &mut [f64]) {
        match &*self.interno {
            Interno::Muestreada(m) => m.evaluar(x, y),
            Interno::Exponencial(e) => e.evaluar(x[0], y),
            Interno::Cosida(c) => c.evaluar(x[0], y),
            Interno::PostScript(p) => p.evaluar_lote(x, y, 1),
        }
    }

    /// `n` puntos: entradas entrelazadas (`n*entradas()`), salidas entrelazadas
    /// (`n*salidas()`). Un solo hilo; quien llama reparte por franjas.
    pub fn evaluar_lote(&self, xs: &[f64], ys: &mut [f64], n: usize) {
        let (ni, no) = (self.entradas(), self.salidas());
        assert!(xs.len() >= n * ni && ys.len() >= n * no, "evaluar_lote: tamaños insuficientes");
        match &*self.interno {
            Interno::PostScript(p) => p.evaluar_lote(xs, ys, n),
            _ => {
                for p in 0..n {
                    self.evaluar(&xs[p * ni..(p + 1) * ni], &mut ys[p * no..(p + 1) * no]);
                }
            }
        }
    }

    /// Descripción del código compilado (diagnóstico).
    #[doc(hidden)]
    pub fn diagnostico(&self) -> String {
        match &*self.interno {
            Interno::PostScript(p) => match &p.motor {
                ps::Motor::Compilado(prog, e) => format!(
                    "compilado: {} bloques, bucles (periodo, reps) {:?}, planes (mientras, contadores, núcleo) {:?}, {} nodos, {} instrucciones{}",
                    e.bloques,
                    e.bucles,
                    e.planes,
                    e.nodos,
                    prog.instrs.len(),
                    match prog.instrs.iter().filter(|i| matches!(i, ps::maquina::Instr::ModKE { .. })).count() {
                        0 => String::new(),
                        n => format!(", {n} de resto estrechas"),
                    }
                ) + &prog.bucles.iter().map(|b| format!("\n  cuerpo: {:?}", b.cuerpos[0])).collect::<String>(),
                ps::Motor::Interpretado(_) => "interpretado".into(),
            },
            Interno::Muestreada(_) => "tipo 0".into(),
            Interno::Exponencial(_) => "tipo 2".into(),
            Interno::Cosida(_) => "tipo 3".into(),
        }
    }
}

// ------------------------------------------------------------------ tipo 0

struct Muestreada {
    m: usize,
    n: usize,
    dominio: Vec<f64>,
    rango: Vec<f64>,
    tamano: Vec<usize>,
    encode: Vec<f64>,
    pasos: Vec<usize>,
    /// Muestras ya decodificadas: `n` valores por muestra.
    tabla: Vec<f64>,
}

const MUESTRAS_MAX: usize = 1 << 26;

impl Muestreada {
    fn nueva(dominio: &[f64], rango: &[f64], tamano: &[u32], bps: u32, encode: Option<&[f64]>, decode: Option<&[f64]>, datos: &[u8]) -> Result<Muestreada, Error> {
        pares(dominio, "Domain")?;
        pares(rango, "Range")?;
        let m = dominio.len() / 2;
        let n = rango.len() / 2;
        if tamano.len() != m || tamano.iter().any(|&s| s == 0) {
            return Err(Error::Definicion("tipo 0: Size no cuadra con Domain".into()));
        }
        if !(1..=32).contains(&bps) {
            return Err(Error::Definicion("tipo 0: BitsPerSample fuera de 1..32".into()));
        }
        let tamano: Vec<usize> = tamano.iter().map(|&s| s as usize).collect();
        let mut total = 1usize;
        for &s in &tamano {
            total = total.checked_mul(s).filter(|&t| t.saturating_mul(n) <= MUESTRAS_MAX).ok_or_else(|| Error::Definicion("tipo 0: tabla demasiado grande".into()))?;
        }
        let encode = match encode {
            Some(e) if e.len() == 2 * m => e.to_vec(),
            Some(_) => return Err(Error::Definicion("tipo 0: Encode".into())),
            None => tamano.iter().flat_map(|&s| [0.0, (s - 1) as f64]).collect(),
        };
        let decode = match decode {
            Some(d) if d.len() == 2 * n => d.to_vec(),
            Some(_) => return Err(Error::Definicion("tipo 0: Decode".into())),
            None => rango.to_vec(),
        };
        let mut pasos = vec![1usize; m];
        for i in 1..m {
            pasos[i] = pasos[i - 1] * tamano[i - 1];
        }
        let maxv = ((1u64 << bps) - 1) as f64;
        let mut tabla = vec![0.0; total * n];
        let mut bit = 0usize;
        for (q, v) in tabla.iter_mut().enumerate() {
            let j = q % n;
            let s = leer_bits(datos, bit, bps);
            bit += bps as usize;
            *v = decode[2 * j] + s as f64 * (decode[2 * j + 1] - decode[2 * j]) / maxv;
        }
        Ok(Muestreada { m, n, dominio: dominio.to_vec(), rango: rango.to_vec(), tamano, encode, pasos, tabla })
    }

    fn evaluar(&self, x: &[f64], y: &mut [f64]) {
        let m = self.m;
        let mut base = 0usize;
        let mut dims: [(usize, f64); 32] = [(0, 0.0); 32];
        let mut nd = 0;
        for i in 0..m {
            let (d0, d1) = (self.dominio[2 * i], self.dominio[2 * i + 1]);
            let xi = recortar(x[i], d0, d1);
            let (e0, e1) = (self.encode[2 * i], self.encode[2 * i + 1]);
            let e = if d1 != d0 { e0 + (xi - d0) * (e1 - e0) / (d1 - d0) } else { e0 };
            let tope = (self.tamano[i] - 1) as f64;
            let e = recortar(e, 0.0, tope);
            let mut i0 = e.floor() as usize;
            if i0 as f64 >= tope && self.tamano[i] > 1 {
                i0 = self.tamano[i] - 2;
            }
            let fr = if self.tamano[i] > 1 { e - i0 as f64 } else { 0.0 };
            base += i0 * self.pasos[i];
            if fr > 0.0 && nd < 32 {
                dims[nd] = (self.pasos[i], fr);
                nd += 1;
            }
        }
        for v in y.iter_mut().take(self.n) {
            *v = 0.0;
        }
        for esq in 0..(1usize << nd) {
            let mut w = 1.0;
            let mut ix = base;
            for (b, &(paso, fr)) in dims[..nd].iter().enumerate() {
                if esq >> b & 1 == 1 {
                    w *= fr;
                    ix += paso;
                } else {
                    w *= 1.0 - fr;
                }
            }
            if w == 0.0 {
                continue;
            }
            let t = &self.tabla[ix * self.n..ix * self.n + self.n];
            for j in 0..self.n {
                y[j] += w * t[j];
            }
        }
        for j in 0..self.n {
            y[j] = recortar(y[j], self.rango[2 * j], self.rango[2 * j + 1]);
        }
    }
}

/// Lee `bps` bits (big-endian) a partir del bit `bit`; lo que falte se lee como 0.
fn leer_bits(d: &[u8], bit: usize, bps: u32) -> u64 {
    let mut v = 0u64;
    let mut quedan = bps as usize;
    let mut b = bit;
    while quedan > 0 {
        let byte = d.get(b / 8).copied().unwrap_or(0) as u64;
        let off = b % 8;
        let toma = (8 - off).min(quedan);
        let trozo = (byte >> (8 - off - toma)) & ((1u64 << toma) - 1);
        v = (v << toma) | trozo;
        quedan -= toma;
        b += toma;
    }
    v
}

// ------------------------------------------------------------------ tipo 2

struct Exponencial {
    d0: f64,
    d1: f64,
    c0: Vec<f64>,
    c1: Vec<f64>,
    n: f64,
    rango: Option<Vec<f64>>,
}

impl Exponencial {
    fn evaluar(&self, x: f64, y: &mut [f64]) {
        let x = recortar(x, self.d0, self.d1);
        let p = if self.n == 1.0 { x } else { x.powf(self.n) };
        for j in 0..self.c0.len() {
            let mut v = self.c0[j] + p * (self.c1[j] - self.c0[j]);
            if v.is_nan() {
                v = 0.0;
            }
            y[j] = match &self.rango {
                Some(r) => recortar(v, r[2 * j], r[2 * j + 1]),
                None => v,
            };
        }
    }
}

// ------------------------------------------------------------------ tipo 3

struct Cosida {
    d0: f64,
    d1: f64,
    funciones: Vec<Funcion>,
    limites: Vec<f64>,
    encode: Vec<f64>,
    rango: Option<Vec<f64>>,
    nout: usize,
}

impl Cosida {
    fn evaluar(&self, x: f64, y: &mut [f64]) {
        let x = recortar(x, self.d0, self.d1);
        let k = self.funciones.len();
        // Subdominio i: [B(i-1), B(i)), con el primero cerrado si Domain0 = Bounds0 y el
        // último cerrado por arriba.
        let mut i = self.limites.iter().position(|&b| x < b).unwrap_or(k - 1);
        if !self.limites.is_empty() && self.limites[0] == self.d0 && x == self.d0 {
            i = 0;
        }
        let lo = if i == 0 { self.d0 } else { self.limites[i - 1] };
        let hi = if i == k - 1 { self.d1 } else { self.limites[i] };
        let (e0, e1) = (self.encode[2 * i], self.encode[2 * i + 1]);
        let t = if hi != lo { e0 + (x - lo) * (e1 - e0) / (hi - lo) } else { e0 };
        self.funciones[i].evaluar(&[t], y);
        if let Some(r) = &self.rango {
            for j in 0..self.nout {
                y[j] = recortar(y[j], r[2 * j], r[2 * j + 1]);
            }
        }
    }
}
