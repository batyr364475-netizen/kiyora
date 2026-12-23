//! Чтение конкретных областей экрана в структуры данных.
use crate::model::Attributes;
use crate::ocr::{group_rows, recognize_words, text_lines, OcrConfig, OcrError, OcrWord, RowText};
use crate::parse::{parse_attribute_lines, parse_tuning_level};
use crate::vehicle::VehicleTuning;
use crate::screen::{crop_gray, layout, Roi, ScreenError};
use crate::validate::RawRow;
use image::RgbaImage;

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error(transparent)]
    Screen(#[from] ScreenError),
    #[error(transparent)]
    Ocr(#[from] OcrError),
}

fn words_in(img: &RgbaImage, roi: Roi, cfg: &OcrConfig) -> Result<Vec<OcrWord>, ReadError> {
    let gray = crop_gray(img, roi, cfg.scale)?;
    Ok(recognize_words(&gray, cfg)?)
}

fn column(
    img: &RgbaImage,
    roi: Roi,
    cfg: &OcrConfig,
    centers: &[f32],
) -> Result<Vec<RowText>, ReadError> {
    let words = words_in(img, roi, cfg)?;
    Ok(group_rows(&words, centers, layout::ROW_HEIGHT / 2.0))
}

/// Читает таблицу объявлений (ID, название, цена, таймер) по строкам-сетке.
/// Строки без ID и цены пропускаются.
pub fn read_listing_table(
    img: &RgbaImage,
    cfg: &OcrConfig,
    rows: usize,
) -> Result<Vec<RawRow>, ReadError> {
    let centers = layout::table_row_centers(rows);
    let ids = column(img, layout::TABLE_ID, cfg, &centers)?;
    let names = column(img, layout::TABLE_NAME, cfg, &centers)?;
    let prices = column(img, layout::TABLE_PRICE, cfg, &centers)?;
    let timers = column(img, layout::TABLE_TIMER, cfg, &centers)?;

    let mut out = Vec::new();
    for i in 0..rows {
        let (id, name, price, timer) = (&ids[i], &names[i], &prices[i], &timers[i]);
        if id.text.is_empty() && name.text.is_empty() && price.text.is_empty() {
            continue;
        }
        out.push(RawRow {
            id_text: id.text.clone(),
            name_text: name.text.clone(),
            price_text: price.text.clone(),
            timer_text: timer.text.clone(),
            conf: id.conf.min(name.conf).min(price.conf),
        });
    }
    Ok(out)
}

/// Заголовок выбранного предмета и уверенность OCR по нему.
pub fn read_detail_title(img: &RgbaImage, cfg: &OcrConfig) -> Result<(String, f32), ReadError> {
    let words = words_in(img, layout::DETAIL_TITLE, cfg)?;
    let conf = if words.is_empty() {
        0.0
    } else {
        words.iter().map(|w| w.conf).fold(f32::MAX, f32::min)
    };
    Ok((text_lines(&words).join(" "), conf))
}

/// Характеристики выбранного предмета («Тип одежды: …», «Происхождение: …»).
pub fn read_detail_attributes(img: &RgbaImage, cfg: &OcrConfig) -> Result<Attributes, ReadError> {
    let words = words_in(img, layout::DETAIL_ATTRS, cfg)?;
    Ok(parse_attribute_lines(&text_lines(&words)))
}

/// Технический тюнинг выбранного автомобиля: пять плиток слева направо.
pub fn read_vehicle_tuning(img: &RgbaImage, cfg: &OcrConfig) -> Result<VehicleTuning, ReadError> {
    let mut levels = [None; 5];
    for (i, roi) in layout::VEHICLE_TUNING_TILES.iter().enumerate() {
        let words = words_in(img, *roi, cfg)?;
        levels[i] = parse_tuning_level(&text_lines(&words).join(" "));
    }
    Ok(VehicleTuning {
        engine: levels[0],
        brakes: levels[1],
        transmission: levels[2],
        turbo: levels[3],
        other: levels[4],
    })
}

/// Строка таблицы автомобилей. Имя продавца и телефон намеренно не читаются.
#[derive(Debug, Clone, PartialEq)]
pub struct VehicleRowRaw {
    pub static_text: String,
    pub plate_text: String,
    pub lot_price_text: String,
    pub conf: f32,
    /// Строка подсвечена: это выбранный автомобиль, чья панель открыта.
    pub selected: bool,
}

fn column_with(
    img: &RgbaImage,
    roi: Roi,
    cfg: &OcrConfig,
    centers: &[f32],
    threshold: Option<u8>,
) -> Result<Vec<RowText>, ReadError> {
    let mut gray = crop_gray(img, roi, cfg.scale)?;
    if let Some(t) = threshold {
        // Белый текст на синем фоне подсвеченной строки: порог делает его чёрным на белом.
        for p in gray.pixels_mut() {
            p.0[0] = if p.0[0] < t { 0 } else { 255 };
        }
    }
    let words = recognize_words(&gray, cfg)?;
    Ok(group_rows(&words, centers, layout::VEHICLE_ROW_HEIGHT / 2.0))
}

/// Индекс подсвеченной строки: синий фон в центре строки (образец — скриншот 4).
pub fn selected_vehicle_row(img: &RgbaImage, rows: usize) -> Option<usize> {
    (0..rows).find(|&i| {
        let y = layout::VEHICLE_TABLE_ORIGIN_Y as f32 + layout::vehicle_row_center(i);
        let px = img.get_pixel_checked(1100, y as u32);
        match px {
            Some(p) => p.0[2] > 180 && p.0[0] < 120 && p.0[2] as i32 - p.0[0] as i32 > 100,
            None => false,
        }
    })
}

/// Таблица автомобилей. Для подсвеченной строки колонки распознаются повторно
/// с бинаризацией: на синем фоне обычный OCR теряет текст.
pub fn read_vehicle_table(
    img: &RgbaImage,
    cfg: &OcrConfig,
    rows: usize,
) -> Result<Vec<VehicleRowRaw>, ReadError> {
    let centers = layout::vehicle_row_centers(rows);
    let selected = selected_vehicle_row(img, rows);
    let st = column_with(img, layout::VEH_TABLE_STATIC, cfg, &centers, None)?;
    let pl = column_with(img, layout::VEH_TABLE_PLATE, cfg, &centers, None)?;
    let pr = column_with(img, layout::VEH_TABLE_LOT, cfg, &centers, None)?;
    let (st_s, pl_s, pr_s) = match selected {
        Some(_) => (
            column_with(img, layout::VEH_TABLE_STATIC, cfg, &centers, Some(200))?,
            column_with(img, layout::VEH_TABLE_PLATE, cfg, &centers, Some(200))?,
            column_with(img, layout::VEH_TABLE_LOT, cfg, &centers, Some(200))?,
        ),
        None => (st.clone(), pl.clone(), pr.clone()),
    };
    let mut out = Vec::new();
    for i in 0..rows {
        let is_sel = selected == Some(i);
        let (s, p, l) = if is_sel { (&st_s[i], &pl_s[i], &pr_s[i]) } else { (&st[i], &pl[i], &pr[i]) };
        if s.text.is_empty() && p.text.is_empty() && l.text.is_empty() {
            continue;
        }
        out.push(VehicleRowRaw {
            static_text: s.text.clone(),
            plate_text: p.text.clone(),
            lot_price_text: l.text.clone(),
            conf: s.conf.min(p.conf).min(l.conf),
            selected: is_sel,
        });
    }
    Ok(out)
}

/// Панель выбранного автомобиля: модель, ID продавца (не сохраняется, идёт в хэш) и цена лота.
#[derive(Debug, Clone, PartialEq)]
pub struct VehiclePanelRaw {
    pub title: String,
    pub title_conf: f32,
    pub static_text: String,
    pub lot_price_text: String,
    pub tuning: VehicleTuning,
}

pub fn read_vehicle_panel(img: &RgbaImage, cfg: &OcrConfig) -> Result<VehiclePanelRaw, ReadError> {
    let tw = words_in(img, layout::VEH_PANEL_TITLE, cfg)?;
    let title_conf = if tw.is_empty() { 0.0 } else { tw.iter().map(|w| w.conf).fold(f32::MAX, f32::min) };
    let title = text_lines(&tw).join(" ");
    let static_text = text_lines(&words_in(img, layout::VEH_PANEL_STATIC, cfg)?).join(" ");
    let lot_price_text = text_lines(&words_in(img, layout::VEH_PANEL_LOT_PRICE, cfg)?).join(" ");
    let tuning = read_vehicle_tuning(img, cfg)?;
    Ok(VehiclePanelRaw { title, title_conf, static_text, lot_price_text, tuning })
}
