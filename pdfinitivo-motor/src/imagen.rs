//! Imágenes (ISO 32000-1 §8.9): XObject e imágenes en línea.
//!
//! Solo se decodifica la parte visible, y ya reducida: cada texel de la textura es la media
//! exacta (filtro de caja) de un bloque fx×fy de píxeles de la imagen, con la textura a unas dos
//! veces la resolución del dispositivo. Las imágenes Flate de 8 bits sin predictor se reducen
//! en streaming mientras se inflan, con varios hilos (`pdfinitivo_inflate::zlib_paralelo`): la imagen
//! entera no llega a existir en memoria.

use crate::color::{self, Espacio};
use crate::contenido::{Interprete, Textura};
use crate::geom::Matriz;
use crate::lista::*;
use crate::objetos::*;
use crate::raster::{Aplanador, Regla};
use std::sync::{Arc, Mutex};

pub fn dibujar_xobjeto(it: &mut Interprete, s: &Arc<Stream>) {
    dibujar(it, s);
}

pub fn dibujar_en_linea(it: &mut Interprete, s: &Arc<Stream>) {
    dibujar(it, s);
}

/// Clave de imagen en línea (abreviada) o de XObject.
fn get2(it: &Interprete, d: &Dic, largo: &[u8], corto: &[u8]) -> Objeto {
    match d.get(largo).or_else(|| d.get(corto)) {
        Some(o) => it.doc.resolver(o),
        None => Objeto::Nulo,
    }
}

struct Params {
    w: usize,
    h: usize,
    bpc: u32,
    mascara: bool,
    espacio: Espacio,
    ncomp: usize,
    decode: Vec<f64>,
}

fn params(it: &Interprete, d: &Dic) -> Option<Params> {
    let w = get2(it, d, b"Width", b"W").entero()?;
    let h = get2(it, d, b"Height", b"H").entero()?;
    if w <= 0 || h <= 0 || w > 1 << 24 || h > 1 << 24 {
        return None;
    }
    let mascara = get2(it, d, b"ImageMask", b"IM").bool().unwrap_or(false);
    let bpc = if mascara { 1 } else { get2(it, d, b"BitsPerComponent", b"BPC").entero().unwrap_or(8) as u32 };
    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
        return None;
    }
    let espacio = if mascara {
        Espacio::Gris
    } else {
        let cs = get2(it, d, b"ColorSpace", b"CS");
        match &cs {
            Objeto::Nulo => Espacio::Gris,
            _ => color::cargar(it.doc, &cs, &it.est.recursos, 0),
        }
    };
    let ncomp = espacio.n().max(1);
    let mut decode = color::nums(it.doc, &get2(it, d, b"Decode", b"D"));
    if decode.len() < 2 * ncomp {
        decode = if mascara { vec![0.0, 1.0] } else { espacio.rango_decode(bpc) };
    }
    Some(Params { w: w as usize, h: h as usize, bpc, mascara, espacio, ncomp, decode })
}

/// Ventana visible de la imagen (en píxeles de la imagen) y factores de reducción.
struct Ventana {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    fx: usize,
    fy: usize,
    tw: usize,
    th: usize,
}

fn ventana(it: &Interprete, p: &Params, ctm: &Matriz) -> Option<Ventana> {
    // Imagen → usuario: (i, j) → (i/W, 1 − j/H).
    let im = Matriz::new(1.0 / p.w as f64, 0.0, 0.0, -1.0 / p.h as f64, 0.0, 1.0).por(ctm);
    let inv = im.inversa()?;
    let c = it.est.caja_recorte;
    let l = it.lienzo;
    let caja = [c[0].max(l[0] as f32) as f64, c[1].max(l[1] as f32) as f64, c[2].min(l[2] as f32) as f64, c[3].min(l[3] as f32) as f64];
    if !(caja[2] > caja[0] && caja[3] > caja[1]) {
        return None;
    }
    let v = inv.caja(caja);
    let x0 = v[0].floor().max(0.0) as usize;
    let y0 = v[1].floor().max(0.0) as usize;
    let x1 = (v[2].ceil().min(p.w as f64)) as usize;
    let y1 = (v[3].ceil().min(p.h as f64)) as usize;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    // Tamaño en el dispositivo de un píxel de la imagen, por eje.
    let px = (im.a.hypot(im.b)).max(1e-300);
    let py = (im.c.hypot(im.d)).max(1e-300);
    // Texel ≈ medio píxel de dispositivo.
    let mut fx = ((0.5 / px).floor() as usize).max(1);
    let mut fy = ((0.5 / py).floor() as usize).max(1);
    // Tope de textura: 16 Mtexels.
    while (x1 - x0).div_ceil(fx) * (y1 - y0).div_ceil(fy) > 16 << 20 {
        fx *= 2;
        fy *= 2;
    }
    // Alinear la ventana a los bloques.
    let x0 = x0 / fx * fx;
    let y0 = y0 / fy * fy;
    let tw = (x1 - x0).div_ceil(fx);
    let th = (y1 - y0).div_ceil(fy);
    Some(Ventana { x0, y0, x1, y1, fx, fy, tw, th })
}

