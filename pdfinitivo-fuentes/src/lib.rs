//! pdfinitivo-fuentes: programas de fuente para el render de PDF.
//!
//! Analiza TrueType (`glyf`), CFF (Type 2, también CID y OpenType `OTTO`) y Type 1 (PFA/PFB)
//! y entrega contornos en unidades de la fuente más métricas. No sabe nada del modelo de
//! objetos de PDF: el llamador resuelve `/Encoding`, `/Differences` y `/Widths`.
//!
//! Incluye sustitutos para las 14 fuentes estándar (Liberation 2.1.5, OFL 1.1, compatibles en
//! métricas con Helvetica/Arial, Times y Courier; DejaVu Sans para Symbol y ZapfDingbats), las
//! codificaciones predefinidas, la Adobe Glyph List y los anchos de los AFM Core 14.
//!
//! Garantía de robustez: ninguna entrada, por corrupta que sea, provoca pánico ni bucle sin fin;
//! los constructores devuelven `Err` y las consultas sobre glifos dañados devuelven contornos
//! vacíos (o parciales).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

pub mod codificaciones;
mod estandar;
pub mod metricas;

mod cff;
mod generado;
mod lector;
mod sfnt;
mod type1;

use codificaciones::Codificacion;

/// Orden de dibujo de un contorno, en unidades de la fuente (espacio del glifo, y hacia arriba).
/// Cada subcamino empieza con `Mover` y termina con `Cerrar` (que implica una recta al inicio).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Comando {
    Mover(f32, f32),
    Linea(f32, f32),
    /// Control, extremo.
    Cuadratica(f32, f32, f32, f32),
    /// Control 1, control 2, extremo.
    Cubica(f32, f32, f32, f32, f32, f32),
    Cerrar,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Los datos se acaban antes de lo que dicen sus propias estructuras.
    Truncado,
    /// Estructura inválida.
    Formato(&'static str),
    /// Formato reconocido pero no soportado.
    NoSoportado(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Truncado => write!(f, "fuente truncada"),
            Error::Formato(m) => write!(f, "fuente inválida: {m}"),
            Error::NoSoportado(m) => write!(f, "fuente no soportada: {m}"),
        }
    }
}

impl std::error::Error for Error {}

/// Un programa de fuente analizado. Clonar es barato (`Arc`); es `Send + Sync`.
#[derive(Clone)]
pub struct Fuente(Arc<Interior>);

enum Motor {
    Glyf(sfnt::Glyf),
    /// CFF; el rango es el de la tabla `CFF ` dentro de `datos` (o todo).
    Cff(cff::Cff, usize, usize),
    Type1(type1::Type1),
}

struct Interior {
    datos: Cow<'static, [u8]>,
    sfnt: Option<sfnt::Sfnt>,
    motor: Motor,
    matriz: [f64; 6],
    upem: f32,
    caja: [f32; 4],
    num_glifos: u32,
    /// Codificación integrada impuesta (sustitutos de las estándar).
    integrada: Option<&'static Codificacion>,
    /// Sustituto de Symbol: nombres de piezas (`parenlefttp`...) a Unicode estándar.
    simbolos: bool,
    nombres: OnceLock<HashMap<Box<str>, u32>>,
    por_unicode: OnceLock<HashMap<char, u32>>,
}

impl Fuente {
    /// TrueType (`FontFile2`), también OpenType con `glyf`, colecciones TTC (primera fuente) y,
    /// por comodidad, OpenType CFF (`OTTO`).
    pub fn truetype(datos: Vec<u8>) -> Result<Fuente, Error> {
        Self::desde_sfnt(Cow::Owned(datos))
    }

    /// CFF desnudo (`FontFile3` `/Type1C`, `/CIDFontType0C`) u OpenType CFF (`/OpenType`).
    pub fn cff(datos: Vec<u8>) -> Result<Fuente, Error> {
        if sfnt::es_sfnt(&datos) {
            return Self::desde_sfnt(Cow::Owned(datos));
        }
        let c = cff::Cff::analizar(&datos)?;
        let n = datos.len();
        Ok(Self::desde_cff(Cow::Owned(datos), None, c, 0, n))
    }

