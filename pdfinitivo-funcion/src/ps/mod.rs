//! Funciones tipo 4 (calculadora PostScript).

pub mod compilar;
pub mod interprete;
pub mod ir;
pub mod maquina;
pub mod ops;
pub mod sintaxis;

use crate::Error;
use compilar::{Estadisticas, Opciones};
use interprete::Interprete;
use maquina::{recortar, Programa};

pub enum Motor {
    Compilado(Programa, Estadisticas),
    Interpretado(Interprete),
}

pub struct Tipo4 {
    pub dominio: Vec<f64>,
    pub rango: Vec<f64>,
    pub motor: Motor,
}

impl Tipo4 {
    pub fn nuevo(dominio: &[f64], rango: &[f64], codigo: &[u8], interpretar: bool, sin_ciclos: bool) -> Result<Tipo4, Error> {
        if dominio.is_empty() || dominio.len() % 2 != 0 || rango.is_empty() || rango.len() % 2 != 0 {
            return Err(Error::Definicion("tipo 4: Domain y Range obligatorios y pares".into()));
        }
        let items = sintaxis::analizar(codigo)?;
        let nin = dominio.len() / 2;
        let nout = rango.len() / 2;
        let motor = if interpretar {
            Motor::Interpretado(Interprete::nuevo(&items))
        } else {
            match compilar::compilar(&items, nin, nout, &Opciones { sin_ciclos }) {
                Ok((p, e)) => Motor::Compilado(p, e),
                Err(_) => Motor::Interpretado(Interprete::nuevo(&items)),
            }
        };
        Ok(Tipo4 { dominio: dominio.to_vec(), rango: rango.to_vec(), motor })
    }

    pub fn evaluar_lote(&self, xs: &[f64], ys: &mut [f64], n: usize) {
        match &self.motor {
            Motor::Compilado(p, _) => p.evaluar_lote(xs, ys, n, &self.dominio, &self.rango),
            Motor::Interpretado(it) => {
                let nin = self.dominio.len() / 2;
                let nout = self.rango.len() / 2;
                let mut pila = Vec::with_capacity(100);
                let mut x = vec![0.0; nin];
                for p in 0..n {
                    for i in 0..nin {
                        x[i] = recortar(xs[p * nin + i], self.dominio[2 * i], self.dominio[2 * i + 1]);
                    }
                    let y = &mut ys[p * nout..(p + 1) * nout];
                    let ok = it.ejecutar(&x, y, &mut pila);
                    for o in 0..nout {
                        let v = if ok { y[o] } else { 0.0 };
                        y[o] = recortar(v, self.rango[2 * o], self.rango[2 * o + 1]);
                    }
                }
            }
        }
    }
}
