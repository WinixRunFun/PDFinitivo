//! Semántica numérica de los operadores de tipo 4, compartida por el intérprete y el
//! código compilado: así los dos dan exactamente los mismos bits.
//!
//! Representación: todo número es un `f64`. Los enteros de PostScript caben en él sin
//! pérdida y, cuando una operación entera se desborda (en PostScript pasa a real), el
//! resultado en `f64` es el mismo que el real que daría el lenguaje. Por eso la
//! distinción entero/real no cambia ningún valor y el compilador no la arrastra.
//! Los booleanos, en el código compilado, son 0.0 y 1.0.
//!
//! Única huella de la distinción: el signo del cero (`0 -5 mul` es el entero 0, pero en
//! `f64` da -0). Con este juego de operadores el signo del cero solo puede llegar al signo
//! de un resultado nulo (comparaciones, `floor`, `atan` +360, errores de división... no lo
//! distinguen), así que las salidas se normalizan a +0 y los dos motores coinciden.
//!
//! Tolerancias deliberadas (iguales en los dos motores): `idiv`, `mod`, `bitshift`,
//! `and`/`or`/`xor`/`not` enteros truncan un operando real en vez de dar *typecheck*.

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Op1 {
    Neg,
    Abs,
    Sqrt,
    Sin,
    Cos,
    Ln,
    Log,
    Floor,
    Ceil,
    Round,
    Trunc,
    NotB,
    NotI,
    /// Copia (solo la usa el generador de código).
    Copia,
    /// ¿Error de `sqrt`? (operando negativo)
    ErrRaiz,
    /// ¿Error de `ln`/`log`? (operando ≤ 0)
    ErrLog,
    /// ¿Divisor entero nulo? (`idiv`, `mod`)
    ErrEntero,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Op2 {
    Add,
    Sub,
    Mul,
    Div,
    Idiv,
    Mod,
    Pow,
    Atan,
    Lt,
    Le,
    EqN,
    NeN,
    EqB,
    NeB,
    AndB,
    OrB,
    XorB,
    AndI,
    OrI,
    XorI,
    Shift,
    /// ¿Error de `exp`? (resultado no finito con operandos finitos)
    ErrPow,
    /// ¿Error de `atan`? (0 0 atan)
    ErrAtan,
}

impl Op2 {
    pub fn conmutativa(self) -> bool {
        matches!(
            self,
            Op2::Add | Op2::Mul | Op2::EqN | Op2::NeN | Op2::EqB | Op2::NeB | Op2::AndB | Op2::OrB | Op2::XorB | Op2::AndI | Op2::OrI | Op2::XorI
        )
    }
}

#[inline]
fn b(x: bool) -> f64 {
    if x {
        1.0
    } else {
        0.0
    }
}

/// Conversión tolerante a entero: trunca (satura en los extremos; NaN → 0).
#[inline]
pub fn a_entero(x: f64) -> i64 {
    x.trunc() as i64
}

#[inline]
fn a_i32(x: f64) -> i32 {
    a_entero(x) as i32
}

// Seno y coseno en grados, sin llamar a la biblioteca del sistema: mismas operaciones en
// todas las plataformas y sin saltos, para que un bucle sobre un lote se vectorice.
//
// La reducción se hace en grados, donde es exacta: `x - 360k` y `r - 90q` no redondean. Queda
// un ángulo `d` con |d| <= 45, y sin(x) es ±sin(d) o ±cos(d) según el cuadrante `q`. Solo
// entonces se pasa a radianes (un redondeo) y se evalúan los polinomios de fdlibm para
// [-pi/4, pi/4]. Los múltiplos de 90 dan exactamente 0, 1 y -1.

/// Por debajo de esto, `x * (1/360)` redondeado a entero con [`entero_cercano`] es fiable.
const GRADOS_DIRECTO: f64 = 1125899906842624.0; // 2^50
const MAGIA: f64 = 6755399441055744.0; // 1.5 * 2^52

/// Entero más cercano, para |t| < 2^51. Solo sumas: se vectoriza en cualquier CPU.
#[inline(always)]
fn entero_cercano(t: f64) -> f64 {
    (t + MAGIA) - MAGIA
}

/// Ángulo equivalente a `x` en [-180, 180] (salvo un redondeo de `k` en el borde), exacto.
/// Requiere |x| < 2^50.
#[inline(always)]
fn reducir_360(x: f64) -> f64 {
    x - entero_cercano(x * (1.0 / 360.0)) * 360.0
}

/// sin(y) para |y| <= pi/4 (más un margen mínimo). Polinomio de fdlibm (`__kernel_sin`).
#[inline(always)]
fn nucleo_seno(y: f64) -> f64 {
    const S1: f64 = -1.66666666666666324348e-01;
    const S2: f64 = 8.33333333332248946124e-03;
    const S3: f64 = -1.98412698298579493134e-04;
    const S4: f64 = 2.75573137070700676789e-06;
    const S5: f64 = -2.50507602534068634195e-08;
    const S6: f64 = 1.58969099521155010221e-10;
    let z = y * y;
    let w = z * z;
    let r = S2 + z * (S3 + z * S4) + z * w * (S5 + z * S6);
    let v = z * y;
    y + v * (S1 + z * r)
}

/// cos(y) para |y| <= pi/4 (más un margen mínimo). Polinomio de fdlibm (`__kernel_cos`).
#[inline(always)]
fn nucleo_coseno(y: f64) -> f64 {
    const C1: f64 = 4.16666666666666019037e-02;
    const C2: f64 = -1.38888888888741095749e-03;
    const C3: f64 = 2.48015872894767294178e-05;
    const C4: f64 = -2.75573143513906633035e-07;
    const C5: f64 = 2.08757232129817482790e-09;
    const C6: f64 = -1.13596475577881948265e-11;
    let z = y * y;
    let w = z * z;
    let r = z * (C1 + z * (C2 + z * C3)) + w * w * (C4 + z * (C5 + z * C6));
    let hz = 0.5 * z;
    let u = 1.0 - hz;
    u + (((1.0 - u) - hz) + z * r)
}

/// (sin d, cos d, cuadrante) de un ángulo ya reducido a [-180, 180]: `r = 90 q + d`.
#[inline(always)]
fn cuadrante(r: f64) -> (f64, f64, f64) {
    let q = entero_cercano(r * (1.0 / 90.0));
    let y = (r - q * 90.0) * (std::f64::consts::PI / 180.0);
    (nucleo_seno(y), nucleo_coseno(y), q)
}

/// Seno en grados para |x| < 2^50. Sin saltos.
#[inline(always)]
pub fn seno_grados_directo(x: f64) -> f64 {
    let (s, c, q) = cuadrante(reducir_360(x));
    // q: 0 → s, 1 → c, 2 y -2 → -s, -1 → -c.
    let v = if q == 1.0 || q == -1.0 { c } else { s };
    let v = if q < 0.0 || q == 2.0 { -v } else { v };
    // Un cero sale siempre positivo.
    v + 0.0
}

/// Coseno en grados para |x| < 2^50. Sin saltos.
#[inline(always)]
pub fn coseno_grados_directo(x: f64) -> f64 {
    let (s, c, q) = cuadrante(reducir_360(x));
    // q: 0 → c, 1 → -s, 2 y -2 → -c, -1 → s.
    let v = if q == 1.0 || q == -1.0 { s } else { c };
    let v = if q >= 1.0 || q == -2.0 { -v } else { v };
    v + 0.0
}

/// Vale el camino directo (finito y por debajo de 2^50).
#[inline(always)]
pub fn grados_directo(x: f64) -> bool {
    x.abs() < GRADOS_DIRECTO
}

#[inline]
pub fn seno_grados(x: f64) -> f64 {
    // El resto de la división es exacto; deja un ángulo pequeño para el camino directo.
    seno_grados_directo(if grados_directo(x) { x } else { x % 360.0 })
}

#[inline]
pub fn coseno_grados(x: f64) -> f64 {
    coseno_grados_directo(if grados_directo(x) { x } else { x % 360.0 })
}

/// `round` de PostScript: al entero más cercano; en el empate, el mayor.
#[inline]
pub fn redondear(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 {
        f + 1.0
    } else {
        f
    }
}

#[inline]
pub fn op1(o: Op1, a: f64) -> f64 {
    match o {
        Op1::Neg => -a,
        Op1::Abs => a.abs(),
        Op1::Sqrt => a.sqrt(),
        Op1::Sin => seno_grados(a),
        Op1::Cos => coseno_grados(a),
        Op1::Ln => a.ln(),
        Op1::Log => a.log10(),
        Op1::Floor => a.floor(),
        Op1::Ceil => a.ceil(),
        Op1::Round => redondear(a),
        Op1::Trunc => a.trunc(),
        Op1::NotB => b(a == 0.0),
        Op1::NotI => (!a_i32(a)) as f64,
        Op1::Copia => a,
        Op1::ErrRaiz => b(a < 0.0),
        Op1::ErrLog => b(a <= 0.0),
        Op1::ErrEntero => b(a_entero(a) == 0),
    }
}

#[inline]
pub fn op2(o: Op2, x: f64, y: f64) -> f64 {
    match o {
        Op2::Add => x + y,
        Op2::Sub => x - y,
        Op2::Mul => x * y,
        Op2::Div => x / y,
        Op2::Idiv => {
            let (p, q) = (a_entero(x), a_entero(y));
            if q == 0 {
                0.0
            } else {
                p.wrapping_div(q) as f64
            }
        }
        Op2::Mod => {
            let (p, q) = (a_entero(x), a_entero(y));
            if q == 0 {
                0.0
            } else {
                p.wrapping_rem(q) as f64
            }
        }
        Op2::Pow => x.powf(y),
        Op2::Atan => {
            let g = x.atan2(y).to_degrees();
            if g < 0.0 {
                g + 360.0
            } else {
                g
            }
        }
        Op2::Lt => b(x < y),
        Op2::Le => b(x <= y),
        Op2::EqN | Op2::EqB => b(x == y),
        Op2::NeN | Op2::NeB => b(x != y),
        Op2::AndB => b(x != 0.0 && y != 0.0),
        Op2::OrB => b(x != 0.0 || y != 0.0),
        Op2::XorB => b((x != 0.0) != (y != 0.0)),
        Op2::AndI => (a_i32(x) & a_i32(y)) as f64,
        Op2::OrI => (a_i32(x) | a_i32(y)) as f64,
        Op2::XorI => (a_i32(x) ^ a_i32(y)) as f64,
        Op2::Shift => {
            let v = a_i32(x) as u32;
            let s = a_entero(y);
            let r = if s >= 32 || s <= -32 {
                0
            } else if s >= 0 {
                v << s
            } else {
                v >> (-s)
            };
            r as i32 as f64
        }
        Op2::ErrPow => {
            let r = x.powf(y);
            b(!r.is_finite() && x.is_finite() && y.is_finite())
        }
        Op2::ErrAtan => b(x == 0.0 && y == 0.0),
    }
}

#[cfg(test)]
mod pruebas_trig {
    use super::*;

    fn ulp(x: f64) -> f64 {
        let x = x.abs().max(f64::MIN_POSITIVE);
        f64::from_bits(x.to_bits() + 1) - x
    }

    struct Azar(u64);
    impl Azar {
        fn sig(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        /// Uniforme en [-1, 1).
        fn unidad(&mut self) -> f64 {
            (self.sig() >> 11) as f64 / (1u64 << 52) as f64 - 1.0
        }
    }

    #[test]
    fn multiplos_de_90_exactos() {
        // Vueltas pequeñas, grandes, y más allá del camino directo (2^50).
        for vueltas in [0.0, 1.0, -1.0, 7.0, -13.0, 1e6, -1e9, 3e12, 1048576.0 * 1048576.0 * 4096.0, -1e17] {
            let b: f64 = vueltas * 360.0;
            for (k, (s, c)) in [(0.0, 1.0), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0)].into_iter().enumerate() {
                let x = b + 90.0 * k as f64;
                if (x - b) != 90.0 * k as f64 {
                    continue; // a esa magnitud los 90 grados ya no se representan
                }
                assert_eq!(seno_grados(x).to_bits(), f64::to_bits(s), "sin {x}");
                assert_eq!(coseno_grados(x).to_bits(), f64::to_bits(c), "cos {x}");
                // Y hacia atrás.
                let x = b - 90.0 * k as f64;
                let s2 = if s == 0.0 { 0.0 } else { -s };
                assert_eq!(seno_grados(x).to_bits(), f64::to_bits(s2), "sin {x}");
                assert_eq!(coseno_grados(x).to_bits(), f64::to_bits(c), "cos {x}");
            }
        }
        assert_eq!(seno_grados(-0.0).to_bits(), 0.0f64.to_bits());
        assert!((seno_grados(30.0) - 0.5).abs() <= 1.2e-16 && (coseno_grados(60.0) - 0.5).abs() <= 1.2e-16);
        assert!(seno_grados(f64::NAN).is_nan() && seno_grados(f64::INFINITY).is_nan() && coseno_grados(f64::NEG_INFINITY).is_nan());
    }

    #[test]
    fn los_polinomios_estan_a_un_ulp_de_la_biblioteca() {
        let mut g = Azar(0x1234_5678_9abc_def1);
        for i in 0..2_000_000 {
            // Todo el intervalo y, cada tres, cerca de cero.
            let y = g.unidad() * std::f64::consts::FRAC_PI_4 * if i % 3 == 0 { 1e-3 } else { 1.0 };
            let (s, c) = (nucleo_seno(y), nucleo_coseno(y));
            assert!((s - y.sin()).abs() <= ulp(s), "sin {y}: {s} frente a {}", y.sin());
            assert!((c - y.cos()).abs() <= ulp(c), "cos {y}: {c} frente a {}", y.cos());
        }
    }

    #[test]
    fn coincide_con_la_definicion_en_cualquier_cuadrante() {
        // La definición pasa el ángulo entero a radianes, y ese redondeo pesa hasta
        // ulp(2 pi) en el resultado: de ahí la tolerancia.
        let mut g = Azar(0xfeed_beef_0bad_cafe);
        for i in 0..2_000_000 {
            let escala = [1.0, 360.0, 721.0, 32000.0, 1e9, 1e15, 1e18][i % 7];
            let x = g.unidad() * escala;
            let r = (x % 360.0).to_radians();
            assert!((seno_grados(x) - r.sin()).abs() <= 1e-15, "sin {x}");
            assert!((coseno_grados(x) - r.cos()).abs() <= 1e-15, "cos {x}");
            // Simetrías exactas.
            assert_eq!(seno_grados(-x).to_bits(), (-seno_grados(x) + 0.0).to_bits());
            assert_eq!(coseno_grados(-x).to_bits(), coseno_grados(x).to_bits());
            if grados_directo(x) {
                assert_eq!(seno_grados(x).to_bits(), seno_grados_directo(x).to_bits());
            }
        }
    }

    #[test]
    fn la_reduccion_es_exacta_en_los_bordes() {
        // Justo alrededor de 180 y de los medios cuadrantes, donde el entero más cercano
        // puede caer a cualquiera de los dos lados.
        for base in [45.0f64, 135.0, 180.0, 225.0, 315.0, 540.0, 16000.0 * 0.3, 360.0 * 12345.0 + 180.0] {
            let mut x = base;
            for _ in 0..200 {
                x = f64::from_bits(x.to_bits() - 1);
            }
            for _ in 0..400 {
                let r = (x % 360.0).to_radians();
                assert!((seno_grados(x) - r.sin()).abs() <= 1e-15, "sin {x}");
                assert!((coseno_grados(x) - r.cos()).abs() <= 1e-15, "cos {x}");
                assert!((seno_grados(-x) + seno_grados(x)).abs() == 0.0);
                x = f64::from_bits(x.to_bits() + 1);
            }
        }
    }
}
