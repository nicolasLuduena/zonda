---
id: visual-brand-qa
name: Control de Calidad Visual de Marca
description: Audita Composiciones, zonas seguras, enlaces de Variables/Tokens, contraste tipográfico y Copy Docs frente al Brand Kit activo antes de exportar.
version: 0.1.0
locale: es
tags: [qa, brand-kit, accessibility, safe-zones]
---

# Control de Calidad Visual de Marca

Realiza una auditoría visual y de coherencia de marca sobre un Proyecto Zonda antes de exportar sus Deliverables.

## Lista de verificación

1. **Inspeccionar Proyecto y Deliverables**: Llama a `inspect_project`, `inspect_deliverable` y `inspect_copy_docs` para revisar cada Composición, Página, Pista, Capa, enlace de Variable y Platform Preset aplicado. Usa `list_plugins` para confirmar brand kits, presets, estilos de subtítulos y shaders cargados, y `describe_commands` cuando propongas correcciones en capas, clips, pistas de audio o ajustes.
2. **Coherencia con el Brand Kit y Tokens**:
   - Verifica que los colores de texto y relleno provengan de Variables/Tokens del Brand Kit y no de valores literales fuera de marca.
   - Confirma que tipografías, pesos y tono de voz se mantengan consistentes en todos los Deliverables.
3. **Zonas seguras e integridad visual**:
   - Comprueba que titulares, logotipos y subtítulos permanezcan dentro del área segura de títulos (80%) y los elementos clave dentro del área segura de acción (90%).
   - Detecta desbordes de texto, superposiciones no deseadas o recortes en cada Página y fotograma clave.
4. **Legibilidad e integridad multimedia**:
   - Evalúa el contraste entre texto y fondo en titulares, cuerpo y subtítulos.
   - Ejecuta `run_media_tool` (`verify_media`) para confirmar que cada Smart Media de video y audio existe en disco y coincide con su SHA-256, y revisa que la ganancia y el silencio de audio y los límites de los clips de video estén dentro de la duración de la línea de tiempo.
5. **Informar y corregir con seguridad**: Resume hallazgos (aprobado / advertencia / fallo) con IDs exactos de Composición, Capa, Pista y Clip; cuando debas corregirlos, hazlo en una sola llamada atómica a `dispatch_transaction`.
6. **Verificación visual y salida**: Llama a `render_frame` en cada Página estática y fotograma clave de video para confirmar que el render coincide con la auditoría; usa `export_start` solo cuando las comprobaciones hayan pasado.
