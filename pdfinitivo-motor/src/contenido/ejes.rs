//! Pares de intervalos de un trazo. Factorizamos las coordenadas de las
//! aristas, nunca reordenamos sumandos de la rasterización en coma flotante.
use super::*;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};

type Eje = [f32; 6];
type Programa = [[usize; 4]; 24];

#[path = "proyeccion.rs"]
mod proyeccion;

#[cfg(test)]
#[path = "pruebas_ejes.rs"]
mod pruebas;

#[derive(Clone, Copy, Debug)]
struct Celda {
    x: u16,
    y: u16,
    orden: u8,
}

/// El trazo de referencia sobre una celda canónica nos da el orden exacto
/// de las 8 aristas de los lados y las 16 aristas de las uniones redondas.
/// Los seis niveles son el extremo bajo y alto con desplazamientos -r, 0, +r.
fn programas() -> &'static [Programa; 8] {
    static TABLA: OnceLock<[Programa; 8]> = OnceLock::new();
    TABLA.get_or_init(|| {
        std::array::from_fn(|orden| {
            let c = orden & 3;
            let s = if orden & 4 != 0 { 1 } else { 2 };
            let p = [c, c ^ s, c ^ 3, c ^ 3 ^ s].map(|i| {
                (
                    if i & 1 == 0 { 0.25 } else { 1.0 },
                    if i & 2 == 0 { 0.25 } else { 1.0 },
                )
            });
            let mut ap = Aplanador::new([-2.0, -2.0, 2.0, 2.0]);
            let estilo = EstiloTrazo {
                ancho: 0.5,
                cap: Cap::Plana,
                union: Union::Redonda,
                limite_inglete: 10.0,
                guiones: Vec::new(),
                fase: 0.0,
            };
            Trazador::new(&mut ap, Matriz::ID, &estilo).polilinea(&Polilinea {
                p: p.to_vec(),
                cerrada: true,
            });
            let f = ap.terminar();
            assert_eq!(f.segs.len(), 24);
            std::array::from_fn(|i| f.segs[i].map(|q| (q * 4.0).round() as usize))
        })
    })
}

struct DicEje {
    ids: HashMap<[u64; 2], u16>,
    valores: Vec<Eje>,
    escala: f64,
    origen: f64,
    radio: f64,
    limite: f64,
    vertical: bool,
}

impl DicEje {
    fn nuevo(escala: f64, origen: f64, radio: f64, limite: f64, vertical: bool) -> Self {
        Self {
            ids: HashMap::new(),
            valores: Vec::new(),
            escala,
            origen,
            radio,
            limite,
            vertical,
        }
    }
    fn id(&mut self, a: f64, b: f64) -> Option<u16> {
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        let clave = [a.to_bits(), b.to_bits()];
        if let Some(&v) = self.ids.get(&clave) {
            return Some(v);
        }
        let r = self.radio;
        let d = b - a;
        // La normal de cada tramo debe ser exactamente un vector unidad.
        // Limitar la escala para que el área orientada de cada contorno no
        // pueda cambiar de signo por cancelación de sus ocho productos.
        if !(a.is_finite()
            && b.is_finite()
            && d > 2.0 * r
            && (d * d).sqrt() == d
            && a.abs().max(b.abs()) <= r * 1_000_000.0)
        {
            return None;
        }
        let proyectar = |z: f64| self.escala * z + self.origen;
        let mut eje = [0.0; 6];
        for (i, p) in [a, b].into_iter().enumerate() {
            for j in 0..3 {
                let t = proyectar(p + (j as f64 - 1.0) * r);
                if !(t >= 0.0 && t <= self.limite) {
                    return None;
                }
                eje[3 * i + j] = t as f32;
            }
            // cos(pi/2) puede ser distinto de cero. Verificar los cuatro
            // redondeos reales del trazador antes de sustituirlos por índices.
            for &(x, y) in crate::trazo::rombo() {
                let u = if self.vertical { y } else { x };
                let z = proyectar(p + r * u);
                if !(z >= 0.0 && z <= self.limite)
                    || z as f32 != eje[i * 3 + (1.0 + u.round()) as usize]
                {
                    return None;
                }
            }
        }
        if eje.windows(2).any(|p| p[0] == p[1]) {
            return None;
        }
        let id = self.valores.len().try_into().ok()?;
        self.valores.push(eje);
        self.ids.insert(clave, id);
        Some(id)
    }
}

struct Parte {
    x: Vec<Eje>,
    y: Vec<Eje>,
    celdas: Vec<Celda>,
    actual: (f64, f64),
    inicio: (f64, f64),
}

