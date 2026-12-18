//! Codificaciones predefinidas de PDF (código de un byte → nombre de glifo) y la
//! Adobe Glyph List (nombre de glifo → Unicode).
//!
//! Notas:
//! - `WIN_ANSI` sigue la práctica de Acrobat: los huecos 0x7F, 0x81, 0x8D, 0x8F, 0x90 y 0x9D
//!   son `bullet`, 0xA0 es `space` y 0xAD es `hyphen` (ISO 32000-1, anexo D, nota 6).
//! - `SYMBOL` y `ZAPF_DINGBATS` son las codificaciones integradas de esas fuentes, sacadas de
//!   sus AFM.
//! - `EXPERT_CFF` es la codificación predefinida «Expert» de CFF (no es la de PDF).

use crate::generado::tablas;

/// Tabla de 256 nombres de glifo; `None` = código sin definir.
pub type Codificacion = [Option<&'static str>; 256];

pub static ESTANDAR: &Codificacion = &tablas::ESTANDAR;
pub static WIN_ANSI: &Codificacion = &tablas::WIN_ANSI;
pub static MAC_ROMAN: &Codificacion = &tablas::MAC_ROMAN;
pub static PDF_DOC: &Codificacion = &tablas::PDF_DOC;
pub static MAC_EXPERT: &Codificacion = &tablas::MAC_EXPERT;
pub static SYMBOL: &Codificacion = &tablas::SYMBOL;
pub static ZAPF_DINGBATS: &Codificacion = &tablas::ZAPF_DINGBATS;
pub static EXPERT_CFF: &Codificacion = &tablas::EXPERT_CFF;

/// Codificación por su nombre PDF (`WinAnsiEncoding`, `/MacRomanEncoding`, ...).
pub fn por_nombre(nombre: &str) -> Option<&'static Codificacion> {
    Some(match nombre.trim_start_matches('/') {
        "StandardEncoding" => ESTANDAR,
        "WinAnsiEncoding" => WIN_ANSI,
        "MacRomanEncoding" => MAC_ROMAN,
        "PDFDocEncoding" => PDF_DOC,
        "MacExpertEncoding" => MAC_EXPERT,
        "SymbolEncoding" => SYMBOL,
        "ZapfDingbatsEncoding" => ZAPF_DINGBATS,
        _ => return None,
    })
}

fn buscar(tabla: &[(&str, u32)], n: &str) -> Option<u32> {
    tabla
        .binary_search_by(|(k, _)| k.as_bytes().cmp(n.as_bytes()))
        .ok()
        .map(|i| tabla[i].1)
}

fn hex(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}

fn escalar(v: u32) -> Option<char> {
    if (0xD800..0xE000).contains(&v) {
        None
    } else {
        char::from_u32(v)
    }
}

/// Nombre de glifo → carácter Unicode según la Adobe Glyph List (incluida la lista de
/// ZapfDingbats `a1`…`a191`), y las formas `uniXXXX` y `uXXXX`…`uXXXXXX`.
/// Se descarta el sufijo tras el primer punto (`a.sc` → `a`). Los nombres de ligadura con
/// varios componentes (`f_i`, `uni00660069`) devuelven `None` salvo que estén en la lista.
pub fn nombre_a_unicode(n: &str) -> Option<char> {
    if let Some(v) = buscar(&tablas::AGL, n) {
        return char::from_u32(v);
    }
    let base = match n.find('.') {
        Some(0) => return None, // `.notdef`, `.null`
        Some(i) => &n[..i],
        None => n,
    };
    if base.len() != n.len() {
        if let Some(v) = buscar(&tablas::AGL, base) {
            return char::from_u32(v);
        }
    }
    if let Some(v) = buscar(&tablas::AGL_DINGBATS, base) {
        return char::from_u32(v);
    }
    if let Some(h) = base.strip_prefix("uni") {
        if h.len() == 4 {
            return hex(h).and_then(escalar);
        }
        return None;
    }
    if let Some(h) = base.strip_prefix('u') {
        if (4..=6).contains(&h.len()) {
            return hex(h).and_then(escalar);
        }
    }
    None
}
