//! Intérprete directo de la pila de PostScript, con enteros de 32 bits, reales y booleanos.
//!
//! Sirve de reserva cuando el programa no se puede compilar (profundidad de pila
//! dinámica, tipos que dependen de una rama...) y de referencia de fuerza bruta en las
//! pruebas. Es independiente del compilador salvo por `ops`, que fija la aritmética.

use super::ops::{self, a_entero, Op1, Op2};
use super::ir::PILA_MAX;
use super::sintaxis::{Item, OpPs};

#[derive(Clone, Copy, Debug)]
pub enum Val {
    Int(i32),
    Real(f64),
    Bool(bool),
}

#[derive(Clone, Copy, Debug)]
enum Ins {
    Num(Val),
    Op(OpPs),
    /// Saca un booleano; si es falso, salta.
    SaltoSiFalso(u32),
    Salto(u32),
}

pub struct Interprete {
    codigo: Vec<Ins>,
}

struct Fallo;

fn aplanar(items: &[Item], out: &mut Vec<Ins>) {
    for it in items {
        match it {
            Item::Num(v, e) => out.push(Ins::Num(if *e { Val::Int(*v as i32) } else { Val::Real(*v) })),
            Item::Op(o) => out.push(Ins::Op(*o)),
            Item::Si(a) => {
                let s = out.len();
                out.push(Ins::SaltoSiFalso(0));
                aplanar(a, out);
                let fin = out.len() as u32;
                out[s] = Ins::SaltoSiFalso(fin);
            }
            Item::SiNo(a, b) => {
                let s = out.len();
                out.push(Ins::SaltoSiFalso(0));
                aplanar(a, out);
                let j = out.len();
                out.push(Ins::Salto(0));
                let otro = out.len() as u32;
                aplanar(b, out);
                let fin = out.len() as u32;
                out[s] = Ins::SaltoSiFalso(otro);
                out[j] = Ins::Salto(fin);
            }
            Item::Proc(_) => unreachable!("procedimiento suelto"),
        }
    }
}

#[inline]
fn entero_o_real(v: f64) -> Val {
    if v >= i32::MIN as f64 && v <= i32::MAX as f64 && v.trunc() == v {
        Val::Int(v as i32)
    } else {
        Val::Real(v)
    }
}

impl Interprete {
    pub fn nuevo(items: &[Item]) -> Interprete {
        let mut codigo = Vec::new();
        aplanar(items, &mut codigo);
        Interprete { codigo }
    }

    /// Ejecuta con las entradas ya recortadas al dominio. Devuelve `false` si hubo error.
    pub fn ejecutar(&self, x: &[f64], y: &mut [f64], p: &mut Vec<Val>) -> bool {
        p.clear();
        for &v in x {
            p.push(Val::Real(v));
        }
        if self.correr(p).is_err() {
            return false;
        }
        let m = y.len();
        if p.len() < m {
            return false;
        }
        let base = p.len() - m;
        for k in 0..m {
            match p[base + k] {
                Val::Int(i) => y[k] = i as f64,
                Val::Real(r) => y[k] = r,
                Val::Bool(_) => return false,
            }
        }
        true
    }

    fn correr(&self, p: &mut Vec<Val>) -> Result<(), Fallo> {
        let c = &self.codigo;
        let mut pc = 0usize;
        while pc < c.len() {
            match c[pc] {
                Ins::Num(v) => p.push(v),
                Ins::Salto(d) => {
                    pc = d as usize;
                    continue;
                }
                Ins::SaltoSiFalso(d) => match p.pop() {
                    Some(Val::Bool(true)) => {}
                    Some(Val::Bool(false)) => {
                        pc = d as usize;
                        continue;
                    }
                    _ => return Err(Fallo),
                },
                Ins::Op(o) => operar(o, p)?,
            }
            if p.len() > PILA_MAX {
                return Err(Fallo);
            }
            pc += 1;
        }
        Ok(())
    }
}

