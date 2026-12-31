use std::error::Error as StdError;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

mod audio;
mod config;
mod playback;
mod ui;

use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use ui::{AppWindow, TrackEntry};

use crate::audio::{folder_cache, metadata, Controls, EqParams, LimiterParams, OutputParams};
use crate::config::{EqConfig, LibraryConfig};
use crate::playback::{cached_to_entry, placeholder_cover, spawn_engine, start_track, folder_entries, read_pending, to_track_entries, CoverLoader, FolderView};
use crate::audio::library::get_music_dir;

// Debounce de guardado del EQ: se guarda 500 ms después del último cambio.
const EQ_SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

// Vuelca la configuración del EQ a las propiedades de la UI.
fn apply_eq_to_ui(ui: &AppWindow, cfg: &EqConfig) {
    ui.set_eq_low_gain(cfg.low_gain);
    ui.set_eq_low_shelf(cfg.low_shelf);
    ui.set_eq_low_resonance(cfg.low_resonance);
    ui.set_eq_mid_gain(cfg.mid_gain);
    ui.set_eq_mid_body(cfg.mid_body);
    ui.set_eq_mid_presence(cfg.mid_presence);
    ui.set_eq_high_gain(cfg.high_gain);
    ui.set_eq_high_shelf(cfg.high_shelf);
    ui.set_eq_high_air(cfg.high_air);
    ui.set_eq_master_gain(cfg.master_gain);
    ui.set_eq_limiter_enabled(cfg.limiter_enabled);
    ui.set_eq_limiter_ceiling(cfg.limiter_ceiling);
    ui.set_eq_volume(cfg.volume);
    ui.set_soft_clip_enabled(cfg.soft_clip_enabled);
    ui.set_soft_clipping(cfg.soft_clip_coeff);
    ui.set_settings_scroll_fps(cfg.scroll_fps as f32);
    ui.set_eq_low_crossover_freq(cfg.low_crossover_freq);
    ui.set_eq_high_crossover_freq(cfg.high_crossover_freq);
}

fn ui_scroll_fps(ui: &AppWindow) -> u32 {
    ui.get_settings_scroll_fps().round() as u32
}

// Reinicia el debounce: el guardado ocurre 500 ms después del último cambio.
fn schedule_eq_save(
    timer: &Timer,
    eq: &Arc<EqParams>,
    lim: &Arc<LimiterParams>,
    out: &Arc<OutputParams>,
    scroll_fps: u32,
) {
    let eq = eq.clone();
    let lim = lim.clone();
    let out = out.clone();
    timer.start(TimerMode::SingleShot, EQ_SAVE_DEBOUNCE, move || {
        EqConfig::from_params(&eq, &lim, &out, scroll_fps).save();
    });
}

// Actualiza la UI con el contenido de una carpeta.
fn apply_folder_view(
    ui: &AppWindow,
    view: &FolderView,
    config: &mut LibraryConfig,
    covers: &CoverLoader,
) {
    // Activar reset de scroll: solo al cambiar de carpeta/pestaña,
    // no al cambiar de vista Player <-> Biblioteca.
    ui.set_library_reset_scroll(true);
    ui.set_folder_path(view.current_path.to_string_lossy().into_owned().into());
    ui.set_folder_name(view.current_path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
        .into());
    ui.set_tracks(ModelRc::new(VecModel::from(to_track_entries(&view.tracks))));
    ui.set_selected_track(-1);

    let subdirs_entries: Vec<crate::ui::SubdirEntry> = view.subdirs
        .iter()
        .map(|p| crate::ui::SubdirEntry {
            name: p.file_name().unwrap_or_default().to_string_lossy().into_owned().into(),
            path: p.to_string_lossy().into_owned().into(),
        })
        .collect();
    ui.set_subdirs(ModelRc::new(VecModel::from(subdirs_entries)));
    ui.set_active_tab_index(0);
    ui.set_show_back_arrow(view.parent_path.is_some());

    config.set_last_folder(&view.current_path);

    // Las carátulas de las primeras filas se piden ya; el resto, cuando las
    // filas entran en pantalla.
    covers.reset_folder();
    covers.request(ui, 0, 14);
}


