//! Factores de la primera diferencia de cobertura. El motor calcula
//! (dy - dy * fraccion, dy * fraccion). Guardamos cada factor una vez
//! por eje y mantenemos el orden original de todas las sumas f32.
use super::{programas, Celda, Eje};
use crate::raster::Acumulador;

#[derive(Clone, Copy)]
struct X {
    columna: usize,
    fraccion: f32,
}

pub(super) struct Columnas {
    x: Eje,
    lados: [X; 6],
    uniones: [Option<(usize, f32, f32)>; 2],
}

pub(super) fn columnas(ejes: &[Eje], origen: f32) -> Vec<Columnas> {
    ejes.iter()
        .map(|e| {
            let x = e.map(|v| v - origen);
            let lados = x.map(|v| X {
                columna: v as usize,
                fraccion: v - v.floor(),
            });
            let uniones = std::array::from_fn(|i| {
                let k = i * 3;
                let col = x[k].floor();
                if col != x[k + 2].floor() {
                    return None;
                }
                let a = 0.5 * (x[k + 2] + x[k + 1]) - col;
                let b = 0.5 * (x[k] + x[k + 1]) - col;
                Some((col as usize, a, b))
            });
            Columnas { x, lados, uniones }
        })
        .collect()
}

struct Filas {
    y: Eje,
    lados: [std::ops::Range<usize>; 6],
    pesos: Vec<(usize, f32)>,
    uniones: [Option<(usize, f32, f32)>; 2],
}

impl Filas {
    fn new(e: Eje, acc: &Acumulador) -> Self {
        let y = e.map(|v| v - acc.y0 as f32);
        let stride = acc.w + 2;
        let mut pesos = Vec::with_capacity(16);
        // En los cuatro lados del marco las parejas de alturas posibles
        // son 0/2, 1/4 y 3/5. La dirección determina el signo.
        let lados = std::array::from_fn(|v| {
            let q = [2, 4, 0, 5, 1, 3][v];
            let (y0, y1, dir) = if y[v] < y[q] {
                (y[v], y[q], 1.0)
            } else {
                (y[q], y[v], -1.0)
            };
            let ini = pesos.len();
            for j in (y0.max(0.0) as usize)..(y1.ceil() as usize).min(acc.h) {
                let dy = y1.min((j + 1) as f32) - y0.max(j as f32);
                if dy > 0.0 {
                    pesos.push((j * stride, dy * dir));
                }
            }
            ini..pesos.len()
        });
        let uniones = std::array::from_fn(|i| {
            let k = i * 3;
            let fila = y[k].floor();
            if fila < 0.0 || fila >= acc.h as f32 || fila != y[k + 2].floor() {
                return None;
            }
            Some((fila as usize * stride, y[k + 2] - y[k + 1], y[k + 1] - y[k]))
        });
        Self {
            y,
            lados,
            pesos,
            uniones,
        }
    }
}

#[inline(always)]
fn paso(a: &mut [f32], dy: f32, f: f32) {
    let v = dy * f;
    a[0] += dy - v;
    a[1] += v;
}

pub(super) fn pintar(
    cols: &[Columnas],
    ys: &[Eje],
    orden: &[Celda],
    indices: &[u32],
    acc: &mut Acumulador,
) {
    let mut filas: Vec<Option<Filas>> = (0..ys.len()).map(|_| None).collect();
    let programas = programas();
    for &indice in indices {
        let c = orden[indice as usize];
        let x = &cols[c.x as usize];
        let f = filas[c.y as usize].get_or_insert_with(|| Filas::new(ys[c.y as usize], acc));
        let p = &programas[c.orden as usize];
        for &[u, v, _, _] in &p[..8] {
            let X { columna, fraccion } = x.lados[u];
            if columna >= acc.w {
                continue;
            }
            for &(fila, dy) in &f.pesos[f.lados[v].clone()] {
                paso(&mut acc.a[fila + columna..][..2], dy, fraccion);
            }
        }
        // El rombo solo se separa cuando cabe en una celda completa.
        // Si cruza un borde, rasterizar sus cuatro aristas de siempre.
        for rombo in p[8..].chunks_exact(4) {
            let [_, yc, xc, _] = rombo[0];
            if let (Some((col, a, b)), Some((fila, h, g))) = (x.uniones[xc / 3], f.uniones[yc / 3])
            {
                let par = &mut acc.a[fila + col..][..2];
                paso(par, h, a);
                paso(par, -h, b);
                paso(par, -g, b);
                paso(par, g, a);
            } else {
                for &[u, v, i, j] in rombo {
                    acc.linea_local(x.x[u], f.y[v], x.x[i], f.y[j]);
                }
            }
        }
    }
}
