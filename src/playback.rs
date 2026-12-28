// Puente entre la UI y el motor: convierte pistas a filas de Slint,
// sincroniza metadatos con el Player y sigue el progreso por pista.
//
// El AudioEngine vive en un hilo gestor propio (cpal::Stream no es Send)
// y recibe órdenes por canal; aquí solo viajan tipos Send.
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Mutex;
use std::thread;

use crate::audio::{
    engine::AudioEngine,
    folder_cache,
    library,
    metadata,
    thumbs,
    Controls, EqParams, LimiterParams, OutputParams,
};
use crate::ui::{AppWindow, TrackEntry};
use slint::Model;

fn to_slint(img: &image::RgbaImage) -> slint::Image {
    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(img.width(), img.height());
    buf.make_mut_bytes().copy_from_slice(img);
    slint::Image::from_rgba8(buf)
}

// `max`: lado en px. `radius`: esquinas redondeadas horneadas en el alpha.
fn cover_to_image(bytes: &[u8], max: u32, radius: u32) -> Option<slint::Image> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    // shortcut: carátulas gigantes se reescalan, ampliar a caché en disco si hace falta.
    let mut sq = image::imageops::resize(&img, max, max, image::imageops::FilterType::Triangle);
    thumbs::round_corners(&mut sq, radius);
    Some(to_slint(&sq))
}

// Hueco sin portada del reproductor. Se pinta aquí porque en el renderer
// software un `background: @linear-gradient` se dibuja plano e ignora
// `border-radius`; así el gradiente también sale redondeado.
pub fn placeholder_cover(size: u32, radius: u32) -> slint::Image {
    let mut img = image::RgbaImage::new(size, size);
    let last = (size.max(2) - 1) as f32;
    let from = [0x1au8, 0x20, 0x29];
    let to = [0x2du8, 0x37, 0x48];
    for (x, y, p) in img.enumerate_pixels_mut() {
        // Gradiente a 135°: diagonal arriba-izquierda → abajo-derecha.
        let t = ((x as f32 + y as f32) / (2.0 * last)).clamp(0.0, 1.0);
        for c in 0..3 {
            p.0[c] = (from[c] as f32 + (to[c] as f32 - from[c] as f32) * t) as u8;
        }
        p.0[3] = 255;
    }
    thumbs::round_corners(&mut img, radius);
    to_slint(&img)
}

// Convierte las pistas escaneadas en filas de Slint. Va en el hilo de la UI:
// la imagen de Slint no se puede mandar entre hilos.
pub fn to_track_entries(tracks: &[library::LibraryTrack]) -> Vec<TrackEntry> {
    tracks
        .iter()
        .map(|t| TrackEntry {
            title: t.title.clone().into(),
            artist: t.artist.clone().into(),
            file_name: t.file_name.clone().into(),
            path: t.path.to_string_lossy().into_owned().into(),
            // La carátula se carga perezosamente: hasta entonces la fila
            // muestra el hueco con icono.
            cover: Default::default(),
            has_cover: false,
        })
        .collect()
}

// Vista completa de una carpeta: ruta actual, padre, subcarpetas y pistas.
// Todo Send: se escanea en un hilo y se publica en el hilo de la UI.
#[derive(Clone)]
pub struct FolderView {
    pub current_path: PathBuf,
    pub parent_path: Option<PathBuf>,
    pub subdirs: Vec<PathBuf>,
    pub tracks: Vec<library::LibraryTrack>,
}

// Fila lista para la UI a partir de un track cacheado. La carátula se
// deja vacía: la pide `CoverLoader` cuando la fila entra en pantalla.
pub fn cached_to_entry(track: &folder_cache::CachedTrack) -> TrackEntry {
    TrackEntry {
        title: track.title.clone().into(),
        artist: track.artist.clone().into(),
        file_name: track.file_name.clone().into(),
        path: track.path.to_string_lossy().into_owned().into(),
        cover: Default::default(),
        has_cover: false,
    }
}

// Resultado de abrir una carpeta: lo que se puede mostrar ya y lo que
// todavía hay que leer con lofty (fase 2).
pub struct FolderLoad {
    pub view: FolderView,
    pub entries: BTreeMap<String, folder_cache::CachedEntry>,
    pub pending: Vec<(String, folder_cache::CachedEntry)>,
}

