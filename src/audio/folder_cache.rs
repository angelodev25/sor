// Caché de carpetas: guarda los tags de cada archivo para que volver a
// entrar en una carpeta no vuelva a abrir todos los archivos con lofty.
//
// En vez de una huella de carpeta (que solo dice "algo cambió"), se guarda
// una entrada por archivo con tamaño, mtime, inode y tipo. Comparando ese
// manifiesto con el estado actual del disco se sabe exactamente qué archivo
// se añadió, borró o modificó, y solo se re-leen esos.
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use super::cache;

const VERSION: u32 = 2;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedTrack {
    pub title: String,
    pub artist: String,
    pub file_name: String,
    pub path: PathBuf,
    pub duration_secs: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedEntry {
    pub is_dir: bool,
    pub size: u64,
    pub mtime_ns: u64,
    pub inode: u64,
    // `None` para subcarpetas.
    pub track: Option<CachedTrack>,
}

#[derive(Serialize, Deserialize)]
struct FolderSnapshot {
    version: u32,
    // Ordenado por nombre: el mismo orden en el que se muestran las pistas.
    entries: BTreeMap<String, CachedEntry>,
}

// Resultado de comparar la caché con el disco.
pub struct Reconciled {
    // Estado que se puede mostrar ya (con los metadatos cacheados).
    pub entries: BTreeMap<String, CachedEntry>,
    // Archivos nuevos o modificados: hay que leer sus tags (fase 2).
    pub pending: Vec<(String, CachedEntry)>,
}

// Manifiesto ligero: read_dir + stat, sin abrir ningún archivo de audio.
fn manifest(dir: &Path) -> Option<BTreeMap<String, CachedEntry>> {
    let read_dir = std::fs::read_dir(dir).ok()?;
    let mut entries = BTreeMap::new();
    for entry in read_dir.flatten() {
        let meta = entry.metadata().ok()?;
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        entries.insert(
            entry.file_name().to_string_lossy().into_owned(),
            CachedEntry {
                is_dir: meta.is_dir(),
                size: meta.len(),
                mtime_ns,
                inode: meta.ino(),
                track: None,
            },
        );
    }
    Some(entries)
}

fn load(dir: &Path) -> Option<FolderSnapshot> {
    let data = std::fs::read_to_string(cache::folder_cache_path(dir)?).ok()?;
    let snapshot: FolderSnapshot = serde_json::from_str(&data).ok()?;
    if snapshot.version != VERSION {
        return None;
    }
    Some(snapshot)
}

// Guarda el estado completo. Se escribe a un temporal y se renombra para
// que un corte no deje un JSON a medias.
pub fn save(dir: &Path, entries: &BTreeMap<String, CachedEntry>) {
    let Some(path) = cache::folder_cache_path(dir) else { return; };
    let Some(parent) = path.parent() else { return; };
    let _ = std::fs::create_dir_all(parent);
    let Ok(json) = serde_json::to_vec(&FolderSnapshot { version: VERSION, entries: entries.clone() }) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn same_fingerprint(a: &CachedEntry, b: &CachedEntry) -> bool {
    a.is_dir == b.is_dir && a.size == b.size && a.mtime_ns == b.mtime_ns && a.inode == b.inode
}

// Compara la caché con el disco y prepara lo que se puede mostrar ya y lo
// que hay que releer.
pub fn reconcile(dir: &Path) -> Reconciled {
    let cached = load(dir);
    let current = manifest(dir).unwrap_or_default();
    let mut entries = BTreeMap::new();
    let mut pending = Vec::new();

    for (name, fresh) in current {
        // Los archivos que no son de audio nunca se cachean ni se muestran.
        if !fresh.is_dir && !super::library::is_audio_file(&dir.join(&name)) {
            continue;
        }
        let old = cached.as_ref().and_then(|c| c.entries.get(&name));
        if old.is_some_and(|o| same_fingerprint(o, &fresh)) {
            // Sin cambios: se reutilizan los tags cacheados.
            entries.insert(name, old.unwrap().clone());
            continue;
        }
        if fresh.is_dir {
            // Las carpetas no necesitan lofty: se añaden al momento.
            entries.insert(name, fresh);
            continue;
        }
        if let Some(old) = old {
            // Modificado: se muestra lo cacheado mientras se relee.
            entries.insert(name.clone(), old.clone());
        }
        // Nuevo: no tiene metadatos todavía, aparecerá tras la fase 2.
        pending.push((name, fresh));
    }

    Reconciled { entries, pending }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_detects_exact_changes() {
        let dir = std::env::temp_dir().join("sor-folder-cache-fixture");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        // Si una ejecución anterior dejó caché, este test empieza de cero.
        if let Some(cache_file) = cache::folder_cache_path(&dir) {
            let _ = std::fs::remove_file(cache_file);
        }
        std::fs::write(dir.join("a.mp3"), b"aaa").unwrap();
        std::fs::write(dir.join("b.mp3"), b"bbb").unwrap();
        let _ = std::fs::create_dir(dir.join("subdir"));

        // Primera visita: no hay caché; los dos archivos van a fase 2.
        let first = reconcile(&dir);
        assert_eq!(first.pending.len(), 2);
        assert_eq!(first.entries.len(), 1); // solo la subcarpeta
        assert!(first.entries.get("subdir").is_some_and(|e| e.is_dir));

        // Guardamos la caché con los tags ya leídos.
        let mut saved = manifest(&dir).unwrap();
        for (name, e) in saved.iter_mut() {
            if !e.is_dir {
                e.track = Some(CachedTrack {
                    title: name.clone(),
                    artist: "Artista".into(),
                    file_name: name.clone(),
                    path: dir.join(name),
                    duration_secs: 1.0,
                });
            }
        }
        save(&dir, &saved);

        // Segunda visita sin cambios: nada que releer y tags cacheados.
        let second = reconcile(&dir);
        assert!(second.pending.is_empty());
        assert_eq!(second.entries.len(), 3);
        assert!(second.entries.get("a.mp3").is_some_and(|e| {
            e.track.as_ref().is_some_and(|t| t.duration_secs == 1.0)
        }), "la duración también se recupera de la caché");

        // Cambios: b modificado, a borrado, c nuevo.
        std::fs::write(dir.join("b.mp3"), b"bbbb changed").unwrap();
        std::fs::remove_file(dir.join("a.mp3")).unwrap();
        std::fs::write(dir.join("c.mp3"), b"ccc").unwrap();
        let third = reconcile(&dir);
        assert_eq!(third.pending.len(), 2, "solo b (modificado) y c (nuevo)");
        assert!(!third.entries.contains_key("a.mp3"), "el borrado desaparece");
        assert!(third.entries.contains_key("b.mp3"), "el modificado se muestra cacheado");
        assert!(!third.entries.contains_key("c.mp3"), "el nuevo no está en la fase 1");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_distinta_invalida_la_cache() {
        let dir = std::env::temp_dir().join("sor-folder-cache-version");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        if let Some(cache_file) = cache::folder_cache_path(&dir) {
            let _ = std::fs::remove_file(cache_file);
        }
        std::fs::write(dir.join("a.mp3"), b"aaa").unwrap();

        let rec = reconcile(&dir);
        save(&dir, &rec.entries);
        let cache_file = cache::folder_cache_path(&dir).unwrap();
        let json = std::fs::read_to_string(&cache_file).unwrap().replace("\"version\":2", "\"version\":1");
        std::fs::write(&cache_file, json).unwrap();

        assert_eq!(reconcile(&dir).pending.len(), 1, "una versión vieja se ignora");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
