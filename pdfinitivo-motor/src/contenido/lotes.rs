//! Prepasada de estado para páginas grandes de texto y vectores.
//! Un corte solo es una propuesta. Cada bloque se valida desde su inicio real,
//! con todos sus objetos cerrados. Si falla uno, se interpreta la página de siempre.
use super::*;
use crate::composicion::Lienzo;
use crate::hilos::mapear;

#[path = "ejes.rs"]
mod ejes;

const PASO: usize = 1 << 20;

// Proponer cortes tras una orden de pintado o un fin de texto. No partir
// caminos enormes por el medio. Sus subcaminos ya tienen reparto propio.
fn dividir(d: &[u8], paso: usize) -> Vec<&[u8]> {
    let mut ini = 0;
    let mut partes = Vec::new();
    for punto in (paso..d.len()).step_by(paso) {
        let fin = d.len().min(punto + 4096);
        let mut corte = None;
        for i in punto..fin {
            if !lexico::es_blanco(d[i]) { continue; }
            if d[i-1] == b'Q' && lexico::es_blanco(d[i-2]) {
                corte = Some(i);
                break;
            }
            if corte.is_none() && (matches!(d[i-1], b'f'|b'F'|b'S'|b's'|b'B'|b'b'|b'n')
                && lexico::es_blanco(d[i-2]) || &d[i-2..i] == b"ET" || &d[i-2..i] == b"f*") {
                corte = Some(i);
            }
        }
        if let Some(i) = corte {
            partes.push(&d[ini..i]);
            ini = i;
        }
    }
    partes.push(&d[ini..]);
    partes
}

// Para una asignación basta conservar la última. Cambiar de espacio de color
// sustituye también sus componentes. Las órdenes sc y SC solo cambian estos.
type Resumen<'a> = [Option<&'a [u8]>; 15];

/// Cada corte empieza antes de los operandos de m o re. La última entrada
/// apunta justo antes de S. Se conserva un único pintado para todo el trazo.
struct Trazo {
    cortes: Vec<usize>,
    fin: usize,
}

