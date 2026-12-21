//! Lista de visualización: lo que el intérprete produce y el compositor dibuja por franjas.
//!
//! Todo se reduce a «cobertura × fuente»: una forma da la cobertura (relleno, trazo, recorte de una
//! imagen o de un sombreado) y la fuente da el color de cada píxel (color liso, sombreado,
//! imagen, patrón o textura).

use crate::raster::{Forma, Regla};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modo {
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Modo {
    pub fn de_nombre(n: &[u8]) -> Modo {
        match n {
            b"Multiply" => Modo::Multiply,
            b"Screen" => Modo::Screen,
            b"Overlay" => Modo::Overlay,
            b"Darken" => Modo::Darken,
            b"Lighten" => Modo::Lighten,
            b"ColorDodge" => Modo::ColorDodge,
            b"ColorBurn" => Modo::ColorBurn,
            b"HardLight" => Modo::HardLight,
            b"SoftLight" => Modo::SoftLight,
            b"Difference" => Modo::Difference,
            b"Exclusion" => Modo::Exclusion,
            b"Hue" => Modo::Hue,
            b"Saturation" => Modo::Saturation,
            b"Color" => Modo::Color,
            b"Luminosity" => Modo::Luminosity,
            _ => Modo::Normal,
        }
    }
}

/// Fuente de color por píxel: rellena `out` (premultiplicado RGBA) para la fila `y`, píxeles
/// `x0..x0+out.len()`, muestreando en los centros de píxel.
pub trait Pintor: Send + Sync {
    fn fila(&self, y: i32, x0: i32, out: &mut [[f32; 4]]);
    /// Filas de `ancho` píxeles que conviene pedir juntas con [`Pintor::bloque`].
    fn filas_por_bloque(&self, _ancho: usize) -> usize {
        1
    }
    /// Varias filas consecutivas desde `y`, una tras otra en `out` (`ancho` píxeles cada una).
    /// Da lo mismo que llamar a `fila` para cada una.
    fn bloque(&self, y: i32, x0: i32, ancho: usize, out: &mut [[f32; 4]]) {
        for (k, f) in out.chunks_mut(ancho.max(1)).enumerate() {
            self.fila(y + k as i32, x0, f);
        }
    }
    /// ¿Es opaco en todas partes? (permite atajos)
    fn opaco(&self) -> bool {
        false
    }
}

#[derive(Clone)]
pub enum Fuente {
    /// RGB no premultiplicado, opaco.
    Color([f32; 3]),
    Pintor(Arc<dyn Pintor>),
}

/// Máscara suave: un grupo que se dibuja aparte y del que se toma la luminosidad o el alfa.
pub struct Mascara {
    pub lista: Lista,
    pub luminosidad: bool,
    /// Color de fondo (BC) ya en RGB, para luminosidad.
    pub fondo: [f32; 3],
    /// Función de transferencia (TR) muestreada en 256 pasos, si la hay.
    pub transferencia: Option<Vec<f32>>,
}

#[derive(Clone)]
pub struct Comp {
    pub alfa: f32,
    pub modo: Modo,
    pub mascara: Option<Arc<Mascara>>,
}

impl Default for Comp {
    fn default() -> Self {
        Comp { alfa: 1.0, modo: Modo::Normal, mascara: None }
    }
}

/// Cómo convertir la acumulación de una forma en cobertura.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cobertura {
    /// Área exacta (la normal).
    Area(Regla),
    /// Muchas piezas finas que se pisan, con la regla no nula: la suma de áreas con signo no
    /// sabe cuánto se tapan unas a otras, y quien pueda ha de contar vueltas (`raster::Barrido`).
    Vueltas,
}

/// Lado de la rejilla de muestras de cada píxel en `Motas`.
pub const MOTAS_LADO: i64 = 4;

/// Unión de discos opacos de un mismo color, cada uno más pequeño que un píxel (los puntos
/// que deja un trazo de longitud cero con remate redondo). Un disco así no tiene borde que
/// suavizar, y pintarlos uno sobre otro acumula la tinta de los que se pisan; lo que se ve
/// es su unión. Se guarda por píxel qué muestras de una rejilla regular cubre algún disco.
pub struct Motas {
    pub col: [f32; 3],
    pub w: usize,
    pub h: usize,
    /// Altura de las franjas del compositor: una máscara por franja, vacía si nada la toca.
    pub alto: usize,
    pub bandas: Vec<Vec<u16>>,
}

