//! Mallas de Gouraud con visibilidad de arriba abajo.
//!
//! En cada una de las 4×4 muestras por píxel gana el último triángulo que la contiene
//! (el orden de pintado). `rasterizar_en_orden` lo calcula escribiendo cada muestra cada vez;
//! aquí se recorren los triángulos al revés, la primera escritura es la definitiva y la
//! muestra se tacha. Un grupo de triángulos cuya caja ya no tiene muestras pendientes se
//! salta entero. Mismas operaciones en coma flotante, mismo desempate en los bordes y mismo
//! orden en la suma final: el resultado es idéntico bit a bit (lo comprueban las pruebas).
//!
//! Dos entradas:
//! - `intentar`: mallas tipo 5 leídas directamente como rejilla (sin construir la lista de
//!   triángulos), con cualquier formato de vértice, espacio de color o función.
//! - `rasterizar_lista`: cualquier lista de triángulos (tipos 4, 6 y 7), por grupos consecutivos.
//!
//! La técnica (oclusión jerárquica con máscaras de bits por columna) tiene antecedentes:
//! Hasselgren, Andersson y Akenine-Möller, "Masked Software Occlusion Culling" (HPG 2016),
//! y la visibilidad de delante atrás de los rasterizadores por teselas. Lo propio es aplicarla
//! al orden de pintado de PDF conservando exactamente el resultado del rasterizador directo.
use super::{a_muestras, Aristas, Bits, Conversion, Documento, Formato, Matriz, Sombreado, Textura, Tri, Valor};
use crate::hilos::mapear;
use std::time::Instant;

const S: usize = 4;
const ALTO: usize = 16; // Mantener el origen de la aritmética f32 del rasterizador en orden.
const FILAS: usize = S * ALTO; // una columna de muestras cabe en un u64
const CELDAS: usize = 8; // pares de triángulos consecutivos por tramo de rejilla
const GRUPO: usize = 16; // triángulos consecutivos por grupo en las listas

#[allow(clippy::too_many_arguments)]
pub(super) fn intentar(
    doc: &Documento,
    s: &Sombreado,
    fmt: &Formato,
    conv: &Conversion,
    datos: &[u8],
    m: &Matriz,
    lienzo: (u32, u32),
    hilos: usize,
) -> Option<Textura> {
    if s.tipo != 5 || !m.es_finita() || lienzo.0 == 0 || lienzo.1 == 0 {
        return None;
    }
    // Igual que la ruta general: se leen filas completas mientras quedan datos. Cada vértice
    // empieza en un byte nuevo; al último le puede faltar el relleno.
    let ancho = usize::try_from(doc.get(&s.dic, b"VerticesPerRow").entero().unwrap_or(2).max(2)).ok()?;
    let (util, paso) = (fmt.bits_vertice(), fmt.paso_vertice() * 8);
    let bits = datos.len().checked_mul(8)?;
    let vertices = if bits >= util { (bits - util) / paso + 1 } else { 0 };
    let filas_v = vertices / ancho;
    if filas_v < 2 {
        return None;
    }
    Some(dibujar(fmt, conv, datos, ancho, filas_v - 1, m, lienzo, hilos))
}

#[derive(Clone, Copy)]
struct Vertice {
    x: f32,
    y: f32,
    c: Valor,
}

#[inline]
fn a_dispositivo(m: &Matriz, p: (f64, f64), c: Valor) -> Vertice {
    let (x, y) = a_muestras(m, p);
    Vertice { x, y, c }
}

/// Caja en muestras de un conjunto de vértices: columnas [x0, x1) y filas [y0, y1].
/// `None` si no toca el lienzo.
fn caja(vs: impl Iterator<Item = (f32, f32)>, ws: usize, hs: usize) -> Option<(usize, usize, f32, f32)> {
    let (mut xmin, mut xmax, mut y0, mut y1) = (f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY);
    for (x, y) in vs {
        xmin = xmin.min(x);
        xmax = xmax.max(x);
        y0 = y0.min(y);
        y1 = y1.max(y);
    }
    let x0 = (xmin.floor() as usize).min(ws);
    let x1 = (xmax.ceil() as usize).min(ws);
    if x0 >= x1 || !(y1 >= 0.0 && y0 < hs as f32) {
        return None;
    }
    Some((x0, x1, y0, y1))
}

/// Grupo de triángulos con su caja. En la rejilla, `ini` es el primer vértice de la fila
/// superior y `n` el número de celdas; en las listas, el primer triángulo y cuántos son.
struct Tramo {
    ini: usize,
    n: usize,
    x0: usize,
    x1: usize,
    y0: f32,
    y1: f32,
}

/// Índices de los tramos que tocan cada franja. `None` si el reparto se dispara
/// (pliegues muy grandes): entonces cada franja recorre la lista entera.
struct Reparto {
    nf: usize,
    presupuesto: usize,
    bins: Option<Vec<Vec<u32>>>,
}

impl Reparto {
    fn nuevo(nf: usize, tramos_previstos: usize) -> Reparto {
        Reparto { nf, presupuesto: tramos_previstos.saturating_mul(4), bins: Some(vec![Vec::new(); nf]) }
    }

    fn anotar(&mut self, j: usize, y0: f32, y1: f32) {
        let a = (y0 as usize / FILAS).min(self.nf - 1);
        let b = (y1 as usize / FILAS).min(self.nf - 1);
        if let Some(bins) = &mut self.bins {
            if b + 1 - a > self.presupuesto || j > u32::MAX as usize {
                self.bins = None;
            } else {
                self.presupuesto -= b + 1 - a;
                for bin in &mut bins[a..=b] {
                    bin.push(j as u32);
                }
            }
        }
    }

