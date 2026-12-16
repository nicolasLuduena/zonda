# Zonda Desktop Shell (U1) — Español (es)

app-brand-name = Zonda
app-window-title = Zonda Studio

# Barra superior y chip de estado del demonio
status-connected = Conectado
status-connecting = Conectando…
status-disconnected = Desconectado
status-refresh-rate = 120Hz
shell-revision-badge = Rev { $rev }
shell-daemon-pid = PID { $pid }
shell-daemon-local = Local
locale-selector-label = Idioma

# Selector de proyectos
switcher-no-project = Elegir proyecto
switcher-projects-heading = PROYECTOS
switcher-projects-count = { $count ->
    [one] 1 proyecto
   *[other] { $count } proyectos
}
switcher-new-project = + Nuevo proyecto
switcher-new-project-placeholder = Nombre del proyecto…
switcher-default-project-name = Proyecto sin título
switcher-open-folder = Abrir carpeta
switcher-open-folder-placeholder = Ruta de carpeta del proyecto…
switcher-recent-heading = PROYECTOS RECIENTES
switcher-recent-empty = Aún no hay proyectos recientes.
switcher-active-badge = Activo
switcher-open-failed = No se pudo abrir el proyecto: { $reason }
switcher-create-failed = No se pudo crear el proyecto: { $reason }

# Escenario de espacio de trabajo (shell U1)
stage-empty-title = Estudio de precisión táctil
stage-empty-subtitle = Crea un nuevo Proyecto en tu espacio de trabajo o abre cualquier carpeta local para comenzar con zondad.
stage-project-path-label = RUTA DEL ESPACIO
stage-mirror-heading = ESPEJO DE SOLO LECTURA
stage-deliverables-count = { $count ->
    [one] 1 entregable
   *[other] { $count } entregables
}
stage-compositions-count = { $count ->
    [one] 1 composición
   *[other] { $count } composiciones
}
stage-ws-live = WS Activo
stage-ws-syncing = Sincronizando…

# Modos de diseño del espacio de trabajo y divisores (U2a)
layout-mode-switcher-label = Modo de espacio de trabajo
layout-mode-chat-first = Chat primero
layout-mode-chat-first-tooltip = Cambiar al diseño Chat primero (Chat al centro, Lienzo y línea compacta a la derecha)
layout-mode-editor-first = Editor primero
layout-mode-editor-first-tooltip = Cambiar al diseño Editor primero (Lienzo y línea multipista al centro, Chat e inspector a la derecha)

splitter-left-center-label = Redimensionar panel de Recursos y panel central
splitter-left-center-tooltip = Arrastra para redimensionar Recursos y el panel central (doble clic para restablecer)
splitter-center-right-label = Redimensionar panel central y panel derecho
splitter-center-right-tooltip = Arrastra para redimensionar el panel central y el panel derecho (doble clic para restablecer)

# Ranuras de paneles redimensionables (contenedores U2a para U3–U5)
pane-resources-title = RECURSOS
pane-resources-subtitle = Entregables, capas, medios, preajustes y habilidades del proyecto
pane-chat-copy-title = Chat y textos
pane-chat-copy-subtitle = Turnos del asistente ACP, documentos de texto y flujo creativo
pane-chat-inspector-title = Chat e inspector
pane-chat-inspector-subtitle = Hilo compacto del asistente e inspector de propiedades
pane-canvas-compact-title = Lienzo y vista previa
pane-canvas-compact-subtitle = Visor en vivo con línea compacta y diapositivas
pane-canvas-studio-title = Lienzo y línea de tiempo
pane-canvas-studio-subtitle = Visor principal de 120Hz y línea de tiempo multipista
pane-canvas-mode-compact = Compacto
pane-canvas-mode-expanded = Estudio
pane-viewport-ready-title = Ranura de visor GPU 120Hz
pane-viewport-ready-subtitle = Superficie wgpu no destructiva lista para entregables activos.
pane-timeline-compact-heading = LÍNEA COMPACTA / DIAPOSITIVAS
pane-timeline-multitrack-heading = LÍNEA DE TIEMPO MULTIPISTA
timeline-track-video = Vídeo
timeline-track-audio = Audio
timeline-track-captions = Subtítulos

# Secciones de recursos de la barra lateral izquierda (U3a–U3e)
resource-section-deliverables = Entregables
resource-section-layers = Capas
resource-section-media = Medios inteligentes
resource-section-brand-presets = Marca y preajustes
resource-section-skills = Habilidades
resource-slot-ready-hint = Ranura del espacio lista para los recursos del proyecto.

