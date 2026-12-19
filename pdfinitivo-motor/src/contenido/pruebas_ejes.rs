use super::*;
use crate::{composicion::renderizar, documento::Documento, raster::Acumulador};

fn doc() -> Documento {
    Documento::desde_bytes(b"%PDF-1.6\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF".to_vec())
        .unwrap()
}

fn pagina(duplicar: bool) -> (Vec<u8>, Trazo) {
    use std::fmt::Write;
    let mut texto = String::new();
    let mut cortes = Vec::new();
    // 37 x 31 celdas, ancho y separación variables. Un recorrido permutado
    // fuerza las ocho orientaciones y evita depender del orden por filas.
    for k in 0..37 * 31 {
        if k % 173 == 0 {
            cortes.push(texto.len());
        }
        let num = if duplicar && k == 71 {
            0
        } else {
            (k * 127) % (37 * 31)
        };
        let (i, j) = (num % 37, num / 37);
        let x = 2.0 + 2.25 * i as f64;
        let y = 1.5 + 2.0 * j as f64;
        let w = 1.25 + (i % 3) as f64 * 0.25;
        let h = 1.0 + (j % 5) as f64 * 0.25;
        if k % 11 == 0 {
            write!(texto, " {x} {y} {w} {h} re").unwrap();
        } else {
            let c = k % 4;
            let s = if k & 4 != 0 { 1 } else { 2 };
            for (p, esq) in [c, c ^ s, c ^ 3, c ^ 3 ^ s].into_iter().enumerate() {
                let xx = if esq & 1 == 0 { x } else { x + w };
                let yy = if esq & 2 == 0 { y } else { y + h };
                write!(texto, " {xx} {yy} {}", if p == 0 { "m" } else { "l" }).unwrap();
            }
            texto.push_str(" h");
        }
    }
    cortes.push(texto.len());
    texto.push_str(" S");
    let fin = texto.len();
    (texto.into_bytes(), Trazo { cortes, fin })
}

fn crear<'a>(doc: &'a Documento, caches: &'a Caches, m: Matriz, ancho: f64) -> Interprete<'a> {
    let mut it = Interprete::new(doc, caches, 115, 91, m, Dic::nuevo(vec![]));
    it.est.trazo.union = Union::Redonda;
    it.est.trazo.ancho = ancho;
    it.est.traz.rgb = [0.35, 0.8, 0.3];
    it.est.ca_traz = 0.37;
    it.hilos = 1;
    it
}

#[test]
fn todas_las_orientaciones_escalas_y_reflejos() {
    let documento = doc();
    let caches = Caches::default();
    let (d, tr) = pagina(false);
    for m in [
        Matriz::ID,
        Matriz::new(1.13, 0., 0., -0.77, 1.3, 88.4),
        Matriz::new(-1.09, 0., 0., 1.056, 112.0, 1.21),
        Matriz::new(-0.74, 0., 0., -0.87, 98.25, 79.7),
    ] {
        for ancho in [0.09, 0.55, 0.91] {
            let mut base = crear(&documento, &caches, m, ancho);
            base.ejecutar(&d);
            for hilos in [2, 7] {
                let mut nueva = crear(&documento, &caches, m, ancho);
                assert!(intentar(&mut nueva, &d, &tr, hilos, 2).is_some());
                assert_eq!(nueva.actual, base.actual);
                assert_eq!(nueva.inicio, base.inicio);
                let a = renderizar(&base.lista, None, hilos);
                let b = renderizar(&nueva.lista, None, hilos);
                assert!(a.iter().any(|v| v[3] > 0.0));
                for (i, (v, w)) in a.iter().zip(&b).enumerate() {
                    assert_eq!(
                        v.map(f32::to_bits),
                        w.map(f32::to_bits),
                        "m={m:?} w={ancho} i={i}"
                    );
                }
            }
        }
    }
}

