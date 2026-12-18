//! Analizador del lenguaje de las funciones tipo 4 (subconjunto de PostScript).

use crate::Error;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum OpPs {
    Abs,
    Add,
    Atan,
    Ceiling,
    Cos,
    Cvi,
    Cvr,
    Div,
    Exp,
    Floor,
    Idiv,
    Ln,
    Log,
    Mod,
    Mul,
    Neg,
    Round,
    Sin,
    Sqrt,
    Sub,
    Truncate,
    And,
    Bitshift,
    Eq,
    False,
    Ge,
    Gt,
    Le,
    Lt,
    Ne,
    Not,
    Or,
    True,
    Xor,
    Copy,
    Dup,
    Exch,
    Index,
    Pop,
    Roll,
}

#[derive(Clone, Debug)]
pub enum Item {
    /// Número; el booleano dice si se escribió como entero.
    Num(f64, bool),
    Op(OpPs),
    Si(Vec<Item>),
    SiNo(Vec<Item>, Vec<Item>),
    /// Procedimiento todavía sin `if`/`ifelse` (solo durante el análisis).
    Proc(Vec<Item>),
}

impl Hash for Item {
    fn hash<H: Hasher>(&self, h: &mut H) {
        match self {
            Item::Num(v, e) => {
                0u8.hash(h);
                v.to_bits().hash(h);
                e.hash(h);
            }
            Item::Op(o) => {
                1u8.hash(h);
                o.hash(h);
            }
            Item::Si(a) => {
                2u8.hash(h);
                a.hash(h);
            }
            Item::SiNo(a, b) => {
                3u8.hash(h);
                a.hash(h);
                b.hash(h);
            }
            Item::Proc(a) => {
                4u8.hash(h);
                a.hash(h);
            }
        }
    }
}

impl PartialEq for Item {
    fn eq(&self, o: &Item) -> bool {
        match (self, o) {
            (Item::Num(a, x), Item::Num(b, y)) => a.to_bits() == b.to_bits() && x == y,
            (Item::Op(a), Item::Op(b)) => a == b,
            (Item::Si(a), Item::Si(b)) => a == b,
            (Item::SiNo(a, c), Item::SiNo(b, d)) => a == b && c == d,
            (Item::Proc(a), Item::Proc(b)) => a == b,
            _ => false,
        }
    }
}
impl Eq for Item {}

/// Profundidad máxima de anidamiento de procedimientos.
pub const ANIDAMIENTO_MAX: usize = 200;

fn operador(t: &[u8]) -> Option<OpPs> {
    use OpPs::*;
    Some(match t {
        b"abs" => Abs,
        b"add" => Add,
        b"atan" => Atan,
        b"ceiling" => Ceiling,
        b"cos" => Cos,
        b"cvi" => Cvi,
        b"cvr" => Cvr,
        b"div" => Div,
        b"exp" => Exp,
        b"floor" => Floor,
        b"idiv" => Idiv,
        b"ln" => Ln,
        b"log" => Log,
        b"mod" => Mod,
        b"mul" => Mul,
        b"neg" => Neg,
        b"round" => Round,
        b"sin" => Sin,
        b"sqrt" => Sqrt,
        b"sub" => Sub,
        b"truncate" => Truncate,
        b"and" => And,
        b"bitshift" => Bitshift,
        b"eq" => Eq,
        b"false" => False,
        b"ge" => Ge,
        b"gt" => Gt,
        b"le" => Le,
        b"lt" => Lt,
        b"ne" => Ne,
        b"not" => Not,
        b"or" => Or,
        b"true" => True,
        b"xor" => Xor,
        b"copy" => Copy,
        b"dup" => Dup,
        b"exch" => Exch,
        b"index" => Index,
        b"pop" => Pop,
        b"roll" => Roll,
        _ => return None,
    })
}

