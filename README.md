# PDFinitivo

Un motor que dibuja PDF, escrito desde cero en Rust. No usa MuPDF, PDFium ni ninguna otra librería: la descompresión, las fuentes, las funciones PostScript y el rasterizador están en este repo.

Lo hicimos para la [PDF arena](https://github.com/devruso-php-caca/pdf-arena), una competición de lectores de PDFs hechos por autistas de X tech España. Los PDF de prueba son válidos pero absurdos: un millón de páginas, 36 millones de triángulos, una imagen de 46.341 × 46.341 píxeles.

## Uso

Hace falta Rust.

```sh
cargo build --release
./target/release/pdfinitivo-arena documento.pdf 1000 salida 1 2
```

Eso dibuja las páginas 1 y 2 con el lado mayor a 1000 píxeles y las guarda en `salida_p1.ppm` y `salida_p2.ppm`.

Usa todos los núcleos. Para limitarlo, pon el número de hilos en la variable `PDFINITIVO_HILOS`.

## Qué tal va

Lo que tarda en dibujar cada página de la arena a 1000 píxeles, en un Ryzen 7 9800X3D:

| PDF | Tiempo | Memoria | Error |
|---|---:|---:|---:|
| fractal | 0,06 s | 112 MB | |
| gigapixel | 3,04 s | 4327 MB | |
| abismo | 1,50 s | 2119 MB | |
| malla | 0,24 s | 520 MB | |
| infinito, página 1 | 0,03 s | 146 MB | |
| infinito, página 982.335 | 0,41 s | 708 MB | |
| infinito, página 999.999 | 0,42 s | 693 MB | |
| babel, página 1 | 0,04 s | 33 MB | 3,26 |
| babel, página 2 | 0,10 s | 113 MB | 2,19 |
| oraculo | 0,11 s | 33 MB | 0,04 |
| guiones | 0,06 s | 27 MB | 2,58 |
| ovillo | 0,33 s | 195 MB | 0,61 |

El error es la diferencia media por píxel, de 0 a 255, con la solución que calcula la propia arena. Solo existe para cuatro de los PDF. Las medidas son nuestras, no de la arena.

## Qué no hace

- Imágenes JPEG 2000, JBIG2 y JPEG progresivo: salen como un rectángulo gris.
- PDF cifrados: no los abre.
- Anotaciones y formularios: no los dibuja.
- Mac: compila, pero todavía no lo hemos ejecutado en uno. En Windows y en Linux sí, también con procesador ARM.

Para leer PDF normales, hoy te irá mejor cualquier otro lector.

## Licencia

MIT. Las fuentes y tablas de terceros tienen la suya, en [LICENCIAS.txt](pdfinitivo-fuentes/datos/LICENCIAS.txt).
