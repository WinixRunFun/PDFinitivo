use super::*;
use crate::{composicion::renderizar, documento::Documento};

fn doc() -> Documento {
    Documento::desde_bytes(b"%PDF-1.6\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF".to_vec())
        .unwrap()
}

fn comparar(a: &Lista, b: &Lista, h: usize) {
    for fondo in [None, Some([0.75, 0.41, 0.16])] {
        let pa = renderizar(a, fondo, h);
        let pb = renderizar(b, fondo, h);
        assert!(pa.iter().any(|p| p[0] != fondo.map_or(0.0, |c| c[0])));
        assert_eq!(pa.len(), pb.len());
        for (i, (x, y)) in pa.iter().zip(pb.iter()).enumerate() {
            assert_eq!(
                x.map(f32::to_bits),
                y.map(f32::to_bits),
                "píxel {i}, hilos {h}"
            );
        }
    }
}

#[test]
fn capas_de_color_intercaladas_con_pintura_grande() {
    let documento = doc();
    let caches = Caches::default();
    let contenido = format!(
        "{} 0.9 0.15 0.1 rg 1 4 25 15 re f {}",
        "0.1 0.5 0.3 rg 4.7 7.7 0.8 1.4 re f* 1 0 0 rg 4.93 7.7 m 5.48 8.6 l 4.49 8.8 l h f "
            .repeat(120),
        "0 0.1 0.9 rg 4.92 7.75 0.86 0.9 re f 1 0 0 rg -0.5 15.92 2 0.41 re f ".repeat(80)
    );
    for h in [1, 2, 4, 8] {
        let crear = || {
            let mut it =
                Interprete::new(&documento, &caches, 32, 32, Matriz::ID, Dic::nuevo(vec![]));
            it.est.ca = 0.37;
            it.ejecutar(contenido.as_bytes());
            it.lista
        };
        let original = crear();
        let mut nueva = crear();
        composicion::transponer(&mut nueva, h);
        assert_eq!(nueva.ordenes.len(), 3);
        assert!(matches!(nueva.ordenes[0], Orden::Huellas(_)));
        comparar(&original, &nueva, h);
    }
}

#[test]
fn una_mascara_de_recorte_impide_transponer_el_lote() {
    let documento = doc();
    let caches = Caches::default();
    let mut it = Interprete::new(&documento, &caches, 32, 32, Matriz::ID, Dic::nuevo(vec![]));
    it.ejecutar(b"0 0 16 16 re W n");
    it.ejecutar(&b"2 2 0.5 0.4 re f ".repeat(90));
    let n = it.lista.ordenes.len();
    assert!(n > 32);
    composicion::transponer(&mut it.lista, 2);
    assert_eq!(it.lista.ordenes.len(), n);
    assert!(!it
        .lista
        .ordenes
        .iter()
        .any(|o| matches!(o, Orden::Huellas(_))));
}

#[test]
fn un_solo_trazo_de_muchos_subcaminos_conserva_cobertura_y_alfa() {
    let documento = doc();
    let caches = Caches::default();
    let mut datos = String::new();
    let mut cortes = Vec::new();
    for j in 0..12 {
        cortes.push(datos.len());
        for i in 0..160 {
            let x = (11 * i + 5 * j) % 39;
            let y = (7 * i + 19 * j) % 34;
            if i % 2 == 0 {
                datos.push_str(&format!("{x} {y} 0.8 0.9 re "));
            } else {
                datos.push_str(&format!("{x} {y} m 9 14 l 28 25 l h "));
            }
        }
    }
    cortes.push(datos.len());
    datos.push('S');
    let tr = Trazo {
        cortes,
        fin: datos.len(),
    };
    for h in [2, 3, 7] {
        let crear = || {
            let mut it =
                Interprete::new(&documento, &caches, 32, 32, Matriz::ID, Dic::nuevo(vec![]));
            it.hilos = h;
            it.est.trazo.ancho = 0.19;
            it.est.ca_traz = 0.52;
            it.est.traz.rgb = [0.35, 0.1, 0.7];
            it
        };
        let mut a = crear();
        let mut b = crear();
        a.ejecutar(datos.as_bytes());
        assert!(b.trazo_partido(datos.as_bytes(), &tr));
        if std::env::var_os("PDFINITIVO_SIN_HUELLAS").is_none() {
            assert!(matches!(b.lista.ordenes.as_slice(), [Orden::Huellas(_)]));
        }
        comparar(&a.lista, &b.lista, h);
    }
}

#[test]
fn el_plan_solo_separa_subcaminos_puros() {
    let mut d = Vec::new();
    for _ in 0..5 {
        d.extend_from_slice(b" % resto de la linea\n 2 3 m 1 7 l h ");
        d.extend(std::iter::repeat_n(b' ', PASO / 2));
    }
    d.extend_from_slice(b"2 8 3 6 re S");
    let (_, planes) = resumir(&d, true).unwrap();
    assert_eq!(planes.len(), 1);
    let cortes = &planes[0].cortes;
    assert!(cortes.len() >= 5 && planes[0].fin == d.len());
    let mut estado = d.clone();
    estado.truncate(d.len() - 1);
    estado.extend_from_slice(b"2 w S");
    assert!(resumir(&estado, true).unwrap().1.is_empty());
    *d.last_mut().unwrap() = b'B';
    assert!(resumir(&d, true).unwrap().1.is_empty());
}

/// Tres recortes seguidos sin `q`: queda su intersección, en una sola máscara, y `Q` la quita entera.
#[test]
fn recortes_seguidos_se_funden_y_se_deshacen_juntos() {
    let documento = doc();
    let caches = Caches::default();
    let contenido = "q 4 4 20 20 re W n 10 0 22 32 re W n 0 16 32 16 re W n 1 0 0 rg 0 0 32 32 re f Q \
                     0 0 1 rg 0 0 2 2 re f";
    let mut it = Interprete::new(&documento, &caches, 32, 32, Matriz::ID, Dic::nuevo(vec![]));
    it.ejecutar(contenido.as_bytes());
    let fundidos: Vec<bool> = it.lista.ordenes.iter()
        .filter_map(|o| if let Orden::Recortar { funde, .. } = o { Some(*funde) } else { None })
        .collect();
    assert_eq!(fundidos, [false, true, true]);
    assert_eq!(it.lista.ordenes.iter().filter(|o| matches!(o, Orden::FinRecorte)).count(), 1);
    for h in [1, 4] {
        let px = renderizar(&it.lista, Some([1.0, 1.0, 1.0]), h);
        for y in 0..32 {
            for x in 0..32 {
                let esperado = if (10..24).contains(&x) && (16..24).contains(&y) {
                    [1.0, 0.0, 0.0]
                } else if x < 2 && y < 2 {
                    [0.0, 0.0, 1.0]
                } else {
                    [1.0, 1.0, 1.0]
                };
                assert_eq!(px[y * 32 + x][..3], esperado, "píxel ({x}, {y}), hilos {h}");
            }
        }
    }
}