/// Número de PostScript: entero, real o con base (`16#FF`).
fn numero(t: &[u8]) -> Option<(f64, bool)> {
    let s = std::str::from_utf8(t).ok()?;
    let (signo, cuerpo) = match s.as_bytes().first()? {
        b'+' => (1i64, &s[1..]),
        b'-' => (-1i64, &s[1..]),
        _ => (1i64, s),
    };
    if cuerpo.is_empty() {
        return None;
    }
    if cuerpo.bytes().all(|c| c.is_ascii_digit()) {
        // Entero; si no cabe en 32 bits, PostScript lo lee como real.
        let v: f64 = s.parse().ok()?;
        let entero = v >= i32::MIN as f64 && v <= i32::MAX as f64;
        return Some((v, entero));
    }
    if let Some(p) = cuerpo.find('#') {
        if signo < 0 || s.starts_with('+') {
            return None;
        }
        let base: u32 = cuerpo[..p].parse().ok()?;
        if !(2..=36).contains(&base) {
            return None;
        }
        let v = u64::from_str_radix(&cuerpo[p + 1..], base).ok()?;
        // Con base, el valor se interpreta como entero de 32 bits sin signo.
        return Some(((v as u32) as i32 as f64, true));
    }
    let primero = cuerpo.as_bytes()[0];
    if !(primero.is_ascii_digit() || primero == b'.') {
        return None;
    }
    if !cuerpo.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-')) {
        return None;
    }
    let v: f64 = s.parse().ok()?;
    Some((v, false))
}

fn espacio(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n' | 0x0c | 0)
}

fn delimitador(c: u8) -> bool {
    espacio(c) || matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

/// Analiza el programa entero (`{ ... }`) y devuelve el cuerpo del procedimiento exterior.
pub fn analizar(codigo: &[u8]) -> Result<Vec<Item>, Error> {
    let mut pila: Vec<Vec<Item>> = Vec::new();
    let mut fuera: Option<Vec<Item>> = None;
    let mut i = 0;
    let n = codigo.len();
    let mal = |m: &str| Error::Sintaxis(m.to_string());
    while i < n {
        let c = codigo[i];
        if espacio(c) {
            i += 1;
            continue;
        }
        if c == b'%' {
            while i < n && codigo[i] != b'\n' && codigo[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if fuera.is_some() {
            return Err(mal("contenido tras el procedimiento"));
        }
        if c == b'{' {
            if pila.len() >= ANIDAMIENTO_MAX {
                return Err(mal("anidamiento excesivo"));
            }
            pila.push(Vec::new());
            i += 1;
            continue;
        }
        if c == b'}' {
            let p = pila.pop().ok_or_else(|| mal("'}' sin pareja"))?;
            if p.iter().any(|x| matches!(x, Item::Proc(_))) {
                return Err(mal("procedimiento suelto sin if/ifelse"));
            }
            match pila.last_mut() {
                Some(padre) => padre.push(Item::Proc(p)),
                None => fuera = Some(p),
            }
            i += 1;
            continue;
        }
        if delimitador(c) {
            return Err(mal("carácter no admitido en una función tipo 4"));
        }
        let ini = i;
        while i < n && !delimitador(codigo[i]) {
            i += 1;
        }
        let t = &codigo[ini..i];
        let cur = pila.last_mut().ok_or_else(|| mal("código fuera de '{ }'"))?;
        if t == b"if" {
            match cur.pop() {
                Some(Item::Proc(p)) => cur.push(Item::Si(p)),
                _ => return Err(mal("'if' sin procedimiento")),
            }
        } else if t == b"ifelse" {
            let b2 = cur.pop();
            let b1 = cur.pop();
            match (b1, b2) {
                (Some(Item::Proc(a)), Some(Item::Proc(b))) => cur.push(Item::SiNo(a, b)),
                _ => return Err(mal("'ifelse' sin dos procedimientos")),
            }
        } else if let Some(o) = operador(t) {
            cur.push(Item::Op(o));
        } else if let Some((v, e)) = numero(t) {
            cur.push(Item::Num(v, e));
        } else {
            return Err(Error::Sintaxis(format!("operador desconocido: {}", String::from_utf8_lossy(t))));
        }
    }
    if !pila.is_empty() {
        return Err(mal("falta '}'"));
    }
    fuera.ok_or_else(|| mal("programa vacío"))
}
