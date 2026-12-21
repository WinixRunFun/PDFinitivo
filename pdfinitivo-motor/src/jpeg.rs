//! DCTDecode (ISO 32000-1 §7.4.8): JPEG secuencial con Huffman (SOF0 y SOF1, 8 bits), con
//! submuestreo, intervalos de reinicio y varias pasadas. Los progresivos, aritméticos y de
//! 12 bits no se decodifican (`None`).

pub struct Jpeg {
    pub w: usize,
    pub h: usize,
    /// Componentes por píxel (1, 3 o 4).
    pub n: usize,
    /// w × h × n bytes, ya con la transformación de color deshecha.
    pub datos: Vec<u8>,
}

const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50,
    43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Tabla de Huffman canónica: por longitud, el primer código y dónde empiezan sus símbolos.
#[derive(Clone, Default)]
struct Huffman {
    /// Mayor código de cada longitud (−1 si no hay), alineado a esa longitud.
    max: [i32; 17],
    /// Índice del primer símbolo de cada longitud menos su primer código.
    desp: [i32; 17],
    simbolos: Vec<u8>,
    /// Búsqueda directa con 9 bits: (longitud, símbolo), longitud 0 si el código es más largo.
    rapida: Vec<(u8, u8)>,
}

impl Huffman {
    fn nueva(cuentas: &[u8], simbolos: &[u8]) -> Huffman {
        let mut h = Huffman { max: [-1; 17], desp: [0; 17], simbolos: simbolos.to_vec(), rapida: vec![(0, 0); 512] };
        let (mut codigo, mut k) = (0i32, 0i32);
        for l in 1..=16usize {
            let n = cuentas[l - 1] as i32;
            h.desp[l] = k - codigo;
            if n > 0 {
                for i in 0..n {
                    if l <= 9 {
                        let c = ((codigo + i) as usize) << (9 - l);
                        if let Some(&s) = simbolos.get((k + i) as usize) {
                            for e in h.rapida.iter_mut().skip(c).take(1 << (9 - l)) {
                                *e = (l as u8, s);
                            }
                        }
                    }
                }
                codigo += n;
                k += n;
                h.max[l] = codigo - 1;
            }
            codigo <<= 1;
        }
        h
    }
}

/// Lector de bits de los datos de entropía: quita los ceros de relleno tras 0xFF y se para
/// (dando ceros) al llegar a un marcador.
struct Bits<'a> {
    d: &'a [u8],
    p: usize,
    acc: u32,
    n: u32,
}

impl<'a> Bits<'a> {
    fn llenar(&mut self) {
        while self.n <= 24 {
            let mut b = 0u8;
            if self.p < self.d.len() {
                b = self.d[self.p];
                if b == 0xFF {
                    if self.d.get(self.p + 1) == Some(&0) {
                        self.p += 2;
                    } else {
                        // Un marcador: no se pasa de él.
                        b = 0;
                    }
                } else {
                    self.p += 1;
                }
            }
            self.acc |= (b as u32) << (24 - self.n);
            self.n += 8;
        }
    }

    #[inline]
    fn leer(&mut self, k: u32) -> u32 {
        if k == 0 {
            return 0;
        }
        if self.n < k {
            self.llenar();
        }
        let v = self.acc >> (32 - k);
        self.acc <<= k;
        self.n -= k;
        v
    }

    #[inline]
    fn simbolo(&mut self, h: &Huffman) -> Option<u8> {
        if self.n < 16 {
            self.llenar();
        }
        // Una tabla que el fichero no define está vacía: no hay símbolo.
        let &(l, s) = h.rapida.get((self.acc >> 23) as usize)?;
        if l > 0 {
            self.acc <<= l;
            self.n -= l as u32;
            return Some(s);
        }
        for l in 10..=16usize {
            let c = (self.acc >> (32 - l)) as i32;
            if c <= h.max[l] {
                self.acc <<= l;
                self.n -= l as u32;
                return h.simbolos.get((c + h.desp[l]) as usize).copied();
            }
        }
        None
    }

    /// Valor con signo de `s` bits (F.2.2.1).
    #[inline]
    fn extendido(&mut self, s: u32) -> i32 {
        if s == 0 {
            return 0;
        }
        let v = self.leer(s) as i32;
        if v < 1 << (s - 1) {
            v - (1 << s) + 1
        } else {
            v
        }
    }

    /// Tras un intervalo: descarta lo que quede y salta el marcador de reinicio si está.
    fn reiniciar(&mut self) {
        self.acc = 0;
        self.n = 0;
        while self.p + 1 < self.d.len() && self.d[self.p] == 0xFF && self.d[self.p + 1] == 0xFF {
            self.p += 1;
        }
        if self.p + 1 < self.d.len() && self.d[self.p] == 0xFF && (0xD0..=0xD7).contains(&self.d[self.p + 1]) {
            self.p += 2;
        }
    }
}

