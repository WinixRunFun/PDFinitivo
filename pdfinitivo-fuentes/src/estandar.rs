//! Sustitutos integrados de las 14 fuentes estándar de PDF.
//!
//! - Helvetica, Times y Courier → Liberation Sans, Serif y Mono 2.1.5 (SIL OFL 1.1), con las
//!   mismas métricas que Arial, Times New Roman y Courier New (y, por tanto, que las originales
//!   de Adobe salvo diferencias mínimas).
//! - Symbol y ZapfDingbats → DejaVu Sans 2.37 (licencia Bitstream Vera, permisiva) buscando
//!   cada glifo por su equivalente Unicode. Sus métricas no coinciden: el llamador debe
//!   escalar cada glifo al ancho de `/Widths` o de `metricas::ancho`.
//!
//! Licencias junto a los ficheros, en `datos/`.

use std::sync::OnceLock;

use crate::codificaciones::{self, Codificacion};
use crate::Fuente;

static LIBERATION: [&[u8]; 12] = [
    include_bytes!("../datos/liberation/LiberationSans-Regular.ttf"),
    include_bytes!("../datos/liberation/LiberationSans-Bold.ttf"),
    include_bytes!("../datos/liberation/LiberationSans-Italic.ttf"),
    include_bytes!("../datos/liberation/LiberationSans-BoldItalic.ttf"),
    include_bytes!("../datos/liberation/LiberationSerif-Regular.ttf"),
    include_bytes!("../datos/liberation/LiberationSerif-Bold.ttf"),
    include_bytes!("../datos/liberation/LiberationSerif-Italic.ttf"),
    include_bytes!("../datos/liberation/LiberationSerif-BoldItalic.ttf"),
    include_bytes!("../datos/liberation/LiberationMono-Regular.ttf"),
    include_bytes!("../datos/liberation/LiberationMono-Bold.ttf"),
    include_bytes!("../datos/liberation/LiberationMono-Italic.ttf"),
    include_bytes!("../datos/liberation/LiberationMono-BoldItalic.ttf"),
];
static DEJAVU: &[u8] = include_bytes!("../datos/dejavu/DejaVuSans.ttf");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Familia {
    Sans,
    Serif,
    Mono,
    Simbolo,
    Dingbats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clase {
    pub familia: Familia,
    pub negrita: bool,
    pub cursiva: bool,
}

impl Clase {
    fn estilo(&self) -> usize {
        self.negrita as usize + 2 * self.cursiva as usize
    }

    /// 0..12 Liberation, 12 Symbol, 13 ZapfDingbats.
    fn indice(&self) -> usize {
        match self.familia {
            Familia::Sans => self.estilo(),
            Familia::Serif => 4 + self.estilo(),
            Familia::Mono => 8 + self.estilo(),
            Familia::Simbolo => 12,
            Familia::Dingbats => 13,
        }
    }

    pub fn nombre_core14(&self) -> &'static str {
        const N: [&str; 14] = [
            "Helvetica",
            "Helvetica-Bold",
            "Helvetica-Oblique",
            "Helvetica-BoldOblique",
            "Times-Roman",
            "Times-Bold",
            "Times-Italic",
            "Times-BoldItalic",
            "Courier",
            "Courier-Bold",
            "Courier-Oblique",
            "Courier-BoldOblique",
            "Symbol",
            "ZapfDingbats",
        ];
        N[self.indice()]
    }
}