    /// Tramos de la franja `i`, del último al primero.
    fn al_reves(&self, i: usize, total: usize) -> Box<dyn Iterator<Item = usize> + '_> {
        match &self.bins {
            Some(bins) => Box::new(bins[i].iter().rev().map(|&j| j as usize)),
            None => Box::new((0..total).rev()),
        }
    }
}

struct Lote {
    // Para descartar tramos tapados bastan las posiciones. El color queda
    // en el flujo original, con acceso directo desde el índice del vértice.
    v: Vec<(f32, f32)>,
    base: usize,
    tramos: Vec<Tramo>,
    reparto: Reparto,
}

/// Lee las filas de vértices `a..=b` (de la rejilla completa) y prepara sus tramos.
fn preparar(
    fmt: &Formato,
    datos: &[u8],
    ancho: usize,
    a: usize,
    b: usize,
    m: &Matriz,
    ws: usize,
    hs: usize,
) -> Lote {
    let n = (b + 1 - a) * ancho;
    let mut v = Vec::with_capacity(n);
    // Hay datos para todos: `intentar` contó solo filas completas.
    let k = fmt.paso_vertice();
    let base = a * ancho * k;
    for p in datos[base..].chunks(k).take(n) {
        let xy = if fmt.bytes_enteros() {
            fmt.xy_bytes(p)
        } else {
            let Some(xy) = fmt.coordenada(&mut Bits { d: p, pos: 0 }) else { break };
            xy
        };
        v.push(a_muestras(m, xy));
    }
    let filas = v.len() / ancho - 1;
    let capacidad = filas * (ancho - 1).div_ceil(CELDAS);
    let mut tramos = Vec::with_capacity(capacidad);
    let mut reparto = Reparto::nuevo(hs.div_ceil(FILAS), capacidad);
    for f in 0..filas {
        for x in (0..ancho - 1).step_by(CELDAS) {
            let ini = f * ancho + x;
            let n = CELDAS.min(ancho - 1 - x);
            let vs = v[ini..=ini + n].iter().chain(&v[ini + ancho..=ini + ancho + n]);
            if let Some((x0, x1, y0, y1)) = caja(vs.copied(), ws, hs) {
                reparto.anotar(tramos.len(), y0, y1);
                tramos.push(Tramo { ini, n, x0, x1, y0, y1 });
            }
        }
    }
    Lote { v, base, tramos, reparto }
}

struct Franja {
    origen: f32,
    alto: usize,
    // Bit 1 = la muestra sigue sin dueño. Los valores también van por columnas.
    libres: Vec<u64>,
    color: Vec<Valor>,
    candidatos: usize,
    omitidos: usize,
}

/// Bits del intervalo semiabierto [a,b) recortado a la franja. Un extremo en 64
/// nunca desplaza una palabra completa.
#[inline]
fn mascara(y0: f32, y1: f32, alto: usize) -> u64 {
    let a = y0.floor() as usize;
    let b = (y1.ceil() as usize).min(alto);
    if b <= a {
        return 0;
    }
    (u64::MAX << a) & (u64::MAX >> (FILAS - b))
}

impl Franja {
    fn nueva(i: usize, w: usize, h: usize) -> Franja {
        let y = i * FILAS;
        let alto = FILAS.min(h * S - y);
        Franja {
            origen: y as f32,
            alto,
            libres: vec![u64::MAX >> (FILAS - alto); w * S],
            color: vec![[0.0; 4]; w * S * alto],
            candidatos: 0,
            omitidos: 0,
        }
    }

    /// ¿Queda alguna muestra libre en la caja? La caja contiene TODAS las muestras que
    /// los triángulos del tramo podrían visitar; si no queda ninguna, el tramo no cambia nada.
    #[inline]
    fn pendiente(&mut self, t: &Tramo) -> bool {
        let filas = mascara(t.y0 - self.origen, t.y1 - self.origen, self.alto);
        if filas == 0 {
            return false;
        }
        self.candidatos += 1;
        if !self.libres[t.x0..t.x1].iter().any(|&col| col & filas != 0) {
            self.omitidos += 1;
            return false;
        }
        true
    }

    #[inline]
    fn tramo_rejilla(&mut self, t: &Tramo, lote: &Lote, ancho: usize, fmt: &Formato, datos: &[u8]) {
        if !self.pendiente(t) {
            return;
        }
        let paso = fmt.paso_vertice();
        let leer = |i: usize| {
            let (x, y) = lote.v[i];
            let c = fmt.color_vertice(&datos[lote.base + i * paso..]);
            Vertice { x, y, c }
        };
        // La columna izquierda de una celda pasa a ser la derecha de la siguiente.
        let fin = t.ini + t.n;
        let (mut b, mut d) = (leer(fin), leer(fin + ancho));
        for i in (t.ini..fin).rev() {
            let (a, c) = (leer(i), leer(i + ancho));
            self.triangulo(b, d, c);
            self.triangulo(a, b, c);
            (b, d) = (a, c);
        }
    }

    #[inline]
    fn tramo_lista(&mut self, t: &Tramo, tris: &[[Vertice; 3]]) {
        if !self.pendiente(t) {
            return;
        }
        for [a, b, c] in tris[t.ini..t.ini + t.n].iter().rev() {
            self.triangulo(*a, *b, *c);
        }
    }

