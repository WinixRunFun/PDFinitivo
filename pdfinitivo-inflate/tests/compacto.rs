//! La fase compacta del inflado paralelo: un trozo que aún tiene referencias a la ventana
//! desconocida pasa a escribir bytes, con esas referencias en valores de byte prestados.
//!
//! Los flujos se fabrican aquí, símbolo a símbolo, para decidir qué copia qué: así se provocan
//! referencias que no se extinguen, literales que chocan con los valores prestados, bloques sin
//! comprimir en mitad de la fase y cortes del flujo. La respuesta esperada no sale de ningún
//! descompresor: se construye a la vez que el flujo.

mod comun;
use comun::*;
use pdfinitivo_inflate::*;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Escribe un flujo zlib con bloques de Huffman fijo y bloques sin comprimir, y lleva la cuenta
/// de lo que debe salir al descomprimirlo.
struct Escritor {
    z: Vec<u8>,
    acc: u64,
    n: u32,
    esperado: Vec<u8>,
    en_fijo: bool,
}

impl Escritor {
    fn nuevo() -> Escritor {
        Escritor { z: vec![0x78, 0x01], acc: 0, n: 0, esperado: Vec::new(), en_fijo: false }
    }
    /// Bits de menor a mayor peso (cabeceras y bits extra).
    fn bits(&mut self, v: u32, n: u32) {
        self.acc |= (v as u64) << self.n;
        self.n += n;
        while self.n >= 8 {
            self.z.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }
    /// Código de Huffman: del bit de más peso al de menos.
    fn codigo(&mut self, c: u32, n: u32) {
        self.bits(c.reverse_bits() >> (32 - n), n);
    }
    fn simbolo(&mut self, s: u32) {
        match s {
            0..=143 => self.codigo(0x30 + s, 8),
            144..=255 => self.codigo(0x190 + s - 144, 9),
            256..=279 => self.codigo(s - 256, 7),
            _ => self.codigo(0xc0 + s - 280, 8),
        }
    }
    fn abrir_fijo(&mut self) {
        if !self.en_fijo {
            self.bits(0b010, 3);
            self.en_fijo = true;
        }
    }
    fn cerrar_fijo(&mut self) {
        if self.en_fijo {
            self.simbolo(256);
            self.en_fijo = false;
        }
    }
    fn literal(&mut self, b: u8) {
        self.abrir_fijo();
        self.simbolo(b as u32);
        self.esperado.push(b);
    }
    fn copia(&mut self, len: usize, dist: usize) {
        assert!((3..=258).contains(&len) && dist >= 1 && dist <= 32768 && dist <= self.esperado.len());
        self.abrir_fijo();
        let i = (0..29).rev().find(|&i| LEN_BASE[i] as usize <= len && (i != 28 || len == 258)).unwrap();
        let i = if len == 258 { 28 } else { i.min(27) };
        self.simbolo(257 + i as u32);
        self.bits((len - LEN_BASE[i] as usize) as u32, LEN_EXTRA[i] as u32);
        let j = (0..30).rev().find(|&j| DIST_BASE[j] as usize <= dist).unwrap();
        self.codigo(j as u32, 5);
        self.bits((dist - DIST_BASE[j] as usize) as u32, DIST_EXTRA[j] as u32);
        let ini = self.esperado.len() - dist;
        for k in 0..len {
            let b = self.esperado[ini + k];
            self.esperado.push(b);
        }
    }
    fn almacenado(&mut self, b: &[u8]) {
        assert!(b.len() <= 65535);
        self.cerrar_fijo();
        self.bits(0b000, 3);
        if self.n > 0 {
            self.bits(0, 8 - self.n);
        }
        self.z.extend((b.len() as u16).to_le_bytes());
        self.z.extend((!(b.len() as u16)).to_le_bytes());
        self.z.extend_from_slice(b);
        self.esperado.extend_from_slice(b);
    }
    /// Cierra el flujo con un bloque final vacío y la suma de comprobación.
    fn terminar(mut self) -> (Vec<u8>, Vec<u8>) {
        self.cerrar_fijo();
        self.bits(0b011, 3);
        self.simbolo(256);
        if self.n > 0 {
            self.bits(0, 8 - self.n);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &self.esperado {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        self.z.extend(((b << 16) | a).to_be_bytes());
        (self.z, self.esperado)
    }
}

#[derive(Clone, Copy)]
struct Receta {
    /// Valores de byte de los literales habituales: `base..base + alfabeto`.
    base: u8,
    alfabeto: u64,
    /// Uno de cada tantos símbolos es una copia lejana, que mantiene vivo lo antiguo.
    lejos: u64,
    /// Uno de cada tantos símbolos es un literal de cualquier valor (0 = nunca).
    raro: u64,
    /// Uno de cada tantos símbolos cierra el bloque (0 = un único bloque).
    bloque: u64,
    /// Uno de cada tantos símbolos es un bloque sin comprimir (0 = nunca).
    almacenado: u64,
    /// Valores de los bloques sin comprimir: `false`, los del alfabeto; `true`, cualquiera.
    almacenado_libre: bool,
}

/// Flujo de unos `tam` bytes de salida. Empieza con una firma de pocos valores poco usados y
/// la va copiando desde lejos: en un trozo que arranque a ciegas, esos bytes siguen siendo
/// referencias a la ventana desconocida mucho después de sus primeros 32 KiB.
fn fabricar(semilla: u64, tam: usize, r: Receta) -> (Vec<u8>, Vec<u8>) {
    let mut g = Rng(semilla | 1);
    let mut e = Escritor::nuevo();
    let firma: Vec<u8> = (0..24).map(|i| 200 + (i % 7) as u8).collect();
    for &b in &firma {
        e.literal(b);
    }
    let mut ultima_firma = 0usize;
    while e.esperado.len() < tam {
        let n = e.esperado.len();
        // La firma se vuelve a copiar antes de quedar fuera del alcance.
        if n - ultima_firma > 20_000 {
            e.copia(firma.len(), n - ultima_firma);
            ultima_firma = n;
            continue;
        }
        if r.almacenado != 0 && g.hasta(r.almacenado) == 0 {
            let largo = 1 + g.hasta(3000) as usize;
            let b: Vec<u8> = (0..largo)
                .map(|_| if r.almacenado_libre { g.sig() as u8 } else { r.base + g.hasta(r.alfabeto) as u8 })
                .collect();
            e.almacenado(&b);
            continue;
        }
        if r.bloque != 0 && g.hasta(r.bloque) == 0 {
            e.cerrar_fijo();
            continue;
        }
        if r.raro != 0 && g.hasta(r.raro) == 0 {
            e.literal(g.sig() as u8);
            continue;
        }
        if n > 300 && g.hasta(r.lejos) == 0 {
            let dist = 1 + g.hasta(n.min(32768) as u64) as usize;
            e.copia(3 + g.hasta(40) as usize, dist);
            continue;
        }
        if n > 10 && g.hasta(4) == 0 {
            e.copia(3 + g.hasta(12) as usize, 1 + g.hasta(n.min(600) as u64) as usize);
            continue;
        }
        e.literal(r.base + g.hasta(r.alfabeto) as u8);
    }
    e.terminar()
}

/// Decodifica en paralelo y comprueba que los trozos cubren la salida sin huecos ni solapes.
fn paralelo_vec(z: &[u8], hilos: usize, trozo: usize, tope: usize) -> (Result<u64, Error>, Vec<u8>) {
    let partes: Mutex<Vec<(u64, Vec<u8>)>> = Mutex::new(Vec::new());
    let r = zlib_paralelo_param(z, hilos, trozo, tope, &|off, b| {
        assert!(!b.is_empty());
        partes.lock().unwrap().push((off, b.to_vec()));
    });
    let mut p = partes.into_inner().unwrap();
    p.sort_by_key(|x| x.0);
    let mut v = Vec::new();
    for (off, b) in p {
        assert_eq!(off as usize, v.len(), "huecos o solapes en la salida");
        v.extend_from_slice(&b);
    }
    (r, v)
}

/// Trozos grandes (la fase compacta necesita 32 KiB de salida propia), con topes de pieza
/// holgados y justos.
const FORMAS: [(usize, usize, usize); 5] =
    [(4, 1 << 18, 1 << 20), (8, 150_000, 1 << 19), (3, 1 << 18, 200_000), (16, 90_000, 1 << 17), (2, 400_000, 1 << 22)];

fn comprobar(nombre: &str, z: &[u8], esperado: &[u8]) {
    let mut sec = Vec::new();
    zlib_a_vec(z, &mut sec).unwrap_or_else(|e| panic!("{nombre}: el secuencial falla: {e:?}"));
    assert!(sec == esperado, "{nombre}: el secuencial no da lo fabricado");
    for &(hilos, trozo, tope) in &FORMAS {
        let (r, v) = paralelo_vec(z, hilos, trozo, tope);
        assert_eq!(r, Ok(esperado.len() as u64), "{nombre} h{hilos} t{trozo} tope{tope}");
        assert!(v == esperado, "{nombre} h{hilos} t{trozo} tope{tope}: contenido distinto");
    }
}

const TRANQUILA: Receta =
    Receta { base: 40, alfabeto: 60, lejos: 9, raro: 0, bloque: 0, almacenado: 0, almacenado_libre: false };

#[test]
fn referencias_que_no_se_extinguen_pasan_a_compacto() {
    let antes = COMPACTAS.load(Ordering::Relaxed);
    for semilla in 1..=4u64 {
        let (z, esperado) = fabricar(semilla * 7919, 3_000_000, TRANQUILA);
        comprobar(&format!("tranquila {semilla}"), &z, &esperado);
    }
    assert!(COMPACTAS.load(Ordering::Relaxed) > antes, "ninguna pieza ha usado la fase compacta");
}

#[test]
fn un_literal_con_valor_prestado_obliga_a_volver() {
    let (c0, x0) = (COMPACTAS.load(Ordering::Relaxed), CHOQUES.load(Ordering::Relaxed));
    for (i, raro) in [3000u64, 20_000, 150_000].into_iter().enumerate() {
        let (z, esperado) = fabricar(31 + i as u64, 3_000_000, Receta { raro, ..TRANQUILA });
        comprobar(&format!("raro {raro}"), &z, &esperado);
    }
    assert!(COMPACTAS.load(Ordering::Relaxed) > c0, "ninguna pieza ha usado la fase compacta");
    assert!(CHOQUES.load(Ordering::Relaxed) > x0, "ningún literal ha chocado con un valor prestado");
}

#[test]
fn bloques_cortos_y_sin_comprimir_dentro_de_la_fase() {
    let (c0, x0) = (COMPACTAS.load(Ordering::Relaxed), CHOQUES.load(Ordering::Relaxed));
    // Muchos bloques fijos: las tablas se preparan y se restauran en cada uno.
    let (z, esperado) = fabricar(5, 3_000_000, Receta { bloque: 400, ..TRANQUILA });
    comprobar("bloques", &z, &esperado);
    // Sin comprimir con valores del alfabeto: no chocan y la fase sigue.
    let (z, esperado) = fabricar(6, 3_000_000, Receta { bloque: 900, almacenado: 2500, ..TRANQUILA });
    comprobar("almacenados", &z, &esperado);
    assert!(COMPACTAS.load(Ordering::Relaxed) > c0, "ninguna pieza ha usado la fase compacta");
    // Sin comprimir con cualquier valor: alguno coincide con un valor prestado.
    let (z, esperado) = fabricar(7, 3_000_000, Receta { almacenado: 30_000, almacenado_libre: true, ..TRANQUILA });
    comprobar("almacenados libres", &z, &esperado);
    assert!(CHOQUES.load(Ordering::Relaxed) > x0, "ningún bloque sin comprimir ha chocado");
}

#[test]
fn todos_los_valores_en_uso_no_dejan_sitio() {
    // Con los 256 valores a la vista no hay ninguno que prestar: no se entra en compacto por
    // este flujo, y el resultado es el mismo.
    let (z, esperado) = fabricar(11, 2_000_000, Receta { base: 0, alfabeto: 256, ..TRANQUILA });
    comprobar("alfabeto completo", &z, &esperado);
}

#[test]
fn los_mismos_datos_con_bloques_dinamicos() {
    let antes = COMPACTAS.load(Ordering::Relaxed);
    for (i, r) in [TRANQUILA, Receta { raro: 20_000, ..TRANQUILA }].into_iter().enumerate() {
        let (_, datos) = fabricar(100 + i as u64, 4_000_000, r);
        for nivel in [1, 6, 9] {
            comprobar(&format!("dinámico {i} n{nivel}"), &zlib(&datos, nivel), &datos);
        }
        comprobar(&format!("vaciados {i}"), &zlib_vaciados(&datos, 6, 70_000), &datos);
    }
    assert!(COMPACTAS.load(Ordering::Relaxed) > antes, "ninguna pieza ha usado la fase compacta");
}

#[test]
fn flujo_cortado_o_estropeado_en_la_fase() {
    let (z, esperado) = fabricar(77, 3_000_000, TRANQUILA);
    // Cortado: se entrega un prefijo de lo correcto y se avisa.
    for corte in [z.len() / 3, z.len() * 2 / 3, z.len() - 7] {
        for &(hilos, trozo, tope) in &FORMAS {
            let (r, v) = paralelo_vec(&z[..corte], hilos, trozo, tope);
            assert_eq!(r, Err(Error::Truncado), "corte {corte} h{hilos}");
            assert!(v.len() <= esperado.len() && v[..] == esperado[..v.len()], "corte {corte} h{hilos}: no es un prefijo");
        }
    }
    // Estropeado: nunca se entrega nada que el secuencial no entregue, y si el secuencial
    // llega al final sin error, el paralelo también y con los mismos bytes.
    let mut g = Rng(4242);
    for _ in 0..12 {
        let mut malo = z.clone();
        let p = 100_000 + g.hasta(malo.len() as u64 - 200_000) as usize;
        for k in 0..1 + g.hasta(4) as usize {
            malo[p + k] ^= 1 << g.hasta(8);
        }
        let mut sec = Vec::new();
        let rs = zlib_a_vec(&malo, &mut sec);
        for &(hilos, trozo, tope) in &FORMAS[..3] {
            let (r, v) = paralelo_vec(&malo, hilos, trozo, tope);
            assert!(v.len() <= sec.len() && v[..] == sec[..v.len()], "estropeado en {p} h{hilos}: no es un prefijo del secuencial");
            if rs.is_ok() {
                assert!(r.is_ok() && v.len() == sec.len(), "estropeado en {p} h{hilos}: el secuencial acaba y el paralelo no");
            } else {
                assert!(r.is_err(), "estropeado en {p} h{hilos}: el secuencial falla y el paralelo no");
            }
        }
    }
}