// Inserta o actualiza filas sin recrear la lista: los archivos nuevos van
// en su posición alfabética y los modificados se sustituyen en su sitio.
fn apply_track_rows(ui: &AppWindow, tracks: Vec<folder_cache::CachedTrack>, covers: &CoverLoader) {
    if tracks.is_empty() { return; }
    let model = ui.get_tracks();
    // El modelo siempre se crea como VecModel en `apply_folder_view`.
    let Some(vec) = model.as_any().downcast_ref::<VecModel<TrackEntry>>() else { return; };
    for track in tracks {
        let row = cached_to_entry(&track);
        let name = row.file_name.clone();
        let found = (0..vec.row_count())
            .find(|&i| vec.row_data(i).is_some_and(|e| e.file_name == name));
        match found {
            Some(i) => vec.set_row_data(i, row),
            None => {
                let pos = (0..vec.row_count())
                    .find(|&i| vec.row_data(i).is_some_and(|e| e.file_name > name))
                    .unwrap_or(vec.row_count());
                vec.insert(pos, row);
            }
        }
    }
    // Las filas sustituidas perdieron su carátula y las insertadas cambiaron
    // los índices: se descartan las peticiones en vuelo y se pide de nuevo.
    covers.reset_folder();
    covers.request(ui, 0, 14);
}

// Abre una carpeta en dos fases: primero se muestra lo que ya está en caché
// (solo `stat`), y si hay archivos nuevos o modificados se leen en segundo
// plano y se publican fila a fila. `generation` descarta los resultados de
// escaneos sustituidos (clicks rápidos en las pestañas).
fn load_folder_async(
    ui_weak: slint::Weak<AppWindow>,
    mut config: LibraryConfig,
    generation: Arc<AtomicU64>,
    covers: CoverLoader,
    path: PathBuf,
) {
    let mine = generation.fetch_add(1, Ordering::Relaxed) + 1;
    thread::spawn(move || {
        let load = folder_entries(&path);
        if generation.load(Ordering::Relaxed) != mine {
            return;
        }

        let mut entries = load.entries;
        let pending = load.pending;
        let view = load.view;
        let has_pending = !pending.is_empty();

        // Fase 1: se muestra ya todo lo que viene de la caché.
        let gen_1 = generation.clone();
        let covers_1 = covers.clone();
        if ui_weak
            .upgrade_in_event_loop(move |ui| {
                if gen_1.load(Ordering::Relaxed) != mine {
                    return;
                }
                apply_folder_view(&ui, &view, &mut config, &covers_1);
                if !has_pending {
                    ui.set_library_loading(false);
                }
            })
            .is_err()
        {
            return;
        }

        if pending.is_empty() {
            // Sin cambios (o solo borrados): se guarda igual para quitar
            // entradas fantasma de la caché.
            folder_cache::save(&path, &entries);
            return;
        }

        // Fase 2: solo los archivos nuevos o modificados.
        let rows = read_pending(&path, pending, &mut entries);
        folder_cache::save(&path, &entries);

        if generation.load(Ordering::Relaxed) != mine {
            return;
        }
        let _ = ui_weak.upgrade_in_event_loop(move |ui| {
            if generation.load(Ordering::Relaxed) != mine {
                return;
            }
            apply_track_rows(&ui, rows, &covers);
            ui.set_library_loading(false);
        });
    });
}

