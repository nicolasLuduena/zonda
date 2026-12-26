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
switcher-new-project = Nuevo proyecto
switcher-new-project-placeholder = Nombre del proyecto…
switcher-default-project-name = Proyecto sin título
switcher-open-folder = Abrir carpeta
switcher-open-folder-placeholder = Ruta de carpeta del proyecto…
switcher-recent-heading = Recientes
switcher-recent-empty = Aún no hay proyectos recientes.
switcher-active-badge = Activo
switcher-open-failed = No se pudo abrir el proyecto: { $reason }
switcher-create-failed = No se pudo crear el proyecto: { $reason }

# Escenario de espacio de trabajo (shell U1)
stage-project-path-label = RUTA DEL ESPACIO
stage-mirror-heading = ESPEJO DE SOLO LECTURA
stage-deliverables-count = { $count ->
    [one] 1 salida
   *[other] { $count } salidas
}
stage-ws-live = WS Activo
stage-ws-syncing = Sincronizando…

# Modos de diseño del espacio de trabajo y divisores (U2a)
layout-mode-switcher-label = Modo de espacio de trabajo
layout-mode-chat-first = Chat primero
layout-mode-chat-first-tooltip = Chat al centro, vista previa a la derecha
layout-mode-editor-first = Editor primero
layout-mode-editor-first-tooltip = Vista previa y línea de tiempo al centro, chat a la derecha

splitter-left-center-label = Redimensionar el panel izquierdo
splitter-left-center-tooltip = Arrastra para redimensionar. Doble clic para restablecer.
splitter-center-right-label = Redimensionar el panel derecho
splitter-center-right-tooltip = Arrastra para redimensionar. Doble clic para restablecer.

# Ranuras de paneles redimensionables (contenedores U2a para U3–U5)
pane-resources-title = Proyecto, medios y marca
pane-resources-subtitle = Entregables, capas, medios, preajustes y habilidades del proyecto
pane-chat-copy-title = Chat y textos
pane-chat-copy-subtitle = Turnos del asistente ACP, documentos de texto y flujo creativo
pane-chat-inspector-title = Chat y edición
pane-chat-inspector-subtitle = Hilo compacto del asistente e inspector de propiedades
pane-canvas-compact-title = Lienzo y vista previa
pane-canvas-compact-subtitle = Visor en vivo con línea compacta y diapositivas
pane-canvas-studio-title = Lienzo
pane-canvas-studio-subtitle = Visor principal de 120Hz y línea de tiempo multipista
pane-canvas-mode-compact = Compacto
pane-canvas-mode-expanded = Estudio
pane-viewport-ready-title = Nada que previsualizar
pane-viewport-ready-subtitle = Crea o selecciona una salida para verla aquí.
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
chat-tab-copy = Texto
chat-tab-transcript = Transcripción
chat-tab-inspector = Editar
chat-slot-ready-hint = Selecciona un proyecto o envía una orden ACP para aplicar transacciones no destructivas.
chat-composer-placeholder = Pide a Zonda editar, ajustar o subtitular…

# Metadatos de idioma
locale-display-name = Español

# Paleta de comandos (U2b)
palette-dialog-label = Barra de comandos
palette-search-placeholder = Busca o pide un cambio
palette-no-results = No se encontró nada
palette-footer-hints = ↑↓ Elegir · Enter Ejecutar · Esc Cerrar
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
cmd-project-switch-title = Cambiar de proyecto
cmd-project-switch-item = Cambiar proyecto: { $title }
cmd-edit-undo-title = Deshacer
cmd-edit-redo-title = Rehacer
cmd-locale-switch-title = Cambiar idioma: { $name } ({ $tag })
cmd-arg-project-name = Nombre del proyecto
cmd-arg-project-path = Ruta del proyecto
palette-undo-failed = No se pudo deshacer: { $reason }
palette-redo-failed = No se pudo rehacer: { $reason }
palette-commands-failed = No se pudieron cargar los comandos: { $reason }
palette-command-unsupported = El comando «{ $id }» no es compatible con esta versión de Zonda.

# Visor GPU de lienzo estático y tira de diapositivas multipágina (U4a)
pane-canvas-static-title = Lienzo y páginas
pane-canvas-static-subtitle = Visor GPU estático de 120Hz y tira multipágina
viewport-static-badge = Estática · t = 0
viewport-gpu-aria-label = Vista previa de la composición
viewport-page-position = Página { $index } / { $total }
viewport-dimensions-badge = { $width } × { $height }
slide-strip-heading = TIRA DE DIAPOSITIVAS
slide-strip-page-count = { $count ->
    [one] 1 página
   *[other] { $count } páginas
}
slide-strip-add-page = + Añadir página
slide-strip-add-page-tooltip = Añadir una página
slide-strip-move-left = Mover izq.
slide-strip-move-left-tooltip = Mover la página seleccionada hacia la izquierda
slide-strip-move-right = Mover der.
slide-strip-move-right-tooltip = Mover la página seleccionada hacia la derecha
slide-strip-default-page-name = Diapositiva { $index }
slide-strip-card-tooltip = Seleccionar página { $index }: { $name } ({ $width } × { $height })
slide-strip-tx-add-page = Añadir página
slide-strip-tx-reorder-page = Reordenar página
tx-dispatch-failed = No se pudo aplicar la edición: { $reason }
edit-refused-other-project = No se aplicó: «{ $project }» ya no era el proyecto abierto. Abre «{ $project }» e inténtalo de nuevo.

# Reproducción de vídeo a 120Hz, transporte y telemetría HUD (U4c)
pane-canvas-video-title = Lienzo y línea de tiempo
pane-canvas-video-subtitle = Reproducción YUV420P a 120Hz y telemetría sin reconstrucción
viewport-video-aria-label = Vista previa del vídeo
viewport-video-fps-badge = { $fps } cps · YUV420P
transport-play = Reproducir
transport-pause = Pausar
transport-play-tooltip = Reproducir (Espacio)
transport-pause-tooltip = Pausar (Espacio)
transport-reset = Inicio
transport-reset-tooltip = Volver al inicio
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
timeline-scrub-tooltip = Arrastra para desplazarte
deliverable-kind-timed = Temporal
deliverable-kind-static = Estática
deliverable-switch-tooltip = Cambiar a { $name }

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

brand-presets-brand-kits-heading = Kits de marca
brand-presets-platform-presets-heading = Tamaños
brand-presets-active-badge = Activo
brand-presets-reload = Recargar
brand-presets-reload-tooltip = Volver a leer la lista de tamaños
brand-presets-no-project = Abre un proyecto para elegir su tamaño.
brand-presets-no-composition = Aún no hay nada a lo que dar tamaño. Pídele a tu IA una publicación, una historia o un vídeo.
brand-presets-empty-kits = No se encontraron kits de marca.
brand-presets-empty-presets = No se encontraron tamaños.
brand-presets-dimensions-label = { $width } × { $height }
brand-kit-apply-tooltip = Aplicar { $name }
platform-preset-apply-tooltip = Pasar a { $name } ({ $width } × { $height })
brand-kit-apply-failed = No se pudo aplicar el kit de marca: { $reason }
platform-preset-apply-failed = No se pudo cambiar el tamaño: { $reason }
plugins-fetch-failed = No se pudieron cargar los complementos: { $reason }

