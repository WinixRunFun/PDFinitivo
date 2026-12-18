//! Árbol de páginas: recuento, búsqueda de la página n y atributos heredados.
//!
//! Nunca recursivo. La búsqueda baja usando /Count para saltar subárboles enteros. Si el árbol es
//! patológicamente hondo (un nodo por nivel), al pasar de cierto número de pasos se indexan
//! los objetos comprimidos en paralelo, en la misma pasada que los descomprime.

use crate::documento::Documento;
use crate::objetos::*;

#[derive(Clone, Debug)]
pub struct Pagina {
    pub dic: Dic,
    pub referencia: Option<Ref>,
    pub media: [f64; 4],
    pub recorte: [f64; 4],
    pub rotacion: i32,
    pub unidad: f64,
    pub recursos: Dic,
}

impl Pagina {
    /// Tamaño visible en puntos (con /UserUnit y /Rotate aplicados).
    pub fn tamano_pt(&self) -> (f64, f64) {
        let r = &self.recorte;
        let (w, h) = ((r[2] - r[0]).abs() * self.unidad, (r[3] - r[1]).abs() * self.unidad);
        if self.rotacion % 180 != 0 {
            (h, w)
        } else {
            (w, h)
        }
    }
}

fn caja(doc: &Documento, o: &Objeto) -> Option<[f64; 4]> {
    let o = doc.resolver(o);
    let l = o.lista()?;
    if l.len() < 4 {
        return None;
    }
    let v: Vec<f64> = l.iter().take(4).map(|x| doc.resolver(x).num().unwrap_or(0.0)).collect();
    let (x0, x1) = (v[0].min(v[2]), v[0].max(v[2]));
    let (y0, y1) = (v[1].min(v[3]), v[1].max(v[3]));
    if !(x1 > x0 && y1 > y0) || !x0.is_finite() || !y1.is_finite() {
        return None;
    }
    Some([x0, y0, x1, y1])
}

pub fn contar(doc: &Documento) -> usize {
    let raiz = doc.raiz();
    let pags = doc.get(&raiz, b"Pages");
    match pags.dic() {
        Some(d) => {
            let c = doc.get(d, b"Count").entero().unwrap_or(0);
            if c > 0 {
                return c as usize;
            }
            // /Count ausente o roto: contar de verdad.
            contar_a_mano(doc, d)
        }
        None => 0,
    }
}

fn contar_a_mano(doc: &Documento, raiz: &Dic) -> usize {
    let mut pila = vec![raiz.clone()];
    let mut n = 0;
    let mut pasos = 0;
    while let Some(d) = pila.pop() {
        pasos += 1;
        if pasos > 50_000_000 {
            break;
        }
        match doc.get(&d, b"Kids").lista() {
            Some(kids) if !d.es_tipo(b"Page") => {
                for k in kids.iter().rev() {
                    if let Some(kd) = doc.resolver(k).dic() {
                        pila.push(kd.clone());
                    }
                }
            }
            _ => n += 1,
        }
    }
    n
}

#[derive(Default, Clone)]
struct Herencia {
    media: Option<Objeto>,
    recorte: Option<Objeto>,
    rotacion: Option<Objeto>,
    recursos: Option<Objeto>,
}

impl Herencia {
    fn tomar(&mut self, d: &Dic) {
        if let Some(o) = d.get(b"MediaBox") {
            self.media = Some(o.clone());
        }
        if let Some(o) = d.get(b"CropBox") {
            self.recorte = Some(o.clone());
        }
        if let Some(o) = d.get(b"Rotate") {
            self.rotacion = Some(o.clone());
        }
        if let Some(o) = d.get(b"Resources") {
            self.recursos = Some(o.clone());
        }
    }
}

/// Índice estructural del árbol de páginas para documentos enormes: nodos con /Kids, en arrays.
pub(crate) struct Indice {
    /// número de objeto → posición en `nodos` (u32::MAX si no es nodo intermedio indexado)
    pos: Vec<u32>,
    nodos: Vec<NodoI>,
    hijos: Vec<u32>,
}

struct NodoI {
    ini: u32,
    len: u32,
    cuenta: i64,
    /// Define algún atributo heredable (MediaBox, CropBox, Rotate, Resources).
    hereda: bool,
}

