---
id: repurposer
name: Reutilizador de Video → Reel + Carrusel + Copy
description: Transforma un video con línea de tiempo y su transcripción en un Reel vertical 9:16, un Carrusel multipágina y Copy Docs listos para publicar.
version: 0.1.0
locale: es
tags: [repurposing, campaign-pack, reel, carousel, copy]
---

# Reutilizador de Video → Reel + Carrusel + Copy

Convierte un único video fuente dentro de un Proyecto Zonda en un Campaign Pack multiformato sin modificar jamás los archivos multimedia originales.

## Flujo de trabajo

1. **Inspeccionar el material fuente**: Llama a `inspect_project` e `inspect_transcript` para ubicar el Smart Media de video, las marcas de tiempo exactas en ticks de `zonda-time` y las Composiciones o Deliverables existentes. Usa `list_plugins` para consultar presets de plataforma, brand kits y estilos de subtítulos disponibles, y `describe_commands` para confirmar los comandos exactos de clips, pistas de audio, capas de texto y Deliverables.
2. **Elegir el mejor segmento para el Reel 9:16**:
   - Selecciona un fragmento autocontenido de 15 a 45 segundos con gancho claro y cierre sólido usando los ticks exactos de la transcripción.
   - Configura una Composición temporal `9:16` (`1080x1920`) referenciando el Smart Media de forma no destructiva, con subtítulos y titulares dentro de la zona segura de títulos (80%).
   - Edita tanto la línea de tiempo de video como la mezcla de audio: recorta o divide clips de video, ajusta opacidad y transformación, y agrega o modifica pistas y clips de audio con `Ticks` exactos y velocidades racionales.
3. **Sintetizar un Carrusel multipágina (`4:5` o `1:1`)**:
   - Página 1: Portada con titular gancho y subtítulo.
   - Páginas intermedias: Una idea clara por Página, vinculando colores y tipografía a Variables/Tokens del Proyecto.
   - Página final: Resumen y llamada a la acción.
4. **Redactar Copy Docs adjuntos (`docs/*.md`)**:
   - Crea o actualiza Copy Docs Markdown adjuntos a los Deliverables de Reel y Carrusel con textos, hashtags y CTA en el idioma BCP-47 del Proyecto.
5. **Aplicar de forma atómica**: Ejecuta todos los cambios de Composiciones, Deliverables, Capas, audio y Copy Docs mediante `dispatch_transaction` para que queden registrados en Time Travel Snapshots.
6. **Verificar y exportar**: Llama a `render_frame` en ticks clave para revisar visualmente el Reel y el Carrusel, y luego usa `export_start` para cada Deliverable terminado.