// Abre una carpeta usando la caché: solo `stat` de cada entrada, sin abrir
// archivos de audio. Lo cacheado se puede mostrar de inmediato.
pub fn folder_entries(dir: &Path) -> FolderLoad {
    let rec = folder_cache::reconcile(dir);
    let parent = dir.parent().map(|p| p.to_path_buf());
    let subdirs = rec
        .entries
        .iter()
        .filter(|(_, e)| e.is_dir)
        .map(|(name, _)| dir.join(name))
        .collect();
    let tracks = rec
        .entries
        .values()
        .filter_map(|e| e.track.as_ref())
        .map(|t| library::LibraryTrack {
            title: t.title.clone(),
            artist: t.artist.clone(),
            file_name: t.file_name.clone(),
            path: t.path.clone(),
        })
        .collect();
    FolderLoad {
        view: FolderView { current_path: dir.to_path_buf(), parent_path: parent, subdirs, tracks },
        entries: rec.entries,
        pending: rec.pending,
    }
}

// Fase 2: lee los tags solo de los archivos nuevos/modificados. Devuelve las
// filas para publicar en la UI y deja `entries` listo para guardar en caché.
pub fn read_pending(
    dir: &Path,
    pending: Vec<(String, folder_cache::CachedEntry)>,
    entries: &mut BTreeMap<String, folder_cache::CachedEntry>,
) -> Vec<folder_cache::CachedTrack> {
    let mut rows = Vec::new();
    for (name, mut entry) in pending {
        let path = dir.join(&name);
        let (title, artist, duration_secs) = metadata::read_tags(&path);
        let track = folder_cache::CachedTrack {
            title,
            artist,
            file_name: name.clone(),
            path,
            duration_secs,
        };
        entry.track = Some(track.clone());
        entries.insert(name, entry);
        rows.push(track);
    }
    rows
}

// Pide las miniaturas de las filas visibles y las publica en el modelo
// cuando llegan. Un hilo genera las miniaturas (de la caché de disco si
// existen, si no decodificando la carátula) y avisa a la UI, que actualiza
// solo las filas afectadas.
#[derive(Clone)]
pub struct CoverLoader {
    req: Sender<CoverReq>,
    // Carpeta actual: los resultados de una carpeta que ya no está en
    // pantalla se descartan.
    generation: Arc<AtomicU64>,
    // Filas ya pedidas en la carpeta actual.
    asked: Arc<Mutex<HashSet<usize>>>,
}

struct CoverReq {
    generation: u64,
    idx: usize,
    path: PathBuf,
}

struct CoverRes {
    generation: u64,
    idx: usize,
    thumb: Option<image::RgbaImage>,
}

impl CoverLoader {
    // Arranca el hilo que genera las miniaturas. `ui_weak` sirve para
    // avisar al hilo de la UI cuando hay resultados que publicar.
    pub fn new(ui_weak: slint::Weak<AppWindow>) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<CoverReq>();
        let (res_tx, res_rx) = mpsc::channel::<CoverRes>();
        let res_rx = Arc::new(Mutex::new(res_rx));
        let generation = Arc::new(AtomicU64::new(0));

        let rx = res_rx.clone();
        let gen_thread = generation.clone();
        thread::spawn(move || {
            while let Ok(first) = req_rx.recv() {
                // Agrupa lo pendiente: una sola notificación a la UI por lote.
                let mut batch = vec![first];
                while batch.len() < 16 {
                    match req_rx.try_recv() {
                        Ok(r) => batch.push(r),
                        Err(_) => break,
                    }
                }
                let mut results = Vec::with_capacity(batch.len());
                for r in batch {
                    // La carpeta ya no es la actual: no decodificamos su
                    // carátula para nada.
                    if r.generation != gen_thread.load(Ordering::Relaxed) { continue; }
                    let thumb = thumbs::load_thumb(&r.path);
                    results.push(CoverRes { generation: r.generation, idx: r.idx, thumb });
                }
                for r in results {
                    if res_tx.send(r).is_err() { break; }
                }
                // Recoger los resultados en el hilo de la UI.
                let rx = rx.clone();
                let gen_thread2 = gen_thread.clone();
                let weak = ui_weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    let mut pending = Vec::new();
                    let rx = rx.lock().unwrap_or_else(|e| e.into_inner());
                    while let Ok(res) = rx.try_recv() {
                        pending.push(res);
                    }
                    let current = gen_thread2.load(Ordering::Relaxed);
                    for res in pending {
                        if res.generation != current { continue; }
                        let Some(thumb) = res.thumb else { continue };
                        let model = ui.get_tracks();
                        let Some(mut entry) = model.row_data(res.idx) else { continue };
                        entry.cover = to_slint(&thumb);
                        entry.has_cover = true;
                        model.set_row_data(res.idx, entry);
                    }
                });
            }
        });

        Self { req: req_tx, generation, asked: Arc::new(Mutex::new(HashSet::new())) }
    }

    // Nueva carpeta: se olvidan las filas ya pedidas.
    pub fn reset_folder(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.asked.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    // Pide las miniaturas de las filas [first, last] que falten.
    pub fn request(&self, ui: &AppWindow, first: usize, last: usize) {
        let model = ui.get_tracks();
        let count = model.row_count();
        if count == 0 { return; }
        let generation = self.generation.load(Ordering::Relaxed);
        let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        for idx in first..=last.min(count - 1) {
            if !asked.insert(idx) { continue; }
            let Some(entry) = model.row_data(idx) else { continue };
            let path = PathBuf::from(entry.path.as_str());
            let _ = self.req.send(CoverReq { generation, idx, path });
        }
    }
}