fn resumir(d: &[u8], dividir_trazos: bool) -> Option<(Resumen<'_>, Vec<Trazo>)> {
    let mut r = [None; 15];
    let mut trazos = Vec::new();
    let mut cortes = Vec::new();
    let (mut i, mut ini, mut pila) = (0, 0, 0usize);
    let (mut texto, mut camino, mut array) = (false, false, false);
    let mut nombre = None;
    let mut numeros = 0usize;
    let mut objeto = false;
    let mut limpio = true;
    while i < d.len() {
        let p = i;
        let c = d[i];
        i += 1;
        if lexico::es_blanco(c) { continue; }
        if c == b'%' {
            while i < d.len() && !matches!(d[i], b'\n'|b'\r') { i += 1; }
            if i == d.len() { return None; }
            continue;
        }
        limpio = false;
        match c {
            b'(' => {
                objeto = true;
                let mut nivel = 1usize;
                while nivel > 0 {
                    match *d.get(i)? {
                        b'(' => nivel += 1,
                        b')' => nivel -= 1,
                        b'\\' => i += 1,
                        _ => {}
                    }
                    i += 1;
                }
                continue;
            }
            b'<' if d.get(i) != Some(&b'<') => {
                objeto = true;
                i += d[i..].iter().position(|&x| x == b'>')? + 1;
                continue;
            }
            b'[' if !array => { array = true; objeto = true; continue; }
            b']' if array => { array = false; continue; }
            b'/' if !array && nombre.is_none() && numeros == 0 && !objeto => {
                while i < d.len() && CLASE[d[i] as usize] == 0 { i += 1; }
                nombre = Some(&d[p+1..i]);
                continue;
            }
            _ if CLASE[c as usize] != 0 => return None,
            _ => {}
        }
        while i < d.len() && CLASE[d[i] as usize] == 0 { i += 1; }
        if matches!(c, b'0'..=b'9'|b'-'|b'+'|b'.') { numeros += 1; continue; }
        if array { return None; }
        let op = &d[p..i];
        if dividir_trazos {
            match op {
                b"m" | b"re" => {
                    if !camino {
                        cortes.clear();
                        cortes.push(ini);
                    } else if cortes.last().is_some_and(|&ultimo| ini - ultimo >= PASO / 2) {
                        cortes.push(ini);
                    }
                }
                b"l" | b"c" | b"v" | b"y" | b"h" => {}
                b"S" if cortes.len() >= 4 && numeros == 0 && !texto => {
                    cortes.push(ini);
                    trazos.push(Trazo { cortes: std::mem::take(&mut cortes), fin: i });
                }
                _ => cortes.clear(),
            }
        }
        let instruccion = Some(&d[ini..i]);
        let nom = nombre.take();
        let cantidad = std::mem::take(&mut numeros);
        if std::mem::take(&mut objeto) && !matches!(op, b"Tj"|b"TJ"|b"'"|b"d") { return None; }
        ini = i;
        limpio = true;
        if nom.is_some() && !matches!(op, b"Tf"|b"cs"|b"CS") { return None; }
        let campo = match op {
            b"q" if !texto && !camino && pila < 4096 => { pila += 1; continue; }
            b"Q" if !texto && !camino && pila > 0 => { pila -= 1; continue; }
            b"cm" if pila > 0 && !texto && !camino => continue,
            b"m"|b"re" if !texto => { camino = true; continue; }
            b"l"|b"c"|b"v"|b"y"|b"h" if camino => continue,
            b"S"|b"s"|b"f"|b"F"|b"f*"|b"B"|b"B*"|b"b"|b"b*"|b"n" if !texto => {
                camino = false;
                continue;
            }
            b"BT" if !texto && !camino => { texto = true; continue; }
            b"ET" if texto => { texto = false; continue; }
            b"Td"|b"Tm"|b"T*"|b"Tj"|b"TJ"|b"'" if texto => continue,
            b"cs"|b"CS" if !matches!(nom?,b"DeviceRGB"|b"DeviceCMYK"|b"DeviceGray"|b"RGB"|b"CMYK"|b"G") => return None,
            b"cs"|b"rg"|b"g"|b"k" => 0,
            b"sc"|b"scn" if cantidad > 0 => 1,
            b"CS"|b"RG"|b"G"|b"K" => 2,
            b"SC"|b"SCN" if cantidad > 0 => 3,
            b"w" => 4, b"J" => 5, b"j" => 6, b"M" => 7,
            b"Tf" if nom.is_some() && cantidad == 1 => 8,
            b"Tc" => 9, b"Tw" => 10, b"Tz" => 11, b"TL" => 12, b"Ts" => 13,
            b"d" if !texto && !camino => 14,
            _ => return None,
        };
        if pila == 0 {
            if campo == 0 || campo == 2 { r[campo + 1] = None; }
            r[campo] = instruccion;
        }
    }
    (limpio && !array && !texto && !camino && pila == 0).then_some((r, trazos))
}

impl<'d> Interprete<'d> {
    /// Solo para el intérprete nuevo de la página. El llamante consume su
    /// lista, nunca reutiliza el estado gráfico final.
    pub(crate) fn ejecutar_pagina(&mut self, d: &[u8], lienzo: &mut Lienzo) {
        if self.hilos < 2 || d.len() < 4 * PASO || !self.por_lotes(d, PASO, Some(lienzo)) {
            self.ejecutar(d);
        }
    }

    /// Los glifos de tipo 3 pueden ejecutar contenido arbitrario.
    fn hay_tipo3(&self) -> bool {
        if let Some(fs) = self.doc.get(&self.est.recursos, b"Font").dic() {
            for (_, o) in fs.iter() {
                if let Some(f) = self.doc.resolver(o).dic() {
                    if self.doc.get(f, b"Subtype").nombre() == Some(&b"Type3"[..]) { return true; }
                }
            }
        }
        false
    }

    /// Página cuyo contenido es `previo`, ya decodificado, seguido de un flujo Flate grande,
    /// `crudo`: se descomprime, se
    /// interpreta por lotes y se pinta a la vez, sin tener nunca el contenido entero ni todas
    /// sus órdenes en memoria. Devuelve `false`, sin haber pintado nada, si no es aplicable.
    ///
    /// Los lotes se validan según llegan. Si uno no pasa, lo anterior ya está pintado con su
    /// estado exacto, y el resto de la página se interpreta de seguido desde ese estado.
    pub(crate) fn pagina_en_flujo(&mut self, previo: Vec<u8>, crudo: &[u8], soltar: pdfinitivo_inflate::Soltar, lienzo: &mut Lienzo) -> bool {
        self.pagina_en_flujo_con(previo, crudo, soltar, lienzo, PASO)
    }

