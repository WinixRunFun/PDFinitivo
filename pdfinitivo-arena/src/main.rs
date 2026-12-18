//! Adaptador para la PDF arena. Protocolo de `medir/adaptadores/comun.h`:
//!   pdfinitivo-arena FICHERO.pdf LADO_PX PREFIJO PAGINA [PAGINA...]
//! Una línea JSON por paso; escribir el PPM queda fuera de la medición.

use std::io::Write;
use std::time::Instant;

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("uso: {} FICHERO LADO_PX PREFIJO PAGINA [PAGINA...]", a[0]);
        std::process::exit(2);
    }
    let (fichero, lado, prefijo) = (&a[1], a[2].parse::<u32>().unwrap_or(1000), &a[3]);
    let out = std::io::stdout();
    let mut out = out.lock();
    let _ = writeln!(out, "{{\"paso\":\"motor\",\"nombre\":\"PDFinitivo\",\"version\":{}}}", json_str(env!("CARGO_PKG_VERSION")));
    let _ = out.flush();

    let t = Instant::now();
    let doc = match pdfinitivo_motor::Motor::abrir(std::path::Path::new(fichero)) {
        Ok(d) => d,
        Err(e) => {
            let _ = writeln!(out, "{{\"paso\":\"abrir\",\"error\":{}}}", json_str(&e.to_string()));
            std::process::exit(1);
        }
    };
    let n = doc.num_paginas();
    let _ = writeln!(out, "{{\"paso\":\"abrir\",\"s\":{:.6},\"paginas\":{}}}", t.elapsed().as_secs_f64(), n);
    let _ = out.flush();

    let mut fallos = 0;
    for p in &a[4..] {
        let p: usize = p.parse().unwrap_or(0);
        if p < 1 || p > n {
            let _ = writeln!(out, "{{\"paso\":\"pagina\",\"n\":{},\"error\":\"la página no existe\"}}", p);
            fallos += 1;
            continue;
        }
        let t = Instant::now();
        match doc.dibujar(p - 1, lado) {
            Ok(img) => {
                let s = t.elapsed().as_secs_f64();
                let _ = writeln!(
                    out,
                    "{{\"paso\":\"pagina\",\"n\":{},\"s\":{:.6},\"pt\":[{:.3},{:.3}],\"px\":[{},{}]}}",
                    p, s, img.pt.0, img.pt.1, img.ancho, img.alto
                );
                let _ = out.flush();
                let ruta = format!("{}_p{}.ppm", prefijo, p);
                if let Ok(mut f) = std::fs::File::create(&ruta) {
                    let _ = write!(f, "P6\n{} {}\n255\n", img.ancho, img.alto);
                    let _ = f.write_all(&img.rgb);
                }
            }
            Err(e) => {
                let _ = writeln!(out, "{{\"paso\":\"pagina\",\"n\":{},\"error\":{}}}", p, json_str(&e));
                fallos += 1;
            }
        }
        let _ = out.flush();
    }
    std::process::exit(if fallos > 0 { 1 } else { 0 });
}