// Muestra los metadatos de una pista en el Player. Devuelve la duración.
fn show_track_info(ui: &AppWindow, path: &Path) -> f32 {
    let info = metadata::read_metadata(path);
    ui.set_track_title(info.title.into());
    ui.set_track_artist(info.artist.into());
    ui.set_duration_label(metadata::fmt_mmss(info.duration_secs).into());
    ui.set_elapsed_label("00:00".into());
    ui.set_progress(0.0);
    match info.cover_bytes.as_deref().and_then(|b| cover_to_image(b, 512, 40)) {
        Some(img) => { ui.set_cover(img); ui.set_has_cover(true); }
        None => { ui.set_cover(placeholder_cover(260, 20)); ui.set_has_cover(false); }
    }
    info.duration_secs
}

enum EngineCmd {
    PlayTrack { path: PathBuf, track_id: u64 },
    Seek { seconds: f32, track_id: u64 },
}

#[derive(Clone)]
pub struct PlaybackCtx {
    engine_cmd: Sender<EngineCmd>,
    sample_rate: u32,
    pub controls: Arc<Controls>,
    pub generation: Arc<AtomicU64>,
}

impl PlaybackCtx {
    pub fn progress_ratio(&self) -> f32 {
        self.controls.progress(self.sample_rate).0
    }

    pub fn duration_secs(&self) -> f32 {
        self.controls.duration()
    }

    // Pide un seek al gestor del motor. El hilo de progreso queda en pausa
    // (`seek_pending`) hasta que el motor termine el swap diferido.
    pub fn seek(&self, seconds: f32) {
        let track_id = self.controls.current_track.load(Ordering::Relaxed);
        self.controls.seek_pending.store(true, Ordering::Relaxed);
        if self.engine_cmd.send(EngineCmd::Seek { seconds, track_id }).is_err() {
            self.controls.seek_pending.store(false, Ordering::Relaxed);
        }
    }
}

// Crea el motor en su hilo gestor y abre el stream una vez para toda la
// sesión. Devuelve el contexto para pedir pistas desde la UI.
pub fn spawn_engine(
    controls: Arc<Controls>,
    eq_params: Arc<EqParams>,
    limiter_params: Arc<LimiterParams>,
    output_params: Arc<OutputParams>,
) -> Result<PlaybackCtx, Box<dyn std::error::Error>> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCmd>();
    let (ack_tx, ack_rx) = mpsc::channel::<Result<u32, String>>();

    let thread_controls = controls.clone();
    let thread_eq = eq_params.clone();
    let thread_lim = limiter_params.clone();
    let thread_out = output_params.clone();
    thread::spawn(move || {
        let mut engine = match AudioEngine::new() {
            Ok(e) => e,
            Err(e) => {
                let _ = ack_tx.send(Err(e.to_string()));
                return;
            }
        };
        println!("Dispositivo reconocido. Sample rate: {} Hz, {} canales", engine.sample_rate(), engine.channels());
        if let Err(e) = engine.start(thread_controls.clone(), thread_eq, thread_lim, thread_out) {
            let _ = ack_tx.send(Err(e.to_string()));
            return;
        }
        let _ = ack_tx.send(Ok(engine.sample_rate()));
        // Dueño único del motor: atiende pistas de una en una, en orden.
        // Los cambios rápidos se serializan aquí solos, sin mutex.
        for cmd in cmd_rx {
            match cmd {
                EngineCmd::PlayTrack { path, track_id } => {
                    if let Err(e) = engine.play_track(&path, track_id, &thread_controls) {
                        eprintln!("Error al arrancar pista: {e}");
                    }
                }
                EngineCmd::Seek { seconds, track_id } => {
                    if thread_controls.current_track.load(Ordering::Relaxed) == track_id {
                        if let Err(e) = engine.seek(seconds, &thread_controls) {
                            eprintln!("Error al buscar posición: {e}");
                            thread_controls.seek_pending.store(false, Ordering::Relaxed);
                        }
                    } else {
                        // Comando de una pista que ya fue sustituida.
                        thread_controls.seek_pending.store(false, Ordering::Relaxed);
                    }
                }
            }
        }
    });

    let sample_rate = ack_rx.recv().map_err(|_| "el hilo del motor murió al arrancar")?
        .map_err(|e| format!("Sin dispositivo de audio: {e}"))?;
    Ok(PlaybackCtx {
        engine_cmd: cmd_tx,
        sample_rate,
        controls,
        generation: Arc::new(AtomicU64::new(0)),
    })
}