/// Clasifica un `/BaseFont`. Con `laxo == false` solo reconoce las 14 y sus alias
/// conocidos; con `laxo == true` adivina la familia por palabras clave (sans por defecto).
pub fn clasificar(nombre: &str, laxo: bool) -> Option<Clase> {
    // Quita el prefijo de subconjunto «ABCDEF+».
    let nombre = match nombre.split_once('+') {
        Some((p, r)) if p.len() == 6 && p.bytes().all(|b| b.is_ascii_uppercase()) => r,
        _ => nombre,
    };
    let nombre = nombre.trim_start_matches('/');
    let n: String = nombre
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | ',' | '_'))
        .flat_map(char::to_lowercase)
        .collect();
    let empieza = |ps: &[&str]| ps.iter().any(|p| n.starts_with(p));
    let contiene = |ps: &[&str]| ps.iter().any(|p| n.contains(p));

    let familia = if empieza(&["helvetica", "arial", "liberationsans", "arimo", "nimbussans"]) {
        Familia::Sans
    } else if empieza(&["times", "liberationserif", "tinos", "nimbusroman"]) {
        Familia::Serif
    } else if empieza(&["courier", "liberationmono", "cousine", "nimbusmono"]) {
        Familia::Mono
    } else if empieza(&["symbol", "standardsymbol"]) {
        Familia::Simbolo
    } else if empieza(&["zapfdingbats", "itczapfdingbats", "dingbats"]) {
        Familia::Dingbats
    } else if !laxo {
        return None;
    } else if contiene(&["mono", "courier", "consol", "typewriter", "fixed", "code"]) {
        Familia::Mono
    } else if contiene(&["dingbat"]) {
        Familia::Dingbats
    } else if contiene(&["symbol"]) {
        Familia::Simbolo
    } else if (n.contains("serif") && !n.contains("sans"))
        || contiene(&[
            "times", "roman", "georgia", "garamond", "bookman", "palatino", "minion", "cambria",
            "century", "schoolbook", "didot", "bodoni", "baskerville", "caslon", "book antiqua",
            "constantia",
        ])
    {
        Familia::Serif
    } else {
        Familia::Sans
    };
    if matches!(familia, Familia::Simbolo | Familia::Dingbats) {
        return Some(Clase { familia, negrita: false, cursiva: false });
    }
    let negrita = contiene(&["bold", "black", "heavy", "demi", "semibold", "fett"]);
    // Parte de estilo: lo que va tras el último '-' o ','.
    let estilo = nombre
        .rsplit(['-', ','])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let cursiva = contiene(&["italic", "oblique", "slanted", "kursiv", "inclined"])
        || (estilo.len() < nombre.len()
            && (estilo.ends_with("it") || estilo.ends_with("itmt") || estilo.ends_with("ital")));
    Some(Clase { familia, negrita, cursiva })
}

pub fn fuente(nombre_base: &str) -> Fuente {
    static CACHE: [OnceLock<Fuente>; 14] = [const { OnceLock::new() }; 14];
    let clase = clasificar(nombre_base, true).expect("modo laxo siempre clasifica");
    let i = clase.indice();
    CACHE[i]
        .get_or_init(|| match clase.familia {
            Familia::Simbolo => Fuente::desde_estatico(DEJAVU, Some(codificaciones::SYMBOL), true),
            Familia::Dingbats => {
                Fuente::desde_estatico(DEJAVU, Some(codificaciones::ZAPF_DINGBATS), false)
            }
            _ => Fuente::desde_estatico(LIBERATION[i], Some(ESTANDAR_TEXTO), false),
        })
        .clone()
}

static ESTANDAR_TEXTO: &Codificacion = &crate::generado::tablas::ESTANDAR;

