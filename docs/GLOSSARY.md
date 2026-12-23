# Glosario

Términos del dominio PDF tal como los usa ReadIT. El código usa el término
en inglés; aquí se explica en español. Cuando un tipo del código represente uno
de estos conceptos, debe llevar este mismo nombre.

Referencia: ISO 32000-2 (PDF 2.0).

## Estructura del archivo

| Término | Significado |
|---|---|
| **Header** | Primera línea del archivo, `%PDF-x.y`, con la versión. |
| **Body** | Secuencia de objetos indirectos que forman el documento. |
| **Cross-reference table (xref)** | Índice que dice en qué byte del archivo empieza cada objeto indirecto. Puede ser una tabla de texto clásica o un *xref stream* comprimido (PDF 1.5+). |
| **Trailer** | Diccionario al final del archivo que apunta a la raíz del documento (`/Root`) y a la `xref`. |
| **`startxref`** | Palabra clave cerca del final que da el byte donde empieza la última `xref`. Un lector empieza a leer por aquí. |
| **Incremental update** | Cambios añadidos al final del archivo con su propia `xref` y trailer, que enlazan con la anterior mediante `/Prev`. |
| **Cross-reference stream** | Desde PDF 1.5, la `xref` guardada como stream comprimido (`/Type /XRef`): filas binarias de anchos `/W`, numeradas según `/Index`. Su diccionario hace también de trailer. |
| **Hybrid file** | Archivo con tabla `xref` clásica y, en `/XRefStm`, una cross-reference stream con los objetos que la tabla clásica marca como libres. |
| **Rebuilt xref** | Tabla que ReadIT crea cuando la `xref` está rota: recorre el archivo buscando cada `N G obj`, los trailers y los object streams. |

## Objetos

| Término | Significado |
|---|---|
| **Object** | Valor PDF. Hay ocho tipos básicos: null, boolean, number (integer o real), string, name, array, dictionary y stream. |
| **Name** | Identificador que empieza por `/`, como `/Type`. Se usa como clave de diccionario. |
| **Text string** | String pensado para personas (metadatos, marcadores): UTF-16BE o UTF-8 si empieza por su BOM; si no, *PDFDocEncoding*, un Latin-1 con caracteres propios. |
| **Dictionary** | Mapa de *names* a objetos, escrito `<< ... >>`. |
| **Stream** | Diccionario seguido de una secuencia de bytes (`stream ... endstream`), normalmente comprimida. |
| **Indirect object** | Objeto con identidad propia, `12 0 obj ... endobj`, que se puede referenciar desde otros. |
| **Object number / generation** | Los dos números que identifican un objeto indirecto (`12` y `0` en el ejemplo). |
| **Indirect reference** | Puntero a un objeto indirecto, escrito `12 0 R`. |
| **Object stream** | Stream que contiene varios objetos comprimidos juntos (PDF 1.5+). |

## Streams y filtros

| Término | Significado |
|---|---|
| **Filter** | Codificación aplicada a los datos de un stream, indicada en `/Filter`. |
| **FlateDecode** | Filtro de compresión zlib/deflate. Es el más habitual. |
| **DecodeParms** | Parámetros de un filtro, como los *predictors* de PNG. |
| **Predictor** | Transformación de las filas antes de comprimir (`/Predictor` 10–15: filtros PNG None, Sub, Up, Average y Paeth), que el lector deshace después de descomprimir. |

## Documento y páginas

| Término | Significado |
|---|---|
| **Catalog** | Diccionario raíz del documento (`/Type /Catalog`), al que apunta `/Root` del trailer. |
| **Page tree** | Árbol de nodos `/Pages` cuyas hojas son las páginas (`/Page`). Algunos atributos se heredan de los padres. |
| **Page** | Una página: su tamaño (`/MediaBox`), sus recursos y su contenido. |
| **MediaBox / CropBox** | Rectángulos que definen el tamaño físico de la página y la zona visible. |
| **Resources** | Diccionario con lo que usa el contenido de la página: fuentes, imágenes y otros objetos gráficos. |
| **Content stream** | Stream con los operadores de dibujo de una página (`m`, `l`, `re`, `f`, `Tj`, …). |
| **Outline / heading** | El índice del documento (`/Outlines`) y cada una de sus líneas. |
| **Link** | Zona de una página que lleva a otro sitio al hacer clic (`/Subtype /Link`). |
| **Target / place** | A dónde lleva un enlace o una línea del índice: a un lugar del documento (*destination*) o a una dirección web. |

## Renderizado