# Panel de instantáneas de viaje en el tiempo y paleta de comandos (U5d)
cmd-category-history = Versiones
cmd-snapshot-open-title = Todas las versiones
cmd-snapshot-create-title = Guardar una versión
cmd-snapshot-restore-title = Volver a una versión
cmd-arg-snapshot-label = Nombre de la versión
cmd-arg-snapshot-id = ID de la versión
time-travel-trigger-tooltip = Versiones guardadas ({ $shortcut } para todas)
time-travel-drawer-title = Versiones
time-travel-close-label = Cerrar
time-travel-label-placeholder = Nombre de esta versión…
time-travel-create-btn = Guardar
time-travel-default-label = Versión del { $when }
time-travel-filter-all = Todas ({ $count })
time-travel-filter-named = Tuyas ({ $count })
time-travel-filter-auto = Tu IA ({ $count })
time-travel-kind-named = Tú
time-travel-kind-auto = Tu IA
time-travel-restore-tooltip = Volver a esta versión. Puedes deshacerlo.
time-travel-empty = Aún no hay versiones. Guarda una, o pídele un cambio a tu IA.
time-travel-created-notice = Guardada: { $label }
time-travel-restored-notice = Volviste a: { $label }
time-travel-fetch-failed = No se pudieron cargar las versiones: { $reason }
time-travel-create-failed = No se pudo guardar esta versión: { $reason }
time-travel-restore-failed = No se pudo volver: { $reason }
time-travel-invalid-label = Este nombre no sirve: { $reason }
time-travel-err-label-control = Tiene caracteres que no se pueden mostrar.
time-travel-err-label-empty = Está vacío.
time-travel-err-label-too-long = Es demasiado largo.
time-travel-err-no-active-project = No hay ningún proyecto activo seleccionado.
time-travel-err-agent-running = Tu IA está trabajando. Espera a que termine, o detenla primero.
time-travel-err-unsaved-copy-doc = El texto que acompaña la publicación tiene cambios sin guardar. Guárdalos o descártalos primero.
time-travel-err-id-bounds = Esta versión no tiene un ID válido.
time-travel-err-id-traversal = Esta versión tiene un ID que apunta fuera del proyecto.
time-travel-err-id-charset = Esta versión tiene un ID con caracteres no permitidos.
time-travel-show-more = Mostrar más ({ $count } restantes)
copy-doc-empty-hint = Aún no hay texto. Pulsa Nuevo para escribir uno, o pídeselo a tu IA.

# Guías de zonas seguras en el visor (U4e)
cmd-category-view = Vista
cmd-view-toggle-safe-zones-title = Alternar guías de zonas seguras
viewport-safe-zones-toggle = Zonas seguras
viewport-safe-zones-toggle-tooltip = Mostrar guías de zona segura de acción (90%) y de título (80%)
viewport-safe-zones-toggle-aria = Alternar guías de zonas seguras
viewport-safe-zones-indicator = Zonas seguras { $preset }
viewport-safe-zones-action-label = Acción 90%
viewport-safe-zones-title-label = Título 80%

# Panel de exportación del estudio (U5e)
export-open-button = Exportar
export-open-tooltip = Exportar (Mod+E)
export-drawer-title = Exportar
export-drawer-close = Cerrar
export-deliverables-heading = Entregables
export-select-all = Seleccionar todo
export-no-deliverables = Añade un entregable a este proyecto antes de exportar.
export-no-project = Abre o crea un proyecto para configurar y ejecutar exportaciones.
export-profile-heading = Formato
export-profile-mp4-label = MP4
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
export-jobs-heading = Trabajos
export-jobs-empty = Aún no se han ejecutado trabajos de exportación.
export-state-queued = En cola
export-state-running = Exportando
export-state-completed = Completado
export-state-failed = Error
export-state-cancelled = Cancelado
export-job-progress-frames = { $current } / { $total } fotogramas · { $percent }%
export-cancel-button = Cancelar
export-reveal-button = Mostrar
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
deliverables-create-static-tooltip = Nuevo entregable estático: una imagen o un conjunto de páginas
deliverables-create-timed = + Temporal
deliverables-create-timed-tooltip = Nuevo entregable temporal: un vídeo con línea de tiempo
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
chat-agent-mock = Agente simulado
chat-agent-label = Agente
chat-skills-label = Habilidades
chat-threads-heading = Conversaciones anteriores
chat-new-thread = Nueva
chat-new-thread-tooltip = Empezar una conversación nueva
chat-thread-untitled = Conversación nueva
chat-empty-thread = Di qué quieres cambiar. Puedes deshacer todo lo que haga la IA.
chat-turn-you-label = Tú
chat-turn-assistant-label = Asistente
chat-turn-status-running = Trabajando…
chat-turn-status-completed = Listo
chat-turn-status-max-tokens = Incompleto
chat-turn-status-refusal = Rechazado
chat-turn-status-cancelled = Cancelado
chat-turn-status-failed = Error
chat-step-status-pending = Pendiente
chat-step-status-in-progress = En curso
chat-step-status-completed = Listo
chat-step-status-failed = Fallido
chat-step-status-cancelled = Cancelado
chat-step-expand = Expandir
chat-step-collapse = Contraer
chat-step-input-label = Entrada
chat-step-output-label = Salida
chat-step-count = { $count ->
    [one] 1 paso
   *[other] { $count } pasos
}
chat-preview-heading = Vista previa
chat-preview-loading = Cargando vista previa…
chat-preview-unavailable = Vista previa no disponible
chat-preview-dimensions = { $width } × { $height }
chat-send = Enviar
chat-send-tooltip = Enviar (Intro)
chat-cancel = Cancelar
chat-cancel-tooltip = Detener a la IA
chat-action-failed = Error en el chat: { $reason }
chat-turn-interrupted = Zonda se cerró antes de que tu IA terminara esto.
chat-unreadable-notice = { $count ->
    [one] No se pudo cargar 1 conversación: { $names }. Su archivo no se modificó.
   *[other] No se pudieron cargar { $count } conversaciones: { $names }. Sus archivos no se modificaron.
}
chat-permission-question = ¿Permitir que { $agent } haga esto?
chat-permission-unnamed-action = Usar una herramienta que no describió.
chat-permission-allow-once = Permitir una vez
chat-permission-allow-once-tooltip = Deja que la IA lo haga esta vez
chat-permission-allow-always = Permitir siempre
chat-permission-allow-always-tooltip = Deja que la IA haga esto y cosas similares sin volver a preguntar
chat-permission-reject-once = Denegar
chat-permission-reject-once-tooltip = No deja que la IA lo haga
chat-permission-reject-always = Denegar siempre
chat-permission-reject-always-tooltip = No deja que la IA lo haga ni que vuelva a pedirlo
chat-permission-other-thread = { $agent } espera tu respuesta en “{ $name }”.
chat-permission-review-button = Mostrar

