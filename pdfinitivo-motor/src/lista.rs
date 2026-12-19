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
    /// Muchos subcaminos finos: solapamiento independiente, 1 - Π(1 - cᵢ).
    Estadistica,
}

pub enum Orden {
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
}

impl Lista {
    pub fn new(ancho: u32, alto: u32) -> Lista {
        Lista { ordenes: Vec::new(), ancho, alto }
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
