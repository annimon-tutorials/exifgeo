use exif::{DateTime, In, Tag, Value};
use serde::Serialize;
use std::fs::File;
use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::{env, fs};
use walkdir::WalkDir;

#[cfg_attr(any(), rustfmt::skip)]
const SUPPORTED_EXTENSIONS: [&str; 19] = [
    // Common
    "jpg", "jpeg", "png", "webp", "heic", "avif",
    // Raw
    "tif", "tiff", "dng", "raw",
    // Camera specific
    "arw", "orf", "sr2", "crw", "cr2", "cr3", "nef", "srw", "rw2"
];
const UNKNOWN: &str = "Unknown";

static MAP_HTML: &[u8] = include_bytes!("map.html");

#[derive(Serialize)]
struct PhotoInfo {
    name: String,
    path: String,
    thumb: String,
    lat: f32,
    lon: f32,
    make: String,
    model: String,
    date: String,
    direction: Option<f64>,
    direction_ref: Option<String>,
}

enum ThumbMode {
    None,
    Exif,
}

impl ThumbMode {
    fn create_dir(&self, thumbs_dir: &str) -> Result<(), std::io::Error> {
        match self {
            ThumbMode::Exif => fs::create_dir_all(thumbs_dir),
            _ => Ok(()),
        }
    }
}

