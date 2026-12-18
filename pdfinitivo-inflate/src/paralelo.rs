//! Inflado paralelo de un único stream.
//!
//! La entrada se parte en trozos de `TROZO` bytes. Para cada trozo se busca a ciegas un punto
//! de arranque (ver [`crate::buscar`]): una cabecera de bloque, o una posición dentro de un
//! bloque con Huffman fijo, donde los símbolos se resincronizan solos. Cada trozo se decodifica
//! de forma especulativa sin conocer la ventana de 32 KiB anterior: mientras haga falta, la
//! salida es `u16` y las referencias a la ventana desconocida quedan como marcadores; en cuanto
//! los últimos 32 KiB están limpios se pasa al decodificador rápido de bytes.
//!
//! Cada trozo decodifica hasta el arranque elegido para el siguiente (la primera frontera de
//! bloque o de símbolo en o tras él, según el tipo de arranque). El cosido, en orden, verifica
//! que cada trozo empieza exactamente donde paró el anterior y con un estado compatible; si no
//! (falso positivo), se rehace desde el estado verdadero. Los trozos verificados
//! se resuelven (marcadores → bytes de la ventana anterior) y se entregan al sumidero en
//! paralelo, en cuanto se conoce su posición en la salida y la ventana que necesitan.
//!
//! Memoria acotada: como mucho `ADELANTO` trozos por delante del frente de cosido y un
//! presupuesto de bytes en vuelo.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::buscar::{analizar, Analisis};
use crate::marcas::{inflar_lento, ParadaL, Salida, SalidaU16, MARCA_MALA, VENTANA};
use crate::nucleo::{huffman_u8, huffman_u8_fijo, inflar, Bloque, Estado, FinHuffman, Parada, MARGEN};
use crate::tablas::{fija_combinada, fijas, FIJA_BITS, LIT, LIT2, MALO};
use crate::Error;

/// Bytes de entrada por trozo.
const TROZO: usize = 4 << 20;
/// Salida máxima por pieza (las piezas que se llenan continúan en otra).
const TOPE: usize = 24 << 20;
/// Por debajo de este tamaño de entrada, secuencial.
const MIN_PARALELO: usize = 3 * TROZO;

/// Decodificación secuencial en streaming hacia el sumidero (memoria acotada).
pub(crate) fn secuencial_sumidero(datos: &[u8], sumidero: &(dyn Fn(u64, &[u8]) + Sync), soltar: Soltar) -> Result<u64, Error> {
    const BUF: usize = 4 << 20;
    let mut suelto = 0usize;
    let mut st = Estado::nuevo(datos, 0, Bloque::Cabecera);
    let mut buf: Vec<u8> = Vec::with_capacity(VENTANA + BUF + MARGEN);
    let mut off = 0u64;
    let mut emitido = 0usize; // índice de `buf` hasta el que ya se entregó
    loop {
        let r = inflar(&mut st, datos, &mut buf, 0, u64::MAX, false);
        if buf.len() > emitido {
            sumidero(off, &buf[emitido..]);
            off += (buf.len() - emitido) as u64;
        }
        match r? {
            Parada::SinEspacio => {
                let n = buf.len();
                let v = n.min(VENTANA);
                buf.copy_within(n - v..n, 0);
                buf.truncate(v);
                emitido = v;
                // La entrada ya leída no se vuelve a necesitar.
                if let Some(f) = soltar {
                    let pos = ((st.bits() / 8) as usize).saturating_sub(MARGEN).min(datos.len());
                    if pos >= suelto + TROZO {
                        f(&datos[suelto..pos]);
                        suelto = pos;
                    }
                }
            }
            _ => return Ok(off),
        }
    }
}

/// Decodifica un stream zlib con varios hilos, entregando la salida al `sumidero` como
/// `(posición, bytes)` desde los hilos de trabajo, quizá desordenada, cubriendo cada byte una
/// sola vez. Devuelve el tamaño total. Da exactamente los mismos bytes que la decodificación
/// secuencial. Para entradas pequeñas (o `hilos <= 1`) es secuencial.
pub fn zlib_paralelo(input: &[u8], hilos: usize, sumidero: &(dyn Fn(u64, &[u8]) + Sync)) -> Result<u64, Error> {
    zlib_paralelo_soltando(input, hilos, sumidero, None)
}

/// Aviso de que un tramo de la entrada ya se ha decodificado. Quien la tenga en un fichero
/// mapeado puede devolver esas páginas al sistema. Es solo un aviso: el tramo debe seguir
/// siendo legible, porque un trozo mal sincronizado se vuelve a leer.
pub type Soltar<'a> = Option<&'a (dyn Fn(&[u8]) + Sync)>;

/// Como [`zlib_paralelo`], avisando con `soltar` de cada tramo de entrada ya decodificado.
pub fn zlib_paralelo_soltando(input: &[u8], hilos: usize, sumidero: &(dyn Fn(u64, &[u8]) + Sync), soltar: Soltar) -> Result<u64, Error> {
    let h = crate::cabecera_zlib(input);
    let datos = &input[h..];
    if hilos <= 1 || datos.len() < MIN_PARALELO {
        return secuencial_sumidero(datos, sumidero, soltar);
    }
    paralelo(datos, hilos, TROZO, TOPE, sumidero, soltar)
}

/// Para pruebas: paralelo siempre, con tamaño de trozo y tope de pieza a elegir.
#[doc(hidden)]
pub fn zlib_paralelo_param(input: &[u8], hilos: usize, trozo: usize, tope: usize, sumidero: &(dyn Fn(u64, &[u8]) + Sync)) -> Result<u64, Error> {
    let h = crate::cabecera_zlib(input);
    paralelo(&input[h..], hilos.max(1), trozo.max(64), tope.max(4 * MARGEN), sumidero, None)
}

/// Comodidad: [`zlib_paralelo`] a un `Vec` (la salida entera en memoria).
pub fn zlib_paralelo_a_vec(input: &[u8], hilos: usize) -> Result<Vec<u8>, Error> {
    let v: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    let r = zlib_paralelo(input, hilos, &|off, b| {
        let mut v = v.lock().unwrap();
        let fin = off as usize + b.len();
        if v.len() < fin {
            v.resize(fin, 0);
        }
        v[off as usize..fin].copy_from_slice(b);
    });
    let v = v.into_inner().unwrap();
    r.map(|n| {
        debug_assert_eq!(n as usize, v.len());
        v
    })
}

// ---------------------------------------------------------------------------------------------

struct Ctx<'a> {
    datos: &'a [u8],
    nseg: usize,
    trozo: usize,
    tope: usize,
    analisis: Vec<OnceLock<Analisis>>,
    pool8: Mutex<Vec<Vec<u8>>>,
    pool16: Mutex<Vec<Vec<u16>>>,
}