fn dibujar(it: &mut Interprete, s: &Arc<Stream>) {
    if it.oculto > 0 || it.recorte_vacio() {
        return;
    }
    let d = s.dic.clone();
    let p = match params(it, &d) {
        Some(p) => p,
        None => return,
    };
    let ctm = it.est.ctm;
    let v = match ventana(it, &p, &ctm) {
        Some(v) => v,
        None => return,
    };
    // Texels: suma de componentes por bloque → color.
    let comps = match decodificar_reducida(it, s, &p, &v) {
        Some(c) => c,
        None => return,
    };
    let mut tex = a_textura(it, &p, &v, &comps);
    // Máscara suave o máscara de recorte.
    if !p.mascara {
        let sm = get2(it, &d, b"SMask", b"SMask");
        if let Some(ms) = sm.stream() {
            aplicar_mascara(it, ms, &v, &p, &mut tex, false);
        } else if let Some(ms) = get2(it, &d, b"Mask", b"Mask").stream() {
            aplicar_mascara(it, ms, &v, &p, &mut tex, true);
        }
    }
    // Forma: el paralelogramo de la ventana visible.
    let im = Matriz::new(1.0 / p.w as f64, 0.0, 0.0, -1.0 / p.h as f64, 0.0, 1.0).por(&ctm);
    let pts = [
        im.aplicar(v.x0 as f64, v.y0 as f64),
        im.aplicar(v.x1 as f64, v.y0 as f64),
        im.aplicar(v.x1 as f64, v.y1 as f64),
        im.aplicar(v.x0 as f64, v.y1 as f64),
    ];
    let mut ap = Aplanador::new(it.lienzo);
    ap.mover(pts[0].0, pts[0].1);
    for q in &pts[1..] {
        ap.linea(q.0, q.1);
    }
    ap.cerrar();
    let forma = ap.terminar();
    if forma.vacia() {
        return;
    }
    // Dispositivo → texel.
    let inv = match im.inversa() {
        Some(i) => i,
        None => return,
    };
    let a_tex = Matriz::new(1.0 / v.fx as f64, 0.0, 0.0, 1.0 / v.fy as f64, -(v.x0 as f64) / v.fx as f64, -(v.y0 as f64) / v.fy as f64);
    let inv = inv.por(&a_tex);
    let comp = Comp { alfa: it.est.ca, modo: it.est.modo, mascara: it.est.mascara.clone() };
    it.lista.ordenes.push(Orden::Pintar {
        forma: Arc::new(forma),
        cob: Cobertura::Area(Regla::NoNula),
        fuente: Fuente::Pintor(Arc::new(PintorImagen { tex: Arc::new(tex), inv })),
        comp,
    });
}

/// Medias por texel de los componentes (ya con /Decode aplicado, en [rango]), n por texel.
struct Reducida {
    n: usize,
    v: Vec<f32>,
}