    #[inline]
    fn triangulo(&mut self, a: Vertice, b: Vertice, c: Vertice) {
        let (x0, x1, x2) = (a.x, b.x, c.x);
        // Solo para la caja: la pertenencia se decide con las coordenadas enteras, sin franja.
        let (y0, y1, y2) = (a.y - self.origen, b.y - self.origen, c.y - self.origen);
        let filas = mascara(y0.min(y1).min(y2), y0.max(y1).max(y2), self.alto);
        if filas == 0 {
            return;
        }
        let izq = x0.min(x1).min(x2).floor() as usize;
        let der = (x0.max(x1).max(x2).ceil() as usize).min(self.libres.len());
        if izq >= der {
            return;
        }
        let Some(ar) = Aristas::nueva([(a.x, a.y), (b.x, b.y), (c.x, c.y)]) else { return };
        let origen = self.origen as f64 + 0.5;
        for (i, libre) in self.libres[izq..der].iter_mut().enumerate() {
            let sx = izq + i;
            let mut bits = *libre & filas;
            if bits == 0 {
                continue;
            }
            let col = ar.columna(sx as f64 + 0.5);
            while bits != 0 {
                let sy = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                // Mismos cálculos y mismo desempate en los bordes que en rasterizar_en_orden.
                let Some([l0, l1, l2]) = ar.pesos(col, origen + sy as f64) else { continue };
                *libre &= !(1u64 << sy);
                self.color[sx * self.alto + sy] = std::array::from_fn(|k| l0 * a.c[k] + l1 * b.c[k] + l2 * c.c[k]);
            }
        }
    }

    /// Media de las 16 muestras de cada píxel; cada muestra cubierta se pasa a RGB después de
    /// interpolar. Mismo orden de suma que `rasterizar_en_orden`.
    fn resolver(&self, w: usize, conv: &Conversion) -> Vec<[f32; 4]> {
        let mut salida = Vec::with_capacity(w * (self.alto / S));
        for y in (0..self.alto).step_by(S) {
            for x in 0..w {
                let mut acc = [0.0f32; 4];
                // Orden y,x original, incluso con almacenamiento por columnas.
                for sy in y..y + S {
                    for sx in x * S..(x + 1) * S {
                        if self.libres[sx] >> sy & 1 == 0 {
                            let c = conv.rgb(&self.color[sx * self.alto + sy]);
                            acc[0] += c[0];
                            acc[1] += c[1];
                            acc[2] += c[2];
                            acc[3] += 1.0;
                        }
                    }
                }
                salida.push(acc.map(|v| v * (1.0 / (S * S) as f32)));
            }
        }
        salida
    }
}

/// Junta las franjas en la textura final.
fn juntar(franjas: Vec<(Vec<[f32; 4]>, usize, usize)>, w: usize, h: usize, que: &str, inicio: Instant) -> Textura {
    let mut px = Vec::with_capacity(w * h);
    let (mut candidatos, mut omitidos) = (0, 0);
    for (fila, n, k) in franjas {
        px.extend_from_slice(&fila);
        candidatos += n;
        omitidos += k;
    }
    if std::env::var_os("PDFINITIVO_TRAZA").is_some() {
        eprintln!("{que}: {omitidos}/{candidatos} tramos de franja omitidos, total {:?}", inicio.elapsed());
    }
    Textura { w, h, px }
}

#[allow(clippy::too_many_arguments)]
fn dibujar(fmt: &Formato, conv: &Conversion, datos: &[u8], ancho: usize, filas: usize, m: &Matriz, lienzo: (u32, u32), hilos: usize) -> Textura {
    let (w, h) = (lienzo.0 as usize, lienzo.1 as usize);
    let inicio = Instant::now();
    // Lotes consecutivos de filas de celdas. Solo se lee dos veces la fila de vértices de la frontera.
    let paso = filas.div_ceil(hilos.max(1).saturating_mul(4)).max(8);
    let lotes = mapear(filas.div_ceil(paso), hilos, |i| {
        let a = paso * i;
        let b = (a + paso).min(filas);
        preparar(fmt, datos, ancho, a, b, m, w * S, h * S)
    });
    if std::env::var_os("PDFINITIVO_TRAZA").is_some() {
        eprintln!("rejilla: preparar {:?}", inicio.elapsed());
    }
    let franjas = mapear(h.div_ceil(ALTO), hilos, |i| {
        let mut f = Franja::nueva(i, w, h);
        for lote in lotes.iter().rev() {
            for j in lote.reparto.al_reves(i, lote.tramos.len()) {
                f.tramo_rejilla(&lote.tramos[j], lote, ancho, fmt, datos);
            }
        }
        (f.resolver(w, conv), f.candidatos, f.omitidos)
    });
    juntar(franjas, w, h, "rejilla", inicio)
}

