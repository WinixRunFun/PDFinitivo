//! Pinturas contiguas: piezas del mismo color, seguidas en la lista, que no se pisan.
//!
//! Dos piezas que comparten frontera se reparten los píxeles por los que pasa: una cubre
//! una parte y la otra, el resto. Pintadas una sobre otra, la segunda solo tapa su parte
//! de lo que la primera dejó ver, y el fondo asoma por la costura. Sumando sus coberturas
//! (cada una con su opacidad) el píxel recibe lo que le toca de cada pieza. Como no se
//! pisan, da igual en qué orden se pinten: se agrupan por cercanía y cada grupo se compone
//! de una vez.
use super::{Fuente, Lista, Modo, Orden};

/// Lo que dos piezas pueden pisarse (píxeles) sin dejar de ser contiguas: el redondeo de
/// sus coordenadas.
const PISA: f32 = 1.0 / 64.0;
/// Distancia hasta la que dos piezas comparten píxeles.
const CERCA: f32 = 1.0;
const MAX_CORRIDA: usize = 512;
/// Listas más largas se pintan por selección de órdenes y no se miran.
pub const MAX_ORDENES: usize = 16384;
/// Un grupo cuya caja es mucho mayor que sus piezas se pinta pieza a pieza.
const MAX_HUECO: f32 = 8.0;
/// Vértices de la envolvente: los de hasta `MAX_SEGS` segmentos y las esquinas de la caja.
const MAX_SEGS: usize = 8;
const MAX_PUNTOS: usize = 2 * MAX_SEGS + 4;

pub struct Corrida {
    /// Órdenes que abarca, desde la primera.
    pub n: usize,
    /// Órdenes de cada grupo (índices en la lista); también los de una sola pieza.
    pub grupos: Vec<Vec<u32>>,
}

#[derive(Default)]
pub struct Contiguas {
    /// Por orden: 1 + la corrida que empieza en ella, o 0.
    inicio: Vec<u32>,
    corridas: Vec<Corrida>,
}

/// Envolvente convexa de una pieza (o su caja, si tiene demasiados vértices).
struct Pieza {
    p: [[f32; 2]; MAX_PUNTOS],
    n: usize,
    caja: [f32; 4],
}

fn pieza(segs: &[[f32; 4]], caja: [f32; 4]) -> Pieza {
    let mut r = Pieza { p: [[0.0; 2]; MAX_PUNTOS], n: 4, caja };
    r.p[..4].copy_from_slice(&[[caja[0], caja[1]], [caja[2], caja[1]], [caja[2], caja[3]], [caja[0], caja[3]]]);
    if segs.len() > MAX_SEGS {
        return r;
    }
    // Lo que quedaba a la izquierda del lienzo llega pegado a su borde, y lo de la derecha no
    // llega: la envolvente se hace con los bordes de verdad y se comprueba con el área, que
    // es la que hay entre cada borde y el lado derecho de la caja.
    let mut pts = [[0.0f32; 2]; MAX_PUNTOS];
    let mut n = 0;
    let mut area = 0.0f64;
    for s in segs {
        area += (caja[2] as f64 - (s[0] as f64 + s[2] as f64) / 2.0) * (s[3] as f64 - s[1] as f64);
        if s[0] == s[2] && s[0] == caja[0] {
            continue;
        }
        pts[n] = [s[0], s[1]];
        pts[n + 1] = [s[2], s[3]];
        n += 2;
    }
    // Las esquinas de la caja que la pieza cubre (el lienzo la cortó por ahí) también son
    // vértices suyos. Cada segmento cubre lo que tiene a su derecha.
    for (qx, qy) in [(caja[0], caja[1]), (caja[2], caja[1]), (caja[2], caja[3]), (caja[0], caja[3])] {
        let (dx, dy) = ((caja[2] - caja[0]).min(1.0) * 1e-3, (caja[3] - caja[1]).min(1.0) * 1e-3);
        let (x, y) = (if qx == caja[0] { qx + dx } else { qx - dx }, if qy == caja[1] { qy + dy } else { qy - dy });
        let mut vueltas = 0i32;
        for s in segs {
            let (y0, y1) = (s[1].min(s[3]), s[1].max(s[3]));
            if y >= y0 && y < y1 && s[0] + (y - s[1]) * (s[2] - s[0]) / (s[3] - s[1]) < x {
                vueltas += if s[3] > s[1] { 1 } else { -1 };
            }
        }
        if vueltas != 0 {
            pts[n] = [qx, qy];
            n += 1;
        }
    }
    let pts = &mut pts[..n];
    if pts.iter().flatten().any(|v| !v.is_finite()) {
        return r;
    }
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    // Cadena monótona de Andrew.
    let cruz = |o: [f32; 2], a: [f32; 2], b: [f32; 2]| (a[0] - o[0]) as f64 * (b[1] - o[1]) as f64 - (a[1] - o[1]) as f64 * (b[0] - o[0]) as f64;
    let mut h = [[0.0f32; 2]; 2 * MAX_PUNTOS];
    let mut k = 0;
    for &p in pts.iter() {
        while k >= 2 && cruz(h[k - 2], h[k - 1], p) <= 0.0 {
            k -= 1;
        }
        h[k] = p;
        k += 1;
    }
    let base = k + 1;
    for &p in pts.iter().rev().skip(1) {
        while k >= base && cruz(h[k - 2], h[k - 1], p) <= 0.0 {
            k -= 1;
        }
        h[k] = p;
        k += 1;
    }
    let k = k.saturating_sub(1);
    if (3..=MAX_PUNTOS).contains(&k) {
        let envuelta: f64 = (0..k).map(|i| cruz([0.0; 2], h[i], h[(i + 1) % k])).sum::<f64>().abs() / 2.0;
        if area.abs() <= envuelta * 1.001 + 1e-3 {
            r.p[..k].copy_from_slice(&h[..k]);
            r.n = k;
        }
    }
    r
}

