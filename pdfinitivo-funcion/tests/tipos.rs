//! Funciones de los tipos 0, 2 y 3.

use pdfinitivo_funcion::{DefFuncion, Funcion};

fn ev(d: &DefFuncion, x: &[f64]) -> Vec<f64> {
    let f = Funcion::compilar(d).unwrap();
    let mut y = vec![0.0; f.salidas()];
    f.evaluar(x, &mut y);
    // El lote da lo mismo.
    let mut z = vec![0.0; f.salidas() * 2];
    let xs: Vec<f64> = x.iter().chain(x.iter()).copied().collect();
    f.evaluar_lote(&xs, &mut z, 2);
    assert_eq!(&z[..y.len()], &y[..]);
    assert_eq!(&z[y.len()..], &y[..]);
    y
}

fn cerca(a: &[f64], b: &[f64]) {
    assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-12), "{a:?} vs {b:?}");
}

fn muestreada(dominio: Vec<f64>, rango: Vec<f64>, tamano: Vec<u32>, bps: u32, datos: Vec<u8>) -> DefFuncion {
    DefFuncion::Muestreada { dominio, rango, tamano, bits_por_muestra: bps, orden: 1, encode: None, decode: None, datos }
}

#[test]
fn tipo0_lineal_8_bits() {
    // 1 entrada, 3 salidas, 2 muestras: negro → blanco-ish.
    let d = muestreada(vec![0.0, 1.0], vec![0.0, 1.0, 0.0, 1.0, 0.0, 1.0], vec![2], 8, vec![0, 0, 0, 255, 51, 102]);
    cerca(&ev(&d, &[0.0]), &[0.0, 0.0, 0.0]);
    cerca(&ev(&d, &[1.0]), &[1.0, 0.2, 0.4]);
    cerca(&ev(&d, &[0.5]), &[0.5, 0.1, 0.2]);
    cerca(&ev(&d, &[7.0]), &[1.0, 0.2, 0.4]); // recorte del dominio
}

#[test]
fn tipo0_bilineal_y_bits_raros() {
    // 2x2 muestras de 4 bits: 0, 15 / 15, 0 → en el centro 7.5/15 = 0.5.
    let d = muestreada(vec![0.0, 1.0, 0.0, 1.0], vec![0.0, 1.0], vec![2, 2], 4, vec![0x0F, 0xF0]);
    cerca(&ev(&d, &[0.5, 0.5]), &[0.5]);
    cerca(&ev(&d, &[1.0, 0.0]), &[1.0]);
    cerca(&ev(&d, &[0.0, 1.0]), &[1.0]);
    cerca(&ev(&d, &[1.0, 1.0]), &[0.0]);
    cerca(&ev(&d, &[0.25, 0.0]), &[0.25]);
    // 12 y 32 bits.
    let d = muestreada(vec![0.0, 1.0], vec![0.0, 1.0], vec![2], 12, vec![0x00, 0x0F, 0xFF]);
    cerca(&ev(&d, &[1.0]), &[1.0]);
    let d = muestreada(vec![0.0, 1.0], vec![0.0, 1.0], vec![2], 32, vec![0, 0, 0, 0, 0x80, 0, 0, 0]);
    cerca(&ev(&d, &[1.0]), &[2147483648.0 / 4294967295.0]);
    // 1 bit.
    let d = muestreada(vec![0.0, 1.0], vec![0.0, 1.0], vec![3], 1, vec![0b0100_0000]);
    cerca(&ev(&d, &[0.5]), &[1.0]);
    cerca(&ev(&d, &[0.75]), &[0.5]);
}

#[test]
fn tipo0_encode_decode() {
    let d = DefFuncion::Muestreada {
        dominio: vec![0.0, 1.0],
        rango: vec![-10.0, 10.0],
        tamano: vec![3],
        bits_por_muestra: 8,
        orden: 3,
        encode: Some(vec![2.0, 0.0]), // invertido
        decode: Some(vec![-1.0, 1.0]),
        datos: vec![0, 255, 0],
    };
    cerca(&ev(&d, &[0.0]), &[-1.0]);
    cerca(&ev(&d, &[0.5]), &[1.0]);
    cerca(&ev(&d, &[0.25]), &[0.0]);
}

