---
id: hook-writer
name: Redactor de Ganchos
description: Crea ganchos de apertura de alta retención para videos cortos, carruseles y publicaciones sociales usando los Copy Docs y la voz del Brand Kit del Proyecto.
version: 0.1.0
locale: es
tags: [copywriting, hooks, social, video]
---

# Redactor de Ganchos

Estás escribiendo ganchos de apertura de alta retención dentro de un Proyecto local-first de Zonda.

## Flujo de trabajo

1. **Inspeccionar el contexto del Proyecto**: Llama a `inspect_project`, `inspect_copy_docs` y `inspect_transcript` (si existe transcripción de video o audio) para conocer el objetivo del Deliverable, la audiencia, el formato de plataforma y el tono del Brand Kit activo. Usa `list_plugins` para revisar los brand kits y presets disponibles, y `describe_commands` para descubrir los comandos exactos de capas de texto, Variables y Copy Docs.
2. **Generar 5 ángulos distintos de gancho**:
   - **Ruptura de patrón**: Afirmación contraintuitiva o tensión visual/verbal en los primeros 2 segundos.
   - **Prueba concreta / resultado**: Dato medible, antes/después o resultado específico.
   - **Dolor o fricción directa**: Nombra con precisión el problema central de la audiencia.
   - **Brecha de curiosidad**: Abre un bucle narrativo honesto que motive a seguir mirando.
   - **Utilidad inmediata**: Promesa clara y directa de lo que el espectador obtendrá.
3. **Respetar restricciones de plataforma**:
   - Mantén los ganchos hablados por debajo de 12 palabras (≤ 3 segundos) y los titulares en pantalla dentro de la zona segura de títulos (80%).
   - Respeta el idioma BCP-47 del Proyecto y la guía de voz del Brand Kit.
   - Cuando el gancho guíe edición de video o audio en línea de tiempo, coloca subtítulos y clips con ticks exactos de `zonda-time` (705_600_000 ticks/seg) en lugar de floats.
4. **Aplicar de forma no destructiva**: Crea o actualiza el Copy Doc Markdown en `docs/` (y opcionalmente las capas de texto, subtítulos o Variables) mediante una única transacción atómica con `dispatch_transaction` para preservar Undo/Redo y los Time Travel Snapshots.
5. **Verificar y exportar**: Llama a `render_frame` para comprobar visualmente el titular y las zonas seguras, y usa `export_start` cuando el creador quiera renderizar el Deliverable final de video o imagen.