#[test]
fn igualdad_de_la_primera_diferencia_antes_de_integrar() {
    let documento = doc();
    let caches = Caches::default();
    let (d, tr) = pagina(false);
    let mut base = crear(&documento, &caches, Matriz::ID, 0.5);
    base.ejecutar(&d[..*tr.cortes.last().unwrap()]);
    let pr = Pares::reunir(vec![leer(&base, Matriz::ID, 0.25).unwrap()]).unwrap();
    let mut ap = Aplanador::new(base.lienzo);
    let mut t = Trazador::new(&mut ap, Matriz::ID, &base.est.trazo);
    for p in Interprete::polilineas(&base.camino, 0.15) {
        t.polilinea(&p);
    }
    let f = ap.terminar();
    assert_eq!(f.caja, pr.caja);
    let prog = programas();
    for (c, segs) in pr.orden.iter().zip(f.segs.chunks_exact(24)) {
        let x = pr.x[c.x as usize];
        let y = pr.y[c.y as usize];
        let exp = prog[c.orden as usize].map(|[a, b, i, j]| [x[a], y[b], x[i], y[j]]);
        assert_eq!(segs, exp);
    }
    let indices = (0..pr.orden.len() as u32).collect::<Vec<_>>();
    let columnas = proyeccion::columnas(&pr.x, 1.0);
    for y in (0..72).step_by(8) {
        let mut a = Acumulador::default();
        let mut b = Acumulador::default();
        a.preparar(1, y, 90, 8);
        b.preparar(1, y, 90, 8);
        a.forma(&f);
        proyeccion::pintar(&columnas, &pr.y, &pr.orden, &indices, &mut b);
        for (i, (v, w)) in a.a.iter().zip(&b.a).enumerate() {
            assert_eq!(v.to_bits(), w.to_bits(), "fila {y}, posición {i}");
        }
        assert_eq!(a.b, b.b);
    }
}

#[test]
fn mismo_numero_de_celdas_con_una_duplicada_y_una_ausente() {
    let documento = doc();
    let caches = Caches::default();
    let (d, tr) = pagina(true);
    let mut it = crear(&documento, &caches, Matriz::ID, 0.1);
    assert!(intentar(&mut it, &d, &tr, 2, 2).is_some());
    let mut base = crear(&documento, &caches, Matriz::ID, 0.1);
    base.ejecutar(&d);
    let mut completa = crear(&documento, &caches, Matriz::ID, 0.1);
    completa.ejecutar(&pagina(false).0);
    let esperado = renderizar(&base.lista, None, 2);
    assert_ne!(esperado, renderizar(&completa.lista, None, 2));
    assert_eq!(esperado, renderizar(&it.lista, None, 2));
}

#[test]
fn huecos_irregulares_con_menos_pares_que_cruces() {
    let documento = doc();
    let caches = Caches::default();
    let mut d = Vec::new();
    let mut cortes = vec![0];
    for j in 0..70 {
        for i in 0..95 {
            if (i * 13 + j * 7) % 17 < 12 {
                continue;
            }
            if d.len() - *cortes.last().unwrap() > 9000 {
                cortes.push(d.len());
            }
            d.extend_from_slice(format!(" {} {} 1.1 1.2 re", i + 2, j + 3).as_bytes());
        }
    }
    cortes.push(d.len());
    d.extend_from_slice(b" S");
    let tr = Trazo {
        cortes,
        fin: d.len(),
    };
    let mut it = crear(&documento, &caches, Matriz::ID, 0.39);
    assert!(intentar(&mut it, &d, &tr, 7, 2).is_some());
    let mut base = crear(&documento, &caches, Matriz::ID, 0.39);
    base.ejecutar(&d);
    assert_eq!(
        renderizar(&base.lista, None, 7),
        renderizar(&it.lista, None, 7)
    );
}

#[test]
fn rechazo_tardio_no_deja_tinta() {
    let documento = doc();
    let caches = Caches::default();
    let (mut d, mut tr) = pagina(false);
    d.truncate(*tr.cortes.last().unwrap());
    d.extend_from_slice(b" 2 3 m 4 5 l 4 7 l 3 6 l h");
    *tr.cortes.last_mut().unwrap() = d.len();
    d.extend_from_slice(b" S");
    tr.fin = d.len();
    let mut it = crear(&documento, &caches, Matriz::ID, 0.1);
    let previo = (it.actual, it.inicio);
    assert!(intentar(&mut it, &d, &tr, 2, 2).is_none());
    assert_eq!(previo, (it.actual, it.inicio));
    assert!(it.lista.ordenes.is_empty());
    it.hilos = 2;
    assert!(it.trazo_partido(&d, &tr));
    let mut base = crear(&documento, &caches, Matriz::ID, 0.1);
    base.ejecutar(&d);
    assert_eq!(
        renderizar(&it.lista, None, 2),
        renderizar(&base.lista, None, 2)
    );
}

#[test]
fn rechaza_ingletes_guiones_giro_recorte_y_circulos_grandes() {
    let documento = doc();
    let caches = Caches::default();
    let (d, tr) = pagina(false);
    for i in 0..6 {
        let mut it = crear(&documento, &caches, Matriz::ID, 0.2);
        match i {
            0 => it.est.trazo.union = Union::Inglete,
            1 => it.est.trazo.guiones = vec![1.0, 0.3],
            2 => it.est.ctm.b = 0.2,
            3 => it.est.recortes = 1,
            4 => it.est.trazo.ancho = 3.0,
            _ => it.est.ctm.e = -5.0,
        }
        assert!(intentar(&mut it, &d, &tr, 2, 1).is_none());
        assert!(it.lista.ordenes.is_empty());
    }
}
