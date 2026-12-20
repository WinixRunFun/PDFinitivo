//! Funciones tipo 4: operadores, oráculo y comparación masiva compilado/interpretado.

mod comun;

use comun::{oraculo, reescribir, Azar};
use pdfinitivo_funcion::{DefFuncion, Funcion, OpcionesCompilacion};

const ANCHO: f64 = 1e300;

fn def(codigo: &str, nin: usize, nout: usize) -> DefFuncion {
    DefFuncion::PostScript {
        dominio: (0..nin).flat_map(|_| [-ANCHO, ANCHO]).collect(),
        rango: (0..nout).flat_map(|_| [-ANCHO, ANCHO]).collect(),
        codigo: codigo.as_bytes().to_vec(),
    }
}

fn motores(d: &DefFuncion) -> [Funcion; 3] {
    [
        Funcion::compilar(d).unwrap(),
        Funcion::compilar_con(d, OpcionesCompilacion { sin_ciclos: true, ..Default::default() }).unwrap(),
        Funcion::compilar_con(d, OpcionesCompilacion { interpretar: true, ..Default::default() }).unwrap(),
    ]
}

/// Evalúa con los tres motores, comprueba que coinciden bit a bit y devuelve el resultado.
fn ev(codigo: &str, x: &[f64], nout: usize) -> Vec<f64> {
    // Al menos una entrada (el Domain no puede ser vacío); queda debajo en la pila.
    let x = if x.is_empty() { &[0.0][..] } else { x };
    let d = def(codigo, x.len(), nout);
    let fs = motores(&d);
    let mut r: Vec<Vec<f64>> = Vec::new();
    for f in &fs {
        let mut y = vec![f64::NAN; nout];
        f.evaluar(x, &mut y);
        r.push(y);
    }
    for k in 1..3 {
        assert!(r[0].iter().zip(&r[k]).all(|(a, b)| a.to_bits() == b.to_bits()), "{codigo}: {:?} vs {:?} (motor {k})", r[0], r[k]);
    }
    r.swap_remove(0)
}

fn uno(codigo: &str) -> f64 {
    ev(codigo, &[], 1)[0]
}

#[test]
fn aritmetica_y_enteros() {
    assert_eq!(uno("{ 3 4 add }"), 7.0);
    assert_eq!(uno("{ 2 3 sub }"), -1.0);
    assert_eq!(uno("{ 7 2 idiv }"), 3.0);
    assert_eq!(uno("{ -7 2 idiv }"), -3.0);
    assert_eq!(uno("{ -7 2 mod }"), -1.0);
    assert_eq!(uno("{ 7 -2 mod }"), 1.0);
    assert_eq!(uno("{ 1 4 bitshift }"), 16.0);
    assert_eq!(uno("{ 16 -2 bitshift }"), 4.0);
    assert_eq!(uno("{ -1 -28 bitshift }"), 15.0);
    assert_eq!(uno("{ 1 31 bitshift }"), i32::MIN as f64);
    assert_eq!(uno("{ 2147483647 1 add }"), 2147483648.0);
    assert_eq!(uno("{ 65536 65536 mul }"), 4294967296.0);
    assert_eq!(uno("{ -2147483648 neg }"), 2147483648.0);
    assert_eq!(uno("{ 5 3 and }"), 1.0);
    assert_eq!(uno("{ 5 3 or }"), 7.0);
    assert_eq!(uno("{ 5 3 xor }"), 6.0);
    assert_eq!(uno("{ 5 not }"), -6.0);
    assert_eq!(uno("{ 3.7 cvi }"), 3.0);
    assert_eq!(uno("{ -3.7 truncate }"), -3.0);
    assert_eq!(uno("{ -3.2 floor }"), -4.0);
    assert_eq!(uno("{ -3.2 ceiling }"), -3.0);
    assert_eq!(uno("{ 2.5 round }"), 3.0);
    assert_eq!(uno("{ -2.5 round }"), -2.0);
    assert_eq!(uno("{ 3 cvr 2 div }"), 1.5);
    assert_eq!(uno("{ 16#FF }"), 255.0);
    assert_eq!(uno("{ 2 10 exp }"), 1024.0);
    assert_eq!(uno("{ 100 log }"), 2.0);
    assert_eq!(uno("{ 1 ln }"), 0.0);
    assert_eq!(uno("{ 16 sqrt }"), 4.0);
    assert_eq!(uno("{ -4 abs }"), 4.0);
}

