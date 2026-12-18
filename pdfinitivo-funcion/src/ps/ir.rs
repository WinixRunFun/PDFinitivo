//! Representación intermedia: un grafo acíclico de expresiones con *hash-consing*
//! (cada expresión existe una sola vez, lo que da CSE gratis) y la ejecución simbólica
//! de la pila de PostScript sobre él.
//!
//! Canonicalización (siempre exacta bit a bit en IEEE 754):
//! - operandos de operaciones conmutativas ordenados por id;
//! - `a b gt` → `b a lt`, `a b ge` → `b a le`;
//! - `a (-b) add` → `a b sub`, `a (-b) sub` → `a b add`, `--x` → `x`;
//! - `x 1 mul` → `x`, `x -0.0 add` → `x`, `x 0 sub` → `x`;
//! - plegado de constantes con la misma aritmética que el intérprete;
//! - selecciones: condición constante, ramas iguales, selecciones anidadas con la misma condición.

use super::ops::{self, Op1, Op2};
use super::sintaxis::{Item, OpPs};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

pub type Id = u32;

/// Profundidad máxima de la pila (la especificación garantiza 100); pasarla es un error,
/// igual en el intérprete.
pub const PILA_MAX: usize = 1000;

/// Hasher sencillo y rápido (estilo FxHash) para las tablas internas.
#[derive(Default, Clone, Copy)]
pub struct Fx(u64);
impl Hasher for Fx {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for c in bytes.chunks(8) {
            let mut b = [0u8; 8];
            b[..c.len()].copy_from_slice(c);
            self.write_u64(u64::from_le_bytes(b));
        }
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(i as u64)
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.write_u64(i as u64)
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64)
    }
}
pub type FxMapa<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ty {
    N,
    B,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Nodo {
    Const(u64, Ty),
    /// Entrada de la función (ya recortada al dominio).
    Entrada(u32),
    /// Ranura de estado de un bloque o de un bucle (0 = indicador de error, 1.. = pila).
    Ranura(u32, Ty),
    Op1(Op1, Id),
    Op2(Op2, Id, Id),
    Sel(Id, Id, Id),
    /// Valor de la ranura `1` a la salida del bucle `0`.
    SalidaBucle(u32, u32),
}

pub struct Dag {
    pub nodos: Vec<Nodo>,
    pub tipos: Vec<Ty>,
    mapa: FxMapa<Nodo, Id>,
}

impl Dag {
    pub fn nuevo() -> Dag {
        Dag { nodos: Vec::new(), tipos: Vec::new(), mapa: FxMapa::default() }
    }

    pub fn ty(&self, i: Id) -> Ty {
        self.tipos[i as usize]
    }

    pub fn nodo(&self, i: Id) -> Nodo {
        self.nodos[i as usize]
    }

    fn intern(&mut self, n: Nodo, t: Ty) -> Id {
        if let Some(&i) = self.mapa.get(&n) {
            return i;
        }
        let i = self.nodos.len() as Id;
        self.nodos.push(n);
        self.tipos.push(t);
        self.mapa.insert(n, i);
        i
    }

    pub fn c(&mut self, v: f64) -> Id {
        self.intern(Nodo::Const(v.to_bits(), Ty::N), Ty::N)
    }

    pub fn cb(&mut self, v: bool) -> Id {
        self.intern(Nodo::Const(if v { 1f64 } else { 0f64 }.to_bits(), Ty::B), Ty::B)
    }

    pub fn entrada(&mut self, i: u32) -> Id {
        self.intern(Nodo::Entrada(i), Ty::N)
    }

    pub fn ranura(&mut self, i: u32, t: Ty) -> Id {
        self.intern(Nodo::Ranura(i, t), t)
    }

    pub fn salida_bucle(&mut self, b: u32, k: u32, t: Ty) -> Id {
        self.intern(Nodo::SalidaBucle(b, k), t)
    }

    pub fn constante(&self, i: Id) -> Option<f64> {
        match self.nodos[i as usize] {
            Nodo::Const(b, _) => Some(f64::from_bits(b)),
            _ => None,
        }
    }

    fn es_const(&self, i: Id, v: f64) -> bool {
        self.constante(i).is_some_and(|x| x.to_bits() == v.to_bits())
    }

    pub fn op1(&mut self, o: Op1, a: Id) -> Id {
        let t = match o {
            Op1::NotB | Op1::ErrRaiz | Op1::ErrLog | Op1::ErrEntero => Ty::B,
            _ => Ty::N,
        };
        if let Some(x) = self.constante(a) {
            let r = ops::op1(o, x);
            return if t == Ty::B { self.cb(r != 0.0) } else { self.c(r) };
        }
        match (o, self.nodo(a)) {
            (Op1::Neg, Nodo::Op1(Op1::Neg, x)) => return x,
            (Op1::NotB, Nodo::Op1(Op1::NotB, x)) => return x,
            (Op1::Copia, _) => return a,
            _ => {}
        }
        self.intern(Nodo::Op1(o, a), t)
    }

    pub fn op2(&mut self, o: Op2, mut a: Id, mut b: Id) -> Id {
        let t = match o {
            Op2::Lt | Op2::Le | Op2::EqN | Op2::NeN | Op2::EqB | Op2::NeB | Op2::AndB | Op2::OrB | Op2::XorB | Op2::ErrPow | Op2::ErrAtan => Ty::B,
            _ => Ty::N,
        };
        if let (Some(x), Some(y)) = (self.constante(a), self.constante(b)) {
            let r = ops::op2(o, x, y);
            return if t == Ty::B { self.cb(r != 0.0) } else { self.c(r) };
        }
        if o.conmutativa() && a > b {
            std::mem::swap(&mut a, &mut b);
        }
        match o {
            Op2::Add => {
                if let Nodo::Op1(Op1::Neg, y) = self.nodo(b) {
                    return self.op2(Op2::Sub, a, y);
                }
                if let Nodo::Op1(Op1::Neg, y) = self.nodo(a) {
                    return self.op2(Op2::Sub, b, y);
                }
                if self.es_const(b, -0.0) {
                    return a;
                }
                if self.es_const(a, -0.0) {
                    return b;
                }
            }
            Op2::Sub => {
                if let Nodo::Op1(Op1::Neg, y) = self.nodo(b) {
                    return self.op2(Op2::Add, a, y);
                }
                if self.es_const(b, 0.0) {
                    return a;
                }
            }
            Op2::Mul => {
                if self.es_const(b, 1.0) {
                    return a;
                }
                if self.es_const(a, 1.0) {
                    return b;
                }
            }
            Op2::AndB => {
                for (x, y) in [(a, b), (b, a)] {
                    match self.constante(x) {
                        Some(v) if v != 0.0 => return y,
                        Some(_) => return x,
                        None => {}
                    }
                }
                if a == b {
                    return a;
                }
            }
            Op2::OrB => {
                for (x, y) in [(a, b), (b, a)] {
                    match self.constante(x) {
                        Some(v) if v != 0.0 => return x,
                        Some(_) => return y,
                        None => {}
                    }
                }
                if a == b {
                    return a;
                }
            }
            _ => {}
        }
        self.intern(Nodo::Op2(o, a, b), t)
    }

    pub fn sel(&mut self, c: Id, a: Id, b: Id) -> Id {
        if let Some(v) = self.constante(c) {
            return if v != 0.0 { a } else { b };
        }
        if a == b {
            return a;
        }
        if let Nodo::Op1(Op1::NotB, d) = self.nodo(c) {
            return self.sel(d, b, a);
        }
        if let Nodo::Sel(d, x, _) = self.nodo(a) {
            if d == c {
                return self.sel(c, x, b);
            }
        }
        if let Nodo::Sel(d, _, y) = self.nodo(b) {
            if d == c {
                return self.sel(c, a, y);
            }
        }
        let t = self.ty(a);
        if t == Ty::B {
            match (self.constante(a), self.constante(b)) {
                (Some(x), Some(_)) if x != 0.0 => return c,
                (Some(_), Some(_)) => return self.op1(Op1::NotB, c),
                _ => {}
            }
        }
        self.intern(Nodo::Sel(c, a, b), t)
    }

    /// Hijos de un nodo.
    pub fn hijos(&self, i: Id, f: &mut impl FnMut(Id)) {
        match self.nodos[i as usize] {
            Nodo::Op1(_, a) => f(a),
            Nodo::Op2(_, a, b) => {
                f(a);
                f(b)
            }
            Nodo::Sel(c, a, b) => {
                f(c);
                f(a);
                f(b)
            }
            _ => {}
        }
    }
}

/// El programa necesita información que solo existe al ejecutarlo (profundidad de pila
/// o tipos que dependen de los datos): se recurre al intérprete.
#[derive(Debug)]
pub struct Dinamico;

/// Estado simbólico: la pila y el indicador de error como nodos del grafo.
#[derive(Clone)]
pub struct Estado {
    pub pila: Vec<Id>,
    pub err: Id,
    /// Error seguro: lo que siga no importa.
    pub abortado: bool,
}

pub struct Simb<'d> {
    pub dag: &'d mut Dag,
}

