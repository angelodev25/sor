# Sor — documentación técnica

Cómo funciona internamente Sor: arquitectura, cadena de audio, biblioteca,
dependencias y roles de cada archivo.

## Dependencias

- Toolchain Rust estable (edición 2024).
- `ffmpeg` en el `PATH` (decodificación de todos los formatos).
- Audio compatible con `cpal` (ALSA en Linux), salida estéreo en `f32`.
- Linker `mold` configurado en `.cargo/config.toml` (`-fuse-ld=mold`).
- Dependencias Rust (`Cargo.toml`): `cpal`, `biquad`, `rtrb`, `slint`,
  `image` (png/jpeg), `id3`, `lofty`, `lucide-slint`, `dirs`, `serde`,
  `serde_json`. De build: `slint-build`, `lucide-slint`.

Notas de build: `build.rs` compila `app_window.slint` con `slint-build` + la
librería de iconos `lucide`. `profile.dev` usa `opt-level = 1` en el crate y
`3` en dependencias (compilación lenta; para iterar, `cargo check`). El backend
de renderizado `winit-software` se fija en `main.rs` y se puede sobrescribir
con `SLINT_BACKEND`.

## Arquitectura

```text
ffmpeg subprocess --f32le--> ringbuffer (rtrb, 3 s) --> callback cpal
  --> [EQ 3 bandas] --> [soft clipper] --> [limiter] --> [volumen] --> DAC

UI Slint --Atomics--> mismo callback (sin locks)
```

El `AudioEngine` vive en un hilo gestor propio (`cpal::Stream` no es `Send`)
y recibe órdenes por canal (`PlayTrack { path, track_id }`, `Seek { seconds, track_id }`).
El callback lee siempre del `AudioSource` (`Mutex<Option<Consumer>>`); entre
pistas hay silencio sin cortar el stream. Un contador de generación invalida
hilos de progreso y lectores de pistas sustituidas; al cambiar de pista la
cadena DSP se reconstruye virgen (la cola del tema anterior sonaba como golpe
grave-medio).

**Seek con swap diferido:** la barra emite `seek-preview` mientras se arrastra
(solo actualiza la etiqueta de tiempo) y `seek-committed` al soltar. El motor
mantiene el `Consumer` viejo (con su ring ya decodificado) sonando, relanza
`ffmpeg -i <ruta> -ss <destino>` (seek de salida) y prebufferiza ~150 ms antes de intercambiar el
`Consumer`; así no hay silencio mientras arranca el proceso nuevo. Para
destinos cerca del final el prebuffer espera como máximo 500 ms.

## Biblioteca (navegador de carpetas)

| Flujo | Qué pasa |
|-------|----------|
| Arranque | `get_music_dir()` devuelve `~/Music` (o `~/Música` en Linux) o fallback `$HOME`. Si no existe, devuelve `~/Music`. Se carga `last_folder` desde `~/.config/sor/library.json` si hay una guardada y válida. |
| Barra superior | Icono + "Biblioteca" (fijo, a la izquierda) \| flecha `←` (solo si hay padre) \| pestaña de carpeta actual (no clickeable, en caja) \| debajo, fila de subcarpetas solo con icono + nombre + línea inferior (hover incluido) y scroll horizontal suave (wheel + drag). |
| Click en pestaña | `tab-changed(i)` → `folder_entries(path)` → UI actualiza carpeta, subcarpetas y pistas. Se guarda en `library.json`. |
| Flecha atrás | `go-back()` → sube al directorio padre y vuelve a cargar. |