# Pestañas de Chat e Inspector (U5a–U5e)
chat-tab-chat = Chat
chat-tab-copy = Textos
chat-tab-transcript = Transcripción
chat-tab-inspector = Inspector
chat-slot-ready-hint = Selecciona un proyecto o envía una orden ACP para aplicar transacciones no destructivas.
chat-composer-placeholder = Pide a Zonda editar, ajustar o subtitular…

# Metadatos de idioma
locale-display-name = Español

# Paleta de comandos (U2b)
palette-dialog-label = Paleta de comandos
palette-search-placeholder = Escribe un comando o busca proyectos…
palette-no-results = No se encontraron comandos
palette-footer-hints = ↑↓ Navegar · ↵ Ejecutar · Esc Cerrar
palette-hint-esc = ESC
palette-disabled-badge = No disponible
palette-active-project-badge = Activo
palette-results-count = { $count ->
    [one] 1 comando
   *[other] { $count } comandos
}

# Comandos registrados (alcance inicial)
cmd-category-project = Proyecto
cmd-category-edit = Edición
cmd-category-locale = Idioma
cmd-project-create-title = Nuevo proyecto
cmd-project-switch-title = Cambiar proyecto
cmd-project-switch-item = Cambiar proyecto: { $title }
cmd-edit-undo-title = Deshacer
cmd-edit-redo-title = Rehacer
cmd-locale-switch-title = Cambiar idioma: { $name } ({ $tag })
cmd-arg-project-name = Nombre del proyecto
cmd-arg-project-path = Ruta del proyecto
palette-undo-failed = No se pudo deshacer: { $reason }
palette-redo-failed = No se pudo rehacer: { $reason }
palette-commands-failed = No se pudieron cargar los comandos: { $reason }

# Visor GPU de lienzo estático y tira de diapositivas multipágina (U4a)
pane-canvas-static-title = Lienzo y diapositivas
pane-canvas-static-subtitle = Visor GPU estático de 120Hz y tira multipágina
viewport-static-badge = Estática · t = 0
viewport-gpu-aria-label = Visor GPU en vivo de la composición
viewport-page-position = Página { $index } / { $total }
viewport-dimensions-badge = { $width } × { $height }
slide-strip-heading = TIRA DE DIAPOSITIVAS
slide-strip-page-count = { $count ->
    [one] 1 página
   *[other] { $count } páginas
}
slide-strip-add-page = + Añadir página
slide-strip-add-page-tooltip = Añadir una nueva página a esta composición estática
slide-strip-move-left = Mover izq.
slide-strip-move-left-tooltip = Mover la página seleccionada hacia la izquierda
slide-strip-move-right = Mover der.
slide-strip-move-right-tooltip = Mover la página seleccionada hacia la derecha
slide-strip-default-page-name = Diapositiva { $index }
slide-strip-card-tooltip = Seleccionar página { $index }: { $name } ({ $width } × { $height })
slide-strip-tx-add-page = Añadir página
slide-strip-tx-reorder-page = Reordenar página
tx-dispatch-failed = No se pudo aplicar la edición: { $reason }

# Reproducción de vídeo a 120Hz, transporte y telemetría HUD (U4c)
pane-canvas-video-title = Visor de vídeo y transporte
pane-canvas-video-subtitle = Reproducción YUV420P a 120Hz y telemetría sin reconstrucción
viewport-video-aria-label = Visor en vivo de reproducción de vídeo YUV420P a 120Hz
viewport-video-fps-badge = { $fps } cps · YUV420P
transport-play = Reproducir
transport-pause = Pausar
transport-play-tooltip = Iniciar reproducción de vídeo a 120Hz (Espacio)
transport-pause-tooltip = Pausar reproducción de vídeo (Espacio)
transport-reset = Inicio
transport-reset-tooltip = Mover el cabezal al inicio 00:00:00.000
transport-status-playing = REPRODUCIENDO
transport-status-paused = PAUSADO
video-hud-frame-badge = YUV420P · Fotograma { $frame }
video-hud-telemetry-badge = 120Hz · { $fps } cps
video-transport-heading = TRANSPORTE Y CABEZAL
video-playhead-track-label = Progreso del cabezal en la línea de tiempo

