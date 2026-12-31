# Sor — música con calidad

Reproductor de música en Rust. Nace de la calidad de salida de Mixxx con buena
ecualización: el objetivo es esa pegada y claridad, pero en una app sencilla
para escuchar música, sin la complejidad de una cabina DJ.

## Versión actual (v0.4.0: biblioteca navegador + persistencia)

- **Motor DSP propio**: HPF + crossover LR4 de 3 bandas + EQ + compresores por
  banda + soft clipper tanh + limitador lookahead + volumen, todo en tiempo
  real y con parámetros atómicos desde la UI.
- **Stream `cpal` persistente**: el dispositivo de audio se abre una sola vez
  al arrancar; cambiar de pista no reabre el stream.
- **Biblioteca estilo navegador**: arranca en la carpeta Música del sistema (o
  `~/Music`); arriba se muestra la carpeta actual y debajo sus subcarpetas como
  pestañas con scroll horizontal; al hacer click en una subcarpeta se carga
  automáticamente su contenido y la flecha `←` vuelve a la carpeta padre. La
  última carpeta visitada se recuerda al arrancar.
- **Lista de pistas** con carátula, título, artista y nombre de archivo;
  reproducir al pulsar una fila, con cambio de pista limpio (sin doble click ni
  estados cruzados).
- **Metadatos** vía `lofty`: título, artista, duración, progreso (barra +
  tiempos) y carátula (o icono por defecto).
- **Decodificación universal** vía `ffmpeg` en subprocess (MP3, AAC/M4A
  incluyendo HE-AACv2, FLAC, Opus, WAV, ALAC…).
- **Interfaz en Slint**: reproductor con play/pause, botones anterior/siguiente
  y barra de progreso arrastrable (seek) + panel de EQ con 9 perillas, drive,
  volumen, clip y techo del limitador con toggles + vista Biblioteca + vista
  **Ajustes** (por ahora: FPS del scroll de la biblioteca, 4–60, por defecto
  15).
- **Persistencia**: la configuración de EQ y Ajustes se guarda en
  `~/.config/sor/eq.json` y la última carpeta visitada en
  `~/.config/sor/library.json`; se restauran al arrancar.

## Requisitos

- Toolchain Rust estable.
- `ffmpeg` en el `PATH`.
- Audio compatible con `cpal` (ALSA en Linux), salida estéreo en `f32`.

### Debian/Ubuntu

```sh
sudo apt install ffmpeg libasound2-dev pkg-config make mold
```

### Arch

```sh
sudo pacman -S ffmpeg alsa-lib pkgconf base-devel mold
```

## Ejecución

```sh
git clone https://github.com/angelodev25/Sor.git
cd Sor
cargo run
```

Al arrancar se carga la última carpeta visitada (o `~/Music` si no hay). En la
Biblioteca, las subcarpetas aparecen debajo de la carpeta actual como pestañas;
hacer click en una carga sus pistas automáticamente. Click en una fila para
reproducir; el botón play reanuda o arranca la pista seleccionada (o la primera
de la lista).

## Documentación técnica

Detalles internos (arquitectura, cadena DSP, dependencias, archivos y
roadmap): ver [TECHNICAL.md](TECHNICAL.md).