| Término | Significado |
|---|---|
| **Operator / operand** | En un content stream, los operandos van primero y el operador después: `10 20 m` mueve a (10, 20). |
| **Graphics state** | Estado actual del dibujo: matriz de transformación, colores, grosor de línea, recorte, etc. |
| **CTM** | *Current Transformation Matrix*: convierte coordenadas de usuario en coordenadas de dispositivo. |
| **Path** | Figura formada por segmentos y curvas, que luego se rellena o se traza. |
| **Display list** | Representación intermedia de ReadIT: lista de órdenes de dibujo ya interpretadas, independiente del rasterizador. |
| **Form XObject** | Trozo de contenido con sus propios recursos que se dibuja como una unidad (`Do`), a menudo repetido. |
| **Transparency group** | Form que se dibuja aparte y luego se coloca en la página con una sola opacidad. |
| **Blend** | Cómo se mezcla lo que se pinta con lo de debajo: taparlo, oscurecerlo como la tinta (*multiply*), aclararlo… |
| **Isolated group** | *Transparency group* cuyo contenido no se mezcla con lo que hay debajo del grupo. |
| **Layer** | Capa que se puede ocultar (*optional content*, `/OCG`); un `/OCMD` agrupa varias con una regla. |
| **Clip** | Recorte: solo se dibuja lo que cae dentro de él. |
| **Font program** | El archivo de una fuente (TrueType, Type 1 o CFF), normalmente dentro del PDF. Está detrás de un *trait*. |
| **Glyph** | El dibujo de una letra dentro de una fuente, identificado por un número. |
| **Encoding** | Tabla que dice qué letra (por nombre) es cada código de un byte. |
| **CMap / CID** | En fuentes con códigos de varios bytes, el CMap convierte cada código en un CID, el número de carácter que lleva al glifo. |
| **Standard fonts** | Las 14 fuentes que un PDF puede usar sin incluirlas (Helvetica, Times, Courier…). ReadIT lleva equivalentes, que también sustituyen a las que faltan. |
| **Type 3 font** | Fuente cuyas letras son trozos de contenido, como un form. |
| **Image codec** | Formato que solo usan las imágenes: JPEG, JPEG 2000, JBIG2 o fax. Cada uno lo lee una biblioteca, detrás de un *trait*. |
| **Sample** | Cada uno de los números de un píxel, antes de ser un color. |
| **Picture** | Imagen lista para dibujar: colores y, si la tiene, opacidad. |
| **Stencil** | Imagen de un bit que dice dónde pintar con el color actual (`/ImageMask`). |
| **CMYK** | Color de imprenta: cantidades de tinta cian, magenta, amarilla y negra. Se pasa a pantalla con una tabla. |
| **Inks / look** | Tintas de cualquier clase (`Separation`, `DeviceN`) y cómo se ven: una función que da su color en otro espacio. |
| **Function** | Cálculo escrito en el PDF que convierte unos números en otros: una tabla, una curva, varias unidas o un programa pequeño. |
| **Palette** | Lista numerada de colores (`Indexed`); cada píxel guarda solo el número. |
| **Page text** | Las letras de una página en su orden, con el lugar de cada una, para buscarlas y copiarlas. |
| **ToUnicode** | Tabla de una fuente que dice qué carácter es cada código; sin ella hay que deducirlo. |
| **Folded** | Texto sin mayúsculas, acentos ni variantes de comillas y guiones, para comparar. |
| **Rasterizer** | Componente que convierte la display list en píxeles. En ReadIT está detrás de un *trait*. |
| **Step** | Un elemento de la display list ya preparado para dibujarse, en píxeles. |
| **Band** | Franja de la página que un hilo dibuja por su cuenta, solo con lo que la toca. |
| **Wish** | Un dibujo que la ventana necesita: página, escala y parte (entera, detalle o miniatura). |
| **Detail** | Con mucho zoom, el trozo de la página que se ve, dibujado aparte para que sea nítido. |
| **Goal / spot** | Lo mismo que *target* y *place*, pero en los puntos de la página tal como se ve en la ventana. |
| **Match** | Cada vez que aparece lo que se busca. |
| **Lock** | Lo que cierra un archivo cifrado: con la contraseña correcta da la clave, y con otra no. |
| **Decryptor / Encryptor** | Lo que descifra un archivo que se abre, y lo que cifra una copia nueva. |
| **User / owner password** | Las dos contraseñas que puede tener un PDF. ReadIT abre con cualquiera, y pone la misma en las dos. |
| **Partial** | Archivo del que solo están cifrados los adjuntos: se lee sin contraseña. |
| **Protected copy** | Copia cifrada con AES-256 que guarda el menú; el original no cambia. |
| **Mark** | Lo que se ve de una firma: un dibujo o una imagen, y unas líneas de texto. |
| **Signer / identity** | Quien firma: un certificado y su clave, que está en un archivo o no sale de una tarjeta. |
| **Update** | Cambios que se añaden al final de un archivo sin tocar lo que había, para que las firmas anteriores sigan valiendo. |
| **Byte range** | Las partes del archivo que cubre una firma: todo menos el hueco donde va ella misma. |
| **Stamp (ventana)** | Una firma que busca su sitio en la página. |
| **Annotation / appearance** | Lo que va encima de una página (sellos, firmas, campos, notas) y el form que lo dibuja. |
| **Selection** | El texto elegido, entre dos lugares que están entre letras, quizá de páginas distintas. |