    /// Type 1 (`FontFile`): PFA, PFB o la forma de PDF (texto claro + parte eexec).
    pub fn type1(datos: Vec<u8>) -> Result<Fuente, Error> {
        let t = type1::Type1::analizar(&datos)?;
        let matriz = t.matriz;
        let caja = t.caja;
        let num_glifos = t.num_glifos();
        Ok(Fuente(Arc::new(Interior {
            datos: Cow::Owned(Vec::new()),
            sfnt: None,
            motor: Motor::Type1(t),
            upem: upem_de_matriz(&matriz),
            matriz,
            caja,
            num_glifos,
            integrada: None,
            simbolos: false,
            nombres: OnceLock::new(),
            por_unicode: OnceLock::new(),
        })))
    }

    /// Cualquier formato, detectado por la firma de los datos.
    pub fn detectar(datos: Vec<u8>) -> Result<Fuente, Error> {
        if sfnt::es_sfnt(&datos) {
            Self::desde_sfnt(Cow::Owned(datos))
        } else if datos.first() == Some(&1) && datos.len() > 4 {
            Self::cff(datos)
        } else {
            Self::type1(datos)
        }
    }

    /// Sustituto integrado para una de las 14 fuentes estándar o un alias suyo (Arial →
    /// Helvetica, TimesNewRoman → Times, CourierNew → Courier, sufijos `-Bold`, `,Italic`, ...).
    /// Los nombres desconocidos dan la sans regular. Devuelve siempre la misma instancia
    /// compartida por estilo, así que es barato llamarlo a menudo.
    pub fn estandar(nombre_base: &str) -> Fuente {
        estandar::fuente(nombre_base)
    }

    pub(crate) fn desde_estatico(
        datos: &'static [u8],
        integrada: Option<&'static Codificacion>,
        simbolos: bool,
    ) -> Fuente {
        let f = Self::desde_sfnt(Cow::Borrowed(datos)).expect("fuente integrada válida");
        let mut i = Arc::try_unwrap(f.0).ok().expect("recién creada");
        i.integrada = integrada;
        i.simbolos = simbolos;
        Fuente(Arc::new(i))
    }

    fn desde_sfnt(datos: Cow<'static, [u8]>) -> Result<Fuente, Error> {
        let s = sfnt::Sfnt::analizar(&datos)?;
        if let Some((o, n)) = s.cff {
            let c = cff::Cff::analizar(lector::trozo(&datos, o, n)?)?;
            return Ok(Self::desde_cff(datos, Some(s), c, o, n));
        }
        let g = s.glyf.clone().ok_or(Error::Formato("sin tabla glyf ni CFF"))?;
        let upem = s.upem as f32;
        let caja = s.caja.map(|v| v as f32);
        let num_glifos = s.num_glifos as u32;
        Ok(Fuente(Arc::new(Interior {
            datos,
            sfnt: Some(s),
            motor: Motor::Glyf(g),
            matriz: [1.0 / upem as f64, 0.0, 0.0, 1.0 / upem as f64, 0.0, 0.0],
            upem,
            caja,
            num_glifos,
            integrada: None,
            simbolos: false,
            nombres: OnceLock::new(),
            por_unicode: OnceLock::new(),
        })))
    }

    fn desde_cff(
        datos: Cow<'static, [u8]>,
        s: Option<sfnt::Sfnt>,
        c: cff::Cff,
        o: usize,
        n: usize,
    ) -> Fuente {
        let matriz = c.matriz;
        let (upem, caja) = match &s {
            Some(s) if s.upem > 0 => (s.upem as f32, s.caja.map(|v| v as f32)),
            _ => (upem_de_matriz(&matriz), c.caja),
        };
        let num_glifos = c.num_glifos();
        Fuente(Arc::new(Interior {
            datos,
            sfnt: s,
            motor: Motor::Cff(c, o, n),
            matriz,
            upem,
            caja,
            num_glifos,
            integrada: None,
            simbolos: false,
            nombres: OnceLock::new(),
            por_unicode: OnceLock::new(),
        }))
    }

    /// Unidades por em del espacio de los contornos (para Type 1 y CFF, la inversa de la
    /// escala de la FontMatrix).
    pub fn unidades_por_em(&self) -> f32 {
        self.0.upem
    }

