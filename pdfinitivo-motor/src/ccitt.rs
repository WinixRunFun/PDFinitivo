//! CCITTFaxDecode (ISO 32000-1 §7.4.6): fax de grupo 3 (T.4, una y dos dimensiones) y de
//! grupo 4 (T.6). Da filas de un bit por píxel, cada una alineada a byte.

use std::sync::OnceLock;

pub struct Parametros {
    /// < 0: grupo 4; 0: grupo 3 en una dimensión; > 0: grupo 3 mixto.
    pub k: i64,
    pub columnas: usize,
    /// 0: hasta que se acaben los datos.
    pub filas: usize,
    pub negro_es_1: bool,
    pub alinear_byte: bool,
}

// Códigos de longitud de tramo (T.4, tablas 2 y 3): (longitud del tramo, código en binario).
const BLANCO: &[(u16, &str)] = &[
    (0, "00110101"), (1, "000111"), (2, "0111"), (3, "1000"), (4, "1011"), (5, "1100"), (6, "1110"), (7, "1111"),
    (8, "10011"), (9, "10100"), (10, "00111"), (11, "01000"), (12, "001000"), (13, "000011"), (14, "110100"), (15, "110101"),
    (16, "101010"), (17, "101011"), (18, "0100111"), (19, "0001100"), (20, "0001000"), (21, "0010111"), (22, "0000011"), (23, "0000100"),
    (24, "0101000"), (25, "0101011"), (26, "0010011"), (27, "0100100"), (28, "0011000"), (29, "00000010"), (30, "00000011"), (31, "00011010"),
    (32, "00011011"), (33, "00010010"), (34, "00010011"), (35, "00010100"), (36, "00010101"), (37, "00010110"), (38, "00010111"), (39, "00101000"),
    (40, "00101001"), (41, "00101010"), (42, "00101011"), (43, "00101100"), (44, "00101101"), (45, "00000100"), (46, "00000101"), (47, "00001010"),
    (48, "00001011"), (49, "01010010"), (50, "01010011"), (51, "01010100"), (52, "01010101"), (53, "00100100"), (54, "00100101"), (55, "01011000"),
    (56, "01011001"), (57, "01011010"), (58, "01011011"), (59, "01001010"), (60, "01001011"), (61, "00110010"), (62, "00110011"), (63, "00110100"),
    (64, "11011"), (128, "10010"), (192, "010111"), (256, "0110111"), (320, "00110110"), (384, "00110111"), (448, "01100100"), (512, "01100101"),
    (576, "01101000"), (640, "01100111"), (704, "011001100"), (768, "011001101"), (832, "011010010"), (896, "011010011"), (960, "011010100"),
    (1024, "011010101"), (1088, "011010110"), (1152, "011010111"), (1216, "011011000"), (1280, "011011001"), (1344, "011011010"),
    (1408, "011011011"), (1472, "010011000"), (1536, "010011001"), (1600, "010011010"), (1664, "011000"), (1728, "010011011"),
];

