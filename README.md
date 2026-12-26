# ReadIT

Lector de PDF escrito desde cero en Rust, pensado para un rendimiento muy alto
en Windows y Linux.

> Estado: **M6 — hecho**. La ventana abre un PDF, muestra su texto y sus imágenes,
> y se maneja con el teclado o con el ratón, con miniaturas, índice, enlaces,
> búsqueda, copia de texto y pantalla completa. Abre archivos con contraseña, y
> guarda copias cifradas o firmadas.
> Próximo: M7, que no falte nada en la página ([plan](docs/M7.md)).

## Arquitectura

| Crate | Qué hace |
|---|---|
| `crates/readit-core` | El PDF en sí: lexer, objetos, tabla `xref`, streams y filtros. No sabe nada de ventanas ni gráficos. |
| `crates/readit-render` | Interpreta el contenido de las páginas, genera una lista de dibujo y la rasteriza a través de un *trait* intercambiable. |
| `crates/readit-sign` | Firma con el certificado de una persona, desde un archivo o una tarjeta como el DNIe. |
| `crates/readit-cli` | Herramienta de terminal `readit`: información, volcado de objetos, página → PNG. |
| `crates/readit-app` | El visor de escritorio (egui + wgpu). |

Escribimos nosotros el análisis del PDF y el intérprete de páginas. Para
rasterizar, leer fuentes y decodificar imágenes usamos crates especializados,
detrás de interfaces que permiten sustituirlos. Uno de ellos lleva cambios y está en
[`vendor`](vendor/README.md).

## Hitos

| Hito | Objetivo |
|---|---|
| M0 | Preparación: workspace, CI, licencia, herramientas de calidad |
| M1 | Leer la estructura de un PDF (`readit info`) |
| M2 | Trazados y rellenos rasterizados a PNG |
| M3 | Ventana con egui: desplazamiento y zoom |
| M4 | Texto y fuentes incrustadas |
| M5 | Imágenes |
| M6 | Rendimiento: paralelismo, caché, memoria, medidas ([los mosaicos no hicieron falta](docs/M6.md)) |
| M7 | Degradados, patrones y máscaras ([plan](docs/M7.md)) |

## Pendiente

- **PDF con contraseña:** `readit`, en la terminal, no la pide: solo abre los que
  no la necesitan. No se leen los cifrados con un certificado. Los permisos
  (no imprimir, no copiar) no se aplican.
- **Firmas:** el DNIe solo se ha probado con una tarjeta simulada. No se usan los
  certificados instalados en Windows o en el navegador: hay que exportarlos a un
  archivo `.p12` o `.pfx`. La firma no lleva sello de tiempo, y la ventana no
  comprueba las firmas que ya tiene un archivo.
- **Formularios:** no se pueden rellenar, y no se ven los campos que no traen su
  propio dibujo.
- **Dibujo:** patrones, degradados y máscaras ([M7](docs/M7.md)); `readit render` avisa si
  faltan en una página. Los colores de imprenta son los de una prensa corriente, sin mirar el
  perfil ICC del archivo. No se usan las funciones de transferencia, y un grupo con
  mezclas dentro se mezcla aparte aunque debiera hacerlo con el fondo.
- **Capas:** las que solo se ven en pantalla o al imprimir (`/Usage`).
- **Ventana:** recordar la página donde se dejó cada archivo.
- **Páginas trampa:** hay topes de trabajo y de memoria, pero una hecha a propósito
  con millones de letras o líneas aún puede tardar más de 10 s y ocupar 1 GB o más
  ([M6](docs/M6.md)).
- **Zoom:** al acercar, a veces la página se desliza sola unos píxeles durante un
  segundo.
- **Filtros:** Brotli.
- **Imágenes:** `/Matte` (bordes ya
  mezclados con un fondo) y `/Interpolate` (siempre decide ReadIT).
- **Fuentes que no vienen en el archivo:** se usa una parecida de las 14 básicas,
  y la ventana avisa. Faltan las letras chinas, japonesas y coreanas, para las
  que habría que usar las fuentes del sistema.
- **Fuentes dañadas:** un índice de letras desordenado o con cabecera errónea deja
  letras sin dibujar (al menos 3 archivos de los 1131 de prueba).
- **Texto:** al copiar, los idiomas que se escriben de derecha a izquierda pueden
  salir al revés. La búsqueda encuentra el 94 % de las palabras que encuentra PDFium en los archivos de prueba; fallan sobre todo los que no dicen
  qué letra es cada dibujo.

## Compilar