fn construir_indice(doc: &Documento) -> Indice {
    let partes = doc.mapear_comprimidos(crate::hilos::num_hilos(), |num, b| {
        // Filtro barato antes de analizar: solo nos interesan los nodos con /Kids.
        if crate::lexico::buscar(b, b"Kids", 0).is_none() {
            return None;
        }
        let o = Documento::analizar(b);
        let d = o.dic()?;
        if d.es_tipo(b"Page") {
            return None;
        }
        let kids: Vec<u32> = d.get(b"Kids")?.lista()?.iter().filter_map(|k| k.referencia().map(|r| r.num)).collect();
        let cuenta = d.get(b"Count").and_then(|o| o.entero()).unwrap_or(-1);
        let hereda = [&b"MediaBox"[..], b"CropBox", b"Rotate", b"Resources"].iter().any(|k| d.contiene(k));
        Some((num, cuenta, kids, hereda))
    });
    let n = doc.num_objetos() + 1;
    let cantidad = partes.iter().map(Vec::len).sum();
    let mut idx = Indice { pos: vec![u32::MAX; n], nodos: Vec::with_capacity(cantidad), hijos: Vec::new() };
    for parte in partes {
        for (num, cuenta, kids, hereda) in parte {
            if (num as usize) < n {
                idx.pos[num as usize] = idx.nodos.len() as u32;
                idx.nodos.push(NodoI { ini: idx.hijos.len() as u32, len: kids.len() as u32, cuenta, hereda });
                idx.hijos.extend_from_slice(&kids);
            }
        }
    }
    idx
}

/// Devuelve la hoja y solo los nodos del camino que cambian atributos heredables.
fn bajar_indice(doc: &Documento, idx: &Indice, raiz: u32, n: usize) -> Option<(u32, Vec<u32>)> {
    let mut camino = Vec::new();
    let mut nodo = raiz;
    let mut restante = n;
    let cuenta_de = |num: u32| -> usize {
        match idx.pos.get(num as usize) {
            Some(&p) if p != u32::MAX => {
                let c = idx.nodos[p as usize].cuenta;
                if c >= 0 {
                    c as usize
                } else {
                    doc.objeto(num).dic().map(|d| contar_a_mano(doc, d)).unwrap_or(0)
                }
            }
            // Comprimido y sin /Kids (el índice los tiene todos): hoja.
            _ if matches!(doc.entrada(num), crate::documento::Entrada::EnStream(..)) => 1,
            // Un objeto que no está en object streams: se mira de verdad.
            _ => match doc.objeto(num).dic() {
                Some(d) if d.contiene(b"Kids") && !d.es_tipo(b"Page") => {
                    doc.get(d, b"Count").entero().filter(|&c| c >= 0).map(|c| c as usize).unwrap_or_else(|| contar_a_mano(doc, d))
                }
                _ => 1,
            },
        }
    };
    for _ in 0..50_000_000usize {
        let p = match idx.pos.get(nodo as usize) {
            Some(&p) if p != u32::MAX => p,
            _ => return if restante == 0 { Some((nodo, camino)) } else { None },
        };
        let ni = &idx.nodos[p as usize];
        if ni.hereda {
            camino.push(nodo);
        }
        let mut sig = None;
        for &k in &idx.hijos[ni.ini as usize..(ni.ini + ni.len) as usize] {
            let c = cuenta_de(k);
            if restante < c {
                sig = Some(k);
                break;
            }
            restante -= c;
        }
        nodo = sig?;
    }
    None
}

fn pagina_por_indice(doc: &Documento, n: usize) -> Option<Pagina> {
    // El índice vive lo mismo que su documento. mapear_comprimidos ya
    // obtiene cada ObjStm, así que no hace falta una precarga global.
    let idx = doc.indice_paginas.get_or_init(|| {
        let t = std::time::Instant::now();
        let i = construir_indice(doc);
        if std::env::var_os("PDFINITIVO_TRAZA").is_some() {
            eprintln!("índice de páginas: {} nodos en {:?}", i.nodos.len(), t.elapsed());
        }
        i
    });
    let raiz = doc.raiz().get(b"Pages")?.referencia()?.num;
    let (hoja, camino) = bajar_indice(doc, idx, raiz, n)?;
    // Herencia: de arriba abajo por el camino, solo los nodos que definen algo.
    let mut her = Herencia::default();
    for &c in &camino {
        if let Some(d) = doc.objeto(c).dic() {
            her.tomar(d);
        }
    }
    let dic = doc.objeto(hoja).dic()?.clone();
    her.tomar(&dic);
    Some(terminar(doc, dic, Some(Ref { num: hoja, gen: 0 }), her))
}

