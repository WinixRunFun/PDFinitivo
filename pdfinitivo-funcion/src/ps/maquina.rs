//! Máquina de registros vectorial: cada registro es un vector de `f64` (un valor por punto)
//! y cada instrucción recorre el lote entero, así que el coste de despacho se reparte entre
//! muchos puntos y los bucles internos se vectorizan (AVX2 si la CPU lo tiene).
//!
//! Los bucles se ejecutan sobre una *ventana* de carriles activos: cuando un carril termina
//! (guardia falsa, cuenta agotada o salto por ciclo) se retira intercambiándolo con el
//! último, y la ventana se rellena con puntos nuevos. Así nunca se calcula para carriles
//! muertos y la ventana se mantiene llena hasta el final.

use super::ops::{Op1, Op2};
use std::cell::RefCell;

#[derive(Clone, Debug)]
pub enum Instr {
    Op1 { o: Op1, d: u32, a: u32 },
    Op2 { o: Op2, d: u32, a: u32, b: u32 },
    Sel { d: u32, c: u32, a: u32, b: u32 },
    /// Ejecuta el bucle `plan`. `ins`: registros de entrada (variables y luego invariantes);
    /// `outs`: (índice de variable, registro destino).
    Bucle { plan: u32, ins: Vec<u32>, outs: Vec<(usize, u32)> },
    // Carril estrecho: registros `f32` con enteros exactos (|v| <= 2^24) y booleanos. El
    // compilador solo lo usa donde demuestra que el resultado es el mismo que en `f64`.
    Op1E { o: Op1, d: u32, a: u32 },
    Op2E { o: Op2, d: u32, a: u32, b: u32 },
    /// Un operando constante: `a o k` o, con `inv`, `k o a`.
    Op2KE { o: Op2, d: u32, a: u32, k: f32, inv: bool },
    /// `a mod p` con `a >= 0`, `p >= 1` y `a + p <= 2^24`.
    ModKE { d: u32, a: u32, p: f32 },
    SelE { d: u32, c: u32, a: u32, b: u32 },
    ConstE { d: u32, k: f32 },
    /// Registro ancho `a` → estrecho `d`.
    Estrechar { d: u32, a: u32 },
    /// Registro estrecho `a` → ancho `d`.
    Ensanchar { d: u32, a: u32 },
}