impl<'d> Simb<'d> {
    fn abortar(&mut self, e: &mut Estado) {
        e.err = self.dag.cb(true);
        e.abortado = true;
    }

    fn fallo_si(&mut self, e: &mut Estado, cond: Id) {
        e.err = self.dag.op2(Op2::OrB, e.err, cond);
        if self.dag.constante(e.err).is_some_and(|v| v != 0.0) {
            e.abortado = true;
        }
    }

    pub fn ejecutar(&mut self, items: &[Item], e: &mut Estado) -> Result<(), Dinamico> {
        for it in items {
            if e.pila.len() > PILA_MAX {
                self.abortar(e);
            }
            if e.abortado {
                return Ok(());
            }
            match it {
                Item::Num(v, _) => {
                    let n = self.dag.c(*v);
                    e.pila.push(n);
                }
                Item::Op(o) => self.operar(*o, e)?,
                Item::Si(cuerpo) => {
                    let Some(c) = self.cond(e) else { continue };
                    match self.dag.constante(c) {
                        Some(v) if v != 0.0 => self.ejecutar(cuerpo, e)?,
                        Some(_) => {}
                        None => {
                            let mut e1 = e.clone();
                            self.ejecutar(cuerpo, &mut e1)?;
                            let e0 = e.clone();
                            *e = self.unir(c, e1, e0)?;
                        }
                    }
                }
                Item::SiNo(a, b) => {
                    let Some(c) = self.cond(e) else { continue };
                    match self.dag.constante(c) {
                        Some(v) if v != 0.0 => self.ejecutar(a, e)?,
                        Some(_) => self.ejecutar(b, e)?,
                        None => {
                            let mut e1 = e.clone();
                            self.ejecutar(a, &mut e1)?;
                            let mut e0 = e.clone();
                            self.ejecutar(b, &mut e0)?;
                            *e = self.unir(c, e1, e0)?;
                        }
                    }
                }
                Item::Proc(_) => unreachable!(),
            }
        }
        if e.pila.len() > PILA_MAX {
            self.abortar(e);
        }
        Ok(())
    }