    fn pagina_en_flujo_con(&mut self, previo: Vec<u8>, crudo: &[u8], soltar: pdfinitivo_inflate::Soltar, lienzo: &mut Lienzo, paso: usize) -> bool {
        use std::collections::BTreeMap;
        use std::sync::{Condvar, Mutex};
        if self.hilos < 2 || self.hay_tipo3() { return false; }
        struct Cola {
            trozos: BTreeMap<u64, Vec<u8>>,
            /// El descompresor espera antes de entregar más allá de esta posición.
            tope: u64,
            fin: bool,
        }
        let hilos = self.hilos;
        let dividir_trazos = std::env::var_os("PDFINITIVO_SIN_SUBTRAZOS").is_none();
        let objetivo = 2 * hilos * paso;
        let cola = Mutex::new(Cola { trozos: BTreeMap::new(), tope: 3 * objetivo as u64, fin: false });
        let cv = Condvar::new();
        let traza = std::env::var_os("PDFINITIVO_TRAZA").is_some();
        let t = std::time::Instant::now();
        let (ancho, alto) = (self.lista.ancho, self.lista.alto);
        let nuevo = || Self::new(self.doc, self.caches, ancho, alto, self.ctm_base, self.est.recursos.clone());
        let lotes = std::thread::scope(|s| {
            s.spawn(|| {
                let t_inf = std::time::Instant::now();
                let _ = pdfinitivo_inflate::zlib_paralelo_soltando(crudo, hilos, &|off, b| {
                    if b.is_empty() { return; }
                    let mut g = cola.lock().unwrap();
                    while off > g.tope { g = cv.wait(g).unwrap(); }
                    drop(g);
                    let v = b.to_vec();
                    let mut g = cola.lock().unwrap();
                    g.trozos.insert(off, v);
                    cv.notify_all();
                }, soltar);
                if traza { eprintln!("en flujo: descompresión terminada a los {:?}", t_inf.elapsed()); }
                cola.lock().unwrap().fin = true;
                cv.notify_all();
            });
            lienzo.pintar_en_flujo(|entregar| {
                // `frontera` y `procesado` cuentan bytes del flujo, sin `previo`.
                let mut pendiente_previo = previo.len();
                let mut buf: Vec<u8> = previo;
                let (mut frontera, mut procesado) = (0u64, 0u64);
                let mut minimo = objetivo;
                let mut prefijo = nuevo();
                let (mut roto, mut fin, mut lotes) = (false, false, 0usize);
                let mut tiempos = [std::time::Duration::ZERO; 4];
                loop {
                    let t0 = std::time::Instant::now();
                    // Juntar lo que haya llegado seguido, hasta tener un grupo o el final.
                    while !roto && !fin && buf.len() < minimo {
                        let mut g = cola.lock().unwrap();
                        // Antes de esperar, dejar paso a lo que ya cabe.
                        g.tope = procesado + (3 * objetivo.max(minimo)) as u64;
                        cv.notify_all();
                        let mut llegados = Vec::new();
                        loop {
                            let mut juntado = buf.len();
                            while let Some(e) = g.trozos.first_entry() {
                                if *e.key() != frontera || (!roto && juntado >= minimo) { break; }
                                juntado += e.get().len();
                                let v = e.remove();
                                frontera += v.len() as u64;
                                llegados.push(v);
                            }
                            if !llegados.is_empty() { break; }
                            if g.fin { fin = true; break; }
                            g = cv.wait(g).unwrap();
                        }
                        if roto { procesado = frontera; }
                        g.tope = procesado + (3 * objetivo.max(minimo)) as u64;
                        drop(g);
                        cv.notify_all();
                        for v in llegados { buf.extend_from_slice(&v); }
                    }
                    if fin { buf.push(b'\n'); }
                    if roto {
                        // De seguido y en un hilo, pero sin esperar al contenido entero: se
                        // interpreta lo que va llegando y se suelta. Un operador que queda a
                        // medias al final de lo recibido espera al trozo siguiente.
                        const MARGEN: usize = 1 << 20;
                        let mut it = nuevo();
                        it.est = prefijo.est.clone();
                        loop {
                            let hecho = if fin {
                                it.ejecutar(&buf);
                                buf.len()
                            } else {
                                it.ejecutar_tramo(&buf, buf.len().saturating_sub(MARGEN))
                            };
                            buf.drain(..hecho);
                            let de_previo = hecho.min(pendiente_previo);
                            pendiente_previo -= de_previo;
                            procesado += (hecho - de_previo) as u64;
                            if fin { break; }
                            let mut g = cola.lock().unwrap();
                            g.tope = procesado + (3 * objetivo + buf.len()) as u64;
                            cv.notify_all();
                            let mut llegados = Vec::new();
                            loop {
                                let mut juntado = 0;
                                while let Some(e) = g.trozos.first_entry() {
                                    if *e.key() != frontera || juntado >= objetivo { break; }
                                    juntado += e.get().len();
                                    let v = e.remove();
                                    frontera += v.len() as u64;
                                    llegados.push(v);
                                }
                                if !llegados.is_empty() { break; }
                                if g.fin { fin = true; break; }
                                g = cv.wait(g).unwrap();
                            }
                            drop(g);
                            for v in llegados { buf.extend_from_slice(&v); }
                            if fin { buf.push(b'\n'); }
                        }
                        entregar(it.lista);
                        break;
                    }
                    tiempos[0] += t0.elapsed();
                    let t0 = std::time::Instant::now();
                    let partes = dividir(&buf, paso);
                    // Sin llegar al final, la última parte puede estar a medias.
                    let usar = if fin { partes.len() } else { partes.len() - 1 };
                    if usar == 0 {
                        minimo = buf.len() + objetivo;
                        cola.lock().unwrap().tope = procesado + (3 * minimo) as u64;
                        cv.notify_all();
                        continue;
                    }
                    minimo = objetivo;
                    let resumenes = mapear(usar, hilos, |i| resumir(partes[i], dividir_trazos && partes[i].len() >= PASO * 2));
                    let mut estados = Vec::with_capacity(usar);
                    for r in &resumenes {
                        let Some((r, _)) = r else { roto = true; break; };
                        estados.push(prefijo.est.clone());
                        for op in r.iter().flatten() { prefijo.ejecutar(op); }
                    }
                    tiempos[1] += t0.elapsed();
                    let t0 = std::time::Instant::now();
                    let validos = estados.len();
                    let volumen = resumenes[..validos].iter().flatten().flat_map(|r| &r.1).map(|tr| tr.fin - tr.cortes[0]).sum::<usize>().max(1);
                    let mut grupos = mapear(validos, hilos, |i| {
                        let mut it = nuevo();
                        it.est = estados[i].clone();
                        if partes[i].len() <= 2 * paso { it.hilos = 1; }
                        it.lote(partes[i], &resumenes[i].as_ref().unwrap().1, hilos, volumen)
                    });
                    tiempos[2] += t0.elapsed();
                    let t0 = std::time::Instant::now();
                    let mut lista = Lista::new(ancho, alto);
                    lista.ordenes.reserve_exact(grupos.iter().map(Vec::len).sum());
                    for g in &mut grupos { lista.ordenes.append(g); }
                    entregar(lista);
                    tiempos[3] += t0.elapsed();
                    lotes += validos;
                    let usado: usize = partes[..validos].iter().map(|p| p.len()).sum();
                    drop(resumenes);
                    buf.drain(..usado);
                    let de_previo = usado.min(pendiente_previo);
                    pendiente_previo -= de_previo;
                    procesado += (usado - de_previo) as u64;
                    if fin {
                        if buf.is_empty() { break; }
                        // Lo que queda tras un lote no válido ya lleva su salto de línea final.
                        buf.pop();
                    }
                }
                if traza { eprintln!("en flujo: esperar datos {:?}, dividir y resumir {:?}, interpretar lotes {:?}, entregar {:?}", tiempos[0], tiempos[1], tiempos[2], tiempos[3]); }
                lotes
            })
        });
        if traza {
            eprintln!("en flujo: {lotes} lotes; descompresión, interpretación y pintado {:?}", t.elapsed());
        }
        true
    }