#[derive(Clone, Debug, Default)]
pub struct PlanBucle {
    pub cuenta: u64,
    pub nvar: usize,
    pub ninv: usize,
    pub nregs: usize,
    pub consts: Vec<(u32, f64)>,
    /// Cuerpo para cada paridad: la 0 lee A y escribe B; la 1, al revés.
    pub cuerpos: [Vec<Instr>; 2],
    /// Registro de la condición en forma «mientras c».
    pub guardia: Option<u32>,
    /// Variables que forman el estado para la detección de ciclos.
    pub nucleo: Vec<usize>,
    /// Incremento de cada variable de inducción (fuera del cuerpo: su valor se calcula
    /// a la salida con el número de vueltas del carril).
    pub contadores: Vec<f64>,
    /// Contadores condicionales: (variable, lo más que cambia en una vuelta). No están en el
    /// núcleo; al hallar un ciclo se mide lo que avanzan en un periodo.
    pub acumuladores: Vec<(usize, f64)>,
    pub brent: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Programa {
    pub siempre_error: bool,
    pub instrs: Vec<Instr>,
    pub nregs: usize,
    /// Registros del carril estrecho.
    pub nregs_e: usize,
    pub consts: Vec<(u32, f64)>,
    /// Registro de cada entrada (u32::MAX si no se usa).
    pub entradas: Vec<u32>,
    pub salidas: Vec<u32>,
    /// Registro del indicador de error (None si nunca hay error).
    pub err: Option<u32>,
    pub bucles: Vec<PlanBucle>,
}

/// Puntos por trozo en la evaluación por lotes.
const TROZO: usize = 1 << 16;
/// Carriles activos en la ventana de un bucle.
const VENTANA: usize = 256;
/// Puntos por trozo si hay carril estrecho: los registros en uso caben en la caché L1.
const TROZO_ESTRECHO: usize = 1024;

thread_local! {
    static REGS: RefCell<(Vec<f64>, Vec<f32>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

/// Recorta a [lo, hi]; NaN da `lo`. El cero sale siempre como +0: los enteros de
/// PostScript no tienen -0 y el signo del cero no altera ningún otro resultado.
#[inline]
pub fn recortar(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi) + 0.0
}

impl Programa {
    pub fn evaluar_lote(&self, xs: &[f64], ys: &mut [f64], n: usize, dominio: &[f64], rango: &[f64]) {
        let nin = dominio.len() / 2;
        let nout = rango.len() / 2;
        if self.siempre_error {
            for p in 0..n {
                for o in 0..nout {
                    ys[p * nout + o] = recortar(0.0, rango[2 * o], rango[2 * o + 1]);
                }
            }
            return;
        }
        REGS.with(|celda| {
            let mut guard = celda.try_borrow_mut();
            let mut propio = (Vec::new(), Vec::new());
            let (regs, regs_e): &mut (Vec<f64>, Vec<f32>) = match guard {
                Ok(ref mut g) => g,
                Err(_) => &mut propio,
            };
            // Trozo según la memoria de registros: grande si hay bucles (menos colas de
            // carriles rezagados), pequeño si no (cabe en caché).
            let presupuesto = if self.bucles.is_empty() { 1 << 19 } else { 1 << 24 };
            let mut trozo = (presupuesto / (8 * self.nregs.max(1) + 4 * self.nregs_e)).clamp(64, TROZO);
            if self.nregs_e > 0 && self.bucles.is_empty() {
                trozo = trozo.min(TROZO_ESTRECHO);
            }
            let mut ini = 0;
            while ini < n {
                let len = trozo.min(n - ini);
                let cap = len;
                if regs.len() < self.nregs * cap {
                    regs.resize(self.nregs * cap, 0.0);
                }
                if regs_e.len() < self.nregs_e * cap {
                    regs_e.resize(self.nregs_e * cap, 0.0);
                }
                for &(r, v) in &self.consts {
                    regs[r as usize * cap..][..len].fill(v);
                }
                for (i, &r) in self.entradas.iter().enumerate() {
                    if r == u32::MAX {
                        continue;
                    }
                    let (lo, hi) = (dominio[2 * i], dominio[2 * i + 1]);
                    let d = &mut regs[r as usize * cap..][..len];
                    for p in 0..len {
                        d[p] = recortar(xs[(ini + p) * nin + i], lo, hi);
                    }
                }
                ejecutar(self, regs.as_mut_ptr(), regs_e.as_mut_ptr(), cap, len);
                for o in 0..nout {
                    let (lo, hi) = (rango[2 * o], rango[2 * o + 1]);
                    let s = &regs[self.salidas[o] as usize * cap..][..len];
                    for p in 0..len {
                        ys[(ini + p) * nout + o] = recortar(s[p], lo, hi);
                    }
                }
                if let Some(e) = self.err {
                    let s = &regs[e as usize * cap..][..len];
                    for p in 0..len {
                        if s[p] != 0.0 {
                            for o in 0..nout {
                                ys[(ini + p) * nout + o] = recortar(0.0, rango[2 * o], rango[2 * o + 1]);
                            }
                        }
                    }
                }
                ini += len;
            }
        });
    }
}

// ------------------------------------------------------------------ núcleos vectoriales
//
// Cada núcleo recibe porciones como parámetros (sin solapamiento garantizado), para que el
// compilador los vectorice sin comprobaciones. Se generan tres veces: AVX-512, AVX2 y genéricos.

/// Bits de suceso de un carril tras una vuelta.
const S_GUARDIA: u8 = 1;
const S_FIN: u8 = 2;
const S_IGUAL1: u8 = 8;
const S_IGUAL2: u8 = 16;
/// Separación del segundo punto de control (detección rápida de ciclos cortos).
const G: i64 = 32;

type FnSucesos = unsafe fn(&mut [u8], &mut [i64], &[f64], &mut [i64], &[i64], &mut [i64], &[*const f64], &[*mut f64], &[*mut f64]);

struct Tabla {
    op2: unsafe fn(Op2, &mut [f64], &[f64], &[f64]),
    op1: unsafe fn(Op1, &mut [f64], &[f64]),
    sel: unsafe fn(&mut [f64], &[f64], &[f64], &[f64]),
    op2e: unsafe fn(Op2, &mut [f32], &[f32], &[f32]),
    op2ke: unsafe fn(Op2, &mut [f32], &[f32], f32, bool),
    modke: unsafe fn(&mut [f32], &[f32], f32),
    op1e: unsafe fn(Op1, &mut [f32], &[f32]),
    sele: unsafe fn(&mut [f32], &[f32], &[f32], &[f32]),
    estrechar: unsafe fn(&mut [f32], &[f64]),
    ensanchar: unsafe fn(&mut [f64], &[f32]),
    /// Sucesos de una vuelta: (flags, guardia, iteraciones, fin, vuelta del punto de control
    /// de Brent, núcleo nuevo, punto de control de Brent, punto de control fijo).
    /// Índice = tamaño del núcleo (0 = genérico). Bits 8.. de flags: distancia al punto de
    /// control de Brent si coincide.
    sucesos: [FnSucesos; 5],
}

/// Una pasada por carril: sucesos de la vuelta y puntos de control.
/// Cada porción es un parámetro propio (sin solapamiento), para que se vectorice.
macro_rules! sucesos_fijo {
    ([$($attr:meta),*] $interno:ident, $publico:ident; $($q:literal: $a:ident $s1:ident $s2:ident),*) => {
        #[allow(clippy::too_many_arguments)]
        $(#[$attr])*
        unsafe fn $interno(f: &mut [u8], lam: &mut [i64], c: &[f64], it: &mut [i64], fin: &[i64], sv: &mut [i64], $($a: &[f64], $s1: &mut [f64], $s2: &mut [f64]),*) {
            let n = f.len();
            let (lam, c, it, fin, sv) = (&mut lam[..n], &c[..n], &mut it[..n], &fin[..n], &mut sv[..n]);
            $(let ($a, $s1, $s2) = (&$a[..n], &mut $s1[..n], &mut $s2[..n]);)*
            for i in 0..n {
                let v = it[i] + 1;
                let pot = (v & it[i]) == 0;
                let fija = (v & (G - 1)) == 0;
                let mut q1 = true;
                let mut q2 = true;
                $(
                    let x = $a[i];
                    q1 &= x.to_bits() == $s1[i].to_bits();
                    q2 &= x.to_bits() == $s2[i].to_bits();
                    // Almacenamientos condicionales (enmascarados): casi nunca se escriben.
                    if pot {
                        $s1[i] = x;
                    }
                    if fija {
                        $s2[i] = x;
                    }
                )*
                lam[i] = v - sv[i];
                if pot {
                    sv[i] = v;
                }
                let mut e = if c[i] == 0.0 { S_GUARDIA } else { 0 };
                e |= if v >= fin[i] { S_FIN } else { 0 };
                e |= if q1 { S_IGUAL1 } else { 0 };
                e |= if q2 { S_IGUAL2 } else { 0 };
                it[i] = v;
                f[i] = e;
            }
        }

        $(#[$attr])*
        pub unsafe fn $publico(f: &mut [u8], lam: &mut [i64], c: &[f64], it: &mut [i64], fin: &[i64], sv: &mut [i64], a: &[*const f64], s1: &[*mut f64], s2: &[*mut f64]) {
            let n = f.len();
            $interno(f, lam, c, it, fin, sv, $(
                std::slice::from_raw_parts(a[$q], n),
                std::slice::from_raw_parts_mut(s1[$q], n),
                std::slice::from_raw_parts_mut(s2[$q], n)
            ),*)
        }
    };
}

macro_rules! nucleos {
    ($modulo:ident $(, $attr:meta)*) => {
        mod $modulo {
            use super::super::ops::{self, Op1, Op2};
            use super::{G, S_FIN, S_GUARDIA, S_IGUAL1, S_IGUAL2};

            $(#[$attr])*
            pub unsafe fn op2(o: Op2, z: &mut [f64], x: &[f64], y: &[f64]) {
                let n = z.len();
                let (x, y) = (&x[..n], &y[..n]);
                macro_rules! b {
                    ($e:expr) => {
                        for i in 0..n {
                            z[i] = $e(x[i], y[i]);
                        }
                    };
                }
                match o {
                    Op2::Add => b!(|x: f64, y: f64| x + y),
                    Op2::Sub => b!(|x: f64, y: f64| x - y),
                    Op2::Mul => b!(|x: f64, y: f64| x * y),
                    Op2::Div => b!(|x: f64, y: f64| x / y),
                    Op2::Lt => b!(|x: f64, y: f64| if x < y { 1.0 } else { 0.0 }),
                    Op2::Le => b!(|x: f64, y: f64| if x <= y { 1.0 } else { 0.0 }),
                    Op2::EqN | Op2::EqB => b!(|x: f64, y: f64| if x == y { 1.0 } else { 0.0 }),
                    Op2::NeN | Op2::NeB => b!(|x: f64, y: f64| if x != y { 1.0 } else { 0.0 }),
                    Op2::AndB => b!(|x: f64, y: f64| if x != 0.0 && y != 0.0 { 1.0 } else { 0.0 }),
                    Op2::OrB => b!(|x: f64, y: f64| if x != 0.0 || y != 0.0 { 1.0 } else { 0.0 }),
                    _ => b!(|x: f64, y: f64| ops::op2(o, x, y)),
                }
            }

            $(#[$attr])*
            pub unsafe fn op1(o: Op1, z: &mut [f64], x: &[f64]) {
                let n = z.len();
                let x = &x[..n];
                macro_rules! b {
                    ($e:expr) => {
                        for i in 0..n {
                            z[i] = $e(x[i]);
                        }
                    };
                }
                match o {
                    Op1::Copia => z.copy_from_slice(x),
                    Op1::Neg => b!(|x: f64| -x),
                    Op1::Abs => b!(|x: f64| x.abs()),
                    Op1::Sqrt => b!(|x: f64| x.sqrt()),
                    Op1::Floor => b!(|x: f64| x.floor()),
                    Op1::Ceil => b!(|x: f64| x.ceil()),
                    Op1::Trunc => b!(|x: f64| x.trunc()),
                    Op1::NotB => b!(|x: f64| if x == 0.0 { 1.0 } else { 0.0 }),
                    Op1::ErrRaiz => b!(|x: f64| if x < 0.0 { 1.0 } else { 0.0 }),
                    Op1::ErrLog => b!(|x: f64| if x <= 0.0 { 1.0 } else { 0.0 }),
                    // Si todo el lote admite el camino directo (lo normal), el bucle no tiene
                    // saltos ni llamadas y se vectoriza. El resultado es el de `ops::op1`.
                    Op1::Sin | Op1::Cos => {
                        let mut directo = true;
                        for i in 0..n {
                            directo &= ops::grados_directo(x[i]);
                        }
                        match (directo, o) {
                            (true, Op1::Sin) => b!(|x: f64| ops::seno_grados_directo(x)),
                            (true, _) => b!(|x: f64| ops::coseno_grados_directo(x)),
                            _ => b!(|x: f64| ops::op1(o, x)),
                        }
                    }
                    _ => b!(|x: f64| ops::op1(o, x)),
                }
            }

            $(#[$attr])*
            pub unsafe fn sel(z: &mut [f64], c: &[f64], x: &[f64], y: &[f64]) {
                let n = z.len();
                let (c, x, y) = (&c[..n], &x[..n], &y[..n]);
                for i in 0..n {
                    z[i] = if c[i] != 0.0 { x[i] } else { y[i] };
                }
            }

            $(#[$attr])*
            pub unsafe fn op2e(o: Op2, z: &mut [f32], x: &[f32], y: &[f32]) {
                let n = z.len();
                let (x, y) = (&x[..n], &y[..n]);
                macro_rules! b {
                    ($e:expr) => {
                        for i in 0..n {
                            z[i] = $e(x[i], y[i]);
                        }
                    };
                }
                match o {
                    Op2::Add => b!(|x: f32, y: f32| x + y),
                    Op2::Sub => b!(|x: f32, y: f32| x - y),
                    Op2::Mul => b!(|x: f32, y: f32| x * y),
                    Op2::Lt => b!(|x: f32, y: f32| if x < y { 1.0 } else { 0.0 }),
                    Op2::Le => b!(|x: f32, y: f32| if x <= y { 1.0 } else { 0.0 }),
                    Op2::EqN | Op2::EqB => b!(|x: f32, y: f32| if x == y { 1.0 } else { 0.0 }),
                    Op2::NeN | Op2::NeB => b!(|x: f32, y: f32| if x != y { 1.0 } else { 0.0 }),
                    Op2::AndB => b!(|x: f32, y: f32| if x != 0.0 && y != 0.0 { 1.0 } else { 0.0 }),
                    Op2::OrB => b!(|x: f32, y: f32| if x != 0.0 || y != 0.0 { 1.0 } else { 0.0 }),
                    Op2::XorB => b!(|x: f32, y: f32| if (x != 0.0) != (y != 0.0) { 1.0 } else { 0.0 }),
                    _ => unreachable!("operación sin carril estrecho: {o:?}"),
                }
            }

            $(#[$attr])*
            pub unsafe fn op2ke(o: Op2, z: &mut [f32], x: &[f32], k: f32, inv: bool) {
                let n = z.len();
                let x = &x[..n];
                macro_rules! b {
                    ($e:expr) => {
                        for i in 0..n {
                            z[i] = $e(x[i]);
                        }
                    };
                }
                match (o, inv) {
                    (Op2::Add, _) => b!(|x: f32| x + k),
                    (Op2::Sub, false) => b!(|x: f32| x - k),
                    (Op2::Sub, true) => b!(|x: f32| k - x),
                    (Op2::Mul, _) => b!(|x: f32| x * k),
                    (Op2::Lt, false) => b!(|x: f32| if x < k { 1.0 } else { 0.0 }),
                    (Op2::Lt, true) => b!(|x: f32| if k < x { 1.0 } else { 0.0 }),
                    (Op2::Le, false) => b!(|x: f32| if x <= k { 1.0 } else { 0.0 }),
                    (Op2::Le, true) => b!(|x: f32| if k <= x { 1.0 } else { 0.0 }),
                    (Op2::EqN | Op2::EqB, _) => b!(|x: f32| if x == k { 1.0 } else { 0.0 }),
                    (Op2::NeN | Op2::NeB, _) => b!(|x: f32| if x != k { 1.0 } else { 0.0 }),
                    (Op2::AndB, _) => b!(|x: f32| if x != 0.0 && k != 0.0 { 1.0 } else { 0.0 }),
                    (Op2::OrB, _) => b!(|x: f32| if x != 0.0 || k != 0.0 { 1.0 } else { 0.0 }),
                    (Op2::XorB, _) => b!(|x: f32| if (x != 0.0) != (k != 0.0) { 1.0 } else { 0.0 }),
                    _ => unreachable!("operación sin carril estrecho: {o:?}"),
                }
            }

            /// Resto entero con divisor constante: `a - trunc(a/p) * p`, con el cociente
            /// estimado en `f32`. Como `q * p <= a + p <= 2^24`, el resto provisional es exacto.
            $(#[$attr])*
            pub unsafe fn modke(z: &mut [f32], x: &[f32], p: f32) {
                let n = z.len();
                let x = &x[..n];
                if p >= 8.0 {
                    // Inverso sesgado hacia abajo: la estimación nunca pasa del cociente real y
                    // se queda a menos de 6/p de él, así que al truncar sale q o q - 1 y el
                    // resto provisional está en [0, 2p).
                    let inv = (1.0 / p as f64 * (1.0 - 3.0 / 16777216.0)) as f32;
                    for i in 0..n {
                        let a = x[i];
                        let r = super::resto_f32(a, super::trunc_f32(a * inv), p);
                        let t = r - p;
                        z[i] = if t >= 0.0 { t } else { r };
                    }
                } else {
                    // Divisores pequeños: el cociente estimado se desvía como mucho en uno
                    // hacia cualquier lado y el resto provisional está en [-p, 2p).
                    let inv = 1.0 / p;
                    for i in 0..n {
                        let a = x[i];
                        let r = super::resto_f32(a, super::trunc_f32(a * inv), p);
                        let r = if r < 0.0 { r + p } else { r };
                        z[i] = if r >= p { r - p } else { r };
                    }
                }
            }

            $(#[$attr])*
            pub unsafe fn op1e(o: Op1, z: &mut [f32], x: &[f32]) {
                let n = z.len();
                let x = &x[..n];
                match o {
                    Op1::Copia => z.copy_from_slice(x),
                    Op1::Neg => {
                        for i in 0..n {
                            z[i] = -x[i];
                        }
                    }
                    Op1::Abs => {
                        for i in 0..n {
                            z[i] = x[i].abs();
                        }
                    }
                    Op1::NotB => {
                        for i in 0..n {
                            z[i] = if x[i] == 0.0 { 1.0 } else { 0.0 };
                        }
                    }
                    _ => unreachable!("operación sin carril estrecho: {o:?}"),
                }
            }

            $(#[$attr])*
            pub unsafe fn sele(z: &mut [f32], c: &[f32], x: &[f32], y: &[f32]) {
                let n = z.len();
                let (c, x, y) = (&c[..n], &x[..n], &y[..n]);
                for i in 0..n {
                    z[i] = if c[i] != 0.0 { x[i] } else { y[i] };
                }
            }

            $(#[$attr])*
            pub unsafe fn estrechar(z: &mut [f32], x: &[f64]) {
                let n = z.len();
                let x = &x[..n];
                for i in 0..n {
                    z[i] = x[i] as f32;
                }
            }

            $(#[$attr])*
            pub unsafe fn ensanchar(z: &mut [f64], x: &[f32]) {
                let n = z.len();
                let x = &x[..n];
                for i in 0..n {
                    z[i] = x[i] as f64;
                }
            }

            sucesos_fijo!([$($attr),*] suc1, sucesos1; 0: a0 b0 c0);
            sucesos_fijo!([$($attr),*] suc2, sucesos2; 0: a0 b0 c0, 1: a1 b1 c1);
            sucesos_fijo!([$($attr),*] suc3, sucesos3; 0: a0 b0 c0, 1: a1 b1 c1, 2: a2 b2 c2);
            sucesos_fijo!([$($attr),*] suc4, sucesos4; 0: a0 b0 c0, 1: a1 b1 c1, 2: a2 b2 c2, 3: a3 b3 c3);

            /// Cualquier tamaño de núcleo (también 0): varias pasadas.
            $(#[$attr])*
            pub unsafe fn sucesos_gen(f: &mut [u8], lam: &mut [i64], c: &[f64], it: &mut [i64], fin: &[i64], sv: &mut [i64], a: &[*const f64], s1: &[*mut f64], s2: &[*mut f64]) {
                let n = f.len();
                let lam = &mut lam[..n];
                let (c, it, fin, sv) = (&c[..n], &mut it[..n], &fin[..n], &mut sv[..n]);
                let mut q = vec![S_IGUAL1 | S_IGUAL2; n];
                for k in 0..a.len() {
                    let x = std::slice::from_raw_parts(a[k], n);
                    let y = std::slice::from_raw_parts_mut(s1[k], n);
                    let z = std::slice::from_raw_parts_mut(s2[k], n);
                    for i in 0..n {
                        let v = it[i] + 1;
                        let b = x[i].to_bits();
                        let m = (if b == y[i].to_bits() { S_IGUAL1 } else { 0 }) | (if b == z[i].to_bits() { S_IGUAL2 } else { 0 });
                        q[i] &= m;
                        if (v & it[i]) == 0 {
                            y[i] = x[i];
                        }
                        if v & (G - 1) == 0 {
                            z[i] = x[i];
                        }
                    }
                }
                for i in 0..n {
                    let v = it[i] + 1;
                    let mut e = if c[i] == 0.0 { S_GUARDIA } else { 0 };
                    e |= if v >= fin[i] { S_FIN } else { 0 };
                    e |= q[i];
                    lam[i] = v - sv[i];
                    if (v & it[i]) == 0 {
                        sv[i] = v;
                    }
                    it[i] = v;
                    f[i] = e;
                }
            }
        }
    };
}

/// Parte entera de un valor no negativo por debajo de 2^31.
#[inline(always)]
fn trunc_f32(x: f32) -> f32 {
    // En x86 sin SSE4.1 `trunc` es una llamada; la ida y vuelta por entero se vectoriza siempre.
    #[cfg(target_arch = "aarch64")]
    {
        x.trunc()
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        // SAFETY: quien llama garantiza 0 <= x < 2^31.
        unsafe { x.to_int_unchecked::<i32>() as f32 }
    }
}

/// `a - q * p`, exacto (el producto es un entero de hasta 2^24).
#[inline(always)]
fn resto_f32(a: f32, q: f32, p: f32) -> f32 {
    // Al ser exacto, fundir o no el producto da lo mismo; en ARM es una instrucción menos.
    #[cfg(target_arch = "aarch64")]
    {
        (-q).mul_add(p, a)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        a - q * p
    }
}

nucleos!(generico, inline(never));
#[cfg(target_arch = "x86_64")]
nucleos!(avx2, target_feature(enable = "avx2"), inline(never));
#[cfg(target_arch = "x86_64")]
nucleos!(avx512, target_feature(enable = "avx512f,avx512dq,avx512vl,avx2"), inline(never));

macro_rules! tabla {
    ($m:ident) => {
        Tabla {
            op2: $m::op2,
            op1: $m::op1,
            sel: $m::sel,
            op2e: $m::op2e,
            op2ke: $m::op2ke,
            modke: $m::modke,
            op1e: $m::op1e,
            sele: $m::sele,
            estrechar: $m::estrechar,
            ensanchar: $m::ensanchar,
            sucesos: [$m::sucesos_gen, $m::sucesos1, $m::sucesos2, $m::sucesos3, $m::sucesos4],
        }
    };
}

static GENERICO: Tabla = tabla!(generico);
#[cfg(target_arch = "x86_64")]
static AVX2: Tabla = tabla!(avx2);
#[cfg(target_arch = "x86_64")]
static AVX512: Tabla = tabla!(avx512);

fn tabla() -> &'static Tabla {
    static ELEGIDA: std::sync::OnceLock<&'static Tabla> = std::sync::OnceLock::new();
    ELEGIDA.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            let nivel = std::env::var("PDFINITIVO_SIMD").unwrap_or_default();
            if nivel.is_empty() && is_x86_feature_detected!("avx512f") && is_x86_feature_detected!("avx512dq") && is_x86_feature_detected!("avx512vl") {
                return &AVX512;
            }
            if (nivel.is_empty() || nivel == "avx2") && is_x86_feature_detected!("avx2") {
                return &AVX2;
            }
        }
        &GENERICO
    })
}

fn ejecutar(p: &Programa, base: *mut f64, be: *mut f32, cap: usize, len: usize) {
    let k = tabla();
    for ins in &p.instrs {
        // SAFETY: `base` apunta a nregs*cap f64 válidos, `be` a nregs_e*cap f32, y len <= cap.
        unsafe {
            match *ins {
                Instr::Bucle { plan, ref ins, ref outs } => ejecutar_bucle(k, &p.bucles[plan as usize], ins, outs, base, cap, len),
                Instr::Op2E { o, d, a, b } => (k.op2e)(o, se_mut(be, d, cap, len), se(be, a, cap, len), se(be, b, cap, len)),
                Instr::Op2KE { o, d, a, k: c, inv } => (k.op2ke)(o, se_mut(be, d, cap, len), se(be, a, cap, len), c, inv),
                Instr::ModKE { d, a, p } => (k.modke)(se_mut(be, d, cap, len), se(be, a, cap, len), p),
                Instr::Op1E { o, d, a } => (k.op1e)(o, se_mut(be, d, cap, len), se(be, a, cap, len)),
                Instr::SelE { d, c, a, b } => (k.sele)(se_mut(be, d, cap, len), se(be, c, cap, len), se(be, a, cap, len), se(be, b, cap, len)),
                Instr::ConstE { d, k: c } => se_mut(be, d, cap, len).fill(c),
                Instr::Estrechar { d, a } => (k.estrechar)(se_mut(be, d, cap, len), sl(base, a, cap, len)),
                Instr::Ensanchar { d, a } => (k.ensanchar)(sl_mut(base, d, cap, len), se(be, a, cap, len)),
                _ => instr(k, ins, base, cap, len),
            }
        }
    }
}

#[inline(always)]
unsafe fn se<'a>(base: *mut f32, r: u32, cap: usize, len: usize) -> &'a [f32] {
    std::slice::from_raw_parts(base.add(r as usize * cap), len)
}

#[inline(always)]
unsafe fn se_mut<'a>(base: *mut f32, r: u32, cap: usize, len: usize) -> &'a mut [f32] {
    std::slice::from_raw_parts_mut(base.add(r as usize * cap), len)
}

#[inline(always)]
unsafe fn sl<'a>(base: *mut f64, r: u32, cap: usize, len: usize) -> &'a [f64] {
    std::slice::from_raw_parts(base.add(r as usize * cap), len)
}

#[inline(always)]
unsafe fn sl_mut<'a>(base: *mut f64, r: u32, cap: usize, len: usize) -> &'a mut [f64] {
    std::slice::from_raw_parts_mut(base.add(r as usize * cap), len)
}

/// Una instrucción sobre `len` carriles. El destino nunca coincide con un operando.
#[inline(always)]
unsafe fn instr(k: &Tabla, ins: &Instr, base: *mut f64, cap: usize, len: usize) {
    match *ins {
        Instr::Op2 { o, d, a, b } => (k.op2)(o, sl_mut(base, d, cap, len), sl(base, a, cap, len), sl(base, b, cap, len)),
        Instr::Op1 { o, d, a } => (k.op1)(o, sl_mut(base, d, cap, len), sl(base, a, cap, len)),
        Instr::Sel { d, c, a, b } => (k.sel)(sl_mut(base, d, cap, len), sl(base, c, cap, len), sl(base, a, cap, len), sl(base, b, cap, len)),
        // Los bucles y el carril estrecho solo existen en el nivel superior.
        _ => unreachable!(),
    }
}

const EXACTO: f64 = 9007199254740992.0; // 2^53

/// ¿`x0 + veces·k` (enteros) es exacto en f64 para cualquier `veces` hasta `hasta`?
#[inline]
fn exacto(x0: f64, k: f64, hasta: i64) -> bool {
    x0.trunc() == x0 && k.trunc() == k && (hasta as f64) < EXACTO && x0.abs() + (hasta as f64) * k.abs() <= EXACTO
}

/// Valor de una variable de inducción tras `veces` sumas de `k`: en forma cerrada si es
/// exacta; si no, sumando una a una como lo haría el programa.
#[inline]
fn contador(x0: f64, k: f64, veces: i64) -> f64 {
    if exacto(x0, k, veces) {
        x0 + veces as f64 * k
    } else {
        let mut x = x0;
        for _ in 0..veces {
            x += k;
        }
        x
    }
}

/// Ejecuta un bucle para `len` puntos con una ventana de carriles activos.
///
/// Por carril: `iter` vueltas hechas, `fin` vueltas que debe dar, dos puntos de control del
/// núcleo (Brent, en potencias de 2, y otro cada G vueltas). Si el núcleo coincide con un
/// punto de control, el resto es periódico: se salta el número entero de periodos que
/// quedan (los contadores avanzan en forma cerrada, exacta) y se termina a mano.
unsafe fn ejecutar_bucle(k: &Tabla, pl: &PlanBucle, ins: &[u32], outs: &[(usize, u32)], base: *mut f64, cap: usize, len: usize) {
    let t = VENTANA.min(len).max(1);
    let nv = pl.nvar;
    let ni = pl.ninv;
    let nc = pl.nucleo.len();
    let cuenta = pl.cuenta.min(i64::MAX as u64 / 2) as i64;
    let mut regs = vec![0f64; pl.nregs * t];
    let rb = regs.as_mut_ptr();
    for &(r, v) in &pl.consts {
        sl_mut(rb, r, t, t).fill(v);
    }
    let unos = vec![1.0f64; t];
    // Puntos de control: [núcleo][carril].
    let mut c1 = vec![0f64; nc.max(1) * t];
    let mut c2 = vec![0f64; nc.max(1) * t];
    let mut idx = vec![0u32; t];
    let mut iter = vec![0i64; t];
    let mut fin = vec![0i64; t];
    let mut save_it = vec![0i64; t];
    let mut brent = vec![0u8; t];
    // Múltiplo de 8 para leer los indicadores de 8 en 8.
    let mut flags = vec![0u8; t.next_multiple_of(8)];
    let mut lams = vec![0i64; t];
    let nk = pl.contadores.len();
    // Medida de los acumuladores durante un periodo: longitud (0 = no se mide), valor al
    // empezar y vueltas que debía dar el carril.
    let na = pl.acumuladores.len();
    let mut medida = vec![0i64; t];
    let mut acum0 = vec![0f64; na.max(1) * t];
    let mut fin_real = vec![0i64; t];
    let mut cont0 = vec![0f64; nk.max(1) * t];
    let mut muertos: Vec<usize> = Vec::with_capacity(t);
    let cur = |par: usize, v: usize| (if par == 0 { v } else { nv + v }) as u32;
    let nxt = |par: usize, v: usize| (if par == 0 { nv + v } else { v }) as u32;
    let inv = |j: usize| (2 * nv + j) as u32;
    let fsuc = k.sucesos[if nc <= 4 { nc } else { 0 }];
    let (mut m, mut sig, mut par) = (0usize, 0usize, 0usize);
    loop {
        // Relleno de la ventana.
        if sig < len && m < t {
            let q = (t - m).min(len - sig);
            for v in 0..nv {
                let src = sl(base, ins[v], cap, sig + q);
                sl_mut(rb, cur(par, v), t, m + q)[m..].copy_from_slice(&src[sig..]);
            }
            for j in 0..ni {
                let src = sl(base, ins[nv + j], cap, sig + q);
                sl_mut(rb, inv(j), t, m + q)[m..].copy_from_slice(&src[sig..]);
            }
            for (ci, &v) in pl.nucleo.iter().enumerate() {
                let src = sl(rb, cur(par, v), t, m + q);
                c1[ci * t + m..ci * t + m + q].copy_from_slice(&src[m..]);
                c2[ci * t + m..ci * t + m + q].copy_from_slice(&src[m..]);
            }
            for ci in 0..nk {
                let src = sl(base, ins[nv + ni + ci], cap, sig + q);
                cont0[ci * t + m..ci * t + m + q].copy_from_slice(&src[sig..]);
            }
            for x in 0..q {
                idx[m + x] = (sig + x) as u32;
                iter[m + x] = 0;
                fin[m + x] = cuenta;
                save_it[m + x] = 0;
                brent[m + x] = pl.brent as u8;
                medida[m + x] = 0;
            }
            m += q;
            sig += q;
        }
        if m == 0 {
            break;
        }
        for i in &pl.cuerpos[par] {
            instr(k, i, rb, t, m);
        }
        // Sucesos de la vuelta.
        {
            let guardia = match pl.guardia {
                Some(g) => sl(rb, g, t, m),
                None => &unos[..m],
            };
            let mut a = [std::ptr::null::<f64>(); 4];
            let mut s1 = [std::ptr::null_mut::<f64>(); 4];
            let mut s2 = [std::ptr::null_mut::<f64>(); 4];
            let (mut av, mut s1v, mut s2v) = (Vec::new(), Vec::new(), Vec::new());
            let (a, s1, s2): (&[*const f64], &[*mut f64], &[*mut f64]) = if nc <= 4 {
                for (ci, &v) in pl.nucleo.iter().enumerate() {
                    a[ci] = rb.add(nxt(par, v) as usize * t);
                    s1[ci] = c1.as_mut_ptr().add(ci * t);
                    s2[ci] = c2.as_mut_ptr().add(ci * t);
                }
                (&a[..nc], &s1[..nc], &s2[..nc])
            } else {
                for (ci, &v) in pl.nucleo.iter().enumerate() {
                    av.push(rb.add(nxt(par, v) as usize * t) as *const f64);
                    s1v.push(c1.as_mut_ptr().add(ci * t));
                    s2v.push(c2.as_mut_ptr().add(ci * t));
                }
                (&av, &s1v, &s2v)
            };
            fsuc(&mut flags[..m], &mut lams[..m], guardia, &mut iter[..m], &fin[..m], &mut save_it[..m], a, s1, s2);
        }
        muertos.clear();
        flags[m..m.next_multiple_of(8)].fill(0);
        let mut j0 = 0;
        while j0 < m {
            // Salta de 8 en 8 los carriles sin sucesos.
            let j1 = (j0 + 8).min(m);
            if u64::from_ne_bytes(flags[j0..j0 + 8].try_into().unwrap()) == 0 {
                j0 = j1;
                continue;
            }
            for j in j0..j1 {
                let e = flags[j];
                if e == 0 {
                    continue;
                }
                if e & S_GUARDIA != 0 {
                    // La vuelta que falla la guardia no cuenta.
                    for &(v, r) in outs {
                        *base.add(r as usize * cap + idx[j] as usize) = if v < nv {
                            *rb.add(cur(par, v) as usize * t + j)
                        } else {
                            contador(cont0[(v - nv) * t + j], pl.contadores[v - nv], iter[j] - 1)
                        };
                    }
                    muertos.push(j);
                    continue;
                }
                let it = iter[j];
                if brent[j] != 0 && e & (S_IGUAL1 | S_IGUAL2) != 0 {
                    // Ciclo: el estado coincide con el de una vuelta anterior.
                    let lam = if e & S_IGUAL1 != 0 { lams[j] } else { it - ((it - 1) / G) * G };
                    let resto = fin[j] - it;
                    let r = resto % lam;
                    let q = resto - r;
                    // Los contadores se calculan al final en forma cerrada: solo se salta
                    // si esa forma es exacta (si no, la suma repetida sería otra).
                    if q > 0
                        && (0..nk).all(|ci| exacto(cont0[ci * t + j], pl.contadores[ci], fin[j]))
                        && pl.acumuladores.iter().all(|&(v, kmax)| exacto(*rb.add(nxt(par, v) as usize * t + j), kmax, fin[j]))
                    {
                        if na == 0 {
                            iter[j] += q;
                        } else if q > lam {
                            // Da un periodo más para ver cuánto suma cada acumulador.
                            medida[j] = lam;
                            for (ai, &(v, _)) in pl.acumuladores.iter().enumerate() {
                                acum0[ai * t + j] = *rb.add(nxt(par, v) as usize * t + j);
                            }
                            fin_real[j] = fin[j];
                            fin[j] = it + lam;
                        }
                    }
                    brent[j] = 0;
                } else if medida[j] != 0 && it >= fin[j] {
                    let periodos = (fin_real[j] - it) / medida[j];
                    for (ai, &(v, _)) in pl.acumuladores.iter().enumerate() {
                        let x = rb.add(nxt(par, v) as usize * t + j);
                        *x += (*x - acum0[ai * t + j]) * periodos as f64;
                    }
                    iter[j] += periodos * medida[j];
                    fin[j] = fin_real[j];
                    medida[j] = 0;
                }
                if iter[j] >= fin[j] {
                    for &(v, r) in outs {
                        *base.add(r as usize * cap + idx[j] as usize) = if v < nv {
                            *rb.add(nxt(par, v) as usize * t + j)
                        } else {
                            contador(cont0[(v - nv) * t + j], pl.contadores[v - nv], iter[j])
                        };
                    }
                    muertos.push(j);
                }
            }
            j0 = j1;
        }
        // Retirada: el último carril ocupa el hueco (en orden descendente).
        for &j in muertos.iter().rev() {
            let u = m - 1;
            if j != u {
                for v in 0..nv {
                    let r = nxt(par, v) as usize * t;
                    *rb.add(r + j) = *rb.add(r + u);
                }
                for q in 0..ni {
                    let r = inv(q) as usize * t;
                    *rb.add(r + j) = *rb.add(r + u);
                }
                for ci in 0..nc {
                    c1[ci * t + j] = c1[ci * t + u];
                    c2[ci * t + j] = c2[ci * t + u];
                }
                for ci in 0..nk {
                    cont0[ci * t + j] = cont0[ci * t + u];
                }
                idx[j] = idx[u];
                iter[j] = iter[u];
                fin[j] = fin[u];
                medida[j] = medida[u];
                fin_real[j] = fin_real[u];
                for ai in 0..na {
                    acum0[ai * t + j] = acum0[ai * t + u];
                }
                save_it[j] = save_it[u];
                brent[j] = brent[u];
            }
            m -= 1;
        }
        par ^= 1;
    }
}