#[test]
fn trigonometria_en_grados() {
    assert!((uno("{ 30 sin }") - 0.5).abs() < 1e-15);
    assert_eq!(uno("{ 180 sin }"), 0.0);
    assert_eq!(uno("{ 90 cos }"), 0.0);
    assert!((uno("{ 60 cos }") - 0.5).abs() < 1e-15);
    assert_eq!(uno("{ 0 1 atan }"), 0.0);
    assert_eq!(uno("{ 1 0 atan }"), 90.0);
    assert_eq!(uno("{ -1 0 atan }"), 270.0);
    assert_eq!(uno("{ 0 -1 atan }"), 180.0);
    assert!((uno("{ -1 1 atan }") - 315.0).abs() < 1e-12);
}

#[test]
fn pila_y_condiciones() {
    assert_eq!(ev("{ 1 2 3 3 1 roll }", &[], 3), vec![3.0, 1.0, 2.0]);
    assert_eq!(ev("{ 1 2 3 3 -1 roll }", &[], 3), vec![2.0, 3.0, 1.0]);
    assert_eq!(ev("{ 1 2 3 2 copy }", &[], 5), vec![1.0, 2.0, 3.0, 2.0, 3.0]);
    assert_eq!(ev("{ 1 2 3 2 index }", &[], 4), vec![1.0, 2.0, 3.0, 1.0]);
    assert_eq!(ev("{ 1 2 exch dup pop }", &[], 2), vec![2.0, 1.0]);
    assert_eq!(uno("{ true { 1 } { 2 } ifelse }"), 1.0);
    assert_eq!(uno("{ 1 2 lt { 5 } { 6 } ifelse }"), 5.0);
    assert_eq!(uno("{ 1 1.0 eq { 7 } { 8 } ifelse }"), 7.0);
    assert_eq!(uno("{ 1 true eq { 7 } { 8 } ifelse }"), 8.0);
    assert_eq!(uno("{ true false xor { 1 } { 0 } ifelse }"), 1.0);
    assert_eq!(uno("{ 3 2 ge 2 2 le and 1 2 gt not and { 1 } { 0 } ifelse }"), 1.0);
    assert_eq!(uno("{ 4 1 2 ne { 1 add } if }"), 5.0);
    assert_eq!(ev("{ add }", &[1.0, 2.0], 1), vec![3.0]);
    assert_eq!(ev("{ % comentario\n exch sub }", &[1.0, 2.0], 1), vec![1.0]);
}

#[test]
fn errores_dan_ceros_recortados() {
    // División por cero, raíz negativa, pila vacía, tipo, salida booleana, salidas de menos.
    for c in ["{ 1 0 div }", "{ -1 sqrt }", "{ pop }", "{ 1 true add }", "{ 1 2 eq }", "{ }", "{ 0 ln }", "{ 5 0 idiv }", "{ 0 0 atan }"] {
        assert_eq!(uno(c), 0.0, "{c}");
    }
    // Error solo en la rama que se toma.
    assert_eq!(ev("{ dup 0 gt { 1 exch div } { pop 9 } ifelse }", &[2.0], 1), vec![0.5]);
    assert_eq!(ev("{ dup 0 gt { 1 exch div } { pop 9 } ifelse }", &[0.0], 1), vec![9.0]);
    assert_eq!(ev("{ dup 0 ge { 1 exch div } if }", &[0.0], 1), vec![0.0]);
    // Recorte al rango con error: el cero se recorta.
    let d = DefFuncion::PostScript { dominio: vec![0.0, 1.0], rango: vec![0.25, 1.0], codigo: b"{ 0 div }".to_vec() };
    for f in motores(&d) {
        let mut y = [9.0];
        f.evaluar(&[0.5], &mut y);
        assert_eq!(y[0], 0.25);
    }
}