#[test]
fn tipo0_datos_cortos_no_fallan() {
    let d = muestreada(vec![0.0, 1.0], vec![0.0, 1.0], vec![4], 16, vec![0xFF]);
    let y = ev(&d, &[1.0]);
    assert_eq!(y, vec![0.0]);
}

#[test]
fn tipo2() {
    let d = DefFuncion::Exponencial { dominio: vec![0.0, 1.0], c0: None, c1: None, n: 2.0, rango: None };
    cerca(&ev(&d, &[0.5]), &[0.25]);
    let d = DefFuncion::Exponencial { dominio: vec![0.0, 1.0], c0: Some(vec![1.0, 0.0]), c1: Some(vec![0.0, 1.0]), n: 1.0, rango: None };
    cerca(&ev(&d, &[0.25]), &[0.75, 0.25]);
    cerca(&ev(&d, &[-3.0]), &[1.0, 0.0]);
    let d = DefFuncion::Exponencial { dominio: vec![0.0, 10.0], c0: Some(vec![0.0]), c1: Some(vec![1.0]), n: 1.0, rango: Some(vec![0.0, 2.0]) };
    cerca(&ev(&d, &[5.0]), &[2.0]);
    assert!(Funcion::compilar(&DefFuncion::Exponencial { dominio: vec![0.0, 1.0], c0: Some(vec![0.0]), c1: Some(vec![1.0, 2.0]), n: 1.0, rango: None }).is_err());
}

fn lineal(c0: f64, c1: f64) -> DefFuncion {
    DefFuncion::Exponencial { dominio: vec![0.0, 1.0], c0: Some(vec![c0]), c1: Some(vec![c1]), n: 1.0, rango: None }
}

#[test]
fn tipo3_cosida() {
    let d = DefFuncion::Cosida {
        dominio: vec![0.0, 1.0],
        funciones: vec![lineal(0.0, 1.0), lineal(10.0, 20.0)],
        limites: vec![0.5],
        encode: vec![0.0, 1.0, 1.0, 0.0],
        rango: None,
    };
    cerca(&ev(&d, &[0.0]), &[0.0]);
    cerca(&ev(&d, &[0.25]), &[0.5]);
    cerca(&ev(&d, &[0.5]), &[20.0]); // el límite pertenece a la función siguiente
    cerca(&ev(&d, &[0.75]), &[15.0]);
    cerca(&ev(&d, &[1.0]), &[10.0]); // último intervalo cerrado
    cerca(&ev(&d, &[2.0]), &[10.0]);
}

#[test]
fn tipo3_bordes() {
    // Domain0 = Bounds0: el primer subdominio es el punto x = Domain0.
    let d = DefFuncion::Cosida {
        dominio: vec![0.0, 1.0],
        funciones: vec![lineal(5.0, 5.0), lineal(0.0, 1.0)],
        limites: vec![0.0],
        encode: vec![0.0, 1.0, 0.0, 1.0],
        rango: Some(vec![0.0, 4.0]),
    };
    cerca(&ev(&d, &[0.0]), &[4.0]);
    cerca(&ev(&d, &[0.5]), &[0.5]);
    // Una sola función, y con un tipo 4 dentro.
    let d = DefFuncion::Cosida {
        dominio: vec![0.0, 2.0],
        funciones: vec![DefFuncion::PostScript { dominio: vec![0.0, 10.0], rango: vec![0.0, 100.0], codigo: b"{ dup mul }".to_vec() }],
        limites: vec![],
        encode: vec![0.0, 10.0],
        rango: None,
    };
    cerca(&ev(&d, &[1.0]), &[25.0]);
    assert!(Funcion::compilar(&DefFuncion::Cosida { dominio: vec![0.0, 1.0], funciones: vec![lineal(0.0, 1.0)], limites: vec![0.5], encode: vec![0.0, 1.0], rango: None }).is_err());
}

#[test]
fn send_sync_y_compartible() {
    fn es<T: Send + Sync + Clone>() {}
    es::<Funcion>();
    let f = Funcion::compilar(&lineal(0.0, 1.0)).unwrap();
    std::thread::scope(|s| {
        for i in 0..4 {
            let f = f.clone();
            s.spawn(move || {
                let mut y = [0.0];
                f.evaluar(&[i as f64 / 4.0], &mut y);
                assert_eq!(y[0], i as f64 / 4.0);
            });
        }
    });
}