    /// FontMatrix: espacio del glifo → espacio de texto (p. ej. `[0.001 0 0 0.001 0 0]`).
    pub fn matriz(&self) -> [f64; 6] {
        self.0.matriz
    }

    pub fn num_glifos(&self) -> u32 {
        self.0.num_glifos
    }

    /// Caja de la fuente (xmin, ymin, xmax, ymax) en unidades de la fuente.
    pub fn caja(&self) -> [f32; 4] {
        self.0.caja
    }

    /// ¿Es una fuente CFF con claves CID?
    pub fn es_cid(&self) -> bool {
        matches!(&self.0.motor, Motor::Cff(c, ..) if c.es_cid())
    }

    fn cff_datos(&self) -> Option<(&cff::Cff, &[u8])> {
        match &self.0.motor {
            Motor::Cff(c, o, n) => Some((c, &self.0.datos[*o..*o + *n])),
            _ => None,
        }
    }

    fn mapa_nombres(&self) -> &HashMap<Box<str>, u32> {
        self.0.nombres.get_or_init(|| {
            let i = &*self.0;
            let mut m = HashMap::new();
            match &i.motor {
                Motor::Type1(t) => {
                    for (g, n) in t.nombres().iter().enumerate() {
                        m.entry(n.clone()).or_insert(g as u32);
                    }
                }
                Motor::Cff(..) => {
                    let (c, d) = self.cff_datos().expect("cff");
                    if !c.es_cid() {
                        for g in 0..c.num_glifos() {
                            if let Some(n) = c.nombre(d, g) {
                                m.entry(n.into()).or_insert(g);
                            }
                        }
                    }
                }
                Motor::Glyf(_) => {}
            }
            if m.is_empty() {
                if let Some(s) = &i.sfnt {
                    for (n, g) in s.nombres_post(&i.datos) {
                        m.entry(n).or_insert(g);
                    }
                }
            }
            m
        })
    }

    /// Glifo por nombre: nombres propios de la fuente (`post`, charset CFF, CharStrings Type 1)
    /// y, si no, Adobe Glyph List → Unicode → `cmap`.
    pub fn glifo_por_nombre(&self, nombre: &str) -> Option<u32> {
        if let Some(&g) = self.mapa_nombres().get(nombre) {
            if g < self.0.num_glifos {
                return Some(g);
            }
        }
        if self.0.simbolos {
            for &u in estandar::simbolo_a_unicode(nombre) {
                if let Some(g) = self.glifo_por_unicode(u) {
                    return Some(g);
                }
            }
        }
        let u = codificaciones::nombre_a_unicode(nombre)?;
        let g = self.glifo_por_unicode(u)?;
        Some(g)
    }

    /// Glifo por carácter Unicode: `cmap` (3,10), (3,1), (0,x); si la fuente es simbólica,
    /// (3,0) con el desplazamiento 0xF000; sin `cmap`, a través de los nombres de glifo.
    pub fn glifo_por_unicode(&self, u: char) -> Option<u32> {
        let i = &*self.0;
        if let Some(s) = &i.sfnt {
            if s.tiene_unicode() {
                return s.unicode(&i.datos, u as u32).filter(|&g| g < i.num_glifos);
            }
            if s.tiene_simbolos() {
                let c = u as u32;
                let mut r = s.simbolo(&i.datos, c);
                if r.is_none() && c < 0x100 {
                    r = s.simbolo(&i.datos, 0xF000 | c);
                }
                return r.filter(|&g| g < i.num_glifos);
            }
        }
        let m = i.por_unicode.get_or_init(|| {
            let mut m = HashMap::new();
            let mut nombres: Vec<(&str, u32)> =
                self.mapa_nombres().iter().map(|(n, g)| (&**n, *g)).collect();
            nombres.sort_by_key(|&(_, g)| g);
            for (n, g) in nombres {
                if let Some(c) = codificaciones::nombre_a_unicode(n) {
                    m.entry(c).or_insert(g);
                }
            }
            m
        });
        m.get(&u).copied()
    }