impl Motas {
    pub fn new(col: [f32; 3], w: usize, h: usize, alto: usize) -> Motas {
        Motas { col, w, h, alto, bandas: vec![Vec::new(); h.div_ceil(alto.max(1))] }
    }

    /// Disco de centro (cx, cy) y radio r, en píxeles.
    #[inline]
    pub fn poner(&mut self, cx: f64, cy: f64, r: f64) {
        let l = MOTAS_LADO as f64;
        let (w, h) = (self.w as i64 * MOTAS_LADO, self.h as i64 * MOTAS_LADO);
        // Muestras en (i + ½)/lado.
        let x0 = (((cx - r) * l - 0.5).ceil() as i64).max(0);
        let x1 = (((cx + r) * l - 0.5).floor() as i64).min(w - 1);
        let y0 = (((cy - r) * l - 0.5).ceil() as i64).max(0);
        let y1 = (((cy + r) * l - 0.5).floor() as i64).min(h - 1);
        let r2 = r * r;
        for sy in y0..=y1 {
            let dy = (sy as f64 + 0.5) / l - cy;
            let py = (sy / MOTAS_LADO) as usize;
            for sx in x0..=x1 {
                let dx = (sx as f64 + 0.5) / l - cx;
                if dx * dx + dy * dy > r2 {
                    continue;
                }
                let banda = py / self.alto;
                let b = &mut self.bandas[banda];
                if b.is_empty() {
                    b.resize(self.w * self.alto.min(self.h - banda * self.alto), 0);
                }
                let i = (py - banda * self.alto) * self.w + (sx / MOTAS_LADO) as usize;
                b[i] |= 1 << ((sy % MOTAS_LADO) * MOTAS_LADO + sx % MOTAS_LADO);
            }
        }
    }
}

pub enum Orden {
    /// Discos diminutos de un color, ya reducidos a su unión.
    Motas(Box<Motas>),
    /// Pinturas ya rasterizadas, en orden por franja. Solo en la lista raíz.
    Huellas(Box<crate::composicion::Huellas>),
    Pintar { forma: Arc<Forma>, cob: Cobertura, fuente: Fuente, comp: Comp },
    /// Interseca el recorte actual con una forma. Se deshace con `FinRecorte`, salvo si `funde`:
    /// entonces estrecha el recorte anterior, que es del mismo nivel de `q`, y se deshace con él.
    Recortar { forma: Arc<Forma>, regla: Regla, funde: bool },
    FinRecorte,
    /// Grupo de transparencia. `caja`: región de dispositivo que puede tocar (x0, y0, x1, y1).
    GrupoIni { caja: [f32; 4], aislado: bool, knockout: bool },
    /// Compone el grupo abierto con su `comp`.
    GrupoFin { comp: Comp },
}

#[derive(Default)]
pub struct Lista {
    pub ordenes: Vec<Orden>,
    pub ancho: u32,
    pub alto: u32,
    /// Corridas de pinturas contiguas, calculadas la primera vez que una franja las pide.
    pub contiguas: std::sync::OnceLock<crate::composicion::contiguas::Contiguas>,
}

impl Lista {
    pub fn new(ancho: u32, alto: u32) -> Lista {
        Lista { ordenes: Vec::new(), ancho, alto, contiguas: Default::default() }
    }
}

/// Destruye las órdenes repartiendo el trabajo: los contornos de una página grande también
/// cuestan al liberarlos.
pub fn liberar(mut ordenes: Vec<Orden>, hilos: usize) {
    if hilos > 1 && ordenes.len() >= 65536 {
        let paso = ordenes.len().div_ceil(hilos);
        std::thread::scope(|s| {
            for parte in ordenes.chunks_mut(paso) {
                s.spawn(move || {
                    for o in parte {
                        *o = Orden::FinRecorte;
                    }
                });
            }
        });
    }
}
