// Utilidades compartidas por las cachés de la biblioteca (miniaturas y
// carpetas). Todo bajo `~/.cache/sor`, que se puede borrar sin consecuencias.
use std::path::{Path, PathBuf};

// Raíz de las cachés (~/.cache/sor).
pub fn root() -> Option<PathBuf> {
    dirs::cache_dir().map(|p| p.join("sor"))
}

// Hash FNV-1a de 64 bits. La clave de caché tiene que ser estable entre
// ejecuciones (`DefaultHasher` no lo garantiza entre versiones de Rust).
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

// Fichero de caché de una carpeta. Se canonicaliza la ruta para que la misma
// carpeta dé siempre la misma clave (aunque se llegue por un symlink).
pub fn folder_cache_path(dir: &Path) -> Option<PathBuf> {
    let key_path = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    Some(root()?.join("folders").join(format!("{:016x}.json", fnv1a(key_path.to_string_lossy().as_bytes()))))
}