Requisitos: Rust estable, 1.95 o posterior (`rustup`).

```sh
cargo build --workspace
bash scripts/check.sh   # formato, clippy y tests: lo mismo que ejecuta la CI
```

Los ejecutables para Windows y Linux los construye GitHub: `gh workflow run
package.yml`, y al terminar se descargan de la pestaña *Actions*. Antes de
publicarlos para todo el mundo falta reunir las licencias de las bibliotecas.

## Uso

La ventana:

```sh
cargo run --release -p readit-app -- documento.pdf
```

| Para… | |
|---|---|
| Abrir un archivo | Botón de la carpeta, Ctrl+O o arrastrarlo a la ventana |
| Pasar de página | Flechas derecha e izquierda |
| Ir a una página | Ctrl+G y su número, o F4 y elegir su miniatura |
| Buscar | Ctrl+F o la lupa; Intro o F3 para el siguiente, con Mayús para el anterior |
| Ver el índice | F5; las flechas abren y cierran cada parte |
| Seguir un enlace | Hacer clic en él; Alt+Izquierda para volver a donde estabas |
| Moverse | Rueda, arrastrar desde un sitio sin texto, flechas arriba y abajo, Espacio, Av Pág / Re Pág, Inicio / Fin |
| Seleccionar texto | Arrastrar sobre él; dos clics para una palabra, tres para una línea, Ctrl+A para todo |
| Copiar | Ctrl+C o el botón derecho |
| Firmar | Menú, *Firmar…*: dibujar la firma o elegir una imagen, añadir un certificado si se quiere, y hacer clic donde va (o arrastrar para darle tamaño) |
| Proteger con contraseña | Menú, *Proteger con contraseña…* |
| Zoom | Ctrl + rueda, Ctrl + `+` / `-` |
| Página entera, tamaño real, ajustar al ancho | Ctrl+0, Ctrl+1, Ctrl+2 |
| Pantalla completa | F11 o F; Esc para salir |
| Ver todas las teclas | F1 |

Es clara u oscura según el sistema. En Linux, abrir archivos desde la ventana necesita `xdg-desktop-portal` o `zenity`; WSL no
suele traerlos, pero se puede pasar el archivo como argumento.

Las dos cosas guardan una copia; el original no cambia. Una firma sin certificado
es solo un dibujo. Con él es una firma electrónica avanzada (PAdES B-B), que
otros programas pueden comprobar. Para firmar con el DNIe hace falta un lector y su
[programa](https://www.dnielectronico.es); con otra tarjeta, la variable
`READIT_PKCS11` dice dónde está el suyo.

La terminal:

```sh
cargo run --release -p readit-cli -- info documento.pdf
```

```
PDF version:    1.5
Encrypted:      no
Pages:          19
Page size:      609.71 x 789.04 pt (215.1 x 278.4 mm)
Page rotation:  0
Creator:        LaTeX with hyperref
Producer:       pdfTeX-1.40.25
CreationDate:   2024-04-01 11:58:12 UTC
```

Lee tablas `xref` clásicas, *cross-reference streams* y *object streams*
(PDF 1.5+), archivos con actualizaciones incrementales e híbridos
(`/XRefStm`), los filtros FlateDecode y LZW (con predictores PNG y TIFF), RunLength,
ASCIIHex y ASCII85, e imágenes JPEG, JPEG 2000, JBIG2 y de fax (CCITT). Si la `xref` está rota, la reconstruye buscando los objetos por todo el
archivo. Descifra
los PDF con contraseña de cualquier época (RC4, AES-128 y AES-256).

```sh
cargo run --release -p readit-cli -- render documento.pdf 1 pagina.png 150
```

Dibuja una página (la 1) en un PNG a los puntos por pulgada indicados (150 si no
se dice nada). El dibujo lo hace [`vello_cpu`](https://crates.io/crates/vello_cpu)
con un hilo para cada franja de la página.

## Documentación

- [Glosario del dominio](docs/GLOSSARY.md)
- [Calidad: puerta de la CI y herramientas](docs/QUALITY.md)
- [M6: medidas de rendimiento y tareas](docs/M6.md)
- [M7: próximos pasos](docs/M7.md)

## Licencia

Doble licencia, a tu elección:

- MIT ([LICENSE-MIT](LICENSE-MIT))
- Apache 2.0 ([LICENSE-APACHE](LICENSE-APACHE))

Salvo que indiques lo contrario, cualquier contribución que envíes para su
inclusión en este proyecto tendrá esa misma doble licencia, sin términos
adicionales.