# Árbol jerárquico de capas en la barra lateral izquierda (U3b)
layers-kind-image = Imagen
layers-kind-text = Texto
layers-kind-image-label = Capa de imagen
layers-kind-text-label = Capa de texto
layers-empty-no-composition = Aún no hay composición.
layers-empty-page = Aún no hay capas en esta página.
layers-empty-timed = Aún no hay pistas en esta composición temporal.
layers-timed-readonly-hint = Edita los clips en la línea de tiempo.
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
layers-locked-badge = Bloqueada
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
copy-doc-editor-heading = Texto de la publicación
copy-doc-deliverable-label = Se publica con { $name }
copy-doc-no-deliverable = Aún no hay nada que publicar. El texto acompaña a una publicación, una historia o un vídeo.
copy-doc-new-btn = Nuevo
copy-doc-new-tooltip = Escribir otro texto para esto
copy-doc-default-title = Texto { $index }
copy-doc-save-btn = Guardar
copy-doc-save-tooltip = Guardar (Mod+S). Se puede deshacer.
copy-doc-revert-btn = Descartar
copy-doc-revert-tooltip = Descartar cambios sin guardar
copy-doc-undo-btn = Deshacer
copy-doc-redo-btn = Rehacer
copy-doc-dirty-badge = Sin guardar
copy-doc-saved-badge = Guardado
copy-doc-saved-notice = Guardado en { $path }
copy-doc-template-inserted-notice = Plantilla insertada: { $name }
copy-doc-external-update-notice = Este texto cambió en otro lugar. Recarga para verlo y descartar tu borrador.
copy-doc-reload-external-btn = Recargar
copy-doc-recoverable-heading = Borradores sin guardar por recuperar
copy-doc-recoverable-hint = Copia el texto para conservarlo o descártalo. Un borrador de otro proyecto vuelve cuando abres ese proyecto.
copy-doc-recoverable-source = { $title } ({ $path }) en { $project }
copy-doc-recoverable-copy-btn = Copiar texto
copy-doc-recoverable-discard-btn = Descartar borrador
copy-doc-recoverable-copy-failed = No se pudo copiar el borrador. Inténtalo de nuevo o selecciona el texto y cópialo.
copy-doc-save-refused-other-project = No se guardó: «{ $project }» ya no era el proyecto abierto. Tu texto se conserva allí como borrador sin guardar. Abre «{ $project }» para guardarlo.
copy-doc-editor-placeholder = Escribe las palabras que lo acompañan…
copy-doc-editor-aria-label = Texto de la publicación
copy-doc-guides-heading = Límites de caracteres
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
copy-doc-cta-present = Llamada a la acción encontrada
copy-doc-cta-missing = Sin llamada a la acción
copy-doc-templates-heading = Plantillas
copy-doc-templates-empty = Aún no hay plantillas.
copy-doc-template-insert-tooltip = Insertar { $name }
copy-doc-tx-update = Editar texto de la publicación
copy-doc-tx-create = Nuevo texto de la publicación
copy-doc-template-failed = No se pudo insertar la plantilla de texto: { $reason }
copy-doc-err-no-active-doc = Elige primero un texto.
copy-doc-err-content-too-large = El texto es demasiado largo (más de 512 KiB).
copy-doc-err-content-nul = El texto tiene caracteres que no se pueden guardar.
copy-doc-err-invalid-content = El texto no se puede guardar así.
copy-doc-err-invalid-tx = No se pudo guardar el texto.
copy-doc-err-invalid-deliverable = El texto pertenece a algo con un nombre no válido.
copy-doc-err-deliverable-not-found = Aquello a lo que pertenece este texto ya no está en el proyecto.
copy-doc-err-invalid-language = El idioma del texto no es válido.
copy-doc-err-path-allocation-failed = No se encontró un nombre de archivo libre en docs/ para el texto.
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
media-kind-font = Fuente
media-missing-reason-not-found = Archivo fuente no encontrado
media-missing-reason-unsafe-path = Ruta de origen no segura
media-missing-reason-not-a-file = La ruta no es un archivo
media-missing-reason-unreadable = Archivo fuente ilegible
media-font-shadowed-badge = Poco usada
media-font-not-loaded-badge = Sin usar
media-font-shadowed-tooltip = El texto usa otra fuente de esta familia en su lugar: una con el mismo estilo, o una que encaja mejor. Primero cuenta el ancho normal, y después que no sea cursiva. Solo una fuente con el mismo estilo puede dibujar los caracteres que le falten a la otra
media-font-not-loaded-tooltip = No se pudo cargar esta fuente, o las fuentes del proyecto son demasiadas o demasiado grandes en conjunto
media-import-path-placeholder = Ruta del archivo…
media-import-button = Importar medios
media-import-tooltip = Importar un archivo de imagen, audio, vídeo o fuente. El original no se modifica.
media-empty-hint = Aún no hay medios.
media-missing-banner-title = Medios faltantes
media-missing-banner-count = { $count ->
    [one] 1 faltante
   *[other] { $count } faltantes
}
media-missing-banner-subtitle = Uno o más archivos enlazados se movieron o desaparecieron. Revincula desde una carpeta o consolida en el proyecto.
media-missing-pill-badge = ! { $count } falt.
media-missing-item-badge = Faltante
media-relink-path-placeholder = Ruta de carpeta o archivo…
media-relink-button = Revincular
media-relink-tooltip = Buscar los medios faltantes en una carpeta o archivo
media-consolidate-button = Copiar al proyecto
media-consolidate-tooltip = Copiar los archivos enlazados al proyecto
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
skills-panel-heading = Habilidades
skills-reload-btn = Recargar
skills-reloading-btn = Recargando…
skills-reload-tooltip = Recargar habilidades desde el disco
skills-scope-global = Todos los proyectos
skills-scope-project = Este proyecto
skills-scope-global-tooltip = Guardar estos ajustes para todos los proyectos
skills-scope-project-tooltip = Guardar estos ajustes solo para este proyecto
skills-source-builtin = Integrada
skills-source-global = Tuya
skills-source-project = Propia de este proyecto
skills-toggle-enabled = Activada
skills-toggle-disabled = Desactivada
skills-toggle-pending = Guardando…
skills-toggle-disable-tooltip = Desactivar habilidad { $name }
skills-toggle-enable-tooltip = Activar habilidad { $name }
skills-empty = No se encontraron habilidades.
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
skills-err-disconnected = Zonda no está conectado.

