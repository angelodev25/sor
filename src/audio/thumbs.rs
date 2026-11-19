// Miniaturas de carátula (48px) con caché en disco.
//
// Decodificar la carátula de cada pista costaba ~5-10 ms (el 95% del tiempo
// de cargar una carpeta), así que las miniaturas se generan bajo demanda:
// solo para las filas visibles, y se guardan en `~/.cache/sor/thumbs` para
// que la siguiente visita a la carpeta sea casi inmediata.
use std::path::{Path, PathBuf};

use image::RgbaImage;

// Lado de la miniatura y radio de las esquinas redondeadas (8px = el
// `border-radius` de la fila de la biblioteca).
pub const THUMB_SIZE: u32 = 48;
const THUMB_RADIUS: u32 = 8;

// Hornea las 4 esquinas (radio `radius`) en el alpha con supersampling 4x4:
// el renderer software no soporta `border-radius` + `clip`.
pub fn round_corners(img: &mut RgbaImage, radius: u32) {
    let (w, h) = (img.width(), img.height());
    let (lx, ly) = (w as f32 - 1.0, h as f32 - 1.0);
    let r = radius as f32;
    for y in 0..h {
        let cy = if (y as f32) < r { r }
            else if (y as f32) > ly - r { ly - r }
            else { continue };
        for x in 0..w {
            let cx = if (x as f32) < r { r }
                else if (x as f32) > lx - r { lx - r }
                else { continue };
            let mut inside = 0u32;
            for sy in 0..4 {
                let py = y as f32 + (sy as f32 + 0.5) / 4.0;
                for sx in 0..4 {
                    let px = x as f32 + (sx as f32 + 0.5) / 4.0;
                    if ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() < r {
                        inside += 1;
                    }
                }
            }
            let p = img.get_pixel_mut(x, y);
            p.0[3] = ((inside as f32 / 16.0) * p.0[3] as f32) as u8;
        }
    }
}

// Hash FNV-1a de 64 bits. La clave de caché tiene que ser estable entre
// ejecuciones (`DefaultHasher` no lo garantiza entre versiones de Rust).
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

// Clave de la miniatura: ruta + mtime + tamaño. Si el fichero cambia, la
// miniatura se regenera (la anterior queda obsoleta en la caché).
fn cache_key(path: &Path) -> Option<u64> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos() as u64;
    let mut buf = Vec::with_capacity(path.as_os_str().len() + 32);
    buf.extend_from_slice(path.to_string_lossy().as_bytes());
    buf.extend_from_slice(&mtime.to_le_bytes());
    buf.extend_from_slice(&meta.len().to_le_bytes());
    Some(fnv1a(&buf))
}

fn cache_path(path: &Path) -> Option<PathBuf> {
    let key = cache_key(path)?;
    Some(dirs::cache_dir()?.join("sor").join("thumbs").join(format!("{key:016x}.png")))
}

// Miniatura de la carátula de `path`. Si no está en la caché, la decodifica
// y la guarda (PNG con alpha: las esquinas redondeadas van en el alpha).
pub fn load_thumb(path: &Path) -> Option<RgbaImage> {
    let cache = cache_path(path);
    if let Some(file) = &cache
        && let Ok(img) = image::open(file)
    {
        return Some(img.to_rgba8());
    }
    let bytes = super::metadata::read_cover_bytes(path)?;
    let thumb = decode_thumb(&bytes)?;
    if let Some(file) = &cache {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = thumb.save(file);
    }
    Some(thumb)
}

// Decodifica la carátula y la deja en 48x48 con las esquinas redondeadas.
//
// Se decodifica en RGB8 y se usa `thumbnail` (muestreo entero): convertir a
// RGBA a tamaño completo y filtrar con Triangle costaba ~40% más.
pub fn decode_thumb(bytes: &[u8]) -> Option<RgbaImage> {
    let img = image::load_from_memory(bytes).ok()?;
    let rgb = img.into_rgb8();
    let small = image::imageops::thumbnail(&rgb, THUMB_SIZE, THUMB_SIZE);
    let mut rgba = image::DynamicImage::ImageRgb8(small).into_rgba8();
    round_corners(&mut rgba, THUMB_RADIUS);
    Some(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_key_changes_when_the_file_changes() {
        let dir = std::env::temp_dir().join("sor-thumbs-test");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("a.mp3");
        std::fs::write(&file, b"uno").unwrap();
        let k1 = cache_key(&file).unwrap();
        // Cambiar el contenido cambia mtime/tamaño -> clave distinta.
        std::thread::sleep(std::time::Duration::from_millis(10));
        std::fs::write(&file, b"diferente").unwrap();
        let k2 = cache_key(&file).unwrap();
        assert_ne!(k1, k2, "la clave debe cambiar al cambiar el fichero");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thumb_is_48px() {
        // PNG 2x2 en rojo: al escalarlo a 48 sale una miniatura 48x48.
        let px = image::RgbaImage::from_fn(2, 2, |_, _| image::Rgba([255, 0, 0, 255]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(px.clone())
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        let thumb = decode_thumb(&buf).expect("debe decodificar");
        assert_eq!((thumb.width(), thumb.height()), (THUMB_SIZE, THUMB_SIZE));
    }

    #[test]
    fn cache_saves_and_returns_the_thumb() {
        let dir = std::env::temp_dir().join("sor-thumbs-cache-test");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("c.mp3");
        std::fs::write(&file, b"x").unwrap();
        let cache = cache_path(&file).unwrap();
        let mut thumb = RgbaImage::new(THUMB_SIZE, THUMB_SIZE);
        thumb.put_pixel(0, 0, image::Rgba([1, 2, 3, 255]));
        if let Some(parent) = cache.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        thumb.save(&cache).unwrap();

        // Lo que hay en la caché se lee tal cual (segunda visita).
        let leida = image::open(&cache).unwrap().to_rgba8();
        assert_eq!(leida.dimensions(), (THUMB_SIZE, THUMB_SIZE));
        assert_eq!(leida.get_pixel(0, 0).0, [1, 2, 3, 255]);

        let _ = std::fs::remove_file(&cache);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
