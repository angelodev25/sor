use std::path::{Path, PathBuf};
use dirs;

// Una pista encontrada en disco. Sin tipos de UI: la conversión a la fila
// de Slint vive en el puente de reproducción.
#[derive(Clone)]
pub struct LibraryTrack {
    pub title: String,
    pub artist: String,
    pub file_name: String,
    pub path: PathBuf,
}

const AUDIO_EXTS: &[&str] = &["mp3", "m4a", "flac", "ogg", "oga", "opus", "wav", "aac", "wma", "aiff", "aif"];

pub(crate) fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

// Devuelve la carpeta de música del sistema (~/Music, ~/Música, etc.)
// Fallback: $HOME o directorio actual.
pub fn get_music_dir() -> PathBuf {
    // Primero intenta audio_dir (estándar XDG)
    if let Some(dir) = dirs::audio_dir() {
        return dir;
    }
    // En Linux, audio_dir a menudo no está configurado; intenta home_dir + Music/Música
    if let Some(home) = dirs::home_dir() {
        let music = home.join("Music");
        let musica = home.join("Música");
        if music.exists() {
            return music;
        }
        if musica.exists() {
            return musica;
        }
        // Si no existe ninguna, devuelve ~/Music para que la cree el usuario
        return music;
    }
    // Último fallback: directorio actual
    PathBuf::from(".")
}