#[test]
fn dominio_y_rango() {
    let d = DefFuncion::PostScript { dominio: vec![0.0, 1.0, -1.0, 1.0], rango: vec![0.0, 0.5], codigo: b"{ add }".to_vec() };
    for f in motores(&d) {
        let mut y = [0.0];
        f.evaluar(&[5.0, -0.25], &mut y);
        assert_eq!(y[0], 0.5);
        f.evaluar(&[-5.0, -0.25], &mut y);
        assert_eq!(y[0], 0.0);
        f.evaluar(&[0.25, 0.0], &mut y);
        assert_eq!(y[0], 0.25);
    }
}

#[test]
fn sintaxis_incorrecta() {
    for c in ["{ 1 2 foo }", "{ 1 2 add", "1 2 add }", "{ {1} }", "{ 1 if }", "{ (a) }"] {
        assert!(Funcion::compilar(&def(c, 0, 1)).is_err(), "{c}");
    }
}

/// Fuerza bruta en Rust del oráculo, para cruzar con la referencia numpy.
fn mandelbrot(cr: f64, ci: f64, iter: u32) -> [f64; 3] {
    let (mut zr, mut zi, mut n) = (0.0f64, 0.0f64, 0u32);
    while n < iter && zr * zr + zi * zi < 4.0 {
        let r = zr * zr - zi * zi + cr;
        zi = zr * zi * 2.0 + ci;
        zr = r;
        n += 1;
    }
    if n >= iter {
        return [0.0; 3];
    }
    let q = (n as f64).sqrt() * 40.0;
    [0.0, 50.0, 110.0].map(|d| ((q + d).to_radians().sin() + 1.0) / 2.0)
}

#[test]
fn oraculo_pequeno() {
    for (iter, semilla) in [(300usize, 1u64), (1000, 7)] {
        let codigo = oraculo(iter, semilla);
        let d = DefFuncion::PostScript { dominio: vec![-2.1, 0.7, -1.4, 1.4], rango: vec![0.0, 1.0, 0.0, 1.0, 0.0, 1.0], codigo: codigo.into_bytes() };
        let [fc, fb, fi] = motores(&d);
        let diag = fc.diagnostico();
        assert!(diag.contains(&format!("[(1, {})]", iter - 1)), "{diag}");
        assert!(diag.contains("[(true, 1, 2)]"), "{diag}");
        let n = 60;
        let mut xs = Vec::new();
        for j in 0..n {
            for i in 0..n {
                xs.push(-2.1 + (i as f64 + 0.5) * 2.8 / n as f64);
                xs.push(1.4 - (j as f64 + 0.5) * 2.8 / n as f64);
            }
        }
        let np = n * n;
        let (mut yc, mut yb) = (vec![0.0; 3 * np], vec![0.0; 3 * np]);
        fc.evaluar_lote(&xs, &mut yc, np);
        fb.evaluar_lote(&xs, &mut yb, np);
        assert!(yc.iter().zip(&yb).all(|(a, b)| a.to_bits() == b.to_bits()));
        let mut y = [0.0; 3];
        for p in (0..np).step_by(7) {
            fi.evaluar(&xs[2 * p..2 * p + 2], &mut y);
            assert_eq!(&y[..], &yc[3 * p..3 * p + 3], "punto {p}");
            let r = mandelbrot(xs[2 * p], xs[2 * p + 1], iter as u32);
            for k in 0..3 {
                assert!((r[k] - y[k]).abs() < 1e-9, "punto {p}: {r:?} vs {y:?}");
            }
        }
    }
}

// ------------------------------------------------------------------ programas aleatorios

