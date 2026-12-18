//! Modelo de objetos PDF. Barato de clonar: los contenedores van en `Arc`.

use std::fmt;
use std::sync::Arc;

/// Nombre PDF (sin la barra). Los cortos van en línea, sin reservar memoria.
#[derive(Clone)]
pub enum Nombre {
    Corto(u8, [u8; 22]),
    Largo(Arc<[u8]>),
}

impl Nombre {
    pub fn nuevo(b: &[u8]) -> Nombre {
        if b.len() <= 22 {
            let mut a = [0u8; 22];
            a[..b.len()].copy_from_slice(b);
            Nombre::Corto(b.len() as u8, a)
        } else {
            Nombre::Largo(Arc::from(b))
        }
    }
    #[inline]
    pub fn bytes(&self) -> &[u8] {
        match self {
            Nombre::Corto(n, a) => &a[..*n as usize],
            Nombre::Largo(a) => a,
        }
    }
    pub fn texto(&self) -> String {
        String::from_utf8_lossy(self.bytes()).into_owned()
    }
}

impl PartialEq for Nombre {
    fn eq(&self, o: &Nombre) -> bool {
        self.bytes() == o.bytes()
    }
}
impl Eq for Nombre {}
impl std::hash::Hash for Nombre {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.bytes().hash(h)
    }
}
impl PartialEq<[u8]> for Nombre {
    fn eq(&self, o: &[u8]) -> bool {
        self.bytes() == o
    }
}
impl fmt::Debug for Nombre {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "/{}", String::from_utf8_lossy(self.bytes()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Ref {
    pub num: u32,
    pub gen: u16,
}

#[derive(Clone, Default)]
pub struct Dic(pub Arc<Vec<(Nombre, Objeto)>>);

impl Dic {
    pub fn nuevo(v: Vec<(Nombre, Objeto)>) -> Dic {
        Dic(Arc::new(v))
    }
    #[inline]
    pub fn get(&self, k: &[u8]) -> Option<&Objeto> {
        self.0.iter().find(|(n, _)| n.bytes() == k).map(|(_, v)| v)
    }
    pub fn contiene(&self, k: &[u8]) -> bool {
        self.get(k).is_some()
    }
    pub fn iter(&self) -> impl Iterator<Item = &(Nombre, Objeto)> {
        self.0.iter()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// ¿Es /Type igual a `t`?
    pub fn es_tipo(&self, t: &[u8]) -> bool {
        matches!(self.get(b"Type"), Some(Objeto::Nombre(n)) if n.bytes() == t)
    }
    pub fn ptr_id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
}

impl fmt::Debug for Dic {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "<<")?;
        for (k, v) in self.0.iter() {
            write!(f, " {:?} {:?}", k, v)?;
        }
        write!(f, " >>")
    }
}

/// Stream: diccionario y dónde están sus bytes crudos (en el fichero o propios, si vino de otra parte).
pub struct Stream {
    pub dic: Dic,
    pub datos: Datos,
    /// Objeto del que viene (para cachés), si lo sabemos.
    pub origen: Option<Ref>,
}

pub enum Datos {
    Fichero { ini: usize, len: usize },
    Propios(Vec<u8>),
}

impl fmt::Debug for Stream {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "stream{:?}", self.dic)
    }
}

#[derive(Clone)]
pub enum Objeto {
    Nulo,
    Bool(bool),
    Entero(i64),
    Real(f64),
    Cadena(Arc<[u8]>),
    Nombre(Nombre),
    Lista(Arc<Vec<Objeto>>),
    Dic(Dic),
    Ref(Ref),
    Stream(Arc<Stream>),
}

pub static NULO: Objeto = Objeto::Nulo;

impl Objeto {
    #[inline]
    pub fn num(&self) -> Option<f64> {
        match *self {
            Objeto::Entero(i) => Some(i as f64),
            Objeto::Real(r) => Some(r),
            _ => None,
        }
    }
    #[inline]
    pub fn entero(&self) -> Option<i64> {
        match *self {
            Objeto::Entero(i) => Some(i),
            Objeto::Real(r) if r.is_finite() => Some(r as i64),
            _ => None,
        }
    }
    pub fn nombre(&self) -> Option<&[u8]> {
        match self {
            Objeto::Nombre(n) => Some(n.bytes()),
            _ => None,
        }
    }
    pub fn es_nombre(&self, n: &[u8]) -> bool {
        self.nombre() == Some(n)
    }
    pub fn dic(&self) -> Option<&Dic> {
        match self {
            Objeto::Dic(d) => Some(d),
            Objeto::Stream(s) => Some(&s.dic),
            _ => None,
        }
    }
    pub fn lista(&self) -> Option<&[Objeto]> {
        match self {
            Objeto::Lista(l) => Some(l),
            _ => None,
        }
    }
    pub fn stream(&self) -> Option<&Arc<Stream>> {
        match self {
            Objeto::Stream(s) => Some(s),
            _ => None,
        }
    }
    pub fn cadena(&self) -> Option<&[u8]> {
        match self {
            Objeto::Cadena(c) => Some(c),
            _ => None,
        }
    }
    pub fn bool(&self) -> Option<bool> {
        match *self {
            Objeto::Bool(b) => Some(b),
            _ => None,
        }
    }
    pub fn referencia(&self) -> Option<Ref> {
        match *self {
            Objeto::Ref(r) => Some(r),
            _ => None,
        }
    }
    pub fn es_nulo(&self) -> bool {
        matches!(self, Objeto::Nulo)
    }
}

impl fmt::Debug for Objeto {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Objeto::Nulo => write!(f, "null"),
            Objeto::Bool(b) => write!(f, "{}", b),
            Objeto::Entero(i) => write!(f, "{}", i),
            Objeto::Real(r) => write!(f, "{}", r),
            Objeto::Cadena(c) => write!(f, "({})", String::from_utf8_lossy(c)),
            Objeto::Nombre(n) => write!(f, "{:?}", n),
            Objeto::Lista(l) => {
                write!(f, "[")?;
                for o in l.iter() {
                    write!(f, " {:?}", o)?;
                }
                write!(f, " ]")
            }
            Objeto::Dic(d) => write!(f, "{:?}", d),
            Objeto::Ref(r) => write!(f, "{} {} R", r.num, r.gen),
            Objeto::Stream(s) => write!(f, "{:?}", s),
        }
    }
}
