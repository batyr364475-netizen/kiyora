//! OCR через внешний Tesseract (CLI). Не требует libtesseract/clang при сборке,
//! поэтому собирается и тестируется отдельно от Windows-специфики.
use image::GrayImage;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    #[error("не удалось запустить tesseract ({0}); установи Tesseract и добавь его в PATH")]
    NotFound(String),
    #[error("tesseract завершился с ошибкой: {0}")]
    Failed(String),
    #[error("ошибка файловой системы: {0}")]
    Io(#[from] std::io::Error),
    #[error("ошибка изображения: {0}")]
    Image(#[from] image::ImageError),
}

#[derive(Debug, Clone)]
pub struct OcrConfig {
    /// Имя или путь к tesseract.
    pub binary: String,
    /// Папка с *.traineddata (переменная TESSDATA_PREFIX).
    pub tessdata: Option<PathBuf>,
    /// Языки: rus+eng для интерфейса Majestic.
    pub lang: String,
    /// Режим сегментации. 6 — единый блок текста, подходит для колонок таблицы.
    pub psm: u8,
    /// Во сколько раз увеличивать ROI перед OCR (мелкий шрифт читается лучше).
    pub scale: u32,
}

impl Default for OcrConfig {
    fn default() -> Self {
        Self {
            binary: "tesseract".to_string(),
            tessdata: None,
            lang: "rus+eng".to_string(),
            psm: 6,
            scale: 3,
        }
    }
}

/// Слово OCR с координатами в пикселях исходной области (без масштабирования).
#[derive(Debug, Clone, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub conf: f32,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// (блок, абзац, строка) из TSV: нужен для порядка чтения.
    pub line_key: (i32, i32, i32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RowText {
    pub text: String,
    /// Минимальная уверенность слов строки; 0 для пустой строки.
    pub conf: f32,
}

/// Разбор TSV-вывода Tesseract. Координаты делятся на масштаб, чтобы вернуться
/// к пикселям исходной области экрана.
pub fn parse_tsv(tsv: &str, scale: f32) -> Vec<OcrWord> {
    tsv.lines()
        .skip(1)
        .filter_map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 12 || cols[0].trim() != "5" {
                return None;
            }
            let text = cols[11].trim();
            if text.is_empty() {
                return None;
            }
            let conf: f32 = cols[10].trim().parse().ok()?;
            if conf < 0.0 {
                return None;
            }
            let f = |i: usize| cols[i].trim().parse::<f32>().ok();
            let i = |i: usize| cols[i].trim().parse::<i32>().ok();
            Some(OcrWord {
                text: text.to_string(),
                conf,
                left: f(6)? / scale,
                top: f(7)? / scale,
                width: f(8)? / scale,
                height: f(9)? / scale,
                line_key: (i(2)?, i(3)?, i(4)?),
            })
        })
        .collect()
}

/// Распознаёт изображение и возвращает слова с координатами.
pub fn recognize_words(img: &GrayImage, cfg: &OcrConfig) -> Result<Vec<OcrWord>, OcrError> {
    let id = COUNTER.fetch_add(1, AtomicOrdering::SeqCst);
    let base = std::env::temp_dir().join(format!("mf_ocr_{}_{}", std::process::id(), id));
    let png = base.with_extension("png");
    let tsv_path = base.with_extension("tsv");
    img.save(&png)?;

    let mut cmd = Command::new(&cfg.binary);
    cmd.arg(&png)
        .arg(&base)
        .arg("-l")
        .arg(&cfg.lang)
        .arg("--psm")
        .arg(cfg.psm.to_string())
        // -c вместо конфиг-файла "tsv": работает и в Tesseract 4, и в 5 (сборка для Windows).
        .arg("-c")
        .arg("tessedit_create_tsv=1");
    if let Some(dir) = &cfg.tessdata {
        cmd.env("TESSDATA_PREFIX", dir);
    }
    let output = cmd
        .output()
        .map_err(|e| OcrError::NotFound(format!("{}: {e}", cfg.binary)))?;

    let result = if output.status.success() {
        fs::read_to_string(&tsv_path)
            .map(|t| parse_tsv(&t, cfg.scale as f32))
            .map_err(OcrError::from)
    } else {
        Err(OcrError::Failed(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ))
    };
    let _ = fs::remove_file(&png);
    let _ = fs::remove_file(&tsv_path);
    result
}