    /// Saca la condición de un `if`; si no es booleana, error seguro.
    fn cond(&mut self, e: &mut Estado) -> Option<Id> {
        match e.pila.pop() {
            Some(c) if self.dag.ty(c) == Ty::B => Some(c),
            _ => {
                self.abortar(e);
                None
            }
        }
    }

    /// Une las dos ramas de una condición: cada ranura pasa a ser una selección.
    fn unir(&mut self, c: Id, si: Estado, no: Estado) -> Result<Estado, Dinamico> {
        let t = self.dag.cb(true);
        match (si.abortado, no.abortado) {
            (true, true) => Ok(Estado { pila: no.pila, err: t, abortado: true }),
            (true, false) => {
                let err = self.dag.sel(c, t, no.err);
                Ok(Estado { pila: no.pila, err, abortado: false })
            }
            (false, true) => {
                let err = self.dag.sel(c, si.err, t);
                Ok(Estado { pila: si.pila, err, abortado: false })
            }
            (false, false) => {
                if si.pila.len() != no.pila.len() {
                    return Err(Dinamico);
                }
                let mut pila = Vec::with_capacity(si.pila.len());
                for (&a, &b) in si.pila.iter().zip(&no.pila) {
                    if a != b && self.dag.ty(a) != self.dag.ty(b) {
                        return Err(Dinamico);
                    }
                    pila.push(self.dag.sel(c, a, b));
                }
                let err = self.dag.sel(c, si.err, no.err);
                Ok(Estado { pila, err, abortado: false })
            }
        }
    }