/// Cualquier lista de triángulos en orden de pintado. `None` si la matriz no es finita:
/// entonces se usa el rasterizador en orden.
pub(super) fn rasterizar_lista(tris: &[Tri], conv: &Conversion, m: &Matriz, lienzo: (u32, u32), hilos: usize) -> Option<Textura> {
    if !m.es_finita() || lienzo.0 == 0 || lienzo.1 == 0 {
        return None;
    }
    let (w, h) = (lienzo.0 as usize, lienzo.1 as usize);
    let (ws, hs) = (w * S, h * S);
    let inicio = Instant::now();
    let dev: Vec<[Vertice; 3]> =
        tris.iter().map(|t| std::array::from_fn(|k| a_dispositivo(m, t.p[k], t.c[k]))).collect();
    let mut tramos = Vec::with_capacity(dev.len().div_ceil(GRUPO));
    let mut reparto = Reparto::nuevo(hs.div_ceil(FILAS), dev.len().div_ceil(GRUPO));
    for (g, trozo) in dev.chunks(GRUPO).enumerate() {
        if let Some((x0, x1, y0, y1)) = caja(trozo.iter().flatten().map(|p| (p.x, p.y)), ws, hs) {
            reparto.anotar(tramos.len(), y0, y1);
            tramos.push(Tramo { ini: g * GRUPO, n: trozo.len(), x0, x1, y0, y1 });
        }
    }
    let franjas = mapear(h.div_ceil(ALTO), hilos, |i| {
        let mut f = Franja::nueva(i, w, h);
        for j in reparto.al_reves(i, tramos.len()) {
            f.tramo_lista(&tramos[j], &dev);
        }
        (f.resolver(w, conv), f.candidatos, f.omitidos)
    });
    Some(juntar(franjas, w, h, "malla", inicio))
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::color::Espacio;
    use crate::contenido::{Caches, Interprete};
    use crate::objetos::{Datos, Dic, Nombre, Objeto, Stream};
    use crate::sombreado::{interiores_coons, pintor_sh, rasterizar_en_orden, textura_malla, triangulos};
    use std::sync::Arc;

    fn doc() -> Documento {
        Documento::desde_bytes(b"%PDF-1.6\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF".to_vec()).unwrap()
    }

    fn n(s: &[u8]) -> Nombre {
        Nombre::nuevo(s)
    }

    fn lista(v: &[f64]) -> Objeto {
        Objeto::Lista(Arc::new(v.iter().copied().map(Objeto::Real).collect()))
    }

    /// Función de tipo 2 de una salida: C0 + x^N (C1 − C0).
    fn exponencial(c0: &[f64], c1: &[f64], exp: f64) -> Objeto {
        Objeto::Dic(Dic::nuevo(vec![
            (n(b"FunctionType"), Objeto::Entero(2)),
            (n(b"Domain"), lista(&[0.0, 1.0])),
            (n(b"C0"), lista(c0)),
            (n(b"C1"), lista(c1)),
            (n(b"N"), Objeto::Real(exp)),
        ]))
    }

    struct Ejemplo<'a> {
        tipo: i64,
        ancho: usize,
        dec: &'a [f64],
        bpc: i64,
        bpcomp: i64,
        espacio: Espacio,
        funcion: Option<Objeto>,
    }

    const RGB: Ejemplo<'static> =
        Ejemplo { tipo: 5, ancho: 2, dec: &DEC, bpc: 16, bpcomp: 8, espacio: Espacio::Rgb, funcion: None };

    fn ejemplo(doc: &Documento, e: &Ejemplo, datos: &[u8]) -> Sombreado {
        let nombre_cs: &[u8] = match e.espacio {
            Espacio::Gris => b"DeviceGray",
            Espacio::Cmyk => b"DeviceCMYK",
            _ => b"DeviceRGB",
        };
        let mut entradas = vec![
            (n(b"ShadingType"), Objeto::Entero(e.tipo)),
            (n(b"ColorSpace"), Objeto::Nombre(n(nombre_cs))),
            (n(b"BitsPerCoordinate"), Objeto::Entero(e.bpc)),
            (n(b"BitsPerComponent"), Objeto::Entero(e.bpcomp)),
            (n(b"BitsPerFlag"), Objeto::Entero(8)),
            (n(b"VerticesPerRow"), Objeto::Entero(e.ancho as i64)),
            (n(b"Decode"), lista(e.dec)),
        ];
        let funcion = e.funcion.as_ref().map(|f| {
            entradas.push((n(b"Function"), f.clone()));
            Arc::new(crate::funciones::cargar(doc, f).unwrap())
        });
        let dic = Dic::nuevo(entradas);
        let st = Stream { dic: dic.clone(), datos: Datos::Propios(datos.to_vec()), origen: None };
        Sombreado { tipo: e.tipo, dic, espacio: e.espacio.clone(), funcion, stream: Some(Arc::new(st)), fondo: None, caja: None }
    }

    fn iguales(a: &Textura, b: &Textura, que: &str) {
        assert_eq!(a.px.len(), b.px.len());
        for (i, (p, q)) in a.px.iter().zip(&b.px).enumerate() {
            assert_eq!(p.map(f32::to_bits), q.map(f32::to_bits), "píxel {i}, {que}");
        }
    }

    /// Las dos rutas de visibilidad dan lo mismo que el rasterizador en orden.
    /// (Esto prueba el orden, no la lectura del fichero: para eso están las pruebas de norma.)
    fn comparar(e: &Ejemplo, datos: &[u8], m: Matriz, tam: (u32, u32), hilos: usize) {
        let doc = doc();
        let s = ejemplo(&doc, e, datos);
        let fmt = Formato::nuevo(&doc, &s).unwrap();
        let conv = fmt.conversion();
        let tris = triangulos(&doc, &s, &fmt, datos);
        let a = rasterizar_en_orden(&tris, &conv, &m, tam, 1);
        let b = intentar(&doc, &s, &fmt, &conv, datos, &m, tam, hilos).unwrap();
        iguales(&a, &b, &format!("rejilla, lienzo {tam:?}"));
        let c = rasterizar_lista(&tris, &conv, &m, tam, hilos).unwrap();
        iguales(&a, &c, &format!("lista, lienzo {tam:?}"));
    }

    fn azar(semilla: u32) -> impl FnMut() -> u8 {
        let mut estado = semilla;
        move || {
            estado = estado.wrapping_mul(1664525).wrapping_add(1013904223);
            (estado >> 24) as u8
        }
    }

    fn matriz(i: usize) -> Matriz {
        match i % 4 {
            0 => Matriz::ID,
            1 => Matriz::new(-1.0, 0.2, 0.1, 1.0, 19.5, -1.3),
            2 => Matriz::new(0.5, -1.0, 1.25, 0.5, -3.0, 16.0),
            _ => Matriz::new(1.0, 0.0, 0.0, 4.0, 0.125, -14.5),
        }
    }

    #[test]
    fn mascaras_de_una_columna() {
        for h in [4, 20, 64] {
            for i in -1..=65 {
                for j in i..=65 {
                    let mut esperado = 0u64;
                    for k in 0..h as i32 {
                        if (i..j).contains(&k) {
                            esperado |= 1u64 << k;
                        }
                    }
                    assert_eq!(mascara(i as f32, j as f32, h), esperado);
                }
            }
        }
        assert_eq!(mascara(62.1, 63.1, 64), 3 << 62);
    }

    #[test]
    fn pliegues_recortes_y_decodificacion_no_estandar() {
        let mut byte = azar(672721);
        for i in 0..48 {
            let (w, h) = (2 + i % 15, 2 + i % 19);
            let datos: Vec<u8> = (0..w * h * 7).map(|_| byte()).collect();
            let tam = ((1 + i % 19) as u32, [1, 16, 17, 97, 32][i % 5]);
            let dec = [-6., 24., -5., 40., 1., 0., -0.1, 0.9, 0.2, 1.3];
            comparar(&Ejemplo { ancho: w, dec: &dec, ..RGB }, &datos, matriz(i), tam, 1 + i % 4);
        }
    }

    #[test]
    fn cualquier_formato_espacio_o_funcion() {
        let mut byte = azar(91);
        // (bits de coordenada, bits de componente, espacio, función); varios dejan relleno.
        let formatos = [
            (8, 8, Espacio::Gris, false),
            (12, 4, Espacio::Cmyk, false),
            (32, 16, Espacio::Rgb, false),
            (24, 1, Espacio::Gris, false),
            (16, 8, Espacio::Rgb, true),
            (4, 2, Espacio::Cmyk, true),
        ];
        for (i, (bpc, bpcomp, espacio, funcion)) in formatos.into_iter().enumerate() {
            for k in 0..8 {
                let (w, h) = (2 + (i + k) % 9, 2 + (3 * k) % 11);
                let datos: Vec<u8> = (0..w * h * 16 + k).map(|_| byte()).collect();
                let dec = [-2., 18., -1., 25., 0., 1., 1., 0., 0., 1., 0.2, 0.8];
                let funcion = funcion.then(|| exponencial(&[0.1, 0.9, 0.0], &[1.0, 0.2, 0.7], 1.7));
                let e = Ejemplo { ancho: w, dec: &dec, bpc, bpcomp, espacio: espacio.clone(), funcion, ..RGB };
                comparar(&e, &datos, matriz(i + k), ((3 + k * 2) as u32, [7, 16, 33][k % 3]), 1 + k % 3);
            }
        }
    }

    #[test]
    fn listas_de_triangulos_libres() {
        // Tipos 4, 6 y 7 llegan como lista: triángulos sueltos, solapados y degenerados.
        let mut byte = azar(5150);
        let doc = doc();
        let s = ejemplo(&doc, &RGB, &[]);
        let fmt = Formato::nuevo(&doc, &s).unwrap();
        let conv = fmt.conversion();
        for i in 0..40 {
            let n = [0, 1, 15, 16, 17, 200][i % 6];
            let tris: Vec<Tri> = (0..n)
                .map(|j| {
                    let mut p = [(0.0, 0.0); 3];
                    for q in &mut p {
                        *q = (byte() as f64 / 9.0 - 3.0, byte() as f64 / 7.0 - 4.0);
                    }
                    if j % 13 == 0 {
                        p[2] = p[1]; // área cero
                    }
                    let c = std::array::from_fn(|_| std::array::from_fn(|_| byte() as f32 / 255.0));
                    Tri { p, c }
                })
                .collect();
            let m = matriz(i);
            let tam = ((1 + i % 23) as u32, [1, 16, 17, 70][i % 4]);
            let a = rasterizar_en_orden(&tris, &conv, &m, tam, 1);
            let b = rasterizar_lista(&tris, &conv, &m, tam, 1 + i % 4).unwrap();
            iguales(&a, &b, &format!("caso {i}"));
        }
    }

    const DEC: [f64; 10] = [0., 16., 0., 16., 0., 1., 0., 1., 0., 1.];

    #[test]
    fn mismos_bordes_colores_en_conflicto_y_degenerados() {
        // Varias hojas superpuestas exactamente, orientación alterna. Hay centros en la diagonal.
        let mut datos = Vec::new();
        for j in 0..35u8 {
            let y = if j % 3 == 0 { 0 } else { 255 };
            for x in [0u8, 255] {
                datos.extend_from_slice(&[x, x, y, y, j * 7, 255 - j, x]);
            }
        }
        for m in [Matriz::ID, Matriz::traslacion(0.125, 0.125), Matriz::escala(0.25, 6.)] {
            comparar(&RGB, &datos, m, (18, 99), 4);
        }
    }

    #[test]
    fn datos_no_compatibles_usan_la_ruta_general() {
        let doc = doc();
        let datos = [0u8; 28];
        let mut s = ejemplo(&doc, &RGB, &datos);
        let admite = |s: &Sombreado, b: &[u8], m: &Matriz| {
            let fmt = Formato::nuevo(&doc, s).unwrap();
            intentar(&doc, s, &fmt, &fmt.conversion(), b, m, (2, 2), 1).is_some()
        };
        assert!(admite(&s, &datos, &Matriz::ID));
        // Menos de dos filas completas: no hay celdas.
        assert!(!admite(&s, &datos[..20], &Matriz::ID));
        assert!(!admite(&s, &datos, &Matriz::new(f64::NAN, 0., 0., 1., 0., 0.)));
        s.tipo = 4;
        assert!(!admite(&s, &datos, &Matriz::ID));
    }

    // ---------------------------------------------------------------- norma (ISO 32000-1 §8.7.4.5)
    // Estas pruebas no comparan dos rutas entre sí: comparan con lo que la norma dice que sale.

    /// Malla en un lienzo de 101×101 con Decode [0 101 0 101 …]: espacio = dispositivo.
    fn pintar(e: &Ejemplo, datos: &[u8]) -> Textura {
        let doc = doc();
        let s = ejemplo(&doc, e, datos);
        textura_malla(&doc, &s, datos, &Matriz::ID, (101, 101), 3).unwrap()
    }

    fn px(t: &Textura, x: usize, y: usize) -> [f32; 4] {
        t.px[y * t.w + x]
    }

    const DEC_GRIS: [f64; 6] = [0., 101., 0., 101., 0., 1.];
    const GRIS: Ejemplo<'static> =
        Ejemplo { tipo: 5, ancho: 2, dec: &DEC_GRIS, bpc: 8, bpcomp: 8, espacio: Espacio::Gris, funcion: None };

    #[test]
    fn tipo5_cada_vertice_empieza_en_un_byte() {
        // 8 + 8 + 1 = 17 bits útiles por vértice; ocupa 3 bytes. Mismo dibujo que con 8 bits.
        let ocho = pintar(&GRIS, &[0, 0, 0, 255, 0, 255, 0, 255, 0, 255, 255, 255]);
        let uno = pintar(&Ejemplo { bpcomp: 1, ..GRIS }, &[0, 0, 0, 255, 0, 0x80, 0, 255, 0, 255, 255, 0x80]);
        iguales(&ocho, &uno, "1 bit con relleno");
        assert!((px(&ocho, 50, 50)[0] - 0.5).abs() < 0.01);
    }

    #[test]
    fn tipo4_todos_los_registros_llevan_bandera() {
        let doc = doc();
        // Bandera 0 y tres registros completos (cada uno con su bandera); luego 1 y 2.
        let datos = [
            0, 0, 0, 0, //
            7, 255, 0, 0, // bandera ignorada
            9, 0, 255, 0, // bandera ignorada
            1, 255, 255, 255, // lado B–C + nuevo
            2, 128, 128, 128, // lado A–C + nuevo
        ];
        let s = ejemplo(&doc, &Ejemplo { tipo: 4, ..GRIS }, &datos);
        let fmt = Formato::nuevo(&doc, &s).unwrap();
        let t = triangulos(&doc, &s, &fmt, &datos);
        let p = |v: (f64, f64)| ((v.0 * 255.0 / 101.0).round(), (v.1 * 255.0 / 101.0).round());
        let vs: Vec<_> = t.iter().map(|t| t.p.map(p)).collect();
        assert_eq!(
            vs,
            vec![
                [(0., 0.), (255., 0.), (0., 255.)],
                [(255., 0.), (0., 255.), (255., 255.)],
                [(255., 0.), (255., 255.), (128., 128.)],
            ]
        );
        // Y se dibuja: el primer triángulo es negro y opaco en (25, 25).
        let tex = pintar(&Ejemplo { tipo: 4, ..GRIS }, &datos[..12]);
        assert_eq!(px(&tex, 25, 25), [0.0, 0.0, 0.0, 1.0]);
    }

    /// Cobertura exacta en enteros (unidades de 2⁻¹² de muestra), sin usar nada de `Aristas`.
    fn dentro_exacto(t: &Tri, sx: usize, sy: usize) -> bool {
        let u = |v: f64| (v * 4.0 * 4096.0).round() as i128;
        let p = t.p.map(|(x, y)| (u(x), u(y)));
        let q = (sx as i128 * 4096 + 2048, sy as i128 * 4096 + 2048);
        let cruz = |a: (i128, i128), b: (i128, i128), c: (i128, i128)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
        let e = [cruz(p[0], p[1], q), cruz(p[1], p[2], q), cruz(p[2], p[0], q)];
        cruz(p[0], p[1], p[2]) != 0 && (e.iter().all(|&v| v >= 0) || e.iter().all(|&v| v <= 0))
    }

    #[test]
    fn lados_compartidos_sin_huecos_ni_muestras_de_mas() {
        let doc = doc();
        let s = ejemplo(&doc, &GRIS, &[]);
        let fmt = Formato::nuevo(&doc, &s).unwrap();
        let conv = fmt.conversion();
        let negro = [[0.0f32; 4]; 3];
        // Cuadrado partido por la diagonal, con los vértices en todos los órdenes.
        let (a, b, c, d) = ((0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0));
        for lado in [101u32, 255, 301] {
            for orden in [[b, d, c], [b, c, d], [c, b, d], [c, d, b], [d, b, c], [d, c, b]] {
                let tris = [Tri { p: [a, b, c], c: negro }, Tri { p: orden, c: negro }];
                let m = Matriz::escala(lado as f64, lado as f64);
                let t = rasterizar_lista(&tris, &conv, &m, (lado, lado), 3).unwrap();
                assert!(t.px.iter().all(|p| *p == [0.0, 0.0, 0.0, 1.0]), "hueco con lado {lado}");
                iguales(&rasterizar_en_orden(&tris, &conv, &m, (lado, lado), 1), &t, "cuadrado");
            }
        }
        // Abanicos con agujas finísimas alrededor de un punto: cada muestra, contra enteros.
        let mut byte = azar(4242);
        for _ in 0..30 {
            let mut r = || byte() as f64 + byte() as f64 / 256.0;
            let centro = (8.0 + r() / 32.0, 8.0 + r() / 32.0);
            let mut ang: Vec<f64> = (0..24).map(|_| r() / 256.0 * std::f64::consts::TAU).collect();
            let finos: Vec<f64> = ang.iter().take(8).map(|a| a + 1e-4).collect();
            ang.extend(finos);
            ang.sort_by(f64::total_cmp);
            let pt = |a: f64| (centro.0 + 14.0 * a.cos(), centro.1 + 14.0 * a.sin());
            let tris: Vec<Tri> =
                (0..ang.len()).map(|i| Tri { p: [centro, pt(ang[i]), pt(ang[(i + 1) % ang.len()])], c: negro }).collect();
            let t = rasterizar_lista(&tris, &conv, &Matriz::ID, (24, 24), 2).unwrap();
            for y in 0..24 {
                for x in 0..24 {
                    let n = (0..16).filter(|k| tris.iter().any(|t| dentro_exacto(t, 4 * x + k % 4, 4 * y + k / 4))).count();
                    assert_eq!(px(&t, x, y)[3], n as f32 / 16.0, "píxel {x},{y}");
                }
            }
        }
    }

    #[test]
    fn device_n_con_mas_de_ocho_tintas() {
        // La primera tinta va de 0 a 1 en horizontal y el gris es 1 − tinta; las demás no
        // pintan, pero ocupan su sitio en el registro.
        for tintas in [5usize, 8, 9, 32] {
            for bpcomp in [8i64, 4] {
                let f = exponencial(&[1.0], &[0.0], 1.0);
                let espacio = Espacio::Separacion {
                    n: tintas,
                    alterno: Espacio::Gris.into(),
                    f: Some(Arc::new(crate::funciones::cargar(&doc(), &f).unwrap())),
                    ninguno: false,
                };
                let mut dec = vec![0., 101., 0., 101.];
                dec.extend([0.0, 1.0].repeat(tintas));
                let mut datos = Vec::new();
                for (x, y) in [(0u8, 0u8), (255, 0), (0, 255), (255, 255)] {
                    datos.extend([x, y]);
                    let mut t = vec![0u8; (tintas * bpcomp as usize).div_ceil(8)];
                    t[0] = if bpcomp == 8 { x } else { x & 0xf0 };
                    datos.extend(t);
                }
                let t = pintar(&Ejemplo { dec: &dec, bpcomp, espacio, ..GRIS }, &datos);
                for x in [0usize, 25, 50, 100] {
                    let esperado = 1.0 - (x as f32 + 0.5) / 101.0;
                    let c = px(&t, x, 60);
                    assert!((c[0] - esperado).abs() < 1e-3 && c[3] == 1.0, "{tintas} tintas, x={x}: {c:?}");
                }
            }
        }
    }

    #[test]
    fn la_funcion_se_aplica_despues_de_interpolar() {
        // t va de 0 a 1 en horizontal y f(t) = t². En el centro, la media de las 16 muestras
        // de t² es 63,75/255; convertir en los vértices e interpolar daría 128/255.
        let f = exponencial(&[0.0], &[1.0], 2.0);
        let tex = pintar(&Ejemplo { funcion: Some(f), ..GRIS }, &[0, 0, 0, 255, 0, 255, 0, 255, 0, 255, 255, 255]);
        let esperado: f64 = (0..4).map(|k| ((50.125 + 0.25 * k as f64) / 101.0).powi(2)).sum::<f64>() / 4.0;
        assert!((px(&tex, 50, 50)[0] as f64 - esperado).abs() < 0.003, "{:?} vs {esperado}", px(&tex, 50, 50));
    }

    #[test]
    fn cmyk_se_interpola_antes_de_convertir() {
        // Cian y negro de 0 a 1 juntos: a mitad, rojo = (1 − 0,5)(1 − 0,5) = 0,25, no 0,5.
        let dec = [0., 101., 0., 101., 0., 1., 0., 1., 0., 1., 0., 1.];
        let e = Ejemplo { dec: &dec, espacio: Espacio::Cmyk, ..GRIS };
        let tex = pintar(&e, &[0, 0, 0, 0, 0, 0, 255, 0, 255, 0, 0, 255, 0, 255, 0, 0, 0, 0, 255, 255, 255, 0, 0, 255]);
        let c = px(&tex, 50, 50);
        assert!((c[0] - 0.25).abs() < 0.01 && (c[1] - 0.5).abs() < 0.01, "{c:?}");
    }

    /// Un parche (bandera 0) con los 16 puntos de control `p[i][j]` en el orden del fichero.
    fn parche(tipo: i64, p: &[[(u8, u8); 4]; 4], grises: [u8; 4]) -> Vec<u8> {
        let mut d = vec![0u8];
        let npts = if tipo == 6 { 12 } else { 16 };
        for &(i, j) in crate::sombreado::ORDEN_PARCHE.iter().take(npts) {
            d.extend_from_slice(&[p[i][j].0, p[i][j].1]);
        }
        d.extend_from_slice(&grises);
        d
    }

    fn plano() -> [[(u8, u8); 4]; 4] {
        std::array::from_fn(|i| std::array::from_fn(|j| ((i * 85) as u8, (j * 85) as u8)))
    }

    #[test]
    fn tipo7_usa_los_cuatro_puntos_interiores() {
        // Gris 0 en u = 0 y 1 en u = 1. Plano: el centro es 0,5 y tipo 6 y 7 coinciden.
        let grises = [0, 0, 255, 255];
        let e6 = Ejemplo { tipo: 6, ..GRIS };
        let e7 = Ejemplo { tipo: 7, ..GRIS };
        let seis = pintar(&e6, &parche(6, &plano(), grises));
        let siete = pintar(&e7, &parche(7, &plano(), grises));
        assert!((px(&seis, 50, 50)[0] - 0.5).abs() < 0.01);
        assert!((px(&siete, 50, 50)[0] - 0.5).abs() < 0.01);
        // Mismo borde, interiores desplazados hacia u = 1: el centro de la página cae en u < 0,5.
        let mut p = plano();
        for (i, j) in [(1, 1), (1, 2), (2, 1), (2, 2)] {
            p[i][j].0 += 60;
        }
        let movido = pintar(&e7, &parche(7, &p, grises));
        assert!(px(&movido, 50, 50)[0] < 0.4, "{:?}", px(&movido, 50, 50));
    }

    #[test]
    fn coons_es_el_bicubico_con_esos_interiores() {
        // Superficie de Coons (definición del tipo 6) frente al parche bicúbico con los
        // interiores de `interiores_coons`, en bordes curvos al azar.
        let mut byte = azar(77);
        let bez = |a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64), t: f64| {
            let mt = 1.0 - t;
            let k = [mt * mt * mt, 3.0 * mt * mt * t, 3.0 * mt * t * t, t * t * t];
            (k[0] * a.0 + k[1] * b.0 + k[2] * c.0 + k[3] * d.0, k[0] * a.1 + k[1] * b.1 + k[2] * c.1 + k[3] * d.1)
        };
        for _ in 0..20 {
            let mut p: [[(f64, f64); 4]; 4] = std::array::from_fn(|_| std::array::from_fn(|_| (byte() as f64, byte() as f64)));
            interiores_coons(&mut p);
            for _ in 0..20 {
                let (u, v) = (byte() as f64 / 255.0, byte() as f64 / 255.0);
                let (c1, c2) = (bez(p[0][0], p[1][0], p[2][0], p[3][0], u), bez(p[0][3], p[1][3], p[2][3], p[3][3], u));
                let (d1, d2) = (bez(p[0][0], p[0][1], p[0][2], p[0][3], v), bez(p[3][0], p[3][1], p[3][2], p[3][3], v));
                let coons = |s: fn((f64, f64)) -> f64| {
                    (1.0 - v) * s(c1) + v * s(c2) + (1.0 - u) * s(d1) + u * s(d2)
                        - ((1.0 - u) * (1.0 - v) * s(p[0][0]) + (1.0 - u) * v * s(p[0][3]) + u * v * s(p[3][3]) + u * (1.0 - v) * s(p[3][0]))
                };
                let filas: [(f64, f64); 4] = std::array::from_fn(|i| bez(p[i][0], p[i][1], p[i][2], p[i][3], v));
                let tensor = bez(filas[0], filas[1], filas[2], filas[3], u);
                assert!((coons(|a| a.0) - tensor.0).abs() < 1e-9 && (coons(|a| a.1) - tensor.1).abs() < 1e-9);
            }
        }
    }

    // ---------------------------------------------------------------- caché

    #[test]
    fn cache_distingue_matriz_lienzo_y_stream() {
        let doc = doc();
        let caches = Caches::default();
        let it = |w| Interprete::new(&doc, &caches, w, 9, Matriz::ID, Dic::default());
        let a = ejemplo(&doc, &RGB, &[0; 28]);
        let b = ejemplo(&doc, &RGB, &[0; 28]);
        let base = pintor_sh(&it(7), &a, &Matriz::ID).unwrap();
        assert!(Arc::ptr_eq(&base, &pintor_sh(&it(7), &a, &Matriz::ID).unwrap()));
        let movida = Matriz::traslacion(1e-10, 0.);
        let otra = pintor_sh(&it(7), &a, &movida).unwrap();
        assert!(!Arc::ptr_eq(&base, &otra));
        let grande = pintor_sh(&it(8), &a, &movida).unwrap();
        assert!(!Arc::ptr_eq(&otra, &grande));
        let distinta = pintor_sh(&it(8), &b, &movida).unwrap();
        assert!(!Arc::ptr_eq(&grande, &distinta));
        let testigo = Arc::downgrade(&distinta);
        drop(distinta);
        assert!(testigo.upgrade().is_none());
    }

    #[test]
    fn cache_no_mezcla_espacios_de_recursos() {
        // /ColorSpace /CS0 depende de los recursos de quien pinta: no se reutiliza.
        let doc = doc();
        let caches = Caches::default();
        let it = Interprete::new(&doc, &caches, 7, 9, Matriz::ID, Dic::default());
        let mut s = ejemplo(&doc, &RGB, &[0; 28]);
        let mut entradas: Vec<_> = s.dic.0.iter().filter(|(k, _)| *k != *b"ColorSpace".as_slice()).cloned().collect();
        entradas.push((n(b"ColorSpace"), Objeto::Nombre(n(b"CS0"))));
        s.dic = Dic::nuevo(entradas);
        let p = pintor_sh(&it, &s, &Matriz::ID).unwrap();
        assert!(!Arc::ptr_eq(&p, &pintor_sh(&it, &s, &Matriz::ID).unwrap()));
    }
}
