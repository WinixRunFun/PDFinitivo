//! PDFinitivo: motor de PDF propio.

pub mod documento;
pub mod filtros;
pub mod hilos;
pub mod lexico;
pub mod mapa;
pub mod objetos;
pub mod paginas;
pub mod zlib;

use std::path::Path;

/// Imagen dibujada: RGB de 8 bits, filas de arriba abajo.
pub struct Imagen {
    pub ancho: u32,
    pub alto: u32,
    pub rgb: Vec<u8>,
    /// Tamaño de la página en puntos (con /UserUnit y /Rotate).
    pub pt: (f64, f64),
}

/// Fachada pública del motor.
pub struct Motor {
    pub doc: documento::Documento,
    paginas: usize,
    caches: contenido::Caches,
}

impl Motor {
    pub fn abrir(ruta: &Path) -> Result<Motor, documento::Error> {
        let doc = documento::Documento::abrir(ruta)?;
        let paginas = paginas::contar(&doc);
        Ok(Motor { doc, paginas, caches: contenido::Caches::default() })
    }

    pub fn num_paginas(&self) -> usize {
        self.paginas
    }

    /// Dibuja la página `n` (desde 0) con el lado mayor a `lado` píxeles.
    pub fn dibujar(&self, n: usize, lado: u32) -> Result<Imagen, String> {
        let pag = paginas::pagina(&self.doc, n).ok_or_else(|| "no se encuentra la página".to_string())?;
        let (w, h) = pag.tamano_pt();
        let (aw, ah) = encajar(w, h, lado);
        let s = lado as f64 / w.max(h);
        let ctm = matriz_pagina(&pag, s);
        let traza = std::env::var_os("PDFINITIVO_TRAZA").is_some();
        let t = std::time::Instant::now();
        let hilos = hilos::num_hilos();
        let mut it = contenido::Interprete::new(&self.doc, &self.caches, aw, ah, ctm, pag.recursos.clone());
        let mut lienzo = composicion::Lienzo::new(aw as usize, ah as usize, Some([1.0, 1.0, 1.0]), hilos);
        // Una página grande de texto y vectores se pinta por grupos, y `lista` queda vacía.
        let en_flujo = contenido_grande(&self.doc, &pag)
            .is_some_and(|(previo, s)| it.pagina_en_flujo(previo, self.doc.crudo(&s), Some(&|b| self.doc.datos.soltar(b)), &mut lienzo));
        if !en_flujo {
            let datos = contenido_pagina(&self.doc, &pag);
            if traza {
                eprintln!("contenido: {} bytes en {:?}", datos.len(), t.elapsed());
            }
            it.ejecutar_pagina(&datos, &mut lienzo);
        }
        let lista = it.lista;
        if std::env::var("PDFINITIVO_TRAZA").as_deref() == Ok("2") {
            for (i, o) in lista.ordenes.iter().enumerate().take(4000) {
                match o {
                    lista::Orden::Pintar { forma, fuente, comp, .. } => {
                        let c = match fuente { lista::Fuente::Color(c) => format!("{c:?}"), _ => "pintor".into() };
                        if i % 100 == 0 || i < 5 { eprintln!("{i} pintar segs={} caja={:?} color={c} alfa={} modo={:?}", forma.segs.len(), forma.caja, comp.alfa, comp.modo); }
                    }
                    lista::Orden::Recortar { forma, regla, .. } if i < 400 => {
                        eprintln!("{i} recortar segs={} caja={:?} {:?} {:?}", forma.segs.len(), forma.caja, regla, &forma.segs[..forma.segs.len().min(4)]);
                    }
                    o if i < 400 => eprintln!("{i} {}", match o { lista::Orden::FinRecorte => "fin", lista::Orden::GrupoIni { .. } => "grupo", lista::Orden::GrupoFin { .. } => "fingrupo", _ => "pintar" }),
                    _ => {}
                }
            }
        }
        if traza {
            eprintln!("interpretar: {} órdenes en {:?}", lista.ordenes.len(), t.elapsed());
        }
        let t = std::time::Instant::now();
        lienzo.pintar(&lista);
        let px = lienzo.terminar();
        if traza {
            eprintln!("componer: {:?}", t.elapsed());
        }
        lista::liberar(lista.ordenes, hilos);
        Ok(Imagen { ancho: aw, alto: ah, rgb: composicion::a_rgb8(&px), pt: (w, h) })
    }
}