struct Gen<'a> {
    r: &'a mut Azar,
    t: Vec<String>,
    prof: usize,
}

impl Gen<'_> {
    fn p(&mut self, s: impl Into<String>) {
        self.t.push(s.into());
    }

    fn numero(&mut self) -> String {
        match self.r.rango(0, 4) {
            0 => self.r.rango(-5, 5).to_string(),
            1 => format!("{:.3}", self.r.real() * 4.0 - 2.0),
            2 => self.r.rango(0, 3).to_string(),
            3 => format!("{}", self.r.rango(-100, 100)),
            _ => format!("{:.1}", self.r.real() * 2.0),
        }
    }

    fn empujar(&mut self) {
        let n = self.numero();
        self.p(n);
        self.prof += 1;
    }

    /// Una operación válida para la profundidad actual.
    fn op(&mut self, permitir_indice_hasta: usize) {
        if self.prof == 0 || self.r.si(0.15) {
            self.empujar();
            return;
        }
        let d = self.prof;
        let tope = permitir_indice_hasta.min(d);
        loop {
            let k = self.r.rango(0, 12);
            match k {
                0..=3 if d >= 2 => {
                    let o = *self.r.elegir(&["add", "sub", "mul", "mul", "add", "div", "idiv", "mod", "exp", "atan", "bitshift", "and", "or", "xor", "min"]);
                    let o = if o == "min" { "sub" } else { o };
                    self.p(o);
                    self.prof -= 1;
                }
                4 | 5 => {
                    let o = *self.r.elegir(&["neg", "abs", "sqrt", "sin", "cos", "ln", "log", "floor", "ceiling", "round", "truncate", "cvi", "cvr", "not"]);
                    self.p(o);
                }
                6 => {
                    self.p("dup");
                    self.prof += 1;
                }
                7 if d >= 2 => self.p("exch"),
                8 if d >= 2 => {
                    self.p("pop");
                    self.prof -= 1;
                }
                9 if tope >= 1 => {
                    let i = self.r.rango(0, tope as i64 - 1);
                    self.p(i.to_string());
                    self.p("index");
                    self.prof += 1;
                }
                10 if tope >= 1 => {
                    let n = self.r.rango(1, tope.min(3) as i64);
                    self.p(n.to_string());
                    self.p("copy");
                    self.prof += n as usize;
                }
                11 if tope >= 2 => {
                    let n = self.r.rango(2, tope as i64);
                    let j = self.r.rango(-n, n);
                    self.p(n.to_string());
                    self.p(j.to_string());
                    self.p("roll");
                }
                12 if d >= 1 => {
                    // Normalización suave: mantiene los valores acotados.
                    let m = self.r.rango(2, 50);
                    self.p(format!("{m} mod"));
                }
                _ => continue,
            }
            return;
        }
    }

    fn ajustar(&mut self, d: usize) {
        while self.prof > d {
            self.p("pop");
            self.prof -= 1;
        }
        while self.prof < d {
            self.empujar();
        }
    }

    /// Condición booleana sobre la pila (deja la profundidad igual).
    fn condicion(&mut self, alcance: usize) {
        let i = self.r.rango(0, alcance.min(self.prof) as i64 - 1);
        self.p(format!("{i} index"));
        let n = self.numero();
        self.p(n);
        let c = *self.r.elegir(&["lt", "le", "gt", "ge", "eq", "ne"]);
        self.p(c);
        if self.r.si(0.2) {
            self.p("true and");
        }
    }

    fn cuerpo(&mut self, n: usize, alcance: usize) {
        let d = self.prof;
        for _ in 0..n {
            let a = alcance + (self.prof - d.min(self.prof));
            self.op(a);
        }
        self.ajustar(d);
    }

    fn condicional(&mut self, n: usize, alcance: usize) {
        if self.prof == 0 {
            self.empujar();
        }
        self.condicion(alcance);
        let d = self.prof;
        self.p("{");
        self.cuerpo(n, alcance);
        self.p("}");
        if self.r.si(0.4) {
            self.prof = d;
            self.p("{");
            self.cuerpo(n, alcance);
            self.p("}");
            self.p("ifelse");
        } else {
            self.p("if");
        }
    }
}

