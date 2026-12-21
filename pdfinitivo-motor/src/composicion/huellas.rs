//! Transponer el trabajo desde formas a contribuciones de píxeles. La
//! geometría se consume dentro del trabajador que la interpreta. Para cada
//! píxel se conserva la secuencia exacta de multiplicaciones y sumas f32.
use super::{
    altura, caja_entera, inter, Acumulador, Cobertura, Fuente, Lista, Modo, Orden, Px, Regla,
};

const MIN_RUN: usize = 32;
const MAX_AREA: usize = 12;

struct Muestra {
    indice: u32,
    tinta: Px,
}

pub struct Huellas {
    bandas: Vec<Vec<Muestra>>,
    alto: usize,
    #[allow(dead_code)] // diagnóstico
    pub(crate) formas: usize,
}

impl Huellas {
    /// Un único pintado grande. Cada franja acumula todas las piezas en orden.
    /// Cobertura, regla y alfa se aplican una sola vez, después de la suma.
    pub(crate) fn trazo(
        planos: Vec<crate::raster::Aplanador>,
        w: usize,
        h: usize,
        hilos: usize,
        col: [f32; 3],
        alfa: f32,
    ) -> Result<Self, Vec<crate::raster::Aplanador>> {
        use crate::raster::Forma;
        if w == 0
            || h == 0
            || w > i32::MAX as usize
            || h > i32::MAX as usize
            || w.checked_mul(h).is_none_or(|n| n > u32::MAX as usize)
        {
            return Err(planos);
        }
        let alto = altura(h, hilos);
        let nf = h.div_ceil(alto);
        let segmentos = planos.iter().map(|ap| ap.forma.segs.len()).sum::<usize>();
        if nf > 256 || segmentos < w * h || segmentos > u32::MAX as usize {
            return Err(planos);
        }
        let der = planos.iter().any(|ap| ap.recorte_derecho());
        let partes: Vec<Forma> = planos.into_iter().map(|p| p.terminar()).collect();
        let mut caja = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        let mut visitas = 0usize;
        for parte in &partes {
            if parte.segs.is_empty() {
                continue;
            }
            for k in 0..2 {
                caja[k] = caja[k].min(parte.caja[k]);
                caja[k + 2] = caja[k + 2].max(parte.caja[k + 2]);
            }
            let r = caja_entera(parte.caja);
            let a = (r[1].max(0) as usize / alto).min(nf);
            let b = (r[3].max(0) as usize).div_ceil(alto).min(nf);
            visitas = visitas.saturating_add(parte.segs.len().saturating_mul(b.saturating_sub(a)));
        }
        if der {
            caja[2] = w as f32;
        }
        let regla = Regla::NoNula;
        // Si hay poco orden espacial, un índice evita recorrer la geometría
        // completa por cada banda. En ambos casos se respeta el orden PDF.
        let indices = if visitas > segmentos.saturating_mul(4) {
            Some(crate::hilos::mapear(partes.len(), hilos, |i| {
                super::repartir(&partes[i].segs, alto, nf, 1)
            }))
        } else {
            None
        };
        Ok(Self::desde_areas(w, h, hilos, hilos, caja, regla, col, alfa, |j,acc| {
            let y = acc.y0;
            let yf = y + acc.h as i32;
            for (p, f) in partes.iter().enumerate() {
                if f.caja[3] <= y as f32 || f.caja[1] >= yf as f32 {
                    continue;
                }
                acc.forma_parcial(f, indices.as_ref().map(|v| v[p][j].as_slice()));
            }
        }))
    }