    fn operar(&mut self, o: OpPs, e: &mut Estado) -> Result<(), Dinamico> {
        use OpPs::*;
        let aridad = match o {
            True | False => 0,
            Abs | Ceiling | Cos | Cvi | Cvr | Floor | Ln | Log | Neg | Round | Sin | Sqrt | Truncate | Not | Dup | Pop | Copy | Index => 1,
            _ => 2,
        };
        if e.pila.len() < aridad {
            self.abortar(e);
            return Ok(());
        }
        let d = &mut *self.dag;
        // Comprobación de tipos: operadores numéricos.
        let numericos = !matches!(o, Eq | Ne | And | Or | Xor | Not | True | False | Dup | Pop | Exch | Copy | Index | Roll);
        if numericos {
            let n = e.pila.len();
            if e.pila[n - aridad..].iter().any(|&x| d.ty(x) != Ty::N) {
                self.abortar(e);
                return Ok(());
            }
        }
        let p = &mut e.pila;
        macro_rules! un {
            ($op:expr) => {{
                let a = p.pop().unwrap();
                let r = d.op1($op, a);
                p.push(r);
            }};
        }
        macro_rules! bin {
            ($op:expr) => {{
                let b = p.pop().unwrap();
                let a = p.pop().unwrap();
                let r = d.op2($op, a, b);
                p.push(r);
            }};
        }
        match o {
            Abs => un!(Op1::Abs),
            Neg => un!(Op1::Neg),
            Ceiling => un!(Op1::Ceil),
            Floor => un!(Op1::Floor),
            Round => un!(Op1::Round),
            Truncate | Cvi => un!(Op1::Trunc),
            Cvr => {}
            Cos => un!(Op1::Cos),
            Sin => un!(Op1::Sin),
            Add => bin!(Op2::Add),
            Sub => bin!(Op2::Sub),
            Mul => bin!(Op2::Mul),
            Atan => {
                let b = p.pop().unwrap();
                let a = p.pop().unwrap();
                let r = d.op2(Op2::Atan, a, b);
                let f = d.op2(Op2::ErrAtan, a, b);
                p.push(r);
                self.fallo_si(e, f);
            }
            Exp => {
                let b = p.pop().unwrap();
                let a = p.pop().unwrap();
                let r = d.op2(Op2::Pow, a, b);
                let f = d.op2(Op2::ErrPow, a, b);
                p.push(r);
                self.fallo_si(e, f);
            }
            Div => {
                let b = p.pop().unwrap();
                let a = p.pop().unwrap();
                let r = d.op2(Op2::Div, a, b);
                let cero = d.c(0.0);
                let f = d.op2(Op2::EqN, b, cero);
                p.push(r);
                self.fallo_si(e, f);
            }
            Idiv | Mod => {
                let b = p.pop().unwrap();
                let a = p.pop().unwrap();
                let r = d.op2(if o == Idiv { Op2::Idiv } else { Op2::Mod }, a, b);
                let f = d.op1(Op1::ErrEntero, b);
                p.push(r);
                self.fallo_si(e, f);
            }
            Sqrt => {
                let a = p.pop().unwrap();
                let r = d.op1(Op1::Sqrt, a);
                let f = d.op1(Op1::ErrRaiz, a);
                p.push(r);
                self.fallo_si(e, f);
            }
            Ln | Log => {
                let a = p.pop().unwrap();
                let r = d.op1(if o == Ln { Op1::Ln } else { Op1::Log }, a);
                let f = d.op1(Op1::ErrLog, a);
                p.push(r);
                self.fallo_si(e, f);
            }
            Lt => bin!(Op2::Lt),
            Le => bin!(Op2::Le),
            Gt | Ge => {
                let b = p.pop().unwrap();
                let a = p.pop().unwrap();
                let r = d.op2(if o == Gt { Op2::Lt } else { Op2::Le }, b, a);
                p.push(r);
            }
            Bitshift => bin!(Op2::Shift),
            Eq | Ne => {
                let b = p.pop().unwrap();
                let a = p.pop().unwrap();
                let r = match (d.ty(a), d.ty(b)) {
                    (Ty::N, Ty::N) => d.op2(if o == Eq { Op2::EqN } else { Op2::NeN }, a, b),
                    (Ty::B, Ty::B) => d.op2(if o == Eq { Op2::EqB } else { Op2::NeB }, a, b),
                    _ => d.cb(o == Ne),
                };
                p.push(r);
            }
            And | Or | Xor => {
                let b = p.pop().unwrap();
                let a = p.pop().unwrap();
                let op = match (d.ty(a), d.ty(b), o) {
                    (Ty::B, Ty::B, And) => Op2::AndB,
                    (Ty::B, Ty::B, Or) => Op2::OrB,
                    (Ty::B, Ty::B, _) => Op2::XorB,
                    (Ty::N, Ty::N, And) => Op2::AndI,
                    (Ty::N, Ty::N, Or) => Op2::OrI,
                    (Ty::N, Ty::N, _) => Op2::XorI,
                    _ => {
                        self.abortar(e);
                        return Ok(());
                    }
                };
                let r = d.op2(op, a, b);
                p.push(r);
            }
            Not => {
                let a = p.pop().unwrap();
                let r = if d.ty(a) == Ty::B { d.op1(Op1::NotB, a) } else { d.op1(Op1::NotI, a) };
                p.push(r);
            }
            True => {
                let r = d.cb(true);
                p.push(r)
            }
            False => {
                let r = d.cb(false);
                p.push(r)
            }
            Dup => {
                let a = *p.last().unwrap();
                p.push(a);
            }
            Pop => {
                p.pop();
            }
            Exch => {
                let n = p.len();
                p.swap(n - 1, n - 2);
            }
            Copy | Index => {
                let k = p.pop().unwrap();
                let k = match cuenta(d, k)? {
                    Some(k) => k,
                    None => {
                        self.abortar(e);
                        return Ok(());
                    }
                };
                let n = e.pila.len() as i64;
                if o == Copy {
                    if k < 0 || k > n {
                        self.abortar(e);
                        return Ok(());
                    }
                    let ini = (n - k) as usize;
                    e.pila.extend_from_within(ini..);
                } else {
                    if k < 0 || k >= n {
                        self.abortar(e);
                        return Ok(());
                    }
                    let v = e.pila[(n - 1 - k) as usize];
                    e.pila.push(v);
                }
            }
            Roll => {
                let j = p.pop().unwrap();
                let k = p.pop().unwrap();
                let (j, k) = match (cuenta(d, j)?, cuenta(d, k)?) {
                    (Some(j), Some(k)) => (j, k),
                    _ => {
                        self.abortar(e);
                        return Ok(());
                    }
                };
                let n = e.pila.len() as i64;
                if k < 0 || k > n {
                    self.abortar(e);
                    return Ok(());
                }
                if k > 0 {
                    let s = j.rem_euclid(k) as usize;
                    let ini = (n - k) as usize;
                    e.pila[ini..].rotate_right(s);
                }
            }
        }
        Ok(())
    }
}

/// Operando de copy/index/roll: constante entera. `Ok(None)` = error seguro (tipo o valor);
/// `Err` = depende de los datos.
fn cuenta(d: &Dag, k: Id) -> Result<Option<i64>, Dinamico> {
    if d.ty(k) != Ty::N {
        return Ok(None);
    }
    match d.constante(k) {
        Some(v) if v.trunc() == v && v.abs() <= 1e9 => Ok(Some(v as i64)),
        Some(_) => Ok(None),
        None => Err(Dinamico),
    }
}