/// Programa aleatorio: (código, entradas, salidas).
fn programa(r: &mut Azar) -> (String, usize, usize) {
    let nin = r.rango(1, 3) as usize;
    let nout = r.rango(1, 3) as usize;
    let mut g = Gen { r, t: vec!["{".into()], prof: nin };
    if g.r.si(0.35) {
        // Recto, con condicionales.
        for _ in 0..g.r.rango(3, 30) {
            if g.r.si(0.15) {
                let n = g.r.rango(1, 6) as usize;
                let p = g.prof;
                g.condicional(n, p.max(1));
            } else {
                let p = g.prof;
                g.op(p);
            }
        }
    } else {
        // Paso repetido: bucle con guardia, contador opcional y dinámica entera o real.
        let d = g.r.rango(2, 5) as usize;
        g.ajustar(d);
        let contador = g.r.si(0.6);
        let mut paso = Gen { r: g.r, t: Vec::new(), prof: d };
        let alcance = if contador { d - 1 } else { d };
        if paso.r.si(0.8) {
            paso.condicion(alcance);
            paso.p("{");
        }
        let con_guardia = paso.t.last().map(|s| s == "{").unwrap_or(false);
        if contador {
            paso.p(format!("{d} -1 roll 1 add {d} 1 roll"));
        }
        match paso.r.rango(0, 2) {
            0 => {
                // Dinámica entera: x ← (a·x + b) mod m  (ciclos cortos).
                let (a, b, m) = (paso.r.rango(2, 9), paso.r.rango(1, 9), paso.r.rango(5, 97));
                paso.p(format!("{a} mul {b} add {m} mod"));
                if paso.r.si(0.5) {
                    paso.p("exch 2 copy add 7 mod exch pop exch");
                }
            }
            1 => {
                // Contracción real: converge a un punto fijo o a un ciclo.
                let a = paso.r.real() * 1.8 - 0.9;
                paso.p(format!("dup mul {a:.4} add"));
            }
            _ => {
                let n = paso.r.rango(1, 8) as usize;
                paso.cuerpo(n, alcance);
            }
        }
        if con_guardia {
            paso.p("}");
            paso.p("if");
        }
        let texto = paso.t.join(" ");
        let reps = g.r.rango(2, 300);
        let variantes: Vec<String> = (0..g.r.rango(1, 4)).map(|_| reescribir(&texto, g.r, 0.35)).collect();
        for _ in 0..reps {
            let v = g.r.elegir(&variantes).clone();
            g.p(v);
        }
        for _ in 0..g.r.rango(0, 6) {
            let p = g.prof;
            g.op(p);
        }
    }
    g.ajustar(g.prof.max(nout));
    if g.r.si(0.1) {
        g.p("pop");
    }
    g.p("}");
    (g.t.join(" "), nin, nout)
}