fn main() -> ExitCode {
    let mut args: Vec<_> = env::args_os().skip(1).collect();
    let thumb_mode = if let Some(index) = args.iter().position(|arg| arg == "-nt") {
        args.remove(index);
        ThumbMode::None
    } else {
        ThumbMode::Exif
    };

    let dir = args.first().map(PathBuf::from).filter(|path| path.is_dir());
    if dir.is_none() {
        eprintln!("Usage: exifgeo [-nt] <directory>");
        eprintln!("  -nt  No thumbnails");
        return ExitCode::FAILURE;
    }

    let thumbs_dir = "thumbs";
    if let Err(e) = thumb_mode.create_dir(thumbs_dir) {
        eprintln!("Could not create {} directory: {}", thumbs_dir, e);
        return ExitCode::FAILURE;
    }

    let input_dir = dir.unwrap();
    println!(
        "Scanning directory: {}",
        input_dir.as_os_str().to_string_lossy()
    );

    let supported_files = WalkDir::new(input_dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter(|entry| {
            matches!(entry.path()
                .extension()
                .and_then(|ext| ext.to_str()
                .map(|s| s.to_lowercase())), Some(ref e) if SUPPORTED_EXTENSIONS.contains(&e.as_str()))
        })
        .map(|e| e.into_path())
        .collect::<Vec<PathBuf>>();
    let max_files = supported_files.len();

    let mut photos = supported_files
        .iter()
        .enumerate()
        .filter_map(|(idx, path)| {
            let idx = idx + 1;
            print!("\rProcessing file {} / {}", idx, max_files);
            let exif = match File::open(path) {
                Ok(file) => exif::Reader::new()
                    .continue_on_error(true)
                    .read_from_container(&mut BufReader::new(&file))
                    .or_else(|err| {
                        err.distill_partial_result(|errors| {
                            eprintln!("\n{}: {} warning(s)", path.display(), errors.len());
                            errors.iter().for_each(|e| eprintln!("  {}", e));
                        })
                    })
                    .ok()?,
                _ => return None,
            };

            let name = path.file_name()?.to_string_lossy().to_string();
            let latitude = get_coord(&exif, Tag::GPSLatitude, Tag::GPSLatitudeRef, "N")?;
            let longitude = get_coord(&exif, Tag::GPSLongitude, Tag::GPSLongitudeRef, "E")?;
            if latitude.abs() < 0.001 && longitude.abs() < 0.001 {
                return None;
            }
            let make = get_string(&exif, Tag::Make).unwrap_or(UNKNOWN.to_owned());
            let model = get_string(&exif, Tag::Model).unwrap_or(UNKNOWN.to_owned());
            let date = get_datetime(&exif, Tag::DateTimeOriginal).unwrap_or(UNKNOWN.to_owned());
            let thumb = match thumb_mode {
                ThumbMode::Exif => get_thumbnail_data(&exif).and_then(|data| {
                    save_thumbnail(format!("{}/t{}.jpg", thumbs_dir, idx), data)
                })?,
                _ => "".to_owned(),
            };

            Some(PhotoInfo {
                name,
                path: path.display().to_string().replace("\\", "/"),
                thumb,
                lat: latitude as f32,
                lon: longitude as f32,
                make,
                model,
                date,
                direction: get_direction(&exif),
                direction_ref: get_string(&exif, Tag::GPSImgDirectionRef),
            })
        })
        .collect::<Vec<PhotoInfo>>();
    photos.sort_by_key(|v| v.date.clone());

    println!("\nFound {} photo coordinates", photos.len());
    if photos.is_empty() {
        return ExitCode::SUCCESS;
    }

    let map_json = serde_json::to_string(&photos).unwrap_or("[]".to_owned());
    let html = String::from_utf8_lossy(MAP_HTML).replace("{map:1}", &map_json);
    let mut file = File::create("map.html").expect("Could not create map.html file");
    file.write_all(html.as_bytes())
        .expect("Could not write to map.html file");
    ExitCode::SUCCESS
}

fn get_direction(exif: &exif::Exif) -> Option<f64> {
    exif.get_field(Tag::GPSImgDirection, In::PRIMARY)
        .and_then(|field| match &field.value {
            Value::Rational(values) => values.first().filter(|value| value.denom != 0),
            _ => None,
        })
        .map(|value| value.to_f64())
        .filter(|value| *value >= 0.0 && *value < 360.0)
}

fn get_coord(exif: &exif::Exif, tag: Tag, tag_ref: Tag, positive_char: &str) -> Option<f64> {
    exif.get_field(tag, In::PRIMARY)
        .and_then(|f| match f.value {
            Value::Rational(ref v) if v.len() >= 3 => {
                Some(v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0)
            }
            _ => None,
        })
        .map(|value| {
            let char = get_string(exif, tag_ref).unwrap_or(positive_char.to_owned());
            value * if char.eq(positive_char) { 1.0 } else { -1.0 }
        })
}

fn get_string(exif: &exif::Exif, tag: Tag) -> Option<String> {
    exif.get_field(tag, In::PRIMARY)
        .and_then(|f| match f.value {
            Value::Ascii(ref v) => Some(
                v.iter()
                    .map(|s| String::from_utf8_lossy(s))
                    .collect::<String>()
                    .trim()
                    .to_owned(),
            ),
            _ => None,
        })
}

fn get_datetime(exif: &exif::Exif, tag: Tag) -> Option<String> {
    exif.get_field(tag, In::PRIMARY)
        .and_then(|f| match f.value {
            Value::Ascii(ref v) if !v.is_empty() => {
                DateTime::from_ascii(&v[0]).map(|s| s.to_string()).ok()
            }
            _ => None,
        })
}

fn get_thumb_uint(exif: &exif::Exif, tag: Tag) -> usize {
    exif.get_field(tag, In::THUMBNAIL)
        .and_then(|f| f.value.get_uint(0))
        .map(|v| v as usize)
        .unwrap_or(0)
}

fn get_thumbnail_data(exif: &exif::Exif) -> Option<&[u8]> {
    let thumb_offset = get_thumb_uint(exif, Tag::JPEGInterchangeFormat);
    let thumb_length = get_thumb_uint(exif, Tag::JPEGInterchangeFormatLength);
    if (thumb_offset == 0) || (thumb_length == 0) {
        return None;
    }
    Some(&exif.buf()[thumb_offset..(thumb_offset + thumb_length)])
}

fn save_thumbnail(file_path: String, data: &[u8]) -> Option<String> {
    let mut file = File::create(&file_path).ok()?;
    file.write_all(data).ok()?;
    Some(file_path)
}