const NEGRO: &[(u16, &str)] = &[
    (0, "0000110111"), (1, "010"), (2, "11"), (3, "10"), (4, "011"), (5, "0011"), (6, "0010"), (7, "00011"),
    (8, "000101"), (9, "000100"), (10, "0000100"), (11, "0000101"), (12, "0000111"), (13, "00000100"), (14, "00000111"), (15, "000011000"),
    (16, "0000010111"), (17, "0000011000"), (18, "0000001000"), (19, "00001100111"), (20, "00001101000"), (21, "00001101100"),
    (22, "00000110111"), (23, "00000101000"), (24, "00000010111"), (25, "00000011000"), (26, "000011001010"), (27, "000011001011"),
    (28, "000011001100"), (29, "000011001101"), (30, "000001101000"), (31, "000001101001"), (32, "000001101010"), (33, "000001101011"),
    (34, "000011010010"), (35, "000011010011"), (36, "000011010100"), (37, "000011010101"), (38, "000011010110"), (39, "000011010111"),
    (40, "000001101100"), (41, "000001101101"), (42, "000011011010"), (43, "000011011011"), (44, "000001010100"), (45, "000001010101"),
    (46, "000001010110"), (47, "000001010111"), (48, "000001100100"), (49, "000001100101"), (50, "000001010010"), (51, "000001010011"),
    (52, "000000100100"), (53, "000000110111"), (54, "000000111000"), (55, "000000100111"), (56, "000000101000"), (57, "000001011000"),
    (58, "000001011001"), (59, "000000101011"), (60, "000000101100"), (61, "000001011010"), (62, "000001100110"), (63, "000001100111"),
    (64, "0000001111"), (128, "000011001000"), (192, "000011001001"), (256, "000001011011"), (320, "000000110011"), (384, "000000110100"),
    (448, "000000110101"), (512, "0000001101100"), (576, "0000001101101"), (640, "0000001001010"), (704, "0000001001011"),
    (768, "0000001001100"), (832, "0000001001101"), (896, "0000001110010"), (960, "0000001110011"), (1024, "0000001110100"),
    (1088, "0000001110101"), (1152, "0000001110110"), (1216, "0000001110111"), (1280, "0000001010010"), (1344, "0000001010011"),
    (1408, "0000001010100"), (1472, "0000001010101"), (1536, "0000001011010"), (1600, "0000001011011"), (1664, "0000001100100"),
    (1728, "0000001100101"),
];

/// Tramos largos, comunes a los dos colores.
const LARGOS: &[(u16, &str)] = &[
    (1792, "00000001000"), (1856, "00000001100"), (1920, "00000001101"), (1984, "000000010010"), (2048, "000000010011"),
    (2112, "000000010100"), (2176, "000000010101"), (2240, "000000010110"), (2304, "000000010111"), (2368, "000000011100"),
    (2432, "000000011101"), (2496, "000000011110"), (2560, "000000011111"),
];

/// Por color, búsqueda directa con 13 bits: (longitud del código, tramo); longitud 0 si no hay.
fn tablas() -> &'static [Vec<(u8, u16)>; 2] {
    static T: OnceLock<[Vec<(u8, u16)>; 2]> = OnceLock::new();
    T.get_or_init(|| {
        let hacer = |propios: &[(u16, &str)]| {
            let mut t = vec![(0u8, 0u16); 1 << 13];
            for &(tramo, codigo) in propios.iter().chain(LARGOS) {
                let l = codigo.len();
                let c = usize::from_str_radix(codigo, 2).unwrap() << (13 - l);
                for e in &mut t[c..c + (1 << (13 - l))] {
                    *e = (l as u8, tramo);
                }
            }
            t
        };
        [hacer(BLANCO), hacer(NEGRO)]
    })
}

struct Bits<'a> {
    d: &'a [u8],
    /// Posición en bits.
    p: usize,
}

impl Bits<'_> {
    /// Los `n` bits siguientes (≤ 24) sin avanzar; ceros pasado el final.
    fn mirar(&self, n: usize) -> u32 {
        let b = self.p / 8;
        let mut v = 0u32;
        for i in 0..4 {
            v = (v << 8) | *self.d.get(b + i).unwrap_or(&0) as u32;
        }
        (v << (self.p % 8)) >> (32 - n)
    }

    fn fin(&self) -> bool {
        self.p >= self.d.len() * 8
    }

    /// Un tramo completo del color dado: códigos de composición y el de terminación.
    fn tramo(&mut self, negro: bool) -> Option<usize> {
        let t = &tablas()[negro as usize];
        let mut total = 0usize;
        loop {
            let (l, n) = t[self.mirar(13) as usize];
            if l == 0 {
                return None;
            }
            self.p += l as usize;
            total += n as usize;
            if n < 64 {
                return Some(total);
            }
        }
    }
}