    /// Glifo por código de un byte, según lo que la propia fuente define: su codificación
    /// integrada (Type 1, CFF, sustitutos estándar) o, en sfnt, `cmap` (3,0) con la regla de
    /// 0xF000/0xF100/0xF200, luego (1,0) y por último (3,1) con el código tal cual.
    pub fn glifo_por_codigo(&self, codigo: u32) -> Option<u32> {
        let i = &*self.0;
        if let Some(enc) = i.integrada {
            let n = (*enc.get(codigo as usize)?)?;
            return self.glifo_por_nombre(n);
        }
        let g = if let Some(s) = &i.sfnt {
            let d = &i.datos[..];
            let mut r = None;
            if s.tiene_simbolos() {
                r = s.simbolo(d, codigo);
                if r.is_none() && codigo < 0x100 {
                    for alto in [0xF000, 0xF100, 0xF200] {
                        r = s.simbolo(d, alto | codigo);
                        if r.is_some() {
                            break;
                        }
                    }
                }
            }
            if r.is_none() {
                r = s.mac(d, codigo);
            }
            if r.is_none() {
                if let Some((c, cd)) = self.cff_datos() {
                    r = c.glifo_por_codigo(cd, codigo);
                }
            }
            if r.is_none() && s.tiene_unicode() {
                r = s.unicode(d, codigo);
            }
            r
        } else {
            match &i.motor {
                Motor::Type1(t) => t.glifo_por_codigo(codigo),
                Motor::Cff(..) => {
                    let (c, d) = self.cff_datos()?;
                    c.glifo_por_codigo(d, codigo)
                }
                Motor::Glyf(_) => None,
            }
        };
        g.filter(|&g| g < i.num_glifos)
    }

    /// Glifo por CID (CFF con claves CID: a través del charset). En las demás fuentes el CID
    /// es el propio número de glifo.
    pub fn glifo_por_cid(&self, cid: u32) -> Option<u32> {
        let g = match self.cff_datos() {
            Some((c, _)) if c.es_cid() => c.glifo_por_cid(cid)?,
            _ => cid,
        };
        (g < self.0.num_glifos).then_some(g)
    }

    /// Precalcula código → glifo para una codificación de 256 nombres ya resuelta.
    /// Los códigos sin nombre usan `glifo_por_codigo`.
    pub fn glifos_para_codificacion(
        &self,
        codificacion: &[Option<&str>; 256],
    ) -> Box<[Option<u32>; 256]> {
        let mut r = Box::new([None; 256]);
        for (c, n) in codificacion.iter().enumerate() {
            r[c] = match n {
                Some(n) => self.glifo_por_nombre(n),
                None => self.glifo_por_codigo(c as u32),
            };
        }
        r
    }

    /// Nombre del glifo, si la fuente los tiene.
    pub fn nombre_glifo(&self, gid: u32) -> Option<String> {
        let i = &*self.0;
        match &i.motor {
            Motor::Type1(t) => t.nombres().get(gid as usize).map(|s| s.to_string()),
            Motor::Cff(c, ..) if !c.es_cid() => {
                let (c, d) = self.cff_datos()?;
                c.nombre(d, gid).map(str::to_string)
            }
            _ => self
                .mapa_nombres()
                .iter()
                .find(|(_, &g)| g == gid)
                .map(|(n, _)| n.to_string()),
        }
    }

    /// Contorno del glifo en unidades de la fuente. Los compuestos se aplanan con sus
    /// transformaciones; las pistas (hints) se ignoran. Glifo inexistente o dañado → vacío o
    /// parcial (siempre con los subcaminos cerrados).
    pub fn contorno(&self, gid: u32) -> Vec<Comando> {
        let mut v = Vec::new();
        self.contorno_en(gid, &mut v);
        v
    }

    /// Como [`Fuente::contorno`], pero añade a un vector del llamador (reutilizable).
    pub fn contorno_en(&self, gid: u32, salida: &mut Vec<Comando>) {
        let i = &*self.0;
        if gid >= i.num_glifos {
            return;
        }
        let inicio = salida.len();
        match &i.motor {
            Motor::Glyf(g) => g.contorno(&i.datos, gid, salida),
            Motor::Cff(c, o, n) => c.contorno(&i.datos[*o..*o + *n], gid, salida),
            Motor::Type1(t) => t.contorno(gid, salida),
        }
        normalizar(salida, inicio);
    }

