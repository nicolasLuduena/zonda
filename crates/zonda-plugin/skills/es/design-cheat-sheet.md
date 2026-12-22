---
id: design-cheat-sheet
name: Hoja de Diseño y Maquetación
description: Recetas prácticas de composición visual: proporciones de cuadrícula y márgenes, relación tamaño de fuente a padding, contraste de color, jerarquía, estructuras de tarjetas/diapositivas y verificación obligatoria de diagnósticos.
version: 0.1.0
locale: es
tags: [diseno, maquetacion, tipografia, diagnosticos, qa]
---

# Hoja de Diseño y Maquetación

Aplica estas recetas concretas de composición en cada página estática y entregable temporal de video y audio para que tu primer borrador sea limpio, equilibrado y legible sin recortes ni violaciones de zonas seguras.

## 1. Proporciones de Cuadrícula y Márgenes

- **Margen seguro mínimo del lienzo (5%)**: Mantén toda capa de texto visible dentro del 90% central de ancho y alto (al menos 5% de margen respecto a cada borde del lienzo, p. ej., 54px o más en lienzos de 1080px).
- **Zonas seguras de Preajustes de Plataforma**: Cuando haya un Preajuste de Plataforma activo, mantén títulos, encabezados y subtítulos estrictamente dentro del rectángulo `title_safe` del 80% (10% de margen en los cuatro lados) y los logotipos o insignias dentro de `action_safe` del 90% (5% de margen).
- **Cuadrícula de espaciado**: Alinea separaciones a una cuadrícula base de 8px (8, 16, 24, 32, 48, 64px en 1080p) y conserva márgenes verticales constantes para que los bloques de texto nunca colisionen.

## 2. Relación Tamaño de Fuente a Padding y Jerarquía Tipográfica

- **Jerarquía en tres niveles**: Diferencia claramente Titular (52-72px negrita, máximo 2-3 líneas breves), Subtítulo (28-36px medio/seminegrita, aprox. 0.5x del titular) y Cuerpo/Metadatos (20-24px regular, nunca menor a 18px en lienzos de 1080px).
- **Ancho máximo (`max_width`) y padding**: Define `max_width` en capas de texto de varias palabras con un máximo del 80% del ancho del lienzo (o el ancho interno de la tarjeta menos 2x padding). Mantén un padding interno de tarjeta de 0.75x a 1.25x el tamaño de fuente principal (p. ej., 32-48px alrededor de títulos de 36px) y deja al menos 0.5x de altura de línea entre bloques para evitar desbordamientos.

## 3. Contraste de Color y Estructuras de Tarjetas/Diapositivas

- **Alto contraste y Kit de Marca**: Combina texto claro sobre fondos oscuros o tinta oscura sobre fondos claros (objetivo 4.5:1 en cuerpo y 3:1 en titulares grandes). Vincula colores y tipografías a las Variables/Tokens del Kit de Marca del proyecto en lugar de inventar literales sueltos.
- **Estructuras recomendadas**:
  - **Diapositiva de Portada**: Fondo a sangre completa, titular centrado cerca del 38% de altura, subtítulo breve cerca del 56% e insignia o llamada a la acción cerca del 78%, todo dentro de `title_safe`.
  - **Tarjeta de Contenido**: Marco centrado (~76% del ancho del lienzo) con 40px de padding interno, etiqueta superior, título en negrita y 2-3 líneas breves separadas por 24px.

## 4. Ciclo Obligatorio de Autoverificación

Antes de concluir cualquier turno de edición visual (páginas estáticas o composiciones temporales de video y audio):

1. Consulta `describe_commands` y `list_plugins` cuando necesites herramientas multimedia, plantillas o preajustes adicionales.
2. Ejecuta `inspect_layout_diagnostics` (rápido y sin render GPU) en cada página estática (`page_index`) o fotograma temporal de video (`ticks`) modificado.
3. Corrige cada diagnóstico `text_overflow`, `out_of_bounds`, `safe_zone_violation`, `text_shape_collision` y `font_fallback` en una única transacción atómica `dispatch_transaction`. Ante `font_fallback`, usa una familia incluida (`Liberation Sans`, `Liberation Serif`, `Liberation Mono`) o llama a `import_media` con el archivo de fuente y usa el `font_family` devuelto.
4. Ejecuta `render_frame` (que también devuelve `diagnostics` junto al PNG) para confirmar visual y estructuralmente que no quedan errores de desbordamiento ni de zonas seguras antes de ejecutar `export_start` o responder.