fn num(v: Val) -> Result<f64, Fallo> {
    match v {
        Val::Int(i) => Ok(i as f64),
        Val::Real(r) => Ok(r),
        Val::Bool(_) => Err(Fallo),
    }
}

fn sacar(p: &mut Vec<Val>) -> Result<Val, Fallo> {
    p.pop().ok_or(Fallo)
}

fn sacar_n(p: &mut Vec<Val>) -> Result<f64, Fallo> {
    num(sacar(p)?)
}

/// Operando entero de copy/index/roll (se acepta un real con valor entero).
fn sacar_cuenta(p: &mut Vec<Val>) -> Result<i64, Fallo> {
    let v = sacar_n(p)?;
    if v.trunc() != v || v.abs() > 1e9 {
        return Err(Fallo);
    }
    Ok(v as i64)
}

fn operar(o: OpPs, p: &mut Vec<Val>) -> Result<(), Fallo> {
    use OpPs::*;
    match o {
        Add | Sub | Mul => {
            let b = sacar(p)?;
            let a = sacar(p)?;
            let r = match (a, b) {
                (Val::Int(x), Val::Int(y)) => {
                    let r = match o {
                        Add => x.checked_add(y),
                        Sub => x.checked_sub(y),
                        _ => x.checked_mul(y),
                    };
                    match r {
                        Some(v) => Val::Int(v),
                        None => Val::Real(ops::op2(op_ar(o), x as f64, y as f64)),
                    }
                }
                _ => Val::Real(ops::op2(op_ar(o), num(a)?, num(b)?)),
            };
            p.push(r);
        }
        Div => {
            let b = sacar_n(p)?;
            let a = sacar_n(p)?;
            if b == 0.0 {
                return Err(Fallo);
            }
            p.push(Val::Real(a / b));
        }
        Idiv | Mod => {
            let b = sacar_n(p)?;
            let a = sacar_n(p)?;
            if a_entero(b) == 0 {
                return Err(Fallo);
            }
            let r = ops::op2(if o == Idiv { Op2::Idiv } else { Op2::Mod }, a, b);
            p.push(entero_o_real(r));
        }
        Neg | Abs => {
            let a = sacar(p)?;
            let r = match a {
                Val::Int(x) => {
                    let r = if o == Neg { x.checked_neg() } else { x.checked_abs() };
                    match r {
                        Some(v) => Val::Int(v),
                        None => Val::Real(-(x as f64)),
                    }
                }
                Val::Real(x) => Val::Real(if o == Neg { -x } else { x.abs() }),
                Val::Bool(_) => return Err(Fallo),
            };
            p.push(r);
        }
        Ceiling | Floor | Round | Truncate => {
            let a = sacar(p)?;
            let r = match a {
                Val::Int(x) => Val::Int(x),
                Val::Real(x) => Val::Real(ops::op1(
                    match o {
                        Ceiling => Op1::Ceil,
                        Floor => Op1::Floor,
                        Round => Op1::Round,
                        _ => Op1::Trunc,
                    },
                    x,
                )),
                Val::Bool(_) => return Err(Fallo),
            };
            p.push(r);
        }
        Cvi => {
            let a = sacar_n(p)?;
            p.push(entero_o_real(a.trunc()));
        }
        Cvr => {
            let a = sacar_n(p)?;
            p.push(Val::Real(a));
        }
        Sqrt => {
            let a = sacar_n(p)?;
            if a < 0.0 {
                return Err(Fallo);
            }
            p.push(Val::Real(a.sqrt()));
        }
        Ln | Log => {
            let a = sacar_n(p)?;
            if a <= 0.0 {
                return Err(Fallo);
            }
            p.push(Val::Real(ops::op1(if o == Ln { Op1::Ln } else { Op1::Log }, a)));
        }
        Sin | Cos => {
            let a = sacar_n(p)?;
            p.push(Val::Real(ops::op1(if o == Sin { Op1::Sin } else { Op1::Cos }, a)));
        }
        Exp => {
            let b = sacar_n(p)?;
            let a = sacar_n(p)?;
            if ops::op2(Op2::ErrPow, a, b) != 0.0 {
                return Err(Fallo);
            }
            p.push(Val::Real(a.powf(b)));
        }
        Atan => {
            let b = sacar_n(p)?;
            let a = sacar_n(p)?;
            if a == 0.0 && b == 0.0 {
                return Err(Fallo);
            }
            p.push(Val::Real(ops::op2(Op2::Atan, a, b)));
        }
        Lt | Le | Gt | Ge => {
            let b = sacar_n(p)?;
            let a = sacar_n(p)?;
            let r = match o {
                Lt => a < b,
                Le => a <= b,
                Gt => a > b,
                _ => a >= b,
            };
            p.push(Val::Bool(r));
        }
        Eq | Ne => {
            let b = sacar(p)?;
            let a = sacar(p)?;
            let igual = match (a, b) {
                (Val::Bool(x), Val::Bool(y)) => x == y,
                (Val::Bool(_), _) | (_, Val::Bool(_)) => false,
                _ => num(a)? == num(b)?,
            };
            p.push(Val::Bool(if o == Eq { igual } else { !igual }));
        }
        And | Or | Xor => {
            let b = sacar(p)?;
            let a = sacar(p)?;
            let r = match (a, b) {
                (Val::Bool(x), Val::Bool(y)) => Val::Bool(match o {
                    And => x && y,
                    Or => x || y,
                    _ => x != y,
                }),
                (Val::Bool(_), _) | (_, Val::Bool(_)) => return Err(Fallo),
                _ => Val::Int(ops::op2(
                    match o {
                        And => Op2::AndI,
                        Or => Op2::OrI,
                        _ => Op2::XorI,
                    },
                    num(a)?,
                    num(b)?,
                ) as i32),
            };
            p.push(r);
        }
        Not => {
            let a = sacar(p)?;
            p.push(match a {
                Val::Bool(x) => Val::Bool(!x),
                v => Val::Int(ops::op1(Op1::NotI, num(v)?) as i32),
            });
        }
        Bitshift => {
            let b = sacar_n(p)?;
            let a = sacar_n(p)?;
            p.push(Val::Int(ops::op2(Op2::Shift, a, b) as i32));
        }
        True => p.push(Val::Bool(true)),
        False => p.push(Val::Bool(false)),
        Dup => {
            let a = *p.last().ok_or(Fallo)?;
            p.push(a);
        }
        Exch => {
            let n = p.len();
            if n < 2 {
                return Err(Fallo);
            }
            p.swap(n - 1, n - 2);
        }
        Pop => {
            sacar(p)?;
        }
        Copy => {
            let k = sacar_cuenta(p)?;
            let n = p.len() as i64;
            if k < 0 || k > n {
                return Err(Fallo);
            }
            let ini = (n - k) as usize;
            p.extend_from_within(ini..);
        }
        Index => {
            let k = sacar_cuenta(p)?;
            let n = p.len() as i64;
            if k < 0 || k >= n {
                return Err(Fallo);
            }
            let v = p[(n - 1 - k) as usize];
            p.push(v);
        }
        Roll => {
            let j = sacar_cuenta(p)?;
            let k = sacar_cuenta(p)?;
            let n = p.len() as i64;
            if k < 0 || k > n {
                return Err(Fallo);
            }
            if k > 0 {
                let s = j.rem_euclid(k) as usize;
                let ini = (n - k) as usize;
                p[ini..].rotate_right(s);
            }
        }
    }
    Ok(())
}

fn op_ar(o: OpPs) -> Op2 {
    match o {
        OpPs::Add => Op2::Add,
        OpPs::Sub => Op2::Sub,
        _ => Op2::Mul,
    }
}