#[test]
fn compilado_igual_que_interpretado() {
    let mut r = Azar(0xC0FFEE);
    let mut con_bucle = 0;
    let mut interpretados = 0;
    let mut con_contador = 0;
    let mut con_guardia = 0;
    let programas = 20000;
    for np in 0..programas {
        let (codigo, nin, nout) = programa(&mut r);
        let d = DefFuncion::PostScript {
            dominio: (0..nin).flat_map(|_| [-3.0, 3.0]).collect(),
            rango: (0..nout).flat_map(|_| [-ANCHO, ANCHO]).collect(),
            codigo: codigo.clone().into_bytes(),
        };
        let fs = motores(&d);
        let diag = fs[0].diagnostico();
        if diag.contains("reps) [(") {
            con_bucle += 1;
        }
        if diag.contains("(true, 1,") || diag.contains("(false, 1,") {
            con_contador += 1;
        }
        if diag.contains("[(true,") {
            con_guardia += 1;
        }
        if diag == "interpretado" {
            interpretados += 1;
        }
        let n = 37;
        let xs: Vec<f64> = (0..n * nin)
            .map(|i| match i % 11 {
                0 => 0.0,
                1 => 3.0,
                2 => -3.0,
                3 => r.rango(-3, 3) as f64,
                _ => r.real() * 6.0 - 3.0,
            })
            .collect();
        let mut ys: Vec<Vec<f64>> = Vec::new();
        for f in &fs {
            let mut y = vec![0.0; n * nout];
            f.evaluar_lote(&xs, &mut y, n);
            ys.push(y);
        }
        for k in 1..3 {
            for p in 0..n * nout {
                assert!(
                    ys[0][p].to_bits() == ys[k][p].to_bits(),
                    "programa {np}, motor {k}, punto {}: {} vs {}\n{diag}\n{codigo}\nentrada {:?}",
                    p / nout,
                    ys[0][p],
                    ys[k][p],
                    &xs[(p / nout) * nin..(p / nout + 1) * nin]
                );
            }
        }
        // Un punto suelto con evaluar() también coincide con el lote.
        let mut y = vec![0.0; nout];
        fs[0].evaluar(&xs[..nin], &mut y);
        assert!(y.iter().zip(&ys[0][..nout]).all(|(a, b)| a.to_bits() == b.to_bits()));
    }
    eprintln!("{programas} programas, {con_bucle} con bucles ({con_guardia} con guardia, {con_contador} con contador), {interpretados} interpretados");
    assert!(con_bucle > programas / 3);
}

#[test]
fn reserva_interpretada_si_la_pila_es_dinamica() {
    // Rama que cambia la profundidad e índice calculado: no compilables.
    for (c, x, esperado) in [
        ("{ dup 0 gt { 1 2 } if add }", 1.0, 3.0),
        ("{ dup 0 gt { 1 2 } if add }", -1.0, 0.0), // pila insuficiente: error
        ("{ 10 20 30 3 index cvi index }", 1.0, 20.0),
    ] {
        let d = def(c, 1, 1);
        let f = Funcion::compilar(&d).unwrap();
        assert_eq!(f.diagnostico(), "interpretado", "{c}");
        let mut y = [0.0];
        f.evaluar(&[x], &mut y);
        assert_eq!(y[0], esperado, "{c} con {x}");
    }
}

fn repetir(ini: &str, paso: &str, n: usize, fin: &str) -> String {
    let mut s = String::with_capacity(paso.len() * n + 64);
    s += "{ ";
    s += ini;
    s += " ";
    for _ in 0..n {
        s += paso;
        s += " ";
    }
    s += fin;
    s += " }";
    s
}

#[test]
fn ciclos_largos_con_contador() {
    // x ← (3x + 1) mod 7 con contador: ciclo corto, 200.000 vueltas que se saltan.
    let n = 200_000;
    let c = repetir("0", "1 index 0 ge { exch 3 mul 1 add 7 mod exch 1 add } if", n, "");
    let d = def(&c, 1, 2);
    let [fc, fb, fi] = motores(&d);
    assert!(fc.diagnostico().contains("[(true, 1, 1)]"), "{}", fc.diagnostico());
    let xs: Vec<f64> = (0..50).map(|i| (i % 7) as f64).collect();
    let (mut a, mut b) = (vec![0.0; 100], vec![0.0; 100]);
    fc.evaluar_lote(&xs, &mut a, 50);
    fb.evaluar_lote(&xs, &mut b, 50);
    assert_eq!(a, b);
    let mut y = [0.0; 2];
    for p in 0..5 {
        fi.evaluar(&xs[p..p + 1], &mut y);
        assert_eq!(&y[..], &a[2 * p..2 * p + 2]);
        assert_eq!(y[1], n as f64);
    }
}