| Archivo | Rol |
|---|---|
| `src/main.rs` | Arranque + estado compartido + carga/aplicación de `EqConfig` + guardado con debounce (500 ms) + cableado de callbacks Slint (`navigate`, `go-back`, `tab-changed`, `open-folder`, `track-clicked`, `play-pause`, `seek-preview`, `seek-committed`, `settings-changed`) |
| `src/config.rs` | Persistencia en `~/.config/sor/`: `LibraryConfig` (`library.json`, última carpeta) y `EqConfig` (`eq.json`, EQ/drive/limiter/soft-clip/volumen + `scroll_fps` de Ajustes; escritura atómica) |
| `src/playback.rs` | Puente UI↔motor: `spawn_engine`, `start_track`, hilo de progreso (250 ms), `folder_entries()` (carpeta + padre + subcarpetas + pistas), filas y metadatos |
| `src/audio/engine/engine.rs` | `AudioEngine`: abre dispositivo `cpal` (exige `f32` y estéreo), `BufferSize::Default` (cpal pide periodo ~25 ms y buffer ~100 ms *near*), stream persistente y cadena DSP |
| `src/audio/source.rs` | `AudioSource`: enchufe `Mutex<Option<Consumer>>` que el callback lee siempre |
| `src/audio/loader/streamer.rs` | `spawn_streamer`: lanza `ffmpeg -i <path> [-ss <secs>] -f f32le -acodec pcm_f32le -ar <fs> -ac <ch> pipe:1`, hilo lector a ringbuffer `rtrb`. Al EOF espera a drenar la cola antes de señalizar el fin (solo si no fue parado por un seek/cambio de pista). `Drop` mata el proceso y une el hilo |
| `src/audio/library.rs` | `get_music_dir()`, `list_subdirs()`, `scan_folder`: escaneo no recursivo, 11 extensiones de audio, ordenado por nombre de archivo |
| `src/audio/metadata.rs` | `read_metadata` con `lofty` (título/artista/duración/caratula) + `fmt_mmss` |
| `src/audio/eq/three_band.rs` | `ThreeBandEQ`: HPF + crossover LR4 + EQ + compresores por banda |
| `src/audio/eq/compressor.rs` | `Compressor` estéreo-link (detector = máx. \|L\|,\|R\|), envolvente attack/release exponencial |
| `src/audio/eq/soft_clip.rs` | `SoftClipper` tanh, lineal bajo el umbral, asíntota a `ceiling = 0.98` |
| `src/audio/engine/limiter.rs` | `Limiter` brickwall con lookahead (línea de retardo + envolvente asimétrica, ganancia común a L/R) |
| `src/audio/controls.rs` | `Controls` (paused/song_loaded/song_ended/quit + `current_track`/`dsp_reset`/`scrubbing`/`seek_pending`/progreso) + `EqParams` + `LimiterParams` + `OutputParams`, todo atómico |
| `src/ui/app_window.slint` | `AppWindow`: layout `Navbar + (Player \| EqPanel \| Library \| SettingsView)`, propiedades (`settings-scroll-fps`) y callbacks (`settings-changed`) |
| `src/ui/player.slint`, `eq_panel.slint`, `knob.slint`, `slider.slint`, `navbar.slint` | Player (título/artista/progreso/caratula) con barra-seek (`seek-preview`, `seek-committed`) y botones Anterior/Siguiente (`previous-track`, `next-track`) además de `play-pause`; panel de EQ, knob, `NeonSlider` compartido, nav. |
| `src/ui/library.slint`, `library_row.slint` | Biblioteca navegador (barra + pestañas + lista) y fila (carátula/título/artista/archivo). Props: `scroll-y`, `scroll-target-y` (bind desde AppWindow para preservar posición al cambiar vistas), `scroll-fps`. Callbacks: `navigate`, `go-back`, `tab-changed`. |
| `src/ui/settings.slint` | Vista Ajustes: `SettingsView` + `SettingRow` (etiqueta/valor/`NeonSlider`); prop `scroll-fps` (4–60) y callback `settings-changed`. |
| `build.rs` | Compila `app_window.slint` con `slint-build` + librería de iconos `lucide` |

## Cadena DSP (valores reales del código)

Orden por muestra estéreo, en `engine.rs` → `three_band.rs`:

1. **HPF subsónico LR4 a 20 Hz** (`three_band.rs`). Limpia DC y rumble.
2. **Crossover LR4 en 180 Hz y 3500 Hz** (`engine.rs`, `three_band.rs`).
   LOW = LP4, MID = HP4+LP4, HIGH = HP4. 24 dB/oct, fase coherente.
3. **Procesado por banda** (`three_band.rs`):
   - LOW: compresor (umbral 0 dB, 2:1, 10/100 ms, makeup 1.06) → peaking
     resonancia 65 Hz Q 1.15 → low-shelf Baxandall 180 Hz Q 0.6 → ganancia.
   - MID: peaking cuerpo 300 Hz Q 1.2 → peaking presencia 2200 Hz Q 0.8 →
     compresor (umbral −6 dB, 2:1, 5/80 ms) → ganancia.
   - HIGH: compresor (umbral +3 dB, 2:1, 3/60 ms) → high-shelf 5 kHz Q 1.0 →
     peaking aire 9000 Hz Q 1.0 → ganancia.