    pub(crate) fn desde_areas(
        w: usize, h: usize, hilos: usize, equipo: usize, caja: [f32;4], regla: Regla, col: [f32;3], alfa: f32,
        acumular: impl Fn(usize, &mut Acumulador) + Sync
    ) -> Self {
        let alto = altura(h,hilos);
        let nf = h.div_ceil(alto);
        let bandas = crate::hilos::mapear(nf, equipo, |j| {
            let [x, y, xf, yf] = inter(
                caja_entera(caja),
                [
                    0,
                    (j * alto) as i32,
                    w as i32,
                    ((j + 1) * alto).min(h) as i32,
                ],
            );
            if x >= xf || y >= yf {
                return Vec::new();
            }
            let rw = (xf - x) as usize;
            let rh = (yf - y) as usize;
            let mut acc = Acumulador::default();
            acc.preparar(x, y, rw, rh);
            acumular(j, &mut acc);
            let mut cobertura = Vec::new();
            acc.cobertura(regla, &mut cobertura);
            let mut dst = Vec::with_capacity(rw * rh);
            for fila in 0..rh {
                let ini = (y as usize + fila) * w + x as usize;
                for i in 0..rw {
                    let k = cobertura[fila * rw + i] * alfa;
                    if k > 0.0 {
                        dst.push(Muestra {
                            indice: (ini + i) as u32,
                            tinta: [col[0] * k, col[1] * k, col[2] * k, k],
                        });
                    }
                }
            }
            dst
        });
        Self {
            bandas,
            alto,
            formas: 1,
        }
    }

    #[allow(dead_code)] // diagnóstico
    pub(crate) fn muestras(&self) -> usize {
        self.bandas.iter().map(Vec::len).sum()
    }

    /// Huellas vacías para una página de `w` × `h`, o nada si no caben en sus índices.
    pub(crate) fn nuevas(w: usize, h: usize, hilos: usize) -> Option<Self> {
        if w == 0 || h == 0 || w > i32::MAX as usize || h > i32::MAX as usize || w.checked_mul(h).is_none_or(|n| n > u32::MAX as usize) {
            return None;
        }
        let alto = altura(h, hilos);
        let nf = h.div_ceil(alto);
        (nf <= 256).then(|| Huellas { alto, formas: 0, bandas: (0..nf).map(|_| Vec::new()).collect() })
    }

    /// Añade tinta (premultiplicada) al píxel `indice` de la fila `y`. Si la última huella
    /// de su franja es del mismo píxel, las dos se funden.
    #[inline]
    pub(crate) fn punto(&mut self, y: usize, indice: u32, tinta: Px) {
        self.formas += 1;
        let dst = &mut self.bandas[y / self.alto];
        match dst.last_mut() {
            Some(m) if m.indice == indice => {
                let q = 1.0 - tinta[3];
                m.tinta = [tinta[0] + m.tinta[0] * q, tinta[1] + m.tinta[1] * q, tinta[2] + m.tinta[2] * q, tinta[3] + m.tinta[3] * q];
            }
            _ => dst.push(Muestra { indice, tinta }),
        }
    }

    pub(super) fn aplicar(&self, w: usize, y0: usize, h: usize, px: &mut [Px]) {
        let inicio = y0 * w;
        let fin = inicio + h * w;
        for b in &self.bandas[y0 / self.alto..(y0 + h).div_ceil(self.alto)] {
            for m in b {
                let i = m.indice as usize;
                if i < inicio || i >= fin {
                    continue;
                }
                let d = &mut px[i - inicio];
                let s = m.tinta;
                let q = 1.0 - s[3];
                d[0] = s[0] + d[0] * q;
                d[1] = s[1] + d[1] * q;
                d[2] = s[2] + d[2] * q;
                d[3] = s[3] + d[3] * q;
            }
        }
    }
}

fn apta(op: &Orden, pagina: [i32; 4]) -> bool {
    let Orden::Pintar {
        forma,
        fuente: Fuente::Color(col),
        comp,
        ..
    } = op
    else {
        return false;
    };
    if comp.modo != Modo::Normal
        || comp.mascara.is_some()
        || !comp.alfa.is_finite()
        || !col.iter().all(|v| v.is_finite())
        || forma.segs.len() > 128
        || !forma.caja.iter().all(|v| v.is_finite())
    {
        return false;
    }
    let [x, y, xf, yf] = inter(caja_entera(forma.caja), pagina);
    xf > x && yf > y && (xf - x) as usize * (yf - y) as usize <= MAX_AREA
}

