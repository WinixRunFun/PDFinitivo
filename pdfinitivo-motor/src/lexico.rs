//! Léxico y analizador de objetos PDF (ISO 32000-1 §7.2–7.3), tolerante con ficheros sucios.

use crate::objetos::*;
use std::sync::Arc;

#[inline(always)]
pub fn es_blanco(c: u8) -> bool {
    matches!(c, b' ' | b'\n' | b'\r' | b'\t' | 0x0c | 0)
}
#[inline(always)]
pub fn es_delim(c: u8) -> bool {
    matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}
#[inline(always)]
pub fn es_regular(c: u8) -> bool {
    !es_blanco(c) && !es_delim(c)
}

/// Clase de carácter precalculada: 0 regular, 1 blanco, 2 delimitador.
pub static CLASE: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let c = i as u8;
        t[i] = if matches!(c, b' ' | b'\n' | b'\r' | b'\t' | 0x0c | 0) {
            1
        } else if matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%') {
            2
        } else {
            0
        };
        i += 1;
    }
    t
};

pub struct Lexico<'a> {
    pub d: &'a [u8],
    pub p: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Token<'a> {
    Entero(i64),
    Real(f64),
    Palabra(&'a [u8]),
    Nombre(Nombre),
    Cadena(Vec<u8>),
    AbreLista,
    CierraLista,
    AbreDic,
    CierraDic,
    AbreLlave,
    CierraLlave,
    Fin,
}

/// Interpreta un número PDF. Acepta `+.5`, `-3.`, `4`, y basura como `--5` (como hacen los lectores).
#[inline]
pub fn numero(t: &[u8]) -> Option<Token<'static>> {
    let mut i = 0;
    let mut neg = false;
    while i < t.len() && (t[i] == b'-' || t[i] == b'+') {
        if t[i] == b'-' {
            neg = !neg;
        }
        i += 1;
    }
    if i == t.len() {
        return if i > 0 { Some(Token::Entero(0)) } else { None };
    }
    let mut ent: i64 = 0;
    let mut digitos = 0;
    let ini = i;
    while i < t.len() && t[i].is_ascii_digit() {
        ent = ent.wrapping_mul(10).wrapping_add((t[i] - b'0') as i64);
        i += 1;
        digitos += 1;
    }
    if i == t.len() {
        if digitos == 0 {
            return None;
        }
        if digitos > 18 {
            // Demasiado grande para un entero: real.
            let v: f64 = std::str::from_utf8(&t[ini..]).ok()?.parse().ok()?;
            return Some(Token::Real(if neg { -v } else { v }));
        }
        return Some(Token::Entero(if neg { -ent } else { ent }));
    }
    if t[i] != b'.' {
        // 1e5 no es sintaxis PDF, pero algunos generadores lo escriben.
        if digitos > 0 && (t[i] == b'e' || t[i] == b'E') {
            let v: f64 = std::str::from_utf8(&t[ini..]).ok()?.parse().ok()?;
            return Some(Token::Real(if neg { -v } else { v }));
        }
        return None;
    }
    i += 1;
    let mut frac: u64 = 0;
    let mut nf = 0i32;
    let fi = i;
    while i < t.len() && t[i].is_ascii_digit() {
        if nf < 18 {
            frac = frac * 10 + (t[i] - b'0') as u64;
            nf += 1;
        }
        i += 1;
    }
    if digitos == 0 && i == fi {
        return None;
    }
    if i != t.len() {
        if t[i] == b'e' || t[i] == b'E' {
            let v: f64 = std::str::from_utf8(&t[ini..]).ok()?.parse().ok()?;
            return Some(Token::Real(if neg { -v } else { v }));
        }
        // Basura tras el número: nos quedamos con lo leído.
    }
    let v = if digitos <= 15 && nf <= 15 {
        // Exacto: entero y fracción caben en f64 sin error, y una sola división redondea bien.
        ent as f64 + frac as f64 / POT10[nf as usize]
    } else {
        let fin = i.min(t.len());
        std::str::from_utf8(&t[ini..fin]).ok().and_then(|s| s.parse::<f64>().ok()).unwrap_or(ent as f64)
    };
    Some(Token::Real(if neg { -v } else { v }))
}

