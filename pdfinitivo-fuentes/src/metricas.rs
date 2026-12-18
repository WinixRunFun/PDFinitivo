//! Anchos de las 14 fuentes estándar, de los AFM «Core 14» de Adobe (unidades de 1/1000 em).
//!
//! Los AFM se distribuyen libremente con su aviso (ver `datos/adobe/MustRead.html`); aquí solo
//! se conservan nombre de glifo y ancho WX.

use crate::generado::tablas;

/// Nombre canónico de las 14 estándar para un `/BaseFont` y sus alias habituales
/// (`Arial,Bold` → `Helvetica-Bold`, `TimesNewRomanPS-ItalicMT` → `Times-Italic`, ...).
/// `None` si el nombre no corresponde a ninguna de ellas.
pub fn nombre_estandar(fuente_base: &str) -> Option<&'static str> {
    crate::estandar::clasificar(fuente_base, false).map(|c| c.nombre_core14())
}

fn tabla(fuente_base: &str) -> Option<&'static [(&'static str, u16)]> {
    let canon = match tablas::ANCHOS.iter().find(|(n, _)| *n == fuente_base) {
        Some((_, t)) => return Some(t),
        None => nombre_estandar(fuente_base)?,
    };
    tablas::ANCHOS.iter().find(|(n, _)| *n == canon).map(|(_, t)| *t)
}

/// Ancho del glifo `nombre_glifo` en la fuente estándar `fuente_base` (o un alias suyo),
/// en milésimas de em. `None` si la fuente no es estándar o no tiene ese glifo.
pub fn ancho(fuente_base: &str, nombre_glifo: &str) -> Option<f32> {
    let t = tabla(fuente_base)?;
    t.binary_search_by(|(k, _)| k.as_bytes().cmp(nombre_glifo.as_bytes()))
        .ok()
        .map(|i| t[i].1 as f32)
}

/// Los 256 anchos de una fuente estándar para una codificación ya resuelta (con sus
/// `/Differences` aplicadas). Los códigos sin glifo dan `None`. Pensado para precalcular una
/// vez por fuente del documento.
pub fn anchos_codificacion(
    fuente_base: &str,
    codificacion: &[Option<&str>; 256],
) -> Option<Box<[Option<f32>; 256]>> {
    let t = tabla(fuente_base)?;
    let mut r = Box::new([None; 256]);
    for (i, n) in codificacion.iter().enumerate() {
        if let Some(n) = n {
            r[i] = t
                .binary_search_by(|(k, _)| k.as_bytes().cmp(n.as_bytes()))
                .ok()
                .map(|j| t[j].1 as f32);
        }
    }
    Some(r)
}