4. **Mezcla + `master_gain`** (lineal, perilla "Drive" 0–1.5).
5. **Soft clipper tanh** (`soft_clip.rs`): bajo el umbral pasa intacto; por
   encima comprime hacia `ceiling = 0.98`. Umbral configurable en dB desde la
   UI (perilla "Clip", por defecto 0 dB; desactivado por defecto).
6. **Limitador lookahead** (`limiter.rs`, `engine.rs`): 7 ms lookahead,
   2 ms attack, 80 ms release. Techo configurable en dB desde la UI
   (perilla "Techo", por defecto +2 dB; activado por defecto).
7. **Volumen final** (lineal 0–1, por defecto 1.0).

Defaults del panel EQ: las 9 bandas en 0 dB y Drive en 0.7 (`EqConfig::default`).

Los biquads solo se reconstruyen cuando su valor cambia (comparación contra
caché en el callback, `engine.rs`). Los toggles de EQ / soft-clip /
limiter hacen bypass de cada etapa.

## UI (Slint)

- `Player`: título, artista, carátula (o icono `HeadphonesIcon` por defecto),
  play/pause, barra de progreso + tiempos (click/arrastre para hacer seek),
  estados `is-loading` / `is-playing`.
  Nota: `MusicIcon` de lucide no se rasteriza con el backend FemtoVG+MESA
  (solo se ve en la preview de Slint); por eso el placeholder usa
  `HeadphonesIcon`.
- `EqPanel`: 9 knobs (graves: ganancia/shelf/resonancia; medios:
  ganancia/cuerpo/presencia; agudos: ganancia/shelf/aire) + `Drive`
  (master_gain) + slider de volumen + perillas `Clip` (−15…+2 dB) y `Techo`
  (−6…+3 dB) con sus toggles ON/OFF.
- `Library`: barra superior con icono + "Biblioteca", flecha `←` (volver al
  padre), pestaña de carpeta actual (no clickeable) y pestañas de subcarpetas
  con scroll horizontal. Lista de pistas (carátula, título, artista, archivo);
  click en fila reproduce al instante. La carpeta se persiste y restaura al
  arrancar. **La posición de scroll se preserva al cambiar entre vistas**
  Player <-> Biblioteca, y se resetea al cambiar de carpeta o pestaña.
- `Player`: además de play/pause, tiene botones **Anterior** (`SkipBackIcon`)
  y **Siguiente** (`SkipForwardIcon`) con bucle circular (último → primero y
  primero → último).
- `Ajustes`: vista con filas etiqueta + valor + slider; por ahora el FPS del
  scroll vertical de la Biblioteca (4–60, por defecto 15), persistido en
  `eq.json` con el mismo debounce de 500 ms.
- Callbacks hacia Rust: `play-pause`, `eq-changed`, `limiter-changed`,
  `output-changed`, `open-folder`, `navigate`, `go-back`, `tab-changed`,
  `track-clicked`, `previous-track`, `next-track`, `settings-changed`
  (`app_window.slint`, `main.rs`).

## Preset inicial

En `main.rs`. Es el ajuste que mejor suena en el equipo del autor
(modesto — en otro equipo puede pedir valores distintos):

```rust
low_gain 1.9, low_resonance 6.0, low_shelf 4.0,
mid_gain 1.0, mid_presence 2.0, mid_body 1.0,
high_gain 2.8, high_shelf 4.0, high_air 6.0,
master_gain 0.72, volumen 0.75, clip -1.2 dB, techo +1.5 dB
```

## Roadmap realista (corto plazo)

1. ~~Selector de archivos en la UI~~ (hecho: navegador de carpetas con pestañas + play por fila).
2. ~~Mostrar título / artista / carátula / progreso~~ (hecho vía `lofty` + contador de frames).
3. ~~Persistencia de última carpeta~~ (hecho: `~/.config/sor/library.json`).
4. Presets de EQ guardables (flat + varios); la config actual ya persiste en `eq.json`.
5. ~~Seek en la barra de progreso~~ (hecho: click/arrastre, swap diferido con prebuffer de `ffmpeg -i ... -ss`).
6. Pulir `Navbar` (hoy sin efecto) o quitarla si no aporta.
7. Escaneo recursivo (hoy solo una carpeta por nivel, no recursivo).