#[test]
fn contador_no_entero_no_salta() {
    // Contador de 0.1 en 0.1: la forma cerrada no es exacta, hay que sumar una a una.
    let n = 5000;
    let c = repetir("0", "1 index 0 ge { exch 0.5 mul exch 0.1 add } if", n, "");
    let d = def(&c, 1, 2);
    let [fc, _, fi] = motores(&d);
    let mut a = [0.0; 2];
    let mut b = [0.0; 2];
    fc.evaluar(&[3.0], &mut a);
    fi.evaluar(&[3.0], &mut b);
    assert_eq!(a, b);
    let mut s = 0.0f64;
    for _ in 0..n {
        s += 0.1;
    }
    assert_eq!(a[1], s);
}

#[test]
fn punto_fijo_sale_antes() {
    // La guardia deja de cumplirse: el estado ya no cambia (punto fijo).
    let c = repetir("", "dup 100 lt { 2 mul } if", 1000, "");
    let d = def(&c, 1, 1);
    let [fc, fb, fi] = motores(&d);
    for x in [0.0, 1.0, 3.0, 150.0, -2.0] {
        let mut y = [[0.0]; 3];
        fc.evaluar(&[x], &mut y[0]);
        fb.evaluar(&[x], &mut y[1]);
        fi.evaluar(&[x], &mut y[2]);
        assert!(y[0] == y[1] && y[1] == y[2], "{x}: {y:?}");
    }
}

#[test]
fn periodo_de_varios_bloques() {
    // Dos pasos distintos alternados: bucle de periodo 2.
    let p = "dup 0 gt { 1 sub } if dup 50 lt { 3 add } if";
    let c = repetir("", p, 400, "");
    let d = def(&c, 1, 1);
    let [fc, fb, fi] = motores(&d);
    assert!(fc.diagnostico().contains("(2, 400)"), "{}", fc.diagnostico());
    for x in [-5.0, 0.0, 7.0, 49.5, 1000.0] {
        let mut y = [[0.0]; 3];
        fc.evaluar(&[x], &mut y[0]);
        fb.evaluar(&[x], &mut y[1]);
        fi.evaluar(&[x], &mut y[2]);
        assert!(y[0] == y[1] && y[1] == y[2], "{x}: {y:?}");
    }
}

#[test]
fn pila_desbordada_es_error() {
    // Cada `copy` duplica la pila: con 2^k elementos pasa del límite.
    let mut c = String::from("{ 1 ");
    for k in 0..12 {
        c += &format!("{} copy ", 1 << k);
    }
    c += "}";
    assert_eq!(uno(&c), 0.0);
    // Por debajo del límite, bien.
    assert_eq!(uno("{ 1 1 copy 2 copy 4 copy 8 copy add }"), 2.0);
}

#[test]
fn ciclos_con_contador_condicional() {
    // Dos `if` por vuelta: el contador solo avanza si se cumple el primero, y el segundo se
    // ejecuta siempre (la forma del firmamento). Hay ciclos, puntos fijos y órbitas que salen.
    let n = 30_000;
    let paso = "1 index 90 lt { exch 3 mul 1 add 100 mod exch 1 add } if \
                1 index 77 eq { exch pop 95 exch } if";
    let c = repetir("0", paso, n, "");
    let d = def(&c, 1, 2);
    let [fc, fb, fi] = motores(&d);
    let xs: Vec<f64> = (0..300).map(|i| i as f64 * 0.5).collect();
    let (mut a, mut b, mut e) = (vec![0.0; 600], vec![0.0; 600], vec![0.0; 600]);
    fc.evaluar_lote(&xs, &mut a, 300);
    fb.evaluar_lote(&xs, &mut b, 300);
    fi.evaluar_lote(&xs, &mut e, 300);
    assert_eq!(a, b);
    assert_eq!(a, e);
    // Con incrementos distintos según el estado, y alguno negativo, por periodo.
    let paso = "exch 3 mul 1 add 7 mod exch 1 index 2 gt { 5 add } { 1 index 1 eq { 2 sub } if } ifelse";
    let c = repetir("0", paso, n, "");
    let d = def(&c, 1, 2);
    let [fc, fb, _] = motores(&d);
    fc.evaluar_lote(&xs, &mut a, 300);
    fb.evaluar_lote(&xs, &mut b, 300);
    assert_eq!(a, b);
    // El núcleo no incluye al contador.
    assert!(fc.diagnostico().contains("1)]"), "{}", fc.diagnostico());
    // Incremento no entero: no se adelanta, pero el resultado es el mismo.
    let c = repetir("0", "1 index 90 lt { exch 3 mul 1 add 100 mod exch 0.1 add } if 1 index 77 eq { exch pop 95 exch } if", 3000, "");
    let d = def(&c, 1, 2);
    let [fc, fb, _] = motores(&d);
    fc.evaluar_lote(&xs, &mut a, 300);
    fb.evaluar_lote(&xs, &mut b, 300);
    assert_eq!(a, b);
}