    /// Con `lienzo`, cada grupo de lotes se pinta y se libera antes de interpretar el
    /// siguiente, y `self.lista` queda vacía. Sin él, las órdenes se acumulan en `self.lista`.
    fn por_lotes(&mut self, d: &[u8], paso: usize, lienzo: Option<&mut Lienzo>) -> bool {
        let partes = dividir(d, paso);
        if partes.len() < 2 { return false; }
        let n = partes.len();
        let traza = std::env::var_os("PDFINITIVO_TRAZA").is_some();
        let t = std::time::Instant::now();
        let dividir_trazos = std::env::var_os("PDFINITIVO_SIN_SUBTRAZOS").is_none();
        let resumenes = mapear(n, self.hilos, |i| resumir(partes[i], dividir_trazos && partes[i].len() >= PASO * 2));
        if resumenes.iter().any(Option::is_none) { return false; }
        if self.hay_tipo3() { return false; }
        let nuevo = || Self::new(self.doc, self.caches, self.lista.ancho, self.lista.alto,
            self.ctm_base, self.est.recursos.clone());
        let mut prefijo = nuevo();
        let mut estados = Vec::with_capacity(n);
        let mut planes = Vec::with_capacity(n);
        for (r, plan) in resumenes.into_iter().flatten() {
            planes.push(plan);
            estados.push(prefijo.est.clone());
            for op in r.into_iter().flatten() { prefijo.ejecutar(op); }
        }
        let t1 = t.elapsed();
        let mayor = (0..n).max_by_key(|&i| partes[i].len()).unwrap();
        let volumen = planes.iter().flatten().map(|tr| tr.fin - tr.cortes[0]).sum::<usize>().max(1);
        let interpretar = |ini: usize, fin: usize| {
            mapear(fin - ini, self.hilos, |k| {
                let i = ini + k;
                let mut it = nuevo();
                it.est = estados[i].clone();
                if i != mayor { it.hilos = 1; }
                it.lote(partes[i], &planes[i], self.hilos, volumen)
            })
        };
        match lienzo {
            None => {
                let mut grupos = interpretar(0, n);
                self.lista.ordenes.reserve_exact(grupos.iter().map(Vec::len).sum());
                for g in &mut grupos { self.lista.ordenes.append(g); }
            }
            // Cada lote deja sus recortes y grupos cerrados, así que la página se puede pintar
            // por tramos, y cada grupo se pinta y se libera mientras se interpreta el siguiente.
            Some(l) => {
                let (ancho, alto, hilos) = (self.lista.ancho, self.lista.alto, self.hilos);
                let por_grupo = 2 * hilos;
                l.pintar_en_flujo(|entregar| {
                    let mut ini = 0;
                    while ini < n {
                        let fin = n.min(ini + por_grupo);
                        let mut grupos = interpretar(ini, fin);
                        let mut lista = Lista::new(ancho, alto);
                        lista.ordenes.reserve_exact(grupos.iter().map(Vec::len).sum());
                        for g in &mut grupos { lista.ordenes.append(g); }
                        entregar(lista);
                        ini = fin;
                    }
                });
            }
        }
        let t2 = t.elapsed();
        if traza {
            eprintln!("{} lotes, resumen y prefijos {:?}, interpretación y pintado {:?}",
                n, t1, t2-t1);
        }
        true
    }

