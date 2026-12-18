//! Funciones PDF: traduce el diccionario a `pdfinitivo_funcion::DefFuncion` y lo compila una vez.
//! Un array de funciones (una salida cada una) se evalúa como una sola con sus salidas juntas.

use crate::documento::Documento;
use crate::objetos::*;
use pdfinitivo_funcion::{DefFuncion, Funcion};

pub struct Func {
    partes: Vec<Funcion>,
    nsal: usize,
    nent: usize,
}

fn nums(doc: &Documento, d: &Dic, k: &[u8]) -> Vec<f64> {
    crate::color::nums(doc, &doc.get(d, k))
}

fn opt(v: Vec<f64>) -> Option<Vec<f64>> {
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

pub fn cargar(doc: &Documento, o: &Objeto) -> Option<Func> {
    let o = doc.resolver(o);
    let defs: Vec<DefFuncion> = match o.lista() {
        Some(l) => l.iter().filter_map(|f| definir(doc, f, 0)).collect(),
        None => vec![definir(doc, &o, 0)?],
    };
    let partes: Vec<Funcion> = defs.iter().filter_map(|d| Funcion::compilar(d).ok()).collect();
    if partes.is_empty() || partes.len() != defs.len() {
        return None;
    }
    let nsal = partes.iter().map(|f| f.salidas()).sum();
    let nent = partes[0].entradas();
    Some(Func { partes, nsal, nent })
}

fn definir(doc: &Documento, o: &Objeto, prof: u32) -> Option<DefFuncion> {
    if prof > 16 {
        return None;
    }
    let o = doc.resolver(o);
    let d = o.dic()?.clone();
    let dominio = nums(doc, &d, b"Domain");
    Some(match doc.get(&d, b"FunctionType").entero()? {
        0 => DefFuncion::Muestreada {
            dominio,
            rango: nums(doc, &d, b"Range"),
            tamano: nums(doc, &d, b"Size").iter().map(|v| v.max(1.0) as u32).collect(),
            bits_por_muestra: doc.get(&d, b"BitsPerSample").entero().unwrap_or(8).clamp(1, 32) as u32,
            orden: doc.get(&d, b"Order").entero().unwrap_or(1) as u32,
            encode: opt(nums(doc, &d, b"Encode")),
            decode: opt(nums(doc, &d, b"Decode")),
            datos: doc.decodificar(o.stream()?).datos,
        },
        2 => DefFuncion::Exponencial {
            dominio,
            c0: opt(nums(doc, &d, b"C0")),
            c1: opt(nums(doc, &d, b"C1")),
            n: doc.get(&d, b"N").num().unwrap_or(1.0),
            rango: opt(nums(doc, &d, b"Range")),
        },
        3 => {
            let fs = doc.get(&d, b"Functions");
            let funciones = fs.lista()?.iter().map(|f| definir(doc, f, prof + 1)).collect::<Option<Vec<_>>>()?;
            DefFuncion::Cosida { dominio, funciones, limites: nums(doc, &d, b"Bounds"), encode: nums(doc, &d, b"Encode"), rango: opt(nums(doc, &d, b"Range")) }
        }
        4 => DefFuncion::PostScript { dominio, rango: nums(doc, &d, b"Range"), codigo: doc.decodificar(o.stream()?).datos },
        _ => return None,
    })
}

impl Func {
    pub fn salidas(&self) -> usize {
        self.nsal
    }

    pub fn entradas(&self) -> usize {
        self.nent
    }

    /// Evalúa `n` puntos: `xs` de n×entradas, `ys` de n×salidas.
    pub fn evaluar_lote(&self, xs: &[f64], ys: &mut [f64], n: usize) {
        if n == 0 {
            return;
        }
        if self.partes.len() == 1 {
            let ns = self.nsal;
            if ys.len() >= n * ns {
                self.partes[0].evaluar_lote(xs, &mut ys[..n * ns], n);
            }
            return;
        }
        let mut tmp = vec![0.0; n];
        let mut col = 0;
        for f in &self.partes {
            let k = f.salidas();
            tmp.resize(n * k, 0.0);
            f.evaluar_lote(xs, &mut tmp, n);
            for i in 0..n {
                for j in 0..k {
                    ys[i * self.nsal + col + j] = tmp[i * k + j];
                }
            }
            col += k;
        }
    }

    pub fn evaluar(&self, x: &[f64], y: &mut [f64]) {
        let mut col = 0;
        for f in &self.partes {
            let k = f.salidas();
            if col + k > y.len() {
                break;
            }
            f.evaluar(x, &mut y[col..col + k]);
            col += k;
        }
    }
}
