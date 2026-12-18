//! Analiza todas las fuentes que encuentre en el sistema (C:\Windows\Fonts y algunas carpetas
//! conocidas con OTF/PFB) y comprueba contornos y anchos. Si no hay ninguna, no hace nada.

use pdfinitivo_fuentes::{Comando, Fuente};
use std::path::{Path, PathBuf};

fn ficheros(dir: &Path, ext: &[&str], salida: &mut Vec<PathBuf>, prof: u32) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if prof > 0 {
                ficheros(&p, ext, salida, prof - 1);
            }
        } else if let Some(x) = p.extension().and_then(|x| x.to_str()) {
            if ext.iter().any(|e| e.eq_ignore_ascii_case(x)) {
                salida.push(p);
            }
        }
    }
}

pub fn fuentes_sistema(ext: &[&str]) -> Vec<PathBuf> {
    let mut v = Vec::new();
    ficheros(Path::new("C:/Windows/Fonts"), ext, &mut v, 0);
    for d in [
        "C:/Program Files/Adobe/Acrobat DC/Resource/Font",
        
        
    ] {
        ficheros(Path::new(d), ext, &mut v, 1);
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let py = Path::new(&local).join("Python");
        ficheros(&py, &["pfb", "pfa"], &mut v, 8);
    }
    v.sort();
    v.dedup();
    v
}

/// Comprueba la forma de los comandos y que los puntos caen en la caja (con holgura).
pub fn revisar_contorno(c: &[Comando], caja: [f32; 4], holgura: f32) -> Result<(), String> {
    let mut abierto = false;
    let mut segs = 0;
    let fuera = |x: f32, y: f32| {
        !(x >= caja[0] - holgura
            && x <= caja[2] + holgura
            && y >= caja[1] - holgura
            && y <= caja[3] + holgura)
    };
    for k in c {
        let pts: Vec<(f32, f32)> = match *k {
            Comando::Mover(x, y) => {
                if abierto {
                    return Err("Mover con subcamino abierto".into());
                }
                abierto = true;
                segs = 0;
                vec![(x, y)]
            }
            Comando::Cerrar => {
                if !abierto || segs == 0 {
                    return Err("Cerrar sin subcamino".into());
                }
                abierto = false;
                vec![]
            }
            Comando::Linea(x, y) => vec![(x, y)],
            Comando::Cuadratica(a, b, x, y) => vec![(a, b), (x, y)],
            Comando::Cubica(a, b, c, d, x, y) => vec![(a, b), (c, d), (x, y)],
        };
        if !matches!(k, Comando::Mover(..) | Comando::Cerrar) {
            if !abierto {
                return Err("segmento sin Mover".into());
            }
            segs += 1;
        }
        for (x, y) in pts {
            if !x.is_finite() || !y.is_finite() {
                return Err("coordenada no finita".into());
            }
            if fuera(x, y) {
                return Err(format!("punto ({x}, {y}) fuera de la caja {caja:?}"));
            }
        }
    }
    if abierto {
        return Err("subcamino sin cerrar".into());
    }
    Ok(())
}

#[test]
fn fuentes_del_sistema() {
    let lista = fuentes_sistema(&["ttf", "otf", "ttc", "pfb", "pfa"]);
    if lista.is_empty() {
        eprintln!("sin fuentes del sistema: prueba omitida");
        return;
    }
    let mut total_glifos = 0u64;
    let mut problemas = Vec::new();
    let mut analizadas = 0;
    for p in &lista {
        let datos = std::fs::read(p).unwrap();
        // Ficheros con extensión de fuente que no lo son (p. ej. mstmc.ttf): fuera.
        let firma = datos.get(..4).unwrap_or(&[]);
        let parece = matches!(firma, [0, 1, 0, 0] | b"OTTO" | b"true" | b"ttcf" | [0x80, 1, ..] | [b'%', b'!', ..]);
        if !parece {
            continue;
        }
        let f = match Fuente::detectar(datos) {
            Ok(f) => f,
            Err(e) => {
                problemas.push(format!("{}: no analiza: {e}", p.display()));
                continue;
            }
        };
        analizadas += 1;
        let caja = f.caja();
        let upem = f.unidades_por_em();
        assert!(upem > 0.0 && upem.is_finite());
        // Holgura: hay fuentes con head.bbox algo optimista.
        let holgura = upem * 0.1;
        let mut malos = 0;
        let mut fuera_caja = 0;
        let mut primer_error = None;
        let mut anchos_distintos = 0;
        let mut v = Vec::new();
        for g in 0..f.num_glifos() {
            v.clear();
            f.contorno_en(g, &mut v);
            if let Err(e) = revisar_contorno(&v, caja, holgura) {
                if e.contains("fuera de la caja") {
                    fuera_caja += 1;
                } else {
                    malos += 1;
                }
                primer_error.get_or_insert(format!("gid {g}: {e}"));
            }
            let a = f.avance(g);
            assert!(a.is_finite());
            if let Some(b) = f.avance_programa(g) {
                if (a - b).abs() > 1.0 {
                    anchos_distintos += 1;
                }
            }
        }
        total_glifos += f.num_glifos() as u64;
        // Algunas fuentes reales traen la caja de `head`/FontBBox mal calculada para unos pocos
        // glifos (LatoWeb, Comic Sans): se tolera hasta un 1 %.
        if fuera_caja * 100 > f.num_glifos().max(1) {
            malos += fuera_caja;
        }
        if malos > 0 {
            problemas.push(format!(
                "{}: {malos}/{} glifos con problemas ({})",
                p.display(),
                f.num_glifos(),
                primer_error.unwrap()
            ));
        }
        if anchos_distintos > 0 {
            problemas.push(format!(
                "{}: {anchos_distintos} anchos del charstring distintos de hmtx",
                p.display()
            ));
        }
    }
    eprintln!("{analizadas}/{} fuentes, {total_glifos} glifos", lista.len());
    for p in &problemas {
        eprintln!("  {p}");
    }
    assert!(problemas.is_empty(), "{} problemas", problemas.len());
}