# Línea de tiempo multipista, desplazamiento a 120Hz y acciones de edición (U4d)
timeline-track-overlay = Superposición
timeline-action-split = Dividir
timeline-action-split-tooltip = Dividir el clip seleccionado en el instante exacto del cabezal
timeline-action-trim-in = Recortar ini.
timeline-action-trim-in-tooltip = Recortar el inicio del clip en ticks exactos
timeline-action-trim-out = Recortar fin
timeline-action-trim-out-tooltip = Recortar el final del clip en ticks exactos
timeline-action-move-left = Mover ←
timeline-action-move-left-tooltip = Desplazar el clip seleccionado hacia la izquierda
timeline-action-move-right = Mover →
timeline-action-move-right-tooltip = Desplazar el clip seleccionado hacia la derecha
timeline-action-ripple-delete = Borrar rizo
timeline-action-ripple-delete-tooltip = Eliminar el clip seleccionado y desplazar los clips posteriores
timeline-tx-split = Dividir clip
timeline-tx-trim-in = Recortar inicio de clip
timeline-tx-trim-out = Recortar fin de clip
timeline-tx-move = Mover clip
timeline-tx-ripple-delete = Eliminar clip con rizo
timeline-lane-empty = Pista vacía
timeline-clip-tooltip = Seleccionar clip { $name } ({ $start } · { $duration })
timeline-scrub-tooltip = Arrastra para desplazar el cabezal a 120Hz
deliverable-kind-timed = Temporal
deliverable-kind-static = Estática
deliverable-switch-tooltip = Cambiar entregable activo a { $name }

# Kits de marca y preajustes de plataforma (U3d)
cmd-category-brand-kit = Kit de marca
cmd-category-platform-preset = Preajuste
cmd-brand-kit-apply-title = Aplicar kit de marca
cmd-brand-kit-apply-item = Aplicar kit de marca: { $name }
cmd-platform-preset-apply-title = Aplicar preajuste de plataforma
cmd-platform-preset-apply-item = Aplicar preajuste: { $name }
cmd-arg-brand-kit-id = ID de kit de marca
cmd-arg-brand-kit-name = Nombre del kit de marca
cmd-arg-preset-id = ID de preajuste
cmd-arg-preset-name = Nombre del preajuste
cmd-arg-preset-dimensions = Dimensiones del lienzo
cmd-arg-composition-id = ID de composición

brand-presets-brand-kits-heading = KITS DE MARCA
brand-presets-platform-presets-heading = PREAJUSTES DE PLATAFORMA
brand-presets-active-badge = Activo
brand-presets-reload = Recargar
brand-presets-reload-tooltip = Recargar paquetes de complementos desde zondad
brand-presets-no-project = Abre un proyecto para aplicar kits de marca y preajustes.
brand-presets-no-composition = Añade una composición para aplicar preajustes.
brand-presets-empty-kits = No se encontraron kits de marca.
brand-presets-empty-presets = No se encontraron preajustes de plataforma.
brand-presets-dimensions-label = { $width } × { $height }
brand-kit-apply-tooltip = Aplicar kit de marca { $name } mediante transacción reversible
platform-preset-apply-tooltip = Redimensionar composición activa a { $name } ({ $width } × { $height })
brand-kit-apply-failed = No se pudo aplicar el kit de marca: { $reason }
platform-preset-apply-failed = No se pudo aplicar el preajuste de plataforma: { $reason }
plugins-fetch-failed = No se pudieron cargar los complementos: { $reason }