/// Decodifica a filas de `ceil(columnas/8)` bytes. Si los datos se estropean, entrega las
/// filas que salieron bien.
pub fn decodificar(d: &[u8], par: &Parametros) -> Vec<u8> {
    let cols = par.columnas.max(1);
    let ancho = cols.div_ceil(8);
    let tope = if par.filas > 0 { par.filas } else { usize::MAX };
    let mut out: Vec<u8> = Vec::new();
    let mut bits = Bits { d, p: 0 };
    // Cambios de color de la línea de referencia y de la actual: posiciones crecientes,
    // las de índice par pasan de blanco a negro.
    let mut refe: Vec<usize> = Vec::new();
    let mut act: Vec<usize> = Vec::new();
    let mut fila = 0usize;
    'filas: while fila < tope && !bits.fin() {
        // Cabecera de la línea.
        let mut en_2d = par.k < 0;
        if par.k < 0 {
            if bits.mirar(24) == 0x001001 {
                break;
            }
        } else {
            if par.alinear_byte {
                bits.p = bits.p.div_ceil(8) * 8;
            }
            // Fin de línea (con sus ceros de relleno delante), si lo hay.
            let mut finales = 0;
            loop {
                let ceros = bits.mirar(24).leading_zeros() as usize - 8;
                if ceros >= 24 {
                    if bits.p + 24 >= d.len() * 8 {
                        break 'filas;
                    }
                    bits.p += 12;
                    continue;
                }
                if ceros < 11 {
                    break;
                }
                bits.p += ceros + 1;
                finales += 1;
                if par.k > 0 {
                    en_2d = bits.mirar(1) == 0;
                    bits.p += 1;
                }
            }
            // Varios seguidos: fin del documento.
            if finales >= 2 {
                break;
            }
        }
        act.clear();
        let mut a0 = 0usize;
        let mut negro = false;
        let mut bien = true;
        if !en_2d {
            while a0 < cols {
                let Some(t) = bits.tramo(negro) else {
                    bien = false;
                    break;
                };
                a0 = (a0 + t).min(cols);
                act.push(a0);
                negro = !negro;
            }
        } else {
            let mut primero = true;
            while a0 < cols {
                // b1: primer cambio de la referencia a la derecha de a0 hacia el color contrario
                // al actual; b2: el siguiente.
                let mut i = negro as usize;
                while i < refe.len() && (refe[i] < a0 || (refe[i] == a0 && !primero)) {
                    i += 2;
                }
                let b1 = refe.get(i).copied().unwrap_or(cols);
                let b2 = refe.get(i + 1).copied().unwrap_or(cols);
                let v = bits.mirar(7);
                let (largo, modo): (usize, i32) = if v >> 6 == 1 {
                    (1, 0)
                } else if v >> 4 == 0b011 {
                    (3, 1)
                } else if v >> 4 == 0b010 {
                    (3, -1)
                } else if v >> 4 == 0b001 {
                    (3, 100)
                } else if v >> 3 == 0b0001 {
                    (4, 101)
                } else if v >> 1 == 0b000011 {
                    (6, 2)
                } else if v >> 1 == 0b000010 {
                    (6, -2)
                } else if v == 0b0000011 {
                    (7, 3)
                } else if v == 0b0000010 {
                    (7, -3)
                } else {
                    // Extensiones (sin comprimir) o basura.
                    bien = false;
                    break;
                };
                bits.p += largo;
                primero = false;
                match modo {
                    // Horizontal: dos tramos.
                    100 => {
                        let (Some(t1), Some(t2)) = (bits.tramo(negro), bits.tramo(!negro)) else {
                            bien = false;
                            break;
                        };
                        let a1 = (a0 + t1).min(cols);
                        let a2 = (a1 + t2).min(cols);
                        act.push(a1);
                        act.push(a2);
                        a0 = a2;
                    }
                    // Paso: el color sigue hasta debajo de b2.
                    101 => a0 = b2,
                    // Vertical.
                    dv => {
                        let a1 = (b1 as i64 + dv as i64).clamp(a0 as i64, cols as i64) as usize;
                        act.push(a1);
                        a0 = a1;
                        negro = !negro;
                    }
                }
            }
        }
        if !bien && act.is_empty() {
            break;
        }
        // La fila: blanco salvo entre cada cambio par y el siguiente.
        let ini = out.len();
        out.resize(ini + ancho, if par.negro_es_1 { 0x00 } else { 0xFF });
        let f = &mut out[ini..];
        let mut i = 0;
        while i < act.len() {
            let (x0, x1) = (act[i].min(cols), act.get(i + 1).copied().unwrap_or(cols).min(cols));
            for x in x0..x1 {
                if par.negro_es_1 {
                    f[x / 8] |= 0x80 >> (x % 8);
                } else {
                    f[x / 8] &= !(0x80 >> (x % 8));
                }
            }
            i += 2;
        }
        fila += 1;
        if !bien {
            break;
        }
        std::mem::swap(&mut refe, &mut act);
    }
    out
}