    /// Interpreta un lote validado: los trazos grandes de su plan se reparten entre hilos y
    /// las pinturas pequeñas seguidas se convierten en contribuciones por píxel. `hilos` es el
    /// número de hilos de la página, que fija la altura de las franjas; `volumen`, los bytes
    /// de trazos grandes de los lotes que se interpretan a la vez, para repartir los hilos.
    fn lote(mut self, d: &[u8], plan: &[Trazo], hilos: usize, volumen: usize) -> Vec<Orden> {
        let activar = std::env::var_os("PDFINITIVO_SIN_HUELLAS").is_none();
        let con_ejes = activar && std::env::var_os("PDFINITIVO_SIN_EJES").is_none();
        if activar && std::env::var_os("PDFINITIVO_SIN_PUNTOS").is_none() {
            self.directo = Some(hilos);
        }
        let mut cursor = 0;
        for tr in plan {
            self.ejecutar(&d[cursor..tr.cortes[0]]);
            let equipo = ((tr.fin - tr.cortes[0]).saturating_mul(hilos) / volumen.max(1)).clamp(1, hilos);
            let hecho = con_ejes && ejes::intentar(&mut self, d, tr, hilos, equipo).is_some();
            if !hecho && !self.trazo_partido(d, tr) {
                self.ejecutar(&d[tr.cortes[0]..tr.fin]);
            }
            cursor = tr.fin;
        }
        self.ejecutar(&d[cursor..]);
        if activar {
            composicion::transponer(&mut self.lista, hilos);
        }
        self.lista.ordenes
    }