# Panel de instantáneas de viaje en el tiempo y paleta de comandos (U5d)
cmd-category-history = Historial
cmd-snapshot-open-title = Viaje en el tiempo: Abrir instantáneas
cmd-snapshot-create-title = Viaje en el tiempo: Crear instantánea
cmd-snapshot-restore-title = Viaje en el tiempo: Restaurar instantánea
cmd-snapshot-restore-item = Restaurar instantánea: { $label }
cmd-arg-snapshot-label = Nombre del punto de control
cmd-arg-snapshot-id = ID de instantánea
time-travel-trigger-tooltip = Abrir instantáneas de viaje en el tiempo ({ $shortcut })
time-travel-drawer-title = Instantáneas de viaje en el tiempo
time-travel-drawer-subtitle = Puntos nombrados y turnos IA automáticos en .zonda/history.db
time-travel-close-label = Cerrar instantáneas de viaje en el tiempo
time-travel-label-placeholder = Nombre del punto de control…
time-travel-create-btn = + Guardar punto
time-travel-default-label = Punto de control Rev { $rev }
time-travel-filter-all = Todas ({ $count })
time-travel-filter-named = Nombradas ({ $count })
time-travel-filter-auto = Auto IA ({ $count })
time-travel-kind-named = Nombrada
time-travel-kind-auto = Auto IA
time-travel-restore-btn = Restaurar
time-travel-restore-tooltip = Restaurar zonda.json y los documentos de texto a esta instantánea
time-travel-empty = Aún no hay instantáneas. Guarda un punto de control o ejecuta un turno IA para poblar .zonda/history.db.
time-travel-created-notice = Punto de control guardado: { $label }
time-travel-restored-notice = Instantánea restaurada: { $label }
time-travel-fetch-failed = No se pudieron cargar las instantáneas: { $reason }
time-travel-create-failed = No se pudo crear el punto de control: { $reason }
time-travel-restore-failed = No se pudo restaurar la instantánea: { $reason }
time-travel-invalid-label = Nombre de punto de control no válido: { $reason }
time-travel-err-label-control = El nombre del punto de control no puede contener caracteres de control.
time-travel-err-label-empty = El nombre del punto de control no puede estar vacío.
time-travel-err-label-too-long = El nombre del punto de control supera los 256 bytes.
time-travel-err-no-active-project = No hay ningún proyecto activo seleccionado.
time-travel-err-id-bounds = El ID de la instantánea debe estar completo y dentro del límite de longitud.
time-travel-err-id-traversal = El ID de la instantánea no puede contener rutas relativas.
time-travel-err-id-charset = El ID de la instantánea contiene caracteres no válidos.
time-travel-show-more = Mostrar más ({ $count } restantes)
copy-doc-empty-hint = Aún no hay documentos de texto adjuntos en este proyecto.

# Guías de zonas seguras en el visor (U4e)
cmd-category-view = Vista
cmd-view-toggle-safe-zones-title = Alternar guías de zonas seguras
viewport-safe-zones-toggle = Zonas seguras
viewport-safe-zones-toggle-tooltip = Alternar guías de zona segura de acción (90%) y título (80%) del preajuste
viewport-safe-zones-toggle-aria = Alternar guías de zonas seguras
viewport-safe-zones-indicator = Zonas seguras { $preset }
viewport-safe-zones-action-label = Acción 90%
viewport-safe-zones-title-label = Título 80%

# Panel de exportación del estudio (U5e)
export-open-button = Exportar
export-open-tooltip = Abrir panel de exportación del estudio (Mod+E)
export-drawer-title = Exportación del estudio
export-drawer-close = Cerrar
export-deliverables-heading = ENTREGABLES
export-select-all = Seleccionar todo
export-no-deliverables = Añade un entregable a este proyecto antes de exportar.
export-no-project = Abre o crea un proyecto para configurar y ejecutar exportaciones.
export-profile-heading = PERFIL DE FORMATO
export-profile-mp4-label = MP4 (H.264 / AAC)
export-profile-mp4-desc = Vídeo temporal · H.264 + AAC 48kHz
export-profile-png-label = PNG
export-profile-png-desc = Ráster RGBA sin pérdida
export-profile-jpg-label = JPG
export-profile-jpg-desc = Imagen comprimida de alta calidad
export-profile-webp-label = WebP
export-profile-webp-desc = Ráster web compacto
export-profile-pdf-label = PDF
export-profile-pdf-desc = PDF multipágina para impresión
export-start-button = Iniciar exportación
export-start-selected-button = Exportar { $count } entregables
export-jobs-heading = TRABAJOS DE EXPORTACIÓN
export-jobs-empty = Aún no se han ejecutado trabajos de exportación.
export-state-queued = En cola
export-state-running = Exportando
export-state-completed = Completado
export-state-failed = Error
export-state-cancelled = Cancelado
export-job-progress-frames = { $current } / { $total } fotogramas · { $percent }%
export-cancel-button = Cancelar
export-reveal-button = Mostrar ruta
export-reveal-ready = Archivo listo en { $path }
export-reveal-failed = No se pudo mostrar la salida: { $reason }
export-action-failed = Error de exportación: { $reason }

# Selección, arrastre y escala interactiva de capas en el lienzo (U4b)
canvas-selection-bounds-label = Límites de la capa seleccionada
canvas-handle-top-left-label = Escalar esquina superior izquierda
canvas-handle-top-right-label = Escalar esquina superior derecha
canvas-handle-bottom-left-label = Escalar esquina inferior izquierda
canvas-handle-bottom-right-label = Escalar esquina inferior derecha
canvas-tx-move-layer = Mover capa
canvas-tx-scale-layer = Escalar capa
canvas-selection-readout = Capa { $name } · X { $x } · Y { $y } · Escala { $scaleX }% × { $scaleY }%