/// Nombres propios de la fuente Symbol que la AGL manda al área privada (0xF8xx) o que
/// DejaVu no tiene; aquí van a su equivalente Unicode estándar (candidatos por orden).
pub fn simbolo_a_unicode(n: &str) -> &'static [char] {
    let u: &[char] = match n {
        "copyrightsans" | "copyrightserif" => &['\u{00A9}'],
        "registersans" | "registerserif" => &['\u{00AE}'],
        "trademarksans" | "trademarkserif" => &['\u{2122}'],
        "arrowvertex" => &['\u{23D0}', '\u{2502}', '|'],
        "arrowhorizex" => &['\u{23AF}', '\u{2500}', '\u{2014}'],
        "radicalex" => &['\u{203E}'],
        "parenlefttp" => &['\u{239B}'],
        "parenleftex" => &['\u{239C}'],
        "parenleftbt" => &['\u{239D}'],
        "parenrighttp" => &['\u{239E}'],
        "parenrightex" => &['\u{239F}'],
        "parenrightbt" => &['\u{23A0}'],
        "bracketlefttp" => &['\u{23A1}'],
        "bracketleftex" => &['\u{23A2}'],
        "bracketleftbt" => &['\u{23A3}'],
        "bracketrighttp" => &['\u{23A4}'],
        "bracketrightex" => &['\u{23A5}'],
        "bracketrightbt" => &['\u{23A6}'],
        "bracelefttp" => &['\u{23A7}'],
        "braceleftmid" => &['\u{23A8}'],
        "braceleftbt" => &['\u{23A9}'],
        "braceex" => &['\u{23AA}'],
        "bracerighttp" => &['\u{23AB}'],
        "bracerightmid" => &['\u{23AC}'],
        "bracerightbt" => &['\u{23AD}'],
        "integraltp" => &['\u{2320}'],
        "integralex" => &['\u{23AE}'],
        "integralbt" => &['\u{2321}'],
        "angleleft" => &['\u{2329}', '\u{27E8}', '\u{3008}'],
        "angleright" => &['\u{232A}', '\u{27E9}', '\u{3009}'],
        "Omega" => &['\u{03A9}'],
        "Delta" => &['\u{0394}'],
        "mu" => &['\u{03BC}'],
        "minus" => &['\u{2212}'],
        "asteriskmath" => &['\u{2217}'],
        "apple" => &['\u{F8FF}'],
        _ => &[],
    };
    u
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn c(n: &str) -> &'static str {
        clasificar(n, false).map(|c| c.nombre_core14()).unwrap_or("-")
    }

    #[test]
    fn alias() {
        assert_eq!(c("Helvetica"), "Helvetica");
        assert_eq!(c("Arial"), "Helvetica");
        assert_eq!(c("ArialMT"), "Helvetica");
        assert_eq!(c("Arial,Bold"), "Helvetica-Bold");
        assert_eq!(c("Arial-BoldItalicMT"), "Helvetica-BoldOblique");
        assert_eq!(c("Arial-ItalicMT"), "Helvetica-Oblique");
        assert_eq!(c("Helvetica-Oblique"), "Helvetica-Oblique");
        assert_eq!(c("ABCDEF+Helvetica-Bold"), "Helvetica-Bold");
        assert_eq!(c("Times-Roman"), "Times-Roman");
        assert_eq!(c("TimesNewRoman"), "Times-Roman");
        assert_eq!(c("TimesNewRomanPS-BoldItalicMT"), "Times-BoldItalic");
        assert_eq!(c("TimesNewRoman,Italic"), "Times-Italic");
        assert_eq!(c("Times-BoldItalic"), "Times-BoldItalic");
        assert_eq!(c("CourierNew"), "Courier");
        assert_eq!(c("CourierNewPS-BoldMT"), "Courier-Bold");
        assert_eq!(c("Courier-BoldOblique"), "Courier-BoldOblique");
        assert_eq!(c("Symbol"), "Symbol");
        assert_eq!(c("SymbolMT"), "Symbol");
        assert_eq!(c("ZapfDingbats"), "ZapfDingbats");
        assert_eq!(c("Verdana"), "-");
        assert_eq!(
            clasificar("Georgia-Italic", true).unwrap().nombre_core14(),
            "Times-Italic"
        );
        assert_eq!(clasificar("Verdana", true).unwrap().nombre_core14(), "Helvetica");
        assert_eq!(clasificar("Consolas-Bold", true).unwrap().nombre_core14(), "Courier-Bold");
    }
}