    fn trazo_partido(&mut self, d: &[u8], tr: &Trazo) -> bool {
        let m = self.est.ctm;
        if self.hilos < 2 || !self.camino.is_empty() || self.recorte_pend.is_some()
            || !self.est.trazo.guiones.is_empty() || !m.escala_media().is_finite()
            || m.escala_media() <= 0.0 {
            return false;
        }
        let tol = 0.15 / m.escala_max().max(1e-300);
        let t = std::time::Instant::now();
        let mut partes = mapear(tr.cortes.len()-1, self.hilos, |j| {
            let mut it = Self::new(self.doc, self.caches, self.lista.ancho, self.lista.alto,
                                   self.ctm_base, self.est.recursos.clone());
            it.hilos = 1;
            it.ejecutar(&d[tr.cortes[j]..tr.cortes[j+1]]);
            if !it.lista.ordenes.is_empty() || !matches!(it.camino.first(), Some(Seg::M(..))) { return None; }
            let mut ap = Aplanador::new(self.lienzo);
            let mut trazador = Trazador::new(&mut ap, m, &self.est.trazo);
            for p in &Self::polilineas(&it.camino, tol) {
                trazador.polilinea(p);
            }
            Some((ap, it.actual, it.inicio))
        });
        if partes.iter().any(Option::is_none) { return false; }
        let (_, actual, inicio) = partes.last().unwrap().as_ref().unwrap();
        self.actual = *actual;
        self.inicio = *inicio;
        let mut planos = partes.drain(..).flatten().map(|p| p.0).collect();
        let dividido = t.elapsed();
        if self.est.modo == Modo::Normal && self.est.mascara.is_none()
            && self.est.recortes == 0 && !self.est.traz.espacio.es_patron()
            && self.est.ca_traz.is_finite() && self.est.traz.rgb.iter().all(|c| c.is_finite())
            && std::env::var_os("PDFINITIVO_SIN_HUELLAS").is_none() {
            match composicion::Huellas::trazo(planos, self.lista.ancho as usize, self.lista.alto as usize,
                                               self.hilos, self.est.traz.rgb, self.est.ca_traz.clamp(0.0,1.0)) {
                Ok(h) => {
                    if std::env::var_os("PDFINITIVO_TRAZA").is_some() {
                        eprintln!("subtrazos {} en {:?}, raster por franjas {:?}", tr.cortes.len()-1, dividido, t.elapsed()-dividido);
                    }
                    self.lista.ordenes.push(Orden::Huellas(Box::new(h)));
                    return true;
                }
                Err(original) => planos = original,
            }
        }
        self.pintar_trazo(Aplanador::unir(planos, self.lienzo), 1.0);
        if std::env::var_os("PDFINITIVO_TRAZA").is_some() {
            eprintln!("subtrazos {} en {:?}, unión {:?}", tr.cortes.len()-1, dividido, t.elapsed()-dividido);
        }
        true
    }
}