# Gestión de entregables en la barra lateral izquierda (U3a)
deliverables-create-name-placeholder = Nombre del nuevo entregable…
deliverables-create-static = + Estática
deliverables-create-static-tooltip = Crear un nuevo entregable estático con una composición estática
deliverables-create-timed = + Temporal
deliverables-create-timed-tooltip = Crear un nuevo entregable temporal con una composición temporal
deliverables-rename-button = Renombrar
deliverables-rename-tooltip = Renombrar entregable { $name }
deliverables-rename-placeholder = Nuevo nombre…
deliverables-rename-confirm = Guardar
deliverables-rename-cancel = Cancelar
deliverables-empty-hint = Aún no hay entregables. Crea un entregable estático o temporal arriba.
deliverables-default-page-name = Página 1
deliverables-default-static-name = Entregable estático { $index }
deliverables-default-timed-name = Entregable temporal { $index }
deliverables-tx-create-static = Crear entregable estático
deliverables-tx-create-timed = Crear entregable temporal
deliverables-tx-rename = Renombrar entregable
deliverables-active-indicator = { $name } · { $kind }
deliverables-active-none = Sin entregable activo
deliverables-err-invalid-name = El nombre del entregable no puede estar vacío, ser solo espacios ni contener bytes NUL.
deliverables-err-not-found = No se encontró el entregable { $id } en el proyecto.
deliverables-err-unchanged-name = El entregable { $id } ya tiene ese nombre.
deliverables-err-protocol = No se pudo construir una transacción de protocolo válida: { $reason }

# Panel de Chat ACP del Estudio (U5a)
chat-agent-claude-code = Claude Code
chat-agent-gemini-cli = Gemini CLI
chat-agent-codex = Codex
chat-agent-mock = Agente simulado
chat-agent-label = AGENTE
chat-active-agent-badge = Agente: { $agent }
chat-skills-label = HABILIDADES
chat-threads-heading = HILOS
chat-new-thread = + Nuevo hilo
chat-new-thread-tooltip = Iniciar un nuevo hilo de chat ACP persistido
chat-thread-untitled = Hilo sin título
chat-empty-thread = Envía una orden para ejecutar ediciones no destructivas o control visual con tu agente ACP.
chat-turn-you-label = Tú
chat-turn-assistant-label = Asistente
chat-turn-status-running = Transmitiendo…
chat-turn-status-completed = Listo
chat-turn-status-cancelled = Cancelado
chat-turn-status-failed = Error
chat-step-status-pending = Pendiente
chat-step-status-in-progress = En curso
chat-step-status-completed = Completado
chat-step-status-failed = Fallido
chat-step-status-cancelled = Cancelado
chat-step-expand = Expandir
chat-step-collapse = Contraer
chat-step-input-label = ENTRADA
chat-step-output-label = SALIDA
chat-step-count = { $count ->
    [one] 1 paso
   *[other] { $count } pasos
}
chat-preview-heading = QA VISUAL
chat-preview-loading = Cargando vista previa…
chat-preview-unavailable = Vista previa no disponible
chat-preview-dimensions = { $width } × { $height }
chat-send = Enviar
chat-send-tooltip = Enviar orden al agente ACP activo
chat-cancel = Cancelar
chat-cancel-tooltip = Cancelar el turno ACP en curso
chat-action-failed = Error en el chat: { $reason }