/// Группирует слова по строкам таблицы: слово относится к ближайшему центру строки,
/// если расстояние не больше `max_dist`. Двухстрочные названия попадают в одну строку.
pub fn group_rows(words: &[OcrWord], row_centers: &[f32], max_dist: f32) -> Vec<RowText> {
    if row_centers.is_empty() {
        return Vec::new();
    }
    let mut buckets: Vec<Vec<&OcrWord>> = vec![Vec::new(); row_centers.len()];
    for w in words {
        let cy = w.top + w.height / 2.0;
        let (idx, dist) = row_centers
            .iter()
            .enumerate()
            .map(|(i, c)| (i, (c - cy).abs()))
            .fold((0usize, f32::MAX), |acc, x| if x.1 < acc.1 { x } else { acc });
        if dist <= max_dist {
            buckets[idx].push(w);
        }
    }
    buckets
        .into_iter()
        .map(|mut ws| {
            ws.sort_by(|a, b| {
                a.line_key
                    .cmp(&b.line_key)
                    .then(a.left.partial_cmp(&b.left).unwrap_or(Ordering::Equal))
            });
            let text = ws.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            let conf = if ws.is_empty() {
                0.0
            } else {
                ws.iter().map(|w| w.conf).fold(f32::MAX, f32::min)
            };
            RowText { text, conf }
        })
        .collect()
}

/// Строки текста в порядке чтения (для заголовков и блоков атрибутов).
pub fn text_lines(words: &[OcrWord]) -> Vec<String> {
    let mut lines: BTreeMap<(i32, i32, i32), Vec<&OcrWord>> = BTreeMap::new();
    for w in words {
        lines.entry(w.line_key).or_default().push(w);
    }
    lines
        .into_values()
        .map(|mut ws| {
            ws.sort_by(|a, b| a.left.partial_cmp(&b.left).unwrap_or(Ordering::Equal));
            ws.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
1\t1\t0\t0\t0\t0\t0\t0\t1920\t1080\t-1\t
5\t1\t1\t1\t1\t1\t300\t150\t90\t30\t91.5\t1886498
5\t1\t1\t1\t1\t2\t400\t150\t60\t30\t88.0\tТираму
5\t1\t1\t1\t2\t1\t310\t195\t80\t30\t79.0\tрукавом
5\t1\t1\t1\t1\t3\t900\t150\t80\t30\t-1\t
";

    #[test]
    fn tsv_words_are_scaled_back_to_source_pixels() {
        let words = parse_tsv(SAMPLE, 3.0);
        assert_eq!(words.len(), 3);
        assert_eq!(words[0].text, "1886498");
        assert!((words[0].left - 100.0).abs() < 1e-3);
        assert!((words[0].top - 50.0).abs() < 1e-3);
    }

    #[test]
    fn low_level_and_empty_entries_are_skipped() {
        let words = parse_tsv(SAMPLE, 3.0);
        assert!(words.iter().all(|w| !w.text.is_empty()));
    }

    #[test]
    fn row_grouping_uses_nearest_centre_and_min_conf() {
        let words = parse_tsv(SAMPLE, 3.0);
        // все слова SAMPLE лежат около y=55..70, вторая строка таблицы пуста
        let rows = group_rows(&words, &[55.0, 120.0], 23.5);
        assert_eq!(rows[0].text, "1886498 Тираму рукавом");
        assert!((rows[0].conf - 79.0).abs() < 1e-3, "conf = min по словам");
        assert_eq!(rows[1].text, "");
        assert_eq!(rows[1].conf, 0.0);
    }

    #[test]
    fn two_line_name_stays_in_one_row() {
        let words = parse_tsv(SAMPLE, 3.0);
        let rows = group_rows(&words, &[65.0], 40.0);
        assert!(rows[0].text.contains("рукавом"));
        assert!(rows[0].text.contains("1886498"));
    }
}