    /// Avance horizontal en unidades de la fuente (`hmtx` o el ancho del charstring).
    pub fn avance(&self, gid: u32) -> f32 {
        let i = &*self.0;
        if gid >= i.num_glifos {
            return 0.0;
        }
        if let Some(s) = &i.sfnt {
            if let Some(a) = s.avance(&i.datos, gid) {
                return a;
            }
        }
        match &i.motor {
            Motor::Glyf(_) => 0.0,
            Motor::Cff(c, o, n) => c.avance(&i.datos[*o..*o + *n], gid),
            Motor::Type1(t) => t.avance(gid),
        }
    }
}

impl Fuente {
    /// Ancho según el propio programa (charstring CFF/Type 1), sin mirar `hmtx`. Para pruebas.
    #[doc(hidden)]
    pub fn avance_programa(&self, gid: u32) -> Option<f32> {
        let i = &*self.0;
        match &i.motor {
            Motor::Glyf(_) => None,
            Motor::Cff(c, o, n) => Some(c.avance(&i.datos[*o..*o + *n], gid)),
            Motor::Type1(t) => Some(t.avance(gid)),
        }
    }
}

fn upem_de_matriz(m: &[f64; 6]) -> f32 {
    let a = m[0].abs().max(m[3].abs());
    if a > 1e-9 && a.is_finite() {
        (1.0 / a) as f32
    } else {
        1000.0
    }
}

/// Garantiza la forma «Mover … Cerrar» de cada subcamino, descarta valores no finitos y
/// subcaminos vacíos.
fn normalizar(v: &mut Vec<Comando>, inicio: usize) {
    let finito = |c: &Comando| match *c {
        Comando::Mover(a, b) | Comando::Linea(a, b) => a.is_finite() && b.is_finite(),
        Comando::Cuadratica(a, b, c, d) => [a, b, c, d].iter().all(|x| x.is_finite()),
        Comando::Cubica(a, b, c, d, e, f) => [a, b, c, d, e, f].iter().all(|x| x.is_finite()),
        Comando::Cerrar => true,
    };
    if v[inicio..].iter().all(finito) && bien_formado(&v[inicio..]) {
        return;
    }
    let orig: Vec<Comando> = v.drain(inicio..).collect();
    let mut abierto = false;
    let mut inicio_sub = 0usize;
    for c in orig {
        if !finito(&c) {
            continue;
        }
        match c {
            Comando::Mover(..) => {
                if abierto {
                    cerrar_o_quitar(v, inicio_sub);
                }
                inicio_sub = v.len();
                v.push(c);
                abierto = true;
            }
            Comando::Cerrar => {
                if abierto {
                    cerrar_o_quitar(v, inicio_sub);
                    abierto = false;
                }
            }
            _ => {
                if abierto {
                    v.push(c);
                }
            }
        }
    }
    if abierto {
        cerrar_o_quitar(v, inicio_sub);
    }
}

fn cerrar_o_quitar(v: &mut Vec<Comando>, inicio_sub: usize) {
    if v.len() - inicio_sub <= 1 {
        v.truncate(inicio_sub);
    } else {
        v.push(Comando::Cerrar);
    }
}

fn bien_formado(v: &[Comando]) -> bool {
    let mut abierto = false;
    let mut n = 0;
    for c in v {
        match c {
            Comando::Mover(..) => {
                if abierto {
                    return false;
                }
                abierto = true;
                n = 0;
            }
            Comando::Cerrar => {
                if !abierto || n == 0 {
                    return false;
                }
                abierto = false;
            }
            _ => {
                if !abierto {
                    return false;
                }
                n += 1;
            }
        }
    }
    !abierto
}

#[cfg(test)]
mod pruebas_internas {
    use super::*;

    #[test]
    fn normaliza_subcaminos() {
        let mut v = vec![
            Comando::Linea(1.0, 1.0),
            Comando::Mover(0.0, 0.0),
            Comando::Linea(1.0, 0.0),
            Comando::Mover(5.0, 5.0),
            Comando::Mover(0.0, 0.0),
            Comando::Linea(f32::NAN, 0.0),
            Comando::Linea(0.0, 1.0),
        ];
        normalizar(&mut v, 0);
        assert!(bien_formado(&v));
        assert_eq!(v.len(), 6);
    }

    fn es_send_sync<T: Send + Sync>() {}
    #[test]
    fn fuente_send_sync() {
        es_send_sync::<Fuente>();
    }
}
