//! Tablas de Huffman empaquetadas para el decodificador.
//!
//! Tabla de literales/longitudes: tabla principal de `LIT_BITS` bits indexada por los
//! bits siguientes del flujo (orden LSB primero, como los lee DEFLATE) y subtablas para
//! los códigos más largos. Si caben, una entrada lleva **dos literales** a la vez.
//!
//! Formato de una entrada de literales/longitudes (`u32`):
//!
//! | tipo        | bits 0-7          | bits 8-15        | bits 16-23 | 24-26   | banderas        |
//! |-------------|-------------------|------------------|------------|---------|-----------------|
//! | literal(es) | bits a consumir   | literal 1        | literal 2  |         | `LIT` (+`LIT2`) |
//! | longitud    | código + extra    | bits del código  | base (16-24, 9 bits)  | | ninguna         |
//! | subtabla    | `LIT_BITS`        | inicio (8-23, 16 bits)        | bits sub | `SUB`        |
//! | fin bloque  | bits del código   |                  |            |         | `FIN`           |
//! | inválida    | 0                 |                  |            |         | `MALO`          |
//!
//! Formato de una entrada de distancias (`u32`): bits 0-7 bits a consumir (código + extra),
//! bits 8-11 bits del código, bit 12 `D_SUB`, bit 13 `D_MALO`, bits 16-31 base de la distancia.
//! En una entrada de subtabla los bits 8-11 son los bits de la subtabla y 16-31 su inicio.

pub const LIT_BITS: u32 = 11;
pub const LIT_MASK: u64 = (1 << LIT_BITS) - 1;
/// Principal + peor caso de subtablas (como mucho 288 prefijos con subtabla de 2^(15-LIT_BITS)).
pub const LIT_TAM: usize = (1 << LIT_BITS) + 288 * (1 << (15 - LIT_BITS));

pub const DIST_BITS: u32 = 8;
pub const DIST_MASK: u64 = (1 << DIST_BITS) - 1;
pub const DIST_TAM: usize = (1 << DIST_BITS) + 32 * (1 << (15 - DIST_BITS));

pub const CL_BITS: u32 = 7;

pub const LIT: u32 = 1 << 31;
pub const LIT2: u32 = 1 << 30;
pub const SUB: u32 = 1 << 29;
pub const FIN: u32 = 1 << 28;
pub const MALO: u32 = 1 << 27;
pub const EXC: u32 = SUB | FIN | MALO;

pub const D_SUB: u32 = 1 << 12;
pub const D_MALO: u32 = 1 << 13;
pub const D_EXC: u32 = D_SUB | D_MALO;

pub const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
pub const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
pub const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
pub const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// Orden en que llegan las longitudes del código de longitudes de código.
pub const ORDEN_CL: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

pub struct Tablas {
    pub lit: [u32; LIT_TAM],
    pub dist: [u32; DIST_TAM],
}

impl Tablas {
    pub fn nuevas() -> Box<Tablas> {
        // Sin pasar por la pila: son ~30 KB.
        unsafe {
            let lay = std::alloc::Layout::new::<Tablas>();
            let p = std::alloc::alloc_zeroed(lay) as *mut Tablas;
            if p.is_null() {
                std::alloc::handle_alloc_error(lay);
            }
            Box::from_raw(p)
        }
    }

    /// Construye ambas tablas a partir de las longitudes de código de un bloque.
    pub fn construir(&mut self, lit_lens: &[u8], dist_lens: &[u8]) -> Result<(), &'static str> {
        construir_lit(&mut self.lit, lit_lens)?;
        construir_dist(&mut self.dist, dist_lens)
    }
}

#[inline]
fn invertir(codigo: u32, len: u32) -> u32 {
    (codigo as u16).reverse_bits() as u32 >> (16 - len)
}

/// Código canónico ordenado. Devuelve (número de códigos, completo).
struct Canonico {
    /// Símbolos ordenados por (longitud, símbolo).
    orden: [u16; 288],
    /// Código canónico (MSB primero) de cada símbolo ordenado.
    codigo: [u16; 288],
    n: usize,
    completo: bool,
    max_len: u32,
}

fn canonico(lens: &[u8]) -> Result<Canonico, &'static str> {
    let mut cuenta = [0u16; 16];
    for &l in lens {
        cuenta[l as usize] += 1;
    }
    cuenta[0] = 0;
    let mut libre: i32 = 1;
    let mut max_len = 0;
    for l in 1..16 {
        libre <<= 1;
        libre -= cuenta[l] as i32;
        if libre < 0 {
            return Err("código de Huffman sobresuscrito");
        }
        if cuenta[l] != 0 {
            max_len = l as u32;
        }
    }
    let mut offs = [0u16; 16];
    for l in 1..15 {
        offs[l + 1] = offs[l] + cuenta[l];
    }
    let mut c = Canonico { orden: [0; 288], codigo: [0; 288], n: 0, completo: libre == 0, max_len };
    for (s, &l) in lens.iter().enumerate() {
        if l != 0 {
            c.orden[offs[l as usize] as usize] = s as u16;
            offs[l as usize] += 1;
        }
    }
    c.n = offs[15] as usize;
    // Códigos canónicos.
    let mut sig = [0u32; 16];
    let mut code = 0u32;
    for l in 1..16 {
        code = (code + cuenta[l - 1] as u32) << 1;
        sig[l] = code;
    }
    for i in 0..c.n {
        let l = lens[c.orden[i] as usize] as usize;
        c.codigo[i] = sig[l] as u16;
        sig[l] += 1;
    }
    Ok(c)
}

