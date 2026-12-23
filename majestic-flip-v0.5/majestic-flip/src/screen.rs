use image::{DynamicImage, GrayImage, RgbaImage};
use serde::{Deserialize, Serialize};

pub const REQUIRED_WIDTH: u32 = 1920;
pub const REQUIRED_HEIGHT: u32 = 1080;

/// Прямоугольник в пикселях исходного кадра 1920×1080.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roi {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Roi {
    pub fn fits_reference(&self) -> bool {
        self.x + self.w <= REQUIRED_WIDTH && self.y + self.h <= REQUIRED_HEIGHT
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ScreenError {
    #[error("разрешение {0}x{1} не поддерживается, нужно 1920x1080")]
    UnsupportedResolution(u32, u32),
    #[error("область {0:?} выходит за пределы 1920x1080")]
    RoiOutOfBounds(Roi),
    #[error("монитор не найден: проверьте подключение экрана и номер монитора в настройках")]
    NoMonitor,
    #[error("ошибка захвата экрана: {0}")]
    Capture(String),
    #[error("захват вернул пустой кадр")]
    EmptyFrame,
    #[error("захват экрана доступен только в сборке с feature `capture` (Windows)")]
    CaptureNotEnabled,
}

pub fn check_resolution(width: u32, height: u32) -> Result<(), ScreenError> {
    if width == REQUIRED_WIDTH && height == REQUIRED_HEIGHT {
        Ok(())
    } else {
        Err(ScreenError::UnsupportedResolution(width, height))
    }
}

/// Вырезает область, проверяя разрешение кадра, и переводит её в градации серого
/// с увеличением: так Tesseract лучше читает мелкий шрифт интерфейса.
pub fn crop_gray(img: &RgbaImage, roi: Roi, scale: u32) -> Result<GrayImage, ScreenError> {
    check_resolution(img.width(), img.height())?;
    if roi.w == 0 || roi.h == 0 || !roi.fits_reference() {
        return Err(ScreenError::RoiOutOfBounds(roi));
    }
    let crop = image::imageops::crop_imm(img, roi.x, roi.y, roi.w, roi.h).to_image();
    let s = scale.max(1);
    let big = image::imageops::resize(
        &crop,
        roi.w * s,
        roi.h * s,
        image::imageops::FilterType::Lanczos3,
    );
    Ok(DynamicImage::ImageRgba8(big).to_luma8())
}

/// Калибровка по реальным скриншотам Majestic RP Marketplace в 1920×1080
/// (раздел «Одежда и аксессуары», карточка предмета).
pub mod layout {
    use super::Roi;

    /// Таблица объявлений: верхняя граница первой строки данных.
    pub const TABLE_ORIGIN_Y: u32 = 175;
    /// Высота строки таблицы в пикселях.
    pub const ROW_HEIGHT: f32 = 47.0;
    /// Центр первой строки относительно TABLE_ORIGIN_Y (центр строки на экране ≈ y 192).
    pub const FIRST_ROW_CENTER: f32 = 17.0;

    pub const TABLE_ID: Roi = Roi { x: 841, y: TABLE_ORIGIN_Y, w: 109, h: 330 };
    pub const TABLE_NAME: Roi = Roi { x: 1300, y: TABLE_ORIGIN_Y, w: 345, h: 330 };
    pub const TABLE_PRICE: Roi = Roi { x: 1645, y: TABLE_ORIGIN_Y, w: 135, h: 330 };
    pub const TABLE_TIMER: Roi = Roi { x: 1780, y: TABLE_ORIGIN_Y, w: 109, h: 330 };

    /// Заголовок выбранного предмета.
    pub const DETAIL_TITLE: Roi = Roi { x: 341, y: 432, w: 500, h: 46 };
    /// Блок «Категория / Тип одежды / Происхождение».
    pub const DETAIL_ATTRS: Roi = Roi { x: 341, y: 530, w: 360, h: 72 };

    /// Плитки «Технический тюнинг» выбранного автомобиля (скриншот транспорта).
    pub const VEHICLE_TUNING_TILES: [Roi; 5] = [
        Roi { x: 341, y: 609, w: 90, h: 48 },
        Roi { x: 437, y: 609, w: 90, h: 48 },
        Roi { x: 534, y: 609, w: 90, h: 48 },
        Roi { x: 630, y: 609, w: 90, h: 48 },
        Roi { x: 726, y: 609, w: 90, h: 48 },
    ];

    // Таблица автомобилей (скриншот транспорта, 1920×1080)
    pub const VEHICLE_TABLE_ORIGIN_Y: u32 = 167;
    pub const VEHICLE_ROW_HEIGHT: f32 = 44.0;
    pub const VEHICLE_FIRST_CENTER: f32 = 22.0; // центр строки 0 на экране ≈ y 189
    pub const VEH_TABLE_STATIC: Roi = Roi { x: 1186, y: 167, w: 87, h: 44 * 9 };
    pub const VEH_TABLE_PLATE: Roi = Roi { x: 1275, y: 167, w: 97, h: 44 * 9 };
    pub const VEH_TABLE_LOT: Roi = Roi { x: 1757, y: 167, w: 128, h: 44 * 9 };
    pub const VEH_PANEL_TITLE: Roi = Roi { x: 341, y: 365, w: 500, h: 28 };
    pub const VEH_PANEL_LOT_PRICE: Roi = Roi { x: 341, y: 400, w: 360, h: 20 };
    pub const VEH_PANEL_STATIC: Roi = Roi { x: 680, y: 456, w: 140, h: 16 };

    pub fn vehicle_row_center(i: usize) -> f32 {
        VEHICLE_FIRST_CENTER + VEHICLE_ROW_HEIGHT * i as f32
    }

    pub fn vehicle_row_centers(rows: usize) -> Vec<f32> {
        (0..rows).map(vehicle_row_center).collect()
    }

    pub fn table_row_centers(rows: usize) -> Vec<f32> {
        (0..rows)
            .map(|i| FIRST_ROW_CENTER + ROW_HEIGHT * i as f32)
            .collect()
    }
}

/// Мониторы в порядке: сначала основной, затем остальные. Индекс 0 — основной экран.
#[cfg(feature = "capture")]
fn ordered_monitors() -> Result<Vec<xcap::Monitor>, ScreenError> {
    let all = xcap::Monitor::all().map_err(|e| ScreenError::Capture(e.to_string()))?;
    let (mut primary, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|m| m.is_primary());
    primary.extend(rest);
    if primary.is_empty() {
        return Err(ScreenError::NoMonitor);
    }
    Ok(primary)
}

/// Список мониторов для выбора в настройках: «0: основной …», «1: …».
#[cfg(feature = "capture")]
pub fn monitor_list() -> Result<Vec<String>, ScreenError> {
    let monitors = ordered_monitors()?;
    Ok(monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let name = m.name();
            let primary = if m.is_primary() { ", основной" } else { "" };
            format!("{i}: {name} {}x{}{primary}", m.width(), m.height())
        })
        .collect())
}