impl Ctx<'_> {
    fn analisis(&self, j: usize) -> &Analisis {
        self.analisis[j].get_or_init(|| {
            if j == 0 {
                Analisis::Nada
            } else {
                analizar(self.datos, j * self.trozo, ((j + 1) * self.trozo).min(self.datos.len()))
            }
        })
    }

    fn limite(&self, j: usize) -> u64 {
        if j + 1 >= self.nseg {
            u64::MAX
        } else {
            ((j + 1) * self.trozo) as u64 * 8
        }
    }

    fn buf8(&self) -> Vec<u8> {
        let v = self.pool8.lock().unwrap().pop();
        v.unwrap_or_else(|| Vec::with_capacity(VENTANA + self.tope + MARGEN))
    }

    fn buf16(&self) -> Vec<u16> {
        self.pool16.lock().unwrap().pop().unwrap_or_else(|| Vec::with_capacity(256 * 1024))
    }

    fn devolver8(&self, mut cuerpo: Vec<u8>) {
        if cuerpo.capacity() >= VENTANA + self.tope + MARGEN {
            cuerpo.clear();
            self.pool8.lock().unwrap().push(cuerpo);
        }
    }

    fn reciclar(&self, p: Pieza) {
        let Pieza { mut pref16, mut cuerpo, .. } = p;
        if cuerpo.capacity() >= VENTANA + self.tope + MARGEN {
            cuerpo.clear();
            self.pool8.lock().unwrap().push(cuerpo);
        }
        if pref16.capacity() > 0 && pref16.capacity() <= 8 << 20 {
            pref16.clear();
            self.pool16.lock().unwrap().push(pref16);
        }
    }
}

enum Inicio {
    /// Principio del stream.
    Origen,
    /// Según el análisis del trozo (hay que verificarlo al coser).
    Analisis,
    /// Estado verdadero (rehacer tras un falso positivo).
    Seguro(Box<Estado>),
    /// Continuación de una pieza llena; con la ventana si se conoce (salida en bytes).
    Continua(Box<Estado>, Option<Vec<u8>>),
}

enum Fin {
    /// Parada en el arranque del trozo siguiente (o en la primera frontera tras él).
    Corte(Box<Estado>),
    /// Pieza llena: sigue en otra pieza del mismo trozo (la tarea ya está en cola).
    Tope,
    Stream,
    Error(Error),
    /// El análisis no encontró arranque.
    SinArranque,
}

struct Pieza {
    verificable: bool,
    pref16: Vec<u16>,
    cuerpo: Vec<u8>,
    /// Bytes de ventana al principio de `cuerpo` (no son salida de la pieza).
    ini: usize,
    /// Índice de salida del primer fin de bloque de finalidad desconocida.
    eob: Option<usize>,
    /// Estado al final: ¿bloque final? ¿desconocido?
    fin_final: bool,
    fin_desconocido: bool,
    fin: Fin,
    /// Últimos 32 KiB de `cuerpo` si tiene al menos eso.
    ventana: Option<Arc<[u8]>>,
    /// Si la hay, `cuerpo` no lleva bytes sino códigos: el código `c` es el símbolo
    /// `paleta[c]`, un byte o un marcador de la ventana anterior a la pieza.
    paleta: Option<Box<[u16; 256]>>,
}

impl Pieza {
    fn len(&self) -> usize {
        self.pref16.len() + self.cuerpo.len() - self.ini
    }
    /// Símbolo `i` de la salida de la pieza: un byte o un marcador.
    #[inline]
    fn simbolo(&self, i: usize) -> u16 {
        let n16 = self.pref16.len();
        if i < n16 {
            return self.pref16[i];
        }
        let c = self.cuerpo[self.ini + i - n16];
        match &self.paleta {
            Some(p) => p[c as usize],
            None => c as u16,
        }
    }
    /// Memoria que ocupa (lo usado; los búferes se reciclan).
    fn bytes(&self) -> usize {
        self.cuerpo.len() + self.pref16.len() * 2
    }
}

struct TareaDec {
    j: usize,
    k: usize,
    gen: u32,
    inicio: Inicio,
}

/// Dónde debe parar el trozo `j`: (bit, por símbolo).
fn objetivo(ctx: &Ctx, j: usize) -> (u64, bool) {
    if j + 1 >= ctx.nseg {
        return (u64::MAX, false);
    }
    match ctx.analisis(j + 1) {
        // Una cabecera candidata puede caer dentro de un bloque enorme.
        // Parar por símbolo limita el trabajo. encaja valida el estado real.
        Analisis::Cabecera(b) => (*b, true),
        // La cabecera de un almacenado está como mucho 10 bits antes de LEN.
        Analisis::Almacenado(p) => ((*p as u64 * 8).saturating_sub(10), false),
        Analisis::Fijo(b) => (*b, true),
        // Sin arranque en el trozo siguiente: se para en la primera frontera de símbolo tras el
        // límite (en un bloque enorme no habría frontera de bloque hasta el final). El siguiente
        // trozo sigue desde ese estado exacto.
        Analisis::Nada => (ctx.limite(j), true),
    }
}