/// Rellena una tabla de un nivel + subtablas. `entrada(sym, bits_codigo)` da la entrada de un
/// símbolo que consume `bits_codigo` bits de código (en subtabla, los que quedan tras la
/// principal). `subtabla(inicio, bits)` da la entrada que apunta a una subtabla.
#[inline(always)]
fn rellenar(
    t: &mut [u32],
    lens: &[u8],
    c: &Canonico,
    tb: u32,
    malo: u32,
    entrada: impl Fn(usize, u32) -> u32,
    subtabla: impl Fn(u32, u32) -> u32,
) {
    let tam = 1usize << tb;
    if !c.completo {
        t.fill(malo);
    }
    let mut i = 0;
    // Códigos cortos: se replican en la principal.
    while i < c.n {
        let s = c.orden[i] as usize;
        let l = lens[s] as u32;
        if l > tb {
            break;
        }
        let e = entrada(s, l);
        let mut j = invertir(c.codigo[i] as u32, l) as usize;
        let paso = 1usize << l;
        while j < tam {
            t[j] = e;
            j += paso;
        }
        i += 1;
    }
    // Códigos largos: agrupados por prefijo (contiguos en orden canónico).
    let mut siguiente = tam;
    while i < c.n {
        let l0 = lens[c.orden[i] as usize] as u32;
        let prefijo = (c.codigo[i] as u32) >> (l0 - tb);
        // Fin del grupo y longitud máxima (la del último, están ordenados por longitud).
        let mut k = i;
        let mut lmax = l0;
        while k < c.n {
            let lk = lens[c.orden[k] as usize] as u32;
            if (c.codigo[k] as u32) >> (lk - tb) != prefijo {
                break;
            }
            lmax = lk;
            k += 1;
        }
        let sb = lmax - tb;
        let inicio = siguiente;
        let stam = 1usize << sb;
        siguiente += stam;
        t[invertir(prefijo, tb) as usize] = subtabla(inicio as u32, sb);
        if !c.completo {
            t[inicio..inicio + stam].fill(malo);
        }
        for m in i..k {
            let s = c.orden[m] as usize;
            let l = lens[s] as u32;
            let resto = l - tb;
            let e = entrada(s, resto);
            let bajo = (c.codigo[m] as u32) & ((1 << resto) - 1);
            let mut j = invertir(bajo, resto) as usize;
            let paso = 1usize << resto;
            while j < stam {
                t[inicio + j] = e;
                j += paso;
            }
        }
        i = k;
    }
}

/// ¿Se admite un código incompleto? Como zlib: solo si no hay códigos o si hay uno solo de
/// longitud 1.
fn incompleto_valido(c: &Canonico) -> bool {
    c.completo || c.max_len <= 1
}

#[inline]
fn entrada_lit(s: usize, n: u32) -> u32 {
    if s < 256 {
        LIT | ((s as u32) << 8) | n
    } else if s == 256 {
        FIN | n
    } else if s < 286 {
        let k = s - 257;
        ((LEN_BASE[k] as u32) << 16) | (n << 8) | (n + LEN_EXTRA[k] as u32)
    } else {
        MALO
    }
}

pub fn construir_lit(t: &mut [u32; LIT_TAM], lens: &[u8]) -> Result<(), &'static str> {
    let c = canonico(lens)?;
    if !incompleto_valido(&c) {
        return Err("código de literales incompleto");
    }
    rellenar(t, lens, &c, LIT_BITS, MALO, entrada_lit, |ini, sb| SUB | (sb << 24) | (ini << 8) | LIT_BITS);
    // Pares de literales: el primero de longitud l1 y el segundo de l2 con l1 + l2 <= LIT_BITS.
    let mut lits = [(0u16, 0u8, 0u8); 256];
    let mut nl = 0;
    for i in 0..c.n {
        let s = c.orden[i] as usize;
        if s < 256 {
            let l = lens[s] as u32;
            if l >= LIT_BITS {
                break;
            }
            lits[nl] = (invertir(c.codigo[i] as u32, l) as u16, l as u8, s as u8);
            nl += 1;
        } else if lens[s] as u32 >= LIT_BITS {
            break;
        }
    }
    let lits = &lits[..nl];
    let tam = 1usize << LIT_BITS;
    for &(r1, l1, s1) in lits {
        let l1 = l1 as u32;
        for &(r2, l2, s2) in lits {
            let l2 = l2 as u32;
            if l1 + l2 > LIT_BITS {
                break;
            }
            let e = LIT | LIT2 | ((s2 as u32) << 16) | ((s1 as u32) << 8) | (l1 + l2);
            let mut j = (r1 as usize) | ((r2 as usize) << l1);
            let paso = 1usize << (l1 + l2);
            while j < tam {
                t[j] = e;
                j += paso;
            }
        }
    }
    Ok(())
}