fn decodificar_reducida(it: &Interprete, s: &Arc<Stream>, p: &Params, v: &Ventana) -> Option<Reducida> {
    let filtros = it.doc.filtros(s);
    let solo_flate = filtros.len() == 1
        && matches!(filtros[0].0.bytes(), b"FlateDecode" | b"Fl")
        && filtros[0].1.as_ref().map_or(true, |d| it.doc.get(d, b"Predictor").entero().unwrap_or(1) <= 1);
    let n = p.ncomp;
    let fila = (p.w * n * p.bpc as usize).div_ceil(8);
    // Muchos datos, 8 bits, Flate sin predictor: reducción en streaming.
    if solo_flate && p.bpc == 8 && (fila as u64) * (p.h as u64) > 64 << 20 {
        let crudo = it.doc.crudo(s);
        return Some(reducir_flujo(crudo, p, v, fila, it.hilos, Some(&|b| it.doc.datos.soltar(b))));
    }
    let dec = it.doc.decodificar(s);
    if let Some((filtro, parms)) = &dec.pendiente {
        let parm = |k: &[u8]| parms.as_ref().map(|d| it.doc.get(d, k)).unwrap_or(Objeto::Nulo);
        match filtro {
            crate::filtros::FiltroImagen::Dct if p.bpc == 8 => {
                if let Some(j) = crate::jpeg::decodificar(&dec.datos, parm(b"ColorTransform").entero()) {
                    if j.n == n && j.w >= p.w {
                        return Some(reducir_bytes(&j.datos, p, v, j.w * n));
                    }
                }
            }
            crate::filtros::FiltroImagen::Ccitt if p.bpc == 1 && n == 1 => {
                let columnas = parm(b"Columns").entero().unwrap_or(1728).clamp(1, 1 << 24) as usize;
                let par = crate::ccitt::Parametros {
                    k: parm(b"K").entero().unwrap_or(0),
                    columnas,
                    filas: p.h,
                    negro_es_1: parm(b"BlackIs1").bool().unwrap_or(false),
                    alinear_byte: parm(b"EncodedByteAlign").bool().unwrap_or(false),
                };
                if columnas >= p.w {
                    let datos = crate::ccitt::decodificar(&dec.datos, &par);
                    // Las filas que falten, en blanco, sin reservarlas: su número lo fija el
                    // diccionario, no los datos.
                    let ancho = columnas.div_ceil(8);
                    return Some(reducir_bytes_con(&datos, p, v, ancho, if par.negro_es_1 { 0 } else { 1 }));
                }
            }
            _ => {}
        }
        // Filtros de imagen sin decodificador propio (JPX, JBIG2, JPEG progresivo): gris medio.
        let mut r = Reducida { n, v: vec![0.0; v.tw * v.th * n] };
        let medio: Vec<f64> = (0..n).map(|k| (p.decode[2 * k] + p.decode[2 * k + 1]) * 0.5).collect();
        for t in r.v.chunks_mut(n) {
            for k in 0..n {
                t[k] = medio[k] as f32;
            }
        }
        return Some(r);
    }
    Some(reducir_bytes(&dec.datos, p, v, fila))
}

/// Valor de la muestra `i` de una fila con `bpc` bits.
#[inline]
fn muestra(fila: &[u8], i: usize, bpc: u32) -> u32 {
    match bpc {
        8 => *fila.get(i).unwrap_or(&0) as u32,
        16 => {
            let a = *fila.get(2 * i).unwrap_or(&0) as u32;
            let b = *fila.get(2 * i + 1).unwrap_or(&0) as u32;
            (a << 8) | b
        }
        _ => {
            let bit = i * bpc as usize;
            let b = *fila.get(bit / 8).unwrap_or(&0) as u32;
            let sh = 8 - bpc as usize - (bit % 8);
            (b >> sh) & ((1 << bpc) - 1)
        }
    }
}

fn reducir_bytes(datos: &[u8], p: &Params, v: &Ventana, fila: usize) -> Reducida {
    reducir_bytes_con(datos, p, v, fila, 0)
}

/// Como `reducir_bytes`; las filas que no están en `datos` valen `falta` en todas sus muestras.
fn reducir_bytes_con(datos: &[u8], p: &Params, v: &Ventana, fila: usize, falta: u32) -> Reducida {
    let n = p.ncomp;
    let maxv = ((1u64 << p.bpc) - 1) as f64;
    let mut suma = vec![0.0f64; v.tw * v.th * n];
    let mut cuenta = vec![0u32; v.tw * v.th];
    for y in v.y0..v.y1 {
        let ini = y.saturating_mul(fila);
        if ini >= datos.len() {
            if falta != 0 {
                // De aquí al final, cada texel recibe filas × columnas muestras iguales.
                for ty in (y - v.y0) / v.fy..v.th {
                    let (ya, yb) = ((v.y0 + ty * v.fy).max(y), (v.y0 + (ty + 1) * v.fy).min(v.y1));
                    for tx in 0..v.tw {
                        let (xa, xb) = (v.x0 + tx * v.fx, (v.x0 + (tx + 1) * v.fx).min(v.x1));
                        let m = (yb.saturating_sub(ya) as u64 * xb.saturating_sub(xa) as u64).min(u32::MAX as u64 / 2) as u32;
                        let t = ty * v.tw + tx;
                        cuenta[t] = cuenta[t].saturating_add(m);
                        for k in 0..n {
                            suma[t * n + k] += m as f64 * falta as f64;
                        }
                    }
                }
            }
            break;
        }
        let f = &datos[ini..(ini + fila).min(datos.len())];
        let ty = (y - v.y0) / v.fy;
        for x in v.x0..v.x1 {
            let tx = (x - v.x0) / v.fx;
            let t = ty * v.tw + tx;
            cuenta[t] += 1;
            for k in 0..n {
                suma[t * n + k] += muestra(f, x * n + k, p.bpc) as f64;
            }
        }
    }
    let mut out = vec![0.0f32; v.tw * v.th * n];
    for t in 0..v.tw * v.th {
        let c = cuenta[t].max(1) as f64;
        for k in 0..n {
            let (d0, d1) = (p.decode[2 * k], p.decode[2 * k + 1]);
            out[t * n + k] = (d0 + suma[t * n + k] / c / maxv * (d1 - d0)) as f32;
        }
    }
    Reducida { n, v: out }
}

