mod comun;
use comun::*;
use pdfinitivo_inflate::*;
use std::sync::Mutex;

/// Decodifica en paralelo recogiendo los trozos y comprueba cobertura exacta y contenido.
fn paralelo_vec(z: &[u8], hilos: usize, trozo: usize, tope: usize) -> (Result<u64, Error>, Vec<u8>) {
    let partes: Mutex<Vec<(u64, Vec<u8>)>> = Mutex::new(Vec::new());
    let r = zlib_paralelo_param(z, hilos, trozo, tope, &|off, b| {
        assert!(!b.is_empty());
        partes.lock().unwrap().push((off, b.to_vec()));
    });
    let mut p = partes.into_inner().unwrap();
    p.sort_by_key(|x| x.0);
    let mut v = Vec::new();
    for (off, b) in p {
        assert_eq!(off as usize, v.len(), "huecos o solapes en la salida");
        v.extend_from_slice(&b);
    }
    (r, v)
}

fn comprobar(nombre: &str, datos: &[u8], z: &[u8]) {
    for &(hilos, trozo, tope) in &[(4, 1 << 16, 1 << 20), (8, 20_000, 1 << 17), (16, 3000, 1 << 14), (3, 1 << 18, 5000)] {
        let (r, v) = paralelo_vec(z, hilos, trozo, tope);
        assert!(r.is_ok(), "{nombre} h{hilos} t{trozo}: {r:?}");
        assert_eq!(r.unwrap() as usize, datos.len(), "{nombre} h{hilos} t{trozo}: tamaño");
        assert!(v == datos, "{nombre} h{hilos} t{trozo} tope{tope}: contenido distinto");
    }
}

fn grande(r: &mut Rng) -> Vec<(String, Vec<u8>)> {
    let mut v = conjuntos();
    // Imagen RGB con ruido más grande.
    let mut img = Vec::with_capacity(6 << 20);
    for y in 0..2000u32 {
        for x in 0..1000u32 {
            let n = (r.sig() & 3) as u8;
            let base = ((x as f32 * 0.0071).sin() * (y as f32 * 0.0053).cos() * 70.0 + 120.0) as u8;
            if x % 300 < 4 || y % 300 < 4 {
                img.extend_from_slice(&[235, 235, 235]);
            } else {
                img.extend_from_slice(&[base + n, base / 2 + 60 + n, 130 - base / 3 + n]);
            }
        }
    }
    v.push(("rgb_grande".into(), img));
    v.push(("aleatorio_3m".into(), (0..3_000_000).map(|_| r.sig() as u8).collect()));
    v
}

#[test]
fn niveles_en_paralelo() {
    let mut r = Rng(99);
    for (nombre, datos) in grande(&mut r) {
        for nivel in [0, 1, 6, 9] {
            let z = zlib(&datos, nivel);
            comprobar(&format!("{nombre} n{nivel}"), &datos, &z);
        }
    }
}

#[test]
fn bloques_mixtos_en_paralelo() {
    let mut r = Rng(5);
    for (nombre, datos) in grande(&mut r) {
        for &(nivel, t) in &[(1, 50_000), (6, 33_333), (0, 70_000), (9, 1_000_000)] {
            let z = zlib_vaciados(&datos, nivel, t);
            comprobar(&format!("{nombre} vaciado n{nivel} t{t}"), &datos, &z);
        }
    }
}

#[test]
fn igual_que_secuencial_con_basura_detras() {
    let mut r = Rng(17);
    let datos: Vec<u8> = (0..4_000_000u32).map(|i| ((i % 1000) as u8).wrapping_add((r.sig() & 1) as u8)).collect();
    for nivel in [1, 6] {
        let mut z = zlib(&datos, nivel);
        z.extend((0..100_000).map(|_| r.sig() as u8));
        let (res, v) = paralelo_vec(&z, 8, 40_000, 1 << 20);
        assert!(res.is_ok(), "{res:?}");
        assert!(v == datos);
    }
}

#[test]
fn truncado_en_paralelo() {
    let mut r = Rng(3);
    let datos: Vec<u8> = (0..3_000_000u32).map(|i| (i / 7) as u8 ^ (r.sig() & 3) as u8).collect();
    for nivel in [1, 6] {
        let z = zlib(&datos, nivel);
        let corte = &z[..z.len() * 2 / 3];
        let (res, v) = paralelo_vec(corte, 8, 30_000, 1 << 20);
        assert_eq!(res, Err(Error::Truncado));
        let mut sec = Vec::new();
        let _ = zlib_a_vec(corte, &mut sec);
        assert!(v.len() <= sec.len() && v[..] == sec[..v.len()], "prefijo del secuencial");
    }
}

#[test]
fn a_vec_y_api_publica() {
    let mut r = Rng(1234);
    let datos: Vec<u8> = (0..20_000_000u32).map(|i| ((i / 3) % 251) as u8 ^ ((r.sig() % 5 == 0) as u8)).collect();
    let z = zlib(&datos, 1);
    let v = zlib_paralelo_a_vec(&z, 8).unwrap();
    assert!(v == datos);
    let z = zlib(&datos, 6);
    let v = zlib_paralelo_a_vec(&z, 16).unwrap();
    assert!(v == datos);
}