/// Página `n` (desde 0).
pub fn pagina(doc: &Documento, n: usize) -> Option<Pagina> {
    let raiz = doc.raiz();
    let mut nodo = doc.get(&raiz, b"Pages").dic()?.clone();
    let mut her = Herencia::default();
    let mut restante = n;
    let mut pasos = 0usize;
    let mut precargado = false;
    let mut referencia = None;
    loop {
        pasos += 1;
        if pasos > 20_000_000 {
            return None;
        }
        if pasos == 64 && !precargado {
            precargado = true;
            if let Some(p) = pagina_por_indice(doc, n) {
                return Some(p);
            }
        }
        her.tomar(&nodo);
        let kids = doc.get(&nodo, b"Kids");
        let kids = match kids.lista() {
            Some(k) if !nodo.es_tipo(b"Page") => k.to_vec(),
            _ => {
                if restante == 0 {
                    break;
                }
                return None;
            }
        };
        let mut siguiente = None;
        for k in kids.iter() {
            let kd = match doc.resolver(k).dic() {
                Some(d) => d.clone(),
                None => continue,
            };
            let es_hoja = kd.es_tipo(b"Page") || (!kd.contiene(b"Kids") && !kd.es_tipo(b"Pages"));
            let cuenta = if es_hoja {
                1
            } else {
                doc.get(&kd, b"Count").entero().filter(|&c| c >= 0).map(|c| c as usize).unwrap_or_else(|| contar_a_mano(doc, &kd))
            };
            if restante < cuenta {
                referencia = k.referencia();
                siguiente = Some(kd);
                break;
            }
            restante -= cuenta;
        }
        match siguiente {
            Some(s) => nodo = s,
            None => return None,
        }
    }
    Some(terminar(doc, nodo, referencia, her))
}

fn terminar(doc: &Documento, nodo: Dic, referencia: Option<Ref>, her: Herencia) -> Pagina {
    let media = her.media.as_ref().and_then(|o| caja(doc, o)).unwrap_or([0.0, 0.0, 612.0, 792.0]);
    let mut recorte = her.recorte.as_ref().and_then(|o| caja(doc, o)).unwrap_or(media);
    // CropBox se recorta con MediaBox.
    recorte = [recorte[0].max(media[0]), recorte[1].max(media[1]), recorte[2].min(media[2]), recorte[3].min(media[3])];
    if !(recorte[2] > recorte[0] && recorte[3] > recorte[1]) {
        recorte = media;
    }
    let rot = her.rotacion.as_ref().and_then(|o| doc.resolver(o).entero()).unwrap_or(0);
    let rotacion = (((rot / 90) * 90) % 360 + 360) % 360;
    let unidad = doc.get(&nodo, b"UserUnit").num().filter(|u| *u > 0.0 && u.is_finite()).unwrap_or(1.0);
    let recursos = her.recursos.as_ref().map(|o| doc.resolver(o)).and_then(|o| o.dic().cloned()).unwrap_or_default();
    Pagina { dic: nodo, referencia, media, recorte, rotacion: rotacion as i32, unidad, recursos }
}

#[cfg(test)]
mod pruebas_indice {
    use super::*;

    fn documento() -> Documento {
        Documento::desde_bytes(b"%PDF-1.6\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF".to_vec()).unwrap()
    }

    #[test]
    fn saltar_ramas_y_conservar_herencia_en_orden() {
        let doc = documento();
        let idx = Indice {
            pos: vec![u32::MAX, 0, 1, 2, 3],
            nodos: vec![
                NodoI { ini: 0, len: 2, cuenta: 6, hereda: true },
                NodoI { ini: 2, len: 0, cuenta: 5, hereda: true },
                NodoI { ini: 2, len: 1, cuenta: 1, hereda: false },
                NodoI { ini: 3, len: 1, cuenta: 1, hereda: true },
            ],
            hijos: vec![2, 3, 4, 8],
        };
        assert_eq!(bajar_indice(&doc, &idx, 1, 5), Some((8, vec![1, 4])));
        assert!(bajar_indice(&doc, &idx, 1, 6).is_none());
    }

    #[test]
    fn el_indice_pertenece_a_cada_documento() {
        let a = documento();
        let b = documento();
        let _ = pagina_por_indice(&a, 0);
        assert!(a.indice_paginas.get().is_some());
        assert!(b.indice_paginas.get().is_none());
        let _ = pagina_por_indice(&b, 0);
        assert!(b.indice_paginas.get().is_some());
    }
}