// En un borde de trozo pueden quedar componentes sueltos. Cada byte suma en
// su canal y solo el canal 0 cuenta el píxel. Las sumas enteras no dependen
// del orden de llegada de los trozos.
fn sumar_borde(col: usize, bytes: &[u8], n: usize, v: &Ventana, sumas: &mut [u64], cuentas: &mut [u32]) {
    for (i, &b) in bytes.iter().enumerate() {
        let x = (col + i) / n;
        if x >= v.x0 && x < v.x1 {
            let tx = (x - v.x0) / v.fx;
            let k = (col + i) % n;
            sumas[tx * n + k] += b as u64;
            if k == 0 {
                cuentas[tx] += 1;
            }
        }
    }
}

/// Reducción en streaming de una imagen Flate de 8 bits (sin predictor), con varios hilos.
fn reducir_flujo(crudo: &[u8], p: &Params, v: &Ventana, fila: usize, hilos: usize, soltar: pdfinitivo_inflate::Soltar) -> Reducida {
    let n = p.ncomp;
    let (tw, th) = (v.tw, v.th);
    // Sumas por fila de texels, cada una con su cerrojo.
    let filas: Vec<Mutex<Vec<u64>>> = (0..th).map(|_| Mutex::new(Vec::new())).collect();
    let cuentas: Vec<Mutex<Vec<u32>>> = (0..th).map(|_| Mutex::new(Vec::new())).collect();
    let fila_u = fila as u64;
    let sumidero = |off: u64, b: &[u8]| {
        // Acumulación local de la fila de texels en curso; se vuelca al cambiar de fila.
        let mut local = vec![0u64; tw * n];
        let mut local_c = vec![0u32; tw];
        let mut ty_act: Option<usize> = None;
        let volcar = |ty: usize, local: &mut Vec<u64>, local_c: &mut Vec<u32>| {
            let mut g = filas[ty].lock().unwrap();
            if g.is_empty() {
                g.resize(tw * n, 0);
            }
            for (a, b) in g.iter_mut().zip(local.iter()) {
                *a += *b;
            }
            drop(g);
            let mut gc = cuentas[ty].lock().unwrap();
            if gc.is_empty() {
                gc.resize(tw, 0);
            }
            for (a, b) in gc.iter_mut().zip(local_c.iter()) {
                *a += *b;
            }
            local.iter_mut().for_each(|x| *x = 0);
            local_c.iter_mut().for_each(|x| *x = 0);
        };
        let mut pos = off;
        let fin = off + b.len() as u64;
        while pos < fin {
            let y = (pos / fila_u) as usize;
            let col0 = (pos % fila_u) as usize;
            let resto = ((fila_u - col0 as u64).min(fin - pos)) as usize;
            let trozo = &b[(pos - off) as usize..(pos - off) as usize + resto];
            if y >= v.y0 && y < v.y1 {
                let ty = (y - v.y0) / v.fy;
                if ty_act != Some(ty) {
                    if let Some(t) = ty_act {
                        volcar(t, &mut local, &mut local_c);
                    }
                    ty_act = Some(ty);
                }
                // Columnas de muestras de este trozo: col0 .. col0+resto (en bytes).
                let mut i = col0;
                let fin_i = col0 + resto;
                // Inicio de píxel completo.
                while i < fin_i && i % n != 0 {
                    i += 1;
                }
                if i > col0 {
                    sumar_borde(col0, &trozo[..i - col0], n, v, &mut local, &mut local_c);
                }
                let x_ini = (i / n).max(v.x0);
                let x_fin = ((fin_i / n).min(v.x1)).max(x_ini);
                let mut x = x_ini;
                while x < x_fin {
                    let tx = (x - v.x0) / v.fx;
                    let lim = (v.x0 + (tx + 1) * v.fx).min(x_fin);
                    let acc = &mut local[tx * n..tx * n + n];
                    let base = x * n - col0;
                    let datos = &trozo[base..base + (lim - x) * n];
                    if n == 3 {
                        let (mut r, mut g, mut bb) = (0u64, 0u64, 0u64);
                        for px in datos.chunks_exact(3) {
                            r += px[0] as u64;
                            g += px[1] as u64;
                            bb += px[2] as u64;
                        }
                        acc[0] += r;
                        acc[1] += g;
                        acc[2] += bb;
                    } else {
                        for px in datos.chunks_exact(n) {
                            for k in 0..n {
                                acc[k] += px[k] as u64;
                            }
                        }
                    }
                    local_c[tx] += (lim - x) as u32;
                    x = lim;
                }
                let cola = (fin_i - fin_i % n).max(i);
                if cola < fin_i {
                    sumar_borde(cola, &trozo[cola - col0..], n, v, &mut local, &mut local_c);
                }
            }
            pos += resto as u64;
        }
        if let Some(t) = ty_act {
            volcar(t, &mut local, &mut local_c);
        }
    };
    let _ = pdfinitivo_inflate::zlib_paralelo_soltando(crudo, hilos, &sumidero, soltar);
    let mut out = vec![0.0f32; tw * th * n];
    for ty in 0..th {
        let g = filas[ty].lock().unwrap();
        let gc = cuentas[ty].lock().unwrap();
        if g.is_empty() {
            continue;
        }
        for tx in 0..tw {
            let c = gc[tx].max(1) as f64;
            for k in 0..n {
                let (d0, d1) = (p.decode[2 * k], p.decode[2 * k + 1]);
                out[(ty * tw + tx) * n + k] = (d0 + g[tx * n + k] as f64 / c / 255.0 * (d1 - d0)) as f32;
            }
        }
    }
    Reducida { n, v: out }
}