pub fn construir_dist(t: &mut [u32; DIST_TAM], lens: &[u8]) -> Result<(), &'static str> {
    let c = canonico(lens)?;
    if !incompleto_valido(&c) {
        return Err("código de distancias incompleto");
    }
    let entrada = |s: usize, n: u32| -> u32 {
        if s < 30 {
            ((DIST_BASE[s] as u32) << 16) | (n << 8) | (n + DIST_EXTRA[s] as u32)
        } else {
            D_MALO
        }
    };
    rellenar(t, lens, &c, DIST_BITS, D_MALO, entrada, |ini, sb| (ini << 16) | D_SUB | (sb << 8) | DIST_BITS);
    Ok(())
}

/// Tabla del código de longitudes de código: entradas `símbolo << 8 | longitud`, 0 = inválida.
pub fn construir_cl(t: &mut [u16; 1 << CL_BITS], lens: &[u8; 19]) -> Result<(), &'static str> {
    let c = canonico(lens)?;
    if !c.completo {
        return Err("código de longitudes incompleto");
    }
    let mut t32 = [0u32; 1 << CL_BITS];
    rellenar(&mut t32, lens, &c, CL_BITS, 0, |s, n| ((s as u32) << 8) | n, |_, _| 0);
    for (d, s) in t.iter_mut().zip(t32.iter()) {
        *d = *s as u16;
    }
    Ok(())
}

static FIJAS: std::sync::OnceLock<Box<Tablas>> = std::sync::OnceLock::new();

/// Tablas del Huffman fijo (se construyen una vez).
pub fn fijas() -> &'static Tablas {
    FIJAS.get_or_init(|| {
        let mut t = Tablas::nuevas();
        let mut l = [0u8; 288];
        l[..144].fill(8);
        l[144..256].fill(9);
        l[256..280].fill(7);
        l[280..].fill(8);
        let d = [5u8; 32];
        construir_lit(&mut t.lit, &l).expect("tabla fija");
        construir_dist(&mut t.dist, &d).expect("tabla fija");
        t
    })
}

/// Tabla combinada del Huffman fijo: con una sola consulta de `FIJA_BITS` bits se obtiene un
/// literal o una coincidencia completa (código de longitud sin bits extra + código de distancia).
///
/// Entrada (`u32`): bits 0-4 bits a consumir en total (incluidos los extra de la distancia),
/// bits 5-9 posición de los bits extra de la distancia, bits 10-14 código de distancia,
/// bits 15-23 longitud (1 = literal, 0 = caso excepcional que va por el camino general),
/// bits 24-31 el literal.
pub const FIJA_BITS: u32 = 12;
pub const FIJA_MASK: u64 = (1 << FIJA_BITS) - 1;

static FIJA_COMB: std::sync::OnceLock<Box<[u32; 1 << FIJA_BITS]>> = std::sync::OnceLock::new();

pub fn fija_combinada() -> &'static [u32; 1 << FIJA_BITS] {
    FIJA_COMB.get_or_init(|| {
        let f = fijas();
        let mut t = Box::new([0u32; 1 << FIJA_BITS]);
        for (i, d) in t.iter_mut().enumerate() {
            let i = i as u64;
            let e = f.lit[(i & LIT_MASK) as usize];
            if e & LIT != 0 {
                // Solo el primer literal (los códigos fijos son de 8-9 bits: nunca hay pares).
                let n = e & 0xff;
                let lit = (e >> 8) & 0xff;
                *d = (lit << 24) | (1 << 15) | (n << 5) | n;
                continue;
            }
            if e & EXC != 0 {
                *d = 0;
                continue;
            }
            let total = e & 0xff;
            let cw = (e >> 8) & 0xff;
            if total != cw || total + 5 > FIJA_BITS {
                // Longitud con bits extra: camino general.
                *d = 0;
                continue;
            }
            let len = e >> 16;
            let dc = (i >> total) & 31;
            // Código de distancia fijo: 5 bits invertidos.
            let code = ((dc as u8).reverse_bits() >> 3) as u32;
            if code >= 30 {
                *d = 0;
                continue;
            }
            let shift = total + 5;
            let tot = shift + DIST_EXTRA[code as usize] as u32;
            *d = (len << 15) | (code << 10) | (shift << 5) | tot;
        }
        t
    })
}

/// `LITERALES[i] == i`, con 16 bytes de cola para poder copiar 16 bytes desde cualquier literal.
pub static LITERALES: [u8; 256 + 16] = {
    let mut a = [0u8; 272];
    let mut i = 0;
    while i < 256 {
        a[i] = i as u8;
        i += 1;
    }
    a
};