fn leer(it: &Interprete<'_>, m: Matriz, r: f64) -> Option<Parte> {
    let v = &it.camino;
    if v.is_empty() || v.len() % 5 != 0 || !it.lista.ordenes.is_empty() {
        return None;
    }
    let mut x = DicEje::nuevo(m.a, m.e, r, it.lista.ancho as f64, false);
    let mut y = DicEje::nuevo(m.d, m.f, r, it.lista.alto as f64, true);
    let mut celdas = Vec::with_capacity(v.len() / 5);
    for camino in v.chunks_exact(5) {
        let &[Seg::M(x0, y0), Seg::L(x1, y1), Seg::L(x2, y2), Seg::L(x3, y3), Seg::H] = camino
        else {
            return None;
        };
        let horizontal = if y1 == y0 && x1 == x2 && y3 == y2 && x3 == x0 {
            true
        } else if x1 == x0 && y1 == y2 && x3 == x2 && y3 == y0 {
            false
        } else {
            return None;
        };
        let orden = (x0 > x2) as u8 | (((y0 > y2) as u8) << 1) | ((horizontal as u8) << 2);
        celdas.push(Celda {
            x: x.id(x0, x2)?,
            y: y.id(y0, y2)?,
            orden,
        });
    }
    Some(Parte {
        x: x.valores,
        y: y.valores,
        celdas,
        actual: it.actual,
        inicio: it.inicio,
    })
}

#[derive(Default)]
struct Tabla {
    ids: HashMap<[u32; 6], u16>,
    valores: Vec<Eje>,
}

impl Tabla {
    fn incorporar(&mut self, ejes: Vec<Eje>) -> Option<Vec<u16>> {
        ejes.into_iter()
            .map(|e| {
                let clave = e.map(f32::to_bits);
                if let Some(&i) = self.ids.get(&clave) {
                    return Some(i);
                }
                let i = self.valores.len().try_into().ok()?;
                self.valores.push(e);
                self.ids.insert(clave, i);
                Some(i)
            })
            .collect()
    }
}

struct Pares {
    x: Vec<Eje>,
    y: Vec<Eje>,
    orden: Vec<Celda>,
    caja: [f32; 4],
}

fn extremos(v: &[Eje]) -> (f32, f32) {
    v.iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), e| {
            (a.min(e[0]).min(e[5]), b.max(e[0]).max(e[5]))
        })
}

impl Pares {
    fn reunir(partes: Vec<Parte>) -> Option<Self> {
        let n: usize = partes.iter().map(|p| p.celdas.len()).sum();
        if n < 1024 || n > u32::MAX as usize / 24 {
            return None;
        }
        let (mut x, mut y) = (Tabla::default(), Tabla::default());
        let mut orden = Vec::with_capacity(n);
        for p in partes {
            let ix = x.incorporar(p.x)?;
            let iy = y.incorporar(p.y)?;
            for c in p.celdas {
                orden.push(Celda {
                    x: ix[c.x as usize],
                    y: iy[c.y as usize],
                    orden: c.orden,
                });
            }
        }
        let (nx, ny) = (x.valores.len(), y.valores.len());
        // El umbral solo estima la reutilización. No inferimos un producto
        // completo: el vector guarda todas las apariciones en orden, incluidos
        // los duplicados. Los pares ausentes no generan trabajo ni tinta.
        if nx + ny > n / 4 {
            return None;
        }
        let (x0, x1) = extremos(&x.valores);
        let (y0, y1) = extremos(&y.valores);
        Some(Self {
            x: x.valores,
            y: y.valores,
            orden,
            caja: [x0, y0, x1, y1],
        })
    }

