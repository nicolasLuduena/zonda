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
switcher-outputs-count = { $count ->
    [one] 1 salida
   *[other] { $count } salidas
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
switcher-all-projects = Todos los proyectos…
switcher-new-project-menu = Nuevo proyecto…
switcher-open-folder-menu = Abrir una carpeta…
switcher-needs-approval = Necesita aprobación
switcher-menu-label = Menú de proyectos
switcher-project-more = Opciones del proyecto { $name }
switcher-project-more-tooltip = Opciones del proyecto
switcher-project-archive = Archivar
switcher-project-unarchive = Desarchivar
switcher-project-archived-badge = Archivado
switcher-archived-toggle = Archivados ({ $count })
switcher-archived-toggle-tooltip = Mostrar u ocultar proyectos archivados
switcher-archived-heading = Archivados
switcher-archive-failed = No se pudo actualizar el estado de archivo del proyecto: { $reason }
palette-archived-toggle-show = Mostrar archivados ({ $count })
palette-archived-toggle-hide = Ocultar archivados ({ $count })

# Proyectos temporales (#190)
scratch-start-without-project = Empezar sin proyecto
scratch-start-without-project-hint = Prueba una idea ahora y decide luego si conservarla
scratch-temporary-badge = Temporal
scratch-keep-button = Conservar proyecto…
scratch-keep-button-tooltip = Pon nombre a este proyecto temporal y muévelo a tu carpeta de proyectos
scratch-default-title = Sin título
scratch-leave-title = ¿Conservar este proyecto?
scratch-keep-only-title = Conservar proyecto
scratch-holds-summary = Este proyecto temporal tiene { $items }.
scratch-holds-deliverables = { $count ->
    [one] 1 entregable
   *[other] { $count } entregables
}
scratch-holds-chats = { $count ->
    [one] 1 chat
   *[other] { $count } chats
}
scratch-holds-media = { $count ->
    [one] 1 archivo multimedia
   *[other] { $count } archivos multimedia
}
scratch-holds-copy-docs = { $count ->
    [one] 1 documento de texto
   *[other] { $count } documentos de texto
}
scratch-holds-other-edits = cambios sin guardar
scratch-list-two = { $a } y { $b }
scratch-list-pair = { $a }, { $b }
scratch-agent-working-note = Un agente está trabajando. Al conservarlo, la carpeta se moverá cuando termine su turno; al descartarlo, se detendrá de inmediato.
scratch-agent-working-keep-only-note = Un agente está trabajando. El proyecto pasa a ser permanente ahora y su carpeta se moverá cuando termine su turno.
scratch-name-label = Nombre del proyecto
scratch-name-placeholder = Nombre del proyecto…
scratch-action-keep = Conservar
scratch-action-discard = Descartar
scratch-action-decide-later = Decidir luego
scratch-action-cancel = Cancelar
scratch-err-empty-name = Escribe un nombre para conservar el proyecto.
scratch-keep-failed = No se pudo conservar el proyecto: { $reason }
scratch-discard-failed = No se pudo descartar el proyecto: { $reason }
scratch-create-failed = No se pudo iniciar el proyecto temporal: { $reason }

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
palette-command-unsupported = El comando «{ $id }» no es compatible con esta versión de Zonda. Actualiza Zonda o elige otro comando.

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
timeline-track-text = Texto
timeline-track-shapes = Formas
timeline-action-split = Dividir
timeline-action-split-tooltip = Dividir el clip seleccionado en el instante exacto del cabezal
timeline-action-trim-in = Recortar el inicio
timeline-action-trim-in-tooltip = Recortar el inicio del clip en ticks exactos
timeline-action-trim-out = Recortar el final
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
timeline-text-add = Añadir texto
timeline-text-add-tip = Pone un título en la imagen donde está el cabezal
timed-text-name = Título
timed-text-new-words = Tu título
timeline-clip-tooltip = Seleccionar clip { $name } ({ $start } · { $duration })
timeline-scrub-tooltip = Arrastra para desplazarte
deliverable-kind-timed = Temporal
deliverable-kind-static = Estática
deliverable-switch-tooltip = Cambiar a { $name }

# Kits de marca y preajustes de plataforma (U3d)
cmd-category-brand-kit = Kit de marca
cmd-category-platform-preset = Tamaño
cmd-brand-kit-apply-title = Aplicar kit de marca
cmd-brand-kit-apply-item = Aplicar kit de marca: { $name }
cmd-platform-preset-apply-title = Cambiar el tamaño
cmd-platform-preset-apply-item = Cambiar el tamaño a { $name }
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
file-watch-limited = El sistema no deja que Zonda vigile más carpetas. Los medios que cambian se siguen actualizando solos. Si cambias complementos o habilidades, recárgalos a mano.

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
time-travel-restoring = Volviendo…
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
cmd-view-toggle-safe-zones-title = Mostrar u ocultar zonas seguras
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
export-deliverables-heading = ¿Qué quieres guardar?
export-select-all = Elegir todo
export-no-deliverables = Aún no hay nada que exportar. Haz primero una página o un vídeo.
export-no-project = Abre o crea primero un proyecto.
export-profile-heading = Tipo de archivo
export-profile-mp4-label = MP4
export-profile-mp4-desc = Se ve en todas partes. Imagen H.264, sonido AAC a 48 kHz.
export-profile-png-label = PNG
export-profile-png-desc = Colores exactos y texto nítido. Admite transparencia. Archivos más grandes.
export-profile-jpg-label = JPG
export-profile-jpg-desc = Archivos pequeños para fotos, aceptados en todas partes.
export-profile-webp-label = WebP
export-profile-webp-desc = Los archivos más pequeños, para sitios web.
export-profile-pdf-label = PDF
export-profile-pdf-desc = Un documento con todas las páginas, listo para compartir o imprimir.
export-start-button = Elige algo que exportar
export-start-selected-button = Exportar { $count } cosas
export-jobs-heading = Tus archivos
export-jobs-empty = Lo que exportes aparece aquí.
export-state-queued = Esperando
export-state-running = En marcha
export-state-completed = Listo
export-state-failed = No funcionó
export-state-cancelled = Cancelado
export-job-progress-frames = { $percent }% · fotograma { $current } de { $total }
export-job-progress-images = { $percent }% · imagen { $current } de { $total }
export-cancel-button = Cancelar
export-reveal-button = Mostrar en la carpeta
export-reveal-ready = Tu archivo es { $path } en la carpeta del proyecto
export-reveal-ready-elsewhere = Tu archivo es { $path }
export-place = Se guarda en
export-place-own = La carpeta del proyecto
export-place-use-own = Usar la carpeta del proyecto
export-why-no-folder = La carpeta de exportación ya no está ahí, o es un enlace. Elige otra.
export-reveal-failed = No se pudo abrir la carpeta: { $reason }
export-action-failed = La exportación no funcionó. { $reason }

# Selección, arrastre y escala interactiva de capas en el lienzo (U4b)
canvas-selection-bounds-label = Límites de la capa seleccionada
canvas-handle-top-left-label = Escalar esquina superior izquierda
canvas-handle-top-right-label = Escalar esquina superior derecha
canvas-handle-bottom-left-label = Escalar esquina inferior izquierda
canvas-handle-bottom-right-label = Escalar esquina inferior derecha
canvas-handle-left-label = Cambiar el ancho desde el lado izquierdo
canvas-handle-right-label = Cambiar el ancho desde el lado derecho
canvas-handle-top-label = Cambiar el alto desde arriba
canvas-handle-bottom-label = Cambiar el alto desde abajo
canvas-handle-text-left-label = Cambiar el ancho del texto desde el lado izquierdo
canvas-handle-text-right-label = Cambiar el ancho del texto desde el lado derecho
canvas-handle-corner-tooltip = Arrastra para cambiar el tamaño. Mantén Mayús para cambiar las proporciones. Con el teclado: flechas para 1 píxel, Mayús+flechas para 10.
canvas-handle-side-tooltip = Arrastra para estirar. Con el teclado: flechas para 1 píxel, Mayús+flechas para 10.
canvas-handle-text-tooltip = Arrastra para que las palabras ocupen otro ancho. Con el teclado: flechas para 1 píxel, Mayús+flechas para 10.
canvas-tx-wrap-text = Cambiar ancho del texto
canvas-text-width-readout = Capa { $name } · Ancho { $width } px
canvas-tx-move-layer = Mover capa
canvas-tx-scale-layer = Escalar capa
canvas-selection-readout = Capa { $name } · X { $x } · Y { $y } · Escala { $scaleX }% × { $scaleY }%
canvas-clip-bounds-label = Clip seleccionado
canvas-clip-readout = { $name } · X { $x } · Y { $y } · Escala { $scaleX }% × { $scaleY }%
canvas-tx-move-clip = Mover clip en la imagen
canvas-tx-scale-clip = Cambiar tamaño del clip
canvas-rotate-label = Rotar
canvas-rotate-tooltip = Arrastra alrededor para rotar. Mantén Mayús para pasos de { $step }°. Con el teclado: flechas para 1°, Mayús+flechas para { $step }°.
canvas-tx-rotate-layer = Rotar capa
canvas-tx-rotate-clip = Rotar clip

# Gestión de entregables en la barra lateral izquierda (U3a)
deliverables-rename-button = Renombrar
deliverables-rename-placeholder = Nuevo nombre…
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
chat-turn-status-failed = No funcionó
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
chat-queue = Poner en cola
chat-queue-tooltip = Enviar cuando la IA termine (Intro)
chat-steer = Redirigir
chat-steer-tooltip = Detener a la IA y enviar esto ahora (Mod+Intro)
chat-action-failed = Error en el chat: { $reason }
chat-turn-interrupted = Esta respuesta se detuvo antes de terminar.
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
layers-empty-no-composition = Aquí aparecerá de qué está hecha tu salida.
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
layers-move-up-tooltip = Trae { $name } un lugar hacia delante, Alt+Arriba
layers-move-down-label = Bajar capa
layers-move-down-tooltip = Lleva { $name } un lugar hacia atrás, Alt+Abajo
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
copy-doc-close-warning-title = Se perderá texto sin guardar
copy-doc-close-warning-body = { $count ->
    [one] Tienes { $count } borrador sin guardar que no se pudo guardar para recuperación. Si cierras Zonda ahora, se perderá.
   *[other] Tienes { $count } borradores sin guardar que no se pudieron guardar para recuperación. Si cierras Zonda ahora, se perderán.
}
copy-doc-close-warning-projects = { $count ->
    [one] Proyecto: { $projects }
   *[other] Proyectos: { $projects }
}
copy-doc-close-warning-go-back-btn = Volver
copy-doc-close-warning-discard-btn = Descartar y cerrar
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
copy-doc-err-invalid-project = La carpeta del proyecto abierto no es válida.
copy-doc-err-invalid-template = La plantilla elegida no es válida.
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
media-kind-animation = Animación
media-animation-source = Renderizada desde { $path }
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
media-import-undrawn-notice = Importado: { $name }. No se dibuja: { $parts }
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
media-hover-preview-mute = Silenciar vista previa
media-hover-preview-unmute = Activar sonido de la vista previa
media-hover-preview-no-audio = Sin pista de audio
media-hover-preview-label = Vista previa de { $name }
media-search-placeholder = Buscar medios…
media-search-clear = Borrar búsqueda
media-search-empty = No se encontraron medios coincidentes.
media-section-yours = Tuyos
media-section-library = Biblioteca
media-library-row-templates = Plantillas
media-library-row-photos = Fotos
media-library-row-clips = Clips
media-library-row-sounds = Sonidos
media-library-row-stickers = Stickers
media-library-kind-template = Plantilla
media-library-kind-photo = Foto
media-library-kind-clip = Clip
media-library-kind-sound = Sonido
media-library-kind-sticker = Sticker
media-template-title = Añade tus clips
media-template-subtitle = Elige videos y fotos para llenar esta plantilla. Zonda los corta al ritmo.
media-template-places = { $count ->
    [one] 1 espacio
   *[other] { $count } espacios
}
media-template-pick = Elegir videos y fotos
media-template-applying = Creando reel…
media-template-cancel = Cancelar
media-template-listen = Escuchar
media-template-close = Cerrar
media-template-tx-apply = Aplicar plantilla { $name }
media-template-applied-notice = Creado { $name }
media-template-err-apply = No se pudo crear el reel: { $reason }
media-template-texts-heading = Textos
media-template-texts-hint = Opcional. Los campos vacíos mantienen su texto de ejemplo.
media-template-text-shrunk = Reducido para caber ({ $count }/{ $max })
media-template-text-overflow = Demasiado largo ({ $count }/{ $max }) — reducido, aún puede desbordar
media-template-preview-badge = Vista previa en vivo
export-example-text-badge = Texto de ejemplo
export-example-text-note = Aún usa texto de ejemplo: { $names }
export-example-text-warning = Exportando con texto de ejemplo sin cambiar ({ $names }). Puedes editarlo cuando quieras y volver a exportar.
media-library-preview-coming = Obteniendo la vista previa…
media-library-about = Acerca de este elemento
media-library-about-author = Autor
media-library-about-source = Fuente
media-library-about-licence = Licencia
media-library-about-licence-page = Página de licencia
media-library-about-checked = Fecha de revisión
media-library-about-close = Cerrar
media-library-adding = Añadiendo…
media-library-added-notice = Añadido { $name }
media-library-needs-internet = Necesita internet.
media-library-err-hash = El archivo descargado no coincide con su suma de verificación esperada, por lo que no se cambió nada.
media-library-err-oversized = El archivo de la biblioteca superó el tamaño permitido, por lo que no se cambió nada.
media-library-err-malformed-index = No se pudo leer el catálogo de la biblioteca, por lo que se mantuvo la lista anterior.
media-library-err-redirect = El servidor de la biblioteca redirigió la solicitud, lo cual no está permitido.
media-library-err-connection = No se pudo conectar con la biblioteca en este momento.
media-library-err-unavailable = Ese elemento de la biblioteca no está disponible en este momento. Vuelve a intentarlo más tarde o elige otro elemento.
media-library-offline-badge = Sin conexión
media-library-tx-add = Añadir { $name }

# Panel de habilidades configurables en la barra lateral y recarga de complementos (U3e)
cmd-category-plugins = Complementos
cmd-plugins-reload-title = Buscar complementos y habilidades nuevos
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
transcript-lang-badge = En { $lang }
transcript-playhead-label = Ahora
transcript-selector-label = Transcripciones
transcript-empty-static-title = Las imágenes fijas no tienen palabras
transcript-empty-static-body = Abre un vídeo para ver lo que se dice en él.
transcript-empty-none-title = Aún no hay palabras
transcript-empty-none-body = Pide a la IA que transcriba este vídeo. Después podrás cortarlo por sus palabras.
transcript-selection-hint = Pulsa una palabra para ir ahí y elegirla
transcript-selection-summary = { $count ->
    [one] 1 palabra, { $time }: «{ $words }»
   *[other] { $count } palabras, { $time }: «{ $words }»
}
transcript-btn-cut = Cortar estas palabras
transcript-btn-cut-pending = Cortando…
transcript-word-seek-tooltip = Ir a { $time }
transcript-truncated-notice = Mostrando las primeras { $shown } de { $total } palabras
transcript-cut-tx-label = Cortar { $count ->
    [one] 1 palabra
   *[other] { $count } palabras
}
transcript-cut-applied-notice = Cortado. Deshacer recupera las palabras.
transcript-cut-failed = No se pudieron cortar las palabras: { $reason }
transcript-err-comp-not-found = { $id } ya no está en este proyecto.
transcript-err-comp-not-timed = { $id } es una imagen fija, así que no hay nada que cortar.
transcript-err-not-found = La transcripción { $id } ya no está en este proyecto.
transcript-err-doc-not-loaded = Las palabras de { $id } aún se están cargando.
transcript-err-no-selection = Elige primero al menos una palabra.
transcript-err-word-out-of-range = La palabra { $index } no existe: hay { $count }.
transcript-err-cannot-delete-all = No puedes cortar las { $count } palabras. Deja al menos una.
transcript-err-no-removable-ranges = Estas palabras ocupan todo el vídeo, así que no hay nada que cortar.
transcript-err-exceeds-duration = Las palabras siguen después de que acabe el vídeo.
transcript-err-trimmed-or-retimed = Este clip está recortado al principio, estas palabras quedaron fuera o va a otra velocidad. Aquí no se pueden cortar.
transcript-err-shared-across-compositions = La transcripción { $transcript } también se usa en { $other }, y un corte la estropearía.
transcript-err-protocol = No se pudo hacer el corte: { $reason }
transcript-err-stale-project = Se abrió otro proyecto antes de hacer el corte.

# Top bar history entry and dismissible error banner
history-open-button = Versiones
error-banner-dismiss = Descartar

# Issue #111 controles del compositor de chat, adjuntos, medios/copia de documentos y búsqueda en transcripción
chat-attach-button = Adjuntar
chat-attach-tooltip = Adjuntar archivos o medios del proyecto
chat-attach-browse = Examinar archivos…
chat-attach-project-media = Imágenes, vídeos y sonidos
chat-attach-project-docs = Textos
chat-attach-empty-project = Este proyecto aún no tiene imágenes, vídeos, sonidos ni textos.
chat-attach-search-placeholder = Buscar en este proyecto…
chat-attach-chip-copy-doc = Texto
chat-attach-remove-tooltip = Quitar adjunto
chat-attach-drop-hint = Suelta archivos aquí para adjuntar
# On the chip of a pasted image, and in brackets in the words that refer to it.
chat-image-label = Imagen { $number }
chat-paste-no-project = Abre un proyecto antes de pegar imágenes.
chat-paste-too-many-attachments = Puedes adjuntar hasta { $max } archivos a la vez.
chat-paste-image-too-large = Esa imagen sigue siendo demasiado grande para adjuntarla después de reducirla.
chat-paste-image-invalid = No se pudo leer la imagen pegada.
chat-paste-image-save-failed = No se pudo guardar la imagen pegada en este proyecto.
chat-paste-files-invalid = No se pudieron adjuntar los archivos pegados.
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
updater-notice-label = v{ $version } disponible
updater-notice-open = Ver versión
updater-notice-open-tooltip = Abrir la página de GitHub de Zonda v{ $version }
updater-notice-dismiss = Descartar aviso de actualización de la v{ $version }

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
inspector-animation-heading = Animación
inspector-animation-hint = Hecha a partir de un archivo de este proyecto. Pídele un cambio a la IA, o edita el archivo, y vuelve a renderizarla.
inspector-animation-render = Volver a renderizar
inspector-animation-rendering = Renderizando…
inspector-animation-show = Mostrar el archivo
inspector-animation-show-failed = No se pudo mostrar el archivo de esta animación. Quizá se movió o se eliminó.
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
external-mcp-edit-heading = Editando Servidor MCP externo: { $name }
external-mcp-save-btn = Guardar cambios
external-mcp-cancel-edit-btn = Cancelar
external-mcp-secret-add-btn = Agregar cabecera / variable
external-mcp-secret-kept-placeholder = Dejar vacío para mantener el valor guardado
external-mcp-secret-remove-btn = Quitar
external-mcp-err-name-required = Ingresa un nombre de servidor.
external-mcp-err-endpoint-required = Ingresa una URL de servidor o un comando ejecutable.
external-mcp-err-duplicate-secret-key = Nombre duplicado de cabecera o variable de entorno: { $key }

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

providers-open-button = Servicios de IA
providers-keys-heading = Claves guardadas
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
media-gen-busy-button = Generando…
media-gen-no-reason = el generador no dio ningún motivo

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
image-gen-place-no-page-hint = No hay ninguna página abierta donde colocarla. La imagen solo se añade a Medios.
image-gen-submit-button = Generar imagen
image-gen-setup-hint-title = Ningún generador de imágenes configurado
image-gen-setup-hint-body = Agrega un generador de imágenes a tu carpeta de complementos y guarda su clave en Ajustes, en Avanzado.
image-gen-open-providers-button = Abrir Ajustes
image-gen-started-notice = Generación de imagen iniciada. Sigue el progreso en Trabajos Multimedia.
image-gen-running-notice = Generando la imagen… { $percent }%
image-gen-succeeded-notice = Imagen generada. Búscala en Medios.
image-gen-failed-notice = Error al generar la imagen: { $reason }
image-gen-cancelled-notice = Generación de imagen cancelada.
image-gen-err-empty-prompt = Escribe un prompt antes de generar una imagen.
image-gen-err-prompt-too-long = El prompt supera la longitud máxima permitida.
image-gen-err-negative-prompt-too-long = El prompt negativo supera la longitud máxima permitida.
image-gen-err-invalid-request = Revisa el prompt, la relación de aspecto y el destino antes de generar.
image-gen-err-no-tool = Configura un generador de imágenes antes de generar una imagen.
image-gen-palette-subtitle-ready = Describe una imagen y la IA la crea
image-gen-palette-subtitle-setup = Configura una en Ajustes

# Locución y TTS con IA (audio_synth)
cmd-category-media = Medios
cmd-audio-synth-generate-title = Generar locución
copy-doc-generate-voiceover-btn = Generar locución
copy-doc-generate-voiceover-tooltip = Convertir este texto en voz, como sonido para un vídeo
audio-synth-completed-notice = Locución generada en { $path }.
audio-synth-failed-notice = Error al generar la locución: { $reason }
copy-doc-err-invalid-voiceover-request = Este texto no se puede convertir en voz así.

# Generación de vídeo con IA (video_gen)
cmd-media-generate-video-title = Generar vídeo
video-gen-trigger-button = Generar vídeo
video-gen-drawer-title = Generar vídeo
video-gen-drawer-close = Cerrar
video-gen-prompt-label = Descripción
video-gen-prompt-placeholder = Describe el clip de vídeo que quieres generar…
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
video-gen-submit-button = Generar vídeo
video-gen-jobs-heading = Trabajos de generación de vídeo
video-gen-jobs-empty = Todavía no hay trabajos de generación de vídeo en este proyecto.
video-gen-err-empty-prompt = Escribe una descripción antes de generar un vídeo.
video-gen-err-prompt-too-long = La descripción supera el límite máximo de 4096 bytes.
video-gen-err-invalid-aspect-ratio = La relación de aspecto debe usar formato W:H positivo (por ejemplo 16:9).
video-gen-err-invalid-duration = La duración debe ser un número entero de segundos entre 1 y 60.
video-gen-err-invalid-seed = La semilla debe ser un número entero no negativo.
video-gen-err-negative-start-ticks = La posición inicial en la línea de tiempo no puede ser negativa.
video-gen-err-no-timed-deliverable = Selecciona o crea un entregable de vídeo antes de colocar un clip en la línea de tiempo.
video-gen-err-invalid-field = Uno o más identificadores opcionales no son válidos.
video-gen-started-notice = Trabajo de generación de vídeo { $jobId } iniciado.
video-gen-running-notice = Generando el vídeo… { $percent }%
video-gen-succeeded-notice = Vídeo generado. Búscalo en Medios.
video-gen-failed-notice = Error al generar el vídeo: { $reason }
video-gen-cancelled-notice = Generación de vídeo cancelada.

# Borrado Mágico y Relleno Generativo (inpaint_edit) Modo de máscara
inpaint-mask-overlay-title = Marca lo que debe cambiar
inpaint-mask-tool-rect = Caja
inpaint-mask-tool-brush = Pincel
inpaint-mask-clear = Empezar de nuevo
inpaint-mask-erase = Quitarlo
inpaint-mask-fill = Sustituirlo
inpaint-mask-cancel = Cancelar
inpaint-mask-prompt-placeholder = ¿Qué debe haber en su lugar?
inpaint-mask-hint = Arrastra sobre lo que sobra. Luego quítalo o di qué va en su lugar.
palette-cmd-inpaint-mask-overlay = Borrar o cambiar parte de una imagen
inpaint-mask-err-no-selected-layer = Elige primero una imagen que no esté bloqueada.
inpaint-mask-err-layer-not-found = Esa imagen ya no está en esta página.
inpaint-mask-err-not-image-layer = Esto solo funciona con imágenes.
inpaint-mask-err-layer-locked = La imagen está bloqueada. Desbloquéala primero.
inpaint-mask-err-layer-hidden = La imagen está oculta. Muéstrala primero.
inpaint-mask-err-empty-mask = Marca primero algo en la imagen.
inpaint-mask-err-prompt-too-long = Ese texto es demasiado largo.
inpaint-mask-err-invalid-request = No se puede hacer tal como está marcado. Empieza de nuevo y márcalo otra vez.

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
right-pane-hide = Ocultar el panel derecho
right-pane-show = Mostrar el panel derecho
rail-left-label = Barra de actividad izquierda
rail-right-label = Barra de actividad derecha
rail-view-tooltip = { $name } ({ $shortcut })
rail-view-hide-tooltip = Ocultar { $name } ({ $shortcut })
rail-reset-layout = Restablecer disposición de barras
rail-reset-layout-subtitle = Restaurar las barras de actividad izquierda y derecha por defecto
rail-drop-zone-label = Soltar aquí para acoplar en este lado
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

# R3: the left pane, Project and Media.
outputs-new = Nueva
outputs-new-tooltip = Crear algo nuevo
outputs-empty = ¿Qué quieres hacer? Aparecerá aquí.
outputs-new-carousel = Carrusel
outputs-new-poster = Póster
outputs-new-reel = Reel vertical
outputs-new-wide = Vídeo horizontal
outputs-about-carousel = Páginas para deslizar
outputs-about-poster = Una sola imagen
outputs-about-reel = Vídeo vertical
outputs-about-wide = Para YouTube y la web
outputs-tx-new-carousel = Nuevo carrusel
outputs-tx-new-poster = Nuevo póster
outputs-tx-new-reel = Nuevo reel
outputs-tx-new-wide = Nuevo vídeo horizontal
outputs-page-word = Página
outputs-kind-carousel = Carrusel
outputs-kind-poster = Póster
outputs-kind-reel = Reel
outputs-kind-video = Vídeo
outputs-long-carousel = { $count ->
    [one] Carrusel, 1 página
   *[other] Carrusel, { $count } páginas
}
outputs-long-reel = { $count ->
    [one] Reel, 1 segundo
   *[other] Reel, { $count } segundos
}
outputs-long-video = { $count ->
    [one] Vídeo, 1 segundo
   *[other] Vídeo, { $count } segundos
}
outputs-more = Qué hacer con { $name }
outputs-more-tooltip = Renombrar, duplicar o eliminar
outputs-rename-help = Intro guarda el nombre nuevo; Escape deja el anterior
outputs-duplicate = Duplicar
outputs-delete = Eliminar
outputs-copy-name = { $name } (copia)
outputs-tx-duplicate = Duplicar { $name }
outputs-tx-delete = Eliminar { $name }
layers-caption-words = { $count ->
    [one] { $count } palabra
   *[other] { $count } palabras
}
media-heading = En este proyecto
media-import-short = Importar
media-working = Un momento…
media-more = Más formas de obtener archivos
media-generate-picture = Generar una imagen…
media-generate-video = Generar un vídeo…
media-set-up-video = Configurar la generación de vídeo…
media-type-path = Escribir la ruta de un archivo…
media-type-folder = Escribir la carpeta de los que faltan…
media-empty = Las imágenes, los vídeos, los sonidos y las fuentes que importes aparecen aquí, listos para usarlos en tus salidas. Tus archivos quedan como están.
media-empty-import = Importar archivos…
media-cant-find-why = Se movieron, se renombraron o se borraron. Elige la carpeta donde están ahora.
media-find-button = Buscarlos…
media-find-folder-title = Carpeta con los archivos que faltan
media-find-one-title = ¿Dónde está ahora este archivo?
media-picture-coming = Su imagen está en camino
media-tx-add = Añadir { $name }
media-add-failed = No se pudo añadir: { $reason }
media-cant-no-output = Crea primero una salida
media-cant-reading = Leyéndolo…
media-cant-unreadable = No se puede leer
media-cant-needs-reel = Va en un reel
media-cant-needs-text = Elige un texto
media-cant-text-locked = Texto bloqueado
media-cant-font-bound = La marca la define
media-cant-refused = No se pudo añadir
media-cant-find = { $count ->
    [one] No se encuentra 1 archivo
   *[other] No se encuentran { $count } archivos
}
media-import-many-notice = { $count ->
    [one] Se importó 1 archivo
   *[other] Se importaron { $count } archivos
}

# Chat (redesign R1)
chat-list-tooltip = Conversaciones anteriores
chat-list-empty = Todavía no hay conversaciones.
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

# R5: el reproductor, la línea de tiempo, la transcripción, la máscara y la exportación
r5-player-play = Reproducir
r5-player-play-tip = Reproducir (Espacio)
r5-player-pause = Pausar
r5-player-pause-tip = Pausar (Espacio)
r5-player-start = Ir al inicio
r5-player-start-tip = Ir al inicio (Inicio)
r5-player-back = Un fotograma atrás
r5-player-back-tip = Un fotograma atrás (←)
r5-player-forward = Un fotograma adelante
r5-player-forward-tip = Un fotograma adelante (→)
r5-player-loop = Repetir
r5-player-loop-tip = Volver a empezar al final (L)
r5-player-mute = Quitar el sonido
r5-player-mute-tip = Quitar el sonido (M)
r5-player-unmute = Activar el sonido
r5-player-unmute-tip = Activar el sonido (M)
r5-player-volume = Volumen
r5-player-volume-tip = Volumen: { $percent } %
r5-player-volume-wheel = Volumen: { $percent } %. Gira la rueda para cambiarlo
r5-player-now = Dónde estás
r5-player-now-of = Dónde estás. El vídeo entero dura { $whole }
r5-player-whole = Duración total
r5-player-unseen = No se puede mostrar { $file }: está dañado o no es un vídeo que Zonda pueda abrir
r5-player-unheard = No se puede reproducir el sonido de { $file }: { $reason }
r5-player-unheard-more = { $count ->
    [one] Tampoco el de 1 archivo más
   *[other] Tampoco el de { $count } archivos más
}
r5-player-sound-refused = está dañado o no es un archivo que Zonda pueda abrir
r5-player-sound-damaged = el archivo está dañado
r5-player-sound-silent = el archivo no tiene sonido
r5-player-sound-gone = el archivo no está
r5-player-sound-locked = Zonda no tiene permiso para leer el archivo
r5-player-sound-unreadable = no se puede leer el archivo
r5-pane = Reproductor y línea de tiempo
r5-timeline-hint = Pulsa un clip para dividirlo, recortarlo o moverlo
r5-timeline-empty = Los clips que añadas aparecen aquí
r5-timeline-ruler = Lugar en el vídeo
r5-timeline-ruler-tip = Pulsa o arrastra para ir ahí. Gira la rueda para ampliar.
r5-zoom-out = Alejar
r5-zoom-out-tip = Ver más del vídeo (-)
r5-zoom-fit = Todo
r5-zoom-fit-tip = Ver el vídeo entero (0)
r5-zoom-in = Acercar
r5-zoom-in-tip = Verlo de más cerca (+)
r5-overview = Qué parte ves
r5-overview-tip = Arrastra para ver otra parte (Re Pág, Av Pág)
r5-clip-split = Dividir
r5-clip-split-tip = Hacer dos clips aquí, en el cabezal (S)
r5-clip-trim-start = Recortar inicio
r5-clip-trim-start-tip = Quitar lo que hay antes del cabezal, o un poco si está en otro lugar ([)
r5-clip-trim-end = Recortar final
r5-clip-trim-end-tip = Quitar lo que hay después del cabezal, o un poco si está en otro lugar (])
r5-clip-earlier = Antes
r5-clip-earlier-tip = Moverlo un poco antes (,)
r5-clip-later = Después
r5-clip-later-tip = Moverlo un poco después (.)
r5-clip-remove = Quitar
r5-clip-remove-tip = Quitarlo y cerrar el hueco (Supr)
r5-clip-sound-note = Aquí aún no se puede cortar el sonido
r5-clip-tip = { $name }. Empieza en { $start }, dura { $duration }. Arrástralo para moverlo, o sus extremos para recortarlo.
r5-clip-slot-tip = { $name }. Empieza en { $start }, dura { $duration }. Suelta un vídeo o una foto aquí, o pulsa Reemplazar para cambiarlo.
timeline-clip-replace = Reemplazar
timeline-clip-replace-tip = Cambia este clip por otro vídeo o foto, manteniendo su tiempo y movimiento
timeline-clip-replace-pick-title = Elige un vídeo o una foto para reemplazar este clip
timeline-clip-replace-tx = Reemplazar clip con { $name }
timeline-clip-replace-failed = No se pudo reemplazar el clip: { $reason }
r5-drag-start = Empieza en { $at }, dura { $long }
r5-drag-end = Termina en { $at }, dura { $long }
r5-drag-end-short = Termina en { $at }
r5-drag-move = Empieza en { $at }
r5-crowd-captions = { $count ->
    [one] 1 subtítulo
   *[other] { $count } subtítulos
}
r5-crowd-clips = { $count ->
    [one] 1 clip
   *[other] { $count } clips
}
r5-crowd-tip = Pulsa para acercarte
r5-transcript-pick-hint = Mayús+clic elige hasta ahí. Esc las suelta
r5-transcript-keep = Dejar solo estas
r5-transcript-cut-tip = Quita { $time } del vídeo. Puedes deshacerlo.
r5-transcript-keep-tip = Quita los otros { $time } del vídeo. Puedes deshacerlo.
r5-seconds = { $whole },{ $tenth } s
r5-find-tip = Buscar una palabra (Ctrl+F)
r5-find-none = No está
r5-find-count = { $current } de { $total }
r5-mask-rect-tip = Arrastra un recuadro encima
r5-mask-brush-tip = Pinta encima
r5-mask-clear-tip = Quitar todas las marcas
r5-mask-erase-tip = Quitar de la imagen lo que está marcado (Intro)
r5-mask-fill-tip = Poner en su lugar lo que has escrito (Intro)
r5-mask-cancel-tip = Dejar la imagen como está (Esc)
r5-export-video = Vídeo, { $long }
r5-export-pictures = { $count ->
    [one] 1 imagen
   *[other] { $count } imágenes
}
r5-export-for-reels = para Reels, Stories y TikTok
r5-export-for-stories = para Stories
r5-export-for-youtube = para YouTube y pantallas
r5-export-for-screens = para pantallas
r5-export-for-posts = para publicaciones de Instagram
r5-export-start-video = Exportar el vídeo
r5-export-start-pictures = { $count ->
    [one] Exportar la imagen
   *[other] Exportar { $count } imágenes
}
r5-export-start-pdf = Exportar como PDF
r5-export-under-way = Ya se está haciendo, mira abajo
r5-export-beside = Se crea un archivo nuevo. Los que ya tienes se quedan como están.
r5-export-copy-why = Copiar los detalles
r5-export-why-busy = Ya se están exportando muchas cosas. Espera a que termine alguna.
r5-export-why-full = No queda espacio en el disco. Libera un poco y prueba otra vez.
r5-export-why-closed = No se puede guardar en esa carpeta. Mira que no esté bloqueada.
r5-export-why-missing = Falta un archivo que se usa aquí. Devuélvelo a su sitio o elige otro.
r5-export-why-unreadable = No se puede leer una imagen, un vídeo o un sonido que se usa aquí. Elige otro.
r5-export-why-graphics = La tarjeta gráfica no ha podido. Cierra otros programas y prueba otra vez.
r5-export-why-other = Prueba otra vez. Si sigue pasando, copia los detalles y pide ayuda.
r5-export-why-gone = el archivo ya no está ahí.
r5-export-why-folder = no se ha encontrado un programa que muestre carpetas.
r5-export-why-elsewhere = el archivo no está en la carpeta del proyecto.

# R2: conectar una IA, peticiones en espera y la pantalla inicial
ai-name-claude = Claude
ai-name-chatgpt = ChatGPT
ai-name-gemini = Gemini
ai-name-opencode = OpenCode
ai-account-claude = Tu cuenta de Claude
ai-account-chatgpt = Tu cuenta de ChatGPT
ai-account-gemini = Tu cuenta de Google
ai-account-opencode = Gratis y sin cuenta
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
connect-problem-node = Zonda no pudo preparar el entorno necesario para esta IA en este equipo.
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
chat-waiting-steers = Deteniendo a la IA para enviar esto a continuación.
chat-waiting-paused = En pausa, porque detuviste a la IA.
chat-waiting-send = Enviar ahora
chat-waiting-steer = Redirigir ahora
chat-waiting-steer-tooltip = Detener a la IA y enviar esto ahora
chat-waiting-edit = Editar
chat-waiting-edit-tooltip = Devolver esto al cuadro de mensaje
chat-waiting-remove = Quitar
start-title = ¿Qué quieres hacer?
start-bar-placeholder = Describe lo que quieres hacer
start-carousel = Carrusel
start-carousel-about = Páginas para deslizar
start-poster = Póster
start-poster-about = Una imagen fija
start-reel = Reel
start-reel-about = Vídeo vertical
start-wide = Vídeo horizontal
start-wide-about = Para YouTube y la web
start-templates-heading = O empieza desde una plantilla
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
edit-effect-vignette = Viñeta
edit-effect-film = Película AgX
edit-effect-streaks = Ráfagas
edit-effect-leak = Fuga de luz
edit-effect-grain = Grano
edit-effect-dust = Polvo
edit-overlay-density = Densidad
edit-overlay-length = Largo
edit-overlay-angle = Dirección
edit-overlay-speed = Velocidad
edit-overlay-seed = Semilla
edit-overlay-x = Horizontal
edit-overlay-y = Vertical
edit-overlay-size = Tamaño
edit-overlay-color = Color
edit-film-exposure = Exposición
edit-film-contrast = Contraste
edit-film-shoulder = Altas luces
edit-strength = Intensidad
edit-blend-label = Fusión
edit-blend-normal = Normal
edit-blend-multiply = Multiplicar
edit-blend-screen = Trama
edit-blend-overlay = Superponer
edit-blend-add = Sumar
edit-blend-difference = Diferencia
edit-blend-soft-light = Luz suave
edit-blend-darken = Oscurecer
edit-blend-lighten = Aclarar
edit-looks = LUT y máscara de pista
edit-lut-heading = LUT
edit-lut-choose = Elegir .cube…
edit-lut-adding = Añadiendo LUT…
edit-lut-remove = Quitar
edit-lut-pick-title = Elegir un LUT .cube
edit-lut-why-large = Este archivo LUT es demasiado grande. El límite es 16 MB.
edit-lut-why-link = Este LUT es un enlace a otro archivo. Elige el archivo original.
edit-lut-why-gone = Este archivo LUT ya no está. Elígelo otra vez.
edit-lut-why-kind = Esto no es un archivo .cube. Elige un LUT que termine en .cube.
edit-lut-why-invalid = Este LUT no se puede usar. Tiene que ser un archivo .cube 3D completo, con 65 pasos por lado como máximo.
edit-lut-why-other = No se pudo añadir el LUT. Tu proyecto no ha cambiado.
edit-matte-heading = Máscara de pista
edit-matte-source = Origen de máscara
edit-matte-none = Ninguno
edit-matte-mode = Modo de máscara
edit-matte-alpha = Alfa
edit-matte-alpha-inverted = Alfa invertido
edit-matte-luma = Luma
edit-matte-luma-inverted = Luma invertido
edit-matte-no-layer = Añade otra capa a esta página para usarla como máscara.
edit-matte-no-track = Añade otra pista para usarla como máscara.
edit-z-order-label = Orden de apilado
edit-z-order-top = Arriba (predeterminado)
edit-z-order-back = Detrás de todas las pistas
edit-z-order-below = Debajo de { $name }
edit-z-order-level = Nivel { $n }
edit-tx-z-order = Cambiar orden de apilado
timeline-track-forward-label = Traer pista al frente
timeline-track-backward-label = Enviar pista atrás
timeline-track-forward-tooltip = Traer { $name } al frente en orden Z
timeline-track-backward-tooltip = Enviar { $name } atrás en orden Z
timeline-track-order-desc = Pista { $z } de { $total }
timeline-tx-reorder-track = Reordenar pista
layers-matte-badge = Máscara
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
edit-tx-effect-number = Cambiar efecto
edit-tx-blend = Cambiar modo de fusión
edit-tx-lut = Cambiar LUT
edit-tx-lut-off = Quitar LUT
edit-tx-matte = Cambiar máscara de pista
edit-tx-matte-off = Quitar máscara de pista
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
# Movement of what is picked in a film.
edit-movement = Movimiento
edit-tx-movement = Cambiar movimiento
edit-move-in = Entrada
edit-move-while = Mientras se ve
edit-move-out = Salida
edit-move-none = Ninguno
edit-move-fade = Fundido
edit-move-zoom = Zoom
edit-move-pop = Rebote
edit-move-from-left = De izquierda
edit-move-from-right = De derecha
edit-move-from-top = De arriba
edit-move-from-bottom = De abajo
edit-move-to-left = A izquierda
edit-move-to-right = A derecha
edit-move-to-top = Arriba
edit-move-to-bottom = Abajo
edit-move-zoom-in = Acercar
edit-move-zoom-out = Alejar
edit-move-pan-left = Paneo izq.
edit-move-pan-right = Paneo der.
edit-move-length = Duración
# La cámara de una película o de un clip.
edit-camera = Cámara
edit-tx-camera = Cambiar la cámara
edit-camera-hint = Cómo se ve toda la película. Los subtítulos quedan en su lugar.
edit-camera-move = Movimiento de cámara
edit-camera-zoom-in = Acercar
edit-camera-zoom-out = Alejar
edit-camera-pan-left = A izquierda
edit-camera-pan-right = A derecha
edit-camera-pan-up = Hacia arriba
edit-camera-pan-down = Hacia abajo
edit-camera-by-hand = Fotogramas clave
edit-camera-hand = Pulso de la cámara
edit-camera-handheld = En mano
edit-camera-sway = Vaivén
edit-camera-period = Cada vaivén dura
edit-camera-reseed = Otro vaivén
edit-camera-x = Hacia la derecha
edit-camera-y = Hacia abajo
edit-camera-zoom = Zoom
edit-camera-key = Fotograma clave aquí
edit-camera-key-add = Añadir un fotograma clave de cámara
edit-camera-key-remove = Quitar el fotograma clave de cámara
edit-camera-key-before = Al fotograma clave anterior
edit-camera-key-after = Al fotograma clave siguiente
edit-camera-outside = Lleva el cabezal sobre el clip para cambiar su cámara.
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
time-now-short = ahora
time-minutes-short = { $count } min
time-hours-short = { $count } h
time-day-date-short = { $day } { $month }
time-month-short-1 = ene
time-month-short-2 = feb
time-month-short-3 = mar
time-month-short-4 = abr
time-month-short-5 = may
time-month-short-6 = jun
time-month-short-7 = jul
time-month-short-8 = ago
time-month-short-9 = sep
time-month-short-10 = oct
time-month-short-11 = nov
time-month-short-12 = dic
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
# Kits de marca (#214)
brand-kits-new = Nuevo
brand-kits-in-use = En uso
brand-kits-in-use-changed = En uso, modificado
brand-kits-source-builtin = Viene con Zonda
brand-kits-source-global = Todos los proyectos
brand-kits-source-project = Este proyecto
brand-kits-use-item = Usar { $name }
brand-kits-new-copy = Copiar en este proyecto
brand-kits-new-copy-hint = Guarda los colores, tipografías, logo y voz en uso como un kit para este proyecto.
brand-kits-new-ai = Pedir a la IA que cree uno
brand-kits-new-ai-prompt = Crea un kit de marca a partir de
brand-kits-copy-name = Copia de { $name }
brand-kits-copy-default-name = Marca del proyecto
brand-kits-copy-failed = No se pudo guardar el kit de marca: { $reason }
brand-kits-copy-saved = Se guardó «{ $name }» en este proyecto.
# The sizes that Zonda brings itself. Those of plugins keep their own names.
size-name-9-16 = Vídeo vertical (9:16)
size-name-4-5 = Publicación vertical (4:5)
size-name-1-1 = Publicación cuadrada (1:1)
size-name-16-9 = Vídeo horizontal (16:9)

# R1: la conversación, segunda ronda
chat-permission-question-in = ¿Permitir que { $agent } haga esto en “{ $name }”?
chat-went-before = Se deshicieron este pedido y todo lo que vino después. Con Ctrl+Z vuelve.
chat-went-after = Se deshizo todo lo que vino después de este pedido. Con Ctrl+Z vuelve.
skills-off = Desactivada
skills-off-tooltip = Esta habilidad está desactivada. Actívala para usarla.

# Ajustes
settings-title = Ajustes
settings-open-tooltip = Ajustes ({ $shortcut })
settings-close = Cerrar
settings-close-tooltip = Cerrar ({ $shortcut })
settings-search-hint = Buscar ajustes, atajos…
settings-search-tooltip = Buscar en los ajustes ({ $shortcut })
settings-found = Lo que se encontró
settings-no-results = Aquí no hay nada que se llame «{ $query }».
settings-section-look = Aspecto e idioma
settings-section-assistant = Asistente de IA
settings-section-storage = Multimedia y disco
settings-projects-folder = Carpeta de proyectos
settings-projects-folder-about = Los proyectos nuevos se crean aquí. Los que ya tienes se quedan donde están.
settings-projects-folder-words = carpeta predeterminada, ubicación, guardar, disco, almacenamiento
settings-projects-folder-change = Cambiar…
settings-projects-folder-reset = Restablecer
settings-projects-folder-pick = Elige dónde van los proyectos nuevos
settings-projects-folder-failed = Los proyectos nuevos no pueden ir ahí. Elige otra carpeta.
settings-projects-folder-no-dialog = La ventana de carpetas del sistema no se abrió. Inténtalo de nuevo.
settings-media-copy = Videos, sonidos e imágenes que agregas
settings-media-copy-about = Una copia se queda con el proyecto. Un enlace no ocupa espacio, pero se rompe si mueves el archivo.
settings-media-copy-words = importar, multimedia, copiar, enlazar, referencia, límite
settings-media-copy-under = Copiar hasta { $size }
settings-media-copy-always = Copiar siempre
settings-media-copy-never = Enlazar siempre
settings-live-reload = Seguir los cambios de otros programas
settings-live-reload-about = Cuando otro programa guarda un archivo que el proyecto usa, Zonda muestra el nuevo al momento.
settings-live-reload-words = recarga en vivo, vigilar, ediciones externas, actualizar
settings-disk-use = Uso del disco
settings-disk-use-about = Vaciar nunca toca tus proyectos, tus archivos, las versiones guardadas, los chats ni los modelos de IA.
settings-disk-use-words = vaciar caché, borrar caché, liberar disco, almacenamiento, archivos temporales, miniaturas
settings-storage-clear = Vaciar caché
settings-storage-clearing = Vaciando…
settings-storage-clear-tooltip = Quita los archivos temporales y las vistas previas del proyecto abierto y de Zonda
settings-storage-temporary = Archivos temporales
settings-storage-regenerable = Vistas previas y ondas de sonido, se rehacen cuando hacen falta
settings-storage-models = Modelos de IA en este equipo, se conservan siempre
settings-storage-total = { $size } en total
settings-storage-measuring = Midiendo…
settings-storage-partial = No se pudieron mirar algunas carpetas, así que puede haber más.
settings-storage-freed = Se liberaron { $size }.
settings-storage-freed-none = No había nada que vaciar.
settings-storage-left = Quedan { $size }, porque se están usando o no se pueden quitar.
settings-storage-busy = Zonda está trabajando en este proyecto. Vacía la caché cuando termine.
settings-storage-not-cleared = No se pudo vaciar la caché. Inténtalo de nuevo.
settings-storage-unmeasured = Zonda no pudo medir cuánto espacio ocupa.
settings-storage-unread = No se pueden leer tus preferencias guardadas, así que Zonda usa las habituales. Lo que cambies aquí se vuelve a guardar.
settings-storage-unsaved = No se pudo guardar el cambio. Todo sigue igual.
settings-storage-offline = Zonda todavía se está conectando. Podrás cambiar estos ajustes cuando lo haga.
settings-size-b = { $whole } B
settings-size-kb = { $whole },{ $tenth } KB
settings-size-mb = { $whole },{ $tenth } MB
settings-size-gb = { $whole },{ $tenth } GB
settings-size-mb-whole = { $whole } MB
settings-photo-length = Cuánto duran las fotos
settings-photo-length-about = Cuando agregas una foto a un video. Puedes cambiar cada una en la línea de tiempo.
settings-photo-length-words = duración de fotos, imagen, fija, segundos, duración predeterminada
settings-photo-length-seconds = { $whole } s
settings-photo-length-seconds-part = { $whole },{ $part } s
settings-rotate-steps = Pasos al rotar
settings-rotate-steps-about = Mantén Mayús mientras rotas algo para girarlo a estos pasos.
settings-rotate-steps-words = ángulo, grados, ajustar, Mayús, girar, lienzo
settings-snap = Enderezar lo que está casi recto
settings-snap-about = Lo que rotas se detiene en 0°, 90°, 180° y 270° cuando se acerca.
settings-snap-words = ajustar a guías, imán, recto, alinear, lienzo
settings-graphics = Tarjeta gráfica
settings-graphics-words = GPU, tarjeta de video, hardware, controlador, aceleración, lento
settings-graphics-in-use = Zonda dibuja con tu tarjeta gráfica
settings-graphics-none = Zonda dibuja sin tarjeta gráfica
settings-graphics-unknown = Zonda aún no sabe qué dibuja la ventana.
settings-graphics-slow = Sin tarjeta gráfica, reproducir y exportar es lento. Instalar el controlador de tu tarjeta suele ayudar.
settings-sound = Sonido
settings-sound-words = audio, altavoz, auriculares, salida, dispositivo
settings-sound-closed = El sonido se abre cuando abres un video.
settings-sound-refused = No sale sonido. Revisa los ajustes de sonido de tu equipo.
settings-sound-open = El sonido está activo
settings-sound-to = El sonido sale por
settings-section-playback = Lienzo y reproducción
settings-section-exports = Exportar y versiones
settings-export-folder = Carpeta de exportación
settings-export-folder-about = Adónde van los archivos terminados. Puedes elegir otra carpeta en cada exportación.
settings-export-folder-words = guardar, destino, ubicación, salida, carpeta predeterminada
settings-export-folder-own = En la carpeta exports de cada proyecto
settings-export-folder-pick = Elige adónde van las exportaciones
settings-export-folder-failed = Las exportaciones no pueden ir ahí. Elige otra carpeta.
settings-export-quality = Calidad
settings-export-quality-about = Para videos, imágenes JPG y PDF. Con más calidad, los archivos ocupan más.
settings-export-quality-words = exportar, compresión, tamaño de archivo, video, JPG, PDF, redes
export-quality-high = La mejor
export-quality-social = Para compartir
export-quality-small = Archivo pequeño
settings-checkpoints = Guardar una versión antes de que la IA cambie algo
settings-checkpoints-about = Para que puedas volver atrás. Sin ella, lo que hizo la IA en un chat no se puede deshacer desde ahí.
settings-checkpoints-words = puntos de control, instantáneas, copia, deshacer, historial, IA
settings-checkpoints-kept = Versiones automáticas que se conservan
settings-checkpoints-kept-about = Primero se van las más antiguas. Las versiones que guardas tú se quedan siempre.
settings-checkpoints-kept-words = puntos de control, instantáneas, historial, límite, limpiar
settings-section-shortcuts = Atajos de teclado
settings-section-advanced = Avanzado
settings-theme = Tema
settings-theme-dark = Oscuro
settings-theme-light = Claro
settings-theme-words = apariencia, colores, modo oscuro, modo claro
settings-language = Idioma
settings-language-words = traducción, inglés, español
settings-motion = Reducir movimiento
settings-motion-about = Las cosas aparecen en su sitio, sin deslizarse ni girar.
settings-motion-words = animación, accesibilidad
settings-ai-looking = Buscando tus IA…
settings-ai-none = No hay ninguna IA conectada
settings-ai-switch = Cambiar de IA
settings-ai-switch-words = conectar, cuenta, Claude, ChatGPT, Gemini, OpenCode
settings-ai-sign-out = Cerrar sesión
settings-ai-sign-out-words = salir, desconectar, cuenta
settings-ai-sign-out-about = Al cerrar sesión, Zonda deja de usar { $name }. El programa { $name } de este equipo sigue con la sesión iniciada.
settings-keys-words = claves API, secretos, proveedores, servicios de IA
settings-external-mcp-words = mcp, externo, servidores, herramientas, stdio, http, asistente
settings-jobs-words = herramientas multimedia, imágenes, videos, progreso
settings-tools = Herramientas multimedia propias
settings-tools-about = Las herramientas que pongas en esta carpeta funcionan en todos los proyectos.
settings-tools-words = complementos, plugins, carpeta, extensiones
settings-tools-open = Abrir carpeta
settings-tools-failed = No se puede abrir la carpeta: { $reason }
settings-dev = Modo desarrollador
settings-dev-about = Muestra lo rápido que dibuja Zonda y anota lo que pasa. F12 marca un problema.
settings-dev-words = depurar, traza, rendimiento, HUD
settings-updates = Buscar actualizaciones
settings-updates-about = Consulta los lanzamientos de GitHub al abrir Zonda y una vez al día, sin enviar datos personales.
settings-updates-words = actualizaciones, versiones, lanzamientos, nueva versión, buscar
settings-diagnostics = Diagnóstico
settings-diagnostics-about = Versión, sistema, conexión, tema e idioma, para enviarlos junto con un problema. Sin claves ni nombres de proyectos.
settings-diagnostics-words = versión, informe de error, soporte, sistema
settings-diagnostics-copy = Copiar diagnóstico
settings-diagnostics-copied = Copiado. Pégalo donde informes del problema.
settings-diagnostics-failed = No se puede copiar: { $reason }
settings-shortcuts-general = General
settings-shortcuts-playback = Reproducción
settings-shortcuts-timeline = Línea de tiempo
settings-shortcut-commands = Abrir la barra de comandos
settings-shortcut-settings = Abrir los ajustes
settings-shortcut-find = Buscar en los ajustes o en la transcripción
settings-shortcut-undo = Deshacer
settings-shortcut-redo = Rehacer
settings-shortcut-back = Cerrar, cancelar o soltar
settings-shortcut-rename = Cambiar el nombre de un resultado o un chat
settings-shortcut-left-pane = Mostrar u ocultar el panel izquierdo
settings-shortcut-right-pane = Mostrar u ocultar el panel derecho
settings-shortcut-export = Exportar
settings-shortcut-versions = Versiones guardadas
settings-shortcut-image = Generar una imagen
settings-shortcut-video = Generar un video
settings-shortcut-erase = Borrar o rellenar parte de una imagen
settings-shortcut-keys = Claves guardadas y trabajos multimedia
settings-shortcut-bookmark = Marcar un problema en el modo desarrollador
settings-shortcut-play = Reproducir o pausar
settings-shortcut-frame = Un fotograma atrás o adelante
settings-shortcut-ends = Ir al principio o al final
settings-shortcut-loop = Repetir
settings-shortcut-mute = Silenciar
settings-shortcut-split = Dividir el clip
settings-shortcut-trim = Recortar aquí el inicio o el final
settings-shortcut-move = Mover el clip un fotograma
settings-shortcut-delete = Eliminar el clip y cerrar el hueco
settings-shortcut-zoom = Acercar o alejar
settings-shortcut-fit = Mostrar toda la línea de tiempo
settings-key-space = Espacio
settings-key-left = ←
settings-key-right = →
settings-key-home = Inicio
settings-key-end = Fin
settings-key-delete = Supr
settings-why-none = Zonda no tiene una carpeta para sus ajustes.
settings-why-link = es un enlace a otro lugar. Pon ahí una carpeta de verdad.
settings-why-file = hay un archivo con ese nombre. Muévelo a otro sitio.
settings-why-closed = Zonda no tiene permiso para usarla. Mira que no esté bloqueada.
settings-why-other = el sistema no lo permitió. Prueba otra vez.

# Servicios conectados
settings-section-services = Servicios conectados
settings-voiceover-words = ElevenLabs, OpenAI, clave API, voz, texto a voz, narración, locución
settings-images-words = OpenAI, fal.ai, Flux, clave API, fotos, generar
settings-captions-words = Whisper, subtítulos, transcripción, voz a texto, sin conexión, rápido, equilibrado, preciso, modelo, tamaño
services-count = { $count ->
    [one] 1 conectado
   *[other] { $count } conectados
}
services-looking = Buscando tus servicios…
services-failed = No se pueden mostrar tus servicios en este momento.
services-again = Probar otra vez
services-advanced-about = ¿Necesitas una herramienta JSON o un programa propio?
services-advanced = Abrir Avanzado →
service-does-voiceover = Voz en off
service-does-images = Imágenes
service-does-captions = Subtítulos
service-connect = Conectar
service-connect-label = Conectar { $name }
service-connected = Conectado
service-broken = No funciona
service-edit-key = Cambiar clave
service-try-again = Probar otra vez
service-disconnect = Desconectar
service-disconnect-tooltip = Deja de usar { $name } y borra su clave de este equipo
service-disconnect-local-tooltip = Deja de usar { $name }. Sus archivos se quedan en este equipo.
service-key = Clave API
service-key-kept = Clave API (déjala vacía para usar la guardada)
service-key-hint = Pega tu clave API de { $name }. Se guarda en este equipo, nunca en un proyecto.
service-key-page = Consigue una clave en { $site } →
secret-paste = Pegar
secret-clear = Borrar
service-try = Probar y conectar
service-trying = Probando…
service-cancel = Cancelar
service-local-ready = Gratis y sin conexión. Todo lo que necesita está en este equipo.
service-why-key = { $name } no acepta esta clave. Cópiala otra vez y pégala entera.
service-why-quota = { $name } dice que esta cuenta no tiene saldo o hizo demasiados pedidos. Revisa tu cuenta allí o prueba más tarde.
service-why-unreachable = No se puede llegar a { $name }. Revisa tu conexión a internet y prueba otra vez.
service-why-no-key = No tiene clave. Pega una para seguir.
service-why-program = El programa whisper-cli no está en este equipo. Instala whisper.cpp y prueba otra vez.
service-why-model = Todavía no hay un modelo de Whisper. Pon uno, un archivo como ggml-base.bin, en { $folder }.
service-why-browser = No se puede abrir la página. Su dirección es { $url }
service-why-other = No funcionó. Prueba otra vez.
service-voice = Voz predeterminada
service-voice-standard = Voz estándar
service-voice-tooltip = Elige quién habla cuando nadie dice qué voz
service-voices-none = No se pueden mostrar las voces en este momento
service-sample-play = Escuchar
service-sample-stop = Detener
service-sample-tooltip = Escucha una muestra corta de esta voz
service-sample-none = No hay una muestra de esta voz
service-model = Calidad / Modelo
service-size = Tamaño
service-size-fast = Rápido
service-size-balanced = Equilibrado
service-size-accurate = Preciso
service-size-here = Instalado · { $size }
service-size-missing = Sin instalar · unos { $size }
service-default-voiceover = Predeterminado para voz en off
service-default-images = Predeterminado para imágenes
service-default-captions = Predeterminado para subtítulos
service-default-voiceover-label = Usar { $name } para la voz en off
service-default-images-label = Usar { $name } para las imágenes
service-default-captions-label = Usar { $name } para los subtítulos
service-default-tooltip = Hace este trabajo cuando nadie nombra un servicio
service-why-sample = No se puede escuchar esta muestra en este momento. Prueba otra vez.
service-why-kept = No se pudo guardar. Prueba otra vez.
service-why-size = Este tamaño no está en este equipo. Pon su archivo en { $folder }.
settings-voices-words = voz, narrador, escuchar, muestra, ElevenLabs, OpenAI
settings-paid = Preguntar antes de trabajos pagos en la nube
settings-paid-about = Tu IA te pregunta antes de crear imágenes, voces, efectos de sonido o videos con un servicio que puede cobrarte. Lo que funciona en este equipo nunca pregunta.
settings-paid-words = costo, dinero, créditos, permiso, aprobación, nube
settings-auto-compact = Compactar los chats largos automáticamente
settings-auto-compact-about = Cuando un turno termina por encima del límite de abajo, Zonda inicia una nueva sesión con un resumen antes del siguiente mensaje. Tus mensajes se quedan en el chat.
settings-auto-compact-words = contexto, tokens, ventana, compactación, resumen, sesión, límite
settings-auto-compact-at = Compactar a partir de
settings-auto-compact-at-about = Cuántos tokens puede usar un chat. Si una sesión nueva ya empieza por encima, Zonda espera a que el chat haya crecido.
settings-auto-compact-at-words = contexto, tokens, ventana, umbral, límite, automático
settings-auto-compact-at-tokens = { $count } tokens
chat-permission-paid = ¿Crear esto con «{ $tool }»? Es un servicio en la nube y puede cobrarle a tu cuenta.
service-does-sfx = Efectos de sonido
service-does-video = Video
service-does-cutout = Recorte
service-high-cost = Los videos cuestan mucho más que las imágenes, y los largos aún más. Tu IA pregunta antes de crear uno, salvo que lo desactives en Asistente de IA.
service-local-cutout-ready = Gratis, y tus fotos se quedan en este equipo. El primer recorte descarga un modelo, así que tarda más.
service-why-rembg = El programa rembg no está en este equipo. Instálalo y prueba otra vez.
service-why-rembg-link = El rembg que se encontró es solo un enlace a otro archivo, y Zonda no los ejecuta. Pon el programa mismo en una carpeta de tu PATH y prueba otra vez.
service-default-sfx = Predeterminado para efectos de sonido
service-default-video = Predeterminado para video
service-default-cutout = Predeterminado para recortes
service-default-sfx-label = Usar { $name } para los efectos de sonido
service-default-video-label = Usar { $name } para los videos
service-default-cutout-label = Usar { $name } para los recortes
settings-sfx-words = ElevenLabs, clave API, sfx, ruido, ambiente, generar
settings-video-words = fal.ai, Kling, clave API, generar, clip, película, costo
settings-cutout-words = fal.ai, rembg, quitar el fondo, recortar, transparente, sin conexión
chat-permission-paid-high = ¿Crear este video con «{ $tool }»? Es un servicio en la nube que puede cobrarle a tu cuenta, y un video cuesta mucho más que una imagen.
chat-permission-paid-always = Deja que la IA use «{ $tool }» en esta conversación sin volver a preguntar. Las demás herramientas pagas y las demás conversaciones siguen preguntando.

# Plugins y habilidades
settings-section-plugins = Plugins y habilidades
settings-plugins-skills = Habilidades
settings-plugins-skills-about = Lo que tu IA sabe hacer. Estos interruptores valen para todos los proyectos.
settings-plugins-skills-words = skills, capacidades, IA, activar, desactivar, integradas
settings-plugins-skills-failed = No se pueden mostrar tus habilidades en este momento.
settings-plugins-looking = Buscando tus habilidades…
settings-plugins-skills-folder = Tus habilidades
settings-plugins-skills-folder-about = Las habilidades que pongas en esta carpeta funcionan en todos los proyectos.
settings-plugins-skills-folder-words = carpeta, agregar una habilidad, Markdown, instalar
settings-plugins-skills-folder-open = Abrir carpeta de habilidades
settings-plugins-folder = Tus plugins
settings-plugins-folder-about = Los plugins que pongas en esta carpeta funcionan en todos los proyectos.
settings-plugins-folder-words = carpeta, agregar un complemento, complementos, extensiones, herramientas, instalar
settings-plugins-folder-open = Abrir carpeta de plugins
settings-plugins-warnings = Archivos con problemas
settings-plugins-warnings-about = Plugins y habilidades que Zonda dejó afuera. Lo demás funciona como siempre.
settings-plugins-warnings-words = avisos de complementos, errores, roto, no válido, omitido, no carga
settings-plugins-warnings-none = Sin problemas. Todo lo que hay en tus carpetas funciona.
settings-plugins-warnings-more = Hay { $count } más.
settings-plugins-check = Revisar otra vez
settings-plugins-checking = Revisando…
settings-plugins-unread = Zonda no pudo revisar tus plugins. Prueba otra vez.
settings-plugins-why-large = { $file } es demasiado grande.
settings-plugins-why-json = No se puede leer { $file }. Hay algo mal escrito, como una coma que falta o un nombre que Zonda no conoce.
settings-plugins-why-skill = No se puede leer { $file }. Una habilidad empieza con su nombre y su descripción entre dos líneas de ---.
settings-plugins-why-invalid = { $file } se puede leer, pero tiene algo que no está permitido.
settings-plugins-why-link = { $file } lleva fuera de su carpeta. Pon ahí el archivo o la carpeta misma, no un enlace.
settings-plugins-why-many = Hay demasiados archivos en { $file }, así que algunos quedaron afuera.
settings-plugins-why-closed = No se puede abrir { $file }. Comprueba que tienes permiso para leerlo.
settings-plugins-why-other = No se puede usar { $file }.

# Going back, and an app that went away
chat-going-before = También se deshacen los pedidos y cambios posteriores, incluso los tuyos. Con Ctrl+Z vuelven.
chat-going-after = Se deshace todo lo que vino después de este pedido, incluso tus cambios. Con Ctrl+Z vuelve.
chat-going-back-yes = Volver atrás
chat-turn-undone = { $summary } · Deshecho
chat-permission-not-taken = Tu respuesta no llegó. Si la IA sigue preguntando, responde otra vez.
chat-offline = Zonda no está conectado, así que ahora no se puede enviar nada. Lo que escribas se queda aquí.
chat-reconnect = Volver a conectar
chat-reconnecting = Conectando…
chat-send-offline = Vuelve a conectar para enviarlo

# Keyframes of the shapes over a film: diamonds in the timeline, and what Edit has for them.
keyframe-heading = Fotogramas clave
keyframe-position = Posición
keyframe-label = Fotograma clave en { $at }: { $what }
keyframe-tip = Pulsa para ir ahí. Arrástralo a otro momento, o muévelo fotograma a fotograma (← →). Supr lo quita.
keyframe-drag = Fotograma clave en { $at }
keyframe-remove = Quitar fotograma clave
keyframe-remove-tip = Quitar el fotograma clave elegido (Supr)
keyframe-add-one = Añadir un fotograma clave: { $name }
keyframe-remove-one = Quitar el fotograma clave: { $name }
keyframe-hint = Añade un fotograma clave donde está el cabezal, mueve el cabezal y cambia el valor.
keyframe-outside = Lleva el cabezal sobre la forma para cambiar sus fotogramas clave.
keyframe-width = Ancho
keyframe-height = Alto
keyframe-ease = Hasta el siguiente fotograma clave
keyframe-ease-linear = Lineal
keyframe-ease-hold = Mantener
keyframe-ease-in = Entrada suave
keyframe-ease-out = Salida suave
keyframe-ease-in-out = Ambas suaves
keyframe-ease-bezier = Bézier cúbica
keyframe-bezier-x1 = Inicio, tiempo
keyframe-bezier-y1 = Inicio, valor
keyframe-bezier-x2 = Final, tiempo
keyframe-bezier-y2 = Final, valor
keyframe-tx-add = Añadir fotograma clave
keyframe-tx-change = Cambiar fotograma clave
keyframe-tx-move = Mover fotograma clave
keyframe-tx-remove = Quitar fotograma clave
keyframe-tx-ease = Cambiar suavizado

# Canción guía (reels)
timeline-use-song = Usar una canción
timeline-use-song-tip = Importa un archivo de audio de tu equipo como pista guía (no se incluye en los archivos exportados)
timeline-use-song-pick-title = Usar una canción
timeline-use-song-tx = Usar una canción
timeline-use-song-replace = Cambiar canción
timeline-use-song-not-audio = Elige un archivo de audio para la canción.
timeline-use-song-failed = No se pudo añadir ese archivo de audio. Prueba con otro archivo.
timeline-guide-not-exported = No va en la exportación
timeline-lane-guide = Canción
timeline-tx-audio-move = Mover clip de audio
timeline-tx-audio-trim-in = Recortar inicio del audio
timeline-tx-audio-trim-out = Recortar final del audio
timeline-tx-audio-remove = Quitar clip de audio
inspector-audio-volume-label = Volumen
inspector-audio-mute = Silenciar
inspector-audio-unmute = Activar sonido
inspector-tx-audio-volume = Cambiar volumen
inspector-tx-audio-mute = Cambiar silencio del audio
guide-include-in-export = Incluir en la exportación
guide-include-rights-note = Incluye una canción solo si tienes los derechos para publicarla.
guide-include-cancel = Cancelar
guide-include-tx = Incluir canción en la exportación
export-guide-excluded = { $song } no estará en el archivo
export-guide-default-song = La canción
export-song-heading = Canción
export-song-unnamed = Indica cuál es
export-song-title = Título
export-song-artist = Artista
export-song-page = Página web
export-song-start = Empiézala en { $time }.
export-song-page-wrong = Una página web empieza por https:// y no tiene espacios.
export-song-start-wrong = Escribe minutos y segundos, como 0:42.
export-song-from-guide = Empieza en { $time }, donde está recortada la canción guía.
export-song-add = Añade esta canción al publicar: { $title }, { $artist }.
export-song-add-title = Añade esta canción al publicar: { $title }.
export-song-add-yours = Añade tu canción.
export-song-add-by = Añade tu canción de { $artist }.
export-song-start-at = Empieza en
export-song-comes-in = Entra en { $time } del vídeo.
export-song-copy = Copiar el nombre
export-song-open-page = Abrir su página
export-song-tx = Cambiar los datos de la canción

# Golpes de la canción (reels)
beats-tap = Marcar el ritmo
beats-tap-tip = Reproduce la película y marca los golpes pulsando T al ritmo de la canción
beats-tapping = Pulsa T en cada golpe
beats-pad = Golpe
beats-pad-tip = Pulsa aquí en cada golpe, o pulsa T
beats-count = { $count ->
    [one] 1 golpe
   *[other] { $count } golpes
}
beats-even = Igualar
beats-even-tip = Pone los golpes a un ritmo constante, hasta el final de la película
beats-done = Listo
beats-cancel = Cancelar
beats-row = Golpes
beats-row-tip = Arrastra una marca para moverla. Pulsa Supr para quitarla.
beats-remove = Quitar golpe
beats-remove-tip = Quita el golpe elegido (Supr)
beats-clear = Borrar golpes
beats-song-moved = La canción se movió. ¿Mover también sus golpes?
beats-follow = Mover los golpes
beats-stay = Dejarlos
beats-cut = Cortar al ritmo
beats-cut-tip = Pone los clips elegidos uno tras otro, cada uno en su golpe. Mantén Mayús y pulsa otro clip para elegir varios.
beats-cut-ask = Cuánto dura cada clip
beats-cut-shown = { $count ->
    [one] Un corte en cada golpe
   *[other] Un corte cada { $count } golpes
}
beats-cut-too-few = No hay suficientes golpes después del primer clip
beats-cut-cannot = Estos clips no se pueden cortar al ritmo
beats-tx-tap = Marcar el ritmo
beats-tx-move = Mover golpe
beats-tx-remove = Quitar golpe
beats-tx-even = Igualar golpes
beats-tx-clear = Borrar golpes
beats-tx-follow = Mover los golpes con la canción
beats-tx-cut = Cortar al ritmo
settings-shortcut-tap = Marcar un golpe, al seguir el ritmo
settings-shortcut-several = Elegir los clips hasta otro, al pulsarlo
settings-shortcut-no-snap = Arrastrar sin ajuste, mientras se mantiene
effects-not-drawn = Efectos personalizados sin dibujar: { $names }

# Guardar como plantilla (#264)
save-template-cmd = Guardar como plantilla
save-template-title = Guardar como plantilla
save-template-subtitle = Marca qué clips y textos pueden cambiarse. Tu proyecto no se modificará.
save-template-privacy-note = Los clips reemplazables no se copian a la carpeta para que ningún vídeo personal se publique por accidente. Solo el vídeo de vista previa es la excepción.
save-template-guide-note = La pista guía nunca se guarda: solo el título, el artista, la página, el inicio y los golpes de la canción.
save-template-close = Cerrar
save-template-name-label = Título
save-template-name-hint = Pon un nombre a esta plantilla
save-template-words-en-label = Palabras de búsqueda (inglés)
save-template-words-en-hint = p. ej. summer, travel, beat
save-template-words-es-label = Palabras de búsqueda (español)
save-template-words-es-hint = p. ej. verano, viaje, ritmo
save-template-approved-by-label = Aprobado por (opcional)
save-template-approved-by-hint = Déjalo vacío para guardar un borrador sin aprobar
save-template-items-heading = Clips, textos y extras
save-template-replaceable = Reemplazable
save-template-part-of-template = Parte de la plantilla
save-template-from-library = De la Biblioteca
save-template-own-work-heading = Confirma tus propios archivos
save-template-own-work-hint = Los archivos que se quedan en la plantilla deben venir de la Biblioteca o ser obra tuya.
save-template-own-work-check = Es obra mía
save-template-song-heading = Datos de la canción
save-template-song-title-label = Título de la canción
save-template-song-title-hint = p. ej. Midnight Pulse
save-template-song-artist-label = Artista
save-template-song-artist-hint = p. ej. Aria
save-template-song-page-label = Página de la canción
save-template-song-page-hint = https://...
save-template-song-start-label = Empieza en
save-template-song-start-hint = 0:42
save-template-save-button = Elegir carpeta y guardar
save-template-saving = Guardando plantilla…
save-template-pick-folder = Elige dónde guardar la plantilla
save-template-saved = Plantilla guardada en { $path }.
save-template-err-title = Escribe un título antes de guardar la plantilla.
save-template-err-title-slug = Incluye al menos una letra o número (A–Z, 0–9) en el título.
save-template-err-words = Escribe palabras de búsqueda en inglés y español antes de guardar.
save-template-err-song = Escribe el título, el artista, la página https:// y el inicio de la canción (p. ej. 0:42) antes de guardar.
save-template-err-no-clips = Marca al menos un clip que se pueda reemplazar.
save-template-err-own-work = Confirma que cada archivo fuera de la Biblioteca que se queda en la plantilla es obra tuya.
save-template-err-not-video = Solo un vídeo se puede guardar como plantilla.
save-template-err-refused = El proyecto abierto cambió antes de poder guardar la plantilla.
save-template-err-bad-reply = Respuesta inesperada del servicio local.
save-template-err-failed = No se pudo guardar la plantilla: { $reason }

# Instalador administrado de Bloodshot y tarjeta en Configuración
service-bloodshot-name = Bloodshot
service-bloodshot-does = 3D y gráficos en movimiento
settings-bloodshot-words = bloodshot, 3d, gráficos en movimiento, tipografía cinética, animación, partículas, instalar, actualizar
service-bloodshot-install = Instalar Bloodshot
service-bloodshot-install-managed = Instalar copia de Zonda
service-bloodshot-update = Actualizar Bloodshot
service-bloodshot-repair = Reparar Bloodshot
service-bloodshot-check = Buscar actualizaciones
service-bloodshot-recheck = Volver a comprobar
service-bloodshot-installing = Instalando…
service-bloodshot-updating = Actualizando…
service-bloodshot-checking = Comprobando…
service-bloodshot-installed = Instalado
service-bloodshot-update-badge = Actualización disponible
service-bloodshot-not-installed = No instalado. Es gratis y funciona en local en este equipo.
service-bloodshot-ready-version = Instalado · v{ $version }. Es gratis y funciona en local en este equipo.
service-bloodshot-ready-plain = Instalado. Es gratis y funciona en local en este equipo.
service-bloodshot-ready-path-version = Instalado en PATH · v{ $version }. Instala la copia de Zonda para actualizar en un clic.
service-bloodshot-ready-path = Instalado en PATH. Instala la copia de Zonda para actualizar en un clic.
service-bloodshot-ready-path-readonly-version = Instalado en PATH · v{ $version }. Es gratis y funciona en local en este equipo.
service-bloodshot-ready-path-readonly = Instalado en PATH. Es gratis y funciona en local en este equipo.
service-bloodshot-ready-override-version = Usando manifiesto personalizado de Bloodshot · v{ $version }.
service-bloodshot-ready-override = Usando manifiesto personalizado de Bloodshot.
service-bloodshot-update-detail = Actualización disponible: v{ $current } → v{ $available }
service-bloodshot-windows = Las descargas precompiladas de Bloodshot para Windows aún no están publicadas. Coloca un bloodshot.exe local en tu PATH o configura plugins/bloodshot.json.
service-bloodshot-unsupported = Las descargas de Bloodshot en un clic están disponibles para Linux x86_64 y macOS arm64. Aún puedes usar un bloodshot local en tu PATH o plugins/bloodshot.json.
service-bloodshot-why-prerequisite = Bloodshot no pudo iniciarse porque falta una librería o entorno del sistema. Instala la dependencia faltante y vuelve a intentarlo.
service-bloodshot-why-prerequisite-lib = Bloodshot no pudo iniciarse porque falta la librería del sistema { $library }. Instala { $library } y vuelve a intentarlo.
service-bloodshot-why-smoke = Bloodshot no superó la comprobación de inicio. Repáralo o vuelve a instalarlo e inténtalo de nuevo.
service-bloodshot-why-unreachable = No se pudo conectar con el servidor de descargas de Bloodshot. Comprueba tu conexión a internet y vuelve a intentarlo.
service-bloodshot-why-signature = El paquete descargado de Bloodshot no superó la verificación criptográfica y fue descartado.
service-bloodshot-why-checksum = El paquete descargado de Bloodshot no coincidió con su suma de comprobación y fue descartado.
service-bloodshot-why-revoked = Esta versión de Bloodshot fue revocada y no se instaló.
service-bloodshot-why-archive = El archivo descargado de Bloodshot no era válido o seguro y fue descartado.
service-bloodshot-why-other = No se pudo instalar ni actualizar Bloodshot. Tu configuración anterior quedó intacta. Vuelve a intentarlo.
chat-composer-hint = Enter para enviar · Shift+Enter nueva línea
chat-composer-hint-working = Enter: en cola · Mod+Enter: redirigir · Shift+Enter: nueva línea
chat-composer-hint-working-short = Enter: en cola · Mod+Enter: redirigir
chat-retry-send = Reintentar
chat-retry-send-tooltip = Volver a intentar enviar este mensaje
chat-error-dismiss = Cerrar error

# Barra lateral de chats
chat-sidebar-heading = Chats
chat-sidebar-new = + Nuevo
chat-sidebar-search = Buscar chats…
chat-sidebar-search-none = Ningún chat coincide con esa búsqueda.
chat-sidebar-search-more = { $count ->
    [one] Mostrando los primeros resultados (1 coincidencia más)
   *[other] Mostrando los primeros resultados ({ $count } coincidencias más)
}
chat-sidebar-group-today = Hoy
chat-sidebar-group-yesterday = Ayer
chat-sidebar-group-earlier = Anteriores
chat-sidebar-archived-heading = Archivados { $count }
chat-sidebar-archived-badge = Archivado
chat-sidebar-status-approval = Necesita aprobación
chat-sidebar-status-working = Trabajando…
chat-sidebar-status-interrupted = Interrumpido
chat-sidebar-status-failed = Falló
chat-archive = Archivar
chat-archive-tooltip = Archivar este chat
chat-restore = Restaurar
chat-restore-tooltip = Restaurar este chat del archivo
chat-archive-failed = No se pudo actualizar el archivo del chat: { $reason }
chat-turn-continue = Continuar
chat-turn-continue-tooltip = Pedir a la IA que continúe esta respuesta
chat-continue-prompt = Continúa
chat-message-sent-at = Enviado { $time }
chat-message-replied-at = Respondido { $time }
time-days-short = { $count } d

# Uso de ventana de contexto, compactación y recuperación de desbordamiento
chat-context-usage-label = { $percent }%
chat-context-usage-warn = { $percent }% · Alto
chat-context-usage-near-limit = { $percent }% · Casi lleno
chat-context-usage-full = { $percent }% · Lleno
chat-context-usage-tooltip = Contexto: { $used } / { $total } tokens ({ $percent }%) — Haz clic para compactar el chat
chat-context-usage-tooltip-disabled = Contexto: { $used } / { $total } tokens ({ $percent }%)
chat-context-usage-tooltip-breakdown = Contexto: { $used } / { $total } tokens ({ $percent }%) · Total de la sesión: { $input } entrada, { $output } salida — Haz clic para compactar el chat
chat-context-usage-tooltip-breakdown-disabled = Contexto: { $used } / { $total } tokens ({ $percent }%) · Total de la sesión: { $input } entrada, { $output } salida
chat-compact = Compactar
chat-compacting = Compactando…
chat-compact-tooltip = Compactar el chat en una nueva sesión con resumen
chat-compact-disabled-running = Espera a que termine el turno actual antes de compactar
chat-compact-disabled-empty = Todavía no hay nada nuevo que compactar
chat-compact-failed = No se pudo compactar el chat: { $reason }
cmd-chat-compact = Compactar chat
chat-compacted-marker = Chat compactado · Nueva sesión iniciada
chat-auto-compacted-marker = Autocompactado con { $tokens } tokens
chat-compacting-context = Compactando el contexto…
chat-auto-compact-failed = No se pudo compactar el contexto automáticamente. El chat sigue como estaba: { $reason }
chat-overflow-banner = La ventana de contexto está llena. Compacta este chat para continuar en una nueva sesión con resumen.
chat-overflow-banner-compacted = La ventana de contexto se llenó en este turno. El chat se compactó en una nueva sesión abajo.
chat-overflow-max-tokens-banner = La respuesta alcanzó el límite de contexto. Compacta este chat y vuelve a intentarlo en una nueva sesión.
chat-compact-and-retry = Compactar y reintentar
chat-compact-and-retry-tooltip = Compactar este chat en una nueva sesión y reenviar tu mensaje
chat-compact-retry-missing-attachments = Chat compactado. Vuelve a adjuntar estos archivos antes de enviar: { $names }
chat-compact-retry-missing-attachments-kept-draft = Chat compactado. Se conservó tu borrador actual; el mensaje anterior sigue en el chat de arriba y estos adjuntos no se pudieron restaurar: { $names }