# Árbol jerárquico de capas en la barra lateral izquierda (U3b)
layers-kind-image = Imagen
layers-kind-text = Texto
layers-kind-image-label = Capa de imagen
layers-kind-text-label = Capa de texto
layers-empty-no-composition = Añade una composición para inspeccionar y ordenar sus capas.
layers-empty-page = Aún no hay capas en esta página.
layers-empty-timed = Aún no hay pistas en esta composición temporal.
layers-timed-readonly-hint = Pistas de composición temporal (edita clips en la línea de tiempo).
layers-page-count = { $count ->
    [one] 1 capa
   *[other] { $count } capas
}
layers-page-collapse-tooltip = Contraer { $name }
layers-page-expand-tooltip = Expandir { $name }
layers-visibility-show = Mostrar
layers-visibility-hide = Ocultar
layers-visibility-show-tooltip = Mostrar capa { $name }
layers-visibility-hide-tooltip = Ocultar capa { $name }
layers-hidden-badge = Oculta
layers-lock-lock = Bloquear
layers-lock-unlock = Desbloquear
layers-lock-lock-tooltip = Bloquear capa { $name }
layers-lock-unlock-tooltip = Desbloquear capa { $name }
layers-locked-badge = Bloq.
layers-move-up-label = Subir capa
layers-move-up-tooltip = Subir { $name } en el orden de apilamiento
layers-move-down-label = Bajar capa
layers-move-down-tooltip = Bajar { $name } en el orden de apilamiento
layers-tx-toggle-visibility = Alternar visibilidad de capa
layers-tx-toggle-lock = Alternar bloqueo de capa
layers-tx-reorder = Reordenar capa
layers-err-composition-not-found = No se encontró la composición { $id } en el proyecto.
layers-err-composition-not-static = La composición { $id } no contiene páginas estáticas.
layers-err-page-not-found = No se encontró la página { $pageId } en la composición { $compId }.
layers-err-layer-not-found = No se encontró la capa { $layerId } en la página { $pageId } de la composición { $compId }.
layers-err-layer-locked = La capa { $id } está bloqueada y no puede reordenarse.
layers-err-reorder-bounds = La capa { $id } ya está en el límite de apilamiento.
layers-err-protocol = No se pudo construir una transacción de capa válida: { $reason }
# Editor Markdown de documentos de texto y guías sociales (U5b)
copy-doc-editor-heading = Editor Markdown de textos
copy-doc-deliverable-label = Entregable: { $name }
copy-doc-no-deliverable = Añade un entregable a este proyecto para adjuntar y editar textos.
copy-doc-new-btn = + Nuevo texto
copy-doc-new-tooltip = Crear y adjuntar un nuevo archivo docs/*.md en el entregable activo
copy-doc-default-title = Documento de texto { $index }
copy-doc-save-btn = Guardar
copy-doc-save-tooltip = Guardar cambios Markdown mediante una transacción reversible (Mod+S)
copy-doc-revert-btn = Descartar
copy-doc-revert-tooltip = Descartar cambios sin guardar y restaurar el contenido guardado
copy-doc-undo-btn = Deshacer
copy-doc-redo-btn = Rehacer
copy-doc-dirty-badge = Sin guardar
copy-doc-saved-badge = Guardado
copy-doc-saved-notice = Guardado en { $path }
copy-doc-template-inserted-notice = Plantilla insertada: { $name }
copy-doc-external-update-notice = Actualizado externamente mientras editabas. Recarga para sincronizar.
copy-doc-reload-external-btn = Recargar
copy-doc-editor-placeholder = Escribe textos Markdown, ganchos, subtítulos o guiones…
copy-doc-editor-aria-label = Editor Markdown de documentos de texto
copy-doc-guides-heading = GUÍAS DE COPY SOCIAL
copy-doc-char-counter = { $count } / { $limit } caracteres
copy-doc-status-ok = En rango
copy-doc-status-warning = Cerca del límite
copy-doc-status-overflow = Límite excedido
copy-doc-remaining-detail = { $remaining } disponibles
copy-doc-overflow-detail = Excedido por { $over } caracteres
copy-doc-hook-badge = Gancho { $count }/{ $limit }
copy-doc-hook-badge-no-limit = Gancho { $count }
copy-doc-hashtag-badge = Etiquetas { $count }/{ $limit }
copy-doc-hashtag-badge-no-limit = Etiquetas { $count }
copy-doc-cta-present = CTA listo
copy-doc-cta-missing = Añadir CTA
copy-doc-templates-heading = PLANTILLAS INICIALES
copy-doc-templates-empty = No se encontraron plantillas de copy social.
copy-doc-template-insert-tooltip = Insertar plantilla { $name } mediante transacción reversible
copy-doc-tx-update = Actualizar documento de texto
copy-doc-tx-create = Crear documento de texto
copy-doc-template-failed = No se pudo insertar la plantilla de texto: { $reason }
copy-doc-err-no-active-doc = No hay ningún documento de texto adjunto seleccionado.
copy-doc-err-content-too-large = El documento supera el tamaño máximo de 512 KiB.
copy-doc-err-content-nul = El documento no puede contener bytes NUL.
copy-doc-err-invalid-content = El contenido del documento de texto no es válido.
copy-doc-err-invalid-tx = No se pudo preparar la transacción del documento de texto.
copy-doc-err-invalid-deliverable = El identificador del entregable activo no es válido.
copy-doc-err-deliverable-not-found = No se encontró el entregable activo en este proyecto.
copy-doc-err-invalid-language = La etiqueta de idioma del documento de texto no es válida.
copy-doc-err-path-allocation-failed = No se pudo asignar una ruta única docs/*.md para el documento.
copy-guide-name-tiktok = Texto TikTok
copy-guide-name-instagram-reels = Instagram Reels
copy-guide-name-youtube-shorts = YouTube Shorts
copy-guide-name-linkedin = Post LinkedIn
copy-guide-name-instagram-carousel = Carrusel IG
copy-guide-name-x-post = Post corto X
copy-template-name-tiktok-hook-caption = Gancho y descripción TikTok
copy-template-name-reels-caption = Descripción Instagram Reels
copy-template-name-shorts-post = Copy YouTube Shorts
copy-template-name-linkedin-post = Publicación de LinkedIn
copy-template-name-carousel-slides = Copy de carrusel

# Medios inteligentes en barra lateral, alerta de medios faltantes, revincular y consolidar (U3c)
media-storage-copied = Copiado
media-storage-reflinked = Reflink
media-storage-linked = Enlazado
media-kind-image = Imagen
media-kind-video = Vídeo
media-kind-audio = Audio
media-missing-reason-not-found = Archivo fuente no encontrado
media-missing-reason-unsafe-path = Ruta de origen no segura
media-missing-reason-not-a-file = La ruta no es un archivo
media-missing-reason-unreadable = Archivo fuente ilegible
media-import-path-placeholder = Ruta local de archivo multimedia…
media-import-button = + Importar medios
media-import-tooltip = Importar imagen, audio o vídeo local sin modificar el archivo original
media-empty-hint = Aún no hay medios inteligentes importados. Importa una imagen, audio o vídeo arriba.
media-missing-banner-title = Medios faltantes
media-missing-banner-count = { $count ->
    [one] 1 faltante
   *[other] { $count } faltantes
}
media-missing-banner-subtitle = Uno o más archivos enlazados se movieron o desaparecieron. Revincula desde una carpeta o consolida en el proyecto.
media-missing-pill-badge = ! { $count } falt.
media-missing-item-badge = Faltante
media-relink-path-placeholder = Carpeta o archivo para revincular…
media-relink-button = Revincular medios
media-relink-tooltip = Buscar en una carpeta o archivo para revincular medios faltantes sin modificar el origen
media-consolidate-button = Consolidar en proyecto
media-consolidate-tooltip = Copiar o clonar por reflink los medios enlazados dentro de assets/
media-import-success-notice = Importado { $name }
media-relink-success-notice = { $count ->
    [one] Se revinculó 1 archivo multimedia
   *[other] Se revincularon { $count } archivos multimedia
}
media-relink-none-notice = No se encontraron medios faltantes coincidentes en esa ubicación.
media-consolidate-success-notice = { $count ->
    [one] Se consolidó 1 archivo multimedia en assets/
   *[other] Se consolidaron { $count } archivos multimedia en assets/
}
media-consolidate-already-local-notice = Todos los medios del proyecto ya están en assets/.
media-import-failed = No se pudo importar el medio: { $reason }
media-relink-failed = No se pudieron revincular los medios faltantes: { $reason }
media-consolidate-failed = No se pudieron consolidar los medios: { $reason }
media-status-failed = No se pudo comprobar el estado de los medios: { $reason }
media-err-empty-path = Introduce primero una ruta local absoluta de archivo o carpeta.
media-err-nul-byte = La ruta del medio no puede contener caracteres NUL.
media-err-not-absolute = La ruta del medio debe ser una ruta local absoluta.
media-err-path-traversal = La ruta del medio no puede contener segmentos relativos de subida.

# Panel de habilidades configurables en la barra lateral y recarga de complementos (U3e)
cmd-category-plugins = Módulos
cmd-plugins-reload-title = Recargar complementos y habilidades
skills-panel-heading = HABILIDADES
skills-reload-btn = Recargar
skills-reloading-btn = Recargando…
skills-reload-tooltip = Recargar complementos y habilidades Markdown desde zondad
skills-scope-global = Global
skills-scope-project = Proyecto
skills-scope-global-tooltip = Guardar cambios de habilidades de forma global para tu perfil
skills-scope-project-tooltip = Guardar cambios de habilidades en el proyecto actual (zonda.json)
skills-source-builtin = Integrada
skills-source-global = Global
skills-source-project = Override de proyecto
skills-toggle-enabled = Activa
skills-toggle-disabled = Inactiva
skills-toggle-pending = Guardando…
skills-toggle-disable-tooltip = Desactivar habilidad { $name }
skills-toggle-enable-tooltip = Activar habilidad { $name }
skills-empty = No se encontraron habilidades Markdown.
skills-reloaded-notice = { $count ->
    [one] 1 habilidad recargada
   *[other] { $count } habilidades recargadas
}
skills-warnings-count = { $count ->
    [one] 1 aviso de descubrimiento
   *[other] { $count } avisos de descubrimiento
}
skills-fetch-failed = No se pudieron cargar las habilidades: { $reason }
skills-toggle-failed = No se pudo actualizar la habilidad: { $reason }
skills-err-id-bounds = El identificador de la habilidad debe tener entre 1 y 128 bytes.
skills-err-id-traversal = El identificador de la habilidad no puede contener rutas relativas.
skills-err-id-charset = El identificador de la habilidad contiene caracteres no válidos.
skills-err-no-active-project = Abre un proyecto para guardar anulaciones de habilidades por proyecto.
skills-err-disconnected = El demonio está desconectado.

# Visor de transcripción Whisper clicable (U5c)
transcript-panel-title = Transcripción Whisper
transcript-word-count = { $count ->
    [one] { $count } palabra
   *[other] { $count } palabras
}
transcript-lang-badge = Idioma: { $lang }
transcript-playhead-label = Cabezal
transcript-selector-label = TRANSCRIPCIÓN
transcript-empty-static-title = Se requiere composición temporal
transcript-empty-static-body = Cambia a un entregable temporal para ver marcas de tiempo de Whisper por palabra, hacer clic para buscar y cortar rangos.
transcript-empty-none-title = Sin transcripción cargada
transcript-empty-none-body = Ejecuta la transcripción de Whisper en esta composición temporal para ver palabras clicables y aplicar cortes.
transcript-selection-hint = Haz clic en una palabra para buscar. Usa Rango para marcar varias y luego Cortar.
transcript-selection-summary = { $count ->
    [one] Selección #{ $start } ({ $count } palabra · { $from }–{ $to })
   *[other] Selección #{ $start }–#{ $end } ({ $count } palabras · { $from }–{ $to })
}
transcript-extend-span-btn = Rango
transcript-extend-span-armed = Fin…
transcript-extend-span-tooltip = Activa la selección de rango: haz clic en otra palabra para seleccionar el rango entre ambas
transcript-mode-delete = Eliminar
transcript-mode-keep = Conservar
transcript-btn-cut = Cortar
transcript-btn-cut-pending = Cortando…
transcript-btn-cut-tooltip = Ejecuta una transacción reversible de corte de transcripción para el rango seleccionado
transcript-btn-clear = Limpiar
transcript-btn-undo = Deshacer
transcript-btn-undo-tooltip = Deshacer la última transacción
transcript-word-seek-tooltip = Haz clic para mover el visor a { $time }
transcript-truncated-notice = Mostrando las primeras { $shown } de { $total } palabras
transcript-cut-tx-label = Corte de transcripción ({ $transcript }: #{ $start }–#{ $end })
transcript-cut-applied-notice = Corte de transcripción aplicado — reversible con Deshacer
transcript-cut-failed = Falló el corte de transcripción: { $reason }
transcript-err-comp-not-found = No se encontró la composición { $id } en el proyecto.
transcript-err-comp-not-timed = La composición { $id } es estática y no tiene línea de tiempo.
transcript-err-not-found = No se encontró la transcripción { $id } en el proyecto.
transcript-err-doc-not-loaded = El documento de transcripción { $id } aún no está cargado.
transcript-err-no-selection = Selecciona al menos una palabra antes de cortar.
transcript-err-word-out-of-range = La palabra #{ $index } está fuera de rango ({ $count } palabras disponibles).
transcript-err-cannot-delete-all = No se pueden eliminar las { $count } palabras; debe quedar al menos una.
transcript-err-no-removable-ranges = El rango conservado ya cubre toda la línea de tiempo; no hay nada que cortar.
transcript-err-exceeds-duration = El rango de transcripción supera la duración de la línea de tiempo.
transcript-err-shared-across-compositions = La transcripción { $transcript } también se usa en la composición { $other }.
transcript-err-protocol = No se pudo construir una transacción de corte válida: { $reason }
transcript-err-stale-project = El proyecto activo cambió antes de poder enviar el corte de transcripción.