/// ¿Puede empezar el trozo `j` (según su análisis) donde paró el anterior con este estado?
fn encaja(ctx: &Ctx, j: usize, st: &Estado) -> bool {
    let b = st.bits();
    match ctx.analisis(j) {
        Analisis::Cabecera(c) => st.bloque == Bloque::Cabecera && b == *c,
        Analisis::Almacenado(p) => {
            st.bloque == Bloque::Cabecera
                && (b + 3).div_ceil(8) == *p as u64
                && crate::buscar::palabra(ctx.datos, b) & 7 == 0
        }
        Analisis::Fijo(c) => st.bloque == Bloque::Huffman && st.fijas && b == *c,
        Analisis::Nada => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Decodificación de una pieza.

/// Avisa al sistema de que se va a leer este trozo. Si los datos son un fichero mapeado, lo
/// trae con lecturas grandes en vez de página a página; si no lo son, no hace nada.
#[cfg(unix)]
fn avisar(datos: &[u8], desde: usize, n: usize) {
    const PAGINA: usize = 1 << 16; // múltiplo de cualquier tamaño de página habitual
    const MADV_WILLNEED: i32 = 3;
    extern "C" {
        fn madvise(addr: *mut core::ffi::c_void, len: usize, consejo: i32) -> i32;
    }
    let base = datos.as_ptr() as usize;
    let ini = (base + desde.min(datos.len())).next_multiple_of(PAGINA);
    let fin = (base + (desde + n).min(datos.len())) / PAGINA * PAGINA;
    if fin > ini {
        // SAFETY: páginas enteras dentro de `datos`; el consejo no cambia su contenido.
        unsafe { madvise(ini as *mut core::ffi::c_void, fin - ini, MADV_WILLNEED) };
    }
}
#[cfg(not(unix))]
fn avisar(_: &[u8], _: usize, _: usize) {}

fn decodificar(ctx: &Ctx, t: TareaDec) -> (Pieza, Option<TareaDec>) {
    let datos = ctx.datos;
    if t.k == 0 {
        avisar(datos, t.j * ctx.trozo, ctx.trozo);
    }
    let (lim, por_simbolo) = objetivo(ctx, t.j);
    if t.k == 0 && std::env::var_os("PDFINITIVO_TRAZA_INF").is_some() {
        let a = |j: usize| if j < ctx.nseg { format!("{:?}", ctx.analisis(j)) } else { "-".into() };
        eprintln!("objetivo {} = {lim} simb={por_simbolo} propio={} sig={}", t.j, a(t.j), a(t.j + 1));
    }
    let mut p = Pieza {
        verificable: matches!(t.inicio, Inicio::Analisis),
        pref16: Vec::new(),
        cuerpo: Vec::new(),
        ini: 0,
        eob: None,
        fin_final: false,
        fin_desconocido: false,
        fin: Fin::SinArranque,
        ventana: None,
        paleta: None,
    };
    let (mut st, ventana_u8): (Box<Estado>, Option<Vec<u8>>) = match t.inicio {
        Inicio::Origen => (Box::new(Estado::nuevo(datos, 0, Bloque::Cabecera)), Some(Vec::new())),
        Inicio::Seguro(st) => (st, None),
        Inicio::Continua(st, v) => (st, v),
        Inicio::Analisis => match ctx.analisis(t.j) {
            Analisis::Nada => return (p, None),
            Analisis::Cabecera(b) => (Box::new(Estado::nuevo(datos, *b, Bloque::Cabecera)), None),
            Analisis::Almacenado(byte) => (Box::new(Estado::nuevo(datos, *byte as u64 * 8, Bloque::LenAlmacenado)), None),
            Analisis::Fijo(b) => {
                let mut st = Estado::nuevo(datos, *b, Bloque::Huffman);
                st.fijas = true;
                st.final_desconocido = true;
                (Box::new(st), None)
            }
        },
    };

    // ---- Fase u16 (ventana desconocida), si hace falta.
    let mut sal = match ventana_u8 {
        Some(w) => {
            let mut c = ctx.buf8();
            c.extend_from_slice(&w);
            p.ini = w.len();
            p.cuerpo = c;
            None
        }
        None => Some(SalidaU16 { v: ctx.buf16(), ultima: 0, tope: ctx.tope, revisar: VENTANA }),
    };
    loop {
        let mut compacto = None;
        if let Some(mut sal) = sal.take() {
            loop {
                match inflar_lento(&mut st, datos, &mut sal, lim, por_simbolo, true) {
                    Ok(ParadaL::EobDesconocido) => p.eob = Some(sal.len()),
                    Ok(ParadaL::Limpio) => {
                        let n = sal.v.len();
                        let mut c = ctx.buf8();
                        c.extend(sal.v[n - VENTANA..].iter().map(|&x| x as u8));
                        p.ini = VENTANA;
                        p.cuerpo = c;
                        p.pref16 = sal.v;
                        break;
                    }
                    // Quedan marcadores, pero quizá tan pocos que caben en los bytes libres.
                    Ok(ParadaL::Revisar) => {
                        let n = sal.v.len();
                        match Compacto::nuevo(&sal.v[n - VENTANA..]) {
                            Some(co) => {
                                COMPACTAS.fetch_add(1, Ordering::Relaxed);
                                let mut c = ctx.buf8();
                                c.extend(sal.v[n - VENTANA..].iter().map(|&x| co.codigo(x)));
                                p.ini = VENTANA;
                                p.cuerpo = c;
                                p.pref16 = sal.v;
                                compacto = Some(co);
                                break;
                            }
                            None => sal.revisar = n + VENTANA,
                        }
                    }
                    Ok(ParadaL::SinEspacio) => {
                        p.pref16 = sal.v;
                        p.fin_final = st.final_;
                        p.fin_desconocido = st.final_desconocido;
                        p.fin = Fin::Tope;
                        let sig = TareaDec { j: t.j, k: t.k + 1, gen: t.gen, inicio: Inicio::Continua(st, None) };
                        return (p, Some(sig));
                    }
                    r => {
                        p.pref16 = sal.v;
                        p.fin = match r {
                            Ok(ParadaL::Limite) => Fin::Corte(st),
                            Ok(_) => Fin::Stream,
                            Err(e) => Fin::Error(e),
                        };
                        return (terminar(p), None);
                    }
                }
            }
        }
        let n16 = p.pref16.len();

        // ---- Fase compacta: bytes, con los marcadores que quedan en códigos prestados.
        if let Some(co) = compacto {
            let choque = loop {
                match inflar_compacto(&mut st, datos, &mut p.cuerpo, lim, por_simbolo, &co) {
                    Ok(Compacta::Parada(Parada::EobDesconocido)) => p.eob = Some(n16 + p.cuerpo.len() - p.ini),
                    Ok(Compacta::Choque) => break true,
                    Ok(Compacta::Parada(Parada::SinEspacio)) => {
                        p.paleta = Some(co.inv);
                        p.fin_final = st.final_;
                        p.fin_desconocido = st.final_desconocido;
                        p.fin = Fin::Tope;
                        // La pieza siguiente empieza otra vez con marcadores de su propia ventana.
                        let sig = TareaDec { j: t.j, k: t.k + 1, gen: t.gen, inicio: Inicio::Continua(st, None) };
                        return (p, Some(sig));
                    }
                    r => {
                        p.paleta = Some(co.inv);
                        p.fin = match r {
                            Ok(Compacta::Parada(Parada::Limite)) => Fin::Corte(st),
                            Ok(_) => Fin::Stream,
                            Err(e) => Fin::Error(e),
                        };
                        return (terminar(p), None);
                    }
                }
            };
            debug_assert!(choque);
            CHOQUES.fetch_add(1, Ordering::Relaxed);
            // Ha entrado un literal con un código prestado (o un dato inválido): lo hecho en
            // compacto vuelve a símbolos de 16 bits y se sigue por el camino general.
            let mut v = std::mem::take(&mut p.pref16);
            v.extend(p.cuerpo[p.ini..].iter().map(|&c| co.inv[c as usize]));
            let cuerpo = std::mem::take(&mut p.cuerpo);
            ctx.devolver8(cuerpo);
            p.ini = 0;
            let n = v.len();
            let ultima = match v[n - VENTANA..].iter().rposition(|&x| x >= 256) {
                Some(i) => n - VENTANA + i + 1,
                None => n - VENTANA,
            };
            sal = Some(SalidaU16 { v, ultima, tope: ctx.tope, revisar: n + VENTANA });
            continue;
        }

        // ---- Fase u8 (rápida).
        loop {
            match inflar(&mut st, datos, &mut p.cuerpo, 0, lim, por_simbolo) {
                Ok(Parada::EobDesconocido) => p.eob = Some(n16 + p.cuerpo.len() - p.ini),
                Ok(Parada::SinEspacio) => {
                    let n = p.cuerpo.len();
                    let v = p.cuerpo[n.saturating_sub(VENTANA)..].to_vec();
                    p.fin_final = st.final_;
                    p.fin_desconocido = st.final_desconocido;
                    p.fin = Fin::Tope;
                    let sig = TareaDec { j: t.j, k: t.k + 1, gen: t.gen, inicio: Inicio::Continua(st, Some(v)) };
                    return (precalcular_ventana(p), Some(sig));
                }
                r => {
                    p.fin = match r {
                        Ok(Parada::Limite) => Fin::Corte(st),
                        Ok(_) => Fin::Stream,
                        Err(e) => Fin::Error(e),
                    };
                    return (precalcular_ventana(terminar(p)), None);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Fase compacta.
//
// Un trozo que empieza sin conocer su ventana escribe símbolos de 16 bits: bytes y marcadores.
// Tras 32 KiB de salida, lo que una copia puede traer está todo en la ventana del propio trozo.
// Si en ella quedan `K` marcadores distintos y `D` valores de byte distintos con `D + K <= 256`,
// cada marcador toma prestado un valor de byte que la ventana no usa. Desde ahí las copias
// mueven bytes sin más, y el decodificador rápido sirve tal cual. Lo único que rompe la
// equivalencia es que entre como literal uno de los valores prestados: esas entradas de la
// tabla de Huffman se marcan como inválidas, de modo que el decodificador se detiene en ellas.

/// Veces que una pieza ha pasado a la fase compacta y veces que ha tenido que dejarla, en
/// todo el proceso. Para pruebas y diagnóstico.
#[doc(hidden)]
pub static COMPACTAS: AtomicU64 = AtomicU64::new(0);
#[doc(hidden)]
pub static CHOQUES: AtomicU64 = AtomicU64::new(0);

/// Como mucho estos marcadores distintos para pasar a compacto.
const MAX_PRESTADOS: usize = 64;
/// Entrada que se decodifica de una vez en compacto; ante un choque se repite desde su inicio.
const PASO_COMPACTO: u64 = 8 * (256 << 10);

struct Compacto {
    /// Símbolo de cada código: él mismo, o el marcador al que se ha prestado.
    inv: Box<[u16; 256]>,
    prestado: [bool; 256],
    /// Marcadores con código prestado y su código.
    marcas: Vec<(u16, u8)>,
}

impl Compacto {
    /// Paleta para seguir en bytes tras la ventana `v` (32 KiB de símbolos), si se puede.
    fn nuevo(v: &[u16]) -> Option<Compacto> {
        let mut usado = [false; 256];
        let mut marcas: Vec<(u16, u8)> = Vec::new();
        for &x in v {
            if x < 256 {
                usado[x as usize] = true;
            } else if x == MARCA_MALA {
                return None;
            } else if !marcas.iter().any(|m| m.0 == x) {
                if marcas.len() == MAX_PRESTADOS {
                    return None;
                }
                marcas.push((x, 0));
            }
        }
        let libres = usado.iter().filter(|u| !**u).count();
        if marcas.is_empty() || marcas.len() > libres {
            return None;
        }
        let mut inv = Box::new([0u16; 256]);
        for (i, s) in inv.iter_mut().enumerate() {
            *s = i as u16;
        }
        // Códigos libres tomados de los dos extremos, alternando.
        let mut prestado = [false; 256];
        let (mut bajo, mut alto) = (0usize, 255usize);
        for (k, m) in marcas.iter_mut().enumerate() {
            let c = if k % 2 == 0 {
                while usado[alto] {
                    alto -= 1;
                }
                alto
            } else {
                while usado[bajo] {
                    bajo += 1;
                }
                bajo
            };
            usado[c] = true;
            prestado[c] = true;
            inv[c] = m.0;
            m.1 = c as u8;
        }
        Some(Compacto { inv, prestado, marcas })
    }

    #[inline]
    fn codigo(&self, x: u16) -> u8 {
        if x < 256 {
            return x as u8;
        }
        self.marcas.iter().find(|m| m.0 == x).map_or(0, |m| m.1)
    }
}

enum Compacta {
    Parada(Parada),
    /// Algo no encaja con la paleta. El estado y la salida quedan en un punto anterior válido.
    Choque,
}

/// Entradas de literal cambiadas en las tablas del bloque en curso.
#[derive(Default)]
struct Parche {
    eran_fijas: bool,
    deshacer: Vec<(u32, u32)>,
    /// Tabla combinada de Huffman fijo sin los literales prestados.
    combinada: Option<Box<[u32; 1 << FIJA_BITS]>>,
}

impl Parche {
    /// Marca como inválidos los literales con valor prestado en las tablas del bloque.
    fn poner(&mut self, st: &mut Estado, co: &Compacto) {
        self.quitar(st);
        if st.fijas {
            let f = fijas();
            st.t.lit.copy_from_slice(&f.lit);
            st.t.dist.copy_from_slice(&f.dist);
            st.fijas = false;
            self.eran_fijas = true;
            if self.combinada.is_none() {
                let mut c = Box::new(*fija_combinada());
                for e in c.iter_mut() {
                    // Un literal: longitud 1 y su valor en los 8 bits altos.
                    if (*e >> 15) & 0x1ff == 1 && co.prestado[(*e >> 24) as usize] {
                        *e = 0;
                    }
                }
                self.combinada = Some(c);
            }
        }
        for (i, e) in st.t.lit.iter_mut().enumerate() {
            if *e & LIT != 0
                && (co.prestado[((*e >> 8) & 0xff) as usize] || (*e & LIT2 != 0 && co.prestado[((*e >> 16) & 0xff) as usize]))
            {
                if !self.eran_fijas {
                    self.deshacer.push((i as u32, *e));
                }
                *e = MALO;
            }
        }
    }

    /// Deja el estado como si no se hubiera tocado.
    fn quitar(&mut self, st: &mut Estado) {
        if self.eran_fijas {
            st.fijas = true;
            self.eran_fijas = false;
        }
        for (i, e) in self.deshacer.drain(..) {
            st.t.lit[i as usize] = e;
        }
    }
}

/// Como [`inflar`], con `out` en códigos de la paleta `co`. Ante un literal prestado, un dato
/// inválido o un final inesperado dentro de un bloque devuelve `Choque`, con el estado y la
/// salida en una frontera de símbolo anterior: quien llama sigue desde ahí por el camino general.
fn inflar_compacto(st: &mut Estado, inp: &[u8], out: &mut Vec<u8>, limite: u64, por_simbolo: bool, co: &Compacto) -> Result<Compacta, Error> {
    let mut parche = Parche::default();
    if st.bloque == Bloque::Huffman {
        parche.poner(st, co);
    }
    let r = compacto_bucle(st, inp, out, limite, por_simbolo, co, &mut parche);
    parche.quitar(st);
    r
}

fn compacto_bucle(st: &mut Estado, inp: &[u8], out: &mut Vec<u8>, limite: u64, por_simbolo: bool, co: &Compacto, parche: &mut Parche) -> Result<Compacta, Error> {
    let lim_simbolo = if por_simbolo { limite } else { u64::MAX };
    loop {
        match st.bloque {
            Bloque::Cabecera => {
                if st.final_ {
                    st.bloque = Bloque::Fin;
                    continue;
                }
                if st.bits() >= limite {
                    return Ok(Compacta::Parada(Parada::Limite));
                }
                st.leer_cabecera(inp)?;
                if st.bloque == Bloque::Huffman {
                    parche.poner(st, co);
                }
            }
            Bloque::LenAlmacenado => st.leer_len_almacenado(inp)?,
            Bloque::Almacenado(n) => {
                let libre = out.capacity() - out.len();
                if libre < MARGEN {
                    return Ok(Compacta::Parada(Parada::SinEspacio));
                }
                let b = st.bits();
                if b >= lim_simbolo {
                    return Ok(Compacta::Parada(Parada::Limite));
                }
                let hasta_lim = ((lim_simbolo - b).div_ceil(8)).min(usize::MAX as u64) as usize;
                let disp = inp.len().saturating_sub(st.l.pos);
                let c = (n as usize).min(libre).min(disp).min(hasta_lim);
                let bytes = &inp[st.l.pos..st.l.pos + c];
                if bytes.iter().any(|&x| co.prestado[x as usize]) {
                    return Ok(Compacta::Choque);
                }
                out.extend_from_slice(bytes);
                st.l.pos += c;
                let resto = n - c as u32;
                st.bloque = if resto == 0 { Bloque::Cabecera } else { Bloque::Almacenado(resto) };
                if resto != 0 && c == disp {
                    return Err(Error::Truncado);
                }
            }
            Bloque::Huffman => {
                if out.capacity() - out.len() < MARGEN {
                    return Ok(Compacta::Parada(Parada::SinEspacio));
                }
                // Punto al que volver: el decodificador rápido no deja el estado en una
                // frontera de símbolo cuando encuentra una entrada inválida.
                let (l0, n0) = (st.l, out.len());
                let sub = lim_simbolo.min(st.bits().saturating_add(PASO_COMPACTO));
                let r = match (&parche.combinada, parche.eran_fijas) {
                    (Some(ct), true) => huffman_u8_fijo(st, inp, out, 0, sub, ct),
                    _ => huffman_u8(st, inp, out, 0, sub),
                };
                match r {
                    Ok(FinHuffman::FinBloque) => {
                        parche.quitar(st);
                        st.bloque = Bloque::Cabecera;
                        if st.final_desconocido {
                            st.final_desconocido = false;
                            st.final_ = false;
                            return Ok(Compacta::Parada(Parada::EobDesconocido));
                        }
                    }
                    Ok(FinHuffman::SinEspacio) => return Ok(Compacta::Parada(Parada::SinEspacio)),
                    Ok(FinHuffman::Limite) => {
                        if st.bits() >= lim_simbolo {
                            return Ok(Compacta::Parada(Parada::Limite));
                        }
                    }
                    Err(_) => {
                        st.l = l0;
                        out.truncate(n0);
                        return Ok(Compacta::Choque);
                    }
                }
            }
            Bloque::Fin => return Ok(Compacta::Parada(Parada::FinStream)),
        }
    }
}

fn precalcular_ventana(mut p: Pieza) -> Pieza {
    let n = p.cuerpo.len();
    if n >= VENTANA && p.paleta.is_none() {
        p.ventana = Some(Arc::from(&p.cuerpo[n - VENTANA..]));
    }
    p
}

/// Copia las banderas de finalidad del estado final (si lo hay).
fn terminar(mut p: Pieza) -> Pieza {
    if let Fin::Corte(st) = &p.fin {
        p.fin_final = st.final_;
        p.fin_desconocido = st.final_desconocido;
    }
    p
}

// ---------------------------------------------------------------------------------------------
// Coordinación.

struct Seg {
    gen: u32,
    lanzado: bool,
    piezas: Vec<Option<Pieza>>,
}

struct TareaEmit {
    id: u64,
    pieza: Pieza,
    corte: usize,
    fin: usize,
    offset: u64,
    ventana_pred: Arc<[u8]>,
    calcular_ventana: bool,
}

enum VentanaCadena {
    Lista(Arc<[u8]>),
    Pendiente(u64),
}

enum Tarea {
    Dec(TareaDec),
    Emit(TareaEmit),
}

struct Coord {
    segs: Vec<Seg>,
    cola_dec: VecDeque<TareaDec>,
    cola_emit: VecDeque<TareaEmit>,
    esperando: HashMap<u64, TareaEmit>,
    sig_seg: usize,
    fj: usize,
    fk: usize,
    /// Estado donde paró la última pieza verificada (si es un corte).
    pred: Option<Box<Estado>>,
    offset: u64,
    final_bloque: bool,
    ventana: VentanaCadena,
    sig_id: u64,
    emisiones: usize,
    terminado: bool,
    error: Option<Error>,
    bytes: usize,
    presupuesto: usize,
    adelanto: usize,
}

impl Coord {
    fn tomar(&mut self) -> Option<Tarea> {
        if let Some(t) = self.cola_emit.pop_front() {
            return Some(Tarea::Emit(t));
        }
        if self.terminado {
            return None;
        }
        // Continuaciones y rehechos, el de menor trozo primero.
        let mut mejor: Option<usize> = None;
        let mut i = 0;
        while i < self.cola_dec.len() {
            let t = &self.cola_dec[i];
            if t.gen != self.segs[t.j].gen || t.j < self.fj {
                self.cola_dec.remove(i);
                continue;
            }
            if mejor.is_none_or(|m| t.j < self.cola_dec[m].j) {
                mejor = Some(i);
            }
            i += 1;
        }
        if let Some(m) = mejor {
            let j = self.cola_dec[m].j;
            if j <= self.fj || self.bytes < self.presupuesto {
                return Some(Tarea::Dec(self.cola_dec.remove(m).unwrap()));
            }
        }
        // Trozo nuevo.
        while self.sig_seg < self.segs.len() && self.segs[self.sig_seg].lanzado {
            self.sig_seg += 1;
        }
        let j = self.sig_seg;
        if j < self.segs.len() && (j <= self.fj || (j < self.fj + self.adelanto && self.bytes < self.presupuesto)) {
            self.segs[j].lanzado = true;
            self.sig_seg += 1;
            let inicio = if j == 0 { Inicio::Origen } else { Inicio::Analisis };
            return Some(Tarea::Dec(TareaDec { j, k: 0, gen: self.segs[j].gen, inicio }));
        }
        None
    }

    fn integrar(&mut self, ctx: &Ctx, t: &TareaDec, p: Pieza, sig: Option<TareaDec>) {
        let seg = &mut self.segs[t.j];
        if t.gen != seg.gen || self.terminado {
            ctx.reciclar(p);
            return;
        }
        if let Some(mut s) = sig {
            s.k = t.k + 1;
            self.cola_dec.push_back(s);
        }
        if seg.piezas.len() <= t.k {
            seg.piezas.resize_with(t.k + 1, || None);
        }
        self.bytes += p.bytes();
        seg.piezas[t.k] = Some(p);
    }

    /// Reinicia el trozo `j` con una pieza desde un estado verdadero.
    fn rehacer(&mut self, ctx: &Ctx, j: usize, st: Box<Estado>) {
        let seg = &mut self.segs[j];
        seg.gen += 1;
        seg.lanzado = true;
        for p in seg.piezas.drain(..).flatten() {
            self.bytes -= p.bytes();
            ctx.reciclar(p);
        }
        let gen = seg.gen;
        self.cola_dec.push_front(TareaDec { j, k: 0, gen, inicio: Inicio::Seguro(st) });
    }

    /// Cose en orden todo lo que se pueda.
    fn avanzar(&mut self, ctx: &Ctx) {
        while !self.terminado {
            let (j, k) = (self.fj, self.fk);
            if j >= self.segs.len() {
                self.error.get_or_insert(Error::Truncado);
                self.terminado = true;
                break;
            }
            let Some(mut p) = self.segs[j].piezas.get_mut(k).and_then(|x| x.take()) else { break };
            if p.verificable {
                let ok = match &self.pred {
                    Some(st) => encaja(ctx, j, st),
                    None => false,
                };
                if !ok {
                    self.bytes -= p.bytes();
                    ctx.reciclar(p);
                    let st = self.pred.take().expect("pieza verificable sin predecesor");
                    self.rehacer(ctx, j, st);
                    break;
                }
            }
            self.pred = None;
            // Finalidad del bloque en curso.
            let mut fin_len = p.len();
            let mut acaba = false;
            if let Some(e) = p.eob {
                if self.final_bloque {
                    fin_len = e;
                    acaba = true;
                }
            }
            if !acaba && (p.eob.is_some() || !p.fin_desconocido) {
                self.final_bloque = p.fin_final;
            }
            let fin = std::mem::replace(&mut p.fin, Fin::Stream);
            if std::env::var_os("PDFINITIVO_TRAZA").is_some() {
                let tipo = match &fin { Fin::Corte(s) => format!("Corte@{} {:?}", s.bits(), s.bloque), Fin::Tope => "Tope".into(), Fin::Stream => "Stream".into(), Fin::Error(e) => format!("{e:?}"), Fin::SinArranque => "?".into() };
                eprintln!("pieza ({j},{k}) verif={} n16={} ini={} len={} fin_len={fin_len} eob={:?} final_bloque={} -> {tipo} off={}", p.verificable, p.pref16.len(), p.ini, p.len(), p.eob, self.final_bloque, self.offset);
            }
            self.programar_emision(p, 0, fin_len);
            if acaba {
                self.terminado = true;
                break;
            }
            match fin {
                Fin::Corte(st) => {
                    self.pred = Some(st);
                    self.fj = j + 1;
                    self.fk = 0;
                }
                Fin::Tope => self.fk = k + 1,
                Fin::Stream => self.terminado = true,
                Fin::Error(e) => {
                    self.error = Some(e);
                    self.terminado = true;
                }
                Fin::SinArranque => unreachable!("pieza sin arranque verificada"),
            }
        }
    }

    fn programar_emision(&mut self, pieza: Pieza, corte: usize, fin: usize) {
        let id = self.sig_id;
        self.sig_id += 1;
        let longitud = fin.saturating_sub(corte);
        let offset = self.offset;
        self.offset += longitud as u64;
        // Ventana tras esta pieza: conocida ya si la pieza acaba con ≥ 32 KiB de bytes propios.
        let conocida = match &pieza.ventana {
            Some(v) if fin == pieza.len() && longitud >= VENTANA => Some(v.clone()),
            _ => None,
        };
        let mut t = TareaEmit {
            id,
            calcular_ventana: conocida.is_none(),
            pieza,
            corte,
            fin,
            offset,
            ventana_pred: Arc::from(&[][..]),
        };
        let nueva = match conocida {
            Some(w) => VentanaCadena::Lista(w),
            None => VentanaCadena::Pendiente(id),
        };
        self.emisiones += 1;
        match std::mem::replace(&mut self.ventana, nueva) {
            VentanaCadena::Lista(w) => {
                t.ventana_pred = w;
                self.cola_emit.push_back(t);
            }
            VentanaCadena::Pendiente(pid) => {
                self.esperando.insert(pid, t);
            }
        }
    }

    fn emitida(&mut self, ctx: &Ctx, id: u64, pieza: Pieza, ventana: Option<Arc<[u8]>>, r: Result<(), Error>) {
        self.emisiones -= 1;
        self.bytes -= pieza.bytes();
        ctx.reciclar(pieza);
        if let Err(e) = r {
            if self.error.is_none() {
                self.error = Some(e);
            }
            self.terminado = true;
        }
        if let Some(w) = ventana {
            self.publicar_ventana(id, w);
        }
    }

    fn publicar_ventana(&mut self, id: u64, w: Arc<[u8]>) {
        if let Some(mut t) = self.esperando.remove(&id) {
            t.ventana_pred = w.clone();
            self.cola_emit.push_back(t);
        }
        if matches!(self.ventana, VentanaCadena::Pendiente(p) if p == id) {
            self.ventana = VentanaCadena::Lista(w);
        }
    }
}

// Si la salida acaba en marcadores, cada uno ya apunta directamente a
// la ventana anterior. Basta resolver los últimos 32 KiB para desbloquear
// al sucesor antes de emitir los megabytes restantes. Para piezas cortas,
// mixtas o con referencias inválidas se conserva el camino habitual.
fn ventana_anticipada(t: &TareaEmit) -> Option<Arc<[u8]>> {
    let p = &t.pieza;
    if !t.calcular_ventana || t.fin - t.corte < VENTANA || (t.fin > p.pref16.len() && p.paleta.is_none()) {
        return None;
    }
    let w = &t.ventana_pred;
    let falta = VENTANA - w.len();
    let mut cola = Vec::with_capacity(VENTANA);
    for i in t.fin - VENTANA..t.fin {
        let v = p.simbolo(i);
        cola.push(if v < 256 {
            v as u8
        } else {
            *w.get(((v - 256) as usize).checked_sub(falta)?)?
        });
    }
    Some(Arc::from(cola))
}

/// Alfabeto completo para una ventana conocida. Las primeras 256 entradas
/// son la identidad y las demás remiten al byte heredado. Si la entrada
/// contiene una marca inválida, repetir por la ruta que conserva el prefijo.
fn traducir(prefijo: &[u16], w: &[u8], scratch: &mut Vec<u8>) -> bool {
    if w.len() != VENTANA || prefijo.len() < 4 * VENTANA {
        return false;
    }
    let mut tabla = [0u8; 1 << 16];
    for (i, b) in tabla[..256].iter_mut().enumerate() {
        *b = i as u8;
    }
    tabla[256..256 + VENTANA].copy_from_slice(w);
    scratch.resize(prefijo.len(), 0);
    let mut mayor = 0u16;
    for (&v, b) in prefijo.iter().zip(scratch.iter_mut()) {
        mayor = mayor.max(v);
        *b = tabla[v as usize];
    }
    if mayor as usize >= 256 + VENTANA {
        scratch.clear();
        return false;
    }
    true
}

#[test]
fn tabla_con_literales_referencias_y_marca_invalida() {
    let w: Vec<u8> = (0..VENTANA).map(|i| (i % 251) as u8).collect();
    let mut pref = vec![0u16; 4 * VENTANA];
    let mut scratch = Vec::new();
    for (i, v) in pref.iter_mut().enumerate() {
        *v = (i % (256 + VENTANA)) as u16;
    }
    assert!(!traducir(&pref, &w[1..], &mut scratch));
    assert!(!traducir(&pref[..8], &w, &mut scratch));
    assert!(traducir(&pref, &w, &mut scratch));
    assert_eq!(scratch.len(), pref.len());
    for (&v, &b) in pref.iter().zip(&scratch) {
        assert_eq!(b, if v < 256 { v as u8 } else { w[v as usize - 256] });
    }
    pref[100] = MARCA_MALA;
    assert!(!traducir(&pref, &w, &mut scratch));
    assert!(scratch.is_empty());
}

/// Resuelve y entrega una pieza. Devuelve la ventana tras ella si se pidió.
fn emitir(t: &TareaEmit, scratch: &mut Vec<u8>, sumidero: &(dyn Fn(u64, &[u8]) + Sync)) -> (Option<Arc<[u8]>>, Result<(), Error>) {
    let p = &t.pieza;
    let n16 = p.pref16.len();
    let (a, b) = (t.corte, t.fin);
    let w = &t.ventana_pred;
    let falta = VENTANA - w.len();
    scratch.clear();
    let mut r = Ok(());
    if a < n16 && !traducir(&p.pref16[a..b.min(n16)], w, scratch) {
        for &v in &p.pref16[a..b.min(n16)] {
            let x = if v < 256 {
                v as u8
            } else {
                let i = (v - 256) as usize;
                if v == MARCA_MALA || i < falta {
                    r = Err(Error::Datos("distancia más allá del principio"));
                    break;
                }
                w[i - falta]
            };
            scratch.push(x);
        }
    }
    let mut off = t.offset;
    if !scratch.is_empty() {
        sumidero(off, scratch);
        off += scratch.len() as u64;
    }
    if r.is_ok() && b > n16 {
        let desde = p.ini + a.max(n16) - n16;
        let hasta = p.ini + b - n16;
        let cuerpo = &p.cuerpo[desde..hasta];
        match &p.paleta {
            None => {
                if !cuerpo.is_empty() {
                    sumidero(off, cuerpo);
                }
            }
            // Códigos: cada uno es un byte o un marcador, que ya se puede resolver.
            Some(paleta) => {
                let mut tabla = [0u8; 256];
                let mut mala = [false; 256];
                let mut alguna_mala = false;
                for (c, &s) in paleta.iter().enumerate() {
                    if s < 256 {
                        tabla[c] = s as u8;
                    } else {
                        match ((s - 256) as usize).checked_sub(falta).and_then(|i| w.get(i)) {
                            Some(&x) if s != MARCA_MALA => tabla[c] = x,
                            _ => {
                                mala[c] = true;
                                alguna_mala = true;
                            }
                        }
                    }
                }
                for trozo in cuerpo.chunks(1 << 20) {
                    let mut bueno = trozo;
                    if alguna_mala {
                        if let Some(k) = trozo.iter().position(|&c| mala[c as usize]) {
                            bueno = &trozo[..k];
                            r = Err(Error::Datos("distancia más allá del principio"));
                        }
                    }
                    scratch.clear();
                    scratch.extend(bueno.iter().map(|&c| tabla[c as usize]));
                    if !scratch.is_empty() {
                        sumidero(off, scratch);
                        off += scratch.len() as u64;
                    }
                    if r.is_err() {
                        break;
                    }
                }
            }
        }
    }
    if r.is_err() {
        return (Some(w.clone()), r);
    }
    let ventana = if t.calcular_ventana {
        // Los últimos 32 KiB de la ventana anterior seguida de lo emitido.
        let n = VENTANA.min(w.len() + (b - a));
        let de_pieza = n.min(b - a);
        let mut v: Vec<u8> = Vec::with_capacity(n);
        v.extend_from_slice(&w[w.len() - (n - de_pieza)..]);
        for i in b - de_pieza..b {
            let s = p.simbolo(i);
            v.push(if s < 256 { s as u8 } else { w[(s - 256) as usize - falta] });
        }
        Some(Arc::from(v))
    } else {
        None
    };
    (ventana, r)
}

fn paralelo(datos: &[u8], hilos: usize, trozo: usize, tope: usize, sumidero: &(dyn Fn(u64, &[u8]) + Sync), soltar: Soltar) -> Result<u64, Error> {
    let nseg = datos.len().div_ceil(trozo).max(1);
    let ctx = Ctx {
        datos,
        nseg,
        trozo,
        tope,
        analisis: (0..nseg).map(|_| OnceLock::new()).collect(),
        pool8: Mutex::new(Vec::new()),
        pool16: Mutex::new(Vec::new()),
    };
    let coord = Mutex::new(Coord {
        segs: (0..nseg).map(|_| Seg { gen: 0, lanzado: false, piezas: Vec::new() }).collect(),
        cola_dec: VecDeque::new(),
        cola_emit: VecDeque::new(),
        esperando: HashMap::new(),
        sig_seg: 0,
        fj: 0,
        fk: 0,
        pred: None,
        offset: 0,
        final_bloque: false,
        ventana: VentanaCadena::Lista(Arc::from(&[][..])),
        sig_id: 0,
        emisiones: 0,
        terminado: false,
        error: None,
        bytes: 0,
        presupuesto: hilos * (64 << 20),
        adelanto: 2 * hilos + 2,
    });
    let cv = Condvar::new();

    let trabajar = || {
        let mut scratch = Vec::new();
        let mut g = coord.lock().unwrap();
        loop {
            if g.terminado && g.emisiones == 0 {
                cv.notify_all();
                return;
            }
            match g.tomar() {
                Some(Tarea::Dec(t)) => {
                    drop(g);
                    let info = TareaDec { j: t.j, k: t.k, gen: t.gen, inicio: Inicio::Analisis };
                    let (p, sig) = decodificar(&ctx, t);
                    if let (Some(f), None) = (soltar, &sig) {
                        let ini = (info.j * trozo).min(datos.len());
                        f(&datos[ini..(ini + trozo).min(datos.len())]);
                    }
                    g = coord.lock().unwrap();
                    g.integrar(&ctx, &info, p, sig);
                    g.avanzar(&ctx);
                    cv.notify_all();
                }
                Some(Tarea::Emit(mut t)) => {
                    drop(g);
                    if let Some(w) = ventana_anticipada(&t) {
                        coord.lock().unwrap().publicar_ventana(t.id, w);
                        t.calcular_ventana = false;
                        cv.notify_one();
                    }
                    let (v, r) = emitir(&t, &mut scratch, sumidero);
                    g = coord.lock().unwrap();
                    g.emitida(&ctx, t.id, t.pieza, v, r);
                    cv.notify_all();
                }
                None => g = cv.wait(g).unwrap(),
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 1..hilos {
            s.spawn(trabajar);
        }
        trabajar();
    });
    let c = coord.into_inner().unwrap();
    match c.error {
        Some(e) => Err(e),
        None => Ok(c.offset),
    }
}

#[test]
fn la_ventana_anticipada_coincide_con_la_emision_completa() {
    let fin = VENTANA + 97;
    let pref16 = (0..fin).map(|i| match i % 3 {
        0 => (i % 251) as u16,
        _ => (256 + VENTANA - 13 + i % 13) as u16,
    }).collect();
    let mut t = TareaEmit {
        id: 0, offset: 0, corte: 0, fin, calcular_ventana: true,
        ventana_pred: Arc::from((0..13u8).collect::<Vec<_>>()),
        pieza: Pieza {
            verificable: false, pref16, cuerpo: Vec::new(), ini: 0, eob: None,
            fin_final: true, fin_desconocido: false, fin: Fin::Stream, ventana: None, paleta: None,
        },
    };
    let (esperada, r) = emitir(&t, &mut Vec::new(), &|_, _| {});
    r.unwrap();
    assert_eq!(ventana_anticipada(&t).unwrap(), esperada.unwrap());
    t.pieza.pref16[fin - 1] = MARCA_MALA;
    assert!(ventana_anticipada(&t).is_none());
    t.pieza.pref16[fin - 1] = 256;
    assert!(ventana_anticipada(&t).is_none());
    t.fin = VENTANA - 1;
    assert!(ventana_anticipada(&t).is_none());
}

#[test]
fn la_entrega_de_una_pieza_compacta_resuelve_los_codigos() {
    // Prefijo de 16 bits con unos pocos marcadores vivos en su última ventana.
    let w: Vec<u8> = (0..VENTANA).map(|i| (i * 31 % 251) as u8).collect();
    let mut pref16: Vec<u16> = (0..VENTANA + 500).map(|i| 40 + (i % 60) as u16).collect();
    for k in 0..300 {
        pref16[500 + k * 97] = 256 + ((k % 20) * 1500) as u16;
    }
    let co = Compacto::nuevo(&pref16[500..]).expect("caben");
    assert_eq!(co.marcas.len(), 20);
    for &(m, c) in &co.marcas {
        assert!(co.prestado[c as usize] && co.inv[c as usize] == m && !(40..100).contains(&c));
    }
    // Cuerpo: la ventana en códigos y después más códigos, también de los prestados.
    let mut cuerpo: Vec<u8> = pref16[500..].iter().map(|&x| co.codigo(x)).collect();
    let extra = 3 * VENTANA + 777;
    for i in 0..extra {
        cuerpo.push(if i % 53 == 0 { co.marcas[i % 20].1 } else { 40 + (i % 60) as u8 });
    }
    let simbolos: Vec<u16> = pref16.iter().copied().chain(cuerpo[VENTANA..].iter().map(|&c| co.inv[c as usize])).collect();
    let resolver = |w: &[u8]| -> Vec<u8> {
        let falta = VENTANA - w.len();
        simbolos.iter().map_while(|&s| if s < 256 { Some(s as u8) } else { ((s - 256) as usize).checked_sub(falta).map(|i| w[i]) }).collect()
    };
    let n = simbolos.len();
    let mut t = TareaEmit {
        id: 0,
        corte: 0,
        fin: n,
        offset: 1000,
        ventana_pred: Arc::from(&w[..]),
        calcular_ventana: true,
        pieza: Pieza {
            verificable: false, pref16, cuerpo, ini: VENTANA, eob: None,
            fin_final: true, fin_desconocido: false, fin: Fin::Stream, ventana: None, paleta: Some(co.inv.clone()),
        },
    };
    let recoger = |t: &TareaEmit| {
        let partes: Mutex<Vec<(u64, Vec<u8>)>> = Mutex::new(Vec::new());
        let (v, r) = emitir(t, &mut Vec::new(), &|o, b| partes.lock().unwrap().push((o, b.to_vec())));
        let mut sal = Vec::new();
        for (o, b) in partes.into_inner().unwrap() {
            assert_eq!(o as usize, 1000 + sal.len());
            sal.extend_from_slice(&b);
        }
        (v, r, sal)
    };
    let bien = resolver(&w);
    assert_eq!(bien.len(), n);
    let (v, r, sal) = recoger(&t);
    r.unwrap();
    assert!(sal == bien);
    assert_eq!(&v.clone().unwrap()[..], &bien[n - VENTANA..]);
    assert_eq!(ventana_anticipada(&t).unwrap(), v.unwrap());
    // Emisión parcial: la ventana es la de lo emitido.
    t.fin = n - 1234;
    let (v, r, sal) = recoger(&t);
    r.unwrap();
    assert!(sal == bien[..n - 1234]);
    assert_eq!(&v.clone().unwrap()[..], &bien[n - 1234 - VENTANA..n - 1234]);
    assert_eq!(ventana_anticipada(&t).unwrap(), v.unwrap());
    // Ventana anterior corta (principio del flujo): los marcadores que caen antes de ella son
    // un error, y se entrega solo lo anterior al primero.
    t.fin = n;
    t.ventana_pred = Arc::from(&w[VENTANA - 2000..]);
    let corto = resolver(&w[VENTANA - 2000..]);
    assert!(corto.len() < n);
    let (_, r, sal) = recoger(&t);
    assert!(r.is_err());
    assert!(sal == corto);
    assert!(ventana_anticipada(&t).is_none());
}