# Visor de transcripción Whisper clicable (U5c)
transcript-panel-title = Transcripción
transcript-word-count = { $count ->
    [one] { $count } palabra
   *[other] { $count } palabras
}
transcript-lang-badge = Idioma: { $lang }
transcript-playhead-label = Cabezal
transcript-selector-label = Transcripciones
transcript-empty-static-title = Aquí no hay línea de tiempo
transcript-empty-static-body = Las transcripciones pertenecen a entregables temporales. Cambia a uno para ver sus palabras.
transcript-empty-none-title = Sin transcripción cargada
transcript-empty-none-body = Transcribe esta composición para ver aquí sus palabras.
transcript-selection-hint = Haz clic en una palabra para buscar. Usa Rango para marcar varias y luego Cortar.
transcript-selection-summary = { $count ->
    [one] Selección #{ $start } ({ $count } palabra · { $from }–{ $to })
   *[other] Selección #{ $start }–#{ $end } ({ $count } palabras · { $from }–{ $to })
}
transcript-extend-span-btn = Rango
transcript-extend-span-armed = Fin…
transcript-extend-span-tooltip = Luego haz clic en otra palabra para seleccionar todo lo que hay entre ambas.
transcript-mode-delete = Eliminar
transcript-mode-keep = Conservar
transcript-btn-cut = Cortar
transcript-btn-cut-pending = Cortando…
transcript-btn-cut-tooltip = Corta las palabras seleccionadas de la línea de tiempo. Se puede deshacer.
transcript-btn-clear = Limpiar
transcript-btn-undo = Deshacer
transcript-btn-undo-tooltip = Deshacer el último cambio
transcript-word-seek-tooltip = Ir a { $time }
transcript-truncated-notice = Mostrando las primeras { $shown } de { $total } palabras
transcript-cut-tx-label = Corte de transcripción ({ $transcript }: #{ $start }–#{ $end })
transcript-cut-applied-notice = Corte aplicado. Deshacer lo revierte.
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

# Top bar history entry and dismissible error banner
history-open-button = Versiones
error-banner-dismiss = Descartar

# Issue #111 controles del compositor de chat, adjuntos, medios/copia de documentos y búsqueda en transcripción
chat-attach-button = Adjuntar
chat-attach-tooltip = Adjuntar archivos o medios del proyecto
chat-attach-browse = Examinar archivos…
chat-attach-project-media = Imágenes, videos y sonidos
chat-attach-project-docs = Textos
chat-attach-empty-project = Este proyecto aún no tiene imágenes, videos, sonidos ni textos.
chat-attach-search-placeholder = Buscar en este proyecto…
chat-attach-chip-copy-doc = Texto
chat-attach-remove-tooltip = Quitar adjunto
chat-attach-drop-hint = Suelta archivos aquí para adjuntar
chat-recap-notice = { $agent } no puede volver a abrir este chat. Tu próximo mensaje incluirá un resumen.
chat-model-label = Modelo
chat-model-tooltip = Elegir el modelo de esta conversación
chat-effort-label = Esfuerzo
chat-effort-tooltip = Elige cuánto razonamiento dedica el modelo
chat-mode-label = Modo
chat-mode-tooltip = Elige si la IA pregunta antes de hacer algo
chat-mode-fallback-ask = Preguntar
chat-mode-fallback-auto-approve = Aprobar automáticamente
media-browse-button = Examinar…
copy-doc-preview-btn = Vista previa
copy-doc-edit-btn = Editar
copy-doc-preview-tooltip = Verlo como se lee
copy-doc-edit-tooltip = Volver a escribir
copy-doc-preview-aria-label = Cómo se lee el texto
transcript-find-label = Buscar en la transcripción
transcript-find-placeholder = Buscar palabras…
transcript-find-previous = Coincidencia anterior
transcript-find-next = Coincidencia siguiente
transcript-find-close = Cerrar búsqueda

# Controles de actualización automática (rune-update)
updater-ready-button = Actualizar a v{ $version }
updater-ready-tooltip = Reinicia Zonda para instalar la versión { $version }
updater-downloading-label = Actualizando a v{ $version }…
updater-downloading-progress = Actualizando a v{ $version } ({ $percent }%)
updater-installing-label = Reiniciando…
updater-download-required-button = Descargar v{ $version }
updater-download-required-tooltip = Abrir la descarga de la versión { $version }
updater-installed-label = Reiniciar para v{ $version }
updater-error-button = Error al actualizar
updater-error-tooltip = { $reason } — Haz clic para reintentar
updater-export-in-progress = Espera a que terminen las exportaciones activas antes de reiniciar para actualizar.
updater-unsaved-copy-doc = Guarda o descarta lo que cambiaste en el texto y reinicia para actualizar.

# W0-6 Inspector contextual y W0-7 Zoom / Paneo del lienzo
inspector-layer-locked-hint = Desbloquea esta capa para cambiarla.
inspector-reset-btn = Restablecer
inspector-transform-heading = Posición y tamaño
inspector-pos-x-label = Horizontal
inspector-pos-y-label = Vertical
inspector-scale-label = Tamaño
inspector-rotation-label = Giro
inspector-opacity-label = Opacidad
inspector-text-heading = Tipografía
inspector-font-family-label = Letra
inspector-font-size-label = Tamaño del texto
inspector-color-label = Color
inspector-language-label = Idioma
inspector-media-heading = Medio de origen
inspector-media-id-label = Imagen
inspector-dimensions-label = Tamaño
inspector-timing-heading = Tiempos
inspector-clip-in-label = Empieza en
inspector-clip-duration-label = Dura
inspector-clip-source-in-label = Empieza en el archivo en
inspector-clip-rate-label = Velocidad
inspector-audio-readonly-hint = El sonido se cambia en la línea de tiempo, o pidiéndoselo a tu IA.
inspector-page-label = Página
inspector-background-label = Fondo
inspector-select-layer-hint = Elige algo en el lienzo para cambiarlo.
inspector-fps-label = Fotogramas por segundo
inspector-tx-transform-layer = Actualizar transformación de capa
inspector-tx-layer-opacity = Actualizar opacidad de capa
inspector-tx-text-font-size = Actualizar tamaño de fuente
inspector-tx-clip-opacity = Actualizar opacidad de clip
viewport-zoom-reset = Ajustar
viewport-zoom-reset-tooltip = Restablecer el zoom y paneo del lienzo para ajustar (Mod+0)

# B3 Comparación Antes/Después de turnos y deshacer turno en 1 clic
turn-receipt-rev = Rev. { $from } → { $to }
turn-receipt-compare = Comparar
turn-receipt-compare-active = Comparando
turn-receipt-compare-tooltip = Ver el antes y el después lado a lado
turn-receipt-undo = Antes
turn-receipt-undo-tooltip = Volver a como estaba antes de este pedido
turn-receipt-summary-deliverables = { $count ->
    [one] 1 salida
   *[other] { $count } salidas
}
turn-receipt-summary-layers = { $count ->
    [one] 1 capa
   *[other] { $count } capas
}
turn-receipt-summary-clips = { $count ->
    [one] 1 clip
   *[other] { $count } clips
}
turn-receipt-summary-variables = { $count ->
    [one] 1 variable
   *[other] { $count } variables
}
turn-receipt-summary-copy-docs = { $count ->
    [one] 1 texto
   *[other] { $count } textos
}
turn-receipt-summary-generic = Proyecto actualizado
turn-receipt-undo-success = Como estaba antes de este pedido
turn-receipt-undo-failed = No se pudo volver atrás: { $reason }
turn-receipt-err-no-snapshot = No se guardó ninguna versión de antes de este pedido.
viewport-compare-before = Antes
viewport-compare-after = Después
viewport-compare-split = Dividido
viewport-compare-toggle-btn = Antes / Después
viewport-compare-toggle-tooltip = Alternar entre las vistas Dividido, Antes y Después (B)
viewport-compare-exit-btn = Salir
viewport-compare-loading = Dibujando las dos versiones…
viewport-compare-error = No se pudo comparar: { $reason }

# Marcos de margen seguro de texto y avisos de desbordamiento (B2 / #143)
canvas-text-safe-margin-label = Margen seguro de texto
canvas-text-overflow-warning-label = Aviso de desbordamiento de texto
canvas-text-overflow-badge = Desborde +{ $dx }×{ $dy } px
inspector-text-overflow-badge = El texto no entra
inspector-text-overflow-detail = Sobresale { $dx } × { $dy } px

# A1 Configuración de Servidores MCP externos
cmd-category-settings = Configuración
cmd-settings-external-mcp-title = Servidores MCP externos
external-mcp-drawer-title = Servidores MCP externos
external-mcp-empty = Todavía no hay Servidores MCP externos configurados. Agrega un servidor HTTPS o stdio arriba para reenviarlo en las sesiones ACP.
external-mcp-add-heading = Agregar Servidor MCP externo
external-mcp-name-label = Nombre del servidor
external-mcp-transport-http = HTTP
external-mcp-transport-stdio = Stdio
external-mcp-url-label = URL del servidor (https://…)
external-mcp-command-label = Comando ejecutable
external-mcp-args-label = Argumentos (separados por espacio)
external-mcp-secret-key-label = Nombre de cabecera / variable de entorno
external-mcp-secret-value-label = Valor o referencia secreta (p. ej. ${ "{" }env:CLAVE{ "}" })
external-mcp-add-btn = Agregar servidor
external-mcp-toggle-enabled = Habilitado
external-mcp-toggle-disabled = Deshabilitado
external-mcp-edit-btn = Editar
external-mcp-remove-btn = Eliminar
external-mcp-close-btn = Cerrar
external-mcp-loopback-label = Permitir HTTP inseguro en loopback
external-mcp-err-secret-key-required = Ingresa un nombre de cabecera o variable de entorno cuando indiques un valor secreto.
external-mcp-err-secret-value-required = Ingresa un valor o una referencia secreta para esta cabecera o variable de entorno.
external-mcp-notice-saved = Servidor MCP externo guardado: { $name }
external-mcp-notice-toggled = Servidor MCP externo actualizado: { $name }
external-mcp-notice-removed = Servidor MCP externo eliminado: { $name }
external-mcp-action-failed = Error al actualizar MCP externo: { $reason }

layers-kind-shape = Forma
layers-kind-shape-label = Capa de forma
layers-toolbar-add-shape = + Forma
layers-tx-insert-shape = Insertar capa de forma
inspector-shape-heading = Forma
inspector-shape-geometry-label = Forma
inspector-shape-geom-rect = Rectángulo
inspector-shape-geom-ellipse = Elipse
inspector-shape-geom-line = Línea
inspector-shape-fill-label = Relleno
inspector-shape-fill-none = Ninguno
inspector-shape-fill-solid = Sólido
inspector-shape-fill-gradient = Degradado
inspector-shape-gradient-angle-label = Dirección
inspector-shape-var-bound-label = Color de marca
inspector-shape-stroke-label = Contorno
inspector-shape-stroke-none = Sin contorno
inspector-shape-stroke-clear = Quitar
inspector-shape-stroke-add = Añadir
inspector-shape-stroke-width-label = Grosor del contorno
inspector-shape-corner-radius-label = Esquinas redondas
inspector-tx-shape-fill = Actualizar relleno de forma
inspector-tx-shape-stroke = Actualizar trazo de forma
inspector-tx-shape-corner-radius = Actualizar radio de esquina de forma
cmd-shape-insert-rect-title = Insertar forma de rectángulo
cmd-shape-insert-rounded-rect-title = Insertar forma de tarjeta redondeada
cmd-shape-insert-ellipse-title = Insertar forma de elipse
cmd-shape-insert-line-title = Insertar forma de línea

providers-open-button = Proveedores y Claves
providers-drawer-title = Proveedores y Claves API
providers-drawer-close = Cerrar
providers-keys-heading = Claves de usuario guardadas
providers-keys-empty = Aún no hay claves API guardadas. Las claves permanecen en tu configuración personal y nunca entran al proyecto.
providers-key-name-label = Nombre de la clave
providers-key-value-label = Valor secreto
providers-key-save-button = Guardar clave
providers-key-delete-button = Eliminar
providers-key-present-badge = Guardada
providers-key-saved-notice = Clave { $key } guardada de forma segura.
providers-key-deleted-notice = Clave { $key } eliminada.
providers-key-invalid-name = El nombre de clave debe tener entre 1 y 64 letras, dígitos, guiones bajos o guiones.
providers-key-empty-value = El valor secreto no puede estar vacío.
providers-secrets-failed = Error en el almacén de claves: { $reason }

media-jobs-heading = Trabajos de generación multimedia
media-jobs-empty = No hay trabajos de generación multimedia en este proyecto.
media-job-state-queued = En cola
media-job-state-running = En progreso
media-job-state-succeeded = Completado
media-job-state-failed = Fallido
media-job-state-cancelled = Cancelado
media-job-cancel-button = Cancelar trabajo
media-job-progress-percent = { $percent }%
media-job-active-indicator = Trabajos Multimedia ({ $count })
media-jobs-action-failed = Error en el trabajo multimedia: { $reason }

# AI Background Removal & Cutout (matte_segment)
cmd-category-layer = Capa
cmd-layer-remove-background-title = Quitar fondo
inspector-remove-background-button = Quitar fondo
matte-segment-setup-hint = Añade un complemento que quite fondos para usarlo.
matte-segment-running-hint = Quitando el fondo…
matte-segment-select-image-hint = Selecciona una capa de imagen para quitar su fondo.
matte-segment-replace-layer-label = Reemplazar activo de capa
matte-segment-add-layer-above-label = Agregar recorte encima
matte-segment-import-only-label = Solo importar recorte

# Generación de imágenes IA (image_gen), botón en Medios y Paleta de comandos
image-gen-open-button = Generar imagen
image-gen-drawer-title = Generar imagen
image-gen-drawer-close = Cerrar
image-gen-tool-label = Generador de imágenes
image-gen-prompt-label = Descripción (prompt)
image-gen-prompt-placeholder = Describe la imagen que quieres generar…
image-gen-negative-prompt-label = Prompt negativo (opcional)
image-gen-aspect-ratio-label = Relación de aspecto
image-gen-place-on-page-label = Colocar en la página activa
image-gen-submit-button = Generar imagen
image-gen-setup-hint-title = Ningún generador de imágenes configurado
image-gen-setup-hint-body = Agrega un manifiesto de generador de imágenes local o con tu propia clave en tu carpeta de complementos y guarda tu clave API en Proveedores y Claves.
image-gen-open-providers-button = Abrir Proveedores y Claves
image-gen-started-notice = Generación de imagen iniciada. Sigue el progreso en Trabajos Multimedia.
image-gen-err-empty-prompt = Escribe un prompt antes de generar una imagen.
image-gen-err-prompt-too-long = El prompt supera la longitud máxima permitida.
image-gen-err-negative-prompt-too-long = El prompt negativo supera la longitud máxima permitida.
image-gen-err-invalid-request = Revisa el prompt, la relación de aspecto y el destino antes de generar.
image-gen-err-no-tool = Configura un generador de imágenes antes de generar una imagen.
image-gen-palette-subtitle-ready = Genera una imagen rasterizada con una herramienta configurada
image-gen-palette-subtitle-setup = Configura un generador local o BYOK en Proveedores y Claves

# Locución y TTS con IA (audio_synth)
cmd-category-media = Medios
cmd-audio-synth-generate-title = Generar locución
copy-doc-generate-voiceover-btn = Generar locución
copy-doc-generate-voiceover-tooltip = Convertir este texto en voz, como sonido para un vídeo
audio-synth-completed-notice = Locución generada en { $path }.
audio-synth-failed-notice = Error al generar la locución: { $reason }
copy-doc-err-invalid-voiceover-request = Este texto no se puede convertir en voz así.

# Generación de video con IA (video_gen)
cmd-media-generate-video-title = Generar video
video-gen-trigger-button = Generar video
video-gen-drawer-title = Generar video
video-gen-drawer-close = Cerrar
video-gen-prompt-label = Descripción
video-gen-prompt-placeholder = Describe el clip de video que quieres generar…
video-gen-aspect-ratio-label = Relación de aspecto
video-gen-aspect-ratio-placeholder = 16:9
video-gen-duration-label = Duración (s)
video-gen-duration-placeholder = 4
video-gen-seed-label = Semilla
video-gen-seed-placeholder = 42
video-gen-reference-image-label = ID de imagen de referencia
video-gen-reference-image-placeholder = medio-ref
video-gen-end-frame-label = ID de fotograma final
video-gen-end-frame-placeholder = fotograma-final
video-gen-track-id-label = ID de pista destino (opcional)
video-gen-track-id-placeholder = pista-v1
video-gen-timeline-start-label = Posición inicial (ticks): { $ticks }
video-gen-place-on-timeline-label = Colocar en la línea de tiempo
video-gen-submit-button = Generar video
video-gen-jobs-heading = Trabajos de generación de video
video-gen-jobs-empty = Todavía no hay trabajos de generación de video en este proyecto.
video-gen-err-empty-prompt = Escribe una descripción antes de generar un video.
video-gen-err-prompt-too-long = La descripción supera el límite máximo de 4096 bytes.
video-gen-err-invalid-aspect-ratio = La relación de aspecto debe usar formato W:H positivo (por ejemplo 16:9).
video-gen-err-invalid-duration = La duración debe ser un número entero de segundos entre 1 y 60.
video-gen-err-invalid-seed = La semilla debe ser un número entero no negativo.
video-gen-err-negative-start-ticks = La posición inicial en la línea de tiempo no puede ser negativa.
video-gen-err-no-timed-deliverable = Selecciona o crea un entregable de video antes de colocar un clip en la línea de tiempo.
video-gen-err-invalid-field = Uno o más identificadores opcionales no son válidos.
video-gen-started-notice = Trabajo de generación de video { $jobId } iniciado.

# Borrado Mágico y Relleno Generativo (inpaint_edit) Modo de máscara
inpaint-mask-overlay-title = Modo de máscara
inpaint-mask-tool-rect = Caja
inpaint-mask-tool-brush = Pincel
inpaint-mask-clear = Limpiar
inpaint-mask-erase = Borrar
inpaint-mask-fill = Rellenar
inpaint-mask-cancel = Cancelar
inpaint-mask-prompt-placeholder = Instrucción opcional (vacío para Borrado Mágico)
inpaint-mask-hint = Arrastra sobre la imagen para marcar la región. Pulsa Escape para cancelar sin editar.
palette-cmd-inpaint-mask-overlay = Máscara de Borrado Mágico / Relleno Generativo
inpaint-mask-err-no-selected-layer = Selecciona una capa de imagen desbloqueada antes de abrir el modo de máscara.
inpaint-mask-err-layer-not-found = No se encontró la capa de imagen en la página activa.
inpaint-mask-err-not-image-layer = El modo de máscara solo admite capas de imagen.
inpaint-mask-err-layer-locked = Desbloquea esta capa de imagen antes de ejecutar Borrado Mágico o Relleno Generativo.
inpaint-mask-err-layer-hidden = Haz visible esta capa de imagen antes de ejecutar Borrado Mágico o Relleno Generativo.
inpaint-mask-err-empty-mask = Dibuja al menos una región de caja o pincel antes de enviar.
inpaint-mask-err-prompt-too-long = La instrucción supera la longitud máxima permitida.
inpaint-mask-err-invalid-request = La solicitud de máscara no cumple los límites de validación.

# Signing in to an agent (redesign A1)
chat-turn-signed-out = Sin respuesta: la sesión de la IA estaba cerrada. Elige una IA debajo del cuadro de mensaje y vuelve a pedirlo.
chat-turn-signed-out-now = Sin respuesta: tu sesión de { $ai } está cerrada. Inicia sesión en { $ai } aquí abajo para seguir.
chat-turn-signed-out-other = Sin respuesta: la sesión de { $ai } estaba cerrada. Para volver a usar { $ai }, elígelo debajo del cuadro de mensaje.
chat-turn-signed-out-before = Sin respuesta: la sesión de { $ai } estaba cerrada en ese momento.
chat-problem-lost = Zonda se interrumpió. No se ha perdido nada: inténtalo de nuevo.
problem-connection-lost = Zonda se interrumpió. Inténtalo de nuevo.

# Workbench window: top bar, side panes and command bar (redesign F1)
left-tab-project = Proyecto
left-tab-media = Medios
left-tab-brand = Marca
left-heading-outputs = Salidas
left-pane-hide = Ocultar el panel izquierdo
left-pane-show = Mostrar el panel izquierdo
switcher-open-tooltip = Cambiar de proyecto, empezar uno o abrir una carpeta
stage-empty-button = Crear o abrir proyecto
skills-open-tooltip = Lo que la IA sabe hacer
palette-scope-versions = Versiones
palette-scope-projects = Proyectos
palette-scope-messages = Mensajes
palette-placeholder-projects = Busca un proyecto o ponle nombre a uno nuevo
palette-placeholder-filter = Filtrar
palette-token-scope-tooltip = Buscar en todo
palette-token-pick-tooltip = Los comandos actúan primero sobre esto. Pulsa para soltarlo.
palette-group-go-to = Ir a
palette-group-go-back = Volver a una versión
palette-group-start = Empezar o abrir
palette-group-ask = Pedir a tu IA
palette-group-asked = Lo que ya pediste
palette-group-chats = Otros chats
palette-go-versions = Volver a como estaba
palette-go-projects = Cambiar, empezar o abrir uno
palette-go-messages = Lo que pediste
palette-new-project-named = Nuevo proyecto «{ $name }»
palette-new-project-hint = Escribe antes su nombre, o ponlo después
palette-open-folder-hint = Elígela o escribe aquí su ruta
palette-write-again = Escribirlo otra vez
palette-picked-clip = Clip
palette-layer-hide = Ocultar
palette-layer-show = Mostrar
palette-layer-lock = Bloquear
palette-layer-unlock = Desbloquear
palette-layer-forward = Traer adelante
palette-layer-backward = Enviar atrás
palette-clip-earlier = Mover antes
palette-clip-later = Mover después
palette-clip-remove = Quitar y cerrar el hueco
cmd-look-light = Cambiar al aspecto claro
cmd-look-dark = Cambiar al aspecto oscuro

# Chat (redesign R1)
chat-list-tooltip = Conversaciones anteriores
chat-list-search = Buscar conversaciones
chat-list-none = Ninguna conversación tiene esas palabras en su nombre.
chat-list-empty = Todavía no hay conversaciones.
chat-list-more = { $count ->
    [one] 1 más. Búscala para encontrarla.
   *[other] { $count } más. Búscalas para encontrarlas.
}
chat-list-requests = { $count ->
    [one] 1 pedido
   *[other] { $count } pedidos
}
chat-list-nothing-sent = Todavía sin pedidos
chat-list-waits = Espera tu respuesta
chat-rename = Renombrar
chat-rename-tooltip = Renombrar esta conversación (F2)
chat-rename-hint = Nombre automático
chat-rename-failed = No se pudo renombrar la conversación: { $reason }
cmd-chat-rename = Renombrar esta conversación
time-day-today = Hoy
time-day-yesterday = Ayer
time-day-date = { $day } de { $month }
time-day-date-year = { $day } de { $month } de { $year }
chat-sending = Enviando…
chat-steps-failed = { $count ->
    [one] 1 falló
   *[other] { $count } fallaron
}
chat-steps-show = Mostrar lo que hizo la IA
chat-steps-hide = Ocultar lo que hizo la IA
chat-turn-before = Antes
chat-turn-before-tooltip = Volver a como estaba antes de este pedido
chat-turn-after = Después
chat-turn-after-tooltip = Volver a como quedó después de este pedido
chat-turn-after-now = Así está ahora
chat-skill-drop = Quitar esta habilidad del mensaje
skills-pick-tooltip = Usarla en tu próximo mensaje

# R2: conectar una IA, peticiones en espera y la pantalla inicial
ai-name-claude = Claude
ai-name-chatgpt = ChatGPT
ai-name-gemini = Gemini
ai-name-opencode = OpenCode
ai-account-claude = Tu cuenta de Claude
ai-account-chatgpt = Tu cuenta de ChatGPT
ai-account-gemini = Tu cuenta de Google
ai-account-opencode = Modelos gratuitos, sin cuenta
ai-connect-claude = Conecta tu cuenta de Claude
ai-connect-chatgpt = Conecta tu cuenta de ChatGPT
ai-connect-gemini = Conecta tu cuenta de Google
ai-connect-opencode = Conéctala, no necesita cuenta
ai-in-use = En uso
ai-connected = Conectada
ai-on-this-computer = En este equipo
ai-menu-heading = Quién responde
ai-menu-tooltip = Elige qué IA responde
ai-menu-none = Conectar IA
connect-pick-title = ¿Qué IA usas?
connect-pick-title-waiting = ¿Qué IA debe hacerlo?
connect-pick-about = Zonda funciona con la cuenta que ya tienes.
connect-pick-about-long = Zonda funciona con la cuenta que ya tienes. Dile qué quieres hacer y lo hace aquí.
connect-skip = Omitir por ahora
connect-back = Volver
connect-title = Conectando { $name }
connect-title-done = Todo listo
connect-title-not-ready = Aún no se puede usar { $name }
connect-title-not-signed-in = Aún no has iniciado sesión en { $name }
connect-step-ready = Preparar { $name }
connect-step-ready-about = Solo hace falta una vez
connect-step-sign-in = Iniciar sesión
connect-step-sign-in-browser = Se abre una página en tu navegador. Termina allí y esto sigue solo.
connect-step-sign-in-terminal = Abre una terminal, ejecuta este comando e inicia sesión allí. Esto sigue solo.
connect-step-sign-in-elsewhere = Inicia sesión en { $name } desde su propio programa. Esto sigue solo.
connect-step-sign-in-key = Configura tu clave de API en { $name }; Zonda nunca te la pide. Esto sigue solo.
connect-step-connected = Conexión con { $name } lista
connect-open-again = Abrir la página otra vez
connect-cancel = Cancelar
connect-copy = Copiar
connect-copied = Copiado
connect-other-ways = Otra forma de iniciar sesión
connect-try-again = Reintentar
connect-choose-another = Elegir otra
connect-details = Detalles
connect-problem-offline = Este equipo no está conectado a internet.
connect-problem-download = La descarga se detuvo antes de terminar.
connect-problem-node = Hace falta Node.js. Instálalo desde nodejs.org y vuelve a intentarlo.
connect-problem-start = { $name } se cerró antes de responder.
connect-problem-late = Nadie terminó de iniciar sesión, así que Zonda dejó de esperar.
connect-problem-refused = No se pudo iniciar sesión.
connect-problem-lost = Zonda se interrumpió. No se ha perdido nada.
connect-signed-out-title = Se cerró la sesión de { $name }
connect-signed-out-about = Inicia sesión para seguir donde lo dejaste.
connect-sign-in = Iniciar sesión
connect-use-another = Usar otra IA
chat-waiting-about = Espera aquí hasta que haya una IA conectada.
chat-waiting-next = Se envía en cuanto la IA esté libre.
chat-waiting-remove = Quitar
start-title = ¿Qué quieres hacer?
start-bar-placeholder = Describe lo que quieres hacer
start-carousel = Carrusel
start-carousel-about = Páginas para deslizar
start-poster = Póster
start-poster-about = Una imagen fija
start-reel = Reel
start-reel-about = Video vertical
start-wide = Video horizontal
start-wide-about = Para YouTube y la web
start-page-name = Página { $number }
start-using = Usando { $name }. Escribe lo que quieres en la barra de arriba y lo hace.
start-change = Cambiar
start-no-ai = No hay ninguna IA conectada. Puedes hacerlo todo a mano.
start-connect-one = Conectar una
start-open-folder = Abrir una carpeta
start-continue = Continuar { $name }
palette-ask-make = Házmelo

# R4: Editar, Marca y Versiones
edit-place = Posición
edit-words = Texto
edit-bold = Negrita
edit-regular = Normal
edit-align-left = Izquierda
edit-align-center = Centro
edit-align-right = Derecha
edit-effects-heading = Efectos
edit-effect-grade = Película cálida
edit-effect-vignette = Bordes oscuros
edit-captions-heading = Estilo de subtítulos
edit-captions-karaoke = Karaoke
edit-captions-highlight = Palabra resaltada
edit-captions-pop = Pop
edit-duplicate = Duplicar
edit-delete = Eliminar
edit-copy-of = Copia de { $name }
edit-tx-text = Cambiar estilo de texto
edit-tx-words = Cambiar texto
edit-tx-effect-off = Quitar efecto
edit-more = Posición y más
edit-more-open = Abierto
edit-more-closed = Plegado
edit-font-of-brand = Marca
edit-larger = Más grande
edit-smaller = Más pequeño
edit-use-color = Usar el color { $name }
edit-use-font = Usar la letra { $name }
edit-to-left = Alinear a la izquierda
edit-to-center = Alinear al centro
edit-to-right = Alinear a la derecha
edit-center-on-page = Centrar en la página
edit-effect-add = Poner efecto: { $name }
edit-effect-remove = Quitar efecto: { $name }
edit-captions-use = Subtítulos: { $name }
# What becomes of words that somebody else changed, or that could not be saved.
words-changed-meanwhile = Este texto cambió mientras escribías. Se guardará el tuyo.
words-kept-over-other = Este texto cambió mientras escribías. Se guardó el tuyo.
words-kept-over-other-left = El texto cambió mientras escribías. Se guardó el tuyo. Deshacer trae de vuelta el otro.
words-take-other = Usar el otro texto
words-not-saved = No se pudo guardar este texto. Sigue aquí.
words-try-again = Intentar de nuevo
words-not-saved-left = No se pudo guardar tu texto. Vuelve cuando selecciones otra vez su capa.
words-voice-not-saved-left = No se pudo guardar la voz de tu marca. Sigue en Marca.
versions-before-ask = Antes de “{ $ask }”
versions-after-ask = “{ $ask }”
versions-before-ai = Antes de un cambio de tu IA
versions-after-ai = Un cambio de tu IA
versions-kept = Guardada automáticamente
versions-by-zonda = Zonda
versions-before-going-back = Antes de volver a { $name }
versions-before-going-back-earlier = Antes de volver a una versión anterior
# When something happened. The versions and the chat both say it like this.
time-just-now = Ahora mismo
time-minutes-ago = { $count ->
    [one] Hace 1 minuto
   *[other] Hace { $count } minutos
}
time-today = Hoy, { $time }
time-yesterday = Ayer, { $time }
time-date = { $day } de { $month }, { $time }
time-date-year = { $day } de { $month } de { $year }, { $time }
time-month-1 = enero
time-month-2 = febrero
time-month-3 = marzo
time-month-4 = abril
time-month-5 = mayo
time-month-6 = junio
time-month-7 = julio
time-month-8 = agosto
time-month-9 = septiembre
time-month-10 = octubre
time-month-11 = noviembre
time-month-12 = diciembre
versions-go-back-to = Volver a { $name }
versions-compare = Comparar
versions-compare-tooltip = Verla lado a lado con cómo está ahora
preview-says = Vista previa: { $name }
brand-colors = Colores
brand-fonts = Tipografías
brand-logo = Logo
brand-voice = Voz
brand-add = Añadir
brand-edit = Editar
brand-remove = Quitar
brand-remove-named = Quitar { $name }
brand-everywhere = Lo cambia en todos los sitios donde se usa.
brand-mix-hue = Tono
brand-mix-strength = Intensidad
brand-mix-light = Brillo
brand-empty = Este proyecto aún no tiene colores ni tipografías propios. Toma los que ya usa y, si después cambias uno, cambiará en todas partes.
brand-empty-design = Este proyecto aún no tiene colores ni tipografías propios. Añade un color, o pon algo en una página para tomarlos de ahí.
brand-take = Usar los del diseño
brand-color-primary = Principal
brand-color-accent = Acento
brand-color-secondary = Secundario
brand-color-text = Texto
brand-color-surface = Superficie
brand-color-background = Fondo
brand-color-numbered = Color { $number }
brand-font-heading = Títulos
brand-font-text = Texto
brand-font-mono = Ancho fijo
brand-font-numbered = Tipografía { $number }
brand-logo-choose = Elegir
brand-logo-replace = Cambiar
brand-logo-add = Añadir el logo a esta página
brand-logo-reel = Abre una página para añadirle el logo. Todavía no puede ir en un reel.
brand-logo-none = Elige una de las imágenes del proyecto y la tendrás siempre a mano aquí.
brand-logo-no-pictures = Este proyecto aún no tiene imágenes.
brand-logo-import = Ir a Medios
brand-voice-hint = Cómo habla tu marca. Tu IA lee esto.
brand-voice-placeholder = Cercana y breve.
brand-tx-use = Usar un color o tipografía de la marca
brand-tx-change = Cambiar la marca
brand-hex-wrong = Eso no es un color. Escribe seis cifras, como #2F6FED.
brand-hex-not-saved = No se pudo guardar este color. Pulsa Intro para intentarlo de nuevo.
brand-hex-kept-over = Este color cambió mientras escribías. Se guardó el tuyo. Deshacer trae de vuelta el otro.
# Tipografías, nombres, qué hace quitar y un logo que ya no está.
brand-name = Nombre
brand-name-not-saved = No se pudo guardar este nombre. Pulsa Intro para intentarlo de nuevo.
brand-rename = Cambiar un nombre de la marca
brand-uses-none = Todavía no se usa en ningún sitio.
brand-uses = { $count ->
    [one] Se usa en 1 sitio. Sin él conserva su aspecto y ya no cambia con la marca.
   *[other] Se usa en { $count } sitios. Sin él conservan su aspecto y ya no cambian con la marca.
}
brand-uses-many = Se usa en { $count } sitios. Son demasiados para quitarlo de una vez: cambia antes algunos de ellos.
brand-logo-gone = No se encuentra la imagen del logo. Vuelve a localizar el archivo en Medios, o pulsa Cambiar para elegir otra.
brand-logo-find = Buscarla en Medios
# The sizes that Zonda brings itself. Those of plugins keep their own names.
size-name-9-16 = Video vertical (9:16)
size-name-4-5 = Publicación vertical (4:5)
size-name-1-1 = Publicación cuadrada (1:1)
size-name-16-9 = Video horizontal (16:9)

# R1: la conversación, segunda ronda
chat-permission-question-in = ¿Permitir que { $agent } haga esto en “{ $name }”?
chat-went-before = Se deshicieron este pedido y todo lo que vino después. Con Ctrl+Z vuelve.
chat-went-after = Se deshizo todo lo que vino después de este pedido. Con Ctrl+Z vuelve.
skills-off = Desactivada
skills-off-tooltip = Esta habilidad está desactivada. Actívala para usarla.