// Sigue el progreso de una pista en un hilo. `play_id` invalida hilos
// anteriores: solo el último toca la UI, así cambiar de pista no deja
// estados cruzados.
fn spawn_progress(ui_weak: slint::Weak<AppWindow>, ctx: PlaybackCtx, play_id: u64) {
    thread::spawn(move || {
        let current = || ctx.generation.load(Ordering::Relaxed) == play_id;

        // Actualiza la barra hasta que la cancion termine, la sustituya otra
        // pista o el usuario pida salir.
        let mut last_label = String::new();
        while current()
            && !ctx.controls.song_ended.load(Ordering::Relaxed)
            && !ctx.controls.quit.load(Ordering::Relaxed)
        {
            // Mientras el usuario arrastra la barra o el motor está haciendo
            // el swap de un seek, la UI manda: no se pisa barra ni etiqueta.
            let busy = ctx.controls.scrubbing.load(Ordering::Relaxed)
                || ctx.controls.seek_pending.load(Ordering::Relaxed);
            if !busy {
                let (ratio, elapsed) = ctx.controls.progress(ctx.sample_rate);
                let label = metadata::fmt_mmss(elapsed);
                // Solo toca la UI cuando el segundo cambió: cada set repinta la
                // vista de reproducción (~30% CPU a 4 Hz en software).
                if label != last_label {
                    last_label = label.clone();
                    let _ = ui_weak.upgrade_in_event_loop(move |ui| {
                        ui.set_progress(ratio);
                        ui.set_elapsed_label(label.into());
                    });
                }
            }
            thread::sleep(std::time::Duration::from_millis(250));
        }

        if !current() {
            return;
        }
        if ctx.controls.song_ended.load(Ordering::Relaxed) {
            let ui_weak_closure = ui_weak.clone();
            let _ = ui_weak.upgrade_in_event_loop(move |ui| {
                ui.set_is_playing(false);
                ui.set_progress(0.0);
                ui.set_elapsed_label("00:00".into());

                let tracks = ui.get_tracks();
                let len = tracks.row_count();
                if len == 0 { return; }
                let current = ui.get_selected_track();
                let next = if current < 0 { 0 } else { ((current as usize) + 1) % len } as i32;
                let Some(track) = tracks.row_data(next as usize) else { return };

                ui.set_selected_track(next);
                start_track(PathBuf::from(track.path.as_str()), &ui, ui_weak_closure.clone(), &ctx);
            });
        } else {
            let _ = ui_weak.upgrade_in_event_loop(|ui| {
                ui.set_is_playing(false);
            });
        }
    });
}

// Prepara la UI y pide la pista al hilo gestor (hilo de UI).
pub fn start_track(path: PathBuf, ui: &AppWindow, ui_weak: slint::Weak<AppWindow>, ctx: &PlaybackCtx) {
    let play_id = ctx.generation.fetch_add(1, Ordering::Relaxed) + 1;
    ctx.controls.paused.store(false, Ordering::Relaxed);
    // song_ended en false para que la UI no crea que terminó antes de tiempo.
    ctx.controls.song_ended.store(false, Ordering::Relaxed);
    ui.set_is_loading(true);
    
    let duration = show_track_info(ui, &path);
    ctx.controls.reset_progress(duration);
    let ctx_thread = ctx.clone();
    thread::spawn(move || {
        if ctx_thread.generation.load(Ordering::Relaxed) != play_id {
            return;
        }
        // Ciclo para mantener la reproduccion. Al terminar una cancion automaticamente reproduce la siguiente en la cola de tracks. 
        // Si la cola está vacía, se detiene y queda en pausa.

        // La petición viaja al gestor; si la cola está rota, informa en la UI.
        if ctx_thread.engine_cmd.send(EngineCmd::PlayTrack { path, track_id: play_id }).is_err() {
            if ctx_thread.generation.load(Ordering::Relaxed) == play_id {
                let _ = ui_weak.upgrade_in_event_loop(|ui| {
                    ui.set_is_loading(false);
                    ui.set_track_title("Error al cargar".into());
                });
            }
            return;
        }
        if ctx_thread.generation.load(Ordering::Relaxed) == play_id {
            let _ = ui_weak.upgrade_in_event_loop(|ui| {
                ui.set_is_loading(false);
                ui.set_is_playing(true);
            });
        }
        spawn_progress(ui_weak, ctx_thread, play_id);
    });
}
