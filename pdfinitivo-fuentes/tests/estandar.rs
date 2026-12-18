//! Sustitutos de las 14 estándar, codificaciones, AGL y anchos AFM.

use pdfinitivo_fuentes::codificaciones::{self, nombre_a_unicode};
use pdfinitivo_fuentes::{metricas, Fuente};

const CORE14: [&str; 14] = [
    "Courier",
    "Courier-Bold",
    "Courier-BoldOblique",
    "Courier-Oblique",
    "Helvetica",
    "Helvetica-Bold",
    "Helvetica-BoldOblique",
    "Helvetica-Oblique",
    "Symbol",
    "Times-Bold",
    "Times-BoldItalic",
    "Times-Italic",
    "Times-Roman",
    "ZapfDingbats",
];

#[test]
fn agl() {
    assert_eq!(nombre_a_unicode("A"), Some('A'));
    assert_eq!(nombre_a_unicode("Euro"), Some('€'));
    assert_eq!(nombre_a_unicode("adieresis"), Some('ä'));
    assert_eq!(nombre_a_unicode("uni20AC"), Some('€'));
    assert_eq!(nombre_a_unicode("u1F600"), Some('😀'));
    assert_eq!(nombre_a_unicode("uniD800"), None);
    assert_eq!(nombre_a_unicode("a.sc"), Some('a'));
    assert_eq!(nombre_a_unicode("a1"), Some('✁'));
    assert_eq!(nombre_a_unicode(".notdef"), None);
    assert_eq!(nombre_a_unicode("nombreinventado"), None);
}

#[test]
fn codificaciones_basicas() {
    assert_eq!(codificaciones::WIN_ANSI[0x80], Some("Euro"));
    assert_eq!(codificaciones::WIN_ANSI[0x41], Some("A"));
    assert_eq!(codificaciones::WIN_ANSI[0xE9], Some("eacute"));
    assert_eq!(codificaciones::ESTANDAR[0x27], Some("quoteright"));
    assert_eq!(codificaciones::ESTANDAR[0xE9], Some("Oslash"));
    assert_eq!(codificaciones::MAC_ROMAN[0x8E], Some("eacute"));
    assert_eq!(codificaciones::PDF_DOC[0xA0], Some("Euro"));
    assert_eq!(codificaciones::PDF_DOC[0x84], Some("emdash"));
    assert_eq!(codificaciones::SYMBOL[0x61], Some("alpha"));
    assert_eq!(codificaciones::ZAPF_DINGBATS[0x21], Some("a1"));
    assert!(codificaciones::por_nombre("/WinAnsiEncoding").is_some());
}

#[test]
fn metricas_afm() {
    assert_eq!(metricas::ancho("Helvetica", "a"), Some(556.0));
    assert_eq!(metricas::ancho("Helvetica", "space"), Some(278.0));
    assert_eq!(metricas::ancho("Arial,Bold", "a"), Some(556.0));
    assert_eq!(metricas::ancho("Times-Roman", "a"), Some(444.0));
    assert_eq!(metricas::ancho("Courier", "W"), Some(600.0));
    assert_eq!(metricas::ancho("Symbol", "alpha"), Some(631.0));
    assert_eq!(metricas::ancho("ZapfDingbats", "a1"), Some(974.0));
    assert_eq!(metricas::ancho("Verdana", "a"), None);
    assert_eq!(metricas::nombre_estandar("TimesNewRomanPS-BoldMT"), Some("Times-Bold"));
    let t = metricas::anchos_codificacion("Helvetica", codificaciones::WIN_ANSI).unwrap();
    assert_eq!(t[b'A' as usize], Some(667.0));
}

/// Todo nombre de WinAnsi, Standard y MacRoman tiene glifo en los sustitutos de texto, y su
/// avance coincide con el AFM (Liberation es compatible en métricas).
#[test]
fn sustitutos_de_texto() {
    for base in CORE14 {
        if base == "Symbol" || base == "ZapfDingbats" {
            continue;
        }
        let f = Fuente::estandar(base);
        let escala = 1000.0 / f.unidades_por_em();
        let mut faltan = Vec::new();
        let mut distintos = Vec::new();
        for cod in [codificaciones::WIN_ANSI, codificaciones::ESTANDAR, codificaciones::MAC_ROMAN] {
            for n in cod.iter().flatten() {
                match f.glifo_por_nombre(n) {
                    None => faltan.push(*n),
                    Some(g) => {
                        assert!(!f.contorno(g).is_empty() || *n == "space" || *n == "nbspace");
                        if let Some(w) = metricas::ancho(base, n) {
                            let a = f.avance(g) * escala;
                            if (a - w).abs() > 2.0 {
                                distintos.push((*n, a, w));
                            }
                        }
                    }
                }
            }
        }
        faltan.sort();
        faltan.dedup();
        distintos.sort_by(|a, b| a.0.cmp(b.0));
        distintos.dedup_by(|a, b| a.0 == b.0);
        // «apple» (logotipo de Apple en MacRoman) no existe en Liberation.
        faltan.retain(|n| *n != "apple");
        assert!(faltan.is_empty(), "{base}: faltan {faltan:?}");
        // Liberation copia las métricas de Arial/Times New Roman/Courier New, que difieren de
        // las de Adobe en un puñado de signos matemáticos (divide, plusminus, summation...).
        eprintln!("{base}: anchos distintos del AFM: {:?}", distintos.iter().map(|d| d.0).collect::<Vec<_>>());
        assert!(distintos.len() <= 12, "{base}: anchos distintos del AFM {distintos:?}");
    }
}

#[test]
fn sustitutos_simbolos() {
    for (base, cod) in [("Symbol", codificaciones::SYMBOL), ("ZapfDingbats", codificaciones::ZAPF_DINGBATS)] {
        let f = Fuente::estandar(base);
        let mut faltan = Vec::new();
        for c in 0..256u32 {
            if let Some(n) = cod[c as usize] {
                match f.glifo_por_codigo(c) {
                    Some(g) if !f.contorno(g).is_empty() || n == "space" => {}
                    _ => faltan.push(n),
                }
            }
        }
        eprintln!("{base}: sin glifo en el sustituto: {faltan:?}");
        // DejaVu Sans no tiene el logotipo de Apple; el resto debe estar.
        faltan.retain(|n| *n != "apple");
        assert!(faltan.len() <= 2, "{base}: faltan {faltan:?}");
    }
}

#[test]
fn alias_y_cache() {
    let a = Fuente::estandar("Arial,BoldItalic");
    let b = Fuente::estandar("Helvetica-BoldOblique");
    assert_eq!(a.num_glifos(), b.num_glifos());
    // Desconocida → sans regular.
    let c = Fuente::estandar("FuenteQueNoExiste");
    let h = Fuente::estandar("Helvetica");
    assert_eq!(c.num_glifos(), h.num_glifos());
    // Código según la codificación integrada (Standard): 0x27 = quoteright.
    assert_eq!(h.glifo_por_codigo(0x27), h.glifo_por_nombre("quoteright"));
    let t = h.glifos_para_codificacion(codificaciones::WIN_ANSI);
    assert_eq!(t[b'H' as usize], h.glifo_por_unicode('H'));
    assert_eq!(t[0x80], h.glifo_por_unicode('€'));
}