    fn raster(
        &self,
        it: &Interprete<'_>,
        hilos: usize,
        equipo: usize,
    ) -> Option<composicion::Huellas> {
        let (w, h) = (it.lista.ancho as usize, it.lista.alto as usize);
        let alto = composicion::altura(h, hilos);
        let nf = h.div_ceil(alto);
        if nf > 256 || w.checked_mul(h)? > self.orden.len() * 24 {
            return None;
        }
        let prog = programas();
        let cob = elegir_por_indice(self.orden.len() * 8, Regla::NoNula, |i| {
            let c = self.orden[i / 8];
            let (x, y) = (&self.x[c.x as usize], &self.y[c.y as usize]);
            let (a, n) = if i % 8 < 4 {
                (2 * (i % 8), 2)
            } else {
                (8 + 4 * (i % 8 - 4), 4)
            };
            prog[c.orden as usize][a..a + n]
                .iter()
                .map(|&[u, v, p, q]| [x[u], y[v], x[p], y[q]])
                .collect::<Vec<_>>()
        });
        let regla = match cob {
            Cobertura::Area(r) => r,
            Cobertura::Estadistica => Regla::Estadistica,
        };
        let intervalos: Vec<_> = self
            .y
            .iter()
            .map(|y| {
                let a = (y[0].min(y[5]) as usize / alto).min(nf);
                let b = (y[0].max(y[5]).ceil() as usize).div_ceil(alto).min(nf);
                a..b
            })
            .collect();
        // La frecuencia de cada fila puede ser muy distinta. Limitar el
        // índice por las visitas reales, sin suponer una cuadrícula densa.
        let visitas = self
            .orden
            .iter()
            .try_fold(0usize, |n, c| n.checked_add(intervalos[c.y as usize].len()))?;
        if visitas > 4 * self.orden.len() {
            return None;
        }
        let mut bandas = vec![Vec::<u32>::new(); nf];
        for (i, c) in self.orden.iter().enumerate() {
            for b in intervalos[c.y as usize].clone() {
                bandas[b].push(i as u32);
            }
        }
        let columnas = proyeccion::columnas(&self.x, self.caja[0].floor());
        Some(composicion::Huellas::desde_areas(
            w,
            h,
            hilos,
            equipo,
            self.caja,
            regla,
            it.est.traz.rgb,
            it.est.ca_traz.clamp(0.0, 1.0),
            |j, acc| {
                proyeccion::pintar(&columnas, &self.y, &self.orden, &bandas[j], acc);
            },
        ))
    }
}

pub(super) fn intentar(
    it: &mut Interprete<'_>,
    d: &[u8],
    tr: &Trazo,
    hilos: usize,
    equipo: usize,
) -> Option<()> {
    let m = it.est.ctm;
    let r = it.est.trazo.ancho * 0.5;
    if !it.camino.is_empty()
        || it.recorte_pend.is_some()
        || !it.est.trazo.guiones.is_empty()
        || it.est.modo != Modo::Normal
        || it.est.mascara.is_some()
        || it.est.recortes != 0
        || it.est.traz.espacio.es_patron()
        || !it.est.ca_traz.is_finite()
        || !it.est.traz.rgb.iter().all(|c| c.is_finite())
        || it.est.trazo.union != Union::Redonda
        || m.b != 0.0
        || m.c != 0.0
        || m.a == 0.0
        || m.d == 0.0
        || !m.es_finita()
        || !(1e-80..=1e80).contains(&r)
        || !(m.escala_max() * r < 1.0)
        || it.lista.ancho == 0
        || it.lista.alto == 0
        || it.lista.ancho > 1 << 23
        || it.lista.alto > 1 << 23
        || it.lista.ancho.checked_mul(it.lista.alto).is_none()
    {
        return None;
    }
    let t = std::time::Instant::now();
    let descartado = AtomicBool::new(false);
    let partes = mapear(tr.cortes.len() - 1, equipo, |j| {
        if descartado.load(Ordering::Relaxed) {
            return None;
        }
        let mut sub = Interprete::new(
            it.doc,
            it.caches,
            it.lista.ancho,
            it.lista.alto,
            it.ctm_base,
            it.est.recursos.clone(),
        );
        sub.hilos = 1;
        sub.ejecutar(&d[tr.cortes[j]..tr.cortes[j + 1]]);
        let parte = leer(&sub, m, r);
        if parte.is_none() {
            descartado.store(true, Ordering::Relaxed);
        }
        parte
    });
    let partes = partes.into_iter().collect::<Option<Vec<_>>>()?;
    let (actual, inicio) = (partes.last()?.actual, partes.last()?.inicio);
    let leido = t.elapsed();
    let producto = Pares::reunir(partes)?;
    let certificado = t.elapsed();
    let huellas = producto.raster(it, hilos, equipo)?;
    let terminado = t.elapsed();
    if std::env::var_os("PDFINITIVO_TRAZA").is_some() {
        // Diagnóstico fuera de la ruta de medición. La identidad de la
        // imagen no requiere que exista un producto cartesiano completo.
        let nx = producto.x.len();
        let pares = match nx.checked_mul(producto.y.len()) {
            Some(n) if n <= producto.orden.len() * 2 => {
                let mut vistos = vec![false; n];
                for c in &producto.orden {
                    vistos[nx * c.y as usize + c.x as usize] = true;
                }
                vistos.iter().filter(|&&b| b).count().to_string()
            }
            _ => "sin_contar".to_string(),
        };
        eprintln!(
            "ejes x={} y={} apariciones={} distintas={pares} equipo={equipo} lectura {:?} validar {:?} raster {:?}",
            producto.x.len(),
            producto.y.len(),
            producto.orden.len(),
            leido,
            certificado - leido,
            terminado - certificado
        );
    }
    it.lista.ordenes.push(Orden::Huellas(Box::new(huellas)));
    it.actual = actual;
    it.inicio = inicio;
    Some(())
}