/// Solo lotes verificados de la página principal, sin cambios de recorte
/// ni grupos. Una operación grande o incompatible separa dos secuencias.
pub(crate) fn transponer(lista: &mut Lista, hilos: usize) {
    let (w, h) = (lista.ancho as usize, lista.alto as usize);
    if lista.ordenes.len() < MIN_RUN
        || w == 0
        || h == 0
        || w > i32::MAX as usize
        || h > i32::MAX as usize
        || w.checked_mul(h).is_none_or(|n| n > u32::MAX as usize)
    {
        return;
    }
    let alto = altura(h, hilos);
    let nf = h.div_ceil(alto);
    if nf > 256
        || !lista
            .ordenes
            .iter()
            .all(|o| matches!(o, Orden::Pintar { .. } | Orden::Huellas(_)))
    {
        return;
    }
    let pagina = [0, 0, w as i32, h as i32];
    let mut acc = Acumulador::default();
    let mut cobertura = Vec::new();
    let mut ops = std::mem::take(&mut lista.ordenes).into_iter();
    while !ops.as_slice().is_empty() {
        let n = ops
            .as_slice()
            .iter()
            .take_while(|o| apta(o, pagina))
            .count();
        if n < MIN_RUN {
            lista.ordenes.extend(ops.by_ref().take(n + 1));
            continue;
        }
        let mut bloque = Huellas {
            alto,
            formas: n,
            bandas: (0..nf).map(|_| Vec::new()).collect(),
        };
        let mut barrido = crate::raster::Barrido::default();
        for o in ops.by_ref().take(n) {
            let Orden::Pintar {
                forma,
                cob,
                fuente: Fuente::Color(col),
                comp,
            } = o
            else {
                unreachable!()
            };
            let [x, mut y, xf, yf] = inter(caja_entera(forma.caja), pagina);
            let rw = (xf - x) as usize;
            let regla = match cob {
                Cobertura::Area(r) => r,
                Cobertura::Vueltas => Regla::NoNula,
            };
            let vueltas = cob == Cobertura::Vueltas;
            if rw == 1 && yf - y == 1 && !vueltas {
                // La pieza cabe en un píxel: su cobertura es su área, la que queda entre cada
                // borde y el lado derecho del píxel.
                let (fx, fy) = ((x + 1) as f64, y as f64);
                let mut area = 0.0f64;
                for s in &forma.segs {
                    let (y0, y1) = ((s[1] as f64 - fy).clamp(0.0, 1.0), (s[3] as f64 - fy).clamp(0.0, 1.0));
                    let xm = (fx - (s[0] as f64 + s[2] as f64) / 2.0).clamp(0.0, 1.0);
                    area += xm * (y1 - y0);
                }
                let k = regla.cobertura(area) * comp.alfa;
                if k > 0.0 {
                    bloque.punto(y as usize, (y as usize * w + x as usize) as u32, [col[0] * k, col[1] * k, col[2] * k, k]);
                }
                continue;
            }
            while y < yf {
                let f = y as usize / alto;
                let hasta = (yf as usize).min((f + 1) * alto);
                let rh = hasta - y as usize;
                // Mismos orígenes locales y redondeos que Franja::pintar.
                if vueltas {
                    barrido.cobertura(&forma, None, false, x, y, rw, rh, &mut cobertura);
                } else {
                    acc.preparar(x, y, rw, rh);
                    acc.forma(&forma);
                    acc.cobertura(regla, &mut cobertura);
                }
                let dst = &mut bloque.bandas[f];
                for j in 0..rh {
                    let ini = (y as usize + j) * w + x as usize;
                    for i in 0..rw {
                        let k = cobertura[j * rw + i] * comp.alfa;
                        if k > 0.0 {
                            dst.push(Muestra {
                                indice: (ini + i) as u32,
                                tinta: [col[0] * k, col[1] * k, col[2] * k, k],
                            });
                        }
                    }
                }
                y = hasta as i32;
            }
        }
        lista.ordenes.push(Orden::Huellas(Box::new(bloque)));
    }
}
