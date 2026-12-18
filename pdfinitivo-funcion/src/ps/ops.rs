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

#[inline]
pub fn seno_grados(x: f64) -> f64 {
    let r = x % 360.0;
    if r == 0.0 || r == 180.0 || r == -180.0 {
        return 0.0;
    }
    r.to_radians().sin()
}

#[inline]
pub fn coseno_grados(x: f64) -> f64 {
    let r = x % 360.0;
    if r == 90.0 || r == 270.0 || r == -90.0 || r == -270.0 {
        return 0.0;
    }
    r.to_radians().cos()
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