/// Снимок монитора с номером `index` (0 — основной). Ошибки возвращаются явно,
/// паники нет. Размер проверяется позже, в crop_gray.
#[cfg(feature = "capture")]
pub fn capture_monitor(index: usize) -> Result<RgbaImage, ScreenError> {
    let monitors = ordered_monitors()?;
    let monitor = monitors.get(index).ok_or(ScreenError::NoMonitor)?;
    let shot = monitor
        .capture_image()
        .map_err(|e| ScreenError::Capture(e.to_string()))?;
    let (w, h) = (shot.width(), shot.height());
    // Буфер переносим по байтам: тип изображения xcap может относиться к другой версии image.
    let buf = shot.into_raw();
    if w == 0 || h == 0 || buf.is_empty() {
        return Err(ScreenError::EmptyFrame);
    }
    RgbaImage::from_raw(w, h, buf).ok_or(ScreenError::EmptyFrame)
}

#[cfg(not(feature = "capture"))]
pub fn capture_monitor(_index: usize) -> Result<RgbaImage, ScreenError> {
    Err(ScreenError::CaptureNotEnabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_1080p() {
        assert!(check_resolution(1920, 1080).is_ok());
        assert!(check_resolution(2560, 1440).is_err());
        assert!(check_resolution(1280, 720).is_err());
    }

    #[test]
    fn all_calibrated_regions_fit_reference() {
        for roi in [
            layout::TABLE_ID,
            layout::TABLE_NAME,
            layout::TABLE_PRICE,
            layout::TABLE_TIMER,
            layout::DETAIL_TITLE,
            layout::DETAIL_ATTRS,
        ] {
            assert!(roi.fits_reference(), "{roi:?}");
        }
        for roi in [layout::VEH_TABLE_STATIC, layout::VEH_TABLE_PLATE, layout::VEH_TABLE_LOT, layout::VEH_PANEL_TITLE, layout::VEH_PANEL_LOT_PRICE, layout::VEH_PANEL_STATIC] {
            assert!(roi.fits_reference(), "{roi:?}");
        }
        for roi in layout::VEHICLE_TUNING_TILES {
            assert!(roi.fits_reference(), "{roi:?}");
        }
    }

    #[test]
    fn seven_rows_fit_in_table_region() {
        let centers = layout::table_row_centers(7);
        let last = centers.last().unwrap() + layout::ROW_HEIGHT / 2.0;
        assert!(layout::TABLE_ORIGIN_Y as f32 + last <= (layout::TABLE_ID.y + layout::TABLE_ID.h) as f32, "7 строк не помещаются в область таблицы");
    }
}