/// Enteros pequeños: el compilador los lleva en `f32` y tiene que dar lo mismo que el intérprete.
#[test]
fn enteros_en_carril_estrecho() {
    let mut r = Azar(0xFE15_7E1);
    let mut estrechos = 0;
    for p in [1, 2, 3, 4, 5, 7, 8, 9, 97, 255, 256, 4093, 65521, 1 << 20, 8388593, 16777216, 16777217, 1 << 30] {
        for rondas in [1usize, 3, 40] {
            // Red de Feistel sobre las coordenadas truncadas, escrita de varias formas.
            let mut c = String::from("{ cvi exch cvi exch\n");
            for _ in 0..rondas {
                let k = r.rango(0, 5000);
                c += match r.rango(0, 3) {
                    0 => format!("dup dup mul {k} add 3 -1 roll add {p} mod\n"),
                    1 => format!("1 copy 0 index {k} exch 3 1 roll mul add 3 2 roll exch add {p} mod\n"),
                    2 => format!("dup neg abs dup mul 3 -1 roll {k} neg sub add {p} mod\n"),
                    _ => format!("dup dup {k} lt {{ dup mul }} {{ 2 mul {k} sub }} ifelse 3 -1 roll add {p} mod\n"),
                }
                .as_str();
            }
            c += "2 copy lt { exch } if 4092 div exch 7 mod }";
            let d = DefFuncion::PostScript {
                // Con negativos el resto no entra en el carril estrecho; sin ellos, sí.
                dominio: if rondas == 3 { vec![-5.0, 1000.0, 0.0, 4095.5] } else { vec![0.0, 1000.0, 0.0, 4095.5] },
                rango: vec![-ANCHO, ANCHO, -ANCHO, ANCHO],
                codigo: c.clone().into_bytes(),
            };
            let fs = motores(&d);
            estrechos += fs[0].diagnostico().contains("estrechas") as usize;
            let n = 3000;
            let xs: Vec<f64> = (0..n * 2)
                .map(|i| match i % 7 {
                    0 => r.rango(-5, 1000) as f64,
                    1 => r.rango(0, 4095) as f64,
                    2 => -0.3,
                    _ => r.real() * 1200.0 - 100.0,
                })
                .collect();
            let mut ys: Vec<Vec<f64>> = Vec::new();
            for f in &fs {
                let mut y = vec![0.0; n * 2];
                f.evaluar_lote(&xs, &mut y, n);
                ys.push(y);
            }
            for k in 1..3 {
                for q in 0..n * 2 {
                    assert!(ys[0][q].to_bits() == ys[k][q].to_bits(), "p={p}, motor {k}, punto {}: {} vs {}\n{c}\nentrada {:?}", q / 2, ys[0][q], ys[k][q], &xs[(q / 2) * 2..(q / 2) * 2 + 2]);
                }
            }
        }
    }
    assert!(estrechos >= 12, "solo {estrechos} programas usaron el carril estrecho");
}