pub static POT10: [f64; 19] = [
    1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18,
];

/// Valor hexadecimal de un dígito, o 255.
#[inline]
pub fn hex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 255,
    }
}

impl<'a> Lexico<'a> {
    pub fn new(d: &'a [u8], p: usize) -> Self {
        Lexico { d, p }
    }

    #[inline]
    pub fn saltar_blancos(&mut self) {
        let d = self.d;
        let mut p = self.p;
        while p < d.len() {
            let c = d[p];
            if CLASE[c as usize] == 1 {
                p += 1;
            } else if c == b'%' {
                while p < d.len() && d[p] != b'\n' && d[p] != b'\r' {
                    p += 1;
                }
            } else {
                break;
            }
        }
        self.p = p;
    }

    pub fn siguiente(&mut self) -> Token<'a> {
        self.saltar_blancos();
        let d = self.d;
        if self.p >= d.len() {
            return Token::Fin;
        }
        let c = d[self.p];
        match c {
            b'[' => {
                self.p += 1;
                Token::AbreLista
            }
            b']' => {
                self.p += 1;
                Token::CierraLista
            }
            b'{' => {
                self.p += 1;
                Token::AbreLlave
            }
            b'}' => {
                self.p += 1;
                Token::CierraLlave
            }
            b'<' => {
                if d.get(self.p + 1) == Some(&b'<') {
                    self.p += 2;
                    Token::AbreDic
                } else {
                    self.p += 1;
                    Token::Cadena(self.cadena_hex())
                }
            }
            b'>' => {
                if d.get(self.p + 1) == Some(&b'>') {
                    self.p += 2;
                    Token::CierraDic
                } else {
                    self.p += 1;
                    self.siguiente()
                }
            }
            b'(' => {
                self.p += 1;
                Token::Cadena(self.cadena_literal())
            }
            b'/' => {
                self.p += 1;
                Token::Nombre(self.nombre())
            }
            b')' => {
                self.p += 1;
                self.siguiente()
            }
            _ => {
                let ini = self.p;
                let mut p = self.p;
                while p < d.len() && CLASE[d[p] as usize] == 0 {
                    p += 1;
                }
                self.p = p;
                let t = &d[ini..p];
                let c0 = t[0];
                if c0.is_ascii_digit() || c0 == b'-' || c0 == b'+' || c0 == b'.' {
                    if let Some(n) = numero(t) {
                        return n;
                    }
                }
                Token::Palabra(t)
            }
        }
    }

    pub fn nombre(&mut self) -> Nombre {
        let d = self.d;
        let ini = self.p;
        let mut p = self.p;
        let mut tiene_almohadilla = false;
        while p < d.len() && CLASE[d[p] as usize] == 0 {
            if d[p] == b'#' {
                tiene_almohadilla = true;
            }
            p += 1;
        }
        self.p = p;
        let t = &d[ini..p];
        if !tiene_almohadilla {
            return Nombre::nuevo(t);
        }
        let mut v = Vec::with_capacity(t.len());
        let mut i = 0;
        while i < t.len() {
            if t[i] == b'#' && i + 2 < t.len() {
                let (a, b) = (hex(*t.get(i + 1).unwrap_or(&b'x')), hex(*t.get(i + 2).unwrap_or(&b'x')));
                if a < 16 && b < 16 {
                    v.push(a * 16 + b);
                    i += 3;
                    continue;
                }
            }
            v.push(t[i]);
            i += 1;
        }
        Nombre::nuevo(&v)
    }

    pub fn cadena_hex(&mut self) -> Vec<u8> {
        let d = self.d;
        let mut v = Vec::new();
        let mut alto: Option<u8> = None;
        while self.p < d.len() {
            let c = d[self.p];
            self.p += 1;
            if c == b'>' {
                break;
            }
            let h = hex(c);
            if h == 255 {
                continue;
            }
            match alto {
                None => alto = Some(h),
                Some(a) => {
                    v.push(a * 16 + h);
                    alto = None;
                }
            }
        }
        if let Some(a) = alto {
            v.push(a * 16);
        }
        v
    }

    pub fn cadena_literal(&mut self) -> Vec<u8> {
        let d = self.d;
        let mut v = Vec::new();
        let mut nivel = 1;
        while self.p < d.len() {
            let c = d[self.p];
            self.p += 1;
            match c {
                b'(' => {
                    nivel += 1;
                    v.push(c);
                }
                b')' => {
                    nivel -= 1;
                    if nivel == 0 {
                        break;
                    }
                    v.push(c);
                }
                b'\\' => {
                    if self.p >= d.len() {
                        break;
                    }
                    let e = d[self.p];
                    self.p += 1;
                    match e {
                        b'n' => v.push(b'\n'),
                        b'r' => v.push(b'\r'),
                        b't' => v.push(b'\t'),
                        b'b' => v.push(8),
                        b'f' => v.push(12),
                        b'\r' => {
                            if d.get(self.p) == Some(&b'\n') {
                                self.p += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut n = (e - b'0') as u32;
                            for _ in 0..2 {
                                match d.get(self.p) {
                                    Some(&c2) if (b'0'..=b'7').contains(&c2) => {
                                        n = n * 8 + (c2 - b'0') as u32;
                                        self.p += 1;
                                    }
                                    _ => break,
                                }
                            }
                            v.push(n as u8);
                        }
                        _ => v.push(e),
                    }
                }
                b'\r' => {
                    // Fin de línea dentro de la cadena: se normaliza a \n.
                    if d.get(self.p) == Some(&b'\n') {
                        self.p += 1;
                    }
                    v.push(b'\n');
                }
                _ => v.push(c),
            }
        }
        v
    }

    /// Lee un objeto completo. Las referencias `N G R` se reconocen con vuelta atrás.
    pub fn objeto(&mut self) -> Option<Objeto> {
        self.objeto_prof(0)
    }

    fn objeto_prof(&mut self, prof: u32) -> Option<Objeto> {
        let t = self.siguiente();
        self.desde_token(t, prof)
    }

    fn desde_token(&mut self, t: Token<'a>, prof: u32) -> Option<Objeto> {
        if prof > 500 {
            return None;
        }
        Some(match t {
            Token::Entero(i) => {
                // ¿Referencia?
                let guarda = self.p;
                if i >= 0 {
                    if let Token::Entero(g) = self.siguiente() {
                        if g >= 0 {
                            if let Token::Palabra(b"R") = self.siguiente() {
                                return Some(Objeto::Ref(Ref { num: i as u32, gen: g as u16 }));
                            }
                        }
                    }
                }
                self.p = guarda;
                Objeto::Entero(i)
            }
            Token::Real(r) => Objeto::Real(r),
            Token::Nombre(n) => Objeto::Nombre(n),
            Token::Cadena(c) => Objeto::Cadena(Arc::from(c)),
            Token::AbreLista => {
                let mut v = Vec::new();
                loop {
                    let t = self.siguiente();
                    match t {
                        Token::CierraLista | Token::Fin => break,
                        Token::CierraDic => continue,
                        t => {
                            if let Some(o) = self.desde_token(t, prof + 1) {
                                v.push(o)
                            }
                        }
                    }
                }
                Objeto::Lista(Arc::new(v))
            }
            Token::AbreDic => Objeto::Dic(self.cuerpo_dic(prof)?),
            Token::Palabra(b"true") => Objeto::Bool(true),
            Token::Palabra(b"false") => Objeto::Bool(false),
            Token::Palabra(b"null") => Objeto::Nulo,
            Token::Palabra(_) => Objeto::Nulo,
            Token::AbreLlave | Token::CierraLlave => Objeto::Nulo,
            Token::CierraLista | Token::CierraDic | Token::Fin => return None,
        })
    }

    pub fn cuerpo_dic(&mut self, prof: u32) -> Option<Dic> {
        let mut v: Vec<(Nombre, Objeto)> = Vec::new();
        loop {
            let t = self.siguiente();
            match t {
                Token::CierraDic | Token::Fin => break,
                Token::Nombre(k) => {
                    let guarda = self.p;
                    let t2 = self.siguiente();
                    match t2 {
                        Token::CierraDic => {
                            v.push((k, Objeto::Nulo));
                            break;
                        }
                        t2 => {
                            let o = match self.desde_token(t2, prof + 1) {
                                Some(o) => o,
                                None => {
                                    self.p = guarda;
                                    Objeto::Nulo
                                }
                            };
                            // Claves repetidas: vale la primera (como la mayoría de lectores).
                            if !v.iter().any(|(n, _)| *n == k) {
                                v.push((k, o));
                            }
                        }
                    }
                }
                _ => continue,
            }
        }
        Some(Dic::nuevo(v))
    }
}

