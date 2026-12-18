//! Utilidades compartidas por las pruebas: generador pseudoaleatorio y reescritor de
//! PostScript (port del de `generar.py` de la arena).

#![allow(dead_code)]

pub struct Azar(pub u64);

impl Azar {
    pub fn sig(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }
    pub fn real(&mut self) -> f64 {
        (self.sig() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn si(&mut self, p: f64) -> bool {
        self.real() < p
    }
    pub fn rango(&mut self, a: i64, b: i64) -> i64 {
        a + (self.sig() % ((b - a + 1) as u64)) as i64
    }
    pub fn elegir<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[(self.sig() % v.len() as u64) as usize]
    }
}

fn es_num(t: &str) -> bool {
    // [-+]?\d*\.?\d+$
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
        i += 1;
    }
    let ini = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
    }
    let d = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    i == b.len() && i > d && i > ini
}

/// Otra forma de escribir el mismo número real.
fn numero(t: &str, r: &mut Azar) -> String {
    let (signo, cifras) = if t.starts_with('+') || t.starts_with('-') { (&t[..1], &t[1..]) } else { ("", t) };
    let mut c = cifras.to_string();
    if r.si(0.5) {
        while c.contains('.') && c.ends_with('0') {
            c.pop();
        }
    } else if r.si(0.5) {
        c.push('0');
    }
    if r.si(0.5) && c.starts_with("0.") && c.len() > 2 {
        c.remove(0);
    }
    let mut s = signo.to_string();
    if s.is_empty() && r.si(0.1) {
        s = "+".into();
    }
    s + &c
}

/// Port de `Pluma.postscript`: operadores equivalentes en efecto.
pub fn reescribir(texto: &str, r: &mut Azar, p: f64) -> String {
    let mut t: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in texto.chars() {
        if ch == '{' || ch == '}' || ch.is_whitespace() {
            if !cur.is_empty() {
                t.push(std::mem::take(&mut cur));
            }
            if ch == '{' || ch == '}' {
                t.push(ch.to_string());
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        t.push(cur);
    }
    let mut sal: Vec<String> = Vec::new();
    let mut i = 0;
    let vacio = String::new();
    while i < t.len() {
        let a = &t[i];
        let b = t.get(i + 1).unwrap_or(&vacio);
        let c = t.get(i + 2).unwrap_or(&vacio);
        if es_num(a) && es_num(b) && c == "roll" {
            let n: i64 = a.parse().unwrap();
            let j: i64 = b.parse().unwrap();
            let nb = if r.si(0.5) { (if j > 0 { j - n } else { j + n }).to_string() } else { b.clone() };
            sal.extend([a.clone(), nb, c.clone()]);
            i += 3;
        } else if es_num(a) && ["add", "mul", "sub", "lt", "ge"].contains(&b.as_str()) && r.si(p) {
            let m: &[&str] = match b.as_str() {
                "add" => &["exch", "add"],
                "mul" => &["exch", "mul"],
                "sub" => &["neg", "add"],
                "lt" => &["exch", "gt"],
                _ => &["exch", "le"],
            };
            sal.push(a.clone());
            sal.extend(m.iter().map(|s| s.to_string()));
            i += 2;
        } else if (a == "add" || a == "mul") && !es_num(if i > 0 { &t[i - 1] } else { t.last().unwrap() }) && r.si(p / 2.0) {
            sal.extend(["exch".to_string(), a.clone()]);
            i += 1;
        } else if a == "exch" && r.si(p / 2.0) {
            sal.extend(["2".to_string(), r.elegir(&["1", "-1"]).to_string(), "roll".to_string()]);
            i += 1;
        } else if a == "dup" && r.si(p / 2.0) {
            if r.si(0.5) {
                sal.extend(["0".to_string(), "index".to_string()]);
            } else {
                sal.extend(["1".to_string(), "copy".to_string()]);
            }
            i += 1;
        } else {
            sal.push(if es_num(a) && a.contains('.') { numero(a, r) } else { a.clone() });
            i += 1;
        }
    }
    sal.join(" ")
}

pub const PASO_MANDELBROT: &str = "2 copy dup mul exch dup mul add 4 lt {2 copy mul 2 mul 3 1 roll dup mul exch dup mul exch sub 4 index add exch 3 index add 3 -1 roll 1 add 3 1 roll} if";

/// Programa del oráculo con `iter` pasos, cada uno una de 8 reescrituras.
pub fn oraculo(iter: usize, semilla: u64) -> String {
    let mut r = Azar(semilla);
    let pasos: Vec<String> = (0..8).map(|_| reescribir(PASO_MANDELBROT, &mut r, 0.1) + "\n").collect();
    let mut s = String::from("{ 0 0 0\n");
    for _ in 0..iter {
        s += r.elegir(&pasos);
    }
    s += &format!(
        "pop pop 3 1 roll pop pop dup {iter} ge {{pop 0 0 0}} {{sqrt 40 mul dup sin 1 add 2 div exch dup 50 add sin 1 add 2 div exch 110 add sin 1 add 2 div}} ifelse }}"
    );
    s
}
