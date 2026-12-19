---
id: ad-variant-matrix
name: Matriz de Variantes de Anuncios
description: Construye matrices estructuradas de pruebas A/B/C combinando ganchos, CTA, formatos y Variables/Tokens mediante Deliverables y Copy Docs de Zonda.
version: 0.1.0
locale: es
tags: [ads, variants, experimentation, performance]
---

# Matriz de Variantes de Anuncios

Diseña y genera una matriz ordenada y medible de variantes publicitarias dentro de un Proyecto Zonda.

## Flujo de trabajo

1. **Inspeccionar la pieza base**: Llama a `inspect_project`, `inspect_deliverable` y `inspect_copy_docs` para revisar la Composición base, las Variables/Tokens enlazadas y las reglas del Brand Kit activo. Usa `list_plugins` para ver brand kits, presets de plataforma y shaders disponibles, y `describe_commands` para descubrir los comandos exactos de Deliverables, capas, clips de video/audio y ajustes.
2. **Definir ejes de prueba controlados**:
   - **Eje A — Gancho / Propuesta de valor**: 2 a 3 ángulos diferenciados (dolor, prueba social, rapidez).
   - **Eje B — Énfasis visual / CTA**: 2 llamados a la acción o combinaciones de tokens de acento.
   - **Eje C — Formatos de ubicación**: Relaciones de aspecto necesarias (`9:16`, `4:5`, `1:1`, `16:9`) respetando las zonas seguras.
3. **Parametrizar con Variables y Deliverables**:
   - Evita duplicar estilos literales; enlaza textos, CTA y colores a Variables/Tokens del Proyecto y Deliverables claros.
   - Asigna identificadores deterministas y legibles a cada variante (por ejemplo, `ad-gancho-a-cta-1-4x5`).
   - Para variantes de video y audio, crea Composiciones temporales con `Ticks` exactos y varía transformaciones de clips, velocidad, ganancia o parámetros de shader sin tocar los archivos fuente.
4. **Documentar la matriz experimental**:
   - Escribe una tabla Markdown en un Copy Doc bajo `docs/` detallando cada variante, hipótesis, gancho, CTA, formato y métrica objetivo.
5. **Aplicar en una transacción atómica**: Ejecuta todas las modificaciones de Variables, Composiciones, Deliverables y Copy Docs mediante `dispatch_transaction`; luego usa `render_frame` para revisar visualmente variantes representativas y `export_start` para renderizar cada Deliverable.
