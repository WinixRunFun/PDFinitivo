//! Entradas truncadas, corruptas o basura: nunca pánico ni bucle sin fin.

use pdfinitivo_fuentes::Fuente;
use std::path::Path;

struct Azar(u64);
impl Azar {
    fn sig(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn hasta(&mut self, n: usize) -> usize {
        (self.sig() % n.max(1) as u64) as usize
    }
}

fn ejercitar(f: &Fuente) {
    let n = f.num_glifos();
    let _ = (f.unidades_por_em(), f.matriz(), f.caja(), f.es_cid());
    let paso = (n / 150).max(1);
    let mut v = Vec::new();
    let mut g = 0;
    while g < n.saturating_add(2) {
        v.clear();
        f.contorno_en(g, &mut v);
        let _ = f.avance(g);
        let _ = f.nombre_glifo(g);
        g += paso;
    }
    for c in [0u32, 32, 65, 0xE9, 255, 256, 0x4E00, 0xF041, u32::MAX] {
        let _ = f.glifo_por_codigo(c);
        let _ = f.glifo_por_cid(c);
        if let Some(ch) = char::from_u32(c) {
            let _ = f.glifo_por_unicode(ch);
        }
    }
    for nombre in ["A", "a", "space", ".notdef", "uni4E00", "Euro", "zzz"] {
        let _ = f.glifo_por_nombre(nombre);
    }
}

fn todas(d: &[u8]) {
    for f in [Fuente::truetype(d.to_vec()), Fuente::cff(d.to_vec()), Fuente::type1(d.to_vec())]
        .into_iter()
        .flatten()
    {
        ejercitar(&f);
    }
}

/// Extrae la tabla `CFF ` de un OpenType (como la incrustaría un PDF en FontFile3).
fn tabla_cff(d: &[u8]) -> Option<Vec<u8>> {
    let n = u16::from_be_bytes([d[4], d[5]]) as usize;
    for i in 0..n {
        let r = 12 + 16 * i;
        if &d[r..r + 4] == b"CFF " {
            let o = u32::from_be_bytes(d[r + 8..r + 12].try_into().ok()?) as usize;
            let l = u32::from_be_bytes(d[r + 12..r + 16].try_into().ok()?) as usize;
            return d.get(o..o + l).map(<[u8]>::to_vec);
        }
    }
    None
}

fn semillas() -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = vec![(
        "LiberationSans".into(),
        include_bytes!("../datos/liberation/LiberationSans-Regular.ttf").to_vec(),
    )];
    for p in [
        "C:/Windows/Fonts/times.ttf",
        "C:/Program Files/Adobe/Acrobat DC/Resource/Font/MinionPro-Regular.otf",
        "C:/Windows/Fonts/Gotham-Light.otf",
    ] {
        if let Ok(d) = std::fs::read(p) {
            if let Some(c) = tabla_cff(&d) {
                v.push((format!("{p} [CFF]"), c));
            }
            v.push((p.into(), d));
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let r = Path::new(&local)
            .join("Python/pythoncore-3.14-64/Lib/site-packages/reportlab/fonts");
        for n in ["_er_____.pfb", "sy______.pfb"] {
            if let Ok(d) = std::fs::read(r.join(n)) {
                v.push((n.into(), d));
            }
        }
    }
    v
}

#[test]
fn basura_y_vacios() {
    for d in [&[][..], &[0, 1, 0, 0], b"OTTO", b"ttcf\0\0\0\0", b"%!PS-AdobeFont", &[1, 0, 4, 1], &[0x80, 1, 255, 255, 255, 255]] {
        assert!(Fuente::truetype(d.to_vec()).is_err());
        assert!(Fuente::cff(d.to_vec()).is_err());
        assert!(Fuente::type1(d.to_vec()).is_err());
    }
    let mut az = Azar(0x9E37_79B9_7F4A_7C15);
    for _ in 0..2000 {
        let n = az.hasta(600);
        let mut d: Vec<u8> = (0..n).map(|_| az.sig() as u8).collect();
        // Con firmas válidas para llegar más hondo.
        match az.hasta(4) {
            0 if d.len() >= 4 => d[..4].copy_from_slice(&[0, 1, 0, 0]),
            1 if d.len() >= 4 => d[..4].copy_from_slice(b"OTTO"),
            2 if d.len() >= 4 => d[..4].copy_from_slice(&[1, 0, 4, 2]),
            3 if d.len() >= 2 => d[..2].copy_from_slice(b"%!"),
            _ => {}
        }
        todas(&d);
    }
}

#[test]
fn cff_desnudo_igual_que_opentype() {
    for p in [
        "C:/Program Files/Adobe/Acrobat DC/Resource/Font/MinionPro-Regular.otf",
    ] {
        let Ok(d) = std::fs::read(p) else { continue };
        let otf = Fuente::cff(d.clone()).unwrap();
        let cff = Fuente::cff(tabla_cff(&d).unwrap()).unwrap();
        assert_eq!(otf.num_glifos(), cff.num_glifos());
        for g in (0..otf.num_glifos()).step_by(7) {
            assert_eq!(otf.contorno(g), cff.contorno(g), "{p} gid {g}");
            assert!((otf.avance(g) - cff.avance(g)).abs() < 0.5, "{p} gid {g}");
        }
        if cff.es_cid() {
            // Con claves CID: el charset da CID → gid.
            assert!(cff.glifo_por_cid(1).is_some());
        } else {
            assert_eq!(cff.glifo_por_nombre("A"), otf.glifo_por_unicode('A'));
            assert_eq!(cff.glifo_por_codigo(b'A' as u32), cff.glifo_por_nombre("A"));
            assert_eq!(cff.glifo_por_unicode('é'), otf.glifo_por_unicode('é'));
        }
    }
}

#[test]
fn truncadas_y_corruptas() {
    let mut az = Azar(0xD1B5_4A32_D192_ED03);
    for (nombre, d) in semillas() {
        eprintln!("{nombre}: {} bytes", d.len());
        // Truncados: varios cortes repartidos y los primeros bytes.
        let mut cortes: Vec<usize> = (0..60).map(|k| d.len() * k / 60).collect();
        cortes.extend([1, 2, 3, 4, 5, 11, 12, 13, 50, 100, 300, 1000]);
        for c in cortes {
            if c < d.len() {
                todas(&d[..c]);
            }
        }
        // Corrupción: bytes sueltos y ráfagas de 0x00/0xFF, sobre todo en las cabeceras.
        let iteraciones: usize = std::env::var("PDFINITIVO_FUZZ_ITER").ok().and_then(|s| s.parse().ok()).unwrap_or(120);
        for it in 0..iteraciones {
            let mut m = d.clone();
            let zona = if it % 2 == 0 { m.len().min(4096) } else { m.len() };
            for _ in 0..1 + az.hasta(8) {
                let p = az.hasta(zona);
                match az.hasta(3) {
                    0 => m[p] = az.sig() as u8,
                    1 => {
                        for b in m.iter_mut().skip(p).take(4) {
                            *b = 0xFF;
                        }
                    }
                    _ => {
                        for b in m.iter_mut().skip(p).take(4) {
                            *b = 0;
                        }
                    }
                }
            }
            todas(&m);
        }
    }
}