/// Separación entre dos convexos: positiva si los aparta alguna recta (lo que los aparta
/// la mejor), negativa si se pisan (lo que habría que retirar uno para que no).
fn separacion(a: &Pieza, b: &Pieza) -> f32 {
    let mut mejor = f32::NEG_INFINITY;
    for (u, v) in [(a, b), (b, a)] {
        for i in 0..u.n {
            let (p, q) = (u.p[i], u.p[(i + 1) % u.n]);
            let (nx, ny) = (q[1] - p[1], p[0] - q[0]);
            let l = (nx * nx + ny * ny).sqrt();
            if !(l > 1e-12) {
                continue;
            }
            let (nx, ny) = (nx / l, ny / l);
            let rango = |z: &Pieza| {
                z.p[..z.n].iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), t| {
                    let d = t[0] * nx + t[1] * ny;
                    (lo.min(d), hi.max(d))
                })
            };
            let ((a0, a1), (b0, b1)) = (rango(u), rango(v));
            mejor = mejor.max((b0 - a1).max(a0 - b1));
            if mejor > CERCA {
                return mejor;
            }
        }
    }
    mejor
}

impl Contiguas {
    pub fn en(&self, i: usize) -> Option<&Corrida> {
        match self.inicio.get(i) {
            Some(&k) if k > 0 => Some(&self.corridas[k as usize - 1]),
            _ => None,
        }
    }

