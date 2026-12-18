mod comun;
use comun::*;
use pdfinitivo_inflate::*;

fn comprobar(nombre: &str, datos: &[u8], comp: &[u8], zlib: bool) {
    let mut out = Vec::new();
    if zlib {
        zlib_a_vec(comp, &mut out).unwrap_or_else(|e| panic!("{nombre}: {e}"));
    } else {
        let n = deflate_a_vec(comp, &mut out).unwrap_or_else(|e| panic!("{nombre}: {e}"));
        assert_eq!(n, comp.len(), "{nombre}: consumidos");
    }
    assert!(out == datos, "{nombre}: salida distinta ({} vs {})", out.len(), datos.len());
}

#[test]
fn todos_los_niveles() {
    for (nombre, datos) in conjuntos() {
        for nivel in 0..=9 {
            let z = zlib(&datos, nivel);
            comprobar(&format!("{nombre} z{nivel}"), &datos, &z, true);
            let d = deflate(&datos, nivel);
            comprobar(&format!("{nombre} d{nivel}"), &datos, &d, false);
        }
    }
}

#[test]
fn vaciados_y_bloques_mixtos() {
    for (nombre, datos) in conjuntos() {
        for &(nivel, trozo) in &[(1, 1000), (6, 7777), (9, 100), (0, 5000), (1, 3)] {
            if trozo < 100 && datos.len() > 200_000 {
                continue;
            }
            let z = zlib_vaciados(&datos, nivel, trozo);
            comprobar(&format!("{nombre} vaciado n{nivel} t{trozo}"), &datos, &z, true);
        }
    }
}

#[test]
fn salida_previa_se_conserva() {
    let datos = b"hola hola hola hola mundo".repeat(100);
    let z = zlib(&datos, 6);
    let mut out = b"PREFIJO".to_vec();
    zlib_a_vec(&z, &mut out).unwrap();
    assert_eq!(&out[..7], b"PREFIJO");
    assert_eq!(&out[7..], &datos[..]);
}

#[test]
fn sin_cabecera_zlib_es_crudo() {
    let datos = b"abcdefghijabcdefghij0123456789".repeat(50);
    let d = deflate(&datos, 9);
    let mut out = Vec::new();
    zlib_a_vec(&d, &mut out).unwrap();
    assert_eq!(out, datos);
}

#[test]
fn adler_malo_se_ignora() {
    let datos = b"datos con adler roto".repeat(30);
    let mut z = zlib(&datos, 6);
    let n = z.len();
    z[n - 1] ^= 0xff;
    let mut out = Vec::new();
    zlib_a_vec(&z, &mut out).unwrap();
    assert_eq!(out, datos);
    // Y sin adler en absoluto.
    let mut out = Vec::new();
    zlib_a_vec(&z[..n - 4], &mut out).unwrap();
    assert_eq!(out, datos);
}

#[test]
fn truncados_dan_prefijo_y_error() {
    for (nombre, datos) in conjuntos() {
        if datos.len() < 1000 {
            continue;
        }
        for nivel in [0, 1, 6] {
            let z = zlib(&datos, nivel);
            // Se quita el adler y luego cortes en varios puntos.
            let cuerpo = &z[..z.len() - 4];
            for frac in [1, 3, 5, 7, 9] {
                let corte = cuerpo.len() * frac / 10;
                let mut out = Vec::new();
                let r = zlib_a_vec(&cuerpo[..corte], &mut out);
                assert_eq!(r, Err(Error::Truncado), "{nombre} n{nivel} corte {corte}");
                assert!(out.len() <= datos.len() && out[..] == datos[..out.len()], "{nombre}: prefijo");
                assert!(!out.is_empty() || corte < 64, "{nombre}: algo decodificado");
            }
        }
    }
}

#[test]
fn corruptos_no_revientan() {
    let mut r = Rng(12345);
    for (_, datos) in conjuntos() {
        let z = zlib(&datos, 6);
        if z.len() < 10 {
            continue;
        }
        for _ in 0..200 {
            let mut c = z.clone();
            for _ in 0..1 + r.hasta(4) {
                let i = 2 + r.hasta(c.len() as u64 - 2) as usize;
                c[i] ^= 1 << r.hasta(8);
            }
            let mut out = Vec::new();
            let _ = zlib_a_vec(&c, &mut out);
            let mut inf = Inflador::zlib(&c);
            let mut b = [0u8; 4096];
            while let Ok(n) = inf.leer(&mut b) {
                if n == 0 {
                    break;
                }
            }
        }
    }
    // Basura pura.
    for _ in 0..2000 {
        let n = r.hasta(3000) as usize;
        let c: Vec<u8> = (0..n).map(|_| r.sig() as u8).collect();
        let mut out = Vec::new();
        let _ = deflate_a_vec(&c, &mut out);
    }
}

#[test]
fn inflador_streaming() {
    let mut r = Rng(777);
    for (nombre, datos) in conjuntos() {
        let z = zlib(&datos, 6);
        let mut inf = Inflador::zlib(&z);
        let mut out = Vec::new();
        let mut b = vec![0u8; 70_000];
        loop {
            let pide = 1 + r.hasta(b.len() as u64) as usize;
            let n = inf.leer(&mut b[..pide]).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&b[..n]);
        }
        assert!(out == datos, "{nombre}: inflador");
    }
}

#[test]
fn inflador_truncado() {
    let datos: Vec<u8> = (0..500_000u32).map(|i| (i * 2654435761u32 >> 24) as u8 ^ (i / 1000) as u8).collect();
    let z = zlib(&datos, 6);
    let corte = &z[..z.len() / 2];
    let mut inf = Inflador::zlib(corte);
    let mut out = Vec::new();
    let mut b = [0u8; 10_000];
    let err = loop {
        match inf.leer(&mut b) {
            Ok(0) => panic!("debería fallar"),
            Ok(n) => out.extend_from_slice(&b[..n]),
            Err(e) => break e,
        }
    };
    assert_eq!(err, Error::Truncado);
    assert!(out.len() > 100_000 && out[..] == datos[..out.len()]);
}