#[derive(Clone, Default)]
struct Comp {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    td: usize,
    ta: usize,
    /// Bloques por fila y filas de bloques del plano (múltiplos de la MCU).
    bw: usize,
    bh: usize,
    /// Plano de muestras, bw·8 × bh·8.
    plano: Vec<u8>,
    pred: i32,
}

/// IDCT de un bloque ya descuantizado (orden natural) al plano, con el +128 y el recorte.
fn idct(coef: &[i32; 64], out: &mut [u8], paso: usize) {
    // Solo continua: todo el bloque vale lo mismo.
    if coef[1..].iter().all(|&c| c == 0) {
        let v = ((coef[0] as f32) / 8.0 + 128.0).round().clamp(0.0, 255.0) as u8;
        for y in 0..8 {
            out[y * paso..y * paso + 8].fill(v);
        }
        return;
    }
    static COS: std::sync::OnceLock<[[f32; 8]; 8]> = std::sync::OnceLock::new();
    // COS[x][u] = c(u)/2 · cos((2x+1)uπ/16)
    let t = COS.get_or_init(|| {
        let mut t = [[0.0f32; 8]; 8];
        for (x, f) in t.iter_mut().enumerate() {
            for (u, e) in f.iter_mut().enumerate() {
                let c = if u == 0 { std::f64::consts::FRAC_1_SQRT_2 } else { 1.0 };
                *e = (0.5 * c * ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos()) as f32;
            }
        }
        t
    });
    let mut tmp = [0.0f32; 64];
    // Filas.
    for v in 0..8 {
        let f = &coef[v * 8..v * 8 + 8];
        if f.iter().all(|&c| c == 0) {
            continue;
        }
        for x in 0..8 {
            let mut s = 0.0;
            for u in 0..8 {
                s += t[x][u] * f[u] as f32;
            }
            tmp[v * 8 + x] = s;
        }
    }
    // Columnas.
    for x in 0..8 {
        for y in 0..8 {
            let mut s = 0.0;
            for v in 0..8 {
                s += t[y][v] * tmp[v * 8 + x];
            }
            out[y * paso + x] = (s + 128.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// `transformar`: /ColorTransform del PDF, si lo trae (manda sobre el marcador de Adobe).
pub fn decodificar(d: &[u8], transformar: Option<i64>) -> Option<Jpeg> {
    let mut p = 0usize;
    let mut cuant = [[1u16; 64]; 4];
    let mut hdc: [Huffman; 4] = Default::default();
    let mut hac: [Huffman; 4] = Default::default();
    let mut comps: Vec<Comp> = Vec::new();
    let (mut w, mut h) = (0usize, 0usize);
    let (mut hmax, mut vmax) = (1usize, 1usize);
    let mut reinicio = 0usize;
    let mut adobe: Option<u8> = None;
    let mut hubo_pasada = false;
    let u16en = |p: usize| -> Option<usize> { Some(((*d.get(p)? as usize) << 8) | *d.get(p + 1)? as usize) };
    loop {
        // Siguiente marcador.
        while p < d.len() && d[p] != 0xFF {
            p += 1;
        }
        while p < d.len() && d[p] == 0xFF {
            p += 1;
        }
        let Some(&m) = d.get(p) else { break };
        p += 1;
        match m {
            0xD8 | 0x01 | 0xD0..=0xD7 | 0x00 => continue,
            0xD9 => break,
            _ => {}
        }
        let Some(largo) = u16en(p) else { break };
        if largo < 2 {
            break;
        }
        let seg = &d[(p + 2).min(d.len())..(p + largo).min(d.len())];
        match m {
            0xDB => {
                let mut q = 0;
                while q < seg.len() {
                    let (prec, id) = (seg[q] >> 4, (seg[q] & 15) as usize);
                    q += 1;
                    if id > 3 {
                        return None;
                    }
                    for i in 0..64 {
                        let v = if prec == 0 {
                            *seg.get(q + i)? as u16
                        } else {
                            ((*seg.get(q + 2 * i)? as u16) << 8) | *seg.get(q + 2 * i + 1)? as u16
                        };
                        cuant[id][ZIGZAG[i] as usize] = v;
                    }
                    q += if prec == 0 { 64 } else { 128 };
                }
            }
            0xC4 => {
                let mut q = 0;
                while q + 17 <= seg.len() {
                    let (clase, id) = (seg[q] >> 4, (seg[q] & 15) as usize);
                    let cuentas = &seg[q + 1..q + 17];
                    let n: usize = cuentas.iter().map(|&c| c as usize).sum();
                    let sim = seg.get(q + 17..q + 17 + n)?;
                    if id > 3 {
                        return None;
                    }
                    let t = Huffman::nueva(cuentas, sim);
                    if clase == 0 {
                        hdc[id] = t;
                    } else {
                        hac[id] = t;
                    }
                    q += 17 + n;
                }
            }
            0xC0 | 0xC1 => {
                if seg.len() < 6 || seg[0] != 8 {
                    return None;
                }
                h = ((seg[1] as usize) << 8) | seg[2] as usize;
                w = ((seg[3] as usize) << 8) | seg[4] as usize;
                let n = seg[5] as usize;
                if w == 0 || h == 0 || !matches!(n, 1 | 3 | 4) || seg.len() < 6 + 3 * n || !comps.is_empty() {
                    return None;
                }
                for k in 0..n {
                    let s = &seg[6 + 3 * k..];
                    let c = Comp { id: s[0], h: (s[1] >> 4) as usize, v: (s[1] & 15) as usize, tq: (s[2] & 3) as usize, ..Default::default() };
                    if !(1..=4).contains(&c.h) || !(1..=4).contains(&c.v) {
                        return None;
                    }
                    hmax = hmax.max(c.h);
                    vmax = vmax.max(c.v);
                    comps.push(c);
                }
                let (mw, mh) = (w.div_ceil(8 * hmax), h.div_ceil(8 * vmax));
                // Tope de memoria: planos de hasta 1 GB en total.
                if (mw * hmax * 8) as u64 * (mh * vmax * 8) as u64 * n as u64 > 1 << 30 {
                    return None;
                }
                for c in &mut comps {
                    c.bw = mw * c.h;
                    c.bh = mh * c.v;
                    c.plano = vec![128; c.bw * 8 * c.bh * 8];
                }
            }
            // Progresivos, sin pérdida, aritméticos: no.
            0xC2 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return None,
            0xDD => reinicio = u16en(p + 2)?,
            0xEE => {
                if seg.len() >= 12 && &seg[..5] == b"Adobe" {
                    adobe = Some(seg[11]);
                }
            }
            0xDA => {
                if comps.is_empty() || seg.is_empty() {
                    return None;
                }
                let ns = seg[0] as usize;
                if ns == 0 || ns > 4 || seg.len() < 1 + 2 * ns {
                    return None;
                }
                let mut en_pasada = Vec::with_capacity(ns);
                for k in 0..ns {
                    let (id, t) = (seg[1 + 2 * k], seg[2 + 2 * k]);
                    let i = comps.iter().position(|c| c.id == id)?;
                    comps[i].td = (t >> 4) as usize & 3;
                    comps[i].ta = (t & 15) as usize & 3;
                    comps[i].pred = 0;
                    en_pasada.push(i);
                }
                let mut bits = Bits { d, p: p + largo, acc: 0, n: 0 };
                // Una pasada de un solo componente va bloque a bloque, sin los de relleno.
                let sola = ns == 1;
                let (mcus_x, mcus_y) = if sola {
                    let c = &comps[en_pasada[0]];
                    ((w * c.h).div_ceil(8 * hmax), (h * c.v).div_ceil(8 * vmax))
                } else {
                    (w.div_ceil(8 * hmax), h.div_ceil(8 * vmax))
                };
                let mut coef = [0i32; 64];
                let mut cuenta = 0usize;
                'pasada: for my in 0..mcus_y {
                    for mx in 0..mcus_x {
                        if reinicio > 0 && cuenta > 0 && cuenta % reinicio == 0 {
                            bits.reiniciar();
                            for &i in &en_pasada {
                                comps[i].pred = 0;
                            }
                        }
                        cuenta += 1;
                        for &i in &en_pasada {
                            let c = &mut comps[i];
                            let (bh_n, bv_n) = if sola { (1, 1) } else { (c.h, c.v) };
                            for by in 0..bv_n {
                                for bx in 0..bh_n {
                                    coef.fill(0);
                                    // Continua.
                                    let Some(s) = bits.simbolo(&hdc[c.td]) else { break 'pasada };
                                    c.pred = c.pred.wrapping_add(bits.extendido((s & 15) as u32));
                                    let q = &cuant[c.tq];
                                    coef[0] = c.pred.wrapping_mul(q[0] as i32);
                                    // Alternas.
                                    let mut k = 1;
                                    while k < 64 {
                                        let Some(rs) = bits.simbolo(&hac[c.ta]) else { break 'pasada };
                                        let (r, s) = ((rs >> 4) as usize, (rs & 15) as u32);
                                        if s == 0 {
                                            if r == 15 {
                                                k += 16;
                                                continue;
                                            }
                                            break;
                                        }
                                        k += r;
                                        if k > 63 {
                                            break;
                                        }
                                        let z = ZIGZAG[k] as usize;
                                        coef[z] = bits.extendido(s) * q[z] as i32;
                                        k += 1;
                                    }
                                    let (x, y) = if sola { (mx, my) } else { (mx * c.h + bx, my * c.v + by) };
                                    if x < c.bw && y < c.bh {
                                        let paso = c.bw * 8;
                                        idct(&coef, &mut c.plano[y * 8 * paso + x * 8..], paso);
                                    }
                                }
                            }
                        }
                    }
                }
                hubo_pasada = true;
                p = bits.p;
                continue;
            }
            _ => {}
        }
        p += largo;
    }
    if !hubo_pasada || comps.is_empty() {
        return None;
    }
    // Planos a tamaño completo (repitiendo muestras) y transformación de color.
    let n = comps.len();
    let mut datos = vec![0u8; w * h * n];
    for (k, c) in comps.iter().enumerate() {
        let paso = c.bw * 8;
        for y in 0..h {
            let fy = (y * c.v / vmax).min(c.bh * 8 - 1);
            let fila = &c.plano[fy * paso..fy * paso + paso];
            let out = &mut datos[y * w * n..(y + 1) * w * n];
            if c.h == hmax {
                for x in 0..w {
                    out[x * n + k] = fila[x];
                }
            } else {
                for x in 0..w {
                    out[x * n + k] = fila[(x * c.h / hmax).min(paso - 1)];
                }
            }
        }
    }
    // Por defecto: tres componentes son YCbCr; cuatro, solo si Adobe lo dice (YCCK).
    let ycc = match (transformar, adobe) {
        (Some(t), _) => t != 0,
        (None, Some(a)) => a != 0,
        (None, None) => n == 3,
    };
    if ycc && n >= 3 {
        let r8 = |v: f32| v.round().clamp(0.0, 255.0) as u8;
        for t in datos.chunks_exact_mut(n) {
            let (y, cb, cr) = (t[0] as f32, t[1] as f32 - 128.0, t[2] as f32 - 128.0);
            t[0] = r8(y + 1.402 * cr);
            t[1] = r8(y - 0.344136 * cb - 0.714136 * cr);
            t[2] = r8(y + 1.772 * cb);
        }
    }
    Some(Jpeg { w, h, n, datos })
}

#[cfg(test)]
mod pruebas {
    use super::*;

    /// JPEG mínimo de un bloque gris: solo continua, tablas de un código.
    fn gris(valor: i32) -> Vec<u8> {
        let qdc = ((valor - 128) as f64 / 2.0).round() as i32;
        let cat = 32 - qdc.unsigned_abs().leading_zeros();
        let mut bits = String::from("0");
        if cat > 0 {
            let v = if qdc >= 0 { qdc } else { qdc + (1 << cat) - 1 };
            bits += &format!("{:0w$b}", v, w = cat as usize);
        }
        bits.push('0');
        while bits.len() % 8 != 0 {
            bits.push('1');
        }
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x43, 0x00];
        out.push(16);
        out.extend(std::iter::repeat(1).take(63));
        out.extend([0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x08, 0x00, 0x08, 0x01, 0x01, 0x11, 0x00]);
        out.extend([0xFF, 0xC4, 0x00, 0x14, 0x00, 0x01]);
        out.extend([0u8; 15]);
        out.push(cat as u8);
        out.extend([0xFF, 0xC4, 0x00, 0x14, 0x10, 0x01]);
        out.extend([0u8; 16]);
        out.extend([0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
        for i in (0..bits.len()).step_by(8) {
            let b = u8::from_str_radix(&bits[i..i + 8], 2).unwrap();
            out.push(b);
            if b == 0xFF {
                out.push(0);
            }
        }
        out.extend([0xFF, 0xD9]);
        out
    }

    #[test]
    fn bloque_gris_exacto() {
        for v in [0, 2, 100, 128, 200, 254] {
            let j = decodificar(&gris(v), None).unwrap();
            assert_eq!((j.w, j.h, j.n), (8, 8, 1));
            assert!(j.datos.iter().all(|&x| x as i32 == v), "{v}: {:?}", &j.datos[..4]);
        }
    }

    #[test]
    fn basura_no_rompe() {
        assert!(decodificar(b"", None).is_none());
        assert!(decodificar(&[0xFF, 0xD8, 0xFF, 0xDA, 0, 3, 1], None).is_none());
        let mut j = gris(100);
        j.truncate(j.len() - 4);
        let _ = decodificar(&j, None);
    }
}
