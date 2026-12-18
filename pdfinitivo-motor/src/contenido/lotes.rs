//! Prepasada de estado para páginas grandes de texto y vectores.
//! Un corte solo es una propuesta. Cada bloque se valida desde su inicio real,
//! con todos sus objetos cerrados. Si falla uno, se interpreta la página de siempre.
use super::*;
use crate::hilos::mapear;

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
type Resumen<'a> = [Option<&'a [u8]>; 14];

fn resumir(d: &[u8]) -> Option<Resumen<'_>> {
    let mut r = [None; 14];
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
        let instruccion = Some(&d[ini..i]);
        let nom = nombre.take();
        let cantidad = std::mem::take(&mut numeros);
        if std::mem::take(&mut objeto) && !matches!(op, b"Tj"|b"TJ"|b"'") { return None; }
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
            _ => return None,
        };
        if pila == 0 {
            if campo == 0 || campo == 2 { r[campo + 1] = None; }
            r[campo] = instruccion;
        }
    }
    (limpio && !array && !texto && !camino && pila == 0).then_some(r)
}

impl<'d> Interprete<'d> {
    /// Solo para el intérprete nuevo de la página. El llamante consume su
    /// lista, nunca reutiliza el estado gráfico final.
    pub(crate) fn ejecutar_pagina(&mut self, d: &[u8]) {
        if self.hilos < 2 || d.len() < 4 * PASO || !self.por_lotes(d, PASO) {
            self.ejecutar(d);
        }
    }

    fn por_lotes(&mut self, d: &[u8], paso: usize) -> bool {
        let partes = dividir(d, paso);
        if partes.len() < 2 { return false; }
        let n = partes.len();
        let traza = std::env::var_os("PDFINITIVO_TRAZA").is_some();
        let t = std::time::Instant::now();
        let resumenes = mapear(n, self.hilos, |i| resumir(partes[i]));
        if resumenes.iter().any(Option::is_none) { return false; }
        // Los glifos de tipo 3 pueden ejecutar contenido arbitrario.
        if let Some(fs) = self.doc.get(&self.est.recursos, b"Font").dic() {
            for (_, o) in fs.iter() {
                if let Some(f) = self.doc.resolver(o).dic() {
                    if self.doc.get(f, b"Subtype").nombre() == Some(&b"Type3"[..]) { return false; }
                }
            }
        }
        let nuevo = || Self::new(self.doc, self.caches, self.lista.ancho, self.lista.alto,
            self.ctm_base, self.est.recursos.clone());
        let mut prefijo = nuevo();
        let mut estados = Vec::with_capacity(n);
        for r in resumenes.into_iter().flatten() {
            estados.push(prefijo.est.clone());
            for op in r.into_iter().flatten() { prefijo.ejecutar(op); }
        }
        let t1 = t.elapsed();
        let mayor = (0..n).max_by_key(|&i| partes[i].len()).unwrap();
        let mut grupos = mapear(n, self.hilos, |i| {
            let mut it = nuevo();
            it.est = estados[i].clone();
            if i != mayor { it.hilos = 1; }
            it.ejecutar(partes[i]);
            it.lista.ordenes
        });
        let t2 = t.elapsed();
        self.lista.ordenes.reserve_exact(grupos.iter().map(Vec::len).sum());
        for g in &mut grupos { self.lista.ordenes.append(g); }
        if traza {
            eprintln!("{} lotes, resumen y prefijos {:?}, interpretación {:?}, unión {:?}",
                n, t1, t2-t1, t.elapsed()-t2);
        }
        true
    }
}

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
        if !a.por_lotes(d, paso) {
            return None;
        }
        b.ejecutar(d);
        let (pa, pb) = (renderizar(&a.lista, Some([1.0; 3]), 1), renderizar(&b.lista, Some([1.0; 3]), 1));
        assert!(pb.iter().any(|p| p[0] < 0.9), "la página de prueba no pinta nada");
        Some(a.lista.ordenes.len() == b.lista.ordenes.len() && pa == pb)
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
        ] {
            assert_eq!(coinciden(&pagina(antes), 150), Some(true), "{antes}");
        }
    }

    #[test]
    fn ante_la_duda_se_rechaza() {
        for antes in [
            "1 0 0 rg sc", "/F1 Tf", "Tf", "q", "Q", "1 0 0 1 5 5 cm", "0 0 40 40 re W n", "[3 2] 0 d", "/G gs",
            "/X Do", "BT", "BT q ET", "1 Tr", "(sin cerrar", "<< /A 1 >>", "BI /W 1 ID x EI", "/Otro cs", "] 0 g",
        ] {
            assert_eq!(coinciden(&pagina(antes), 150), None, "{antes}");
        }
    }
}