#[test]
fn reduccion_rgb_con_cortes_dentro_de_pixeles() {
    // Imagen sintética en bloques almacenados, con suficientes datos para
    // activar tanto la ruta paralela como varios cortes en la secuencial.
    let (w, h) = (2049usize, 2100usize);
    let p = Params {
        w, h, bpc: 8, mascara: false, espacio: Espacio::Rgb,
        ncomp: 3, decode: vec![0.0, 1.0, 0.0, 1.0, 0.0, 1.0],
    };
    let v = Ventana { x0: 2, x1: w - 1, y0: 1, y1: h, fx: 11, fy: 9,
        tw: (w - 3).div_ceil(11), th: (h - 1).div_ceil(9) };
    let datos: Vec<u8> = (0..w*h*3).map(|i| (i % 251) as u8).collect();
    let mut z = vec![0x78, 0x01];
    let mut partes = datos.chunks(65535).peekable();
    while let Some(b) = partes.next() {
        z.push(partes.peek().is_none() as u8);
        let n = b.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &d in &datos {
        a = (a + d as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let completa = reducir_bytes(&datos, &p, &v, 3 * w);
    for hilos in [1, 4] {
        let flujo = reducir_flujo(&z, &p, &v, 3 * w, hilos, None);
        assert_eq!(flujo.v.len(), completa.v.len());
        for (i, (x, y)) in flujo.v.iter().zip(&completa.v).enumerate() {
            assert_eq!(x, y, "componente {i}, {hilos} hilos");
        }
    }
}

/// Medias de componentes → textura RGBA premultiplicada.
fn a_textura(it: &Interprete, p: &Params, v: &Ventana, r: &Reducida) -> Textura {
    let n = r.n;
    let mut px = vec![[0.0f32; 4]; v.tw * v.th];
    if p.mascara {
        // Máscara de esténcil: la muestra 0 pinta (con Decode [0 1]); se usa el color de relleno.
        let c = it.est.rell.rgb;
        for (t, o) in px.iter_mut().enumerate() {
            let a = 1.0 - r.v[t].clamp(0.0, 1.0);
            *o = [c[0] * a, c[1] * a, c[2] * a, a];
        }
        return Textura { w: v.tw, h: v.th, px };
    }
    match &p.espacio {
        Espacio::Rgb => {
            for (t, o) in px.iter_mut().enumerate() {
                *o = [r.v[3 * t].clamp(0.0, 1.0), r.v[3 * t + 1].clamp(0.0, 1.0), r.v[3 * t + 2].clamp(0.0, 1.0), 1.0];
            }
        }
        Espacio::Gris => {
            for (t, o) in px.iter_mut().enumerate() {
                let g = r.v[t].clamp(0.0, 1.0);
                *o = [g, g, g, 1.0];
            }
        }
        e => {
            // Indexado: la media de índices no tiene sentido salvo sin reducción; se toma
            // el índice redondeado (la reducción de caja ya mezcló, aceptable con fx = 1).
            let mut c = vec![0.0f64; n];
            for (t, o) in px.iter_mut().enumerate() {
                for k in 0..n {
                    c[k] = r.v[t * n + k] as f64;
                }
                if let Espacio::Indexado { .. } = e {
                    c[0] = c[0].round();
                }
                let rgb = e.a_rgb(&c);
                *o = [rgb[0], rgb[1], rgb[2], 1.0];
            }
        }
    }
    Textura { w: v.tw, h: v.th, px }
}

/// Aplica una máscara (SMask en gris, o Mask de esténcil) a la textura ya reducida.
fn aplicar_mascara(it: &Interprete, ms: &Arc<Stream>, v: &Ventana, p: &Params, tex: &mut Textura, estencil: bool) {
    let mut pm = match params(it, &ms.dic) {
        Some(pm) => pm,
        None => return,
    };
    if estencil {
        pm.mascara = true;
    }
    // Ventana equivalente en la máscara (puede tener otra resolución).
    let (sx, sy) = (pm.w as f64 / p.w as f64, pm.h as f64 / p.h as f64);
    let x0 = (v.x0 as f64 * sx).floor() as usize;
    let y0 = (v.y0 as f64 * sy).floor() as usize;
    let x1 = ((v.x1 as f64 * sx).ceil() as usize).min(pm.w).max(x0 + 1);
    let y1 = ((v.y1 as f64 * sy).ceil() as usize).min(pm.h).max(y0 + 1);
    let fx = ((v.fx as f64 * sx).round() as usize).max(1);
    let fy = ((v.fy as f64 * sy).round() as usize).max(1);
    let vm = Ventana { x0, y0, x1, y1, fx, fy, tw: (x1 - x0).div_ceil(fx), th: (y1 - y0).div_ceil(fy) };
    let r = match decodificar_reducida(it, ms, &pm, &vm) {
        Some(r) => r,
        None => return,
    };
    let n = r.n;
    for ty in 0..tex.h {
        let my = (ty * vm.th / tex.h.max(1)).min(vm.th - 1);
        for tx in 0..tex.w {
            let mx = (tx * vm.tw / tex.w.max(1)).min(vm.tw - 1);
            let m = r.v[(my * vm.tw + mx) * n].clamp(0.0, 1.0);
            let a = if estencil { 1.0 - m } else { m };
            let o = &mut tex.px[ty * tex.w + tx];
            for c in o.iter_mut() {
                *c *= a;
            }
        }
    }
}

/// Textura de imagen: bilineal, con el borde extendido (la forma ya recorta).
pub struct PintorImagen {
    tex: Arc<Textura>,
    inv: Matriz,
}

impl Pintor for PintorImagen {
    fn fila(&self, y: i32, x0: i32, out: &mut [[f32; 4]]) {
        let t = &self.tex;
        let (w, h) = (t.w as isize - 1, t.h as isize - 1);
        let (mut u, mut v) = self.inv.aplicar(x0 as f64 + 0.5, y as f64 + 0.5);
        let (du, dv) = (self.inv.a, self.inv.b);
        let px = |ix: isize, iy: isize| t.px[(iy.clamp(0, h) * t.w as isize + ix.clamp(0, w)) as usize];
        for o in out.iter_mut() {
            let (fu, fv) = (u - 0.5, v - 0.5);
            let (iu, iv) = (fu.floor(), fv.floor());
            let (a, b) = ((fu - iu) as f32, (fv - iv) as f32);
            let (iu, iv) = (iu as isize, iv as isize);
            let (p00, p10, p01, p11) = (px(iu, iv), px(iu + 1, iv), px(iu, iv + 1), px(iu + 1, iv + 1));
            for c in 0..4 {
                let top = p00[c] + (p10[c] - p00[c]) * a;
                let bot = p01[c] + (p11[c] - p01[c]) * a;
                o[c] = top + (bot - top) * b;
            }
            u += du;
            v += dv;
        }
    }
}
