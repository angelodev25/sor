// Configuración persistente: biblioteca (última carpeta visitada) y EQ.
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use serde::{Deserialize, Serialize};
use dirs;

use crate::audio::{EqParams, LimiterParams, OutputParams};

// Directorio ~/.config/sor (lo crea si no existe).
fn config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|mut p| {
        p.push("sor");
        std::fs::create_dir_all(&p).ok();
        p
    })
}

fn config_path(file: &str) -> Option<PathBuf> {
    config_dir().map(|mut p| {
        p.push(file);
        p
    })
}

// Escritura atómica: archivo temporal + rename en el mismo directorio.
fn write_json_atomic<T: Serialize>(path: &Path, value: &T) {
    let Ok(json) = serde_json::to_string_pretty(value) else { return; };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

#[derive(Serialize, Deserialize, Default, Debug, Clone)]
pub struct LibraryConfig {
    pub last_folder: String,
    pub version: u32,
}

impl LibraryConfig {
    pub fn load() -> Self {
        Self::config_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn config_path() -> Option<PathBuf> {
        config_path("library.json")
    }

    pub fn save(&self) {
        if let Some(path) = Self::config_path() {
            write_json_atomic(&path, self);
        }
    }

    pub fn get_last_folder(&self) -> Option<PathBuf> {
        if self.last_folder.is_empty() { return None; }
        let path = PathBuf::from(&self.last_folder);
        if path.exists() && path.is_dir() { Some(path) } else { None }
    }

    pub fn set_last_folder(&mut self, path: &Path) {
        self.last_folder = path.to_string_lossy().into_owned();
        self.version = 1;
        self.save();
    }
}

// Parámetros del panel EQ (9 bandas + drive + limitador + clip + volumen).
// Se guarda en ~/.config/sor/eq.json; campos ausentes usan los defaults.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct EqConfig {
    pub version: u32,
    pub low_gain: f32,
    pub low_resonance: f32,
    pub low_shelf: f32,
    pub mid_gain: f32,
    pub mid_body: f32,
    pub mid_presence: f32,
    pub high_gain: f32,
    pub high_shelf: f32,
    pub high_air: f32,
    pub master_gain: f32,
    pub limiter_enabled: bool,
    pub limiter_ceiling: f32,
    pub volume: f32,
    pub soft_clip_enabled: bool,
    pub soft_clip_coeff: f32,
    pub scroll_fps: u32,
    // Frecuencias de filtro del EQ (Hz), expuestas en Ajustes y usadas para
    // reconstruir los biquads del motor.
    pub low_crossover_freq: f32,
    pub high_crossover_freq: f32,
}

impl Default for EqConfig {
    fn default() -> Self {
        Self {
            version: 2,
            // EQ plano por defecto.
            low_gain: 0.0,
            low_resonance: 0.0,
            low_shelf: 0.0,
            mid_gain: 0.0,
            mid_body: 0.0,
            mid_presence: 0.0,
            high_gain: 0.0,
            high_shelf: 0.0,
            high_air: 0.0,
            master_gain: 0.7,
            limiter_enabled: true,
            limiter_ceiling: 2.0,
            volume: 1.0,
            soft_clip_enabled: false,
            soft_clip_coeff: 0.0,
            scroll_fps: 15,
            low_crossover_freq: 180.0,
            high_crossover_freq: 3500.0,
        }
    }
}

impl EqConfig {
    fn config_path() -> Option<PathBuf> {
        config_path("eq.json")
    }

    fn finite_clamped(v: f32, min: f32, max: f32, fallback: f32) -> f32 {
        if v.is_finite() { v.clamp(min, max) } else { fallback }
    }

    // Evita pánicos/valores absurdos si el archivo fue editado a mano o quedó corrupto.
    pub fn sanitize(&mut self) {
        let d = EqConfig::default();
        self.version = 2;
        self.low_gain = Self::finite_clamped(self.low_gain, -12.0, 12.0, d.low_gain);
        self.low_resonance = Self::finite_clamped(self.low_resonance, -12.0, 12.0, d.low_resonance);
        self.low_shelf = Self::finite_clamped(self.low_shelf, -12.0, 12.0, d.low_shelf);
        self.mid_gain = Self::finite_clamped(self.mid_gain, -12.0, 12.0, d.mid_gain);
        self.mid_body = Self::finite_clamped(self.mid_body, -12.0, 12.0, d.mid_body);
        self.mid_presence = Self::finite_clamped(self.mid_presence, -12.0, 12.0, d.mid_presence);
        self.high_gain = Self::finite_clamped(self.high_gain, -12.0, 12.0, d.high_gain);
        self.high_shelf = Self::finite_clamped(self.high_shelf, -12.0, 12.0, d.high_shelf);
        self.high_air = Self::finite_clamped(self.high_air, -12.0, 12.0, d.high_air);
        self.master_gain = Self::finite_clamped(self.master_gain, 0.0, 1.5, d.master_gain);
        self.limiter_ceiling = Self::finite_clamped(self.limiter_ceiling, -6.0, 3.0, d.limiter_ceiling);
        self.volume = Self::finite_clamped(self.volume, 0.0, 1.0, d.volume);
        self.soft_clip_coeff = Self::finite_clamped(self.soft_clip_coeff, -15.0, 2.0, d.soft_clip_coeff);
        self.scroll_fps = self.scroll_fps.clamp(4, 60);
        self.low_crossover_freq = Self::finite_clamped(self.low_crossover_freq, 20.0, 1500.0, d.low_crossover_freq);
        self.high_crossover_freq = Self::finite_clamped(self.high_crossover_freq, 1500.0, 20000.0, d.high_crossover_freq);
    }

    pub fn load() -> Self {
        let mut cfg: Self = Self::config_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        cfg.sanitize();
        cfg
    }

    pub fn save(&self) {
        if let Some(path) = Self::config_path() {
            write_json_atomic(&path, self);
        }
    }

    // Estado actual del motor (atomics) -> configuración serializable.
    pub fn from_params(eq: &EqParams, lim: &LimiterParams, out: &OutputParams, scroll_fps: u32) -> Self {
        Self {
            version: 2,
            low_gain: eq.get(&eq.low_gain),
            low_resonance: eq.get(&eq.low_resonance),
            low_shelf: eq.get(&eq.low_shelf),
            mid_gain: eq.get(&eq.mid_gain),
            mid_body: eq.get(&eq.mid_body),
            mid_presence: eq.get(&eq.mid_presence),
            high_gain: eq.get(&eq.high_gain),
            high_shelf: eq.get(&eq.high_shelf),
            high_air: eq.get(&eq.high_air),
            master_gain: eq.get(&eq.master_gain),
            limiter_enabled: out.limiter_enabled.load(Ordering::Relaxed),
            limiter_ceiling: f32::from_bits(lim.ceiling.load(Ordering::Relaxed)),
            volume: out.get_volume(),
            soft_clip_enabled: out.soft_clip_enabled.load(Ordering::Relaxed),
            soft_clip_coeff: f32::from_bits(out.soft_clip_coeff.load(Ordering::Relaxed)),
            scroll_fps: scroll_fps.clamp(4, 60),
            low_crossover_freq: eq.get(&eq.low_crossover_freq),
            high_crossover_freq: eq.get(&eq.high_crossover_freq),
        }
    }

    // Configuración -> atomics del motor.
    pub fn apply_to_params(&self, eq: &EqParams, lim: &LimiterParams, out: &OutputParams) {
        eq.set(&eq.low_gain, self.low_gain);
        eq.set(&eq.low_resonance, self.low_resonance);
        eq.set(&eq.low_shelf, self.low_shelf);
        eq.set(&eq.mid_gain, self.mid_gain);
        eq.set(&eq.mid_body, self.mid_body);
        eq.set(&eq.mid_presence, self.mid_presence);
        eq.set(&eq.high_gain, self.high_gain);
        eq.set(&eq.high_shelf, self.high_shelf);
        eq.set(&eq.high_air, self.high_air);
        eq.set(&eq.master_gain, self.master_gain);
        out.limiter_enabled.store(self.limiter_enabled, Ordering::Relaxed);
        lim.ceiling.store(f32::to_bits(self.limiter_ceiling), Ordering::Relaxed);
        out.set_volume(self.volume);
        out.soft_clip_enabled.store(self.soft_clip_enabled, Ordering::Relaxed);
        out.soft_clip_coeff.store(f32::to_bits(self.soft_clip_coeff), Ordering::Relaxed);
        eq.set(&eq.low_crossover_freq, self.low_crossover_freq);
        eq.set(&eq.high_crossover_freq, self.high_crossover_freq);
    }
}