/// Tamaño en píxeles con el lado mayor a `lado` (como `encajar` de comun.h).
pub fn encajar(w: f64, h: f64, lado: u32) -> (u32, u32) {
    let l = lado as f64;
    let (a, b) = if w >= h { (l, (l * h / w + 0.5).floor()) } else { ((l * w / h + 0.5).floor(), l) };
    ((a as u32).max(1), (b as u32).max(1))
}
pub mod geom;
pub mod raster;
pub mod color;
pub mod composicion;
pub mod contenido;
pub mod funciones;
pub mod imagen;
pub mod lista;
pub mod patron;
pub mod sombreado;
pub mod texto;
pub mod trazo;

/// CTM de la página: espacio de la página → píxeles (y hacia abajo), con CropBox, /UserUnit y /Rotate.
pub fn matriz_pagina(p: &paginas::Pagina, s: f64) -> geom::Matriz {
    let r = p.recorte;
    let uu = p.unidad;
    let m0 = geom::Matriz::traslacion(-r[0], -r[1]).por(&geom::Matriz::escala(uu, uu));
    let (w, h) = ((r[2] - r[0]) * uu, (r[3] - r[1]) * uu);
    let rot = match p.rotacion {
        90 => geom::Matriz::new(0.0, s, s, 0.0, 0.0, 0.0),
        180 => geom::Matriz::new(-s, 0.0, 0.0, s, w * s, 0.0),
        270 => geom::Matriz::new(0.0, -s, -s, 0.0, h * s, w * s),
        _ => geom::Matriz::new(s, 0.0, 0.0, -s, 0.0, h * s),
    };
    m0.por(&rot)
}

/// Si el contenido de la página acaba en un flujo Flate sin predictor y grande, ese flujo y
/// el contenido ya decodificado de los anteriores: es el caso que se puede descomprimir,
/// interpretar y pintar a la vez.
fn contenido_grande(doc: &documento::Documento, p: &paginas::Pagina) -> Option<(Vec<u8>, std::sync::Arc<objetos::Stream>)> {
    let c = doc.get(&p.dic, b"Contents");
    let todos: Vec<objetos::Objeto> = match &c {
        objetos::Objeto::Lista(l) => l.iter().map(|o| doc.resolver(o)).collect(),
        o => vec![o.clone()],
    };
    let (ultimo, antes) = todos.split_last()?;
    let s = ultimo.stream()?;
    let filtros = doc.filtros(s);
    let solo_flate = filtros.len() == 1
        && matches!(filtros[0].0.bytes(), b"FlateDecode" | b"Fl")
        && filtros[0].1.as_ref().map_or(true, |d| doc.get(d, b"Predictor").entero().unwrap_or(1) <= 1);
    if !solo_flate || doc.crudo(s).len() < 8 << 20 {
        return None;
    }
    let mut previo = Vec::new();
    for o in antes {
        if let Some(s) = o.stream() {
            previo.extend_from_slice(&doc.decodificar(s).datos);
            previo.push(b'\n');
        }
    }
    Some((previo, s.clone()))
}

/// Contenido de la página: sus streams decodificados y unidos.
pub fn contenido_pagina(doc: &documento::Documento, p: &paginas::Pagina) -> Vec<u8> {
    let c = doc.get(&p.dic, b"Contents");
    let mut v = Vec::new();
    let mut uno = |o: &objetos::Objeto| {
        if let Some(s) = doc.resolver(o).stream() {
            let datos = doc.decodificar(s).datos;
            if v.is_empty() {
                v = datos;
            } else {
                v.extend_from_slice(&datos);
            }
            v.push(b'\n');
        }
    };
    match &c {
        objetos::Objeto::Lista(l) => {
            for o in l.iter() {
                uno(o);
            }
        }
        o => uno(o),
    }
    v
}