fn main() -> Result<(), Box<dyn StdError>> {
    // Backend de Slint: por defecto el renderer software (winit-software).
    // En una GPU vieja (i915/G33) el FemtoVG con OpenGL acaba ejecutando los
    // shaders GLSL en CPU y hunde el rendimiento: idle 18% -> 4%, RAM 20% -> 1%.
    // Se puede sobrescribir con SLINT_BACKEND=... en el entorno.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        slint::BackendSelector::new()
            .backend_name("winit-software".into())
            .select()?;
    }

    let ui = AppWindow::new()?;
    ui.set_track_title("Titulo".into());
    // Hueco inicial del reproductor, redondeado (el gradiente de Slint no lo está).
    ui.set_cover(placeholder_cover(260, 20));

    // Estado compartido
    let controls = Arc::new(Controls::new());
    let eq_params = Arc::new(EqParams::new());
    let limiter_params = Arc::new(LimiterParams::new());
    let output_params = Arc::new(OutputParams::new());

    // Configuración del EQ persistida en ~/.config/sor/eq.json.
    // Si no existe o está corrupta, se usan los defaults de EqConfig.
    let eq_config = EqConfig::load();
    eq_config.apply_to_params(&eq_params, &limiter_params, &output_params);
    apply_eq_to_ui(&ui, &eq_config);

    // Timer del debounce (500 ms) para guardar cambios del panel EQ.
    let eq_save_timer = Rc::new(Timer::default());

    {
        let ui_handle_eq = ui.as_weak();
        let eq_params_eq = eq_params.clone();
        let lim_params_save = limiter_params.clone();
        let out_params_save = output_params.clone();
        let eq_timer = eq_save_timer.clone();
        ui.on_eq_changed(move || {
            if let Some(ui) = ui_handle_eq.upgrade() {
                eq_params_eq.set(&eq_params_eq.low_gain, ui.get_eq_low_gain());
                eq_params_eq.set(&eq_params_eq.low_shelf, ui.get_eq_low_shelf());
                eq_params_eq.set(&eq_params_eq.low_resonance, ui.get_eq_low_resonance());
                eq_params_eq.set(&eq_params_eq.mid_gain, ui.get_eq_mid_gain());
                eq_params_eq.set(&eq_params_eq.mid_body, ui.get_eq_mid_body());
                eq_params_eq.set(&eq_params_eq.mid_presence, ui.get_eq_mid_presence());
                eq_params_eq.set(&eq_params_eq.high_gain, ui.get_eq_high_gain());
                eq_params_eq.set(&eq_params_eq.high_shelf, ui.get_eq_high_shelf());
                eq_params_eq.set(&eq_params_eq.high_air, ui.get_eq_high_air());
                eq_params_eq.set(&eq_params_eq.master_gain, ui.get_eq_master_gain());
                schedule_eq_save(&eq_timer, &eq_params_eq, &lim_params_save, &out_params_save, ui_scroll_fps(&ui));
            }
        });
    }

    {
        let ui_handle_lim = ui.as_weak();
        let output_lim = output_params.clone();
        let lim_params_clone = limiter_params.clone();
        let eq_params_save = eq_params.clone();
        let eq_timer = eq_save_timer.clone();
        ui.on_limiter_changed(move || {
            if let Some(ui) = ui_handle_lim.upgrade() {
                output_lim.limiter_enabled.store(ui.get_eq_limiter_enabled(), Ordering::Relaxed);
                lim_params_clone.ceiling.store(f32::to_bits(ui.get_eq_limiter_ceiling()), Ordering::Relaxed);
                schedule_eq_save(&eq_timer, &eq_params_save, &lim_params_clone, &output_lim, ui_scroll_fps(&ui));
            }
        });
    }

    {
        let ui_handle_vol = ui.as_weak();
        let out_params = output_params.clone();
        let eq_params_save = eq_params.clone();
        let lim_params_save = limiter_params.clone();
        let eq_timer = eq_save_timer.clone();
        ui.on_output_changed(move || {
            if let Some(ui) = ui_handle_vol.upgrade() {
                out_params.set_volume(ui.get_eq_volume());
                out_params.soft_clip_coeff
                    .store(f32::to_bits(ui.get_soft_clipping()), Ordering::Relaxed);
                out_params.soft_clip_enabled
                    .store(ui.get_soft_clip_enabled(), Ordering::Relaxed);
                schedule_eq_save(&eq_timer, &eq_params_save, &lim_params_save, &out_params, ui_scroll_fps(&ui));
            }
        });
    }

    {
        let ui_handle_settings = ui.as_weak();
        let out_params_save = output_params.clone();
        let eq_params_save = eq_params.clone();
        let lim_params_save = limiter_params.clone();
        let eq_timer = eq_save_timer.clone();
        ui.on_settings_changed(move || {
            if let Some(ui) = ui_handle_settings.upgrade() {
                eq_params_save.set(&eq_params_save.low_crossover_freq, ui.get_eq_low_crossover_freq());
                eq_params_save.set(&eq_params_save.high_crossover_freq, ui.get_eq_high_crossover_freq());
                schedule_eq_save(&eq_timer, &eq_params_save, &lim_params_save, &out_params_save, ui_scroll_fps(&ui));
            }
        });
    }

    let ui_handle = ui.as_weak();

    // Cargador perezoso de miniaturas: las carátulas se decodifican solo
    // cuando su fila entra en pantalla.
    let covers = CoverLoader::new(ui.as_weak());

    // Petición de miniaturas del rango visible de la biblioteca.
    {
        let ui_handle_covers = ui.as_weak();
        let covers_req = covers.clone();
        ui.on_covers_requested(move |scroll_px, viewport_px| {
            let Some(ui) = ui_handle_covers.upgrade() else { return };
            // Altura de fila: la misma de library_row.slint.
            const ROW_H: f32 = 68.0;
            // Dos filas de margen por delante para no ver huecos al
            // desplazar rápido.
            let first = (((scroll_px - 2.0 * ROW_H) / ROW_H).floor().max(0.0)) as usize;
            let last = (((scroll_px + viewport_px) / ROW_H).floor().max(0.0)) as usize;
            covers_req.request(&ui, first, last);
        });
    }

    // Copias para el guardado final al cerrar (después de ui.run()).
    let eq_final = eq_params.clone();
    let lim_final = limiter_params.clone();
    let out_final = output_params.clone();

    // Motor en su hilo gestor + stream persistente. Falla rápido si no hay audio.
    let ctx = spawn_engine(controls, eq_params, limiter_params, output_params)?;

    // --- Inicialización de la Biblioteca con persistencia ---
    let mut lib_config = LibraryConfig::load();
    let start_dir = lib_config.get_last_folder().unwrap_or_else(get_music_dir);

    // Guardar carpeta inicial si no había config previa
    if lib_config.last_folder.is_empty() {
        lib_config.set_last_folder(&start_dir);
    }

    // Generación de los escaneos: solo el último en terminar publica.
    let generation = Arc::new(AtomicU64::new(0));

    // La carpeta inicial se escanea en un hilo: la ventana aparece ya y el
    // spinner avisa de que está cargando.
    ui.set_library_loading(true);
    load_folder_async(
        ui.as_weak(),
        lib_config.clone(),
        generation.clone(),
        covers.clone(),
        start_dir.clone(),
    );

    // Callback: navegar a una ruta (desde tab click, back, etc.)
    {
        let ui_handle_nav = ui.as_weak();
        let config_nav = lib_config.clone();
        let covers_nav = covers.clone();
        let generation_nav = generation.clone();
        ui.on_navigate(move |path_str| {
            let Some(ui) = ui_handle_nav.upgrade() else { return };
            let path = PathBuf::from(path_str.as_str());
            ui.set_library_loading(true);
            load_folder_async(
                ui_handle_nav.clone(),
                config_nav.clone(),
                generation_nav.clone(),
                covers_nav.clone(),
                path,
            );
        });
    }

    // Callback: volver a carpeta padre
    {
        let ui_handle_back = ui.as_weak();
        let config_back = lib_config.clone();
        let covers_back = covers.clone();
        let generation_back = generation.clone();
        ui.on_go_back(move || {
            let Some(ui) = ui_handle_back.upgrade() else { return };
            let current = PathBuf::from(ui.get_folder_path().as_str());
            let Some(parent) = current.parent() else { return };
            let parent = parent.to_path_buf();
            ui.set_library_loading(true);
            load_folder_async(
                ui_handle_back.clone(),
                config_back.clone(),
                generation_back.clone(),
                covers_back.clone(),
                parent,
            );
        });
    }

    // Callback: cambiar pestaña (0 = carpeta actual, 1+ = subdirs)
    {
        let ui_handle_tab = ui.as_weak();
        let config_tab = lib_config.clone();
        let covers_tab = covers.clone();
        let generation_tab = generation.clone();
        ui.on_tab_changed(move |tab_idx| {
            let Some(ui) = ui_handle_tab.upgrade() else { return };
            let current = PathBuf::from(ui.get_folder_path().as_str());
            let subdirs_model = ui.get_subdirs();

            let target_path = if tab_idx == 0 {
                // Carpeta actual
                current.clone()
            } else if let Some(subdir) = subdirs_model.row_data((tab_idx - 1) as usize) {
                PathBuf::from(subdir.path.as_str())
            } else {
                return;
            };

            ui.set_library_loading(true);
            load_folder_async(
                ui_handle_tab.clone(),
                config_tab.clone(),
                generation_tab.clone(),
                covers_tab.clone(),
                target_path,
            );
        });
    }
    // Reescanea la ruta escrita en la barra de la Biblioteca (legacy open-folder)
    {
        let ui_handle_scan = ui.as_weak();
        let config_scan = lib_config.clone();
        let covers_scan = covers.clone();
        let generation_scan = generation.clone();
        ui.on_open_folder(move || {
            let Some(ui) = ui_handle_scan.upgrade() else { return };
            let dir = PathBuf::from(ui.get_folder_path().as_str());
            ui.set_library_loading(true);
            load_folder_async(
                ui_handle_scan.clone(),
                config_scan.clone(),
                generation_scan.clone(),
                covers_scan.clone(),
                dir,
            );
        });
    }

    // Click en una fila: reproduce esa pista.
    {
        let ui_handle_track = ui.as_weak();
        let ctx_track = ctx.clone();
        ui.on_track_clicked(move |idx| {
            let Some(ui) = ui_handle_track.upgrade() else { return };
            if ui.get_is_loading() {
                return;
            }
            let Some(track) = ui.get_tracks().row_data(idx as usize) else { return };
            ui.set_selected_track(idx);
            start_track(PathBuf::from(track.path.as_str()), &ui, ui_handle_track.clone(), &ctx_track);
        });
    }

    // Anterior / siguiente con bucle (último → primero y viceversa).
    {
        let ui_handle_prev = ui.as_weak();
        let ctx_prev = ctx.clone();
        ui.on_previous_track(move || {
            let Some(ui) = ui_handle_prev.upgrade() else { return };
            if ui.get_is_loading() {
                return;
            }
            let tracks = ui.get_tracks();
            let len = tracks.row_count();
            if len == 0 { return; }
            let current = ui.get_selected_track();
            let idx = if current < 0 { len - 1 } else { ((current as usize) + len - 1) % len } as i32;
            let Some(track) = tracks.row_data(idx as usize) else { return };
            ui.set_selected_track(idx as i32);
            start_track(PathBuf::from(track.path.as_str()), &ui, ui_handle_prev.clone(), &ctx_prev);
        });
        let ui_handle_next = ui.as_weak();
        let ctx_next = ctx.clone();
        ui.on_next_track(move || {
            let Some(ui) = ui_handle_next.upgrade() else { return };
            if ui.get_is_loading() {
                return;
            }
            let tracks = ui.get_tracks();
            let len = tracks.row_count();
            if len == 0 { return; }
            let current = ui.get_selected_track();
            let idx = if current < 0 { 0 } else { ((current as usize) + 1) % len } as i32;
            let Some(track) = tracks.row_data(idx as usize) else { return };
            ui.set_selected_track(idx as i32);
            start_track(PathBuf::from(track.path.as_str()), &ui, ui_handle_next.clone(), &ctx_next);
        });
    }

    // Seek de la barra de progreso: preview mientras se arrastra y seek
    // efectivo al soltar. En ambos casos, sin pista cargada la barra vuelve
    // a la posición real.
    {
        let ui_handle_seek_preview = ui.as_weak();
        let ctx_seek_preview = ctx.clone();
        ui.on_seek_preview(move |ratio| {
            let Some(ui) = ui_handle_seek_preview.upgrade() else { return };
            let controls = &ctx_seek_preview.controls;
            let duration = ctx_seek_preview.duration_secs();
            if ui.get_is_loading()
                || !controls.song_loaded.load(Ordering::Relaxed)
                || duration <= 0.0
            {
                ui.set_progress(ctx_seek_preview.progress_ratio());
                return;
            }
            controls.scrubbing.store(true, Ordering::Relaxed);
            let secs = ratio.clamp(0.0, 1.0) * duration;
            ui.set_elapsed_label(metadata::fmt_mmss(secs).into());
        });
    }
    {
        let ui_handle_seek_commit = ui.as_weak();
        let ctx_seek_commit = ctx.clone();
        ui.on_seek_committed(move |ratio| {
            let Some(ui) = ui_handle_seek_commit.upgrade() else { return };
            let controls = &ctx_seek_commit.controls;
            controls.scrubbing.store(false, Ordering::Relaxed);
            let duration = ctx_seek_commit.duration_secs();
            if ui.get_is_loading()
                || !controls.song_loaded.load(Ordering::Relaxed)
                || duration <= 0.0
            {
                ui.set_progress(ctx_seek_commit.progress_ratio());
                return;
            }
            let secs = ratio.clamp(0.0, 1.0) * duration;
            ui.set_elapsed_label(metadata::fmt_mmss(secs).into());
            ctx_seek_commit.seek(secs);
        });
    }

    // Callback del boton play/pause de la ui
    let ctx_play = ctx.clone();
    ui.on_play_pause(move || {
        let ui = ui_handle.unwrap();

        if ui.get_is_loading() {
            return;
        }

        if !ctx_play.controls.song_loaded.load(Ordering::Relaxed) {
            // Primera reproducción: seleccionada o primera de la lista.
            let tracks = ui.get_tracks();
            let idx = ui.get_selected_track();
            let row = (idx >= 0)
                .then(|| tracks.row_data(idx as usize))
                .flatten()
                .or_else(|| if tracks.row_count() > 0 { tracks.row_data(0) } else { None });
            let Some(track) = row else {
                ui.set_track_title("No hay audio en la carpeta".into());
                return;
            };
            if idx < 0 {
                ui.set_selected_track(0);
            }
            start_track(PathBuf::from(track.path.as_str()), &ui, ui_handle.clone(), &ctx_play);
        } else {
            // Pausa / reanudar.
            let resume = !ui.get_is_playing();
            ctx_play.controls.paused.store(!resume, Ordering::Relaxed);
            ui.set_is_playing(resume);
        }
    });
    
    println!("Ventana lista, ejecutando UI...");
    ui.run()?;
    // Flush final si había un guardado pendiente del debounce.
    EqConfig::from_params(&eq_final, &lim_final, &out_final, ui_scroll_fps(&ui)).save();
    Ok(())
}