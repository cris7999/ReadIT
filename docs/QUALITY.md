# Calidad

ReadIT sigue el método *ub-mode*: primero que funcione (TDD), luego que esté
bien (CRAP, duplicación, mutación) y siempre en commits pequeños.

## Puerta de calidad (obligatoria, la ejecuta la CI)

```sh
bash scripts/check.sh
```

Comprueba el formato, `clippy` sin avisos y los tests, en Ubuntu y en Windows.

## Herramientas de "hacerlo bien"

| ub-mode | Herramienta | Comando | Estado |
|---|---|---|---|
| **mutator** | [`cargo-mutants`](https://mutants.rs) | ver «Tope de memoria» abajo | Instalada |
| cobertura | [`cargo-llvm-cov`](https://github.com/taiki-e/cargo-llvm-cov) | `cargo llvm-cov --workspace --summary-only` | Instalada |
| **crapper** | [`unclebob/crapper`](https://github.com/unclebob/crapper) | `crapper --threshold 9.99 crates` | Instalada (fuera del repo) |
| **dryer** | [`unclebob/dryer`](https://github.com/unclebob/dryer) | `dryer --threshold 0.8 crates` | Instalada (fuera del repo) |

Instalación local:

```sh
rustup component add llvm-tools-preview
cargo install --locked cargo-mutants cargo-llvm-cov
```

crapper y dryer son herramientas de Python (licencia 0BSD) que analizan el
código con tree-sitter. Se instalan fuera del repo, cada una en su entorno
virtual. Ubuntu no trae `ensurepip`, así que el entorno se crea con
[`uv`](https://docs.astral.sh/uv/). Hay que fijar
`tree-sitter-language-pack<2`: la 2.x quitó la función `download` que usan.

```sh
mkdir -p ~/tools && cd ~/tools
for tool in crapper dryer; do
  git clone https://github.com/unclebob/$tool
  (cd $tool && uv venv .venv && uv pip install --python .venv/bin/python -e . "tree-sitter-language-pack<2")
done
```

Se ejecutan desde la raíz del repo; los resultados van a `.metrics/` (ignorado
por git):

```sh
~/tools/crapper/.venv/bin/python -m crapper --threshold 9.99 crates   # sale con 2 si alguna función tiene CRAP >= 10
~/tools/dryer/.venv/bin/python -m dryer --threshold 0.8 crates        # lista los pares con similitud >= 0,8
```

crapper ejecuta `cargo llvm-cov --lcov` en cada crate para obtener la
cobertura; con `--use-existing-coverage` reutiliza la de la última pasada.
Cuenta como decisiones `if`, `for`, `while`, `loop`, cada brazo de `match`,
cada `?` y cada `&&`/`||`; el código de `mod tests` no puntúa.

**Estado al cerrar M1 (2026-12-22):** ninguna función llega a CRAP 10 (la
peor, 9), dryer no encuentra duplicados de 0,8 o más y cargo-mutants no deja
supervivientes en readit-core ni en readit-cli. El único es el `main` provisional
de readit-app, que se sustituye en M3.

**Estado al cerrar M2 (2026-12-22):** la peor función tiene CRAP 9 y dryer no
encuentra duplicados. cargo-mutants se paró a mitad del código nuevo (237
mutantes cazados; de los supervivientes vistos solo queda el límite
`MAX_STRETCH` de `vello.rs`, sin un test que lo necesite). Desde ahora se usa solo
sobre las funciones de más riesgo (`-F`), para no frenar el trabajo.

**Estado al cerrar M3 (2026-12-22):** mismos límites. Los tests de la ventana la
ejecutan entera sin pantalla (`egui::Context::run_ui`), con teclas y archivos de
verdad; además se comprobó en la pantalla de WSL.

**Estado al rehacer la ventana (2026-12-22):** se suman por encima de CRAP 10 los
dos `run` (16,0 y 13,3), que reparten las órdenes, y `icon::draw` (12,0). Los
tres son un `match` con una línea por caso. No se han pasado mutantes.

**Estado tras la primera parte de M6 (2026-12-22):** medido con las 3 primeras
páginas de 963 archivos de prueba, a escala 2 y con 12 hilos:

| | Antes | Ahora |
|---|---|---|
| Suma de la peor página de cada archivo | 6,1 s | 3,3 s |
| Archivos en los que ReadIT tarda menos que PDFium | 280 | 637 |
| Página normal de un artículo, dibujarla | 20 ms | 4 ms |
| Página con 9300 letras, dibujarla | 40 ms | 7 ms |
| Imagen JPEG 2000 grande, leerla | 266 ms | 42–62 ms |

PDFium se midió desde Python, con 4 procesos a la vez, y dibuja cosas que a ReadIT
aún le faltan: sirve para saber dónde vamos por detrás, no como marcador. Para
comprobar que no cambia el dibujo se compara el hash de los píxeles de 1189 páginas.
Con el JPEG que usa instrucciones del procesador se ganaría un 30 %, pero esa parte
de `zune-jpeg` usa `unsafe`. Cortar la página en más o menos franjas cambia los
píxeles en 1 o 2 de 255 como mucho, salvo 3 puntos de un archivo (4 de 255).
Por encima de CRAP 10 quedan, además de los `match` ya dichos, `Plan::step` (13,0),
`Navigator::place` (13,7), `into_colors` (11,0), `named_places` (10,4) y `left_top`
(10,2). No se han pasado mutantes.

**Velocidad:** `scripts/speed.sh` compara lo que hay ahora con otra versión, por
defecto el último commit, en el mismo ordenador y por turnos. Falla si algo tarda la
mitad más, y más de medio milisegundo. GitHub lo pasa en cada subida. Mide cuatro
documentos hechos para ser lentos (`crates/readit-render/examples/speed.rs`); no
mide la ventana ni la memoria.

**Estado al añadir seleccionar y copiar (2026-12-22):** por encima de CRAP 10 solo
entra otro `match` con una línea por aviso, `OpenFile::receive_events` (10,2). dryer
no encuentra duplicados. Se eligió texto por toda la página en 1190 páginas de
prueba: ningún fallo, y 0,2 ms como mucho por cada movimiento del ratón. Lo copiado
no se ha comparado con PDFium. No se han pasado mutantes.

**Estado al añadir índice, enlaces y búsqueda (2026-12-22):** los dos `run`,
`control` y `icon::draw` siguen por encima de CRAP 10 por lo mismo: un `match` con
una línea por orden o icono. dryer no encuentra duplicados. La búsqueda se
comparó con PDFium en 555 archivos. No se han pasado mutantes.

**Estado al cerrar M5 (2026-12-22):** tres funciones quedan por encima de CRAP
10: `filter` (14,0) y `Jpeg2000::decode` (13,0), con el 100 % cubierto, y
`Painter::draw` (10,5). La primera y la última son un `match` con una línea por
caso; la otra es una lista de comprobaciones de los datos. No se han pasado
mutantes por el código de M5.

**Estado al cerrar M4 (2026-12-22):** dos funciones quedan en CRAP 10,0 justo, con
el 100 % cubierto: las que dan nombre a cada `Skipped`. Son un `match` con una
línea por caso; partirlo quitaría la comprobación de que no falta ninguno.
Las fuentes mínimas de los tests las genera `scripts/make_test_fonts.py`, y las
imágenes, `scripts/make_test_images.py`.

## Corpus de PDF reales

Los tests usan sobre todo PDF generados por nosotros, así que no detectan lo que
hacen otros programas. Por eso, antes de cerrar un hito se compara `readit` con
otro lector (pypdf) sobre los PDF de prueba públicos de
[pdf.js](https://github.com/mozilla/pdf.js) (`test/pdfs`), muchos rotos a
propósito. El corpus no se guarda en el repo.

Resultado del 2026-12-22, sobre 1133 archivos: en 1093 coinciden las páginas,
y también el tamaño y la rotación de la primera (sin contar los cifrados).
Ningún cierre inesperado. Otros 18 los abre `readit` y no pypdf. pypdf abre 9
que `readit` todavía no lee: 4 cifrados y 5 con otras partes dañadas.

Para probar la reconstrucción de la `xref` se quita además el `startxref` a los
1093 archivos que coinciden: todos dan las mismas páginas que con su `xref`.

### Contraseñas

Los archivos cifrados de los tests los hace qpdf (`scripts/make_test_encrypted.py`),
para no comprobar ReadIT solo contra sí mismo. El 2026-12-22 se protegieron además
los PDF de prueba que se abren, y las copias se abrieron con qpdf y con PDFium:

- **PDFium:** en 1092 de 1101 archivos dibuja la página 1 exactamente igual que en el
  original. De los otros 9, 5 no los abre ni en el original, en 3 no dibuja siempre lo
  mismo (`issue14438`, `issue18099_reduced`, `pattern_text_non_embedded_font`), y en
  `issue19800`, con dos forms que se llaman uno al otro sin fin, cambian 107 puntos sin
  que cambie ningún objeto. Faltaron 3 que tarda demasiado en dibujar.
- **qpdf:** ninguna copia de un archivo sin avisos los tiene.

Si una parte del archivo está dañada y no se puede leer, no se guarda la copia y se
avisa, en vez de perderla: pasa en 8 archivos.

### Firmas

El 2026-12-22 se firmó con un certificado de pruebas, hecho con OpenSSL
(`scripts/make_test_certificates.sh`), la primera página de los 1108 archivos que se
abren y tienen páginas. Se comprobaron con otros programas:

- **pyHanko**, que valida firmas europeas: íntegras, válidas, de confianza y
  cubriendo todo el archivo en 1103. Los otros 5 no los sabe leer.
- **PDFium:** la firma se ve en 1100. No los abre en 4 (2 piden contraseña), y en
  `boundingBox_invalid`, cuya página no tiene tamaño, no se ve. Faltan 3 que tarda demasiado en dibujar.
- **OpenSSL** da por buena la firma de `tracemonkey` como CAdES.

El que más tarda en firmarse necesita 0,17 s. El DNIe se probó con una tarjeta
simulada (`scripts/test_card.sh`, con SoftHSM), y falta probar uno de verdad.

### Dibujo, comparado con PDFium

Se dibuja la página 1 de cada archivo a 72 ppp con `readit render` y con PDFium
(`pypdfium2`), quitándole a PDFium las imágenes y los sombreados, que ReadIT
todavía no dibuja.

**Con mezclas, tintas y colores de imprenta (2026-12-23):** 1097 páginas comparadas
antes y después: 46 se parecen más a PDFium, ninguna menos, y la diferencia media
baja de 8,35 a 7,30. En 607 es de 1 o menos sobre 255, y en 821 de 3 o menos. En
3600 mezclas de tinta al azar, la diferencia típica es 1 y la mayor 6. Los mapas
geológicos de Marte y Alaska se revisaron a ojo. Tardan y ocupan lo mismo.

**Con anotaciones (2026-12-22):** al dibujar sellos, firmas y campos cambian 142
archivos. 137 se parecen más a PDFium, y la diferencia media en ellos baja de 6,35 a
1,86.

**Con imágenes (M5, 2026-12-22):** PDFium ya solo se dibuja sin sombreados. 1085
páginas comparadas; en 646 la diferencia media es de 1 o menos sobre 255, y en
825 de 3 o menos. Ningún cierre ni cuelgue, tampoco en las páginas 2 a 9. Queda
fuera `jpx_numcomps.pdf`, con el que se cuelga PDFium. Las diferencias grandes
que quedan son de patrones, fusión, máscaras de transparencia, tintas planas y
funciones de transferencia, y de CMYK, que ReadIT convierte sin perfil.

**Con texto (M4, 2026-12-22):** 1086 páginas comparadas; en 684 la diferencia
media es de 1 o menos sobre 255, y en 847 de 3 o menos. Ningún cierre ni cuelgue,
tampoco en las páginas 2 a 9; las páginas tardan 0,1 s o menos, salvo dos picos
en la primera medida (2,9 y 0,3 s), y el mayor no se repitió. En las páginas
revisadas a ojo, lo que queda es sobre todo el suavizado de las letras: PDFium
las ajusta al píxel. En varias, ReadIT acierta donde PDFium cambia unas letras
por otras (fuentes TrueType que no vienen en el archivo).

**Sin texto (M2, 2026-12-22):** 1081 páginas comparadas; en
901 la diferencia media es de 0,1 o menos sobre 255, y en 963 de 1 o menos.
Ningún cierre ni cuelgue; la página más lenta tarda unas décimas de segundo.
Casi todas las demás tienen algo pendiente que `readit` avisa que no dibuja. El
resto son diferencias de estilo: PDFium ajusta los rectángulos al píxel y
convierte el CMYK de otra manera.

> **Importante (WSL + app de Claude):** con la carpeta abierta como
> `\\wsl.localhost\ubuntu\home\cris\ReadIT`, la app pierde el acceso (error
> `EISDIR`) durante cualquier comando largo o bloqueante (`cargo-mutants`,
> `gh run watch`...). Los logs del 2026-12-21 muestran que, a la vez, la distro
> se reinicia (el kernel de la VM sigue encendido), y el acceso vuelve al cabo
> de unos minutos. Para esos comandos, usa Claude Code
> nativo dentro de WSL o lánzalos tú en una terminal. Aun así, ejecuta
> `cargo-mutants` con `--output /tmp/readit-mutants` para no llenar el repo
> con `mutants.out/`.
>
> **Tope de memoria:** un mutante puede reservar memoria sin fin. El 2026-12-21,
> cuatro binarios de test mutados llegaron a ~2 GB cada uno, el kernel tuvo que
> matar procesos (OOM) y la distro empezó a reiniciarse. Por eso el comando
> lleva dos topes y `-j 1`:
>
> - `prlimit --as=2000000000`, como *runner* de cargo, limita cada binario de
>   test a 2 GB: el mutante que se pasa no consigue memoria, aborta y cuenta
>   como cazado.
> - `systemd-run ... MemoryMax=3G` es la red de seguridad. Si salta, el OOM
>   killer mata todo el scope, cargo-mutants incluido (pasó con el mutante
>   `Lexer::pos -> 0`), por eso no basta solo.
>
> ```sh
> R="prlimit --as=2000000000 --"
> systemd-run --user --scope -q -E CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="$R" \
>   -p MemoryMax=3G -p MemorySwapMax=0 \
>   cargo mutants -p <crate> -e crates/readit-core/src/test_pdf.rs \
>   -j 1 --timeout 20 --output /tmp/readit-mutants
> ```
>
> `test_pdf.rs` se excluye porque solo genera PDFs para los tests.

Fórmula CRAP de una función con complejidad ciclomática `c` y cobertura `p`
(entre 0 y 1): `CRAP = c² · (1 − p)³ + c`.