    pub fn de(lista: &Lista) -> Contiguas {
        let ord = &lista.ordenes;
        let mut r = Contiguas::default();
        if ord.len() < 2 || ord.len() > MAX_ORDENES {
            return r;
        }
        let util = |o: &Orden| -> Option<([f32; 3], Pieza)> {
            match o {
                Orden::Pintar { forma, cob: crate::lista::Cobertura::Area(_), fuente: Fuente::Color(c), comp, .. }
                    if comp.modo == Modo::Normal && comp.mascara.is_none() && !forma.vacia() && forma.segs.len() < 20_000 =>
                {
                    Some((*c, pieza(&forma.segs, forma.caja)))
                }
                _ => None,
            }
        };
        let mut i = 0;
        let mut piezas: Vec<Pieza> = Vec::new();
        let mut padre: Vec<u32> = Vec::new();
        while i + 1 < ord.len() {
            let Some((col, p0)) = util(&ord[i]) else {
                i += 1;
                continue;
            };
            piezas.clear();
            padre.clear();
            piezas.push(p0);
            padre.push(0);
            let mut juntas = false;
            'corrida: while i + piezas.len() < ord.len() && piezas.len() < MAX_CORRIDA {
                let Some((c, p)) = util(&ord[i + piezas.len()]) else { break };
                if c != col {
                    break;
                }
                let yo = piezas.len() as u32;
                let mut raiz_yo = yo;
                for (k, q) in piezas.iter().enumerate() {
                    if p.caja[0] - CERCA > q.caja[2] || q.caja[0] - CERCA > p.caja[2] || p.caja[1] - CERCA > q.caja[3] || q.caja[1] - CERCA > p.caja[3] {
                        continue;
                    }
                    let s = separacion(&p, q);
                    if s < -PISA {
                        break 'corrida;
                    }
                    if s <= CERCA {
                        let mut a = k as u32;
                        while padre[a as usize] != a {
                            a = padre[a as usize];
                        }
                        if a != raiz_yo {
                            // La raíz mayor cuelga de la menor; `yo` aún no está en `padre`.
                            if raiz_yo == yo || a < raiz_yo {
                                if raiz_yo != yo {
                                    padre[raiz_yo as usize] = a;
                                }
                                raiz_yo = a;
                            } else {
                                padre[a as usize] = raiz_yo;
                            }
                            juntas = true;
                        }
                    }
                }
                padre.push(raiz_yo);
                piezas.push(p);
            }
            let n = piezas.len();
            if juntas {
                let mut grupos: Vec<Vec<u32>> = Vec::new();
                let mut de_raiz = vec![u32::MAX; n];
                for k in 0..n {
                    let mut a = k as u32;
                    while padre[a as usize] != a {
                        a = padre[a as usize];
                    }
                    if de_raiz[a as usize] == u32::MAX {
                        de_raiz[a as usize] = grupos.len() as u32;
                        grupos.push(Vec::new());
                    }
                    grupos[de_raiz[a as usize] as usize].push((i + k) as u32);
                }
                // Los grupos ralos se deshacen: sumar sobre su caja costaría más que pintarlos.
                let mut finales = Vec::with_capacity(grupos.len());
                for g in grupos {
                    let mut u = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
                    let mut area = 0.0f32;
                    for &o in &g {
                        let c = piezas[o as usize - i].caja;
                        u = [u[0].min(c[0]), u[1].min(c[1]), u[2].max(c[2]), u[3].max(c[3])];
                        area += (c[2] - c[0] + 1.0) * (c[3] - c[1] + 1.0);
                    }
                    if g.len() > 1 && (u[2] - u[0] + 1.0) * (u[3] - u[1] + 1.0) > MAX_HUECO * area {
                        finales.extend(g.into_iter().map(|o| vec![o]));
                    } else {
                        finales.push(g);
                    }
                }
                if finales.iter().any(|g| g.len() > 1) {
                    if r.inicio.is_empty() {
                        r.inicio = vec![0; ord.len()];
                    }
                    r.corridas.push(Corrida { n, grupos: finales });
                    r.inicio[i] = r.corridas.len() as u32;
                }
            }
            i += n;
        }
        r
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn banda(y0: f32, y1: f32, pend: f32) -> Pieza {
        // Franja inclinada, con sus cuatro lados.
        let segs = [[0.0, y0, 100.0, y0 + pend], [100.0, y0 + pend, 100.0, y1 + pend], [100.0, y1 + pend, 0.0, y1], [0.0, y1, 0.0, y0]];
        let caja = [0.0, y0.min(y0 + pend), 100.0, y1.max(y1 + pend)];
        pieza(&segs, caja)
    }

    #[test]
    fn franjas_inclinadas_vecinas_no_se_pisan() {
        let (a, b, c) = (banda(10.0, 14.0, 30.0), banda(14.0, 18.0, 30.0), banda(12.0, 16.0, 30.0));
        assert_eq!(a.n, 4);
        // Sus cajas se pisan de sobra, pero las piezas solo comparten un borde.
        assert!(separacion(&a, &b).abs() < 1e-3);
        assert!(separacion(&a, &c) < -1.0);
        assert!(separacion(&a, &banda(30.0, 34.0, 30.0)) > CERCA);
    }

    #[test]
    fn la_esquina_cortada_por_el_lienzo_cuenta() {
        // Triángulo con la esquina inferior derecha de su caja dentro: del borde derecho y
        // del de abajo no llega nada, solo la hipotenusa.
        let segs = [[100.0, 0.0, 60.0, 50.0]];
        let p = pieza(&segs, [60.0, 0.0, 100.0, 50.0]);
        assert_eq!(p.n, 3);
        // Una pieza hueca (un marco) cubre menos que su envolvente y vale; dos piezas
        // sueltas en una misma forma no caben en MAX_SEGS y se quedan con la caja.
        let dos: Vec<[f32; 4]> = (0..5).flat_map(|k| { let x = 20.0 * k as f32; [[x, 0.0, x, 50.0], [x + 5.0, 50.0, x + 5.0, 0.0]] }).collect();
        let p = pieza(&dos, [0.0, 0.0, 85.0, 50.0]);
        assert_eq!((p.n, p.p[0], p.p[2]), (4, [0.0, 0.0], [85.0, 50.0]));
    }
}