#[cfg(test)]
mod pruebas {
    use super::*;

    /// Ningún código es prefijo de otro (ni del fin de línea): una errata en las tablas lo rompería.
    #[test]
    fn tablas_sin_prefijos() {
        for propios in [BLANCO, NEGRO] {
            let mut todos: Vec<&str> = propios.iter().chain(LARGOS).map(|c| c.1).collect();
            todos.push("000000000001");
            for (i, a) in todos.iter().enumerate() {
                for (j, b) in todos.iter().enumerate() {
                    assert!(i == j || !b.starts_with(a), "{a} es prefijo de {b}");
                }
            }
            assert_eq!(propios.len(), 64 + 27);
        }
        // Los blancos, con los largos y el prefijo de siete ceros (fin de línea y demás),
        // llenan justo el espacio de códigos (Kraft).
        let kraft = |t: &[(u16, &str)]| t.iter().map(|c| 0.5f64.powi(c.1.len() as i32)).sum::<f64>();
        assert!((kraft(BLANCO) + 0.5f64.powi(7) - 1.0).abs() < 1e-12, "{}", kraft(BLANCO));
        assert!((kraft(NEGRO) + 0.5f64.powi(7) - 1.0).abs() < 1e-12, "{}", kraft(NEGRO));
    }

    fn empaquetar(bits: &str) -> Vec<u8> {
        let mut b = bits.to_string();
        while b.len() % 8 != 0 {
            b.push('0');
        }
        (0..b.len()).step_by(8).map(|i| u8::from_str_radix(&b[i..i + 8], 2).unwrap()).collect()
    }

    #[test]
    fn grupo4_blanco() {
        let d = empaquetar(&("1".repeat(16) + "000000000001000000000001"));
        let p = Parametros { k: -1, columnas: 16, filas: 16, negro_es_1: false, alinear_byte: false };
        assert_eq!(decodificar(&d, &p), vec![0xFF; 32]);
    }

    #[test]
    fn grupo4_con_tramos() {
        // Fila 1: horizontal, 3 blancos y 5 negros. Fila 2: igual que la de arriba (V0, V0).
        // Fila 3: VR1 (negro desde 4), VL1 (blanco desde 7) y V0 hasta el final.
        let f1 = "001".to_string() + "1000" + "0011";
        let f2 = "11";
        let f3 = "011".to_string() + "010" + "1";
        let d = empaquetar(&(f1 + f2 + &f3 + "000000000001000000000001"));
        let p = Parametros { k: -1, columnas: 8, filas: 0, negro_es_1: true, alinear_byte: false };
        assert_eq!(decodificar(&d, &p), vec![0b0001_1111, 0b0001_1111, 0b0000_1110]);
    }

    #[test]
    fn grupo3_una_dimension() {
        // Con fin de línea delante: 2 blancos, 3 negros, 3 blancos.
        let linea = "000000000001".to_string() + "0111" + "10" + "1000";
        let d = empaquetar(&linea.repeat(2));
        let p = Parametros { k: 0, columnas: 8, filas: 0, negro_es_1: true, alinear_byte: false };
        assert_eq!(decodificar(&d, &p), vec![0b0011_1000, 0b0011_1000]);
    }
}