/// Busca `pat` en `d` desde `ini` (adelante).
pub fn buscar(d: &[u8], pat: &[u8], ini: usize) -> Option<usize> {
    if pat.is_empty() || ini >= d.len() {
        return None;
    }
    let p0 = pat[0];
    let mut i = ini;
    while i + pat.len() <= d.len() {
        match d[i..d.len() - pat.len() + 1].iter().position(|&c| c == p0) {
            None => return None,
            Some(k) => {
                i += k;
                if &d[i..i + pat.len()] == pat {
                    return Some(i);
                }
                i += 1;
            }
        }
    }
    None
}

/// Busca `pat` hacia atrás, terminando antes de `fin`.
pub fn buscar_atras(d: &[u8], pat: &[u8], fin: usize) -> Option<usize> {
    let fin = fin.min(d.len());
    if pat.len() > fin {
        return None;
    }
    let mut i = fin - pat.len();
    loop {
        if &d[i..i + pat.len()] == pat {
            return Some(i);
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn numeros() {
        assert_eq!(numero(b"12"), Some(Token::Entero(12)));
        assert_eq!(numero(b"-12"), Some(Token::Entero(-12)));
        assert_eq!(numero(b"+.5"), Some(Token::Real(0.5)));
        assert_eq!(numero(b"-.002"), Some(Token::Real(-0.002)));
        assert_eq!(numero(b"4."), Some(Token::Real(4.0)));
        assert_eq!(numero(b"0.6180339887"), Some(Token::Real(0.6180339887)));
        assert_eq!(numero(b"--5"), Some(Token::Entero(5)));
        assert_eq!(numero(b"abc"), None);
    }

    #[test]
    fn objetos() {
        let d = b"<< /Type /Page /Kids [1 0 R 2 0 R] /N 3 /S (a\\)b) /H <4142> /F#20x true >>";
        let mut l = Lexico::new(d, 0);
        let o = l.objeto().unwrap();
        let dic = o.dic().unwrap();
        assert!(dic.es_tipo(b"Page"));
        assert_eq!(dic.get(b"Kids").unwrap().lista().unwrap()[1].referencia(), Some(Ref { num: 2, gen: 0 }));
        assert_eq!(dic.get(b"S").unwrap().cadena(), Some(&b"a)b"[..]));
        assert_eq!(dic.get(b"H").unwrap().cadena(), Some(&b"AB"[..]));
        assert_eq!(dic.get(b"F x").unwrap().bool(), Some(true));
    }
}