#[cfg(test)]
#[path = "pruebas_huellas.rs"]
mod pruebas_huellas;

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::composicion::renderizar;
    use crate::documento::Documento;

    /// Interpreta `d` de las dos maneras. `None` si los lotes lo rechazan; si no, si coinciden.
    fn coinciden(d: &[u8], paso: usize) -> Option<bool> {
        let doc = Documento::desde_bytes(b"%PDF-1.6\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF".to_vec()).unwrap();
        let fuente = |nombre: &[u8]| {
            let nm = |s: &[u8]| Objeto::Nombre(Nombre::nuevo(s));
            Objeto::Dic(Dic::nuevo(vec![
                (Nombre::nuevo(b"Type"), nm(b"Font")),
                (Nombre::nuevo(b"Subtype"), nm(b"Type1")),
                (Nombre::nuevo(b"BaseFont"), nm(nombre)),
            ]))
        };
        let fuentes = Dic::nuevo(vec![
            (Nombre::nuevo(b"F1"), fuente(b"Helvetica")),
            (Nombre::nuevo(b"F2"), fuente(b"Times-Roman")),
        ]);
        let recursos = Dic::nuevo(vec![(Nombre::nuevo(b"Font"), Objeto::Dic(fuentes))]);
        let caches = Caches::default();
        let nuevo = || {
            let mut it = Interprete::new(&doc, &caches, 80, 80, Matriz::ID, recursos.clone());
            it.hilos = 3;
            it
        };
        let (mut a, mut b) = (nuevo(), nuevo());
        if !a.por_lotes(d, paso, None) {
            return None;
        }
        b.ejecutar(d);
        let (pa, pb) = (renderizar(&a.lista, Some([1.0; 3]), 1), renderizar(&b.lista, Some([1.0; 3]), 1));
        assert!(pb.iter().any(|p| p[0] < 0.9), "la página de prueba no pinta nada");
        // Las órdenes no tienen por qué ser las mismas (por lotes, las piezas de un píxel van
        // juntas en una sola de huellas); lo que se pinta, sí.
        Some(pa == pb)
    }

    /// Flujo zlib con bloques sin comprimir.
    fn zlib_almacenado(d: &[u8]) -> Vec<u8> {
        let mut z = vec![0x78, 0x01];
        let n = d.len().div_ceil(60000).max(1);
        for i in 0..n {
            let c = &d[i * 60000..d.len().min((i + 1) * 60000)];
            z.push((i + 1 == n) as u8);
            z.extend((c.len() as u16).to_le_bytes());
            z.extend((!(c.len() as u16)).to_le_bytes());
            z.extend_from_slice(c);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &x in d {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        z.extend(((b << 16) | a).to_be_bytes());
        z
    }

    /// Pinta `previo` + `d` en flujo y de la manera normal. ¿Sale la misma imagen?
    fn en_flujo_coincide(previo: &[u8], d: &[u8], paso: usize) -> bool {
        let doc = Documento::desde_bytes(b"%PDF-1.6\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF".to_vec()).unwrap();
        let nm = |s: &[u8]| Objeto::Nombre(Nombre::nuevo(s));
        let fuente = Objeto::Dic(Dic::nuevo(vec![
            (Nombre::nuevo(b"Type"), nm(b"Font")),
            (Nombre::nuevo(b"Subtype"), nm(b"Type1")),
            (Nombre::nuevo(b"BaseFont"), nm(b"Helvetica")),
        ]));
        let fuentes = Dic::nuevo(vec![(Nombre::nuevo(b"F1"), fuente.clone()), (Nombre::nuevo(b"F2"), fuente)]);
        let recursos = Dic::nuevo(vec![(Nombre::nuevo(b"Font"), Objeto::Dic(fuentes))]);
        let caches = Caches::default();
        let nuevo = || {
            let mut it = Interprete::new(&doc, &caches, 80, 80, Matriz::ID, recursos.clone());
            it.hilos = 3;
            it
        };
        let mut l = Lienzo::new(80, 80, Some([1.0; 3]), 3);
        let mut a = nuevo();
        assert!(a.pagina_en_flujo_con(previo.to_vec(), &zlib_almacenado(d), None, &mut l, paso));
        assert!(a.lista.ordenes.is_empty());
        let mut b = nuevo();
        let mut todo = previo.to_vec();
        todo.extend_from_slice(d);
        todo.push(b'\n');
        b.ejecutar(&todo);
        let pb = renderizar(&b.lista, Some([1.0; 3]), 3);
        assert!(pb.iter().any(|p| p[0] < 0.9), "la página de prueba no pinta nada");
        l.terminar() == pb
    }

    #[test]
    fn en_flujo_sale_la_misma_imagen() {
        // Estados que pasan de un lote a otro, con el contenido repetido para que haya
        // varios grupos, y con parte del contenido en un flujo anterior.
        for antes in ["1 0 0 rg", "0.9 SC 0 1 0 RG", "/F1 18 Tf", "8 w -3 w", "q 0 1 0 rg 9 w Q", "% nota\n0 0 1 rg"] {
            let p = pagina(antes);
            let largo = p.repeat(40);
            for paso in [150, 400, 5000] {
                assert!(en_flujo_coincide(b"", &p, paso), "{antes} {paso}");
                assert!(en_flujo_coincide(b"", &largo, paso), "largo {antes} {paso}");
                assert!(en_flujo_coincide(&p, &largo, paso), "previo {antes} {paso}");
                assert!(en_flujo_coincide(b"0 0 1 rg 3 w\n", &p, paso), "previo corto {antes} {paso}");
            }
        }
    }

    #[test]
    fn en_flujo_un_lote_dudoso_sigue_de_seguido() {
        // Lo que los lotes rechazan no impide pintar: desde ahí se interpreta de seguido.
        for antes in [
            "1 0 0 rg sc", "q", "1 0 0 1 5 5 cm", "0 0 40 40 re W n", "[3 2] 0 d", "BT", "1 Tr", "(sin cerrar", "<< /A 1 >>", "/Otro cs", "] 0 g",
        ] {
            let p = pagina(antes);
            let mut largo = pagina("0 1 0 rg").repeat(10);
            largo.extend_from_slice(&p);
            largo.extend_from_slice(&pagina("2 w").repeat(10));
            for paso in [150, 400] {
                assert!(en_flujo_coincide(b"", &p, paso), "{antes} {paso}");
                assert!(en_flujo_coincide(b"", &largo, paso), "largo {antes} {paso}");
            }
        }
    }

    #[test]
    fn en_flujo_sin_datos_o_con_datos_rotos() {
        let doc = Documento::desde_bytes(b"%PDF-1.6\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF".to_vec()).unwrap();
        let caches = Caches::default();
        for crudo in [&b""[..], &b"\x78\x01\xff\xff\xff"[..], &zlib_almacenado(b"")[..]] {
            let mut it = Interprete::new(&doc, &caches, 40, 40, Matriz::ID, Dic::nuevo(vec![]));
            it.hilos = 3;
            let mut l = Lienzo::new(40, 40, Some([1.0; 3]), 3);
            assert!(it.pagina_en_flujo_con(b"0 0 20 20 re f\n".to_vec(), crudo, None, &mut l, 150));
            let px = l.terminar();
            assert_eq!(px.len(), 1600);
            assert!(px.iter().any(|p| p[0] < 0.5), "lo anterior al flujo roto se pinta");
        }
    }

    const RELLENO: &str = "q 0 0 1 1 re f Q\n";
    const DIBUJO: &str = "BT 8 50 Td (Hola) Tj T* (ab c) Tj ET 8 12 m 40 70 l 70 12 l S 45 8 30 20 re f\n";

    /// `antes` queda en un lote y el dibujo que depende de ese estado, en otro posterior.
    fn pagina(antes: &str) -> Vec<u8> {
        let r = RELLENO.repeat(20);
        format!("/F2 12 Tf 6 w 0.4 g\n{r}{antes}\n{r}{DIBUJO}{r}").into_bytes()
    }

    #[test]
    fn el_estado_pasa_de_un_lote_al_siguiente() {
        for antes in [
            "1 0 0 rg", "0.9 sc 1 0 0 rg", "0.9 SC 0 1 0 RG", "1 0 0 rg 0.5 sc", "/DeviceCMYK cs 1 0 0 0 sc 0.5 0.5 sc", "0 0 1 rg /DeviceGray cs",
            "/DeviceGray cs 1 0 0 sc", "0 1 0 RG 0.3 SC", "/DeviceRGB CS 0 1 0 SC", "2 J 7 J", "1 j 9 j", "8 w w",
            "8 w -3 w", "3 M 0 M", "/F1 18 Tf", "/F1 18 Tf /Nada 9 Tf", "150 Tz", "5 Ts 13 TL 2 Tc 4 Tw",
            "q 0 1 0 rg 9 w Q", "BT /F1 9 Tf 0 0 1 rg ET", "% nota\n0 0 1 rg",
            "[3 2] 0 d", "[9 4] 2 d [] 0 d", "[4] 1 d 3 w",
        ] {
            assert_eq!(coinciden(&pagina(antes), 150), Some(true), "{antes}");
        }
    }

    #[test]
    fn ante_la_duda_se_rechaza() {
        for antes in [
            "1 0 0 rg sc", "/F1 Tf", "Tf", "q", "Q", "1 0 0 1 5 5 cm", "0 0 40 40 re W n", "/G gs",
            "/X Do", "BT", "BT q ET", "1 Tr", "(sin cerrar", "<< /A 1 >>", "BI /W 1 ID x EI", "/Otro cs", "] 0 g",
        ] {
            assert_eq!(coinciden(&pagina(antes), 150), None, "{antes}");
        }
    }
}
